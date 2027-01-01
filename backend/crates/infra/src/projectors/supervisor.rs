// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::Result;
use tokio::time::sleep;

/// A supervised projector loop, owned by whoever spawned it.
///
/// Owning it keeps the loop alive; [`Supervisor::stop_and_join`] stops it and
/// **waits** for the active epoch to end, so a caller that must know the
/// projector has stopped can know it. `Drop` is the safety net: it requests the
/// stop and aborts, which is deliberately not a join (a `Drop` cannot await).
///
/// This exists because the old shape returned a bare `JoinHandle` that the
/// projector spawners dropped: dropping a `JoinHandle` detaches the task, so a
/// projector outlived `BootedApp` and kept consuming events after teardown
/// (CodeRabbit review, PR #1060 / issue #1066).
#[must_use = "dropping a Supervisor aborts its projector loop instead of stopping it"]
pub struct Supervisor {
    handle: Option<tokio::task::JoinHandle<()>>,
    /// A `watch` channel, not a `Notify`: `Notify::notify_waiters` stores no
    /// permit, so a stop issued before the loop created its `notified()` future
    /// — or while it is in a backoff sleep — is LOST and teardown then waits on
    /// an epoch that will run forever. `watch` holds the state instead, so the
    /// loop sees `true` whenever it looks (CodeRabbit review, PR #1060).
    stop: tokio::sync::watch::Sender<bool>,
}

impl Supervisor {
    /// Request the stop and wait until the loop — including its active epoch —
    /// has ended.
    pub async fn stop_and_join(mut self) {
        // Ignore the result: a closed receiver means the loop already exited.
        if self.stop.send(true).is_err() {
            tracing::debug!("projector supervisor already stopped");
        }
        if let Some(handle) = self.handle.take()
            && let Err(err) = handle.await
            && !err.is_cancelled()
        {
            tracing::warn!(error = %err, "projector supervisor ended abnormally");
        }
    }
}

impl Supervisor {
    /// Wait for the loop to end **on its own** (budget exhausted), without
    /// requesting a stop. Supervision wants to observe that exit, not cause it.
    pub async fn join(mut self) {
        if let Some(handle) = self.handle.take()
            && let Err(err) = handle.await
            && !err.is_cancelled()
        {
            tracing::warn!(error = %err, "projector supervisor ended abnormally");
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if self.stop.send(true).is_err() {
            tracing::debug!("projector supervisor already stopped");
        }
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

/// Aborts the epoch task if the supervisor is cancelled or panics mid-`await`.
///
/// Without this, aborting the supervisor while it awaits its epoch drops the
/// epoch `JoinHandle` — which detaches the epoch instead of killing it, leaving
/// the projector's `ActorRef` clone (and the subscription) alive.
struct EpochGuard<T>(Option<tokio::task::JoinHandle<T>>);

impl<T> Drop for EpochGuard<T> {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// How many supervised loops — and supervised epoch tasks — are alive right now
/// (test instrumentation).
///
/// Issue #1066's acceptance criterion is a test that boots the composed app,
/// tears it down and asserts every supervised task is finished — and a finished
/// `tokio` task leaves nothing to inspect. Counting at spawn and at completion
/// (normal exit, [`Supervisor::stop_and_join`], or an abort) is the smallest
/// hook that turns that claim into an assertion.
///
/// Two counters, because they answer different questions. A loop outlives its
/// epochs by design (it spawns the next one after a backoff), so counting loops
/// alone cannot tell a **joined** epoch from an **aborted-but-still-running**
/// one: `EpochGuard::drop` requests an abort and returns, and the task runs on
/// until the runtime schedules it to observe the cancellation, holding its
/// projector `ActorRef` clone and its subscription in the meantime. The
/// acceptance criterion is that no such task is left, so epoch tasks are counted
/// in their own right.
///
/// It is *observability only*: nothing joins through it, and release builds
/// contain none of it. Supervision proper is ownership — every spawner hands
/// its [`Supervisor`] back to the caller, so the composition root owns exactly
/// the loops its own boot started (issue #1066, follow-up 4).
#[cfg(feature = "test-support")]
pub mod live_loops {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static EPOCHS: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn spawned() {
        LIVE.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn finished() {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }

    pub(crate) fn epoch_spawned() {
        EPOCHS.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn epoch_finished() {
        EPOCHS.fetch_sub(1, Ordering::SeqCst);
    }

    /// How many supervised loops are alive right now.
    #[must_use]
    pub fn count() -> usize {
        LIVE.load(Ordering::SeqCst)
    }

    /// How many supervised **epoch tasks** are alive right now.
    ///
    /// Zero after a joined teardown. A dropped `Supervisor` aborting its loop
    /// would leave this above zero for a while (see the module doc), which is
    /// exactly the leak [`count`] cannot see.
    #[must_use]
    pub fn epochs() -> usize {
        EPOCHS.load(Ordering::SeqCst)
    }
}

/// Counts a supervisor loop for its whole life, including cancellation.
///
/// The guard is created at spawn and moved into the spawned future, so it drops
/// on every exit — the loop returning, `stop_and_join` completing, or the task
/// being aborted. A counter that only decremented in the loop body would report
/// an aborted loop as still alive, which is the one state this hook exists to
/// rule out.
struct LiveLoopGuard;

impl LiveLoopGuard {
    fn new() -> Self {
        #[cfg(feature = "test-support")]
        live_loops::spawned();
        Self
    }
}

impl Drop for LiveLoopGuard {
    fn drop(&mut self) {
        #[cfg(feature = "test-support")]
        live_loops::finished();
    }
}

/// The same hook for one **epoch task**.
///
/// Created just before the task is spawned and moved into its future, so every
/// exit path decrements: the epoch returning, the loop aborting it through
/// [`EpochGuard`], and a task cancelled before its first poll.
struct LiveEpochGuard;

impl LiveEpochGuard {
    fn new() -> Self {
        #[cfg(feature = "test-support")]
        live_loops::epoch_spawned();
        Self
    }
}

impl Drop for LiveEpochGuard {
    fn drop(&mut self) {
        #[cfg(feature = "test-support")]
        live_loops::epoch_finished();
    }
}

/// Base delay for exponential backoff (milliseconds).
///
/// The millisecond view of [`crate::retry::BACKOFF_BASE`]: since issue #925 the
/// formula lives in the shared retry core, and this constant plus the assertion
/// below keep the projector's documented base from drifting away from it.
pub const BACKOFF_BASE_MS: u64 = 500;

const _: () = assert!(
    BACKOFF_BASE_MS as u128 == crate::retry::BACKOFF_BASE.as_millis(),
    "the projector base and the retry core base must be the same delay"
);

/// Maximum backoff delay (milliseconds).
pub const BACKOFF_MAX_DELAY_MS: u64 = 30_000;

/// Maximum consecutive failures before the projector gives up.
pub const MAX_ATTEMPTS: usize = 10;

/// Duration a successful epoch must run before the consecutive-failure
/// counter is reset on the next failure.
pub const RESET_WINDOW_SECS: u64 = 300;

/// Tunable backoff parameters for [`run_with_restart`].
///
/// Production code uses [`BackoffConfig::default`] (slow exponential
/// backoff up to 30 s).  Tests use [`BackoffConfig::test_profile`] so a
/// 10-attempt budget exhaustion completes in milliseconds instead of
/// minutes — without duplicating the supervisor loop.
#[derive(Clone, Copy, Debug)]
pub struct BackoffConfig {
    /// Base delay in milliseconds; the `attempt`-th retry waits roughly
    /// `base_ms * 2^attempt` (capped at `max_delay`), plus jitter.
    pub base_ms: u64,
    /// Upper bound for a single backoff delay.
    pub max_delay: Duration,
    /// Consecutive failures before the supervisor gives up and the loop exits.
    pub max_attempts: usize,
    /// How long a successful epoch must run before the next failure resets the
    /// consecutive-failure counter.
    pub reset_window: Duration,
}

impl Default for BackoffConfig {
    fn default() -> Self {
        Self {
            base_ms: BACKOFF_BASE_MS,
            max_delay: Duration::from_millis(BACKOFF_MAX_DELAY_MS),
            max_attempts: MAX_ATTEMPTS,
            reset_window: Duration::from_secs(RESET_WINDOW_SECS),
        }
    }
}

impl BackoffConfig {
    /// Fast profile for unit/integration tests — tiny delays so a multi-attempt
    /// budget exhaustion completes in milliseconds instead of ~3 minutes.
    /// **Never use in production** — production supervisor loops must use
    /// [`BackoffConfig::default`].
    #[doc(hidden)]
    pub fn test_profile() -> Self {
        Self {
            base_ms: 1,
            max_delay: Duration::from_millis(5),
            max_attempts: MAX_ATTEMPTS,
            reset_window: Duration::from_secs(60),
        }
    }

    /// Compute the delay for a given 0-indexed attempt with exponential
    /// backoff, cap, and random jitter.
    ///
    /// The formula itself lives in the shared retry core (issue #925) so the
    /// projector, the photo sagas and the provider adapters cannot drift apart;
    /// this method keeps the config-aware entry point its callers use.
    pub fn compute_backoff(&self, attempt: usize) -> Duration {
        crate::retry::Backoff::EqualJitter {
            base: Duration::from_millis(self.base_ms),
            max: self.max_delay,
        }
        .delay(attempt)
    }
}

/// Compute the delay for a given attempt (0-indexed) with exponential
/// backoff, cap, and random jitter, using production defaults.
///
/// Kept `pub` for direct formula unit tests. Runtime callers should go
/// through [`BackoffConfig::compute_backoff`] so their config is honoured.
pub fn compute_backoff(attempt: usize, max: Duration) -> Duration {
    crate::retry::Backoff::EqualJitter {
        base: crate::retry::BACKOFF_BASE,
        max,
    }
    .delay(attempt)
}

/// Spawn a supervised projector subscription loop with production backoff.
///
/// The supplied closure `make_epoch` builds the SierraDB subscription +
/// calls `stream.run()`.  On `Err` or panic the loop restarts from the
/// projector's checkpoint after an exponential-backoff delay, up to
/// [`MAX_ATTEMPTS`] consecutive failures.
///
/// Returns a [`Supervisor`] that owns the loop: holding it keeps the loop
/// alive, and [`Supervisor::stop_and_join`] stops it and waits for the epoch.
pub fn run_with_restart<F, Fut>(category: &'static str, make_epoch: F) -> Result<Supervisor>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    run_with_restart_with_config(category, make_epoch, BackoffConfig::default())
}

/// Like [`run_with_restart`] but with an explicit [`BackoffConfig`], so tests
/// can run with millisecond backoff instead of the production 30 s cap.
pub fn run_with_restart_with_config<F, Fut>(
    category: &'static str,
    make_epoch: F,
    config: BackoffConfig,
) -> Result<Supervisor>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let live = LiveLoopGuard::new();
    let handle = tokio::spawn(async move {
        // Owned by the future, so `finished()` also covers an abort before the
        // first poll of the loop below.
        let _live = live;
        supervisor_loop(category, make_epoch, config, stop_rx).await;
    });
    Ok(Supervisor {
        handle: Some(handle),
        stop: stop_tx,
    })
}

async fn supervisor_loop<F, Fut>(
    category: &'static str,
    make_epoch: F,
    config: BackoffConfig,
    mut stop: tokio::sync::watch::Receiver<bool>,
) where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let mut consecutive_failures: usize = 0;
    let mut long_success_occurred: bool = false;

    loop {
        // Checked at the head, so a stop issued before the first epoch runs is
        // observed even though no `changed()` future exists yet.
        if *stop.borrow() || stop.has_changed().is_err() {
            tracing::info!(
                projector.category = category,
                "projector subscription stopped before its next epoch"
            );
            return;
        }

        tracing::info!(
            projector.category = category,
            "starting projector subscription stream"
        );

        let started_at = Instant::now();
        let epoch_fut = make_epoch();
        // Owned by the epoch task itself: the counter drops when the task's
        // future drops, which is the only moment the epoch's `ActorRef` clone
        // and its subscription are really gone.
        let epoch_live = LiveEpochGuard::new();

        let mut epoch = EpochGuard(Some(tokio::spawn(async move {
            let _live = epoch_live;
            epoch_fut.await
        })));
        let Some(epoch_handle) = epoch.0.as_mut() else {
            return;
        };

        // `None` = a stop arrived (either a `true` from `stop_and_join`, or the
        // sender is gone because the owning `Supervisor` was dropped).
        let outcome: Option<Result<anyhow::Result<()>, tokio::task::JoinError>> = tokio::select! {
            biased;
            _changed = stop.changed() => None,
            result = &mut *epoch_handle => Some(result),
        };

        let Some(result) = outcome else {
            // Stop requested: cancel the epoch AND join it, so the projector's
            // `ActorRef` clone and its subscription are gone by the time the
            // caller returns (`EpochGuard::drop` covers the cancelled case).
            if let Some(handle) = epoch.0.take() {
                handle.abort();
                // The epoch is being cancelled, so its `JoinError` is the
                // expected outcome; anything else is worth knowing about.
                if let Err(err) = handle.await
                    && !err.is_cancelled()
                {
                    tracing::warn!(
                        projector.category = category,
                        error = %err,
                        "projector epoch ended abnormally while stopping"
                    );
                }
            }
            tracing::info!(
                projector.category = category,
                "projector subscription stopped on shutdown"
            );
            return;
        };

        match result {
            Ok(Ok(())) => {
                if started_at.elapsed() >= config.reset_window {
                    long_success_occurred = true;
                }
                consecutive_failures = 0;
            }

            Ok(Err(err)) => {
                if long_success_occurred {
                    long_success_occurred = false;
                    consecutive_failures = 0;
                }
                consecutive_failures += 1;

                if consecutive_failures >= config.max_attempts {
                    tracing::error!(
                        projector.category = category,
                        error = %err,
                        "projector subscription budget exhausted, stopping"
                    );
                    return;
                }

                let delay = config.compute_backoff(consecutive_failures);
                tracing::warn!(
                    projector.category = category,
                    attempt = consecutive_failures,
                    delay_ms = delay.as_millis(),
                    error = %err,
                    "restarting projector subscription after error"
                );
                if wait_or_stop(delay, &mut stop).await {
                    tracing::info!(
                        projector.category = category,
                        "projector subscription stopped during backoff"
                    );
                    return;
                }
            }

            Err(join_err) => {
                let payload = join_err.to_string();
                if long_success_occurred {
                    long_success_occurred = false;
                    consecutive_failures = 0;
                }
                consecutive_failures += 1;

                if consecutive_failures >= config.max_attempts {
                    tracing::error!(
                        projector.category = category,
                        error = %payload,
                        "projector subscription budget exhausted after panic, stopping"
                    );
                    return;
                }

                let delay = config.compute_backoff(consecutive_failures);
                tracing::warn!(
                    projector.category = category,
                    attempt = consecutive_failures,
                    delay_ms = delay.as_millis(),
                    error = %payload,
                    "restarting projector subscription after panic"
                );
                if wait_or_stop(delay, &mut stop).await {
                    tracing::info!(
                        projector.category = category,
                        "projector subscription stopped during backoff"
                    );
                    return;
                }
            }
        }
    }
}

/// Sleep for `delay`, returning `true` as soon as a stop is requested.
///
/// A backoff sleep is up to 30 s, so a teardown that waited it out would be slow
/// for no reason — and a `Notify`-style signal would be lost entirely.
async fn wait_or_stop(delay: Duration, stop: &mut tokio::sync::watch::Receiver<bool>) -> bool {
    tokio::select! {
        biased;
        _changed = stop.changed() => true,
        () = sleep(delay) => false,
    }
}
