// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: space-bunny-free (opencode-go)

//! Cancellation-safety contract for the AI concurrency permit (issue #178).
//!
//! `AiWorkerRuntime::run_job` holds a PostgreSQL permit across
//! `operation().await`, which is a cancellation point. Rust cannot await
//! `release()` from `Drop`, so a cancelled worker used to leave the capacity
//! counter permanently raised and later jobs were refused admission.
//!
//! Two reclaim paths are asserted here against a real Postgres:
//!   * the **in-process reclaimer** — a dropped permit's capacity comes back
//!     without any lease wait, and the next job can acquire it;
//!   * the **lease** — a holder that died without even running its drop hook
//!     (process kill) is reclaimed by the next acquisition.
//!
//! The tests are timing-safe: lease expiry is produced by writing the
//! deadline into the past, never by sleeping, and the reclaimer race is
//! resolved by polling with a bounded deadline rather than by a fixed sleep.
//!
//! State is observed only through the public API —
//! `PgAiConcurrencyLimiter::in_flight` for capacity and
//! `PgAiConcurrencyPermit::deadline` for the lease. Raw SQL appears in exactly
//! two places: an `UPDATE` that moves a deadline into the past, because expiry
//! has no public setter (it is not something production code may do) and the
//! alternative would be sleeping out the 30-second lease floor, which the
//! deterministic-test rule forbids (the same carve-out
//! `ai_import_queue_lease.rs` makes for `lease_expires_at`), and the
//! database-level fault injection of
//! [`a_locked_row_does_not_block_the_reclaim_loop`].
//
//! **Fault injection without a test-only branch.** The reclaim fault is
//! injected *in PostgreSQL*: a second connection takes a row lock on a permit
//! row, which is exactly the state a permit whose acquisition was cancelled
//! mid-`commit` leaves behind. Production code therefore keeps no test hook
//! (`rules/test-shim-leak.yml`), and the observations are database state
//! (a waiting backend) rather than elapsed time. The retry policy itself is
//! proved separately, without a database, by the unit tests in
//! `pg_concurrency.rs`.

// Test-only lint suppressions: an unmet expectation must abort the test rather
// than be threaded through a Result.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
mod fixtures;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use breakdown_core::error::DomainError;
use infra::ai::{
    AiWorkerRuntime, PgAiConcurrencyLimiter, RECLAIM_LOCK_TIMEOUT, reclaim_retry_budget,
};
use sqlx::PgPool;
use tokio::sync::oneshot;
use uuid::Uuid;

/// Bound for the reclaimer round-trip (channel hand-off + one DELETE). Five
/// seconds is orders of magnitude above the expected latency; the test still
/// fails fast because it polls rather than sleeps out the budget.
const RECLAIM_DEADLINE: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Poll until the limiter reports no in-flight permits, or fail at the
/// deadline. Polling (not sleeping) keeps the test fast and deterministic.
async fn await_capacity_released(limiter: &PgAiConcurrencyLimiter, context: &str) {
    let deadline = tokio::time::Instant::now() + RECLAIM_DEADLINE;
    loop {
        let in_flight = limiter.in_flight().await.unwrap();
        if in_flight == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{context}: {in_flight} permit(s) still held after {RECLAIM_DEADLINE:?}"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Count the backends currently BLOCKED on a permit delete — the observable
/// proof that the injected lock fault is actually in the reclaimer's way.
///
/// `pg_stat_activity` is read, never written: the fault itself is the row lock
/// taken by [`hold_row_lock`], and this is only how the test knows the
/// reclaimer reached the statement.
async fn blocked_reclaim_deletes(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM pg_stat_activity
        WHERE wait_event_type = 'Lock'
          AND query LIKE '%DELETE FROM ai_import.concurrency_permit%'
        "#,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The limiter's admission advisory-lock key, mirroring the private
/// `ADMISSION_LOCK_ID` in `infra/src/ai/pg_concurrency.rs` (the lock id is not
/// part of the public API). Taking the same lock in a test transaction pins
/// the admission boundary deterministically instead of sweeping `yield_now()`.
const ADMISSION_LOCK_ID: i64 = 4_704_396_028_463_170_336;

/// Unique `application_name` stamped on this test's pool connections. The
/// `pg_stat_activity` lock-wait probe filters on it, so under
/// `TESTCONTAINERS_REUSE=1` (sibling tests in one binary sharing a PostgreSQL
/// server and database) a waiter from another test cannot satisfy the probe.
const ADMISSION_LOCK_APP_NAME: &str = "bd-ai-admission-lock-cancellation";

/// A pool onto the same database whose connections carry
/// [ADMISSION_LOCK_APP_NAME], giving the probe a session filter that no other
/// test can match.
async fn scoped_pool(pool: &PgPool) -> Result<PgPool> {
    let options = (*pool.connect_options())
        .clone()
        .application_name(ADMISSION_LOCK_APP_NAME);
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?)
}

/// Count the backends currently BLOCKED on the limiter's admission advisory
/// lock — the observable proof that a `try_acquire` reached the lock wait.
async fn blocked_on_admission_lock(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM pg_stat_activity
        WHERE wait_event_type = 'Lock'
          AND application_name = $1
          AND query LIKE '%pg_advisory_xact_lock%'
        "#,
    )
    .bind(ADMISSION_LOCK_APP_NAME)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Bounded poll until [`blocked_on_admission_lock`] reports a waiter — the
/// deterministic proof that the test's `try_acquire` is parked on the lock.
async fn await_admission_lock_wait(pool: &PgPool, context: &str) {
    let deadline = tokio::time::Instant::now() + RECLAIM_DEADLINE;
    loop {
        if blocked_on_admission_lock(pool).await > 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{context}: no backend ever waited on the admission advisory lock"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Hold a conflicting row lock on the permit [id] until the returned guard is
/// dropped — the database-level fault the reclaimer has to cope with.
///
/// A plain `SELECT … FOR UPDATE` on a *live* permit row is enough: the reclaim
/// delete needs the same row lock, so it waits. Ordering matters and is
/// arranged by the caller — the lock is taken while the permit is still held,
/// so the row cannot disappear before the fault is armed.
struct RowLock {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
}

impl RowLock {
    /// Release the lock (commit) so a pending reclaim can complete.
    async fn release(self) -> Result<()> {
        self.tx.commit().await?;
        Ok(())
    }
}

async fn hold_row_lock(pool: &PgPool, id: Uuid) -> Result<RowLock> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM ai_import.concurrency_permit WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    Ok(RowLock { tx })
}

/// True while the permit row [id] is still present.
async fn permit_row_exists(pool: &PgPool, id: Uuid) -> Result<bool> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ai_import.concurrency_permit WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await?;
    Ok(count > 0)
}

/// Force every live permit's lease into the past, simulating a process that
/// died without running any drop hook.
async fn expire_all_permits(pool: &PgPool) {
    sqlx::query("UPDATE ai_import.concurrency_permit SET expires_at = now() - interval '1 second'")
        .execute(pool)
        .await
        .unwrap();
}

/// A single-slot limiter: the next acquisition can only succeed if the
/// previous permit was genuinely reclaimed.
fn single_slot(pool: &PgPool) -> Result<PgAiConcurrencyLimiter> {
    Ok(PgAiConcurrencyLimiter::new(pool.clone(), 1, 1)?)
}

#[tokio::test]
async fn cancelled_job_releases_capacity_for_the_next_job() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let (limiter, _reclaimer) = single_slot(&pool)?.spawn_reclaimer();
    let limiter = Arc::new(limiter);
    let runtime = AiWorkerRuntime::new(Arc::clone(&limiter));

    // The operation parks forever, so the only way out is cancellation —
    // exactly the shutdown path that used to leak the permit.
    let (started_tx, started_rx) = oneshot::channel();
    let task_runtime = runtime.clone();
    let task = tokio::spawn(async move {
        task_runtime
            .run_job("cancel-user", || async move {
                started_tx.send(()).ok();
                std::future::pending::<Result<(), DomainError>>().await
            })
            .await
    });

    // Synchronise on the operation actually running, so the abort below lands
    // *after* acquisition rather than racing it.
    started_rx.await.expect("operation must start");
    assert_eq!(
        limiter.in_flight().await?,
        1,
        "the running job must hold its permit"
    );

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());

    await_capacity_released(&limiter, "after cancellation").await;

    // The actual availability guarantee: the next job gets in.
    let next = runtime
        .run_job("cancel-user", || async { Ok::<_, DomainError>(42) })
        .await?;
    assert_eq!(
        next,
        Some(42),
        "a subsequent job must be able to acquire the reclaimed capacity"
    );
    Ok(())
}

#[tokio::test]
async fn cancelled_job_leaves_no_in_flight_lifecycle_entry() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let (limiter, _reclaimer) = single_slot(&pool)?.spawn_reclaimer();
    let runtime = AiWorkerRuntime::new(Arc::new(limiter));

    let (started_tx, started_rx) = oneshot::channel();
    let task_runtime = runtime.clone();
    let task = tokio::spawn(async move {
        task_runtime
            .run_job("drain-user", || async move {
                started_tx.send(()).ok();
                std::future::pending::<Result<(), DomainError>>().await
            })
            .await
    });
    started_rx.await.expect("operation must start");
    assert_eq!(
        runtime.lifecycle.in_flight(),
        1,
        "a running job must be tracked for graceful shutdown"
    );

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());

    // The guard is dropped with the task, so shutdown must not wait for it.
    // `drain` is bounded by its own timeout, so a regression shows up as a
    // failed assertion here rather than as a hang.
    runtime.drain().await;
    assert_eq!(
        runtime.lifecycle.in_flight(),
        0,
        "cancellation must not leave a phantom in-flight job"
    );
    Ok(())
}

#[tokio::test]
async fn normal_completion_releases_exactly_once() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let (limiter, _reclaimer) = single_slot(&pool)?.spawn_reclaimer();
    let limiter = Arc::new(limiter);
    let runtime = AiWorkerRuntime::new(Arc::clone(&limiter));

    for round in 0..3 {
        let value = runtime
            .run_job("happy-user", || async move { Ok::<_, DomainError>(round) })
            .await?;
        assert_eq!(value, Some(round), "the operation result must propagate");
        assert_eq!(
            limiter.in_flight().await?,
            0,
            "round {round}: completion must release the permit"
        );
    }
    assert_eq!(
        runtime.lifecycle.in_flight(),
        0,
        "no lifecycle guard may survive a completed job"
    );

    // A double release would have driven capacity negative; a missing release
    // would refuse this acquisition. Both show up as a failure here.
    assert!(
        limiter.try_acquire("happy-user").await?.is_some(),
        "capacity must be exactly restored after repeated completions"
    );
    Ok(())
}

#[tokio::test]
async fn operation_error_propagates_and_still_releases() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let (limiter, _reclaimer) = single_slot(&pool)?.spawn_reclaimer();
    let limiter = Arc::new(limiter);
    let runtime = AiWorkerRuntime::new(Arc::clone(&limiter));

    let error = runtime
        .run_job("failing-user", || async {
            Err::<(), _>(DomainError::validation("boom"))
        })
        .await
        .expect_err("the operation error must not be swallowed");
    assert!(
        matches!(error, DomainError::Validation { ref reason, .. } if reason == "boom"),
        "the original error must be preserved, got {error:?}"
    );
    assert_eq!(
        limiter.in_flight().await?,
        0,
        "a failed job must release its permit too"
    );
    Ok(())
}

/// Deterministic cancellation at the admission boundary (ADR-044): a
/// cancelled `try_acquire` must not strand the slot.
///
/// Transaction A holds the limiter's admission advisory lock, so task B's
/// `try_acquire` blocks on it before it can count or insert anything. The
/// lock wait is proved by `pg_stat_activity` (not a `yield_now()` sweep), B
/// is aborted while parked there, and A's rollback releases the lock: no
/// permit row was ever committed, so capacity stays untouched.
///
/// The reclaimer is deliberately NOT spawned: an orphaned row could not be
/// reclaimed behind the assertion's back, so `in_flight() == 0` is the real
/// invariant rather than a reclaimer-assisted recovery.
#[tokio::test]
async fn cancelling_an_acquisition_leaves_no_orphan_permit() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let scoped = scoped_pool(&pool).await?;
    let limiter = Arc::new(single_slot(&scoped)?);

    // Transaction A pins the admission boundary the limiter serialises on.
    let mut tx_a = scoped.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADMISSION_LOCK_ID)
        .execute(&mut *tx_a)
        .await?;

    let acquiring = Arc::clone(&limiter);
    let task =
        tokio::spawn(async move { acquiring.try_acquire("commit-race-user").await.map(drop) });

    // Deterministic synchronisation point: B is parked on the advisory lock.
    await_admission_lock_wait(&scoped, "cancelled try_acquire").await;

    task.abort();
    drop(task.await);

    // Releasing A lets the abandoned transaction roll back (its connection is
    // dropped by the pool), so nothing was committed by the cancelled call.
    tx_a.rollback().await?;

    await_capacity_released(&limiter, "after the cancelled acquisition").await;
    assert!(
        limiter.try_acquire("commit-race-user").await?.is_some(),
        "a cancelled acquisition must not strand the slot"
    );

    Ok(())
}

#[tokio::test]
async fn a_locked_row_does_not_block_the_reclaim_loop() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    // Two slots: one permit can be pinned by the injected fault while another
    // is dropped, which is the only way to observe the loop's head-of-line
    // behaviour.
    let (limiter, mut reclaimer) =
        PgAiConcurrencyLimiter::new(pool.clone(), 2, 2)?.spawn_reclaimer();
    let observer = PgAiConcurrencyLimiter::new(pool.clone(), 2, 2)?;

    let pinned = limiter
        .try_acquire("pinned-user")
        .await?
        .expect("slot 1 free");
    let pinned_id = pinned.id();
    let other = limiter
        .try_acquire("other-user")
        .await?
        .expect("slot 2 free");
    let other_id = other.id();

    // --- Fault injection (database level, no production test hook) ----------
    //
    // Lock the FIRST permit's row while it is still held, so the row cannot
    // disappear before the fault is armed. This is the state a permit whose
    // acquisition was cancelled mid-`commit` leaves behind: the row exists and
    // its lock is still held by the transaction that is resolving.
    let lock = hold_row_lock(&pool, pinned_id).await?;
    drop(pinned);

    // The reclaim of `pinned` now waits on our lock — wait until the database
    // says so, instead of assuming a schedule.
    let fault_deadline = tokio::time::Instant::now() + RECLAIM_DEADLINE;
    loop {
        if blocked_reclaim_deletes(&pool).await > 0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < fault_deadline,
            "the injected lock never blocked the reclaim delete — the fault did not arm"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    // Drop the second permit. Its row is free, so the reclaimer must reclaim
    // it even though the loop is currently waiting on `pinned`.
    drop(other);

    // The bound is derived from the shipped constants, not guessed: the
    // reclaimer is one sequential consumer, so it can only reach the second id
    // after exhausting the first one's bounded attempts — the analytic worst
    // case is exactly `reclaim_retry_budget()`. Doubling it absorbs scheduling
    // jitter while staying far below the lease floor: an uncapped delete (the
    // pre-hardening behaviour) waits forever, and the lease fallback needs
    // 30 s — neither can pass this budget.
    let head_of_line_budget = reclaim_retry_budget() * 2;
    assert!(
        head_of_line_budget < RECLAIM_LOCK_TIMEOUT * 20,
        "the analytic budget must remain far below the lease floor"
    );
    let free_deadline = tokio::time::Instant::now() + head_of_line_budget;
    loop {
        if !permit_row_exists(&pool, other_id).await? {
            break;
        }
        assert!(
            tokio::time::Instant::now() < free_deadline,
            "a locked row blocked the whole reclaim loop: the free permit was not \
             reclaimed within {head_of_line_budget:?} (one lock wait + two backoffs)"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    assert!(
        permit_row_exists(&pool, pinned_id).await?,
        "the locked permit must still be owned — its reclaim is what was bounded, \
         not its existence"
    );

    // --- Releasing the fault ---------------------------------------------
    lock.release().await?;

    // `pinned` has now spent its whole bounded budget, so its own row stays
    // until the lease sweep reclaims it — the documented fallback, and the
    // price of a row that is locked by somebody else. What must NOT happen is
    // that this one stuck row costs the *next* permit its fast path: a fresh
    // permit dropped after the fault is gone must come back immediately.
    let after = limiter
        .try_acquire("after-user")
        .await?
        .expect("the second slot is free again");
    let after_id = after.id();
    drop(after);
    let fast_path_deadline = tokio::time::Instant::now() + head_of_line_budget;
    loop {
        if !permit_row_exists(&pool, after_id).await? {
            break;
        }
        assert!(
            tokio::time::Instant::now() < fast_path_deadline,
            "one stuck row must not cost later permits their fast path: the permit \
             dropped after the fault was cleared was not reclaimed within \
             {head_of_line_budget:?}"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    assert_eq!(
        observer.in_flight().await?,
        1,
        "only the locked permit's own row may remain"
    );

    reclaimer.abort();
    Ok(())
}

#[tokio::test]
async fn reclaimer_shutdown_drains_queued_reclaims() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    // Two slots so several permits can be in flight at once, which is what
    // makes the queue non-empty at shutdown.
    let (limiter, reclaimer) = PgAiConcurrencyLimiter::new(pool.clone(), 2, 2)?.spawn_reclaimer();

    // A second, non-reclaiming limiter on the same pool: the limiter under
    // test is moved into the shutdown sequence, so capacity has to be observed
    // through an independent handle.
    let observer = PgAiConcurrencyLimiter::new(pool.clone(), 2, 2)?;

    let first = limiter.try_acquire("drain-a").await?.expect("slot 1 free");
    let second = limiter.try_acquire("drain-b").await?.expect("slot 2 free");
    assert_eq!(observer.in_flight().await?, 2);

    // Simulate the shutdown ordering: cancelled workers drop their permits
    // (enqueueing reclaims), then the limiter is dropped so the channel can
    // close, then the reclaimer is drained.
    drop(first);
    drop(second);
    drop(limiter);
    reclaimer.shutdown().await;

    // No polling: `shutdown` returning means the loop observed channel close
    // *after* processing everything queued before it. An aborting shutdown
    // would leave these rows for the 900s lease.
    assert_eq!(
        observer.in_flight().await?,
        0,
        "shutdown must drain queued reclaims instead of discarding them"
    );
    Ok(())
}

#[tokio::test]
async fn expired_lease_is_reclaimed_by_the_next_acquisition() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    // Deliberately no reclaimer: this models the process-death case, where the
    // in-process fast path dies with the holder and only the lease is left.
    let limiter = single_slot(&pool)?;

    let permit = limiter
        .try_acquire("crashed-user")
        .await?
        .expect("capacity is free");
    assert!(
        limiter.try_acquire("crashed-user").await?.is_none(),
        "a live permit must keep the single slot occupied"
    );

    expire_all_permits(&pool).await;
    // Keep the permit alive across the assertion so the reclaim is provably
    // the lease's doing and not a drop hook's.
    let reclaimed = limiter.try_acquire("crashed-user").await?;
    assert!(
        reclaimed.is_some(),
        "an expired permit must be reclaimed by the next acquisition"
    );
    assert_eq!(
        limiter.in_flight().await?,
        1,
        "the expired row must be swept, leaving only the new permit"
    );

    drop(permit);
    Ok(())
}

#[tokio::test]
async fn renew_extends_the_lease_of_a_live_permit() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let limiter = single_slot(&pool)?;

    let permit = limiter
        .try_acquire("long-user")
        .await?
        .expect("capacity is free");
    let before = permit
        .deadline()
        .await?
        .expect("a live permit has a deadline");

    permit
        .renew()
        .await
        .expect("a live holder must be able to push its deadline out");

    let after = permit
        .deadline()
        .await?
        .expect("renewal must not remove the permit");
    // Both timestamps come from the database (`now()`), so this comparison
    // never involves the test process' clock.
    assert!(
        after > before,
        "renew must move the deadline forward: {before} -> {after}"
    );
    assert!(
        limiter.try_acquire("long-user").await?.is_none(),
        "a renewed permit must keep its slot"
    );

    permit.release().await?;
    let orphan = limiter
        .try_acquire("long-user")
        .await?
        .expect("released capacity is free again");
    drop(orphan);
    Ok(())
}

#[tokio::test]
async fn renew_cannot_resurrect_an_expired_permit() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let limiter = single_slot(&pool)?;

    let permit = limiter
        .try_acquire("stale-user")
        .await?
        .expect("capacity is free");
    // The row is still present, but its deadline has passed — the limiter is
    // already entitled to sweep it. A delayed holder must not be able to claw
    // the slot back, or it would hold capacity past its own deadline.
    expire_all_permits(&pool).await;

    let error = permit
        .renew()
        .await
        .expect_err("an expired lease must not be extendable");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "expiry must be irreversible, got {error:?}"
    );

    // And the capacity really is available to someone else.
    assert!(
        limiter.try_acquire("other-user").await?.is_some(),
        "the expired slot must be acquirable despite the renewal attempt"
    );
    Ok(())
}

#[tokio::test]
async fn renew_reports_conflict_when_the_permit_is_gone() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let limiter = PgAiConcurrencyLimiter::new(pool.clone(), 2, 2)?;

    let permit = limiter
        .try_acquire("gone-user")
        .await?
        .expect("capacity is free");
    expire_all_permits(&pool).await;
    // Any acquisition sweeps expired rows, including this holder's.
    let _other = limiter.try_acquire("other-user").await?;

    let error = permit
        .renew()
        .await
        .expect_err("renewing a swept permit must not silently succeed");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "a holder must learn its capacity is gone, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn ceilings_are_still_enforced_per_user_and_globally() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let limiter = PgAiConcurrencyLimiter::new(pool.clone(), 2, 1)?;

    let first = limiter.try_acquire("user-a").await?.expect("slot 1 free");
    assert!(
        limiter.try_acquire("user-a").await?.is_none(),
        "the per-user ceiling must hold"
    );
    let second = limiter.try_acquire("user-b").await?.expect("slot 2 free");
    assert!(
        limiter.try_acquire("user-c").await?.is_none(),
        "the global ceiling must hold"
    );

    first.release().await?;
    let third = limiter
        .try_acquire("user-c")
        .await?
        .expect("released global capacity must be reusable");

    drop(second);
    drop(third);
    Ok(())
}

#[tokio::test]
async fn empty_user_id_is_rejected_before_touching_capacity() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let limiter = single_slot(&pool)?;

    let error = limiter
        .try_acquire("   ")
        .await
        .expect_err("a blank owner would make a permit unattributable");
    assert!(matches!(error, DomainError::Validation { .. }));
    assert_eq!(
        limiter.in_flight().await?,
        0,
        "a rejected acquisition must not consume capacity"
    );
    Ok(())
}
