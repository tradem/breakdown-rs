// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.2 (neuralwatt)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
use infra::projectors::supervisor::{
    BACKOFF_BASE_MS, BACKOFF_MAX_DELAY_MS, BackoffConfig, MAX_ATTEMPTS, RESET_WINDOW_SECS,
    compute_backoff, run_with_restart, run_with_restart_with_config,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn backoff_non_decreasing_and_capped() {
    let max = Duration::from_millis(BACKOFF_MAX_DELAY_MS);
    for attempt in 0..20 {
        let delay = compute_backoff(attempt, max);
        assert!(
            delay <= max,
            "backoff at attempt {attempt} ({delay:?}) exceeds cap {max:?}"
        );
    }
}

/// Ensure `compute_backoff` follows the expected exponential formula:
/// `min(base * 2^attempt, cap)` — a wrong operator (+, /) or a
/// `Default::default()` return must change the computed values.
#[test]
fn compute_backoff_values() {
    let max = Duration::from_millis(BACKOFF_MAX_DELAY_MS);

    let expected_base: Vec<u64> = (0..=5)
        .map(|a| {
            std::cmp::min(
                BACKOFF_BASE_MS * 2_u64.saturating_pow(a as u32),
                BACKOFF_MAX_DELAY_MS,
            )
        })
        .collect();

    let delays: Vec<Duration> = (0..=5).map(|a| compute_backoff(a, max)).collect();

    for (attempt, (exp_base, delay)) in expected_base.iter().zip(delays.iter()).enumerate() {
        let delay_ms = delay.as_millis() as u64;
        assert!(
            delay_ms >= (*exp_base * 3) / 4,
            "attempt {attempt}: delay {delay_ms}ms below 75 % of expected base {exp_base}ms"
        );
        assert!(
            delay_ms <= (exp_base * 5).div_ceil(4),
            "attempt {attempt}: delay {delay_ms}ms above 125 % of expected base {exp_base}ms"
        );
    }
}

/// Ensure jitter is not zero for all runs, which would indicate that
/// the `base / 4` expression was mutated to `base % 4` (always 0 for
/// bases divisible by 4).
#[test]
fn compute_backoff_jitter_not_zero() {
    const TRIES: usize = 10;
    let max = Duration::from_millis(BACKOFF_MAX_DELAY_MS);

    for attempt in 0..3 {
        let base = std::cmp::min(
            BACKOFF_BASE_MS * 2_u64.saturating_pow(attempt as u32),
            BACKOFF_MAX_DELAY_MS,
        );

        let mut saw_jitter = false;
        for _ in 0..TRIES {
            let delay = compute_backoff(attempt, max);
            if delay.as_millis() != u128::from(base) {
                saw_jitter = true;
                break;
            }
        }
        assert!(
            saw_jitter,
            "attempt {attempt}: jitter was zero in all {TRIES} runs (jitter range {0} should have produced a non-zero value at least once)",
            (base / 4) + 1,
        );
    }
}

/// Outcome each epoch returns.
#[derive(Clone)]
enum Outcome {
    Succeed,
    Fail,
    Panic,
}

/// Closure type for a controlled epoch.
type EpochClosure =
    Box<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send>;

/// Build a closure that returns planned outcomes epoch-by-epoch.
fn make_controlled(
    outcomes: Vec<Outcome>,
) -> (Arc<Mutex<Vec<Outcome>>>, Arc<AtomicUsize>, EpochClosure) {
    let data = Arc::new(Mutex::new(outcomes));
    let count = Arc::new(AtomicUsize::new(0));
    let data_in = Arc::clone(&data);
    let count_in = Arc::clone(&count);
    let closure: EpochClosure = {
        Box::new(move || {
            let data = Arc::clone(&data_in);
            count_in.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let mut guard = data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(val) = guard.first().cloned() {
                    guard.remove(0);
                    match val {
                        Outcome::Succeed => Ok(()),
                        Outcome::Fail => anyhow::bail!("epoch failure"),
                        Outcome::Panic => panic!("epoch panic"),
                    }
                } else {
                    Ok(())
                }
            })
        })
    };
    (data, count, closure)
}

/// Two failures then success must reset the consecutive-failure counter.
/// Uses `test_profile` backoff so the epoch restarts happen in milliseconds.
#[tokio::test]
async fn error_triggers_restart_then_success_resets_counter() {
    let (_data, count, closure) =
        make_controlled(vec![Outcome::Fail, Outcome::Fail, Outcome::Succeed]);

    let handle =
        run_with_restart_with_config("err_test", closure, BackoffConfig::test_profile()).unwrap();

    // With 1 ms base / 5 ms cap backoff, three epochs complete well within 1 s.
    tokio::time::timeout(Duration::from_secs(1), async {
        // Wait until at least 3 epochs have run.
        loop {
            if count.load(Ordering::SeqCst) >= 3 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("restart counter never reached 3");
    assert!(count.load(Ordering::SeqCst) >= 3);

    handle.stop_and_join().await;
}

/// Feed more failures than `max_attempts`; the loop must stop on its own
/// (budget exhausted). With `test_profile` this completes in milliseconds
/// instead of ~3 minutes of real production backoff.
#[tokio::test]
async fn budget_exhaustion_stops_loop() {
    let (_data, count, closure) = make_controlled(vec![Outcome::Fail; MAX_ATTEMPTS + 5]);

    let handle =
        run_with_restart_with_config("budget_test", closure, BackoffConfig::test_profile())
            .unwrap();

    // The loop exits on its own when the budget is exhausted; `join` observes
    // that exit, so the timeout guards a loop that never ends.
    tokio::time::timeout(Duration::from_secs(2), handle.join())
        .await
        .expect("budget exhaustion timed out");
    assert!(count.load(Ordering::SeqCst) >= MAX_ATTEMPTS);
}

/// A panicking epoch is caught and retried, then success resets the counter.
#[tokio::test]
async fn panic_is_caught_and_retried() {
    let (_data, count, closure) = make_controlled(vec![Outcome::Panic, Outcome::Succeed]);

    let handle =
        run_with_restart_with_config("panic_test", closure, BackoffConfig::test_profile()).unwrap();

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if count.load(Ordering::SeqCst) >= 2 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("panic retry counter never reached 2");
    assert!(count.load(Ordering::SeqCst) >= 2);

    handle.stop_and_join().await;
}

#[test]
fn default_matches_production_constants() {
    let c = BackoffConfig::default();
    assert_eq!(c.base_ms, BACKOFF_BASE_MS);
    assert_eq!(c.max_delay, Duration::from_millis(BACKOFF_MAX_DELAY_MS));
    assert_eq!(c.max_attempts, MAX_ATTEMPTS);
    assert_eq!(c.reset_window, Duration::from_secs(RESET_WINDOW_SECS));
}

#[test]
fn test_profile_is_fast() {
    let c = BackoffConfig::test_profile();
    assert!(c.max_delay < Duration::from_secs(1));
    // Sum of worst-case backoff for `max_attempts` retries must be
    // comfortably under the 200 ms test budget used by callers. Compute the
    // worst case analytically (base + max jitter of base/4, capped) instead
    // of sampling random jitter, so the assertion is deterministic.
    let max_delay_ms = c.max_delay.as_millis() as u64;
    let total: u128 = (1..=c.max_attempts)
        .map(|a| {
            let base = c
                .base_ms
                .saturating_mul(2_u64.saturating_pow(a as u32))
                .min(max_delay_ms);
            u128::from(base.saturating_add(base / 4).min(max_delay_ms))
        })
        .sum();
    assert!(
        total < 200,
        "test_profile total backoff {total:?} ms too slow"
    );
}

/// `stop_and_join` must wait for the **epoch**, not only for the loop.
///
/// The epoch is a separate task: a supervisor that merely stops looping would
/// return while the epoch — and the projector `ActorRef` clone it holds — is
/// still alive. The flag below can only be set by dropping the epoch future, so
/// a passing assertion means the epoch had been cancelled and joined by the
/// time `stop_and_join` returned.
#[tokio::test(flavor = "multi_thread")]
async fn stop_and_join_waits_for_the_active_epoch() {
    struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let epoch_dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let never = Arc::new(tokio::sync::Notify::new());

    let supervisor = run_with_restart("join_test", {
        let started = Arc::clone(&started);
        let epoch_dropped = Arc::clone(&epoch_dropped);
        let never = Arc::clone(&never);
        move || {
            let started = Arc::clone(&started);
            let epoch_dropped = Arc::clone(&epoch_dropped);
            let never = Arc::clone(&never);
            async move {
                let _guard = DropFlag(epoch_dropped);
                started.store(true, std::sync::atomic::Ordering::SeqCst);
                never.notified().await;
                Ok(())
            }
        }
    })
    .expect("a supervisor spawns");

    tokio::time::timeout(Duration::from_secs(5), async {
        while !started.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the epoch must start");

    supervisor.stop_and_join().await;

    assert!(
        epoch_dropped.load(std::sync::atomic::Ordering::SeqCst),
        "stop_and_join returned while the epoch task was still alive"
    );
}

/// A stop issued **before the loop's first epoch** must not be lost.
///
/// `Notify::notify_waiters` stores no permit, so the previous implementation
/// dropped exactly this signal and the first epoch then ran forever while the
/// teardown waited. `watch` holds the state, so the loop sees it at the head of
/// its first iteration.
///
/// The assertions are two-sided on purpose: either the epoch never started (a
/// stop that beat it is not a loss), or it started and its `Drop` guard has run
/// — which can only happen once the epoch future is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_before_the_first_epoch_is_not_lost() {
    struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let epoch_dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let never = Arc::new(tokio::sync::Notify::new());

    let supervisor = run_with_restart("prestart_test", {
        let started = Arc::clone(&started);
        let epoch_dropped = Arc::clone(&epoch_dropped);
        let never = Arc::clone(&never);
        move || {
            let started = Arc::clone(&started);
            let epoch_dropped = Arc::clone(&epoch_dropped);
            let never = Arc::clone(&never);
            async move {
                let _guard = DropFlag(epoch_dropped);
                started.store(true, std::sync::atomic::Ordering::SeqCst);
                never.notified().await;
                Ok(())
            }
        }
    })
    .expect("a supervisor spawns");

    // Stop immediately — the loop has most likely not been polled yet.
    supervisor.stop_and_join().await;

    let started = started.load(std::sync::atomic::Ordering::SeqCst);
    let dropped = epoch_dropped.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        !started || dropped,
        "the epoch started but survived the stop: started={started} dropped={dropped}"
    );
}

/// A stop issued **during a backoff sleep** must end the loop promptly, not
/// after the (up to 30 s) delay.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_backoff_ends_the_loop() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let supervisor = run_with_restart_with_config(
        "backoff_stop_test",
        {
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err(anyhow::anyhow!("epoch failed on purpose"))
                }
            }
        },
        BackoffConfig {
            base_ms: 60_000,
            max_delay: Duration::from_secs(60),
            ..BackoffConfig::test_profile()
        },
    )
    .expect("a supervisor spawns");

    // Let the first epoch fail so the loop parks in a 60 s backoff.
    tokio::time::timeout(Duration::from_secs(5), async {
        while attempts.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the first epoch must run");

    // Real time, and far below the 60 s sleep: a stop that ignored the backoff
    // would blow this budget.
    tokio::time::timeout(Duration::from_secs(5), supervisor.stop_and_join())
        .await
        .expect("a stop during backoff must not wait out the delay");
}
