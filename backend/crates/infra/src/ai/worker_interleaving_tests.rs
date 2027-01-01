// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Deterministic multi-worker interleaving tests for the AI import pipeline
//! (issue #1180).
//!
//! The scenario pinned here is the lease-loss window during an in-attempt
//! retry backoff: Worker A's first paid request fails retryably, Worker B
//! claims the same job while A is mid-attempt, and A's heartbeat observes the
//! lost claim (an owner-fenced `mark_running` answering `Conflict`) while A
//! sleeps before attempt 2.
//!
//! Everything is deterministic by construction:
//!
//! * the lease loss is triggered by an ownership flip inside the first paid
//!   request — an explicit atomic/queue state change, never a timing guess;
//! * the backoff wait is a provider `Retry-After` hint (5 s) that is strictly
//!   longer than the heartbeat renewal interval (1 s), so on the paused clock
//!   the renewal tick provably precedes the retry wake-up;
//! * the queue is owner-fenced like the PostgreSQL adapter, so "did not
//!   overwrite Worker B's state" is asserted on the write journal.

use breakdown_core::ai::views::ProviderHold;
use breakdown_core::ai::{
    AiImportEnqueueRequest, AiImportEnqueueResult, AiImportJob, AiImportJobId, AiImportProgress,
    AiImportQueue, AiPreviewStore, DocumentKind, DraftScene, HoldEvidence, JobStatus,
    LlmCallOutcome, LlmCallUsage, LlmChatRequest, LlmClient, LlmProvider, ScriptContext,
    SourceFormat, Telemetry,
};
use breakdown_core::error::DomainError;
use breakdown_core::shared::UserId;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;

use super::{ScriptImportWorker, claim_lost_error};
use crate::ai::pdf_inspector::PdfInspectorExtractor;

/// An owner-fenced in-memory queue that journals every lifecycle write.
struct InterleaveQueue {
    job: AiImportJob,
    /// The single owner of the claim, mirroring the PostgreSQL owner fence.
    owner: Mutex<String>,
    lease: Duration,
    /// `(method, worker_id)` for every lifecycle write that reached the queue.
    writes: Mutex<Vec<(&'static str, String)>>,
    /// When set, the next accepted `mark_progress` hands the job to this owner
    /// — the deterministic stand-in for "Worker B reclaimed the job while A was
    /// still working" (issue #1188): the flip lands after A's last fenced write
    /// and before its next paid call.
    handover_on_progress: Mutex<Option<String>>,
}

impl InterleaveQueue {
    fn new(lease: Duration, owner: &str) -> Self {
        let id = AiImportJobId::new();
        Self {
            job: AiImportJob {
                provider: None,
                model: None,
                provider_hold: None,
                id,
                user_id: UserId::from_sub("test-user"),
                document_kind: DocumentKind::Script,
                source_format: SourceFormat::Pdf,
                block_id: None,
                dedup_key: format!("dedup-{}", id.as_uuid()),
                document_digest: "digest".into(),
                source_handle: "handle".into(),
                status: JobStatus::Running,
                preview_handle: None,
                last_error: None,
                retries: 0,
                progress: None,
                next_attempt_at: None,
                attempts: Vec::new(),
                max_retries: 5,
                created_at: jiff::Timestamp::now(),
                updated_at: jiff::Timestamp::now(),
                telemetry: None,
                cost: None,
                source_file_name: None,
                target: None,
                applied_episodes: Vec::new(),
                decision_telemetry: None,
                apply_progress: None,
                applied: false,
                apply_state: breakdown_core::ai::ApplyState::Idle,
                apply_run_id: None,
                apply_result: None,
            },
            owner: Mutex::new(owner.to_owned()),
            lease,
            writes: Mutex::new(Vec::new()),
            handover_on_progress: Mutex::new(None),
        }
    }

    /// Worker B reclaims the same job: the ownership flips, exactly what the
    /// PostgreSQL reclaim does after a lapsed lease.
    async fn reclaim_as(&self, new_owner: &str) {
        *self.owner.lock().await = new_owner.to_owned();
    }

    /// Hand the job to `new_owner` after the next accepted `mark_progress`.
    async fn hand_over_on_progress(&self, new_owner: &str) {
        *self.handover_on_progress.lock().await = Some(new_owner.to_owned());
    }

    async fn record(&self, method: &'static str, worker_id: &str) {
        self.writes
            .lock()
            .await
            .push((method, worker_id.to_owned()));
    }

    /// Owner-fenced lifecycle write: `Conflict` for a worker that no longer
    /// holds the claim.
    async fn fenced(&self, method: &'static str, worker_id: &str) -> Result<(), DomainError> {
        let owner = self.owner.lock().await.clone();
        if owner == worker_id {
            self.record(method, worker_id).await;
            Ok(())
        } else {
            self.record("rejected", worker_id).await;
            Err(DomainError::conflict(format!(
                "worker {worker_id} no longer owns the AI import job"
            )))
        }
    }

    async fn writes(&self) -> Vec<(&'static str, String)> {
        self.writes.lock().await.clone()
    }
}

#[async_trait::async_trait]
impl AiImportQueue for InterleaveQueue {
    async fn enqueue(
        &self,
        _request: AiImportEnqueueRequest,
    ) -> Result<AiImportEnqueueResult, DomainError> {
        Ok(AiImportEnqueueResult::Enqueued(self.job.id))
    }

    async fn claim_next(&self, _worker_id: &str) -> Result<Option<AiImportJob>, DomainError> {
        Ok(None)
    }

    async fn claim_next_kind(
        &self,
        _worker_id: &str,
        _kind: DocumentKind,
    ) -> Result<Option<AiImportJob>, DomainError> {
        Ok(None)
    }

    async fn claim_is_held(
        &self,
        _id: AiImportJobId,
        worker_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(*self.owner.lock().await == worker_id)
    }

    async fn mark_progress(
        &self,
        _id: AiImportJobId,
        worker_id: &str,
        _progress: &AiImportProgress,
    ) -> Result<(), DomainError> {
        self.fenced("mark_progress", worker_id).await?;
        if let Some(next) = self.handover_on_progress.lock().await.take() {
            *self.owner.lock().await = next;
        }
        Ok(())
    }

    async fn get(&self, _id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError> {
        Ok(None)
    }

    async fn mark_running(&self, _id: AiImportJobId, worker_id: &str) -> Result<(), DomainError> {
        self.fenced("mark_running", worker_id).await
    }

    async fn mark_succeeded(
        &self,
        _id: AiImportJobId,
        worker_id: &str,
        _preview_handle: &str,
    ) -> Result<(), DomainError> {
        self.fenced("mark_succeeded", worker_id).await
    }

    async fn mark_failed(
        &self,
        _id: AiImportJobId,
        worker_id: &str,
        _error_summary: &str,
        _error_code: Option<&str>,
        _retryable: bool,
        _retry_after: Option<Duration>,
    ) -> Result<(), DomainError> {
        self.fenced("mark_failed", worker_id).await
    }

    async fn mark_held(
        &self,
        _id: AiImportJobId,
        worker_id: &str,
        _hold: ProviderHold,
        _hold_window_secs: u64,
        _evidence: Option<&HoldEvidence>,
    ) -> Result<(), DomainError> {
        self.fenced("mark_held", worker_id).await
    }

    async fn record_worker_telemetry(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn record_telemetry(
        &self,
        _id: AiImportJobId,
        _telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    fn lease_window(&self) -> Option<Duration> {
        Some(self.lease)
    }
}

struct NoopPreviewStore;

#[async_trait::async_trait]
impl AiPreviewStore for NoopPreviewStore {
    async fn put(&self, _: AiImportJobId, _: Vec<u8>) -> Result<String, DomainError> {
        Ok("preview-handle".into())
    }

    async fn get(&self, _: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(None)
    }

    async fn delete(&self, _: &str) -> Result<(), DomainError> {
        Ok(())
    }
}

/// Worker A's provider: the first paid request reclaims the job for Worker B
/// and fails retryably with a `Retry-After` longer than the heartbeat interval.
struct ReclaimingRetryableClient {
    queue: Arc<InterleaveQueue>,
    paid_calls: AtomicUsize,
}

#[async_trait::async_trait]
impl LlmClient for ReclaimingRetryableClient {
    async fn chat_constrained(
        &self,
        _: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        self.paid_calls.fetch_add(1, Ordering::SeqCst);
        self.queue.reclaim_as("worker-b").await;
        Err(DomainError::llm_provider_unavailable_with_hint(
            "LLM provider returned HTTP 429 and asked to wait 5s",
            Some(Duration::from_secs(5)),
        ))
    }
}

/// Worker B's provider: one clean answer.
struct SucceedingClient;

#[async_trait::async_trait]
impl LlmClient for SucceedingClient {
    async fn chat_constrained(
        &self,
        _: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                scenes: vec![DraftScene::default()],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

const ONE_SCENE_SCRIPT: &str = "INT. ROOM - DAY\nHello.";

fn script_worker<C: LlmClient + 'static>(
    queue: Arc<InterleaveQueue>,
    client: Arc<C>,
) -> ScriptImportWorker<InterleaveQueue, C> {
    ScriptImportWorker {
        chunks: None,
        queue,
        client,
        previews: Arc::new(NoopPreviewStore),
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3".into(),
        prompt: "test".into(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: breakdown_core::ai::AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
    }
}

/// Issue #1180 task 1: lease loss during retry backoff plus reclaim by
/// Worker B.
///
/// Worker A's attempt 1 fails retryably (one paid call) and Worker B reclaims
/// the job while A sleeps in the retry backoff. The heartbeat's next renewal is
/// owner-fenced away, so A stops before attempt 2: it returns
/// `DomainError::Conflict`, issues **zero** additional paid calls, and writes
/// neither `mark_failed` nor `mark_held` (which would have overwritten Worker
/// B's state). Worker B then completes the job cleanly.
#[tokio::test(start_paused = true)]
async fn lease_loss_during_retry_backoff_keeps_worker_a_out_of_worker_b_state() {
    // Lease 3 s => renewal interval 1 s, strictly shorter than the 5 s
    // retry hint, so the claim loss is observed while A is in the backoff.
    let queue = Arc::new(InterleaveQueue::new(Duration::from_secs(3), "worker-a"));
    let job = queue.job.clone();
    let client = Arc::new(ReclaimingRetryableClient {
        queue: Arc::clone(&queue),
        paid_calls: AtomicUsize::new(0),
    });
    let worker_a = script_worker(Arc::clone(&queue), Arc::clone(&client));

    let outcome = worker_a
        .process_text(&job, "worker-a", ONE_SCENE_SCRIPT)
        .await;

    let error = outcome.expect_err("a worker that lost its claim must abort");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "a lost claim must surface as Conflict, got: {error:?}"
    );
    let expected = claim_lost_error(job.id, "worker-a");
    assert_eq!(
        error.code().code,
        expected.code().code,
        "the error must carry the claim-lost code"
    );

    assert_eq!(
        client.paid_calls.load(Ordering::SeqCst),
        1,
        "after the claim loss Worker A must issue zero additional paid calls"
    );

    let writes = queue.writes().await;
    assert!(
        !writes
            .iter()
            .any(|(method, worker)| *method == "mark_failed" && worker == "worker-a"),
        "Worker A must not apply mark_failed after losing its claim: {writes:?}"
    );
    assert!(
        !writes.iter().any(|(method, _)| *method == "mark_held"),
        "Worker A must not apply mark_held after losing its claim: {writes:?}"
    );

    // Worker B owns the job now and completes it cleanly.
    let worker_b = script_worker(Arc::clone(&queue), Arc::new(SucceedingClient));
    let preview = worker_b
        .process_text(&job, "worker-b", ONE_SCENE_SCRIPT)
        .await
        .expect("Worker B must complete the reclaimed job");
    assert!(!preview.is_empty(), "Worker B produced a preview handle");
    assert!(
        queue
            .writes()
            .await
            .iter()
            .any(|(method, worker)| *method == "mark_succeeded" && worker == "worker-b"),
        "Worker B's completion is recorded under its own ownership"
    );
}

/// Issue #1188: the pre-call guard reads the job row, not the stale heartbeat
/// flag.
///
/// Worker B owns the job row (`worker_id = B`): the handover lands after A's
/// last fenced write and before its next paid call — the gap the heartbeat flag
/// cannot close, because the renewal task only learns about the reclaim on its
/// next tick. The guard must ask the row instead: Worker A aborts with
/// `Conflict` and starts **zero** paid calls, while its local `claim_lost` flag
/// is still `false`.
#[tokio::test(start_paused = true)]
async fn a_reclaimed_job_row_refuses_a_worker_whose_heartbeat_flag_is_stale() {
    // Lease 15 min (900 s) => renewal interval 300 s. The paused clock never
    // advances that far, so the heartbeat task cannot have ticked and A's local
    // flag is provably still `false` when the guard runs.
    let queue = Arc::new(InterleaveQueue::new(Duration::from_mins(15), "worker-a"));
    queue.hand_over_on_progress("worker-b").await;
    let job = queue.job.clone();
    let client = Arc::new(ReclaimingRetryableClient {
        queue: Arc::clone(&queue),
        paid_calls: AtomicUsize::new(0),
    });
    let worker_a = script_worker(Arc::clone(&queue), Arc::clone(&client));

    let outcome = worker_a
        .process_text(&job, "worker-a", ONE_SCENE_SCRIPT)
        .await;

    let error = outcome.expect_err("a worker that does not own the job row must abort");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "the stale owner must see Conflict: {error:?}"
    );
    let expected = claim_lost_error(job.id, "worker-a");
    assert_eq!(
        error.code().code,
        expected.code().code,
        "the error must carry the claim-lost code"
    );

    assert_eq!(
        client.paid_calls.load(Ordering::SeqCst),
        0,
        "the guard must refuse the paid call before it is started"
    );

    let writes = queue.writes().await;
    assert!(
        !writes
            .iter()
            .any(|(method, worker)| *method == "mark_running" && worker == "worker-a"),
        "the heartbeat cannot have observed the reclaim: {writes:?}"
    );
    assert!(
        !writes
            .iter()
            .any(|(method, _)| *method == "mark_failed" || *method == "mark_held"),
        "Worker A must not fail or hold a job it no longer owns: {writes:?}"
    );
}
