// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Task-handle ownership helpers for a composed runtime.
//!
//! A [`tokio::task::JoinHandle`] is a **detaching** handle: dropping it leaves the
//! task running on the runtime. Holding one in a "keepalive" list therefore keeps
//! nothing alive and stops nothing — it only defers the detach. [`AbortOnDrop`]
//! makes the handle mean what a supervisor list claims: the task ends when the
//! guard is dropped (CodeRabbit review, PR #1060).
//!
//! This is deliberately the smallest possible wrapper — an abort-on-drop guard,
//! not a supervisor. Tasks that need to drain (release a permit, finish a write)
//! must observe a shutdown signal of their own; aborting is for the loops that
//! hold no state worth draining.

/// A spawned task that is **killed**, not joined, when this guard is dropped.
///
/// Use it for background loops that would otherwise outlive the composition that
/// started them: the report-archive worker's poll and reconcile loops, and the
/// Vault token renewal. A loop that must *drain* before it ends (the AI import
/// workers, the permit reclaimer) needs a shutdown signal instead — see
/// `crate::ai::worker_loop::idle_or_stop`, `StoppableTask` and
/// `PermitReclaimer::abort_and_join`.
///
/// # Which teardown guarantee does a loop get?
///
/// Two questions decide it, and they are deliberately separate:
///
/// | Loop shape | `Drop` | Teardown path |
/// |---|---|---|
/// | `Supervisor` (projectors, sagas, reactors) | aborts | [`stop_and_join`](crate::projectors::supervisor::Supervisor::stop_and_join) — signal **and** join, epoch included |
/// | `StoppableTask` (session-scoped advisory locks) | asks to stop, does not wait | `stop_and_join` — the unlock must run |
/// | `AbortOnDrop` (this type) | aborts (**killed**) | `abort_and_join` — killed *and* observed |
///
/// "Killed" is acceptable exactly where the loop owns nothing worth flushing:
/// the report-archive workers re-claim their jobs on restart, the Vault renewal
/// re-arms from the token's own TTL, and the GC schedulers sweep again on the
/// next tick. Where a lock or a batch is in flight, "killed" is not acceptable —
/// that is what `StoppableTask` is for. The `Drop` impl is therefore only a
/// safety net (a cancelled boot cannot await); every path a caller can observe
/// (`BootedApp::serve`/`shutdown`) joins, so "stopped" is provable rather than
/// assumed (issue #1066).
#[derive(Debug)]
pub struct AbortOnDrop {
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl AbortOnDrop {
    /// Own `handle`, aborting its task when the guard is dropped.
    #[must_use]
    pub fn new(handle: tokio::task::JoinHandle<()>) -> Self {
        #[cfg(feature = "test-support")]
        live_tasks::spawned();
        Self {
            handle: Some(handle),
        }
    }

    /// Request cancellation now. Idempotent.
    ///
    /// The handle is **retained** (only [`Drop`] releases it), so a later
    /// [`is_finished`](Self::is_finished) can observe that the task really
    /// ended — taking it here made an `abort()` followed by a join return
    /// without waiting (CodeRabbit review, PR #1060).
    pub fn abort(&mut self) {
        if let Some(handle) = self.handle.as_ref() {
            handle.abort();
        }
    }

    /// Cancel the task and **wait** until it has ended.
    ///
    /// The drain-free loops this guard owns have nothing to flush, so abort is
    /// the right stop — but a teardown that must be able to say "nothing of mine
    /// is still running" needs the join, and a `Drop` cannot await (CodeRabbit
    /// review, PR #1060).
    pub async fn abort_and_join(mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        handle.abort();
        let joined = handle.await;
        #[cfg(feature = "test-support")]
        live_tasks::finished();
        if let Err(err) = joined
            && !err.is_cancelled()
        {
            tracing::warn!(error = %err, "background task ended abnormally during teardown");
        }
    }

    /// Whether the task has finished (cancelled or completed on its own).
    ///
    /// Supervision wants this: an aborted task is finished, not merely
    /// unreachable.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_none_or(tokio::task::JoinHandle::is_finished)
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // Aborted, not awaited: the counter stays high on purpose, so a
            // teardown that only drops guards cannot pass a "nothing is running"
            // assertion (CodeRabbit review, PR #1060).
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AbortOnDrop;
    use std::time::Duration;

    /// CodeRabbit review, PR #1060: holding (or dropping) a bare `JoinHandle`
    /// detaches the task, so a "keepalive" list of them stopped nothing. The
    /// guard has to cancel on drop — observed here through the task's own
    /// `Sender`, which cancellation drops, rather than through a flag the task
    /// would only set if it ever reached it.
    #[tokio::test(start_paused = true)]
    async fn dropping_the_guard_aborts_the_task() {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let guard = AbortOnDrop::new(tokio::spawn(async move {
            std::future::pending::<()>().await;
            // Unreachable: the task is cancelled at the `pending` await.
            drop(tx);
        }));

        drop(guard);
        // `paused` time: a guard that DID NOT cancel would hang here and hit the
        // timeout instead of passing.
        let outcome = tokio::time::timeout(Duration::from_secs(5), rx).await;
        assert!(
            matches!(outcome, Ok(Err(_))),
            "dropping the guard must cancel the task (closing its sender), not detach it"
        );
    }

    /// The explicit `abort()` must be equivalent, and idempotent.
    #[tokio::test(start_paused = true)]
    async fn abort_is_idempotent_and_observable() {
        let mut guard = AbortOnDrop::new(tokio::spawn(async {
            std::future::pending::<()>().await;
        }));
        guard.abort();
        guard.abort();
        for _ in 0..16 {
            if guard.is_finished() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            guard.is_finished(),
            "the retained handle must show the cancelled task as finished"
        );
        drop(guard);
    }
}

/// A loop that must be **asked** to stop rather than killed, because it holds
/// state that only an orderly exit releases — today: a session-scoped Postgres
/// advisory lock, which survives an abort if the connection returns to the pool.
///
/// Aborting such a loop skips its `pg_advisory_unlock`, and SQLx hands the
/// connection back to the pool with the lock still held; every later sweep on
/// that pool then sees "lock held elsewhere" and silently does nothing
/// (CodeRabbit review, PR #1060). So these loops take a `watch` stop signal,
/// finish the tick they are in, and only then return.
#[derive(Debug)]
pub struct StoppableTask {
    stop: tokio::sync::watch::Sender<bool>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl StoppableTask {
    /// Build a guard from the loop's handle and its stop sender.
    #[must_use]
    pub fn new(
        stop: tokio::sync::watch::Sender<bool>,
        handle: tokio::task::JoinHandle<()>,
    ) -> Self {
        #[cfg(feature = "test-support")]
        live_tasks::spawned();
        Self {
            stop,
            handle: Some(handle),
        }
    }

    /// The pair a loop needs to observe the stop.
    ///
    /// Returns the guard's sender-side partner; the loop gets the receiver.
    #[must_use]
    pub fn channel() -> (
        tokio::sync::watch::Sender<bool>,
        tokio::sync::watch::Receiver<bool>,
    ) {
        tokio::sync::watch::channel(false)
    }

    /// Ask the loop to stop and wait for it to finish its current tick.
    ///
    /// This is the whole point: the join proves the unlock ran.
    pub async fn stop_and_join(mut self) {
        if self.stop.send(true).is_err() {
            tracing::debug!("task already stopped");
        }
        if let Some(handle) = self.handle.take() {
            let joined = handle.await;
            // Counted as finished only AFTER the join: a guard that is merely
            // dropped has aborted its task, not awaited it (CodeRabbit review,
            // PR #1060).
            #[cfg(feature = "test-support")]
            live_tasks::finished();
            if let Err(err) = joined
                && !err.is_cancelled()
            {
                tracing::warn!(error = %err, "background task ended abnormally during teardown");
            }
        }
    }
}

impl Drop for StoppableTask {
    fn drop(&mut self) {
        // Best effort when teardown never ran: ask nicely, abort only as the
        // last resort. `stop_and_join` is the path that guarantees the unlock.
        if self.stop.send(true).is_err() {
            tracing::debug!("task already stopped");
        }
        if let Some(handle) = self.handle.take() {
            // See `AbortOnDrop::drop`: aborting is not stopping, so the counter
            // is deliberately not decremented here.
            handle.abort();
        }
    }
}

/// Race a tick delay against a stop signal.
///
/// `true` = stop requested (the caller should return), `false` = the delay
/// elapsed and the next tick may run.
pub async fn sleep_or_stop(
    delay: std::time::Duration,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> bool {
    if *stop.borrow() || stop.has_changed().is_err() {
        return true;
    }
    tokio::select! {
        biased;
        _changed = stop.changed() => true,
        () = tokio::time::sleep(delay) => false,
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// The unlock in the real sweeps is ordinary code after the tick, so the
    /// guarantee this must provide is: `stop_and_join` returns only after the
    /// loop's **body** has finished — never by killing it mid-tick.
    #[tokio::test(flavor = "multi_thread")]
    async fn stop_and_join_waits_for_the_running_tick() {
        let tick_finished = Arc::new(AtomicBool::new(false));
        let (stop_tx, mut stop_rx) = StoppableTask::channel();
        let handle = tokio::spawn({
            let tick_finished = Arc::clone(&tick_finished);
            async move {
                // One long "tick": this stands in for a sweep holding its lock.
                tokio::time::sleep(Duration::from_millis(100)).await;
                tick_finished.store(true, Ordering::SeqCst);
                if sleep_or_stop(Duration::from_secs(3600), &mut stop_rx).await {
                    return;
                }
                unreachable!("the stop must arrive during the sleep");
            }
        });
        let task = StoppableTask::new(stop_tx, handle);

        task.stop_and_join().await;

        assert!(
            tick_finished.load(Ordering::SeqCst),
            "stop_and_join returned before the tick finished — an abort would skip the unlock"
        );
    }

    /// A stop that arrives while the loop sleeps between ticks returns promptly
    /// instead of waiting out the interval.
    #[tokio::test]
    async fn a_stop_between_ticks_returns_promptly() {
        let (stop_tx, mut stop_rx) = StoppableTask::channel();
        let handle = tokio::spawn(async move {
            assert!(
                sleep_or_stop(Duration::from_secs(3600), &mut stop_rx).await,
                "the stop must win the race against a one-hour interval"
            );
        });
        let task = StoppableTask::new(stop_tx, handle);
        tokio::time::timeout(Duration::from_secs(5), task.stop_and_join())
            .await
            .expect("a stop must not wait out the interval");
    }
}

/// Test-support pause points inside [`AdvisoryLockSession`].
///
/// A cancellation test has to cancel **while the statement is in flight**, and
/// that window is microseconds wide against a local database — polling the
/// future once does not prove it got past `pool.acquire()`. These hooks let a
/// test hold the future at a known point, so "cancel during the lock statement"
/// becomes a deterministic event instead of a race (CodeRabbit review,
/// PR #1060). Release builds contain none of this: the module is gated.
#[cfg(feature = "test-support")]
pub mod lock_hooks {
    use std::sync::{Arc, Mutex, PoisonError};

    use tokio::sync::Notify;

    /// Where a test can park the session guard.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Point {
        /// After the connection is acquired, before the lock statement.
        BeforeLock,
        /// After the lock is held, before the unlock statement.
        BeforeUnlock,
    }

    struct Hooks {
        point: Point,
        reached: Arc<Notify>,
        release: Arc<Notify>,
    }

    static HOOKS: Mutex<Option<Hooks>> = Mutex::new(None);

    /// A pause point a test installed.
    pub struct Pause {
        /// Completes once the guard has reached the point.
        pub reached: Arc<Notify>,
        /// Notify to let the guard continue (instead of cancelling it).
        pub release: Arc<Notify>,
    }

    /// Install a pause at `point`, replacing any previous one.
    #[must_use]
    pub fn pause_at(point: Point) -> Pause {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut guard = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some(Hooks {
            point,
            reached: Arc::clone(&reached),
            release: Arc::clone(&release),
        });
        Pause { reached, release }
    }

    /// Remove the pause, so later sessions run at full speed.
    pub fn clear() {
        let mut guard = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = None;
    }

    pub(crate) async fn hit(point: Point) {
        let hooks = {
            let guard = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
            guard
                .as_ref()
                .filter(|hooks| hooks.point == point)
                .map(|hooks| (Arc::clone(&hooks.reached), Arc::clone(&hooks.release)))
        };
        if let Some((reached, release)) = hooks {
            // `notify_one`, not `notify_waiters`: `notify_waiters` stores no
            // permit, so a guard that reaches the point before the test has
            // created its waiter would signal into the void and the test would
            // wait forever (CodeRabbit review, PR #1060).
            reached.notify_one();
            release.notified().await;
        }
    }
}

/// Counts the task guards that are alive, **test-support only**.
///
/// "The failed boot joined everything it started" is otherwise unobservable: a
/// detached task leaves no handle and no error. This counter is the minimum
/// observability that makes the claim testable — it is not the task registry
/// #1066 tracks (that one owns and joins; this one only counts).
#[cfg(feature = "test-support")]
pub mod live_tasks {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn spawned() {
        LIVE.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn finished() {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }

    /// How many guards are alive right now.
    #[must_use]
    pub fn count() -> usize {
        LIVE.load(Ordering::SeqCst)
    }
}

/// A session that holds a **session-scoped** Postgres advisory lock.
///
/// `pg_try_advisory_lock` dies with its session, not with a transaction, so the
/// only two correct exits are "unlock, then return the connection to the pool"
/// and "close the session". Everything else leaves a live connection carrying
/// the lock, and every later sweep on that pool reads "held elsewhere" and does
/// nothing.
///
/// That matters because a future can be **dropped mid-await** — a cancelled
/// boot, an aborted task, a `select!` losing branch. Ordinary "unlock after the
/// work" code never runs then. So the unlock is explicit
/// ([`AdvisoryLockSession::unlock`]), and [`Drop`] closes the session instead:
/// SQLx's `detach` removes the connection from the pool's accounting, so
/// dropping it terminates the session and PostgreSQL releases the lock.
///
/// This is the cancellation-safe half of the fix; `StoppableTask` is the polite
/// half (do not abort these loops at all in the normal path).
#[derive(Debug)]
pub struct AdvisoryLockSession {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    lock_id: i64,
}

impl AdvisoryLockSession {
    /// Try to take the advisory lock on a dedicated connection.
    ///
    /// `Ok(None)` means another replica holds it — nothing to do, not an error.
    ///
    /// # Errors
    /// Only pool or query failures on the lock statement itself.
    pub async fn try_acquire(
        pool: &sqlx::PgPool,
        lock_id: i64,
    ) -> Result<Option<Self>, sqlx::Error> {
        // The connection enters the guard BEFORE the lock statement is awaited:
        // cancelling that `await` drops this frame, and a connection still
        // outside the guard would go back to the pool with an unknown lock
        // state (CodeRabbit review, PR #1060).
        let mut guard = Self {
            conn: Some(pool.acquire().await?),
            lock_id,
        };
        #[cfg(feature = "test-support")]
        lock_hooks::hit(lock_hooks::Point::BeforeLock).await;
        let Some(conn) = guard.conn.as_mut() else {
            return Ok(None);
        };
        #[cfg(feature = "test-support")]
        if let Some(delay) = test_sql_delay_secs() {
            // Two statements, in this order: the lock first, then the delay. The
            // single-statement form `SELECT pg_try_advisory_lock($1) FROM
            // pg_sleep($2)` runs the sleep FIRST — the `FROM` function scan
            // produces the row the target list is evaluated on — so the lock was
            // taken after the delay, and a cancellation test could only ever
            // observe an already-completed acquire (CodeRabbit review, PR #1062).
            let locked: Option<bool> = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(lock_id)
                .fetch_one(&mut **conn)
                .await?;
            if locked != Some(true) {
                guard.release();
                return Ok(None);
            }
            // A second statement while this guard holds the session: cancelling
            // here drops the guard, whose `Drop` detaches the session so
            // PostgreSQL releases the lock.
            sqlx::query("SELECT pg_sleep($1)")
                .bind(delay)
                .fetch_optional(&mut **conn)
                .await?;
            return Ok(Some(guard));
        }
        let locked: Option<bool> = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(lock_id)
            .fetch_one(&mut **conn)
            .await?;
        if locked != Some(true) {
            // Not held, so the session is clean: hand it back to the pool.
            guard.release();
            return Ok(None);
        }
        Ok(Some(guard))
    }

    /// Return an unlocked session to the pool (no detach).
    fn release(&mut self) {
        // Dropping a `PoolConnection` returns it to the pool; taking it out of
        // the guard first means `Drop` sees nothing to detach.
        drop(self.conn.take());
    }

    /// Release the lock and return the connection to the pool.
    ///
    /// # Errors
    /// Only a failing unlock statement. On **any** failure the session is
    /// detached instead of pooled — a connection that might still carry the
    /// lock must not be handed to the next caller.
    pub async fn unlock(mut self) -> Result<(), sqlx::Error> {
        // The connection stays INSIDE the guard across the unlock `await`: if
        // this future is cancelled, `Drop` detaches the session instead of
        // pooling a connection that may still hold the lock.
        let Some(conn) = self.conn.as_mut() else {
            return Ok(());
        };
        #[cfg(feature = "test-support")]
        lock_hooks::hit(lock_hooks::Point::BeforeUnlock).await;
        #[cfg(feature = "test-support")]
        let unlocked: Result<Option<bool>, sqlx::Error> = match test_sql_delay_secs() {
            Some(delay) => {
                sqlx::query_scalar("SELECT pg_advisory_unlock($1) FROM pg_sleep($2)")
                    .bind(self.lock_id)
                    .bind(delay)
                    .fetch_one(&mut **conn)
                    .await
            }
            None => direct_unlock(conn, self.lock_id).await,
        };
        #[cfg(not(feature = "test-support"))]
        let unlocked: Result<Option<bool>, sqlx::Error> = direct_unlock(conn, self.lock_id).await;
        match unlocked {
            Ok(Some(true)) => {
                self.release();
                Ok(())
            }
            Ok(verdict) => {
                tracing::warn!(
                    lock_id = self.lock_id,
                    verdict = ?verdict,
                    "advisory unlock did not confirm; closing the session instead of pooling it"
                );
                if let Some(conn) = self.conn.take() {
                    drop(conn.detach());
                }
                Err(sqlx::Error::Protocol(
                    "advisory unlock did not confirm".into(),
                ))
            }
            Err(err) => {
                tracing::error!(
                    lock_id = self.lock_id,
                    error = %err,
                    "advisory unlock failed; closing the session instead of pooling it"
                );
                if let Some(conn) = self.conn.take() {
                    drop(conn.detach());
                }
                Err(err)
            }
        }
    }
}

/// The plain unlock statement, shared by the production path and the
/// test-support fallback above.
async fn direct_unlock(
    conn: &mut sqlx::pool::PoolConnection<sqlx::Postgres>,
    lock_id: i64,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
        .bind(lock_id)
        .fetch_one(&mut **conn)
        .await
}

/// Test-support only: how long the lock statements should take, from
/// `AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS`.
#[cfg(feature = "test-support")]
fn test_sql_delay_secs() -> Option<f64> {
    std::env::var("AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|secs| *secs > 0.0)
}

impl Drop for AdvisoryLockSession {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            tracing::warn!(
                lock_id = self.lock_id,
                "advisory-locked session dropped before unlock; closing it so PostgreSQL \
                 releases the lock"
            );
            drop(conn.detach());
        }
    }
}
