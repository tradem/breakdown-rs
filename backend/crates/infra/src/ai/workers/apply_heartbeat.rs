// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use breakdown_core::ai::{AiImportJobId, AiImportQueue, ApplyProgress, ApplyRunId};
use std::sync::Arc;

/// Heartbeat cadence of one apply run's progress payload (issue #800 #3).
///
/// A quarter of the stream's staleness window: four consecutive missed
/// heartbeats still leave the run looking live, while a payload that stops
/// moving really does mean the process is gone. Derived from
/// [`ApplyProgress::STALE_AFTER`] rather than a second literal, so retuning the
/// window retunes the cadence with it.
pub(in crate::ai) fn apply_heartbeat_interval() -> std::time::Duration {
    // `STALE_AFTER` is a fixed positive constant, so the conversion cannot
    // fail; the fallback keeps the function panic-free regardless.
    std::time::Duration::try_from(ApplyProgress::STALE_AFTER)
        .unwrap_or(std::time::Duration::from_secs(600))
        / 4
}

/// Refresh an apply run's payload while the row phase is in flight (issue #800
/// #3).
///
/// Why it exists: `ApplyProgress::is_stale_at` judges a run by the payload's
/// `updated_at`, which the worker only writes per **completed** row. A single
/// row that legitimately takes longer than the staleness window (a scene with
/// several character/outfit creates) therefore made the apply stream classify a
/// live run as finished, emit its final `null` frame and close while the `POST`
/// was still running.
///
/// The heartbeat keeps writing the counters the row loop publishes (through a
/// `watch` channel, so the task never re-reads the database and never sees a
/// half-updated counter) with a fresh `updated_at`. Staleness means "the process
/// is gone" again. Every write is run-scoped, so a superseded run's heartbeat
/// cannot touch the current run's payload.
pub(in crate::ai) struct ApplyRunHeartbeat {
    pub(in crate::ai::workers) handle: tokio::task::JoinHandle<()>,
}

impl ApplyRunHeartbeat {
    pub(in crate::ai) fn spawn<Q>(
        queue: Arc<Q>,
        id: AiImportJobId,
        run_id: ApplyRunId,
        mut progress: tokio::sync::watch::Receiver<ApplyProgress>,
    ) -> Self
    where
        Q: AiImportQueue + 'static,
    {
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(apply_heartbeat_interval());
            // A missed tick must not produce a burst of catch-up writes.
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // The first tick is immediate; the caller just published, so skip it.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                // Cloned out of the channel before the await: the guard must not
                // be held across it.
                let mut frame = progress.borrow_and_update().clone();
                frame.updated_at = jiff::Timestamp::now();
                if let Err(error) = queue.mark_apply_progress(id, run_id, Some(&frame)).await {
                    // Advisory, exactly like every other progress write: a lost
                    // heartbeat costs a stale bar, never a broken apply.
                    tracing::warn!(
                        job_id = %id.as_uuid(),
                        run_id = %run_id.as_uuid(),
                        %error,
                        "AI import apply heartbeat write failed; continuing the apply"
                    );
                }
            }
        });
        Self { handle }
    }
}

impl Drop for ApplyRunHeartbeat {
    fn drop(&mut self) {
        // Aborting (rather than signalling) is enough: the task's only job is a
        // write the run-scoped guard repeats if needed, and `Drop` cannot await.
        self.handle.abort();
    }
}

/// Clear an apply run's progress if the run is dropped mid-flight (issue #800
/// #4).
///
/// When a client disconnects, hyper drops the handler future and the apply stops
/// where it is — but the last `Applying` payload would stay on the job and read
/// as `Running` until the staleness window expired. This guard closes that
/// window: it clears the run's own payload when it is dropped without being
/// disarmed.
///
/// The clear is conditional on the run identity, which is exactly why it can be
/// written at all: a superseded run's deferred clear is a no-op, so it can never
/// remove a newer run's progress. `Drop` cannot await, so the write is handed to
/// the runtime; the apply itself is never detached — only this one clear is.
pub(in crate::ai) struct ApplyRunGuard<Q: AiImportQueue + 'static> {
    pub(in crate::ai::workers) queue: Arc<Q>,
    pub(in crate::ai::workers) id: AiImportJobId,
    pub(in crate::ai::workers) run_id: ApplyRunId,
    pub(in crate::ai::workers) armed: bool,
}

impl<Q: AiImportQueue + 'static> ApplyRunGuard<Q> {
    pub(in crate::ai) fn new(queue: Arc<Q>, id: AiImportJobId, run_id: ApplyRunId) -> Self {
        Self {
            queue,
            id,
            run_id,
            armed: true,
        }
    }

    /// The run ended on its normal path and has already cleared its own
    /// progress: nothing left to do if the future is dropped afterwards.
    pub(in crate::ai::workers) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl<Q: AiImportQueue + 'static> Drop for ApplyRunGuard<Q> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let queue = Arc::clone(&self.queue);
        let id = self.id;
        let run_id = self.run_id;
        // `Drop` cannot await: hand the one clear to the runtime. Outside a
        // runtime there is nothing to hand it to, and the payload simply falls
        // back to the staleness window (the pre-#800 behaviour).
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    if let Err(error) = queue.mark_apply_progress(id, run_id, None).await {
                        tracing::warn!(
                            job_id = %id.as_uuid(),
                            run_id = %run_id.as_uuid(),
                            %error,
                            "failed to clear the AI import apply progress of a dropped run"
                        );
                    }
                });
            }
            Err(_) => {
                tracing::warn!(
                    job_id = %id.as_uuid(),
                    run_id = %run_id.as_uuid(),
                    "AI import apply run dropped outside a runtime; \
                     its progress will expire with the staleness window"
                );
            }
        }
    }
}
