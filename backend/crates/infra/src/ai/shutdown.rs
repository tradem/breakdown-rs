// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

#[cfg(test)]
#[path = "shutdown_tests.rs"]
mod shutdown_tests;

/// Graceful-shutdown budget for draining in-flight AI import jobs. A stuck
/// worker must not block shutdown forever (the orchestrator would SIGKILL).
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(15);

/// Tracks jobs that have been claimed but have not yet reached a terminal
/// queue transition. Shutdown waits for this count to reach zero.
#[derive(Clone, Default)]
pub struct AiWorkerLifecycle {
    // The counter is the lifecycle's whole point: the orchestrator clones the
    // handle while every guard must decrement the SAME counter on drop, so a
    // plain `usize` would count per clone (non-DI shared state, AGENTS.md §1).
    in_flight: Arc<AtomicUsize>, // ast-grep-ignore: arc-non-di-container
    drained: Arc<Notify>,
}

impl AiWorkerLifecycle {
    pub fn start_job(&self) -> AiJobGuard {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        AiJobGuard {
            in_flight: Arc::clone(&self.in_flight),
            drained: Arc::clone(&self.drained),
        }
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Wait until every claimed job has dropped its guard after a terminal
    /// success, failure, or dead-letter transition. Bounded by [`DRAIN_TIMEOUT`]
    /// so a job that never reaches a terminal state cannot block shutdown
    /// indefinitely.
    pub async fn drain(&self) {
        let deadline = tokio::time::sleep(DRAIN_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            // Create and pin the Notified future BEFORE checking in_flight: a
            // guard dropped between the count check and future creation would
            // lose its notify_waiters and make drain wait the full timeout with
            // no jobs remaining.
            let notified = self.drained.notified();
            tokio::pin!(notified);
            if self.in_flight() == 0 {
                return;
            }
            tokio::select! {
                () = &mut notified => {}
                () = &mut deadline => {
                    tracing::warn!(
                        in_flight = self.in_flight(),
                        "AI import drain timed out; proceeding with shutdown"
                    );
                    return;
                }
            }
        }
    }
}

pub struct AiJobGuard {
    // The guard holds its own handle to the lifecycle's counter (see above) so
    // the decrement happens even if the lifecycle itself is already dropped.
    in_flight: Arc<AtomicUsize>, // ast-grep-ignore: arc-non-di-container
    drained: Arc<Notify>,
}

impl Drop for AiJobGuard {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
        self.drained.notify_waiters();
    }
}
