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
        if let Err(err) = handle.await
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
