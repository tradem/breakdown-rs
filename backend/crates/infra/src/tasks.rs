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

/// A spawned task that is aborted when this guard is dropped.
///
/// Use it for background loops that would otherwise outlive the composition that
/// started them: the report-archive worker's poll and reconcile loops, and the
/// Vault token renewal. A loop that must *drain* before it ends (the AI import
/// workers, the permit reclaimer) needs a shutdown signal instead — see
/// `crate::ai::worker_loop::idle_or_stop` and `PermitReclaimer::abort_and_join`.
#[derive(Debug)]
pub struct AbortOnDrop {
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl AbortOnDrop {
    /// Own `handle`, aborting its task when the guard is dropped.
    #[must_use]
    pub fn new(handle: tokio::task::JoinHandle<()>) -> Self {
        Self {
            handle: Some(handle),
        }
    }

    /// Abort the task now. Idempotent; dropping the guard afterwards is a no-op.
    pub fn abort(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AbortOnDrop;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// CodeRabbit review, PR #1060: holding (or dropping) a bare `JoinHandle`
    /// detaches the task, so a "keepalive" list of them stopped nothing. The
    /// guard has to abort on drop — this is the property the composition root's
    /// supervisor list claims.
    #[tokio::test]
    async fn dropping_the_guard_aborts_the_task() {
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let guard = AbortOnDrop::new(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            flag.store(true, Ordering::SeqCst);
        }));

        drop(guard);
        // One scheduler turn: the abort is delivered, the sleep never completes.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !finished.load(Ordering::SeqCst),
            "an aborted task must not reach its body"
        );
    }

    /// The explicit `abort()` must be equivalent, and idempotent.
    #[tokio::test]
    async fn abort_is_idempotent() {
        let mut guard = AbortOnDrop::new(tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }));
        guard.abort();
        guard.abort();
        drop(guard);
    }
}
