// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use anyhow::anyhow;
use async_trait::async_trait;
use breakdown_core::ai::{
    AiImportBounds, AiImportEnqueueRequest, AiImportEnqueueResult, AiImportJob, AiImportJobId,
    AiImportMapping, AiImportMappingRepository, AiImportQueue, ApplyMapping, ClaimGuard,
    CompletenessField, DecisionAnswer, DecisionCallOutcome, DecisionClient, DecisionRequest,
    DocumentKind, DraftCharacter, DraftEpisode, DraftOutfit, DraftOutfitOrigin, DraftScene,
    DraftShootingDay, EpisodeGroupPlan, EpisodeTarget, GuardedCallError, JobStatus,
    JobTelemetrySummary, LlmCallOutcome, LlmCallUsage, LlmChatRequest, LlmClient, LlmProvider,
    OutfitDecision, PRIMARY_ORDINAL, ScriptContext, ShootingDayPlan, ShootingSchedule,
    ShootingScheduleRow, SourceFormat, Telemetry, TelemetryApplyState,
    UNCERTAINTY_FIELD_CHARACTERS, UnappliedOutfitReason, Uncertainty, UncertaintyKind,
    character_identity, character_mapping_ref, mapping_kind, merge_schedule_to_scenes,
    question_keys,
};
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::error::DomainError;
use breakdown_core::scene::events::SceneSource;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::season::views::SeasonView;
use breakdown_core::shared::UserId;
use jiff::SignedDuration;
use jiff::Timestamp;
use reqwest::StatusCode;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use super::mapping::CachedMappings;
use super::pdf_inspector::PdfInspectorExtractor;
use super::{
    AiImportFeature, ApplyScriptRequest, ApplyWorker, DayCreation, MemoryAiPreviewStore,
    ScheduleApplyRequest, ScheduleApplyWorker, ScheduleImportWorker, ScriptImportWorker,
    classify_http_status, merge_loaded_schedule, validate_chunk_count,
};
use crate::photo::sagas::retry_transient_value_with_delay;
use breakdown_core::ai::AiPreviewStore;
use breakdown_core::ai::DocumentStructureExtractor as _;
use std::collections::BTreeMap;

#[test]
fn transient_provider_statuses_are_service_unavailable() {
    assert!(matches!(
        classify_http_status(StatusCode::TOO_MANY_REQUESTS),
        DomainError::ServiceUnavailable { .. }
    ));
    assert!(matches!(
        classify_http_status(StatusCode::INTERNAL_SERVER_ERROR),
        DomainError::ServiceUnavailable { .. }
    ));
    assert!(matches!(
        classify_http_status(StatusCode::BAD_REQUEST),
        DomainError::Validation { .. }
    ));
}

#[tokio::test]
async fn transient_provider_failure_retries_without_wall_clock_sleep() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let result = retry_transient_value_with_delay(
        {
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(anyhow!(DomainError::service_unavailable("simulated 503")))
                    } else {
                        Ok::<_, anyhow::Error>("success")
                    }
                }
            }
        },
        |_| std::time::Duration::ZERO,
    )
    .await;
    assert_eq!(result.unwrap(), "success");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[test]
fn oversized_script_is_rejected_before_provider_calls() {
    assert!(validate_chunk_count(3, 2).is_err());
    assert!(validate_chunk_count(2, 2).is_ok());
}

#[test]
fn merge_blocks_when_no_applied_scenes_exist() {
    let schedule = breakdown_core::ai::ShootingSchedule::default();
    let result = merge_loaded_schedule(&schedule, &[], &std::collections::HashMap::new());
    assert!(matches!(result, Err(DomainError::Conflict { .. })));
}

/// Verify that an empty MergeInput (no applied scenes) is marked
/// non-retryable: the input is immutable and the worker cannot observe
/// later applied scenes, so retrying would exhaust retries against the
/// same blob. The caller must re-prepare a fresh MergeInput at the API
/// boundary after scenes are applied (CQRS boundary, AGENTS.md §1).
#[tokio::test]
async fn merge_worker_empty_input_is_non_retryable() {
    use super::QueueMergeWorker;
    use breakdown_core::ai::{AiImportJob, DocumentKind, MergeInput, ShootingSchedule};
    use breakdown_core::shared::UserId;

    #[derive(Clone, Default)]
    struct RetryTrackingQueue {
        state: Arc<Mutex<RetryTrackingState>>,
    }

    #[derive(Default)]
    struct RetryTrackingState {
        failed_retryable: Vec<bool>,
    }

    #[async_trait]
    impl AiImportQueue for RetryTrackingQueue {
        async fn enqueue(
            &self,
            _request: breakdown_core::ai::AiImportEnqueueRequest,
        ) -> Result<breakdown_core::ai::AiImportEnqueueResult, DomainError> {
            unimplemented!()
        }
        async fn claim_next(&self, _worker_id: &str) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!()
        }
        async fn claim_next_kind(
            &self,
            _worker_id: &str,
            _kind: DocumentKind,
        ) -> Result<Option<AiImportJob>, DomainError> {
            let job = AiImportJob {
                // Issue #871: pre-#871 row — no provider snapshot, no hold.
                provider: None,
                model: None,
                provider_hold: None,
                id: breakdown_core::ai::AiImportJobId(Uuid::now_v7()),
                user_id: UserId::from_sub("test-user"),
                document_kind: DocumentKind::Schedule,
                source_format: SourceFormat::Csv,
                block_id: None,
                dedup_key: "test-dedup".to_owned(),
                document_digest: "test-digest".to_owned(),
                source_handle: "test-source".to_owned(),
                status: breakdown_core::ai::JobStatus::Pending,
                preview_handle: Some("test-preview".to_owned()),
                last_error: None,
                retries: 0,
                progress: None,
                next_attempt_at: None,
                attempts: Vec::new(),
                max_retries: 5,
                created_at: Timestamp::now(),
                updated_at: Timestamp::now(),
                telemetry: None,
                cost: None,
                source_file_name: None,
                target: None,
                applied_episodes: Vec::new(),
                // No Decision Model outcome recorded by a test fixture (issue #767).
                decision_telemetry: None,
                apply_progress: None,
                applied: false,
                // Issue #899: no durable apply slot on a pre-change job literal.
                apply_state: breakdown_core::ai::ApplyState::Idle,
                apply_run_id: None,
                apply_result: None,
            };
            Ok(Some(job))
        }
        async fn get(
            &self,
            _id: breakdown_core::ai::AiImportJobId,
        ) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!()
        }
        async fn mark_running(
            &self,
            _id: breakdown_core::ai::AiImportJobId,
            _worker_id: &str,
        ) -> Result<(), DomainError> {
            Ok(())
        }
        async fn mark_succeeded(
            &self,
            _id: breakdown_core::ai::AiImportJobId,
            _worker_id: &str,
            _preview_handle: &str,
        ) -> Result<(), DomainError> {
            unimplemented!()
        }
        async fn mark_failed(
            &self,
            _id: breakdown_core::ai::AiImportJobId,
            _worker_id: &str,
            _error_summary: &str,
            _error_code: Option<&str>,
            retryable: bool,
            _retry_after: Option<std::time::Duration>,
        ) -> Result<(), DomainError> {
            self.state.lock().unwrap().failed_retryable.push(retryable);
            Ok(())
        }
        async fn record_worker_telemetry(
            &self,
            _id: breakdown_core::ai::AiImportJobId,
            _worker_id: &str,
            _telemetry: breakdown_core::ai::Telemetry,
        ) -> Result<(), DomainError> {
            Ok(())
        }
        async fn record_telemetry(
            &self,
            _id: breakdown_core::ai::AiImportJobId,
            _telemetry: breakdown_core::ai::Telemetry,
        ) -> Result<(), DomainError> {
            Ok(())
        }
    }

    let queue = Arc::new(RetryTrackingQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());

    // Store an empty MergeInput (no scenes) as the preview payload.
    let input = MergeInput {
        schedule: ShootingSchedule::default(),
        scenes: Vec::new(),
        episode_numbers: std::collections::HashMap::new(),
    };
    let payload = serde_json::to_vec(&input).unwrap();
    // The queue returns a job with preview_handle="test-preview", so store
    // the payload under that exact handle.
    previews
        .put_raw_for_test("test-preview".to_owned(), payload)
        .await;

    let worker = QueueMergeWorker {
        queue: Arc::clone(&queue),
        previews: Arc::clone(&previews),
    };

    let result = worker.run_once("test-worker").await;
    // run_once propagates the Conflict error but also marks it failed
    // (non-retryable) before returning.
    assert!(result.is_err());

    // Verify mark_failed was called with retryable=false (non-retryable)
    let state = queue.state.lock().unwrap();
    assert_eq!(state.failed_retryable.len(), 1);
    assert!(
        !state.failed_retryable[0],
        "empty MergeInput Conflict must be non-retryable"
    );
}

/// Issue #295: the merge worker's success path must record telemetry with
/// the schedule document kind and an explicit `NotApplied` apply state —
/// not the `Default` of deleted struct fields.
#[tokio::test]
async fn merge_worker_success_records_telemetry() {
    use super::QueueMergeWorker;
    use breakdown_core::ai::MergeInput;
    use breakdown_core::scene::events::SceneSource;
    use breakdown_core::scene::views::SceneView;
    use breakdown_core::shared::{AggregateVersion, EpisodeId};

    /// Wraps the in-memory store and guarantees a ≥ 2 ms delay inside the
    /// worker's measured latency window (tokio timers never fire early, so
    /// the lower bound is deterministic — not a wall-clock-jitter gate).
    struct SlowPutStore {
        inner: Arc<MemoryAiPreviewStore>,
    }

    #[async_trait]
    impl AiPreviewStore for SlowPutStore {
        async fn put(&self, id: AiImportJobId, payload: Vec<u8>) -> Result<String, DomainError> {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            self.inner.put(id, payload).await
        }

        async fn get(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError> {
            self.inner.get(handle).await
        }

        async fn delete(&self, handle: &str) -> Result<(), DomainError> {
            self.inner.delete(handle).await
        }
    }

    /// Capture queue: claims one fixed Schedule job and records telemetry.
    struct MergeCaptureQueue {
        job: AiImportJob,
        claimed: AtomicUsize,
        telemetry: Arc<Mutex<Vec<Telemetry>>>,
        succeeded: Arc<Mutex<Vec<AiImportJobId>>>,
    }

    #[async_trait]
    impl AiImportQueue for MergeCaptureQueue {
        async fn enqueue(
            &self,
            _request: AiImportEnqueueRequest,
        ) -> Result<AiImportEnqueueResult, DomainError> {
            unimplemented!("not used by this test")
        }
        async fn claim_next(&self, _worker_id: &str) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!("not used by this test")
        }
        async fn claim_next_kind(
            &self,
            _worker_id: &str,
            _kind: DocumentKind,
        ) -> Result<Option<AiImportJob>, DomainError> {
            if self.claimed.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(Some(self.job.clone()))
            } else {
                Ok(None)
            }
        }
        async fn get(&self, _id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!("not used by this test")
        }
        async fn mark_running(
            &self,
            _id: AiImportJobId,
            _worker_id: &str,
        ) -> Result<(), DomainError> {
            Ok(())
        }
        async fn mark_succeeded(
            &self,
            id: AiImportJobId,
            _worker_id: &str,
            _preview_handle: &str,
        ) -> Result<(), DomainError> {
            self.succeeded.lock().unwrap().push(id);
            Ok(())
        }
        async fn mark_failed(
            &self,
            _id: AiImportJobId,
            _worker_id: &str,
            _error_summary: &str,
            _error_code: Option<&str>,
            _retryable: bool,
            _retry_after: Option<std::time::Duration>,
        ) -> Result<(), DomainError> {
            unimplemented!("the success path must not fail")
        }
        async fn record_worker_telemetry(
            &self,
            _id: AiImportJobId,
            _worker_id: &str,
            telemetry: Telemetry,
        ) -> Result<(), DomainError> {
            self.telemetry.lock().unwrap().push(telemetry);
            Ok(())
        }
        async fn record_telemetry(
            &self,
            _id: AiImportJobId,
            telemetry: Telemetry,
        ) -> Result<(), DomainError> {
            self.telemetry.lock().unwrap().push(telemetry);
            Ok(())
        }
    }

    fn scene(number: u32) -> SceneView {
        SceneView {
            scene_score: None,
            synopsis_score: None,
            id: Uuid::now_v7(),
            episode_id: EpisodeId::new(),
            scene_number: Some(number),
            location: None,
            mood: None,
            is_schedule_set: false,
            summary: None,
            script_day: None,
            shooting_day_ids: Vec::new(),
            assigned_characters: Vec::new(),
            outfit_beats: Vec::new(),
            version: AggregateVersion::INITIAL,
            updated_at: jiff::Timestamp::UNIX_EPOCH,
            source: Some(SceneSource::Manual),
        }
    }

    let inner = Arc::new(MemoryAiPreviewStore::default());
    let input = MergeInput {
        schedule: ShootingSchedule {
            block_id: None,
            rows: vec![ShootingScheduleRow {
                row_ref: "row-1".to_owned(),
                scene_number: Some(1),
                ..Default::default()
            }],
            cast_legend: BTreeMap::default(),
        },
        scenes: vec![scene(1)],
        episode_numbers: std::collections::HashMap::new(),
    };
    inner
        .put_raw_for_test(
            "merge-success-preview".to_owned(),
            serde_json::to_vec(&input).unwrap(),
        )
        .await;

    let job = AiImportJob {
        // Issue #871: pre-#871 row — no provider snapshot, no hold.
        provider: None,
        model: None,
        provider_hold: None,
        id: AiImportJobId::new(),
        user_id: UserId::from_sub("merge-telemetry-user"),
        document_kind: DocumentKind::Schedule,
        source_format: SourceFormat::Csv,
        block_id: None,
        dedup_key: "merge-telemetry".to_owned(),
        document_digest: "digest".to_owned(),
        source_handle: "source".to_owned(),
        status: JobStatus::Running,
        preview_handle: Some("merge-success-preview".to_owned()),
        last_error: None,
        retries: 0,
        progress: None,
        next_attempt_at: None,
        attempts: Vec::new(),
        max_retries: 3,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
        telemetry: None,
        cost: None,
        source_file_name: None,
        target: None,
        applied_episodes: Vec::new(),
        // No Decision Model outcome recorded by a test fixture (issue #767).
        decision_telemetry: None,
        apply_progress: None,
        applied: false,
        // Issue #899: no durable apply slot on a pre-change job literal.
        apply_state: breakdown_core::ai::ApplyState::Idle,
        apply_run_id: None,
        apply_result: None,
    };
    let queue = Arc::new(MergeCaptureQueue {
        job: job.clone(),
        claimed: AtomicUsize::new(0),
        telemetry: Arc::new(Mutex::new(Vec::new())),
        succeeded: Arc::new(Mutex::new(Vec::new())),
    });

    let worker = QueueMergeWorker {
        queue: Arc::clone(&queue),
        previews: Arc::new(SlowPutStore { inner }),
    };

    let result = worker.run_once("test-worker").await.unwrap();
    assert!(result, "the success path must report progress");
    assert_eq!(*queue.succeeded.lock().unwrap(), vec![job.id]);

    let telemetry = queue.telemetry.lock().unwrap();
    assert_eq!(telemetry.len(), 1, "merge must record telemetry once");
    assert_eq!(
        telemetry[0].doc_kind,
        Some(DocumentKind::Schedule),
        "merge telemetry must carry the schedule document kind"
    );
    assert_eq!(
        telemetry[0].apply_state,
        TelemetryApplyState::NotApplied,
        "a preview-only merge is explicitly NotApplied"
    );
    // A merge is a pure transform: no provider/model is recorded.
    assert_eq!(telemetry[0].provider, None);
    assert_eq!(telemetry[0].model, None);
    // The SlowPutStore sleeps ≥ 2 ms inside the measured window, so a
    // recorded latency is guaranteed ≥ 2 — a deleted field would be 0.
    assert!(
        telemetry[0].latency_total >= 2,
        "latency_total must be recorded, got {}",
        telemetry[0].latency_total
    );
}

#[test]
fn telemetry_serialization_is_content_free() {
    let telemetry = Telemetry {
        doc_kind: Some(DocumentKind::Script),
        chunk_count: 2,
        tokens_in: 10,
        tokens_out: 20,
        apply_state: TelemetryApplyState::Applied {
            accept_as_is: true,
            edit_distance: 0,
        },
        ..Telemetry::default()
    };
    let serialized = serde_json::to_string(&telemetry).expect("telemetry is serializable in test");
    assert!(!serialized.contains("script text"));
    assert!(!serialized.contains("costume description"));
    // Issue #171: the apply-state discriminator is explicit, not a bare 0.
    assert!(serialized.contains("\"applied\""));
}

impl FakeQueue {
    /// The apply-progress frames published through this queue, in order.
    fn apply_progress_log(&self) -> Vec<Option<breakdown_core::ai::ApplyProgress>> {
        self.state.lock().unwrap().apply_progress.clone()
    }

    /// The live extraction progress frames published through this queue, in
    /// order (issue #871 resume regression).
    fn progress_frames(&self) -> Vec<breakdown_core::ai::AiImportProgress> {
        self.state.lock().unwrap().progress.clone()
    }

    /// The partial usage writes before each hold, in order (issue #970).
    fn partial_usage(&self) -> Vec<breakdown_core::ai::LlmCallUsage> {
        self.state.lock().unwrap().partial_usage.clone()
    }

    /// Append one paid request to the fake row's ledger, attributed to `pair`.
    fn seed_billed_call(
        &self,
        provider: LlmProvider,
        model: &str,
        usage: breakdown_core::ai::LlmCallUsage,
    ) {
        self.state
            .lock()
            .unwrap()
            .prior_calls
            .push(breakdown_core::ai::BilledCall {
                provider,
                model: model.to_owned(),
                usage,
                component: breakdown_core::ai::BilledComponent::Extraction,
            });
    }

    /// The holds this worker materialized, in order (issue #871, D-A4).
    fn holds(&self) -> Vec<breakdown_core::ai::ProviderHold> {
        self.state.lock().unwrap().holds.clone()
    }
}

#[test]
fn feature_flag_parser_is_off_for_unrecognised_values() {
    assert!(!AiImportFeature::from_enabled_value("maybe").enabled);
    assert!(AiImportFeature::from_enabled_value("true").enabled);
    assert_eq!(AiImportBounds::default().max_chunks_per_script, 128);
}

#[derive(Clone, Default)]
struct FakeQueue {
    state: Arc<Mutex<FakeQueueState>>,
    /// Test-only gate that parks the apply that WINS the slot (issue #800
    /// review): without it a concurrent-apply test depends on the loser
    /// reaching the claim before the winner finishes, which is a scheduling
    /// coin flip.
    claim_gate: Option<Arc<ClaimGate>>,
    /// How many apply-progress **clears** still have to fail (issue #800
    /// review): proves the run-scoped guard retries a failed clear instead of
    /// leaving the slot claimed for a whole staleness window.
    fail_clear_count: Arc<Mutex<usize>>,
}

/// Parks the apply that won the single-flight claim until the test releases it.
struct ClaimGate {
    /// Signalled once the claim is held (the winner is parked right after it).
    won: tokio::sync::Notify,
    /// The test adds permits to let the parked winner continue.
    release: tokio::sync::Semaphore,
}

impl Default for ClaimGate {
    fn default() -> Self {
        // Zero permits: a winner parks until the test releases it.
        Self {
            won: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
        }
    }
}

impl FakeQueue {
    fn with_claim_gate(gate: Arc<ClaimGate>) -> Self {
        Self {
            claim_gate: Some(gate),
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct FakeQueueState {
    succeeded: Vec<AiImportJobId>,
    /// Test switch (issue #970 round-8 regression): the billed-call read fails
    /// when set, so a test can assert the worker propagates the read failure
    /// BEFORE any paid call instead of continuing from zero.
    fail_recorded_usage: bool,
    /// The per-request ledger the fake row already carries (issue #970): the
    /// worker seeds its accounting from it, so a test can assert a re-drive
    /// resumes instead of restarting.
    prior_calls: Vec<breakdown_core::ai::BilledCall>,
    failed: Vec<AiImportJobId>,
    /// The `mark_failed` payload per failed attempt — narrative, code,
    /// retryability and the provider's wait hint (issue #926). The production
    /// `mark_failed` persists the same four values, so a test can assert the
    /// worker-to-queue call the database test cannot reach.
    failed_attempts: Vec<(String, Option<String>, bool, Option<std::time::Duration>)>,
    telemetry: Vec<Telemetry>,
    /// Every live extraction progress frame the worker published, in order
    /// (issue #871 resume regression: the frames must be monotone after a
    /// resumed attempt).
    progress: Vec<breakdown_core::ai::AiImportProgress>,
    /// Every hold the worker materialized (issue #871, D-A4).
    holds: Vec<breakdown_core::ai::ProviderHold>,
    /// The billed-call ledger appends the worker performed (issue #970,
    /// CodeRabbit review PR #967), flattened in append order — one entry per
    /// paid request.
    partial_usage: Vec<breakdown_core::ai::LlmCallUsage>,
    /// The same appends WITH their `(provider, model)` attribution (issue #1013,
    /// CodeRabbit review PR #1018): `partial_usage` cannot tell which pair
    /// paid a request, so a zoning-page assertion needs the whole entry.
    appended_calls: Vec<breakdown_core::ai::BilledCall>,
    /// Fault injection for the ledger append: fail this many times before the
    /// write lands (issue #970 round 14 — the bounded retry must survive a
    /// transient error instead of dropping a paid request).
    fail_appends: usize,
    /// Fault injection of the WORSE shape (issue #1081, review round 3): the write
    /// COMMITS and the acknowledgement is lost, this many times. The production
    /// adapter dedupes on the idempotency key stored on the row, so the fake models
    /// that guard in `partial_usage_key` — otherwise a test could not tell a
    /// re-used key from a fresh one.
    lose_acks_after_commit: usize,
    /// The idempotency key the last successful append stored (the row's
    /// `progress->>'partial_usage_key'`).
    partial_usage_key: Option<Uuid>,
    /// EVERY key that appended calls, not only the last one (issue #1093).
    ///
    /// The production adapter writes the key into each ledger entry and asks
    /// the LEDGER, because `partial_usage_key` forgets every key but the most
    /// recent — so a REPLAYED OLDER key (the shape the durable usage spool
    /// produces after a hard failure) would append the same usage twice.
    appended_keys: Vec<Uuid>,
    /// How often the append was ATTEMPTED (retries included).
    append_attempts: usize,
    /// The evidence carried by each hold, index-aligned with `holds` (issue
    /// #942 W2: a hold must never arrive without a reason).
    hold_evidence: Vec<Option<breakdown_core::ai::HoldEvidence>>,
    /// The breaker verdict this fake reports for every pair. `None` is the
    /// `closed` default, which is what keeps every pre-#871 test on the path it
    /// was written for (claim admitted, hold released).
    breaker: Option<breakdown_core::ai::ProviderBreakerSnapshot>,
    /// Every apply-progress write the worker published, in order (issue #762).
    /// `None` is the run's end signal.
    apply_progress: Vec<Option<breakdown_core::ai::ApplyProgress>>,
    /// The run that currently owns the apply slot (issue #800).
    apply_run: Option<breakdown_core::ai::ApplyRunId>,
    /// Monotonic run counter, bumped on every claim and never cleared.
    apply_run_seq: i64,
    /// When the owning run was **last heard from**, stamped by the claim and by
    /// the run's own lease renewal — the analogue of the production
    /// `apply_claim_at` column (issues #863, #911). Run-scoped progress writes
    /// deliberately do NOT re-stamp it, exactly like the adapter.
    apply_run_claimed_at: Option<jiff::Timestamp>,
    /// Test switch (issue #1188, CodeRabbit review PR #1201): `claim_is_held`
    /// answers a failed ownership read instead of a verdict.
    fail_claim_read: bool,
    /// Arms [`Self::fail_claim_read`] on the FIRST accepted ledger append —
    /// page 1 is already billed and persisted when page 2's guard asks.
    fail_claim_after_append: bool,
}

#[async_trait]
impl AiImportQueue for FakeQueue {
    async fn claim_is_held(
        &self,
        _id: breakdown_core::ai::AiImportJobId,
        _worker_id: &str,
    ) -> Result<bool, DomainError> {
        // Test switch (issue #1188, CodeRabbit review PR #1201): a failed
        // ownership read instead of a verdict.
        if self.state.lock().unwrap().fail_claim_read {
            return Err(DomainError::service_unavailable(
                "the ownership read failed (test switch)",
            ));
        }
        Ok(true)
    }

    async fn recorded_billed_calls(
        &self,
        _id: breakdown_core::ai::AiImportJobId,
    ) -> Result<Vec<breakdown_core::ai::BilledCall>, DomainError> {
        if self.state.lock().unwrap().fail_recorded_usage {
            return Err(DomainError::service_unavailable(
                "the usage read failed (test switch)",
            ));
        }
        // The production ledger is one growing array ON the job row: an append
        // extends it, and the seed read returns what it then holds. Modelling
        // only `prior_calls` would make the seed read blind to this fake's own
        // appends, i.e. blind to the very thing a drain changes — and a test
        // could then not tell a drain that runs BEFORE the seed from one that
        // runs after it (issue #1093, CodeRabbit review PR #1104).
        let state = self.state.lock().unwrap();
        let mut calls = state.prior_calls.clone();
        calls.extend(state.appended_calls.iter().cloned());
        Ok(calls)
    }

    async fn append_billed_calls(
        &self,
        _id: breakdown_core::ai::AiImportJobId,
        _worker_id: &str,
        calls: &[breakdown_core::ai::BilledCall],
        key: Uuid,
    ) -> Result<(), DomainError> {
        let mut state = self.state.lock().unwrap();
        state.append_attempts += 1;
        if state.fail_appends > 0 {
            state.fail_appends -= 1;
            return Err(DomainError::service_unavailable(
                "the ledger append failed (test switch)",
            ));
        }
        // The production adapter's key guard (issue #970 round 12, extended by
        // issue #1093): a repeat with a key the ledger already carries appends
        // NOTHING — the LAST key via `partial_usage_key`, and every older one via
        // the per-entry ledger keys the production adapter stores.
        let already_appended =
            state.partial_usage_key == Some(key) || state.appended_keys.contains(&key);
        let lost_ack = state.lose_acks_after_commit > 0;
        if lost_ack {
            state.lose_acks_after_commit -= 1;
        }
        if !already_appended {
            state
                .partial_usage
                .extend(calls.iter().map(|call| call.usage));
            state.appended_calls.extend(calls.iter().cloned());
            state.partial_usage_key = Some(key);
            state.appended_keys.push(key);
            // CodeRabbit review, PR #1201: arm the ownership-read failure only
            // AFTER a paid request is on the ledger, so the next page's pre-call
            // guard is the one that fails.
            if state.fail_claim_after_append {
                state.fail_claim_read = true;
            }
        }
        if lost_ack {
            // Committed, but the caller never learns it.
            return Err(DomainError::service_unavailable(
                "the ledger append committed and its acknowledgement was lost (test switch)",
            ));
        }
        Ok(())
    }

    async fn enqueue(
        &self,
        request: AiImportEnqueueRequest,
    ) -> Result<AiImportEnqueueResult, DomainError> {
        Ok(AiImportEnqueueResult::Enqueued(request.id))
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

    async fn get(&self, _id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError> {
        Ok(None)
    }

    async fn mark_running(&self, _id: AiImportJobId, _worker_id: &str) -> Result<(), DomainError> {
        Ok(())
    }

    async fn mark_succeeded(
        &self,
        id: AiImportJobId,
        _worker_id: &str,
        _preview_handle: &str,
    ) -> Result<(), DomainError> {
        self.state.lock().unwrap().succeeded.push(id);
        Ok(())
    }

    async fn mark_failed(
        &self,
        id: AiImportJobId,
        _worker_id: &str,
        error_summary: &str,
        error_code: Option<&str>,
        retryable: bool,
        retry_after: Option<std::time::Duration>,
    ) -> Result<(), DomainError> {
        let mut state = self.state.lock().unwrap();
        state.failed.push(id);
        // Issue #926: the hint is what the job-level scheduler reads, so the
        // fake records it next to the narrative the attempt row persists.
        state.failed_attempts.push((
            error_summary.to_owned(),
            error_code.map(str::to_owned),
            retryable,
            retry_after,
        ));
        Ok(())
    }

    async fn claim_apply_run(
        &self,
        _id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
    ) -> Result<bool, DomainError> {
        {
            let mut state = self.state.lock().unwrap();
            if state.apply_run.is_some() {
                // A live run owns the slot: a second apply is refused (issue #800).
                return Ok(false);
            }
            state.apply_run = Some(run_id);
            state.apply_run_seq += 1;
            // The claim stamps the owner-scoped claim instant, exactly like the
            // production `UPDATE` — this stamp is what ages an owner that never
            // publishes (#863).
            state.apply_run_claimed_at = Some(jiff::Timestamp::now());
        }
        // Park the winner so a concurrent apply is guaranteed to meet a live
        // claim (the mutex is released above: the gate must not hold it).
        if let Some(gate) = &self.claim_gate {
            gate.won.notify_one();
            let _permit = gate.release.acquire().await;
        }
        Ok(true)
    }

    async fn apply_run_state(
        &self,
        _id: AiImportJobId,
    ) -> Result<Option<breakdown_core::ai::ApplyRunState>, DomainError> {
        let state = self.state.lock().unwrap();
        Ok(Some(breakdown_core::ai::ApplyRunState {
            owner: state.apply_run,
            result_run_id: None,
            seq: state.apply_run_seq,
            progress: state.apply_progress.last().cloned().flatten(),
            owner_claimed_at: state.apply_run_claimed_at,
            // Issue #899: this double tracks the pre-change slot (owner +
            // payload), so the durable state machine reads as `idle`.
            state: breakdown_core::ai::ApplyState::Idle,
            result: None,
        }))
    }

    async fn mark_apply_progress(
        &self,
        _id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        progress: Option<&breakdown_core::ai::ApplyProgress>,
    ) -> Result<(), DomainError> {
        let mut state = self.state.lock().unwrap();
        // Run-scoped, exactly like the Postgres adapter: a run that does not own
        // the slot cannot publish or clear (issue #800).
        if state.apply_run != Some(run_id) {
            return Ok(());
        }
        if progress.is_none() {
            // Scripted store failure (issue #800 review): the worker must keep
            // the guard armed so the clear is retried, not leave the slot
            // claimed.
            let mut remaining = self.fail_clear_count.lock().unwrap();
            if *remaining > 0 {
                *remaining -= 1;
                return Err(DomainError::Internal {
                    reason: "scripted apply-progress clear failure".to_owned(),
                });
            }
        }
        state.apply_progress.push(progress.cloned());
        if progress.is_none() {
            state.apply_run = None;
        }
        Ok(())
    }

    async fn record_worker_telemetry(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        // Same sink as the unfenced write: the existing telemetry assertions
        // are about the recorded values, not about which port carried them.
        self.state.lock().unwrap().telemetry.push(telemetry);
        Ok(())
    }

    async fn mark_progress(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        progress: &breakdown_core::ai::AiImportProgress,
    ) -> Result<(), DomainError> {
        self.state.lock().unwrap().progress.push(progress.clone());
        Ok(())
    }

    async fn mark_held(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        hold: breakdown_core::ai::ProviderHold,
        _hold_window_secs: u64,
        evidence: Option<&breakdown_core::ai::HoldEvidence>,
    ) -> Result<(), DomainError> {
        // Issue #942 W2: the fake keeps the evidence next to the hold so a test
        // can assert that a hold never arrives without a reason.
        self.state
            .lock()
            .unwrap()
            .hold_evidence
            .push(evidence.cloned());
        self.state.lock().unwrap().holds.push(hold);
        // The port's default is the honest fallback for a backend without a
        // durable breaker; keep it so a held job stays claimable here too.
        self.release_claim(id, worker_id).await
    }

    async fn provider_breaker(
        &self,
        _provider: LlmProvider,
        _model: &str,
    ) -> Result<breakdown_core::ai::ProviderBreakerSnapshot, DomainError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .breaker
            .unwrap_or_else(breakdown_core::ai::ProviderBreakerSnapshot::closed))
    }

    async fn record_telemetry(
        &self,
        _id: AiImportJobId,
        telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        self.state.lock().unwrap().telemetry.push(telemetry);
        Ok(())
    }
}

#[derive(Clone, Default)]
struct FakeLlmClient;

#[async_trait]
impl LlmClient for FakeLlmClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        // Issue #295: guarantee the latency window measured by the worker is
        // strictly > 0 ms so telemetry assertions can deterministically
        // distinguish a recorded `latency_total` from the `Default` (0).
        // tokio timers never fire early, so the lower bound is guaranteed —
        // this is not a wall-clock-jitter gate (AGENTS.md §4).
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: "fixture-scene".to_owned(),
                    scene_number: Some(1),
                    ..Default::default()
                }],
                uncertainties: Vec::new(),
                scenes_detected: 0,
                scenes_extracted: 0,
                scenes_synthesized: 0,
            },
            LlmCallUsage::default(),
        ))
    }
}

#[derive(Clone, Default)]
struct FakeLlmClientWithoutSceneNumber;

#[async_trait]
impl LlmClient for FakeLlmClientWithoutSceneNumber {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: "fixture-scene".to_owned(),
                    ..Default::default()
                }],
                uncertainties: Vec::new(),
                scenes_detected: 0,
                scenes_extracted: 0,
                scenes_synthesized: 0,
            },
            LlmCallUsage::default(),
        ))
    }
}

/// The model carries an episode WITH a title; the document's `Ep.:` marker
/// (titleless page header) is the deterministic number authority.
#[derive(Clone, Default)]
struct FakeLlmClientWithEpisodeTitle;

#[async_trait]
impl LlmClient for FakeLlmClientWithEpisodeTitle {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: "fixture-scene".to_owned(),
                    episode: Some(DraftEpisode {
                        number: Some(5),
                        title: Some("Der Unfall".to_owned()),
                    }),
                    ..Default::default()
                }],
                uncertainties: Vec::new(),
                scenes_detected: 0,
                scenes_extracted: 0,
                scenes_synthesized: 0,
            },
            LlmCallUsage::default(),
        ))
    }
}

fn script_job(id: AiImportJobId) -> AiImportJob {
    AiImportJob {
        // Issue #871: pre-#871 row — no provider snapshot, no hold.
        provider: None,
        model: None,
        provider_hold: None,
        id,
        user_id: UserId::from_sub("ai-test-user"),
        document_kind: DocumentKind::Script,
        source_format: SourceFormat::Pdf,
        block_id: None,
        dedup_key: "fixture".to_owned(),
        document_digest: "digest".to_owned(),
        source_handle: "source".to_owned(),
        status: JobStatus::Running,
        preview_handle: None,
        last_error: None,
        retries: 0,
        progress: None,
        next_attempt_at: None,
        attempts: Vec::new(),
        max_retries: 3,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
        telemetry: None,
        cost: None,
        source_file_name: None,
        target: None,
        applied_episodes: Vec::new(),
        // No Decision Model outcome recorded by a test fixture (issue #767).
        decision_telemetry: None,
        apply_progress: None,
        applied: false,
        // Issue #899: no durable apply slot on a pre-change job literal.
        apply_state: breakdown_core::ai::ApplyState::Idle,
        apply_run_id: None,
        apply_result: None,
    }
}

fn script_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    max_chunks: u32,
) -> ScriptImportWorker<FakeQueue, FakeLlmClient> {
    ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue,
        client: Arc::new(FakeLlmClient),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: max_chunks,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    }
}

/// LLM client that records the `source_text` of every schedule extraction
/// request and returns a fixed schedule, so worker tests can prove the LLM
/// path was taken — and with which text — without a network call.
#[derive(Clone, Default)]
struct RecordingScheduleClient {
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    /// Every request as it was handed to the client, so a test can assert the
    /// fields the WORKER built — notably `reasoning_effort`, whose resolution
    /// lives in the request builder and is invisible to a `seen`-texts check.
    requests: Arc<std::sync::Mutex<Vec<LlmChatRequest>>>,
    /// When set, the guarded schedule call answers a claim loss carrying this
    /// usage (CodeRabbit review, PR #1206).
    guarded_claim_loss: Option<LlmCallUsage>,
}

#[async_trait]
impl LlmClient for RecordingScheduleClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "RecordingScheduleClient only extracts schedules",
        ))
    }

    async fn extract_schedule_guarded(
        &self,
        request: LlmChatRequest,
        _guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, GuardedCallError> {
        if let Some(usage) = self.guarded_claim_loss {
            return Err(GuardedCallError::guard(
                DomainError::conflict("worker lost its claim before the schedule call (test)"),
                vec![usage],
            ));
        }
        self.extract_schedule(request)
            .await
            .map_err(GuardedCallError::Provider)
    }

    async fn extract_schedule(
        &self,
        request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        // Issue #295: guaranteed > 0 ms latency window (see FakeLlmClient).
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        self.seen.lock().unwrap().push(request.source_text.clone());
        self.requests.lock().unwrap().push(request);
        Ok(LlmCallOutcome::new(
            ShootingSchedule {
                block_id: None,
                rows: vec![ShootingScheduleRow {
                    row_ref: "llm-0".to_owned(),
                    scene_number: Some(1),
                    episode_number: None,
                    shooting_day_label: Some("T1".to_owned()),
                    date: None,
                    location: None,
                    order: None,
                    shooting_day_score: None,
                    shot_suffix: None,
                    cast_refs: Vec::new(),
                }],
                cast_legend: BTreeMap::default(),
            },
            LlmCallUsage::default(),
        ))
    }
}

/// A schedule job carrying the given declared source format.
fn schedule_job(format: SourceFormat) -> AiImportJob {
    AiImportJob {
        // Issue #871: pre-#871 row — no provider snapshot, no hold.
        provider: None,
        model: None,
        provider_hold: None,
        id: AiImportJobId::new(),
        user_id: UserId::from_sub("ai-schedule-test-user"),
        document_kind: DocumentKind::Schedule,
        source_format: format,
        block_id: None,
        dedup_key: "schedule-fixture".to_owned(),
        document_digest: "digest".to_owned(),
        source_handle: "source".to_owned(),
        status: JobStatus::Running,
        preview_handle: None,
        last_error: None,
        retries: 0,
        progress: None,
        next_attempt_at: None,
        attempts: Vec::new(),
        max_retries: 3,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
        telemetry: None,
        cost: None,
        source_file_name: None,
        target: None,
        applied_episodes: Vec::new(),
        // No Decision Model outcome recorded by a test fixture (issue #767).
        decision_telemetry: None,
        apply_progress: None,
        applied: false,
        // Issue #899: no durable apply slot on a pre-change job literal.
        apply_state: breakdown_core::ai::ApplyState::Idle,
        apply_run_id: None,
        apply_result: None,
    }
}

fn schedule_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    client: Arc<RecordingScheduleClient>,
) -> ScheduleImportWorker<FakeQueue, RecordingScheduleClient> {
    ScheduleImportWorker {
        queue,
        client,
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        // CodeRabbit review, PR #967: the flat branch's prompt (unused here).
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    }
}

/// Issue #221: a CSV job must stay on the native parser — the LLM must never
/// be reached, and the preview must be produced from the CSV rows.
#[tokio::test]
async fn schedule_worker_parses_csv_natively_without_the_llm() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingScheduleClient::default());
    let worker = schedule_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&client),
    );
    let job = schedule_job(SourceFormat::Csv);

    let handle = worker
        .process(
            &job,
            "test-worker",
            b"scene_number,shooting_day_label\n1,T1\n".as_slice(),
        )
        .await
        .expect("CSV must parse natively");

    assert!(
        client.seen.lock().unwrap().is_empty(),
        "the LLM must not be reached for a CSV job"
    );
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ShootingSchedule = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(
        queue.state.lock().unwrap().succeeded,
        vec![job.id],
        "the job must be marked succeeded"
    );
    let telemetry = &queue.state.lock().unwrap().telemetry[0];
    assert!(
        telemetry.provider.is_none(),
        "native CSV runs record no provider"
    );
}

/// Issue #221: a plain-text job is routed through the LLM extraction path
/// with the raw document text.
/// CodeRabbit review, PR #1206: the flat schedule path records the
/// completed-call usage carried by a claim-lost failure before abandoning the
/// job — the same rule as the script chunk path.
#[tokio::test]
async fn a_schedule_claim_lost_failure_records_its_billed_usage_before_abandoning() {
    let usage = LlmCallUsage {
        tokens_in: 55,
        tokens_out: 25,
        cached_tokens_in: 0,
        energy_millijoules: 3,
    };
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingScheduleClient {
        guarded_claim_loss: Some(usage),
        ..RecordingScheduleClient::default()
    });
    let worker = schedule_worker(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = schedule_job(SourceFormat::PlainText);
    let error = worker
        .process(&job, "test-worker", b"T1 - scene 1: kitchen\n".as_slice())
        .await
        .expect_err("a lost claim must abandon the job");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "the claim loss surfaces as Conflict: {error:?}"
    );
    assert_eq!(
        queue.state.lock().unwrap().appended_calls,
        vec![breakdown_core::ai::BilledCall {
            provider: LlmProvider::Neuralwatt,
            model: "deepseek-v4-flash".to_owned(),
            usage,
            component: breakdown_core::ai::BilledComponent::Extraction,
        }],
        "the usage billed before the claim loss reaches the ledger before abandoning"
    );
}

#[tokio::test]
async fn schedule_worker_routes_plain_text_through_the_llm() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingScheduleClient::default());
    let worker = schedule_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&client),
    );
    let job = schedule_job(SourceFormat::PlainText);

    let handle = worker
        .process(
            &job,
            "test-worker",
            b"T1 - scene 1: kitchen\nT2 - scene 2: park\n".as_slice(),
        )
        .await
        .expect("plain text must be routed through the LLM");

    let seen = client.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "the LLM must be called exactly once");
    assert!(
        seen[0].contains("kitchen"),
        "the LLM must receive the document text, got: {}",
        seen[0]
    );
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ShootingSchedule = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.rows.len(), 1);
    let telemetry = &queue.state.lock().unwrap().telemetry[0];
    assert_eq!(
        telemetry.provider,
        Some(LlmProvider::Neuralwatt),
        "an LLM extraction records the provider"
    );
    // Issue #295: model/kind/latency/apply-state must be recorded, not the
    // `Default` of a deleted struct field.
    assert_eq!(telemetry.model.as_deref(), Some("deepseek-v4-flash"));
    assert_eq!(telemetry.doc_kind, Some(DocumentKind::Schedule));
    // RecordingScheduleClient sleeps ≥ 2 ms inside the measured window, so a
    // recorded latency is guaranteed ≥ 2 — a deleted field would be 0.
    assert!(
        telemetry.latency_total >= 2,
        "latency_total must be recorded, got {}",
        telemetry.latency_total
    );
    assert_eq!(
        telemetry.apply_state,
        TelemetryApplyState::NotApplied,
        "a preview-only schedule run is explicitly NotApplied"
    );
}

/// Issue #221 / #1024: a PDF schedule is extracted by the document engine and
/// then routed through the LLM.
///
/// Since issue #1024 a PDF schedule always streams PAGE IMAGES (every PDF
/// adapter renders, so `streams_page_images` is purely about the source format).
/// The fixture therefore has NO page transport, and the contract it proves is the
/// loud one: the job fails instead of silently degrading to one flat text call
/// the pre-#960 pipeline used. The successful page-by-page path is covered by the
/// vision tests below (they assert one page call per page).
#[tokio::test]
async fn a_pdf_schedule_without_a_page_transport_fails_loudly() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingScheduleClient::default());
    let worker = schedule_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&client),
    );
    let job = schedule_job(SourceFormat::Pdf);

    let error = worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await
        .expect_err("a PDF schedule needs a page transport");
    assert!(
        error.to_string().contains("vision"),
        "the failure must name the missing page transport, got: {error}"
    );
    assert!(
        client.seen.lock().unwrap().is_empty(),
        "no flat-text request may be sent for a PDF any more"
    );
}

#[tokio::test]
async fn script_worker_assembles_preview_and_telemetry() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. KITCHEN - DAY\nA\n2. EXT. PARK - NIGHT\nB",
        )
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 2);
    assert_eq!(preview.title.as_deref(), Some("fixture"));
    let state = queue.state.lock().unwrap();
    assert_eq!(state.succeeded, vec![job.id]);
    assert_eq!(state.telemetry.len(), 1);
    assert_eq!(state.telemetry[0].chunk_count, 2);
    // Issue #295: the worker must record its provider/model/kind — not the
    // `Default` of a deleted struct field.
    assert_eq!(state.telemetry[0].provider, Some(LlmProvider::Neuralwatt));
    assert_eq!(
        state.telemetry[0].model.as_deref(),
        Some("deepseek-v4-flash")
    );
    assert_eq!(state.telemetry[0].doc_kind, Some(DocumentKind::Script));
    // The FakeLlmClient sleeps ≥ 2 ms per chunk inside the measured window,
    // so a recorded latency is guaranteed ≥ 2 — a deleted field would be 0.
    assert!(
        state.telemetry[0].latency_total >= 2,
        "latency_total must be recorded, got {}",
        state.telemetry[0].latency_total
    );
    // Issue #171: a job that only reached preview is explicitly NotApplied
    // (edit_distance NULL), never a misleading zero.
    assert_eq!(
        state.telemetry[0].apply_state,
        TelemetryApplyState::NotApplied
    );
    assert_eq!(state.telemetry[0].apply_state.edit_distance(), None);
    assert_eq!(state.telemetry[0].apply_state.accept_as_is(), None);
}

// ===========================================================================
// Preview row identity (issue #1097)
// ===========================================================================

/// The `293.pdf` shape: a broadcast script prints its slug line per scene and
/// those lines carry no scene number, so the SAME heading opens several scenes
/// (a pick-up at one location). The heading is the base of
/// [`breakdown_core::ai::stable_draft_ref`], which is why the ordinal has to be
/// the row's own position and not a counter that only advances on a degraded
/// chunk — a shared reference made the whole preview unapplyable, because the
/// apply keys its mappings by that value and refuses a second decision for one
/// reference (`ai-import.apply-duplicate-mapping`).
#[tokio::test]
async fn script_worker_keeps_two_rows_of_one_heading_apart() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let preview = extract_preview(
        &worker,
        &previews,
        &job,
        "I/T - KLINIKUM / OP\nBEN wartet auf den Arzt.\nI/T - KLINIKUM / OP\nANNA kommt herein.\n",
    )
    .await;
    assert_eq!(preview.scenes.len(), 2, "the document declares two scenes");
    assert_ne!(
        preview.scenes[0].draft_ref, preview.scenes[1].draft_ref,
        "two rows must not share the mapping reference the apply keys on"
    );
}

/// The same shape through the apply worker: one decision per preview row — the
/// only payload a client can send — is accepted as TWO create commands (not as a
/// `409`, and not as one row carrying the union).
///
/// This asserts COMMAND DISPATCH against the fake ports, not the read model; the
/// projection half of the acceptance criterion is
/// `script_apply_keeps_two_rows_of_one_heading_apart` in `crates/integration-tests`
/// (real `SceneCommandsImpl` + scene projector + read adapter).
#[tokio::test]
async fn script_apply_dispatches_two_create_commands_for_two_rows_of_one_heading() {
    let queue = Arc::new(FakeQueue::default());
    let mappings = Arc::new(FakeMappings::default());
    let commands = Arc::new(FakeSceneCommands::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let import_worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let preview = extract_preview(
        &import_worker,
        &previews,
        &job,
        "I/T - KLINIKUM / OP\nBEN wartet auf den Arzt.\nI/T - KLINIKUM / OP\nANNA kommt herein.\n",
    )
    .await;
    let decisions: Vec<ApplyMapping> = preview
        .scenes
        .iter()
        .map(|row| create_decision(&row.draft_ref))
        .collect();
    let worker = script_apply_worker(
        Arc::clone(&commands),
        Arc::clone(&mappings),
        Arc::clone(&queue),
    );
    let result = worker
        .apply_script(ApplyScriptRequest {
            continuity_selections: Vec::new(),
            acknowledged_uncertainties: Vec::new(),
            categories: Vec::new(),
            actor: UserId::from_sub("ai-test-user"),
            preview_id: job.id,
            preview: &preview,
            decisions: &decisions,
            episode_id: breakdown_core::shared::EpisodeId::new(),
            season_id: breakdown_core::shared::SeasonId::new(),
            project_id: None,
            // Single-episode flow fixtures: no group targets, no episode creation (issue #581).
            block_id: breakdown_core::shared::BlockId::new(),
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
            telemetry: None,
            known_episodes: Vec::new(),
        })
        .await
        .expect("an accept-everything apply must succeed");
    assert_eq!(
        result.applied.len(),
        2,
        "both rows are applied, not merged into one"
    );
    assert_eq!(
        commands.created.lock().unwrap().len(),
        2,
        "two scenes, not one row carrying the union"
    );
    assert_ne!(
        result.applied[0].aggregate_id, result.applied[1].aggregate_id,
        "each decision must create its own scene"
    );
}

/// Extract `document` through the production worker and read the stored preview
/// back — both tests above start that way (issue #1097).
async fn extract_preview(
    worker: &ScriptImportWorker<FakeQueue, FakeLlmClient>,
    previews: &MemoryAiPreviewStore,
    job: &AiImportJob,
    document: &str,
) -> ScriptContext {
    let handle = worker
        .process_text(job, "test-worker", document)
        .await
        .expect("extraction");
    let payload = previews
        .get(&handle)
        .await
        .expect("preview read")
        .expect("stored preview");
    serde_json::from_slice(&payload).expect("stored preview decodes")
}

// ===========================================================================
// Scene reconciliation (issue #758)
// ===========================================================================

/// Script worker with an injectable LLM client, so a test can vary the answer
/// per chunk (the shared [`script_worker`] helper always uses `FakeLlmClient`).
fn script_worker_with_client<C: LlmClient + 'static>(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    client: C,
) -> ScriptImportWorker<FakeQueue, C> {
    ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue,
        client: Arc::new(client),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: 4,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    }
}

/// Two scene headings in the production German short form, the first under an
/// `Ep.:` marker, so the deterministic scan has full metadata to reconcile
/// against.
const TWO_SCENE_GERMAN_SCRIPT: &str =
    "Ep.: 3 (Der Unfall)\n1. I/T - K\u{dc}CHE\nA\n\n2. A/N - PARK\nB";

/// Returns an EMPTY `scenes` array for the first chunk and one row for every
/// later chunk — the exact model behaviour that silently deleted 53 of 57
/// scenes in the field report (issue #758).
#[derive(Clone, Default)]
struct FakeLlmClientEmptyFirstChunk {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientEmptyFirstChunk {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let scenes = if call == 0 {
            Vec::new()
        } else {
            vec![DraftScene {
                draft_ref: "model-row".to_owned(),
                summary: Some("B".to_owned()),
                ..Default::default()
            }]
        };
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes,
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #758 (data loss): a chunk whose extraction returns an empty `scenes`
/// array must not lose its scene. The row is rebuilt from the deterministic
/// heading, carries a non-blocking `DroppedRow` uncertainty, and the job still
/// succeeds — the reviewer sees the scene instead of a short preview.
#[tokio::test]
async fn script_worker_rebuilds_a_chunk_that_returned_no_scenes() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientEmptyFirstChunk::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", TWO_SCENE_GERMAN_SCRIPT)
        .await
        .expect("a chunk without rows must not fail the job");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "one paid call per chunk");

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes.len(),
        2,
        "both detected headings must reach the preview"
    );
    // Counters: the document stated two scenes, the model produced one, one row
    // was rebuilt from the heading. The shortfall stays visible.
    assert_eq!(preview.scenes_detected, 2);
    assert_eq!(preview.scenes_extracted, 1);
    assert_eq!(preview.scenes_synthesized, 1);

    // The rebuilt row carries ONLY document metadata — never model output.
    let rebuilt = &preview.scenes[0];
    assert_eq!(rebuilt.scene_number, Some(1));
    assert_eq!(rebuilt.mood.as_deref(), Some("I/T"));
    assert_eq!(
        rebuilt.episode.as_ref().and_then(|episode| episode.number),
        Some(3)
    );
    assert_eq!(rebuilt.summary, None);
    assert!(rebuilt.characters.is_empty());
    assert!(rebuilt.outfits.is_empty());
    assert_eq!(
        rebuilt.scene_score, None,
        "a row without content is never scored"
    );
    // The model's row is untouched and comes second.
    assert_eq!(preview.scenes[1].summary.as_deref(), Some("B"));

    // Code-keyed degradation: one non-blocking uncertainty naming the row.
    assert_eq!(preview.uncertainties.len(), 1);
    let uncertainty = &preview.uncertainties[0];
    assert_eq!(uncertainty.scene_index, 0);
    assert_eq!(uncertainty.field, "extraction");
    assert_eq!(uncertainty.kind, UncertaintyKind::DroppedRow);
    assert!(
        !uncertainty.kind.blocks_apply(),
        "the reviewer must still be able to apply the preview"
    );
    assert!(uncertainty.note.contains("I/T"), "note names the heading");

    let state = queue.state.lock().unwrap();
    assert_eq!(state.succeeded, vec![job.id], "the job still succeeds");
    assert_eq!(state.telemetry.len(), 1);
    assert_eq!(state.telemetry[0].scenes_detected, 2);
    assert_eq!(state.telemetry[0].scenes_extracted, 1);
    assert_eq!(state.telemetry[0].scenes_synthesized, 1);
}

/// A healthy run must record `detected == extracted` and synthesize nothing, so
/// the field report's shortfall would have been visible immediately.
#[tokio::test]
async fn script_worker_records_matching_scene_counters_for_a_healthy_run() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", TWO_SCENE_GERMAN_SCRIPT)
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes_detected, 2);
    assert_eq!(preview.scenes_extracted, 2);
    assert_eq!(preview.scenes_synthesized, 0);
    assert!(
        preview.uncertainties.is_empty(),
        "a healthy run records no degradation"
    );

    let state = queue.state.lock().unwrap();
    assert_eq!(state.telemetry[0].scenes_detected, 2);
    assert_eq!(state.telemetry[0].scenes_extracted, 2);
    assert_eq!(state.telemetry[0].scenes_synthesized, 0);
}

/// Issue #1081: one scene whose block states prose, so a TL;DR is expected.
/// The action line is what the measured corpus calls prose — the threshold is
/// `summary_prose_min_words` alphabetic words over the whole body.
const PROSE_SCENE_SCRIPT: &str = "1. I/T - KLINIKUM\nTag 1\nMATTEO MOREAU\nJULIA BERGER\nAuf dem Flur rennt Julia an der \nStation vorbei und ruft nach dem Arzt. Der Arzt kommt aus dem OP und sieht sie \nerschrocken an, als die Tür aufschlägt und der Patient auf dem Boden liegt.\n***";

/// Issue #1081: the measured `292.pdf` cross-cut stub — day marker, cast list,
/// the cross-cut reference and the closing marker. No prose, so no summary can
/// exist and the worker must not pay for a re-request.
const CROSS_CUT_STUB_SCRIPT: &str = "1. I/T - KLINIKUM\nTag 1\nMATTEO MOREAU\nJULIA BERGER\nFRIDA BÄUMER\nCHRIS SCHMIDT\nKLINIKPERSONAL (OT)\nBESUCHER (OT)\nWechselschnitt mit Bild 11\n***";

/// Issue #1081 (review round 5): a real scene whose whole body is one short action
/// sentence — below the PAID threshold, above the REPORTING one.
const SHORT_ACTION_SCENE_SCRIPT: &str =
    "1. I/T - K\u{dc}CHE\nTag 1\nBen pr\u{fc}ft die Kost\u{fc}me.";

/// Answers the first request for a chunk without a TL;DR and every later one
/// with it — the measured failure (the model simply omits `summary` on a block
/// that states prose) and the repair the bounded re-request is meant to buy.
#[derive(Clone, Default)]
struct FakeLlmClientSummarisesOnRetry {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientSummarisesOnRetry {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let summary = (call > 0)
            .then(|| "Julia sucht den Arzt und findet den Patienten am Boden.".to_owned());
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    // The document states scene 1 in the heading, so the model
                    // echoes it: the row has an IDENTITY, which is what the
                    // summary match uses (the flat seam declares no scene index,
                    // so position is not available as identity there).
                    scene_number: Some(1),
                    summary,
                    // The cast is answered on BOTH calls on purpose (issue #1089):
                    // this fake isolates the TL;DR dimension, so the row must not
                    // also carry a cast gap that the field-driven seam would
                    // report and a later reviewer would read as this test's
                    // subject.
                    characters: vec![DraftCharacter::from("JULIA BERGER")],
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Never answers a TL;DR, however often it is asked — the case the re-request
/// cannot repair, which must therefore be REPORTED instead of silently kept.
#[derive(Clone, Default)]
struct FakeLlmClientNeverSummarises {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientNeverSummarises {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1081: the extraction answered without a TL;DR on a block that states
/// prose. ONE bounded re-request per chunk fixes it, the row reaches the preview
/// with its summary, and no gap is reported — the reviewer sees a complete card
/// instead of an empty one.
#[tokio::test]
async fn script_worker_retries_a_chunk_that_answered_without_a_summary() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientSummarisesOnRetry::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .expect("a missing summary is repaired, never a job failure");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "one extraction call plus exactly one bounded summary re-request"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 1);
    assert_eq!(
        preview.scenes[0].summary.as_deref(),
        Some("Julia sucht den Arzt und findet den Patienten am Boden."),
        "the re-request's summary reaches the row"
    );
    assert!(
        preview
            .uncertainties
            .iter()
            .all(|uncertainty| uncertainty.field != "summary" && uncertainty.field != "characters"),
        "a repaired row is not a summary/cast gap (issue #1108 deterministically offers the outfit gap): {:?}",
        preview.uncertainties
    );
}

/// Issue #1081: the re-request did not help, so the gap must be VISIBLE — one
/// non-blocking `DroppedRow` uncertainty under the `summary` field naming the
/// chunk, and an honestly unscored synopsis (`None`, never a fabricated `0.0`).
#[tokio::test]
async fn script_worker_reports_a_summary_gap_the_retry_could_not_fill() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientNeverSummarises::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the retry is bounded: it is never retried again"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes[0].summary, None);
    assert_eq!(
        preview.scenes[0].synopsis_score, None,
        "an unscored synopsis stays None — a 0.0 would claim a scored-and-bad summary"
    );
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "summary")
        .expect("the missing TL;DR is reported");
    assert_eq!(gap.scene_index, 0);
    assert_eq!(gap.kind, UncertaintyKind::DroppedRow);
    assert!(
        !gap.kind.blocks_apply(),
        "the reviewer must still be able to apply the preview"
    );
    assert!(
        gap.note.contains("states action"),
        "the note says WHY the summary is missing: {}",
        gap.note
    );
}

/// Answers every request with a cast list whose FIRST entry is JSON debris and
/// whose second is the real figure, plus one outfit that references index 1 — the
/// lever-1 shape (issue #1089) that only works if the ref is resolved against the
/// list the MODEL emitted.
#[derive(Clone, Default)]
struct FakeLlmClientRefersToItsOwnCast {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientRefersToItsOwnCast {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    summary: Some("Julia sucht den Arzt und findet den Patienten.".to_owned()),
                    characters: vec![
                        // Index 0: names nobody, dropped by the #1080 guard.
                        DraftCharacter::from("}]}],"),
                        // Index 1: the figure the outfit points at.
                        DraftCharacter::from("MATTEO MOREAU"),
                    ],
                    outfits: vec![DraftOutfit {
                        // A spelling the free-text match could never resolve, which
                        // is exactly why the answer carries a self-reference.
                        character_name: "Matteo".to_owned(),
                        name: "Arztkittel".to_owned(),
                        source_quote: "Arzt".to_owned(),
                        origin: DraftOutfitOrigin::ExplicitQuote,
                        character_ref: Some(1),
                        ..DraftOutfit::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1089 (lever 1): the outfit binds to the cast entry its `character_ref`
/// names, and the binding happens against the MODEL's own list — BEFORE the #1080
/// guard drops the debris entry at index 0. Resolving afterwards would shift the
/// index by one and put the look on a different figure, which is the silent
/// misattribution this ordering exists to prevent.
#[tokio::test]
async fn an_outfit_binds_to_its_character_ref_before_the_cast_guard_drops_debris() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientRefersToItsOwnCast::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a complete answer buys no repair"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes[0]
            .characters
            .iter()
            .map(|character| character.name.as_str())
            .collect::<Vec<_>>(),
        vec!["MATTEO MOREAU"],
        "the debris entry is still dropped (#1080)"
    );
    assert_eq!(
        preview.scenes[0].outfits.len(),
        1,
        "the outfit survives because its ref resolved: {:?}",
        preview.uncertainties
    );
    assert_eq!(
        preview.scenes[0].outfits[0].character_name, "MATTEO MOREAU",
        "the ref, not the garbled name, decides the figure"
    );
    assert!(
        preview
            .uncertainties
            .iter()
            .all(|uncertainty| uncertainty.field != "outfits"),
        "a bound outfit is not a dropped outfit: {:?}",
        preview.uncertainties
    );
}

/// Answers the first request for a chunk without a TL;DR AND without a cast, and
/// every later one with both — the lever-3 shape (issue #1089): ONE paid
/// re-request, two repairable fields repaired.
#[derive(Clone, Default)]
struct FakeLlmClientRepairsEverythingOnRetry {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientRepairsEverythingOnRetry {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let repaired = self.calls.fetch_add(1, Ordering::SeqCst) > 0;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    summary: repaired.then(|| {
                        "Julia sucht den Arzt und findet den Patienten am Boden.".to_owned()
                    }),
                    characters: if repaired {
                        vec![DraftCharacter::from("JULIA BERGER")]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Answers the re-request with the TL;DR but STILL without a cast — the field the
/// seam cannot repair, which must therefore be reported under its own name.
#[derive(Clone, Default)]
struct FakeLlmClientRepairsSummaryOnlyOnRetry {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientRepairsSummaryOnlyOnRetry {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let repaired = self.calls.fetch_add(1, Ordering::SeqCst) > 0;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    summary: repaired.then(|| {
                        "Julia sucht den Arzt und findet den Patienten am Boden.".to_owned()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1089 (lever 3): the bounded repair pass is a SEAM, not a summary special
/// case. The SAME single re-request fills every repairable field that came back
/// empty — here the TL;DR and the cast — so recovering the cast costs no second
/// paid call. One call, two fields: that is the whole claim of the lever, and the
/// call count is what makes it falsifiable.
#[tokio::test]
async fn script_worker_repairs_the_cast_from_the_same_bounded_re_request() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientRepairsEverythingOnRetry::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .expect("a missing cast is repaired, never a job failure");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "one extraction call plus exactly one bounded re-request, for BOTH gaps"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 1);
    assert_eq!(
        preview.scenes[0].summary.as_deref(),
        Some("Julia sucht den Arzt und findet den Patienten am Boden."),
        "the same re-request's TL;DR reaches the row"
    );
    assert_eq!(
        preview.scenes[0]
            .characters
            .iter()
            .map(|character| character.name.as_str())
            .collect::<Vec<_>>(),
        vec!["JULIA BERGER"],
        "the same re-request's cast reaches the row"
    );
    assert!(
        preview
            .uncertainties
            .iter()
            .all(|uncertainty| uncertainty.field != "summary" && uncertainty.field != "characters"),
        "a row repaired on both fields is not a summary/cast gap (issue #1108 deterministically offers the outfit gap): {:?}",
        preview.uncertainties
    );
}

/// Issue #1089 (lever 3): what the re-request could not fill is reported under
/// ITS OWN field name — a cast gap next to the TL;DR gap it was bought for, not
/// hidden behind it — and the note states which of the two causes applied, exactly
/// like the #1081 summary report. Non-blocking: the reviewer can still apply.
#[tokio::test]
async fn script_worker_reports_a_cast_gap_the_retry_could_not_fill() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientRepairsSummaryOnlyOnRetry::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the re-request is bounded: a cast it did not answer is never re-bought"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes[0].summary.as_deref(),
        Some("Julia sucht den Arzt und findet den Patienten am Boden."),
        "the field the re-request DID fill is filled"
    );
    assert!(preview.scenes[0].characters.is_empty());
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "characters")
        .expect("the cast the re-request did not supply is reported");
    assert_eq!(gap.scene_index, 0);
    assert_eq!(gap.kind, UncertaintyKind::DroppedRow);
    assert!(
        !gap.kind.blocks_apply(),
        "the reviewer must still be able to apply the preview"
    );
    assert!(
        gap.note.contains("states action"),
        "the note says WHY the cast is missing: {}",
        gap.note
    );
}

/// Issue #1089 (lever 3, review round 1): answers the re-request with a cast that
/// CANNOT name anybody — the #1080 drop path removes it. The row therefore reaches
/// the preview without a cast, and the job must report it as a GAP, never as a
/// recovered cast and a gap at the same time.
#[derive(Clone, Default)]
struct FakeLlmClientRepairsCastToDebris {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientRepairsCastToDebris {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let repaired = self.calls.fetch_add(1, Ordering::SeqCst) > 0;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    summary: repaired.then(|| {
                        "Julia sucht den Arzt und findet den Patienten am Boden.".to_owned()
                    }),
                    characters: if repaired {
                        // Punctuation, not a name: `verify_draft_characters` drops it.
                        vec![DraftCharacter::from(":")]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1089 (lever 3, review round 1): a prose block that answers WITH its TL;DR
/// and without its cast. No summary gap means no re-request is bought — the paid
/// gate is the TL;DR — so the cast gap's note must say so instead of blaming a
/// re-request that never happened.
#[derive(Clone, Default)]
struct FakeLlmClientAnswersSummaryWithoutCast {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientAnswersSummaryWithoutCast {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    summary: Some(
                        "Julia sucht den Arzt und findet den Patienten am Boden.".to_owned(),
                    ),
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1089 (lever 3, review round 1): recovery is counted AFTER the verifier, so
/// a repaired cast the #1080 drop path empties is a gap and not a recovery. The
/// observable half of that promise is the note: the row is reported as a cast gap
/// even though the re-request answered.
#[tokio::test]
async fn script_worker_does_not_count_a_repaired_cast_the_verifier_drops() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientRepairsCastToDebris::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .expect("a cast that names nobody is a reported gap, never a job failure");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the re-request is still the only one: the debris answer is not re-bought"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes[0].summary.as_deref(),
        Some("Julia sucht den Arzt und findet den Patienten am Boden."),
        "the field the re-request answered is filled"
    );
    assert!(
        preview.scenes[0].characters.is_empty(),
        "the debris value is not a figure"
    );
    // TWO notes about the same row, and both are wanted: the #1080 drop path says
    // WHICH value named nobody, the cast-gap report says the row now has no cast.
    let cast_notes: Vec<&str> = preview
        .uncertainties
        .iter()
        .filter(|uncertainty| uncertainty.field == "characters")
        .map(|uncertainty| uncertainty.note.as_str())
        .collect();
    assert!(
        cast_notes
            .iter()
            .any(|note| note.contains("the value names nobody")),
        "the dropped value is still reported by the #1080 path: {cast_notes:?}"
    );
    let gap = cast_notes
        .iter()
        .find(|note| note.contains("states action"))
        .unwrap_or_else(|| {
            panic!("a cast the verifier emptied is a GAP, not a recovery: {cast_notes:?}")
        });
    assert!(
        gap.contains("the bounded re-request did not supply one either"),
        "the note names the cause that applied: {gap}"
    );
}

/// Issue #1089 (lever 3, review round 1): the note must not claim a re-request that
/// was never bought. With the TL;DR present, the paid gate (`needs_summary`) makes no
/// call, so a cast-only gap is reported as exactly that — one call, one note, and the
/// note says which cause applied.
#[tokio::test]
async fn script_worker_says_no_re_request_was_bought_for_a_cast_only_gap() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientAnswersSummaryWithoutCast::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .expect("a cast-only gap is reported, never a job failure");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the cast gap alone does not buy a re-request: the paid gate is the TL;DR"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "characters")
        .expect("the cast gap is reported under its own field");
    assert!(
        gap.note
            .contains("the cast gap alone does not buy a re-request"),
        "the note names the cause that applied, not one that did not: {}",
        gap.note
    );
    assert!(
        !gap.note.contains("did not supply one either"),
        "no re-request was bought, so it cannot have failed to supply: {}",
        gap.note
    );
}

/// Issue #1081, the other half of the measured rate: the block of a cross-cut
/// stub states no prose at all, so the empty card is CORRECT. No paid re-request
/// is spent on it and no gap is claimed — blaming the model for a TL;DR the
/// script cannot supply would be a false alarm on every one of these rows. The
/// apply's `CompletenessField::Synopsis` verdict is where such a scene surfaces.
#[tokio::test]
async fn script_worker_does_not_retry_a_cross_cut_stub() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientNeverSummarises::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", CROSS_CUT_STUB_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a block without prose is not re-requested"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes[0].summary, None);
    assert!(
        preview
            .uncertainties
            .iter()
            .all(|uncertainty| uncertainty.field != "summary"),
        "a block the script cannot summarise is not a model gap: {:?}",
        preview.uncertainties
    );
}

/// Issue #1081 (CodeRabbit review round 1): the repair is a paid call of its own,
/// so it is PERSISTED next to the answer it repairs — otherwise a crash-resume
/// reloads the first answer, finds the same blank TL;DR and buys the repair again.
///
/// The stored unit stays the FIRST paid call (`payload`), because that is what the
/// merge folds; the repair rides in its own slot.
#[tokio::test]
async fn script_worker_persists_the_summary_repair_with_the_chunk() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let store = Arc::new(InMemoryChunkStore::default());
    let client = FakeLlmClientSummarisesOnRetry::default();
    let calls = Arc::clone(&client.calls);
    let worker = repair_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
        client,
    );
    let job = script_job(AiImportJobId::new());

    worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let stored = breakdown_core::ai::AiImportChunkStore::load(store.as_ref(), job.id)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "one chunk in, one chunk row out");
    let chunk = &stored[0];
    assert_eq!(
        chunk.payload.scenes[0].summary, None,
        "the stored payload stays the first paid call — the merge folds THAT"
    );
    assert_eq!(
        chunk
            .repair
            .as_ref()
            .and_then(|repair| repair.scenes[0].summary.as_deref()),
        Some("Julia sucht den Arzt und findet den Patienten am Boden."),
        "the bounded re-request's answer is stored with the chunk"
    );
}

/// Issue #1081 (review round 1): the other half of the persistence rule — a
/// resumed chunk REPLAYS the stored repair instead of buying it a second time, and
/// the repaired summary still reaches the preview.
#[tokio::test]
async fn a_resumed_chunk_replays_the_stored_summary_repair_instead_of_buying_it() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // A chunk stored by an attempt that already ran the repair: the first answer
    // carries no TL;DR, the `repair` slot carries one.
    let store = Arc::new(InMemoryChunkStore::default());
    {
        let mut chunks = store.chunks.lock().unwrap();
        chunks.push(breakdown_core::ai::StoredChunk {
            chunk_index: 0,
            payload: ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    // The stored first answer states the number the heading
                    // declares but no TL;DR; the repair below carries the same
                    // number with one.
                    scene_number: Some(1),
                    summary: None,
                    ..DraftScene::default()
                }],
                ..ScriptContext::default()
            },
            usage: LlmCallUsage::default(),
            repair: Some(ScriptContext {
                scenes: vec![DraftScene {
                    // The stored repair identifies its row the same way a live
                    // answer must: a flat seam declares no index, so position is
                    // not identity there (review round 4).
                    scene_number: Some(1),
                    summary: Some("Aus der gespeicherten Reparatur.".to_owned()),
                    ..DraftScene::default()
                }],
                ..ScriptContext::default()
            }),
        });
    }
    let client = FakeLlmClientNeverSummarises::default();
    let calls = Arc::clone(&client.calls);
    let worker = repair_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
        client,
    );
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a stored repair is replayed, never re-bought"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes[0].summary.as_deref(),
        Some("Aus der gespeicherten Reparatur.")
    );
    assert!(
        preview
            .uncertainties
            .iter()
            .all(|uncertainty| uncertainty.field != "summary"),
        "a replayed repair is not a gap: {:?}",
        preview.uncertainties
    );
}

/// Issue #1081 (CodeRabbit review round 1): a TL;DR the #668 guard nulled is still
/// an EMPTY card, and with no decision model configured nothing scored it either —
/// so the row would reach the preview as `summary: null` + `synopsis_score: null`
/// with no explanation at all, which is the silent blank this change removes. The
/// note names the guard as the cause and the score stays `None` (unscored), while a
/// SCORED guard-nulled row keeps its honest `Some(0.0)` elsewhere (#722).
#[derive(Clone, Default)]
struct FakeLlmClientAnswersMetaSummary {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientAnswersMetaSummary {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    scene_number: Some(1),
                    summary: Some("Dieser Block enthaelt keine Handlung.".to_owned()),
                    ..DraftScene::default()
                }],
                ..ScriptContext::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

#[tokio::test]
async fn a_guard_nulled_summary_is_reported_when_no_scoring_pass_explains_it() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientAnswersMetaSummary::default();
    let calls = Arc::clone(&client.calls);
    // `repair_worker` composes `decision: None` — the case this test exists for.
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "a guard-nulled summary is a missing summary, so the bounded re-request runs once"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes[0].summary, None, "the guard nulled it");
    assert_eq!(
        preview.scenes[0].synopsis_score, None,
        "no scoring pass ran, so the score stays honestly None (never a fabricated 0.0)"
    );
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "summary")
        .expect("an unexplained blank synopsis is reported");
    assert!(
        gap.note.contains("#668"),
        "the note names the guard as the cause instead of blaming a dropped summary: {}",
        gap.note
    );
    assert!(!gap.kind.blocks_apply(), "the preview stays appliable");
}

/// Issue #1081 (CodeRabbit review round 2): when the ledger refuses the write, the
/// repair's billed usage must still be accounted for before the attempt fails.
///
/// The round-1 fix turned the swallowed error into `?`, which stopped the silent
/// under-report but dropped the numbers on the floor if all three write attempts
/// failed. The usage now gets its OWN write window — the same bounded,
/// idempotency-keyed route the in-flight-chunk path uses before a hold or a
/// terminal failure (issue #970) — and only then the attempt fails.
///
/// The ledger here refuses exactly the three attempts of the repair's own append
/// (the fake's `fail_appends` switch, set by the client on its second call, so the
/// extraction's append has already committed), and the fourth attempt — the
/// usage's own — succeeds. Without that second window the row would carry no trace
/// of the paid repair.
/// Which ledger fault the repair arms on its second call.
#[derive(Clone, Copy)]
enum LedgerFault {
    /// All three attempts fail before committing.
    RefuseWrites,
    /// Every attempt fails before committing: the repair's own window, the
    /// `record_attempt_usage` window after it, and the post-park drain that
    /// follows THAT (issue #1093) — the ledger is down for the whole attempt.
    /// Three windows, three bounded tries each.
    RefuseEveryWrite,
    /// Exactly the two write windows fail (six attempts) and the post-park drain
    /// behind them succeeds — the PostgreSQL blip that recovers inside the
    /// attempt (issue #1093, CodeRabbit review PR #1104).
    RecoverAfterTheWindows,
    /// The write commits and the acknowledgement is lost.
    LoseAcks,
}

#[derive(Clone)]
struct FakeLlmClientFailsRepairWhileTheLedgerRefusesWrites {
    queue: Arc<FakeQueue>,
    calls: Arc<AtomicUsize>,
    arm: LedgerFault,
}

#[async_trait]
impl LlmClient for FakeLlmClientFailsRepairWhileTheLedgerRefusesWrites {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            return Ok(LlmCallOutcome::new(
                ScriptContext {
                    title: Some("fixture".to_owned()),
                    scenes: vec![DraftScene {
                        scene_number: Some(1),
                        ..DraftScene::default()
                    }],
                    ..ScriptContext::default()
                },
                LlmCallUsage::default(),
            ));
        }
        // The repair is billed even though it fails, and the ledger misbehaves for
        // exactly the three attempts its own append makes.
        {
            let mut state = self.queue.state.lock().unwrap();
            match self.arm {
                LedgerFault::RefuseWrites => state.fail_appends = 3,
                LedgerFault::RefuseEveryWrite => state.fail_appends = 9,
                LedgerFault::RecoverAfterTheWindows => state.fail_appends = 6,
                LedgerFault::LoseAcks => state.lose_acks_after_commit = 3,
            }
        }
        Err(
            DomainError::validation("the provider refused the repair").with_billed_usage(vec![
                LlmCallUsage {
                    tokens_in: 77,
                    ..LlmCallUsage::default()
                },
            ]),
        )
    }
}

#[tokio::test]
async fn a_billed_repair_survives_a_ledger_that_refuses_the_write() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientFailsRepairWhileTheLedgerRefusesWrites {
        queue: Arc::clone(&queue),
        calls: Arc::new(AtomicUsize::new(0)),
        arm: LedgerFault::RefuseWrites,
    };
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let result = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "extraction plus one repair"
    );
    let error =
        result.expect_err("an unrecordable paid call fails the attempt instead of continuing");
    // WHICH error matters (review round 5): the worker must fail with the LEDGER's
    // retryable verdict, not the provider's `Validation` — the finalizer treats a
    // validation failure as permanent and would never let the job recover.
    assert_eq!(
        error.code().code,
        "domain.service-unavailable",
        "the ledger's verdict surfaces, not the provider's: {error:?}"
    );
    let recorded = queue.partial_usage();
    assert_eq!(
        recorded.iter().map(|call| call.tokens_in).sum::<u64>(),
        77,
        "the repair's billed usage reaches the row through its own write window: {recorded:?}"
    );
}

/// Issue #1093: a paid call is counted even when BOTH of its ledger write windows
/// fail, because the usage is parked outside PostgreSQL and drained later.
///
/// The round-4 review of PR #1091 accepted this risk, and the issue generalises
/// it beyond the summary repair: the ledger (`ai_import.billed_calls`) lives in
/// the SAME database as the job row, so a PostgreSQL outage longer than the
/// bounded retry leaves nothing behind — not even a flag, which would need the
/// same unavailable database. The attempt then fails (correct), but the retry
/// resumes its accounting from that row and reports a cost that is too low,
/// silently.
///
/// The fake ledger refuses all SIX writes (three per window). The paid call must
/// end up in the durable spool instead of nowhere, and a SECOND attempt with a
/// healthy ledger must count it exactly once — the drain runs before the seed,
/// so the resumed cost covers it.
#[tokio::test]
async fn a_paid_call_whose_ledger_writes_all_failed_is_counted_by_the_next_attempt() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let job = script_job(AiImportJobId::new());
    let client = FakeLlmClientFailsRepairWhileTheLedgerRefusesWrites {
        queue: Arc::clone(&queue),
        calls: Arc::new(AtomicUsize::new(0)),
        arm: LedgerFault::RefuseEveryWrite,
    };
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);

    let result = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await;
    assert!(
        result.is_err(),
        "an unrecordable paid call still fails the attempt"
    );
    assert!(
        queue
            .partial_usage()
            .iter()
            .all(|call| call.tokens_in != 77),
        "the repair's usage reached no ledger write: {:?} (attempts={})",
        queue.partial_usage(),
        queue.state.lock().unwrap().append_attempts
    );
    assert_eq!(
        queue.state.lock().unwrap().append_attempts,
        10,
        "one committed append for the extraction, then three tried windows of three attempts: \
         the repair's own append, the `record_attempt_usage` window after it, and the \
         post-park drain that window still owes"
    );
    let parked = previews.spooled_for_test(job.id).await;
    assert_eq!(
        parked.len(),
        1,
        "the paid call is parked outside the primary database instead of lost: {parked:?}"
    );
    assert_eq!(
        parked[0]
            .calls
            .iter()
            .map(|call| call.usage.tokens_in)
            .sum::<u64>(),
        77,
        "the parked entry IS the repair's paid request: {parked:?}"
    );

    // Second attempt, healthy ledger: the drain runs before the seed, so the
    // parked call is part of the job's accounting again.
    let resumed = script_worker_with_client(
        Arc::clone(&queue),
        Arc::clone(&previews),
        FakeLlmClientSummarisesOnRetry::default(),
    );
    resumed
        .process_text(&job, "test-worker-2", PROSE_SCENE_SCRIPT)
        .await
        .expect("the second attempt completes");
    assert_eq!(
        queue
            .partial_usage()
            .iter()
            .filter(|call| call.tokens_in == 77)
            .count(),
        1,
        "the parked call reaches the ledger exactly once: {:?}",
        queue.partial_usage()
    );
    assert!(
        previews.spooled_for_test(job.id).await.is_empty(),
        "the drained entry is released after its append committed"
    );
    // The ORDER is the point of the drain, and this is what proves it (issue
    // #1093, CodeRabbit review PR #1104). The fake's seed read now reflects its
    // own appends, so the completed attempt's telemetry must account for every
    // entry the ledger holds — the drained 77 tokens included. A drain that ran
    // AFTER the seed read would leave the ledger complete and the telemetry 77
    // tokens short, which is exactly the silently-too-low cost the issue names.
    let ledger: u64 = queue
        .partial_usage()
        .iter()
        .map(|call| call.tokens_in)
        .sum();
    let completion_tokens = {
        let state = queue.state.lock().unwrap();
        let completion = state
            .telemetry
            .last()
            .expect("the second attempt wrote its completion telemetry");
        completion.tokens_in
    };
    assert_eq!(
        completion_tokens, ledger,
        "the resumed attempt's accounting covers the whole ledger, the drained entry included: \
         a drain AFTER the seed leaves the ledger complete but the telemetry 77 tokens short"
    );
}

/// Issue #1093 (CodeRabbit review PR #1104): a ledger that recovers INSIDE the
/// attempt must receive the usage at once — `drain_usage_spool` at the top of an
/// attempt is not enough.
///
/// The three append retries carry no backoff, so a short blip can end between the
/// last one and the caller's terminal write. When that write is
/// `mark_failed(retryable = false)` the job is dead-lettered, `claim_next` stops
/// admitting it, and no later drain ever runs: the entry would sit in the spool
/// forever and the paid call would stay unrecorded — the very outcome the issue
/// is about. So `record_attempt_usage` drains once after parking.
///
/// The fake refuses exactly the two write windows (six attempts) and lets the
/// seventh through, which is that post-park drain.
#[tokio::test]
async fn a_ledger_that_recovers_inside_the_attempt_receives_the_parked_usage_at_once() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let job = script_job(AiImportJobId::new());
    let client = FakeLlmClientFailsRepairWhileTheLedgerRefusesWrites {
        queue: Arc::clone(&queue),
        calls: Arc::new(AtomicUsize::new(0)),
        arm: LedgerFault::RecoverAfterTheWindows,
    };
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);

    let result = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await;
    assert!(
        result.is_err(),
        "the repair failed, so the attempt still ends in an error"
    );
    assert_eq!(
        queue
            .partial_usage()
            .iter()
            .filter(|call| call.tokens_in == 77)
            .count(),
        1,
        "the post-park drain lands the paid call while the attempt still runs: {:?}",
        queue.partial_usage()
    );
    assert!(
        previews.spooled_for_test(job.id).await.is_empty(),
        "and releases the entry, so nothing depends on a later attempt"
    );
}

/// Issue #1081 (CodeRabbit review round 3): the second write window must reuse the
/// FIRST window's idempotency key.
///
/// The dangerous shape is not "the write failed", it is "the write COMMITTED and the
/// acknowledgement was lost": a fresh key in the second window would append the same
/// usage again and double-count a paid call. The row's key guard is what makes the
/// reuse safe, so the fake models that guard and this test arms the lost-ack path for
/// exactly the three attempts of the repair's own append.
#[tokio::test]
async fn a_lost_ledger_acknowledgement_does_not_double_count_the_repair() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientFailsRepairWhileTheLedgerRefusesWrites {
        queue: Arc::clone(&queue),
        calls: Arc::new(AtomicUsize::new(0)),
        arm: LedgerFault::LoseAcks,
    };
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let result = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await;
    assert!(
        result.is_err(),
        "an unacknowledged write still fails the attempt"
    );
    let recorded = queue.partial_usage();
    assert_eq!(
        recorded.iter().filter(|call| call.tokens_in == 77).count(),
        1,
        "a committed-but-unacknowledged append is not replayed under a new key: {recorded:?}"
    );
    assert_eq!(
        recorded.iter().map(|call| call.tokens_in).sum::<u64>(),
        77,
        "the paid repair is counted exactly ONCE across both write windows: {recorded:?}"
    );
}

/// Issue #1081 (CodeRabbit review round 4): a numbered chunk is not a RECONCILED
/// chunk, and position may not stand in for identity without reconciliation.
///
/// A flat-text document declares no scene index (`declared_scene_count == None`),
/// so nothing proves that a chunk holds exactly one scene — the scanner can read a
/// number out of a body heading while the block still carries two scenes. Two
/// single-row answers may then describe different scenes, and a positional copy
/// would attach the second scene's TL;DR to the first with no gap reported.
///
/// The repair still works here through the row's own `scene_number`; this fixture
/// omits it on purpose, so the answer must be: no copy, and the gap is named.
#[derive(Clone, Default)]
struct FakeLlmClientSummarisesOnRetryWithoutNumbers {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientSummarisesOnRetryWithoutNumbers {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let summary = (call > 0).then(|| "Could be this scene, could be the other one.".to_owned());
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    // No number on either answer: nothing identifies the row.
                    summary,
                    ..DraftScene::default()
                }],
                ..ScriptContext::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

#[tokio::test]
async fn an_unnumbered_repair_is_not_copied_positionally_into_an_unreconciled_chunk() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientSummarisesOnRetryWithoutNumbers::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the prose gate still buys the one bounded re-request"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes[0].summary, None,
        "an unnumbered answer over an unreconciled chunk identifies no row, so nothing is copied"
    );
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "summary")
        .expect("the unfilled TL;DR is reported instead of silently guessed");
    assert!(!gap.kind.blocks_apply());
}

/// Issue #1081 (CodeRabbit review round 5): the PAID threshold is not the gate for
/// REPORTING a blank TL;DR.
///
/// `Ben prüft die Kostüme.` is four words — nowhere near `SUMMARY_PROSE_MIN_WORDS`,
/// so no re-request is bought — but it states action, so a model that answers `null`
/// for it left a real gap and the reviewer must see it instead of an empty card.
#[tokio::test]
async fn a_short_action_scene_is_reported_even_though_it_is_not_re_requested() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientNeverSummarises::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", SHORT_ACTION_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a four-word block is below the paid threshold, so nothing is re-requested"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes[0].summary, None);
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "summary")
        .expect("a blank TL;DR on a block that states action is reported");
    assert!(
        gap.note.contains("states action"),
        "the note says why: {}",
        gap.note
    );
    assert!(!gap.kind.blocks_apply());
}

/// Issue #1081 (CodeRabbit review round 6): the retry answer must be folded under
/// the RECONCILED flag, not under `one_scene_per_block`.
///
/// Folding merges extra rows into the chunk's own row — including their SUMMARIES.
/// On a numbered but unreconciled chunk that handed A the summary of B inside the
/// reply, and the identity match then copied it faithfully: no gap, wrong TL;DR.
///
/// The fixture is the reviewer's example: the first answer is scene A (number 1, no
/// summary); the retry answers A again (no summary) plus a second row B (number 2,
/// with a summary). Nothing may be copied, and the gap must be reported.
#[derive(Clone, Default)]
struct FakeLlmClientRetryAddsASecondNumberedRow {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for FakeLlmClientRetryAddsASecondNumberedRow {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let scenes = if call == 0 {
            vec![DraftScene {
                scene_number: Some(1),
                ..DraftScene::default()
            }]
        } else {
            vec![
                DraftScene {
                    // Restates the chunk heading: the fold would merge into this row.
                    draft_ref: "1. I/T - KLINIKUM".to_owned(),
                    scene_number: Some(1),
                    ..DraftScene::default()
                },
                DraftScene {
                    draft_ref: "2. A/T - PARK".to_owned(),
                    scene_number: Some(2),
                    summary: Some("the OTHER scene's TL;DR".to_owned()),
                    ..DraftScene::default()
                },
            ]
        };
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes,
                ..ScriptContext::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

#[tokio::test]
async fn a_second_numbered_row_in_the_retry_does_not_leak_its_summary_into_the_first() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientRetryAddsASecondNumberedRow::default();
    let calls = Arc::clone(&client.calls);
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(&job, "test-worker", PROSE_SCENE_SCRIPT)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "extraction plus one repair"
    );

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes[0].summary, None,
        "scene 1 keeps its blank TL;DR: scene 2's summary belongs to scene 2"
    );
    let gap = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "summary")
        .expect("the unfilled TL;DR is reported instead of borrowed from another scene");
    assert!(!gap.kind.blocks_apply());
}

/// Issue #695 / #961: a document-global cast-section conflict is only visible
/// once the whole cast directory has been parsed. The flat seam now carries a
/// `BEN` listed under both `EPISODENHAUPTROLLEN` and `KOMPARSEN`, and the fake
/// returns two rows of that figure; the deterministic resolver must emit ONE
/// blocking conflict uncertainty for the identity (not one per row), and the
/// first declared section (`guest`) is the suggestion.
#[derive(Clone, Default)]
struct FakeLlmClientWithConflictingCategories;

#[async_trait]
impl LlmClient for FakeLlmClientWithConflictingCategories {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![
                    DraftScene {
                        draft_ref: "guest-row".to_owned(),
                        characters: vec![DraftCharacter {
                            name: "BEN".to_owned(),
                            category: CharacterCategory::Guest,
                        }],
                        ..Default::default()
                    },
                    DraftScene {
                        draft_ref: "extra-row".to_owned(),
                        characters: vec![DraftCharacter {
                            name: "Ben".to_owned(),
                            category: CharacterCategory::Extra,
                        }],
                        ..Default::default()
                    },
                ],
                uncertainties: Vec::new(),
                scenes_detected: 0,
                scenes_extracted: 0,
                scenes_synthesized: 0,
            },
            LlmCallUsage::default(),
        ))
    }
}

#[tokio::test]
async fn script_worker_surfaces_document_global_category_conflicts() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue: Arc::clone(&queue),
        client: Arc::new(FakeLlmClientWithConflictingCategories),
        previews: Arc::clone(&previews) as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: 4,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "EPISODENHAUPTROLLEN\nBEN\nKOMPARSEN\nBen\n1. INT. KITCHEN - DAY\nA",
        )
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    let conflicts: Vec<_> = preview
        .uncertainties
        .iter()
        .filter(|uncertainty| uncertainty.field == UNCERTAINTY_FIELD_CHARACTERS)
        .collect();
    assert_eq!(conflicts.len(), 1, "one conflict per identity");
    assert_eq!(conflicts[0].kind, UncertaintyKind::FieldAmbiguity);
    assert_eq!(conflicts[0].scene_index, 0);
    assert_eq!(conflicts[0].suggested_value.as_deref(), Some("guest"));
}

#[derive(Clone, Default)]
struct FakeLlmClientReturnsTwoUnnumberedRows;

#[async_trait]
impl LlmClient for FakeLlmClientReturnsTwoUnnumberedRows {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![
                    DraftScene {
                        draft_ref: "A".to_owned(),
                        summary: Some("Heiko geht über den Hof.".to_owned()),
                        ..DraftScene::default()
                    },
                    DraftScene {
                        draft_ref: "B".to_owned(),
                        summary: Some("Heiko wartet vor der Tür.".to_owned()),
                        ..DraftScene::default()
                    },
                ],
                ..ScriptContext::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1107 — the cast directory restores a declared figure the extraction
/// omitted when the scene block itself names it, so the figure reaches the
/// preview row (and therefore the read model on apply) with its declared
/// category instead of vanishing with the model's oversight.
#[tokio::test]
async fn script_worker_recovers_a_declared_cast_entry_the_model_omitted() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let preview = extract_preview(
        &worker,
        &previews,
        &job,
        "KOMPARSEN\nMonika Koch\n1. INT. KLINIKUM - DAY\nMONIKA KOCH (OT)\nA",
    )
    .await;
    let monika = preview.scenes[0]
        .characters
        .iter()
        .find(|character| character.name == "Monika Koch")
        .expect("the declared cast-list entry is in the preview row");
    assert_eq!(
        monika.category,
        breakdown_core::character::CharacterCategory::Extra
    );
}

/// Issue #1107 follow-up (corpus run 49402933236): a declared `KOMPARSEN`
/// entry described only in a scene's action line — never printed as a cast/cue
/// line — still reaches the preview row when the model omitted every figure,
/// so `292.pdf`'s `Mutter mit Kind` is in the read model with category `extra`.
#[tokio::test]
async fn script_worker_recovers_a_declared_cast_entry_named_only_in_scene_prose() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let preview = extract_preview(
        &worker,
        &previews,
        &job,
        "KOMPARSEN\nMutter mit Kind\n1. INT. KLINIKUM - DAY\nEine junge Mutter mit einem Kind geht vorbei.\nA",
    )
    .await;
    let mother = preview.scenes[0]
        .characters
        .iter()
        .find(|character| character.name == "Mutter mit Kind")
        .expect("the declared entry described in the action line is in the preview row");
    assert_eq!(
        mother.category,
        breakdown_core::character::CharacterCategory::Extra
    );
    assert!(
        !preview.uncertainties.iter().any(|uncertainty| {
            uncertainty.scene_index == 0
                && uncertainty.field == UNCERTAINTY_FIELD_CHARACTERS
                && uncertainty
                    .note
                    .ends_with("applies with no cast member (issue #1089)")
        }),
        "the recovered row no longer reports a cast gap"
    );
}

/// Issue #1107 (CodeRabbit review): a recovered figure declared under two
/// cast sections with differing categories carries the same blocking conflict
/// uncertainty as a figure the model returned.
#[tokio::test]
async fn script_worker_keeps_a_category_conflict_uncertainty_for_a_recovered_figure() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let preview = extract_preview(
        &worker,
        &previews,
        &job,
        "HAUPTCAST\nAnna Weber\nKOMPARSEN\nAnna Weber\n1. INT. KLINIKUM - DAY\nAnna Weber betritt den Raum.\nA",
    )
    .await;
    let anna = preview.scenes[0]
        .characters
        .iter()
        .find(|character| character.name == "Anna Weber")
        .expect("the declared figure described in the action line is in the preview row");
    assert_eq!(
        anna.category,
        breakdown_core::character::CharacterCategory::MainCast
    );
    let conflicts: Vec<_> = preview
        .uncertainties
        .iter()
        .filter(|uncertainty| {
            uncertainty.field == UNCERTAINTY_FIELD_CHARACTERS
                && uncertainty.note.contains("main_cast vs extra")
        })
        .collect();
    assert_eq!(
        conflicts.len(),
        1,
        "one conflict for the recovered identity"
    );
    assert_eq!(conflicts[0].kind, UncertaintyKind::FieldAmbiguity);
    assert_eq!(conflicts[0].scene_index, 0);
}

/// Issue #1107 (CodeRabbit review, PR #1109): a chunk that retains two rows
/// has no row-specific source text here, so the chunk-wide cast scan must not
/// attach the same names to both rows.
#[tokio::test]
async fn script_worker_does_not_distribute_chunk_wide_cast_recovery_to_two_rows() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = FakeLlmClientReturnsTwoUnnumberedRows;
    let worker = script_worker_with_client(Arc::clone(&queue), Arc::clone(&previews), client);
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "KOMPARSEN\nHeiko Neubert\nI/T - KLINIKUM / OP\nHEIKO NEUBERT (OT)\nHeiko geht.",
        )
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes.len(),
        2,
        "the unnumbered chunk retains both model rows"
    );
    for scene in &preview.scenes {
        assert!(
            scene
                .characters
                .iter()
                .all(|character| character.name != "Heiko Neubert"),
            "the chunk-wide cast line must not be attached to every row: {:?}",
            scene.characters
        );
    }
}

#[tokio::test]
async fn script_worker_backfills_scene_number_from_chunk_heading() {
    // Issue #581: the model omitted `scene_number` although the document
    // heading carries one — the preview must not render "?" for a number
    // the server already read out of the heading. Server-side truth, same
    // doctrine as `stable_draft_ref` overwriting the model's `draft_ref`.
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue: Arc::clone(&queue),
        client: Arc::new(FakeLlmClientWithoutSceneNumber),
        previews: Arc::clone(&previews) as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: 4,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "12 I/T - WOHNUNG\nA\n14 I/T - KÜCHE\nB",
        )
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 2);
    assert_eq!(
        preview.scenes[0].scene_number,
        Some(12),
        "first chunk's heading number must reach the preview row"
    );
    assert_eq!(preview.scenes[1].scene_number, Some(14));
    let state = queue.state.lock().unwrap();
    assert_eq!(state.succeeded, vec![job.id]);
}

#[tokio::test]
async fn script_worker_preserves_model_title_when_scan_has_none() {
    // CodeRabbit review: the scan's bare page-header marker (`Ep.: 5`, no
    // title) is authoritative for the NUMBER — but it must not erase the
    // model's extracted episode TITLE. The preview row keeps `{5,
    // "Der Unfall"}` when the title-page scan found no quoted title.
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue: Arc::clone(&queue),
        client: Arc::new(FakeLlmClientWithEpisodeTitle),
        previews: Arc::clone(&previews) as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: 4,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(&job, "test-worker", "Ep.: 5\n1 I/T - ORT\nA")
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    let episode = preview.scenes[0]
        .episode
        .as_ref()
        .expect("episode metadata stamped");
    assert_eq!(episode.number, Some(5), "scan number stays authoritative");
    assert_eq!(
        episode.title.as_deref(),
        Some("Der Unfall"),
        "the model title survives when the scan carries none"
    );
}

#[tokio::test]
async fn oversized_script_transitions_to_failed_without_llm_calls() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 1);
    let job = script_job(AiImportJobId::new());
    let result = worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. KITCHEN - DAY\nA\n2. EXT. PARK - NIGHT\nB",
        )
        .await;
    assert!(matches!(result, Err(DomainError::Validation { .. })));
    let state = queue.state.lock().unwrap();
    assert_eq!(state.failed, vec![job.id]);
    assert!(state.succeeded.is_empty());
    assert!(state.telemetry.is_empty());
}

/// A provider that answers every chunk with a hint-carrying `429`.
///
/// Built through `DomainError::llm_provider_unavailable_with_hint` — the same
/// constructor the real classification uses — so the test exercises the payload
/// the scheduler reads, not a hand-rolled string.
#[derive(Clone, Default)]
struct RateLimitedLlmClient;

#[async_trait]
impl LlmClient for RateLimitedLlmClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::llm_provider_unavailable_with_hint(
            "LLM provider returned HTTP 429 Too Many Requests and asked to wait 5s",
            Some(std::time::Duration::from_secs(5)),
        ))
    }
}

/// Issue #926: a rate-limited chunk reaches the JOB-level scheduler with the
/// provider's wait attached and named in the persisted narrative.
///
/// This is the worker-to-queue half of the chain; the SQL half (the clamp that
/// turns the hint into `next_attempt_at`) is asserted against Postgres in
/// `ai_queue_mutation_hardening`.
// A paused clock: the in-attempt backoff is slept for real otherwise, and this
// test asserts VALUES, never a duration (AGENTS.md §4).
#[tokio::test(start_paused = true)]
async fn a_rate_limited_chunk_hands_the_provider_wait_to_the_job_scheduler() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker_with_client(
        Arc::clone(&queue),
        Arc::clone(&previews),
        RateLimitedLlmClient,
    );
    let job = script_job(AiImportJobId::new());

    let result = worker
        .process_text(&job, "test-worker", "Ep.: 5\n1 I/T - ORT\nA")
        .await;

    assert!(
        matches!(result, Err(DomainError::ServiceUnavailable { .. })),
        "a 429 stays retryable: {result:?}"
    );
    let state = queue.state.lock().unwrap();
    assert_eq!(state.failed, vec![job.id]);
    let (summary, code, retryable, hint) = state
        .failed_attempts
        .first()
        .expect("the failed attempt must be reported to the queue");
    assert!(
        *retryable,
        "a 429 keeps the retry budget (quota differentiation is a non-goal)"
    );
    assert_eq!(
        code.as_deref(),
        Some("ai-import.llm-provider-unavailable"),
        "the attribution stays #822's registered code"
    );
    assert_eq!(
        *hint,
        Some(std::time::Duration::from_secs(5)),
        "the server's wait must survive to the job-level scheduler"
    );
    assert!(
        summary.contains("wait 5s"),
        "the persisted narrative must name the rate limit and the wait: {summary}"
    );
}

/// Scene-command double faithful to the `SceneAggregate` + adapter contract
/// for the scene-relation chain (issue #546 §5.8): version fence per command,
/// `CharacterAlreadyAssigned` on a duplicate assign (409, the code the worker
/// folds into recovery), `CharacterNotInScene` for a beat of a figure that is
/// not assigned, and the identical-last guard as the only `scene.validation`
/// refusal of `AddCostumeBeat` (pinned in core).
#[derive(Clone, Default)]
struct FakeSceneCommands {
    created: Arc<Mutex<Vec<Uuid>>>,
    /// The full `CreateScene` commands, so tests can assert WHICH episode a
    /// scene landed in (issue #581).
    created_commands: Arc<Mutex<Vec<breakdown_core::scene::commands::CreateScene>>>,
    updated: Arc<Mutex<Vec<Uuid>>>,
    scheduled: Arc<Mutex<Vec<(Uuid, breakdown_core::shared::ShootingDayId)>>>,
    /// Shared dispatch journal ("scene:create", "scene:assign:{char}"…).
    journal: Arc<Mutex<Vec<String>>>,
    /// Scene-stream versions, i.e. how many events each scene has appended.
    versions: Arc<Mutex<HashMap<Uuid, Version>>>,
    /// `assigned_characters` per scene, as the aggregate state holds them.
    assigned: Arc<Mutex<HashMap<Uuid, Vec<Uuid>>>>,
    /// Beats per scene as `(character_id, costume_id)` in append order.
    beats: Arc<Mutex<Vec<(Uuid, Uuid, Uuid)>>>,
    /// One-shot refusal for the next `add_costume_beat` (simulating a
    /// concurrent manual edit between the assign and the beat).
    fail_beat_with: Arc<Mutex<Option<DomainError>>>,
}

impl FakeSceneCommands {
    fn version_of(&self, id: &Uuid) -> Version {
        self.versions
            .lock()
            .unwrap()
            .get(id)
            .copied()
            .unwrap_or(Version::INITIAL)
    }

    /// Mimic the aggregate's version fence: a stale expected version is a
    /// typed `VersionConflict` carrying the current one.
    fn check(&self, id: Uuid, expected: Version) -> Result<Version, DomainError> {
        let current = self.version_of(&id);
        if current == expected {
            Ok(current.next())
        } else {
            Err(DomainError::VersionConflict { expected, current })
        }
    }

    fn beats_of(&self, scene: Uuid) -> Vec<(Uuid, Uuid)> {
        self.beats
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _, _)| *id == scene)
            .map(|(_, character, costume)| (*character, *costume))
            .collect()
    }
}

impl breakdown_core::scene::ports::SceneCommands for FakeSceneCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: breakdown_core::scene::commands::CreateScene,
    ) -> Result<(Uuid, breakdown_core::shared::AggregateVersion), DomainError> {
        let mut created = self.created.lock().unwrap();
        // Faithful to `SceneCommandsImpl`, which dispatches with
        // `ExpectedVersion::Empty`: a second create on the same (already
        // written) stream cannot append and reports the current version, so
        // concurrent script applies converging on one reserved id do not
        // duplicate the scene (issue #338).
        if created.contains(&command.id) {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: self.version_of(&command.id),
            });
        }
        created.push(command.id);
        self.created_commands.lock().unwrap().push(command.clone());
        self.versions
            .lock()
            .unwrap()
            .insert(command.id, Version::INITIAL);
        self.journal.lock().unwrap().push("scene:create".to_owned());
        Ok((
            command.id,
            breakdown_core::shared::AggregateVersion::INITIAL,
        ))
    }

    async fn update_details(
        &self,
        _actor: UserId,
        command: breakdown_core::scene::commands::UpdateSceneDetails,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        self.updated.lock().unwrap().push(command.id);
        // The real stream advances to `next`; seed it so a later assign/beat
        // on an update-row scene has a version to fence against.
        self.versions
            .lock()
            .unwrap()
            .insert(command.id, command.version.next());
        Ok(command.version.next())
    }

    async fn assign_character(
        &self,
        _actor: UserId,
        command: breakdown_core::scene::commands::AssignCharacter,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        let next = self.check(command.id, command.version)?;
        let mut assigned = self.assigned.lock().unwrap();
        let members = assigned.entry(command.id).or_default();
        if members.contains(&command.character_id) {
            return Err(DomainError::Conflict {
                code: &breakdown_core::error_registry::SCENE_CHARACTER_ALREADY_ASSIGNED,
                reason: "character already assigned to this scene".to_owned(),
            });
        }
        members.push(command.character_id);
        drop(assigned);
        self.versions.lock().unwrap().insert(command.id, next);
        self.journal
            .lock()
            .unwrap()
            .push(format!("scene:assign:{}", command.character_id));
        Ok(next)
    }

    async fn remove_character(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene::commands::RemoveCharacter,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn add_outfit_beat(
        &self,
        _actor: UserId,
        command: breakdown_core::scene::commands::AddOutfitBeat,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        if let Some(error) = self.fail_beat_with.lock().unwrap().take() {
            return Err(error);
        }
        let next = self.check(command.id, command.version)?;
        let assigned = self.assigned.lock().unwrap();
        let in_scene = assigned
            .get(&command.id)
            .is_some_and(|members| members.contains(&command.character_id));
        if !in_scene {
            return Err(DomainError::Validation {
                code: &breakdown_core::error_registry::SCENE_CHARACTER_NOT_IN_SCENE,
                reason: format!(
                    "character {} is not assigned to this scene",
                    command.character_id
                ),
                usage: None,
            });
        }
        // Identical-last guard, faithful to the aggregate: appending the
        // (costume, note) the character already wears last is refused as the
        // ONLY `scene.validation` refusal of `AddOutfitBeat`.
        let last = self
            .beats_of(command.id)
            .into_iter()
            .rev()
            .find(|(character, _)| *character == command.character_id);
        if last.is_some_and(|(_, costume)| costume == command.outfit_id) {
            return Err(DomainError::Validation {
                code: &breakdown_core::error_registry::SCENE_VALIDATION,
                reason: "Outfit beat identical to the character's last beat".to_owned(),
                usage: None,
            });
        }
        drop(assigned);
        self.versions.lock().unwrap().insert(command.id, next);
        self.beats
            .lock()
            .unwrap()
            .push((command.id, command.character_id, command.outfit_id));
        self.journal
            .lock()
            .unwrap()
            .push(format!("scene:beat:{}", command.outfit_id));
        Ok(next)
    }

    async fn update_outfit_beat(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene::commands::UpdateOutfitBeat,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }

    async fn remove_outfit_beat(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene::commands::RemoveOutfitBeat,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }

    async fn schedule_on_shooting_day(
        &self,
        _actor: UserId,
        command: breakdown_core::scene::commands::ScheduleSceneOnShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        let mut scheduled = self.scheduled.lock().unwrap();
        let pair = (command.id, command.shooting_day_id);
        // Faithful to `SceneAggregate::is_state_idempotent`: re-scheduling an
        // already-linked day yields `ExecuteResult::Idempotent`, which the
        // adapter maps to the *unchanged* current version.
        if scheduled.contains(&pair) {
            return Ok(command.version);
        }
        scheduled.push(pair);
        Ok(command.version.next())
    }

    async fn unschedule_from_shooting_day(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene::commands::UnscheduleSceneFromShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
}

#[derive(Clone, Default)]
struct FakeMappings {
    values: Arc<Mutex<HashMap<MappingKey, AiImportMapping>>>,
    /// 1-based ordinal of an `insert` call that must fail once — simulating a
    /// crash between a successful command and the mapping write (issue #179).
    fail_insert_at: Arc<Mutex<Option<usize>>>,
    insert_calls: Arc<AtomicUsize>,
    find_calls: Arc<AtomicUsize>,
    reserved: Arc<Mutex<Vec<AiImportMapping>>>,
    /// Optional barrier every `scene` reservation waits on. Armed by the
    /// concurrency test: with a barrier of N the apply can only finish if all N
    /// rows reach their scene reservation at the same time — a serial row loop
    /// deadlocks instead of passing, which makes the assertion structural rather
    /// than a timing measurement.
    scene_reserve_barrier: Arc<Mutex<Option<Arc<tokio::sync::Barrier>>>>,
}

impl FakeMappings {
    /// Arm a one-shot failure on the `nth` (1-based) `insert` call.
    fn fail_nth_insert(&self, nth: usize) {
        *self.fail_insert_at.lock().unwrap() = Some(nth);
    }

    /// Reservations in call order (the confirm path uses `insert`).
    fn reservations(&self) -> Vec<AiImportMapping> {
        self.reserved.lock().unwrap().clone()
    }

    /// Arm the scene-reservation barrier (see [`Self::scene_reserve_barrier`]).
    fn arm_scene_reserve_barrier(&self, parties: usize) {
        *self.scene_reserve_barrier.lock().unwrap() =
            Some(Arc::new(tokio::sync::Barrier::new(parties)));
    }

    /// How many `find` calls reached this store — the read the per-run cache
    /// exists to remove.
    fn find_calls(&self) -> usize {
        self.find_calls.load(Ordering::SeqCst)
    }

    /// Remove every mapping of `draft_ref` — simulating a lost reservation row
    /// (e.g. a rollback that dropped the reservation but the command had already
    /// appended). The core crash window of issue #182. All kinds and ordinals of
    /// the reference are dropped, which is what a rolled-back transaction does.
    fn remove(&self, preview_id: AiImportJobId, draft_ref: &str) {
        let mut values = self.values.lock().unwrap();
        values.retain(|key, _| !(key.0 == preview_id && key.1 == draft_ref));
    }
}

/// Full mapping row key, as the production table addresses it.
type MappingKey = (AiImportJobId, String, String, i32);

fn key_of(mapping: &AiImportMapping) -> MappingKey {
    (
        mapping.preview_id,
        mapping.draft_ref.clone(),
        mapping.aggregate_kind.clone(),
        mapping.ordinal,
    )
}

#[async_trait]
impl AiImportMappingRepository for FakeMappings {
    async fn find(
        &self,
        preview_id: AiImportJobId,
        draft_ref: &str,
        aggregate_kind: &str,
        ordinal: i32,
    ) -> Result<Option<AiImportMapping>, DomainError> {
        self.find_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .values
            .lock()
            .unwrap()
            .get(&(
                preview_id,
                draft_ref.to_owned(),
                aggregate_kind.to_owned(),
                ordinal,
            ))
            .cloned())
    }

    async fn reserve(&self, mapping: AiImportMapping) -> Result<AiImportMapping, DomainError> {
        // Guard dropped before the `await`: a `std` guard is not `Send`.
        let barrier = { self.scene_reserve_barrier.lock().unwrap().clone() };
        if mapping.aggregate_kind == breakdown_core::ai::mapping_kind::SCENE
            && let Some(barrier) = barrier
        {
            barrier.wait().await;
        }
        self.reserved.lock().unwrap().push(mapping.clone());
        // Mirrors the production insert-if-absent: an existing row (reserved or
        // confirmed) wins, so retries converge on one aggregate id.
        Ok(self
            .values
            .lock()
            .unwrap()
            .entry(key_of(&mapping))
            .or_insert(mapping)
            .clone())
    }

    async fn insert(&self, mapping: AiImportMapping) -> Result<(), DomainError> {
        let call = self.insert_calls.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut fail = self.fail_insert_at.lock().unwrap();
            if *fail == Some(call) {
                *fail = None;
                return Err(DomainError::service_unavailable(
                    "simulated mapping write failure",
                ));
            }
        }
        let mut values = self.values.lock().unwrap();
        let entry = values
            .entry(key_of(&mapping))
            .or_insert_with(|| mapping.clone());
        // Mirrors the production upsert's monotonic version guard.
        if entry.aggregate_version < mapping.aggregate_version {
            *entry = mapping;
        }
        Ok(())
    }

    async fn list_by_preview(
        &self,
        preview_id: AiImportJobId,
    ) -> Result<Vec<AiImportMapping>, DomainError> {
        Ok(self
            .values
            .lock()
            .unwrap()
            .values()
            .filter(|mapping| mapping.preview_id == preview_id)
            .cloned()
            .collect())
    }
}

#[derive(Clone, Default)]
struct FakeShootingDayCommands {
    created: Arc<Mutex<Vec<breakdown_core::shared::ShootingDayId>>>,
}

impl breakdown_core::shooting_day::ports::ShootingDayCommands for FakeShootingDayCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: breakdown_core::shooting_day::commands::CreateShootingDay,
    ) -> Result<
        (
            breakdown_core::shared::ShootingDayId,
            breakdown_core::shared::AggregateVersion,
        ),
        DomainError,
    > {
        let mut created = self.created.lock().unwrap();
        // Faithful to `ShootingDayCommandsImpl`, which dispatches with
        // `ExpectedVersion::Empty`: a second create on the same (already
        // written) stream cannot append and reports the current version.
        if created.contains(&command.id) {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: breakdown_core::shared::AggregateVersion::INITIAL,
            });
        }
        created.push(command.id);
        Ok((
            command.id,
            breakdown_core::shared::AggregateVersion::INITIAL,
        ))
    }

    async fn rename(
        &self,
        _actor: UserId,
        _command: breakdown_core::shooting_day::commands::RenameShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }

    async fn reschedule(
        &self,
        _actor: UserId,
        _command: breakdown_core::shooting_day::commands::RescheduleShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }

    async fn reorder(
        &self,
        _actor: UserId,
        _command: breakdown_core::shooting_day::commands::ReorderShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }

    async fn archive(
        &self,
        _actor: UserId,
        _command: breakdown_core::shooting_day::commands::ArchiveShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }

    async fn wrap(
        &self,
        _actor: UserId,
        _command: breakdown_core::shooting_day::commands::WrapShootingDay,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
}

#[derive(Clone, Default)]
struct FakeSceneShootCommands {
    planned: Arc<Mutex<Vec<breakdown_core::shared::SceneShootId>>>,
    /// Reject `plan` with a `VersionConflict` whose `current` is 0 — an empty
    /// stream, i.e. *not* a recoverable "we already appended" signal.
    zero_version_conflict: Arc<Mutex<bool>>,
}

impl FakeSceneShootCommands {
    fn fail_plan_with_zero_version_conflict(&self) {
        *self.zero_version_conflict.lock().unwrap() = true;
    }
}

impl breakdown_core::scene_shoot::ports::SceneShootCommands for FakeSceneShootCommands {
    async fn plan(
        &self,
        _actor: UserId,
        command: breakdown_core::scene_shoot::commands::PlanSceneShoot,
    ) -> Result<
        (
            breakdown_core::shared::SceneShootId,
            breakdown_core::shared::AggregateVersion,
        ),
        DomainError,
    > {
        if *self.zero_version_conflict.lock().unwrap() {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: breakdown_core::shared::AggregateVersion(0),
            });
        }
        let mut planned = self.planned.lock().unwrap();
        // Faithful to `SceneShootCommandsImpl` (`ExpectedVersion::Empty`): a
        // re-plan onto an already-written stream reports the current version
        // rather than appending a duplicate `SceneShootPlanned`.
        if planned.contains(&command.id) {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: breakdown_core::shared::AggregateVersion::INITIAL,
            });
        }
        planned.push(command.id);
        Ok((
            command.id,
            breakdown_core::shared::AggregateVersion::INITIAL,
        ))
    }

    async fn replan(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::ReplanSceneShoot,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn start(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::StartSceneShoot,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn set_actual_order(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::SetActualOrder,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn finish(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::FinishSceneShoot,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn skip(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::SkipSceneShoot,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn add_note(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::AddSceneShootNote,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn update_note(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::UpdateSceneShootNote,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn remove_note(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::RemoveSceneShootNote,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn link_continuity_photo(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::LinkContinuityPhoto,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
    async fn unlink_continuity_photo(
        &self,
        _actor: UserId,
        _command: breakdown_core::scene_shoot::commands::UnlinkContinuityPhoto,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        Ok(breakdown_core::shared::AggregateVersion::INITIAL)
    }
}

/// Shared one-scene / one-schedule-row fixture for the schedule-apply tests.
struct ScheduleApplyFixture {
    scene_commands: Arc<FakeSceneCommands>,
    shooting_days: Arc<FakeShootingDayCommands>,
    scene_shoots: Arc<FakeSceneShootCommands>,
    mappings: Arc<FakeMappings>,
    preview: breakdown_core::ai::MergedPreview,
    preview_id: AiImportJobId,
    scene_id: Uuid,
}

impl ScheduleApplyFixture {
    fn new() -> Self {
        let scene_id = Uuid::now_v7();
        let scene = breakdown_core::scene::views::SceneView {
            scene_score: None,
            synopsis_score: None,
            id: scene_id,
            episode_id: breakdown_core::shared::EpisodeId::new(),
            scene_number: Some(1),
            location: None,
            mood: None,
            is_schedule_set: false,
            summary: None,
            script_day: None,
            shooting_day_ids: Vec::new(),
            assigned_characters: Vec::new(),
            outfit_beats: Vec::new(),
            version: breakdown_core::shared::AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
            source: Some(SceneSource::Manual),
        };
        let schedule = breakdown_core::ai::ShootingSchedule {
            block_id: None,
            rows: vec![ShootingScheduleRow {
                row_ref: "row-1".to_owned(),
                scene_number: Some(1),
                shooting_day_label: Some("Day 1".to_owned()),
                ..ShootingScheduleRow::default()
            }],
            cast_legend: BTreeMap::default(),
        };
        Self {
            scene_commands: Arc::new(FakeSceneCommands::default()),
            shooting_days: Arc::new(FakeShootingDayCommands::default()),
            scene_shoots: Arc::new(FakeSceneShootCommands::default()),
            mappings: Arc::new(FakeMappings::default()),
            preview: merge_schedule_to_scenes(
                &schedule,
                &[scene],
                &std::collections::HashMap::new(),
            ),
            preview_id: AiImportJobId::new(),
            scene_id,
        }
    }

    fn worker(
        &self,
    ) -> ScheduleApplyWorker<
        FakeSceneCommands,
        FakeShootingDayCommands,
        FakeSceneShootCommands,
        FakeMappings,
    > {
        ScheduleApplyWorker {
            scene_commands: Arc::clone(&self.scene_commands),
            shooting_day_commands: Arc::clone(&self.shooting_days),
            scene_shoot_commands: Arc::clone(&self.scene_shoots),
            mappings: Arc::clone(&self.mappings),
        }
    }

    async fn apply(&self) -> Result<super::ScheduleApplyResult, DomainError> {
        self.worker()
            .apply(ScheduleApplyRequest {
                actor: UserId::from_sub("schedule-test-user"),
                preview_id: self.preview_id,
                preview: &self.preview,
                project_id: None,
            })
            .await
    }

    fn scene_shoot_pair_key(&self) -> String {
        let day = self.shooting_days.created.lock().unwrap()[0];
        format!("scene-shoot:{}:{}", self.scene_id, day.0)
    }

    async fn mapping(&self, draft_ref: &str, aggregate_kind: &str) -> Option<AiImportMapping> {
        self.mappings
            .find(self.preview_id, draft_ref, aggregate_kind, PRIMARY_ORDINAL)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn schedule_apply_creates_and_reuses_day_and_scene_shoot_mapping() {
    let fixture = ScheduleApplyFixture::new();
    fixture.apply().await.unwrap();
    fixture.apply().await.unwrap();
    assert_eq!(fixture.shooting_days.created.lock().unwrap().len(), 1);
    assert_eq!(fixture.scene_shoots.planned.lock().unwrap().len(), 1);
}

/// Issue #179 AC #1 + #2: a crash between a successful `PlanSceneShoot` and
/// the mapping write must not let the retry plan a *second* scene shoot.
#[tokio::test]
async fn schedule_apply_retry_after_a_scene_shoot_mapping_failure_plans_once() {
    let fixture = ScheduleApplyFixture::new();
    // Insert #1 is the shooting-day confirm, #2 the scene-shoot confirm. Fail
    // the latter: the `PlanSceneShoot` command has already appended by then —
    // exactly the crash window this issue is about.
    fixture.mappings.fail_nth_insert(2);

    let error = fixture
        .apply()
        .await
        .expect_err("the confirming mapping write must fail");
    assert!(matches!(error, DomainError::ServiceUnavailable { .. }));

    // The command DID append: exactly one scene shoot is planned, and the
    // mapping is left as a bare reservation.
    assert_eq!(fixture.scene_shoots.planned.lock().unwrap().len(), 1);
    let pair_key = fixture.scene_shoot_pair_key();
    let reserved = fixture
        .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
        .await
        .expect("the reservation must survive the failed confirm");
    assert!(
        reserved.is_reserved(),
        "a failed confirm must leave the mapping reserved, got {reserved:?}"
    );
    let reserved_id = reserved.aggregate_id;

    // Retry: re-drives the reserved id, recovers the version, confirms.
    fixture.apply().await.expect("the retry must converge");

    assert_eq!(
        fixture.scene_shoots.planned.lock().unwrap().len(),
        1,
        "the retry must not plan a second scene shoot for the same pair"
    );
    assert_eq!(
        fixture.shooting_days.created.lock().unwrap().len(),
        1,
        "the retry must not create a second shooting day"
    );
    let confirmed = fixture
        .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
        .await
        .expect("mapping exists");
    assert!(
        !confirmed.is_reserved(),
        "the retry must confirm the mapping"
    );
    assert_eq!(
        confirmed.aggregate_id, reserved_id,
        "the retry must reuse the reserved SceneShootId"
    );
    assert_eq!(
        confirmed.aggregate_version,
        breakdown_core::shared::AggregateVersion::INITIAL,
        "the version must be recovered from the existing stream (AC #4)"
    );
}

/// Issue #179: the same crash window on the `CreateShootingDay` side.
#[tokio::test]
async fn schedule_apply_retry_after_a_day_mapping_failure_creates_one_day() {
    let fixture = ScheduleApplyFixture::new();
    // The shooting-day confirm is the first mapping insert of an apply run.
    fixture.mappings.fail_nth_insert(1);

    let error = fixture
        .apply()
        .await
        .expect_err("the day confirm must fail");
    assert!(matches!(error, DomainError::ServiceUnavailable { .. }));

    let created = fixture.shooting_days.created.lock().unwrap().clone();
    assert_eq!(created.len(), 1, "the day command DID append");
    let day_key = fixture.mappings.reservations()[0].draft_ref.clone();
    let reserved = fixture
        .mapping(&day_key, mapping_kind::SHOOTING_DAY)
        .await
        .expect("reservation exists");
    assert!(reserved.is_reserved());
    assert_eq!(reserved.aggregate_id, created[0].0);

    // CodeRabbit review, PR #1069 (issue #1061 acceptance criterion 4): the
    // schedule apply keeps counting a day its run RECOVERED. Its `day_by_key`
    // cache resolves each group exactly once per run, so the counter cannot be
    // inflated by racing rows — and a retry that finds the day a crashed attempt
    // already appended must still report it, or the import looks like it created
    // nothing while the episode shows a day.
    let retry = fixture.apply().await.expect("the retry must converge");
    assert_eq!(
        retry.created_days, 1,
        "the retry recovered the day the crashed attempt appended; the schedule \
         counter reports it exactly once"
    );
    assert_eq!(
        fixture.shooting_days.created.lock().unwrap().len(),
        1,
        "the retry must not create a second shooting day"
    );
    // A third run finds the confirmed mapping: no command is dispatched, so no
    // day is driven and nothing is counted.
    let again = fixture.apply().await.expect("the third apply converges");
    assert_eq!(
        again.created_days, 0,
        "a confirmed day is neither created nor recovered"
    );
    assert_eq!(fixture.scene_shoots.planned.lock().unwrap().len(), 1);
    let confirmed = fixture
        .mapping(&day_key, mapping_kind::SHOOTING_DAY)
        .await
        .expect("mapping exists");
    assert!(!confirmed.is_reserved());
    assert_eq!(confirmed.aggregate_id, created[0].0);
}

/// The reservation must be durable *before* the command runs — otherwise a
/// crash inside the command dispatch still loses the id.
#[tokio::test]
async fn schedule_apply_reserves_the_scene_shoot_id_before_planning() {
    let fixture = ScheduleApplyFixture::new();
    fixture.apply().await.unwrap();

    let reservations = fixture.mappings.reservations();
    let kinds: Vec<&str> = reservations
        .iter()
        .map(|mapping| mapping.aggregate_kind.as_str())
        .collect();
    assert_eq!(
        kinds,
        vec!["shooting_day", "scene_shoot"],
        "both aggregates are reserved, day first"
    );
    assert!(
        reservations.iter().all(AiImportMapping::is_reserved),
        "reservations carry the version-0 sentinel"
    );
    let planned = fixture.scene_shoots.planned.lock().unwrap();
    assert_eq!(
        reservations[1].aggregate_id, planned[0].0,
        "the planned SceneShootId is the reserved one, not a fresh uuid"
    );
}

/// A `VersionConflict` on an *empty* stream is not a recovery signal — it must
/// stay an error rather than confirming a mapping to a nonexistent aggregate.
#[tokio::test]
async fn schedule_apply_does_not_recover_a_zero_version_conflict() {
    let fixture = ScheduleApplyFixture::new();
    fixture.scene_shoots.fail_plan_with_zero_version_conflict();

    let error = fixture.apply().await.expect_err("must not be recovered");
    assert!(matches!(error, DomainError::VersionConflict { .. }));
    let pair_key = fixture.scene_shoot_pair_key();
    let mapping = fixture
        .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
        .await
        .expect("reservation exists");
    assert!(
        mapping.is_reserved(),
        "an unrecoverable failure must leave the mapping unconfirmed"
    );
}

/// Issue #182 AC #1 + #3: a retry after the `CreateShootingDay` command
/// succeeds but its mapping write fails must not create a second shooting day.
/// With a *deterministic* id, the retry re-derives the same `ShootingDayId`
/// and the aggregate rejects the duplicate — even if the reservation row was
/// lost (the mapping projection alone cannot close this window).
#[tokio::test]
async fn schedule_apply_retry_after_day_command_success_creates_one_day() {
    let fixture = ScheduleApplyFixture::new();
    // The shooting-day confirm is the first mapping insert of an apply run.
    fixture.mappings.fail_nth_insert(1);

    let error = fixture
        .apply()
        .await
        .expect_err("the day confirm must fail");
    assert!(matches!(error, DomainError::ServiceUnavailable { .. }));

    let created = fixture.shooting_days.created.lock().unwrap().clone();
    assert_eq!(created.len(), 1, "the day command DID append");
    let day_id = created[0];
    let day_key = fixture.mappings.reservations()[0].draft_ref.clone();

    // Lose the reservation row — the mapping projection no longer knows about
    // the day. A random-id retry would create a duplicate here.
    fixture.mappings.remove(fixture.preview_id, &day_key);
    assert!(
        fixture
            .mapping(&day_key, mapping_kind::SHOOTING_DAY)
            .await
            .is_none(),
        "reservation must be gone"
    );

    // Retry: deterministic id → aggregate rejects duplicate → one day.
    fixture.apply().await.expect("the retry must converge");

    assert_eq!(
        fixture.shooting_days.created.lock().unwrap().len(),
        1,
        "the retry must not create a second shooting day (AC #1)"
    );
    assert_eq!(
        fixture.shooting_days.created.lock().unwrap()[0],
        day_id,
        "the retry must converge on the SAME ShootingDayId (AC #3)"
    );
    let confirmed = fixture
        .mapping(&day_key, mapping_kind::SHOOTING_DAY)
        .await
        .expect("mapping exists");
    assert!(
        !confirmed.is_reserved(),
        "the retry must confirm the mapping"
    );
    assert_eq!(confirmed.aggregate_id, day_id.0);
}

/// Issue #182 AC #2 + #3: a retry after the `PlanSceneShoot` command succeeds
/// but its mapping write fails must not create a second scene shoot. The
/// deterministic `SceneShootId` makes the aggregate itself reject the
/// duplicate — closing the window even without the reservation row.
#[tokio::test]
async fn schedule_apply_retry_after_scene_shoot_command_success_plans_once() {
    let fixture = ScheduleApplyFixture::new();
    // Insert #1 is the shooting-day confirm, #2 the scene-shoot confirm.
    fixture.mappings.fail_nth_insert(2);

    let error = fixture
        .apply()
        .await
        .expect_err("the scene-shoot confirm must fail");
    assert!(matches!(error, DomainError::ServiceUnavailable { .. }));

    assert_eq!(fixture.scene_shoots.planned.lock().unwrap().len(), 1);
    let pair_key = fixture.scene_shoot_pair_key();
    let reserved_id = fixture
        .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
        .await
        .unwrap()
        .aggregate_id;

    // Lose the scene-shoot reservation row.
    fixture.mappings.remove(fixture.preview_id, &pair_key);
    assert!(
        fixture
            .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
            .await
            .is_none()
    );

    // Retry: deterministic id → aggregate rejects duplicate → one scene shoot.
    fixture.apply().await.expect("the retry must converge");

    assert_eq!(
        fixture.scene_shoots.planned.lock().unwrap().len(),
        1,
        "the retry must not plan a second scene shoot (AC #2)"
    );
    assert_eq!(
        fixture.scene_shoots.planned.lock().unwrap()[0].0,
        reserved_id,
        "the retry must converge on the SAME SceneShootId (AC #3)"
    );
    let confirmed = fixture
        .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
        .await
        .expect("mapping exists");
    assert!(
        !confirmed.is_reserved(),
        "the retry must confirm the mapping"
    );
    assert_eq!(confirmed.aggregate_id, reserved_id);
}

/// Issue #182 AC #5: the deterministic id derivation MUST be stable — the
/// same `(preview_id, draft_ref)` always yields the same id, and distinct
/// inputs yield distinct ids. Without stability, retries could diverge.
///
/// This test removes ALL mapping rows after the first apply, so the second
/// apply cannot rely on the mapping projection — it must re-derive the SAME
/// ids purely from `(preview_id, draft_ref)`. A random-id implementation
/// fails this: the second apply derives fresh random ids that differ from
/// the first.
#[tokio::test]
async fn schedule_apply_ids_are_deterministic_and_distinct() {
    let fixture = ScheduleApplyFixture::new();
    fixture.apply().await.unwrap();

    let day_key = fixture.mappings.reservations()[0].draft_ref.clone();
    let pair_key = fixture.scene_shoot_pair_key();

    let day_id_first = fixture
        .mapping(&day_key, mapping_kind::SHOOTING_DAY)
        .await
        .unwrap()
        .aggregate_id;
    let shoot_id_first = fixture
        .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
        .await
        .unwrap()
        .aggregate_id;

    // The two ids (different draft_refs) must differ.
    assert_ne!(
        day_id_first, shoot_id_first,
        "day and scene-shoot ids must not collide"
    );

    // Lose ALL mapping rows — the projection no longer knows the ids.
    fixture.mappings.remove(fixture.preview_id, &day_key);
    fixture.mappings.remove(fixture.preview_id, &pair_key);

    // Second apply must re-derive the SAME ids without the projection.
    fixture.apply().await.unwrap();
    assert_eq!(
        fixture
            .mapping(&day_key, mapping_kind::SHOOTING_DAY)
            .await
            .unwrap()
            .aggregate_id,
        day_id_first,
        "ShootingDayId must be stable across applies without the projection"
    );
    assert_eq!(
        fixture
            .mapping(&pair_key, mapping_kind::SCENE_SHOOT)
            .await
            .unwrap()
            .aggregate_id,
        shoot_id_first,
        "SceneShootId must be stable across applies without the projection"
    );
}

/// Issue #338: a repeated apply is a no-op for already-applied rows. The
/// retry returns the confirmed id/version without re-dispatching — a re-run
/// `Update` would fail in production (identical details are rejected as
/// unchanged) — and without creating a duplicate scene.
#[tokio::test]
async fn apply_retry_is_a_noop_for_confirmed_mappings() {
    let queue = Arc::new(FakeQueue::default());
    let mappings = Arc::new(FakeMappings::default());
    let commands = Arc::new(FakeSceneCommands::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let import_worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let handle = import_worker
        .process_text(&job, "test-worker", "1. INT. KITCHEN - DAY\nA")
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    let worker = script_apply_worker(
        Arc::clone(&commands),
        Arc::clone(&mappings),
        Arc::clone(&queue),
    );
    // Not the fake client's "fixture-scene": `process_text` overwrites every
    // row's reference with the server-owned `stable_draft_ref`, and the apply
    // resolves decisions by that reference.
    let row_ref = preview.scenes[0].draft_ref.clone();
    let decision = create_decision(&row_ref);
    let first = worker
        .apply_script(ApplyScriptRequest {
            continuity_selections: Vec::new(),
            acknowledged_uncertainties: Vec::new(),
            categories: Vec::new(),
            actor: UserId::from_sub("ai-test-user"),
            preview_id: job.id,
            preview: &preview,
            decisions: &[decision],
            episode_id: breakdown_core::shared::EpisodeId::new(),
            season_id: breakdown_core::shared::SeasonId::new(),
            project_id: None,
            // Single-episode flow fixtures: no group targets, no episode creation (issue #581).
            block_id: breakdown_core::shared::BlockId::new(),
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
            telemetry: Some(Telemetry {
                doc_kind: Some(DocumentKind::Script),
                // Zero-edit applied outcome is a valid edit_distance of 0 —
                // distinct from the NotApplied (NULL) contract.
                apply_state: TelemetryApplyState::Applied {
                    accept_as_is: true,
                    edit_distance: 0,
                },
                ..Telemetry::default()
            }),
            known_episodes: Vec::new(),
        })
        .await
        .unwrap();
    let second = worker
        .apply_script(ApplyScriptRequest {
            continuity_selections: Vec::new(),
            acknowledged_uncertainties: Vec::new(),
            categories: Vec::new(),
            actor: UserId::from_sub("ai-test-user"),
            preview_id: job.id,
            preview: &preview,
            decisions: &[],
            episode_id: breakdown_core::shared::EpisodeId::new(),
            season_id: breakdown_core::shared::SeasonId::new(),
            project_id: None,
            // Single-episode flow fixtures: no group targets, no episode creation (issue #581).
            block_id: breakdown_core::shared::BlockId::new(),
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
            telemetry: None,
            known_episodes: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(
        first.applied, second.applied,
        "the retry must return the stored id/version"
    );
    assert_eq!(
        second.created_characters, 0,
        "a retry must not report a second figure creation"
    );
    assert_eq!(commands.created.lock().unwrap().len(), 1);
    assert!(
        commands.updated.lock().unwrap().is_empty(),
        "the retry must not re-dispatch the confirmed row"
    );
    let state = queue.state.lock().unwrap();
    assert!(state.telemetry.iter().any(|telemetry| telemetry.apply_state
        == TelemetryApplyState::Applied {
            accept_as_is: true,
            edit_distance: 0,
        }));
}

/// Issues #338 + #800: the apply is **single-flight**. Two concurrent applies
/// of one job no longer both run — exactly one claims the progress slot and the
/// other is refused with `409 ai-import.apply-in-flight` (issue #800 #1: without
/// that gate the two runs interleaved their counters and the first to finish
/// closed the other's stream).
///
/// The winner is PARKED inside its claim (the `ClaimGate`), so the loser is
/// guaranteed to meet a live claim instead of racing it to completion — the
/// outcome does not depend on scheduling. The #338 idempotency still holds where
/// it matters: a retry AFTER the winner ended converges on the same rows instead
/// of creating a second scene per draft.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn apply_script_is_single_flight_and_a_later_retry_converges() {
    use tokio::sync::Barrier;

    let gate = Arc::new(ClaimGate::default());
    let queue = Arc::new(FakeQueue::with_claim_gate(Arc::clone(&gate)));
    let mappings = Arc::new(FakeMappings::default());
    let commands = Arc::new(FakeSceneCommands::default());
    let preview = ScriptContext {
        block_number: None,
        title: Some("fixture".to_owned()),
        scenes: vec![
            DraftScene {
                draft_ref: "concurrent-a".to_owned(),
                scene_number: Some(1),
                ..Default::default()
            },
            DraftScene {
                draft_ref: "concurrent-b".to_owned(),
                scene_number: Some(2),
                ..Default::default()
            },
        ],
        uncertainties: Vec::new(),
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let preview_id = AiImportJobId::new();
    let decisions = vec![
        create_decision("concurrent-a"),
        create_decision("concurrent-b"),
    ];
    let episode_id = breakdown_core::shared::EpisodeId::new();
    let barrier = Arc::new(Barrier::new(2));
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..2 {
        let worker = script_apply_worker(
            Arc::clone(&commands),
            Arc::clone(&mappings),
            Arc::clone(&queue),
        );
        let barrier = Arc::clone(&barrier);
        let preview = preview.clone();
        let decisions = decisions.clone();
        tasks.spawn(async move {
            barrier.wait().await;
            worker
                .apply_script(ApplyScriptRequest {
                    continuity_selections: Vec::new(),
                    acknowledged_uncertainties: Vec::new(),
                    categories: Vec::new(),
                    actor: UserId::from_sub("ai-test-user"),
                    preview_id,
                    preview: &preview,
                    decisions: &decisions,
                    episode_id,
                    season_id: breakdown_core::shared::SeasonId::new(),
                    project_id: None,
                    // Single-episode flow fixtures: no group targets, no episode creation (issue #581).
                    block_id: breakdown_core::shared::BlockId::new(),
                    episode_groups: Vec::new(),
                    shooting_days: Vec::new(),
                    telemetry: None,
                    known_episodes: Vec::new(),
                })
                .await
        });
    }

    // Exactly one apply owns the slot, and it is parked inside the claim, so the
    // OTHER one is the task that completes first — with the in-flight refusal.
    gate.won.notified().await;
    let loser = tasks
        .join_next()
        .await
        .expect("the refused apply completes while the winner is parked")
        .expect("apply task panicked");
    match loser {
        Err(DomainError::Conflict { code, .. }) => assert_eq!(
            code.code, "ai-import.apply-in-flight",
            "the loser is told a run is live, not given a generic conflict"
        ),
        Ok(_) => panic!("both applies won the single-flight slot"),
        Err(other) => panic!("expected the in-flight conflict, got {other:?}"),
    }

    // Let the winner finish, then read its result.
    gate.release.add_permits(8);
    let winner = tasks
        .join_next()
        .await
        .expect("the winner completes once released")
        .expect("apply task panicked")
        .expect("the winner apply succeeds");
    assert_eq!(
        winner.applied.len(),
        2,
        "the winner dispatched every draft row"
    );
    // The slot is free again once the winner ended.
    let slot = queue
        .apply_run_state(preview_id)
        .await
        .unwrap()
        .expect("the fake tracks the slot");
    assert_eq!(slot.owner, None, "the winner released the slot");

    let created = commands.created.lock().unwrap().clone();
    let mut unique: Vec<Uuid> = created.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 2, "one scene per draft, got {created:?}");
    assert_eq!(
        unique.len(),
        created.len(),
        "no duplicate scene streams were appended"
    );

    // #338: a retry after the winner ended converges on the stored rows instead
    // of appending a second scene.
    let retry = script_apply_worker(
        Arc::clone(&commands),
        Arc::clone(&mappings),
        Arc::clone(&queue),
    )
    .apply_script(ApplyScriptRequest {
        continuity_selections: Vec::new(),
        acknowledged_uncertainties: Vec::new(),
        categories: Vec::new(),
        actor: UserId::from_sub("ai-test-user"),
        preview_id,
        preview: &preview,
        decisions: &decisions,
        episode_id,
        season_id: breakdown_core::shared::SeasonId::new(),
        project_id: None,
        block_id: breakdown_core::shared::BlockId::new(),
        episode_groups: Vec::new(),
        shooting_days: Vec::new(),
        telemetry: None,
        known_episodes: Vec::new(),
    })
    .await
    .expect("the retry runs once the winner released the slot");
    assert_eq!(
        retry.applied, winner.applied,
        "the retry returns the stored id/version"
    );
    assert_eq!(
        retry.created_characters, 0,
        "a retry must not report a second figure creation"
    );
    assert_eq!(
        commands.created.lock().unwrap().len(),
        2,
        "and it must not append a second scene per draft"
    );
    assert!(
        commands.updated.lock().unwrap().is_empty(),
        "the retry must not re-dispatch the confirmed rows"
    );
    for draft_ref in ["concurrent-a", "concurrent-b"] {
        let mapping = mappings
            .find(preview_id, draft_ref, mapping_kind::SCENE, PRIMARY_ORDINAL)
            .await
            .expect("mappings readable")
            .expect("mapping exists");
        assert!(
            !mapping.is_reserved(),
            "every row must confirm, got {mapping:?}"
        );
    }
}

/// Issue #800 review: a FAILED clear must not leave the run holding the slot.
/// The worker keeps the guard armed, so `Drop` retries the clear as the apply
/// returns — the next apply is not locked out for a whole staleness window.
#[tokio::test]
async fn a_failed_clear_is_retried_by_the_guard_so_the_slot_frees() {
    let fixture = ScriptApplyFixture::new();
    *fixture.queue.fail_clear_count.lock().unwrap() = 1;
    let preview = ScriptContext {
        scenes: vec![row_with_outfit("1. INT. OP", &["BEN"], &[])],
        ..Default::default()
    };
    let decisions = vec![create_decision(&preview.scenes[0].draft_ref)];
    let result = fixture.apply(&preview, &decisions).await;

    assert!(
        result.is_ok(),
        "an advisory clear failure must never fail the apply, got {result:?}"
    );
    // `Drop` hands the retry to the runtime; let it run.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    let slot = fixture
        .queue
        .apply_run_state(fixture.preview_id)
        .await
        .unwrap()
        .expect("the fake tracks the slot");
    assert_eq!(
        slot.owner, None,
        "the guard's retry released the slot instead of locking the next \
         apply out for a staleness window"
    );
    assert_eq!(slot.progress, None, "and cleared the payload");
}

fn tiny_script_pdf() -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut add_object = |object: String| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(object.as_bytes());
    };
    add_object("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned());
    add_object("2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned());
    add_object("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_owned());
    add_object(
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_owned(),
    );
    let stream = "BT /F1 12 Tf 72 720 Td (1. INT. KITCHEN - DAY) Tj ET";
    add_object(format!(
        "5 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
        stream.len(),
        stream
    ));
    let xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    pdf
}

/// The engine runs in-process on a blocking pool: eight parallel extractions
/// of the same document must all complete without deadlock, and the pool must
/// not serialise them behind one shared parser state (there is none — the
/// adapter is `Copy` and every call owns its bytes).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pdf_extractor_handles_concurrent_use_without_deadlock() {
    let extractor = PdfInspectorExtractor::default();
    let pdf = tiny_script_pdf();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let pdf = pdf.clone();
        handles.push(tokio::spawn(async move {
            extractor
                .extract(&pdf, breakdown_core::ai::ExtractionOptions::default())
                .await
        }));
    }
    for handle in handles {
        let document = handle
            .await
            .expect("extraction task panicked")
            .expect("extraction failed");
        assert_eq!(document.page_count(), 1);
        assert!(
            !document.flattened_text().trim().is_empty(),
            "concurrent extraction returned empty text"
        );
    }
}

#[tokio::test]
async fn script_pdf_round_trip_reaches_scene_apply() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let import_worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    let handle = import_worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert!(!preview.scenes.is_empty());

    let commands = Arc::new(FakeSceneCommands::default());
    let mappings = Arc::new(FakeMappings::default());
    let apply_worker = script_apply_worker(Arc::clone(&commands), Arc::clone(&mappings), queue);
    let decision = create_decision(&preview.scenes[0].draft_ref);
    apply_worker
        .apply_script(ApplyScriptRequest {
            continuity_selections: Vec::new(),
            acknowledged_uncertainties: Vec::new(),
            categories: Vec::new(),
            actor: UserId::from_sub("script-round-trip"),
            preview_id: job.id,
            preview: &preview,
            decisions: &[decision],
            episode_id: breakdown_core::shared::EpisodeId::new(),
            season_id: breakdown_core::shared::SeasonId::new(),
            project_id: None,
            // Single-episode flow fixtures: no group targets, no episode creation (issue #581).
            block_id: breakdown_core::shared::BlockId::new(),
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
            telemetry: None,
            known_episodes: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(commands.created.lock().unwrap().len(), 1);
}

// ===========================================================================
// Script apply: figures and costumes of a draft row
// (openspec: ai-import-character-costumes, groups 3 + 4)
// ===========================================================================

/// `ApplyMapping::decision` is not re-exported by name here; this keeps the
/// test literals below short.
fn create_decision(draft_ref: &str) -> ApplyMapping {
    ApplyMapping {
        draft_ref: draft_ref.to_owned(),
        decision: breakdown_core::ai::ApplyMappingDecision::Create,
        outfit_decisions: Vec::new(),
    }
}

/// Script-apply worker for the tests that do not inspect figures or costumes.
/// The previews those tests use carry none, so the two extra ports only have to
/// exist.
fn script_apply_worker(
    scene_commands: Arc<FakeSceneCommands>,
    mappings: Arc<FakeMappings>,
    queue: Arc<FakeQueue>,
) -> ApplyWorker<
    FakeSceneCommands,
    FakeCharacterCommands,
    FakeWardrobeCommands,
    FakeEpisodeCommands,
    FakeShootingDayCommands,
    FakeSceneShootCommands,
    FakeMappings,
    FakeQueue,
    FakeSeasonRepo,
> {
    ApplyWorker {
        scene_commands,
        character_commands: Arc::new(FakeCharacterCommands::default()),
        wardrobe_commands: Arc::new(FakeWardrobeCommands::default()),
        episode_commands: Arc::new(FakeEpisodeCommands::default()),
        shooting_day_commands: Arc::new(FakeShootingDayCommands::default()),
        scene_shoot_commands: Arc::new(FakeSceneShootCommands::default()),
        mappings,
        queue,
        season_repo: Arc::new(FakeSeasonRepo::default()),
    }
}

/// A port the AI apply must never call. Failing loudly beats returning a value
/// a dispatch bug could silently consume.
fn unexpected_command(name: &str) -> Result<Version, DomainError> {
    Err(unexpected_command_error(name))
}

fn unexpected_command_error(name: &str) -> DomainError {
    DomainError::validation(format!("unexpected AI apply command: {name}"))
}

/// Episode create port of the script apply (issue #581). Faithful to the real
/// aggregate's create contract: a second create on the same stream reports the
/// version instead of duplicating — exactly what `created_now` recovers on a
/// retry that re-drives its own reservation.
#[derive(Clone, Default)]
struct FakeEpisodeCommands {
    created: Arc<Mutex<Vec<breakdown_core::episode::commands::CreateEpisode>>>,
    /// Shared dispatch journal ("episode:create:{number}") so tests can
    /// assert the create order against the scene creates.
    journal: Arc<Mutex<Vec<String>>>,
}

impl breakdown_core::episode::ports::EpisodeCommands for FakeEpisodeCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: breakdown_core::episode::commands::CreateEpisode,
    ) -> Result<(Uuid, Version), DomainError> {
        if self
            .created
            .lock()
            .unwrap()
            .iter()
            .any(|created| created.id == command.id)
        {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: Version::INITIAL,
            });
        }
        let id = command.id;
        self.journal
            .lock()
            .unwrap()
            .push(format!("episode:create:{}", command.number));
        self.created.lock().unwrap().push(command);
        Ok((id, Version::INITIAL))
    }

    async fn rename(
        &self,
        _actor: UserId,
        _command: breakdown_core::episode::commands::RenameEpisode,
    ) -> Result<Version, DomainError> {
        unexpected_command("RenameEpisode")
    }
}

/// `CreateCharacter` faithful to the real aggregate's optimistic-locking
/// contract, plus an ordered journal of what the apply dispatched.
#[derive(Clone, Default)]
struct FakeCharacterCommands {
    created: Arc<Mutex<Vec<breakdown_core::character::commands::CreateCharacter>>>,
    /// `Some` refuses the next create with a domain error (task 3.6).
    fail_with: Arc<Mutex<Option<DomainError>>>,
    journal: Arc<Mutex<Vec<String>>>,
}

impl breakdown_core::character::ports::CharacterCommands for FakeCharacterCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: breakdown_core::character::commands::CreateCharacter,
    ) -> Result<(Uuid, breakdown_core::shared::AggregateVersion), DomainError> {
        if let Some(error) = self.fail_with.lock().unwrap().take() {
            return Err(error);
        }
        let id = command.id;
        // `CharacterCommandsImpl` dispatches a create with
        // `ExpectedVersion::Empty`: re-driving onto a stream that already
        // appended reports the current version instead of duplicating.
        if self.created.lock().unwrap().iter().any(|c| c.id == id) {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: breakdown_core::shared::AggregateVersion::INITIAL,
            });
        }
        let name = command.name.clone();
        self.created.lock().unwrap().push(command);
        self.journal
            .lock()
            .unwrap()
            .push(format!("character:{name}"));
        Ok((id, breakdown_core::shared::AggregateVersion::INITIAL))
    }

    async fn update_measurements(
        &self,
        _actor: UserId,
        _command: breakdown_core::character::commands::UpdateMeasurements,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        unexpected_command("update_measurements")
    }

    async fn update_contact_info(
        &self,
        _actor: UserId,
        _command: breakdown_core::character::commands::UpdateContactInfo,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        unexpected_command("update_contact_info")
    }

    async fn update_category(
        &self,
        _actor: UserId,
        _command: breakdown_core::character::commands::UpdateCharacterCategory,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        unexpected_command("update_category")
    }
}

/// Wardrobe write ports (`PieceCommands` + `OutfitCommands`) faithful to the
/// aggregates' version chains: every accepted command appends exactly one
/// event, so the version the apply stores is the phase record a retry re-drives
/// from. The journal keeps the historical `costume:*` keys so the apply-order
/// assertions stay readable.
#[derive(Clone, Default)]
struct FakeWardrobeCommands {
    created: Arc<Mutex<Vec<Uuid>>>,
    notes: Arc<Mutex<Vec<(Uuid, String)>>>,
    /// `(piece_id, category_id)` of every `SetPieceCategory` this apply sent.
    categories: CategoryDispatchLog,
    /// `(outfit_id, character_id)` of every created outfit.
    assigned: Arc<Mutex<Vec<(Uuid, Uuid)>>>,
    /// Version each piece carries, i.e. how many events it has appended.
    versions: Arc<Mutex<HashMap<Uuid, breakdown_core::shared::AggregateVersion>>>,
    /// Version each outfit carries.
    outfit_versions: Arc<Mutex<HashMap<Uuid, breakdown_core::shared::AggregateVersion>>>,
    fail_assign_with: Arc<Mutex<Option<DomainError>>>,
    /// Makes the next `CreateOutfit` behave like an earlier crashed attempt:
    /// the outfit stream exists but is still **empty**, so the worker takes its
    /// recovery path and has to add every piece itself (CodeRabbit, PR #744).
    lose_outfit_pieces_once: Arc<Mutex<bool>>,
    journal: Arc<Mutex<Vec<String>>>,
}

type Version = breakdown_core::shared::AggregateVersion;

/// `(piece_id, category_id)` pairs of the `SetPieceCategory` commands one
/// apply dispatched, in dispatch order.
type CategoryDispatchLog =
    Arc<Mutex<Vec<(Uuid, Option<breakdown_core::shared::CostumeCategoryId>)>>>;

/// Season read model of the apply worker (CR-002/D2).
///
/// Every season answers as **active** by default — that is what the apply tests
/// which are not about archiving need. `archived` makes the gate fire, and
/// `failure` injects a lookup error (outage vs. projection miss).
#[derive(Clone, Default)]
struct FakeSeasonRepo {
    archived: Arc<Mutex<Option<bool>>>,
    failure: Arc<Mutex<Option<DomainError>>>,
    /// How many `find_by_id` calls reached this port: the archived-season
    /// verdict is resolved lazily, so a preview that creates no outfit must
    /// leave this at zero and a preview that creates several must pay it once.
    find_calls: Arc<AtomicUsize>,
}

impl FakeSeasonRepo {
    /// Target season answers as archived (terminal lifecycle, issue #533).
    fn archived() -> Self {
        Self {
            archived: Arc::new(Mutex::new(Some(true))),
            failure: Arc::new(Mutex::new(None)),
            find_calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// How many `find_by_id` calls reached this port.
    fn find_calls(&self) -> usize {
        self.find_calls.load(Ordering::SeqCst)
    }
}

impl SeasonRepository for FakeSeasonRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<SeasonView, DomainError> {
        // Counted before the injected-failure branch: a test asking "did the
        // worker call this port at all" must see the call either way.
        self.find_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.failure.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(SeasonView {
            id,
            project_id: breakdown_core::shared::ProjectId::new(),
            number: 1,
            title: None,
            archived: self.archived.lock().unwrap().unwrap_or(false),
            version: Version::INITIAL,
            updated_at: Timestamp::now(),
        })
    }

    async fn list_all(
        &self,
        _include_archived: bool,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<SeasonView>, DomainError> {
        Ok(Vec::new())
    }

    async fn list_by_project(
        &self,
        _project_id: breakdown_core::shared::ProjectId,
        _include_archived: bool,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<SeasonView>, DomainError> {
        Ok(Vec::new())
    }

    async fn find_by_project_and_number(
        &self,
        _project_id: breakdown_core::shared::ProjectId,
        _number: i32,
    ) -> Result<Option<SeasonView>, DomainError> {
        Ok(None)
    }
}

/// A pinned aggregate version (the alias above cannot construct the tuple).
fn version(n: u64) -> Version {
    breakdown_core::shared::AggregateVersion(n)
}

impl FakeWardrobeCommands {
    fn version_of(&self, id: &Uuid) -> Option<Version> {
        self.versions.lock().unwrap().get(id).copied()
    }

    fn outfit_version_of(&self, id: &Uuid) -> Option<Version> {
        self.outfit_versions.lock().unwrap().get(id).copied()
    }

    /// Mimic the aggregate's `check_version`: a stale expected version is a
    /// typed `VersionConflict` carrying the current one.
    fn check(&self, id: Uuid, expected: Version) -> Result<Version, DomainError> {
        match self.version_of(&id) {
            Some(current) if current == expected => Ok(current.next()),
            Some(current) => Err(DomainError::VersionConflict { expected, current }),
            None => Err(DomainError::validation("piece stream is missing")),
        }
    }

    fn check_outfit(&self, id: Uuid, expected: Version) -> Result<Version, DomainError> {
        match self.outfit_version_of(&id) {
            Some(current) if current == expected => Ok(current.next()),
            Some(current) => Err(DomainError::VersionConflict { expected, current }),
            None => Err(DomainError::validation("outfit stream is missing")),
        }
    }
}

impl breakdown_core::piece::ports::PieceCommands for FakeWardrobeCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: breakdown_core::piece::commands::CreatePiece,
    ) -> Result<(Uuid, Version), DomainError> {
        let id = command.id;
        if self.created.lock().unwrap().contains(&id) {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: self.version_of(&id).unwrap_or(Version::INITIAL),
            });
        }
        self.created.lock().unwrap().push(id);
        self.versions.lock().unwrap().insert(id, Version::INITIAL);
        self.journal
            .lock()
            .unwrap()
            .push(format!("piece:create:{id}"));
        Ok((id, Version::INITIAL))
    }

    async fn rename(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::RenamePiece,
    ) -> Result<Version, DomainError> {
        unexpected_command("rename")
    }

    async fn update_notes(
        &self,
        _actor: UserId,
        command: breakdown_core::piece::commands::UpdatePieceNotes,
    ) -> Result<Version, DomainError> {
        let next = self.check(command.id, command.version)?;
        self.versions.lock().unwrap().insert(command.id, next);
        self.notes
            .lock()
            .unwrap()
            .push((command.id, command.notes.clone()));
        self.journal
            .lock()
            .unwrap()
            .push(format!("piece:notes:{}", command.id));
        Ok(next)
    }

    async fn add_to_season(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::AddPieceToSeason,
    ) -> Result<Version, DomainError> {
        unexpected_command("add_to_season")
    }

    async fn remove_from_season(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::RemovePieceFromSeason,
    ) -> Result<Version, DomainError> {
        unexpected_command("remove_from_season")
    }

    async fn add_detail(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::AddPieceDetail,
    ) -> Result<Version, DomainError> {
        unexpected_command("add_detail")
    }

    async fn update_detail(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::UpdatePieceDetail,
    ) -> Result<Version, DomainError> {
        unexpected_command("update_detail")
    }

    async fn remove_detail(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::RemovePieceDetail,
    ) -> Result<Version, DomainError> {
        unexpected_command("remove_detail")
    }

    async fn set_category(
        &self,
        _actor: UserId,
        command: breakdown_core::piece::commands::SetPieceCategory,
    ) -> Result<Version, DomainError> {
        let next = self.check(command.id, command.version)?;
        self.versions.lock().unwrap().insert(command.id, next);
        self.categories
            .lock()
            .unwrap()
            .push((command.id, command.category_id));
        self.journal
            .lock()
            .unwrap()
            .push(format!("piece:category:{}", command.id));
        Ok(next)
    }

    async fn link_photo(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::LinkPiecePhoto,
    ) -> Result<Version, DomainError> {
        unexpected_command("link_photo")
    }

    async fn unlink_photo(
        &self,
        _actor: UserId,
        _command: breakdown_core::piece::commands::UnlinkPiecePhoto,
    ) -> Result<Version, DomainError> {
        unexpected_command("unlink_photo")
    }
}

impl breakdown_core::outfit::ports::OutfitCommands for FakeWardrobeCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: breakdown_core::outfit::commands::CreateOutfit,
    ) -> Result<(Uuid, Version), DomainError> {
        let id = command.id;
        if let Some(current) = self.outfit_version_of(&id) {
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current,
            });
        }
        if let Some(error) = self.fail_assign_with.lock().unwrap().take() {
            return Err(error);
        }
        self.outfit_versions
            .lock()
            .unwrap()
            .insert(id, Version::INITIAL);
        // The simulated crash: the stream exists but carries no piece yet, so
        // the caller must recover by adding them one at a time.
        let lose_pieces = std::mem::take(&mut *self.lose_outfit_pieces_once.lock().unwrap());
        if lose_pieces {
            self.assigned
                .lock()
                .unwrap()
                .push((id, command.character_id));
            self.journal
                .lock()
                .unwrap()
                .push(format!("outfit:create:{id}"));
            return Err(DomainError::VersionConflict {
                expected: version(0),
                current: Version::INITIAL,
            });
        }
        self.assigned
            .lock()
            .unwrap()
            .push((id, command.character_id));
        self.journal
            .lock()
            .unwrap()
            .push(format!("outfit:create:{id}"));
        Ok((id, Version::INITIAL))
    }

    async fn create_variant(
        &self,
        _actor: UserId,
        _command: breakdown_core::outfit::commands::CreateOutfitVariant,
    ) -> Result<(Uuid, Version), DomainError> {
        Err(unexpected_command_error("create_variant"))
    }

    async fn rename(
        &self,
        _actor: UserId,
        _command: breakdown_core::outfit::commands::RenameOutfit,
    ) -> Result<Version, DomainError> {
        unexpected_command("outfit_rename")
    }

    async fn update_notes(
        &self,
        _actor: UserId,
        command: breakdown_core::outfit::commands::UpdateOutfitNotes,
    ) -> Result<Version, DomainError> {
        let next = self.check_outfit(command.id, command.version)?;
        self.outfit_versions
            .lock()
            .unwrap()
            .insert(command.id, next);
        // The extracted wording reaches the domain as the outfit's notes — the
        // same channel the piece notes use, so tests can assert one list.
        self.notes
            .lock()
            .unwrap()
            .push((command.id, command.notes.clone()));
        self.journal
            .lock()
            .unwrap()
            .push(format!("outfit:notes:{}", command.id));
        Ok(next)
    }

    async fn add_piece(
        &self,
        _actor: UserId,
        command: breakdown_core::outfit::commands::AddPieceToOutfit,
    ) -> Result<Version, DomainError> {
        let next = self.check_outfit(command.id, command.version)?;
        self.outfit_versions
            .lock()
            .unwrap()
            .insert(command.id, next);
        self.journal
            .lock()
            .unwrap()
            .push(format!("outfit:add_piece:{}", command.id));
        Ok(next)
    }

    async fn remove_piece(
        &self,
        _actor: UserId,
        _command: breakdown_core::outfit::commands::RemovePieceFromOutfit,
    ) -> Result<Version, DomainError> {
        unexpected_command("outfit_remove_piece")
    }

    async fn link_photo(
        &self,
        _actor: UserId,
        _command: breakdown_core::outfit::commands::LinkOutfitPhoto,
    ) -> Result<Version, DomainError> {
        unexpected_command("outfit_link_photo")
    }

    async fn unlink_photo(
        &self,
        _actor: UserId,
        _command: breakdown_core::outfit::commands::UnlinkOutfitPhoto,
    ) -> Result<Version, DomainError> {
        unexpected_command("outfit_unlink_photo")
    }
}

/// End-to-end script apply with all five ports and a shared dispatch journal.
struct ScriptApplyFixture {
    queue: Arc<FakeQueue>,
    mappings: Arc<FakeMappings>,
    scenes: Arc<FakeSceneCommands>,
    characters: Arc<FakeCharacterCommands>,
    wardrobe: Arc<FakeWardrobeCommands>,
    episodes: Arc<FakeEpisodeCommands>,
    shooting_days: Arc<FakeShootingDayCommands>,
    scene_shoots: Arc<FakeSceneShootCommands>,
    seasons: Arc<FakeSeasonRepo>,
    journal: Arc<Mutex<Vec<String>>>,
    preview_id: AiImportJobId,
    episode_id: breakdown_core::shared::EpisodeId,
    season_id: breakdown_core::shared::SeasonId,
    /// Series context the fixture apply carries (issue #581): a group mapped
    /// to a NEW episode needs it for `CreateEpisode`.
    project_id: breakdown_core::shared::ProjectId,
    block_id: breakdown_core::shared::BlockId,
}

impl ScriptApplyFixture {
    fn new() -> Self {
        let journal = Arc::new(Mutex::new(Vec::new()));
        Self {
            queue: Arc::new(FakeQueue::default()),
            mappings: Arc::new(FakeMappings::default()),
            scenes: Arc::new(FakeSceneCommands {
                journal: Arc::clone(&journal),
                ..Default::default()
            }),
            characters: Arc::new(FakeCharacterCommands {
                journal: Arc::clone(&journal),
                ..Default::default()
            }),
            wardrobe: Arc::new(FakeWardrobeCommands {
                journal: Arc::clone(&journal),
                ..Default::default()
            }),
            episodes: Arc::new(FakeEpisodeCommands {
                journal: Arc::clone(&journal),
                ..Default::default()
            }),
            shooting_days: Arc::new(FakeShootingDayCommands::default()),
            scene_shoots: Arc::new(FakeSceneShootCommands::default()),
            seasons: Arc::new(FakeSeasonRepo::default()),
            journal,
            preview_id: AiImportJobId::new(),
            episode_id: breakdown_core::shared::EpisodeId::new(),
            season_id: breakdown_core::shared::SeasonId::new(),
            project_id: breakdown_core::shared::ProjectId::new(),
            block_id: breakdown_core::shared::BlockId::new(),
        }
    }

    fn worker(
        &self,
    ) -> ApplyWorker<
        FakeSceneCommands,
        FakeCharacterCommands,
        FakeWardrobeCommands,
        FakeEpisodeCommands,
        FakeShootingDayCommands,
        FakeSceneShootCommands,
        FakeMappings,
        FakeQueue,
        FakeSeasonRepo,
    > {
        ApplyWorker {
            scene_commands: Arc::clone(&self.scenes),
            character_commands: Arc::clone(&self.characters),
            wardrobe_commands: Arc::clone(&self.wardrobe),
            episode_commands: Arc::clone(&self.episodes),
            shooting_day_commands: Arc::clone(&self.shooting_days),
            scene_shoot_commands: Arc::clone(&self.scene_shoots),
            mappings: Arc::clone(&self.mappings),
            queue: Arc::clone(&self.queue),
            season_repo: Arc::clone(&self.seasons),
        }
    }

    /// Apply with continuity selections (OpenSpec
    /// `ai-import-decision-outfit-continuity`).
    async fn apply_with_continuity(
        &self,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
        selections: &[breakdown_core::ai::OutfitContinuitySelection],
    ) -> Result<super::ScriptApplyResult, DomainError> {
        self.worker()
            .apply_script(ApplyScriptRequest {
                continuity_selections: selections.to_vec(),
                acknowledged_uncertainties: Vec::new(),
                categories: Vec::new(),
                actor: UserId::from_sub("apply-test-user"),
                preview_id: self.preview_id,
                preview,
                decisions,
                episode_id: self.episode_id,
                season_id: self.season_id,
                project_id: Some(self.project_id),
                block_id: self.block_id,
                episode_groups: Vec::new(),
                shooting_days: Vec::new(),
                telemetry: None,
                known_episodes: Vec::new(),
            })
            .await
    }

    /// Apply with per-group episode targets (issue #581).
    async fn apply_with_groups(
        &self,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
        episode_groups: Vec<EpisodeGroupPlan>,
    ) -> Result<super::ScriptApplyResult, DomainError> {
        self.apply_with_day_plans(preview, decisions, episode_groups, Vec::new())
            .await
    }

    /// Apply with the edge-resolved episode identities (issue #763): the same
    /// list `apply_ai_import` builds from the target episode and every
    /// *existing* group target before it dispatches.
    async fn apply_with_known_episodes(
        &self,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
        episode_groups: Vec<EpisodeGroupPlan>,
        known_episodes: Vec<super::AppliedEpisodeIdentity>,
    ) -> Result<super::ScriptApplyResult, DomainError> {
        self.worker()
            .apply_script(ApplyScriptRequest {
                acknowledged_uncertainties: Vec::new(),
                categories: Vec::new(),
                continuity_selections: Vec::new(),
                actor: UserId::from_sub("apply-test-user"),
                preview_id: self.preview_id,
                preview,
                decisions,
                episode_id: self.episode_id,
                season_id: self.season_id,
                project_id: Some(self.project_id),
                block_id: self.block_id,
                episode_groups,
                shooting_days: Vec::new(),
                telemetry: None,
                known_episodes,
            })
            .await
    }

    /// Apply with per-day decisions (issue #706).
    async fn apply_with_day_plans(
        &self,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
        episode_groups: Vec<EpisodeGroupPlan>,
        shooting_days: Vec<breakdown_core::ai::ShootingDayPlan>,
    ) -> Result<super::ScriptApplyResult, DomainError> {
        self.worker()
            .apply_script(ApplyScriptRequest {
                acknowledged_uncertainties: Vec::new(),
                categories: Vec::new(),
                continuity_selections: Vec::new(),
                actor: UserId::from_sub("apply-test-user"),
                preview_id: self.preview_id,
                preview,
                decisions,
                episode_id: self.episode_id,
                season_id: self.season_id,
                project_id: Some(self.project_id),
                block_id: self.block_id,
                episode_groups,
                shooting_days,
                telemetry: None,
                known_episodes: Vec::new(),
            })
            .await
    }

    /// Apply with a season category vocabulary, so a piece's `category_hint`
    /// can resolve to an id exactly as it does in production.
    async fn apply_with_categories(
        &self,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
        categories: Vec<breakdown_core::ai::CategoryVocabularyEntry>,
    ) -> Result<super::ScriptApplyResult, DomainError> {
        self.worker()
            .apply_script(ApplyScriptRequest {
                acknowledged_uncertainties: Vec::new(),
                categories,
                continuity_selections: Vec::new(),
                actor: UserId::from_sub("apply-test-user"),
                preview_id: self.preview_id,
                preview,
                decisions,
                episode_id: self.episode_id,
                season_id: self.season_id,
                project_id: None,
                block_id: self.block_id,
                episode_groups: Vec::new(),
                shooting_days: Vec::new(),
                telemetry: None,
                known_episodes: Vec::new(),
            })
            .await
    }

    async fn apply(
        &self,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
    ) -> Result<super::ScriptApplyResult, DomainError> {
        self.worker()
            .apply_script(ApplyScriptRequest {
                acknowledged_uncertainties: Vec::new(),
                categories: Vec::new(),
                continuity_selections: Vec::new(),
                actor: UserId::from_sub("apply-test-user"),
                preview_id: self.preview_id,
                preview,
                decisions,
                episode_id: self.episode_id,
                season_id: self.season_id,
                project_id: None,
                // Single-episode flow fixtures: no group targets, no episode
                // creation (issue #581).
                block_id: self.block_id,
                episode_groups: Vec::new(),
                shooting_days: Vec::new(),
                telemetry: None,
                known_episodes: Vec::new(),
            })
            .await
    }

    fn steps(&self) -> Vec<String> {
        self.journal.lock().unwrap().clone()
    }

    /// Confirmed `scene_outfit_beat` mapping row of one figure lane, if any.
    async fn beat_mapping(
        &self,
        lane_identity: &str,
        per_figure_order: i32,
    ) -> Option<AiImportMapping> {
        self.mappings
            .find(
                self.preview_id,
                &breakdown_core::ai::character_mapping_ref(lane_identity),
                mapping_kind::SCENE_OUTFIT_BEAT,
                per_figure_order,
            )
            .await
            .unwrap()
    }

    /// The scene's beat list as `(character_id, costume_id)` in stream order.
    fn scene_beats(&self, scene: Uuid) -> Vec<(Uuid, Uuid)> {
        self.scenes.beats_of(scene)
    }

    /// The scene-stream version the fake has appended up to.
    fn scene_version_of(&self, scene: Uuid) -> Version {
        self.scenes.version_of(&scene)
    }
}

/// Test-side construction of a draft outfit with derived garments, so a test
/// can pin the pieces a shorthand decomposes into.
trait DraftOutfitPieces {
    fn with_pieces(self, pieces: &[(&str, Option<&str>)]) -> Self;
}

impl DraftOutfitPieces for breakdown_core::ai::DraftOutfit {
    fn with_pieces(mut self, pieces: &[(&str, Option<&str>)]) -> Self {
        self.pieces = pieces
            .iter()
            .map(|(name, hint)| breakdown_core::ai::DraftPiece {
                name: (*name).to_owned(),
                category_hint: hint.map(str::to_owned),
                description: None,
            })
            .collect();
        self
    }
}

/// A row with one figure and one outfit, as extraction would produce it.
fn row_with_outfit(draft_ref: &str, characters: &[&str], outfits: &[(&str, &str)]) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        scene_number: Some(1),
        characters: characters
            .iter()
            .map(|name| breakdown_core::ai::DraftCharacter {
                name: (*name).to_owned(),
                category: CharacterCategory::default(),
            })
            .collect(),
        outfits: outfits
            .iter()
            .map(|(character, description)| breakdown_core::ai::DraftOutfit {
                character_ref: None,
                character_name: (*character).to_owned(),
                name: (*description).to_owned(),
                notes: Some((*description).to_owned()),
                source_quote: (*description).to_owned(),
                // One derived garment: the fixture's rows describe a single
                // look, and the apply must create its pieces before the outfit.
                pieces: vec![breakdown_core::ai::DraftPiece {
                    name: (*description).to_owned(),
                    category_hint: None,
                    description: None,
                }],
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// Issue #663: a draft row without a mapping decision answers its own
/// registered code so the client can point at the stale row instead of
/// rendering the generic `domain.conflict`.
#[tokio::test]
async fn script_apply_without_a_mapping_decision_answers_the_dedicated_code() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "ölverschmierter Mechaniker-Overall")],
        )],
        ..Default::default()
    };
    // No decisions at all: the planner must refuse the row.
    let error = fixture.apply(&preview, &[]).await.unwrap_err();
    match error {
        DomainError::Conflict { code, .. } => {
            assert_eq!(
                code.code, "ai-import.apply-missing-mapping",
                "the refusal must carry the dedicated code, got {}",
                code.code
            );
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
}

/// Issue #762: the apply publishes its own progress — one frame per planned
/// row (through a bounded stride), a `finalizing` boundary, and an explicit
/// `None` when the run ends.
///
/// The apply runs against a job that is already `succeeded`, so the job status
/// cannot carry this; the worker would otherwise be a pure spinner for however
/// long a 57-row preview takes.
#[tokio::test]
async fn script_apply_publishes_apply_progress_and_clears_it_at_the_end() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit("1. INT. OP", &["BEN"], &[]),
            row_with_outfit("2. INT. OP", &["BEN"], &[]),
        ],
        ..Default::default()
    };
    let decisions = vec![
        create_decision(&preview.scenes[0].draft_ref),
        create_decision(&preview.scenes[1].draft_ref),
    ];
    fixture.apply(&preview, &decisions).await.unwrap();

    let log = fixture.queue.apply_progress_log();
    // First frame: the run starts at 0 of 2, `applying`.
    let first = log
        .first()
        .expect("the run publishes before the first row")
        .clone()
        .expect("a start frame, not a clear");
    assert_eq!(first.stage, breakdown_core::ai::ApplyStage::Applying);
    assert_eq!(first.applied, 0);
    assert_eq!(first.total, 2);

    // Every planned row advances the counter, and the last row is always
    // written (the stride never swallows it).
    let applying: Vec<u32> = log
        .iter()
        .flatten()
        .filter(|frame| frame.stage == breakdown_core::ai::ApplyStage::Applying)
        .map(|frame| frame.applied)
        .collect();
    assert!(
        applying.contains(&2),
        "the final row is published, got {applying:?}"
    );
    assert_eq!(applying.last(), Some(&2), "monotone, ending at the total");
    // Rows of one batch finish out of order and `mark_apply_progress` only
    // compares the run's status/id, so a lower count landing last would store a
    // smaller `applied` and the bar would move backwards (CodeRabbit finding).
    // The worker gates the compare-and-write, so the frame log is non-decreasing.
    assert!(
        applying.windows(2).all(|window| window[0] <= window[1]),
        "published progress never moves backwards, got {applying:?}"
    );

    // The trailing work announces itself instead of freezing the bar at 100 %.
    assert!(
        log.iter()
            .flatten()
            .any(|frame| frame.stage == breakdown_core::ai::ApplyStage::Finalizing),
        "the run reports its finalizing stage"
    );

    // Issue #800: every frame of one apply names the SAME run, and never the
    // nil id a pre-#800 payload decodes to — that is what makes the counters a
    // run's own numbers instead of a job-wide blur.
    let run_ids: Vec<breakdown_core::ai::ApplyRunId> =
        log.iter().flatten().map(|frame| frame.run_id).collect();
    assert!(
        run_ids.windows(2).all(|pair| pair[0] == pair[1]),
        "one apply publishes one run identity, got {run_ids:?}"
    );
    assert_ne!(
        run_ids.first().copied(),
        Some(breakdown_core::ai::ApplyRunId::default()),
        "a live run never reports the nil run id"
    );

    // And the run ends with an explicit clear — the stream's close signal.
    assert_eq!(
        log.last(),
        Some(&None),
        "the run must be cleared on the way out, got {log:?}"
    );
}

/// The payload builder shared by the #800 tests below.
fn apply_progress_frame(
    run_id: breakdown_core::ai::ApplyRunId,
    applied: u32,
    total: u32,
) -> breakdown_core::ai::ApplyProgress {
    let now = jiff::Timestamp::now();
    breakdown_core::ai::ApplyProgress {
        stage: breakdown_core::ai::ApplyStage::Applying,
        applied,
        total,
        started_at: now,
        updated_at: now,
        run_id,
    }
}

/// Issue #800 #1: a second apply of the same `succeeded` job is refused while a
/// live run owns the slot — the single-flight gate the counters needed.
#[tokio::test]
async fn a_second_apply_claim_is_refused_while_a_run_is_live() {
    let queue = FakeQueue::default();
    let job = AiImportJobId::new();
    let first = breakdown_core::ai::ApplyRunId::new();
    assert!(
        queue.claim_apply_run(job, first).await.unwrap(),
        "the first claim wins a free slot"
    );
    let second = breakdown_core::ai::ApplyRunId::new();
    assert!(
        !queue.claim_apply_run(job, second).await.unwrap(),
        "a live run keeps the slot"
    );
    // Releasing it (the run ended) makes the slot claimable again.
    queue.mark_apply_progress(job, first, None).await.unwrap();
    assert!(
        queue.claim_apply_run(job, second).await.unwrap(),
        "a released slot is claimable by the next apply"
    );
}

/// Issue #800 #1: a run that no longer owns the slot can neither publish nor
/// clear — a superseded run cannot end the current run's stream.
#[tokio::test]
async fn a_superseded_run_cannot_touch_the_current_runs_progress() {
    let queue = FakeQueue::default();
    let job = AiImportJobId::new();
    let current = breakdown_core::ai::ApplyRunId::new();
    assert!(queue.claim_apply_run(job, current).await.unwrap());
    queue
        .mark_apply_progress(job, current, Some(&apply_progress_frame(current, 3, 9)))
        .await
        .unwrap();

    let superseded = breakdown_core::ai::ApplyRunId::new();
    // A deferred clear from a run that lost the slot (its claim went stale and
    // was stolen) …
    queue
        .mark_apply_progress(job, superseded, None)
        .await
        .unwrap();
    // … and a counter write from it.
    queue
        .mark_apply_progress(
            job,
            superseded,
            Some(&apply_progress_frame(superseded, 8, 9)),
        )
        .await
        .unwrap();

    let state = queue
        .apply_run_state(job)
        .await
        .unwrap()
        .expect("the fake tracks the slot");
    assert_eq!(
        state.progress.as_ref().map(|frame| frame.applied),
        Some(3),
        "the current run's counters survive a superseded run's writes"
    );
    assert_eq!(state.owner, Some(current), "ownership is untouched");
}

/// Issue #800 #3: the heartbeat cadence must stay well inside the staleness
/// window, or a live run could still be classified as finished.
#[test]
fn apply_heartbeat_fits_inside_the_staleness_window() {
    let window = std::time::Duration::try_from(breakdown_core::ai::ApplyProgress::STALE_AFTER)
        .expect("the staleness window is a positive duration");
    let cadence = super::workers::apply_heartbeat_interval();
    assert!(cadence > std::time::Duration::ZERO, "a heartbeat must tick");
    assert!(
        cadence * 4 <= window,
        "four consecutive missed heartbeats must still fit inside the window \
         (cadence {cadence:?}, window {window:?})"
    );
}

/// Issue #800 #3: a row that takes longer than the staleness window must not
/// make a live run look dead — the heartbeat refreshes the payload's
/// `updated_at` while the row is in flight.
///
/// The clock is PAUSED and advanced by exactly one cadence: the assertion is a
/// bound on the heartbeat, never a wall-clock gate (AGENTS.md §4).
#[tokio::test(start_paused = true)]
async fn the_heartbeat_refreshes_a_live_runs_payload() {
    let queue = FakeQueue::default();
    let job = AiImportJobId::new();
    let run_id = breakdown_core::ai::ApplyRunId::new();
    assert!(queue.claim_apply_run(job, run_id).await.unwrap());

    // A payload from an hour ago: without a heartbeat the stream would already
    // treat this run as finished.
    let mut payload = apply_progress_frame(run_id, 3, 9);
    payload.updated_at = jiff::Timestamp::now() - SignedDuration::from_hours(1);
    queue
        .mark_apply_progress(job, run_id, Some(&payload))
        .await
        .unwrap();

    let (progress_tx, progress_rx) = tokio::sync::watch::channel(payload.clone());
    let heartbeat = super::workers::ApplyRunHeartbeat::spawn(
        std::sync::Arc::new(queue.clone()),
        job,
        run_id,
        progress_rx,
    );
    // Let the task run once so its interval is registered BEFORE virtual time
    // moves (the paused clock only fires timers that exist).
    tokio::task::yield_now().await;

    tokio::time::advance(super::workers::apply_heartbeat_interval()).await;
    tokio::task::yield_now().await;

    let log = queue.apply_progress_log();
    assert!(
        log.len() > 1,
        "the heartbeat wrote after the initial frame, got {} frame(s)",
        log.len()
    );
    let refreshed = log
        .last()
        .cloned()
        .flatten()
        .expect("the heartbeat publishes the run's payload");
    assert!(
        refreshed.updated_at > payload.updated_at,
        "the heartbeat must refresh `updated_at`"
    );
    assert_eq!(
        refreshed.applied, 3,
        "the heartbeat repeats the counters the row loop published"
    );
    assert_eq!(refreshed.run_id, run_id, "the write stays run-scoped");

    // The counters the row loop publishes reach the heartbeat through the
    // channel, so a later row's numbers are what it writes.
    progress_tx.send_replace(apply_progress_frame(run_id, 5, 9));
    tokio::time::advance(super::workers::apply_heartbeat_interval()).await;
    tokio::task::yield_now().await;
    let log = queue.apply_progress_log();
    assert_eq!(
        log.last().cloned().flatten().map(|frame| frame.applied),
        Some(5),
        "the heartbeat follows the row loop's counters"
    );
    drop(heartbeat);
}

/// Issue #800 #4: a run whose future is dropped (client disconnect) clears its
/// own payload instead of leaving `applying 3/9` behind for the staleness
/// window.
#[tokio::test]
async fn a_dropped_run_clears_its_own_progress() {
    let queue = FakeQueue::default();
    let job = AiImportJobId::new();
    let run_id = breakdown_core::ai::ApplyRunId::new();
    assert!(queue.claim_apply_run(job, run_id).await.unwrap());
    queue
        .mark_apply_progress(job, run_id, Some(&apply_progress_frame(run_id, 3, 9)))
        .await
        .unwrap();

    {
        let _guard =
            super::workers::ApplyRunGuard::new(std::sync::Arc::new(queue.clone()), job, run_id);
        // Dropped at the end of this block, like a handler future that hyper
        // drops on a disconnect.
    }
    // The clear is handed to the runtime; let it run.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    let state = queue.apply_run_state(job).await.unwrap().expect("slot");
    assert_eq!(state.progress, None, "the dropped run's payload is cleared");
    assert_eq!(state.owner, None, "and the slot is released");
    assert_eq!(
        state.seq, 1,
        "the run counter keeps proving the run happened"
    );
}

/// Issue #762: a FAILED apply clears its progress too. Otherwise the client's
/// stream would stay open until the staleness window expired, showing an
/// "applying" bar for a run that is already over.
#[tokio::test]
async fn a_failed_script_apply_still_clears_its_progress() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit("1. INT. OP", &["BEN"], &[])],
        ..Default::default()
    };
    // No decisions: the planner refuses the row, so the run errors out.
    let error = fixture.apply(&preview, &[]).await.unwrap_err();
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "the fixture must fail the way the test assumes, got {error:?}"
    );
    assert_eq!(
        fixture.queue.apply_progress_log().last(),
        Some(&None),
        "every exit path clears the run progress"
    );
}

/// Issue #677: the draft character's extracted category flows end-to-end
/// into the CreateCharacter dispatch (no hard-coded MainCast).
#[tokio::test]
async fn script_apply_carries_the_extracted_category_into_the_character() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            characters: vec![breakdown_core::ai::DraftCharacter {
                name: "BEN".to_owned(),
                category: breakdown_core::character::category::CharacterCategory::Guest,
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    let created = fixture.characters.created.lock().unwrap();
    let ben = created
        .iter()
        .find(|command| command.name == "BEN")
        .unwrap_or_else(|| panic!("no CreateCharacter was dispatched"));
    assert!(
        matches!(
            ben.category,
            breakdown_core::character::category::CharacterCategory::Guest
        ),
        "the extracted Guest category must reach the dispatch, got {:?}",
        ben.category
    );
}

/// Task 3.4: the figure must exist before its outfit binds to it.
#[tokio::test]
async fn script_apply_dispatches_the_character_before_the_costume_binding() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "ölverschmierter Mechaniker-Overall")],
        )],
        ..Default::default()
    };
    fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    let steps = fixture.steps();
    let character = steps
        .iter()
        .position(|step| step == "character:BEN")
        .unwrap_or_else(|| panic!("no CreateCharacter was dispatched: {steps:?}"));
    let bind = steps
        .iter()
        .position(|step| step.starts_with("outfit:create:"))
        .unwrap_or_else(|| panic!("no CreateOutfit was dispatched: {steps:?}"));
    assert!(
        character < bind,
        "the figure must be created before its outfit binds to it: {steps:?}"
    );
    // The outfit that bound belongs to the figure this apply created. The
    // piece and the outfit are separate streams: the piece is the garment, the
    // outfit is the look that carries the character binding.
    let created_outfits = fixture.wardrobe.created.lock().unwrap().clone();
    let assigned = fixture.wardrobe.assigned.lock().unwrap().clone();
    assert_eq!(assigned.len(), 1, "one outfit for the figure");
    assert_ne!(
        assigned[0].0, created_outfits[0],
        "the outfit id must not be the piece id — they are different aggregates"
    );
    assert_eq!(
        assigned[0].1,
        fixture.characters.created.lock().unwrap()[0].id,
        "the outfit must bind to the figure created from the same row"
    );
}

/// Tasks 3.2 + 3.5: one figure per name across the whole preview, and a second
/// apply of the same preview creates neither a duplicate figure nor a duplicate
/// costume.
#[tokio::test]
async fn script_apply_creates_one_figure_per_name_and_re_applies_without_duplicates() {
    let fixture = ScriptApplyFixture::new();
    // The same figure named by two different draft rows, in three different
    // spellings — the case that made a per-row key useless (the live import
    // produced 268 character mentions over 131 scenes).
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit(
                "1. INT. OP",
                &["RENEE SANDERS"],
                &[("Renee Sanders", "Ölverschmierter Overall")],
            ),
            row_with_outfit(
                "2. A/T - VOR KLINIK",
                &[" renee sanders "],
                &[("RENEE SANDERS", "Kasack")],
            ),
        ],
        ..Default::default()
    };
    let decisions = [
        create_decision("1. INT. OP"),
        create_decision("2. A/T - VOR KLINIK"),
    ];

    let first = fixture.apply(&preview, &decisions).await.unwrap();
    assert_eq!(first.created_characters, 1, "one figure for two mentions");
    assert_eq!(first.created_outfits, 2, "both outfits applied");
    assert_eq!(first.created_pieces, 2, "both derived pieces applied");
    assert_eq!(fixture.characters.created.lock().unwrap().len(), 1);
    assert_eq!(fixture.wardrobe.created.lock().unwrap().len(), 2);
    // Two rows, two looks of the *same* figure: an outfit is per draft row
    // (keyed by `(draft_ref, 'outfit', ordinal)`), so the figure ends up with
    // two distinct outfits and still one aggregate.
    let bound: Vec<Uuid> = fixture
        .wardrobe
        .assigned
        .lock()
        .unwrap()
        .iter()
        .map(|(_, character)| *character)
        .collect();
    assert_eq!(bound.len(), 2, "one outfit per draft row");
    assert_eq!(
        bound[0],
        fixture.characters.created.lock().unwrap()[0].id,
        "the outfit belongs to the figure, not to one scene"
    );

    // Re-apply: every row is already mapped, so nothing dispatches again.
    let again = fixture.apply(&preview, &decisions).await.unwrap();
    assert_eq!(again.applied.len(), 2, "the rows are still reported");
    assert_eq!(again.created_characters, 0);
    assert_eq!(again.created_outfits, 0);
    assert!(again.unapplied_outfits.is_empty());
    assert_eq!(
        fixture.characters.created.lock().unwrap().len(),
        1,
        "no duplicate figure"
    );
    assert_eq!(
        fixture.wardrobe.created.lock().unwrap().len(),
        2,
        "no duplicate costume"
    );
    assert_eq!(
        fixture.scenes.created.lock().unwrap().len(),
        2,
        "no duplicate scene either"
    );
}

/// Task 3.6: a figure that cannot be created must not leave an unbindable
/// costume behind — the costumes report why they are missing.
#[tokio::test]
async fn script_apply_reports_costumes_whose_figure_could_not_be_created() {
    let fixture = ScriptApplyFixture::new();
    fixture
        .characters
        .fail_with
        .lock()
        .unwrap()
        .replace(DomainError::validation("simulated character rejection"));
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "Marineblau"), ("Ben", "Silberkette")],
        )],
        ..Default::default()
    };
    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    assert!(
        fixture.wardrobe.created.lock().unwrap().is_empty(),
        "a costume with no figure must never be created"
    );
    assert_eq!(result.unapplied_outfits.len(), 2);
    assert!(result.unapplied_outfits.iter().all(|costume| {
        costume.reason == UnappliedOutfitReason::CharacterUnavailable
            && costume.detail.as_deref() == Some("validation failed: simulated character rejection")
    }));
    // The scene of that row still applied — one bad figure is not a failed row.
    assert_eq!(result.applied.len(), 1);
    // And the refusal is not retried once per costume.
    assert_eq!(fixture.characters.created.lock().unwrap().len(), 0);
}

/// Issue #1045: the apply reports the plan's completeness gaps, so a `done`
/// result with `unapplied_outfits: []` can no longer read as "complete".
///
/// The three rows are deliberately adjacent: the first is complete, the second
/// loses one figure's look (an extraction defect that `unapplied_outfits` can
/// never see, because no outfit row exists to fail), the third loses its
/// synopsis. Only the second and third may be reported.
#[tokio::test]
async fn script_apply_reports_the_plans_completeness_gaps() {
    let fixture = ScriptApplyFixture::new();
    let day = DraftShootingDay {
        number: Some(1),
        label: Some("Tag 1".to_owned()),
        score: None,
    };
    let complete = DraftScene {
        draft_ref: "1. INT. OP".to_owned(),
        scene_number: Some(1),
        summary: Some("BEN wartet auf den Befund.".to_owned()),
        characters: vec![DraftCharacter::from("BEN")],
        outfits: row_with_outfit("1. INT. OP", &["BEN"], &[("BEN", "OP-Kleidung")]).outfits,
        shooting_day: Some(day.clone()),
        ..Default::default()
    };
    let mut undressed = complete.clone();
    undressed.draft_ref = "2. INT. OP".to_owned();
    undressed.scene_number = Some(2);
    undressed.outfits = Vec::new();
    let mut no_synopsis = complete.clone();
    no_synopsis.draft_ref = "3. INT. OP".to_owned();
    no_synopsis.scene_number = Some(3);
    no_synopsis.summary = None;

    let preview = ScriptContext {
        scenes: vec![complete, undressed, no_synopsis],
        ..Default::default()
    };
    let result = fixture
        .apply_with_day_plans(
            &preview,
            &[
                create_decision("1. INT. OP"),
                create_decision("2. INT. OP"),
                create_decision("3. INT. OP"),
            ],
            Vec::new(),
            vec![ShootingDayPlan {
                day_ref: "day:1".to_owned(),
                accepted: true,
            }],
        )
        .await
        .unwrap();

    // Every row applied and the outfit chain dropped nothing: the OLD signal is
    // clean, which is exactly the false success the issue measured.
    assert_eq!(result.applied.len(), 3);
    assert!(result.unapplied_outfits.is_empty());
    // The completeness verdict is not.
    let gaps: Vec<(String, CompletenessField)> = result
        .unresolved_completeness
        .iter()
        .map(|gap| (gap.draft_ref.clone(), gap.field))
        .collect();
    assert_eq!(
        gaps,
        vec![
            ("2. INT. OP".to_owned(), CompletenessField::CastLook),
            ("3. INT. OP".to_owned(), CompletenessField::Synopsis),
        ]
    );
    // The gap names the figure, so the failure report is actionable without SQL.
    assert_eq!(
        result.unresolved_completeness[0]
            .character
            .as_ref()
            .map(|character| character.name.as_str()),
        Some("BEN")
    );
}

/// Spec `costume-character-binding`, "Binding fails after the costume was
/// created": the costume stays created and unassigned, the row is reported as
/// partially applied with the reason, and the retry **reuses the same costume
/// id** instead of appending a second one.
/// Design D8's crash window for the NOTES step: a crash between the successful
/// `UpdateCostumeNotes` append and its mapping confirm leaves the costume stream
/// at version 2 while the mapping still records version 1. The retry therefore
/// re-dispatches the notes command with a stale version, and the aggregate
/// refuses it with `VersionConflict`. Without folding that conflict through
/// `recover_version` (as the create and bind steps already do) the row ended as
/// `notes_rejected` on EVERY retry and the costume was never bound — a costume
/// created by the apply but permanently stuck one step short.
#[tokio::test]
async fn script_apply_recovers_when_only_the_notes_confirm_crashed() {
    let fixture = ScriptApplyFixture::new();
    // Insert order for one scene + one figure + one piece + one outfit:
    // #1 scene confirm, #2 figure confirm, #3 piece-create confirm, #4
    // outfit-create confirm, #5 OUTFIT-NOTES confirm. Failing #5 is precisely
    // the window: the notes command has already appended.
    fixture.mappings.fail_nth_insert(5);

    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "Marineblau")],
        )],
        ..Default::default()
    };
    let decisions = [create_decision("1. INT. OP")];
    let error = fixture
        .apply(&preview, &decisions)
        .await
        .expect_err("the notes confirm must fail");
    assert!(matches!(error, DomainError::ServiceUnavailable { .. }));

    // The notes DID reach the aggregate, but the mapping never recorded it.
    assert_eq!(fixture.wardrobe.notes.lock().unwrap().len(), 1);
    let outfit_mapping = fixture
        .mappings
        .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
        .await
        .unwrap()
        .expect("outfit mapping row");
    assert_eq!(
        outfit_mapping.aggregate_version,
        version(1),
        "the failed confirm must leave the phase record at create"
    );

    // Retry: the stale notes dispatch is refused, that refusal proves our own
    // earlier append, so the chain must continue to the binding instead of
    // reporting the row as unapplied.
    let second = fixture.apply(&preview, &decisions).await.unwrap();
    assert!(
        second.unapplied_outfits.is_empty(),
        "the retry must finish the chain, got {:?}",
        second.unapplied_outfits
    );
    assert_eq!(
        fixture.wardrobe.created.lock().unwrap().len(),
        1,
        "the retry must not create a second piece"
    );
    assert_eq!(
        fixture.wardrobe.assigned.lock().unwrap().len(),
        1,
        "the outfit must be created on the retry"
    );
    assert_eq!(
        fixture
            .mappings
            .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
            .await
            .unwrap()
            .expect("outfit mapping row")
            .aggregate_version,
        version(2),
        "create + notes, exactly one version per phase (the outfit lives on its own stream)"
    );
}

/// CR-002/D2: an archived target season refuses only the AI **outfit** step.
///
/// Steps 1 and 2 (create the piece, write the extracted description) run before
/// the gate and stay valid: the garment remains in the fundus, visible and
/// correctable, while the mapping row ends as `refused` (`BindingRejected`) and
/// no `OutfitCreated` is appended. The eight manual outfit routes answer 409
/// `season.archived` for the same invariant (issue #533: the archive is the
/// terminal lifecycle state).
#[tokio::test]
async fn script_apply_refuses_the_outfit_step_of_an_archived_season() {
    let mut fixture = ScriptApplyFixture::new();
    fixture.seasons = Arc::new(FakeSeasonRepo::archived());
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "Marineblau")],
        )],
        ..Default::default()
    };
    let decisions = [create_decision("1. INT. OP")];
    let applied = fixture.apply(&preview, &decisions).await.unwrap();

    // The piece step is NOT blocked by the archived season.
    assert_eq!(applied.created_pieces, 1, "the piece entered the fundus");
    assert_eq!(
        fixture.wardrobe.created.lock().unwrap().len(),
        1,
        "the piece must still be created in the fundus"
    );
    assert!(
        fixture.wardrobe.notes.lock().unwrap().is_empty(),
        "the outfit cannot carry notes: it was never created"
    );
    assert_eq!(
        applied.created_outfits, 0,
        "no outfit may be counted in an archived season"
    );
    assert!(
        fixture.wardrobe.assigned.lock().unwrap().is_empty(),
        "no outfit may be created in an archived season"
    );
    assert_eq!(applied.unapplied_outfits.len(), 1);
    assert_eq!(
        applied.unapplied_outfits[0].reason,
        UnappliedOutfitReason::BindingRejected
    );
    // The piece stream is complete: create + notes, exactly one event per phase.
    let mapping = fixture
        .mappings
        .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
        .await
        .unwrap()
        .expect("outfit mapping row");
    assert_eq!(
        mapping.aggregate_version,
        version(0),
        "the refused step never confirmed: the row stays reserved"
    );
}

/// CodeRabbit (PR #744): the outfit recovery loop dispatched every
/// `AddPieceToOutfit` at the SAME stale `current` version, so the second call
/// conflicted, was logged and swallowed — that piece never reached the look —
/// and the mapping then confirmed the stale version, which also lost the notes.
#[tokio::test]
async fn outfit_recovery_adds_every_missing_piece_at_the_advancing_version() {
    let fixture = ScriptApplyFixture::new();
    *fixture.wardrobe.lose_outfit_pieces_once.lock().unwrap() = true;
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            characters: vec![DraftCharacter::from("ANKE")],
            outfits: vec![
                breakdown_core::ai::DraftOutfit {
                    character_ref: None,
                    character_name: "ANKE".to_owned(),
                    name: "OP".to_owned(),
                    notes: Some("Kasack und Hose in OP-Grün".to_owned()),
                    source_quote: "in OP".to_owned(),
                    ..Default::default()
                }
                .with_pieces(&[("OP-Kasack", None), ("OP-Hose", None)]),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    assert!(
        result.unapplied_outfits.is_empty(),
        "{:?}",
        result.unapplied_outfits
    );
    let adds = fixture
        .steps()
        .into_iter()
        .filter(|step| step.starts_with("outfit:add_piece:"))
        .count();
    assert_eq!(
        adds, 2,
        "every missing piece must be re-added on the recovery path"
    );
    // The notes step must still run: the stale version would have dropped it.
    assert_eq!(
        fixture.wardrobe.notes.lock().unwrap().len(),
        1,
        "the recovered version must carry the notes step"
    );
}

/// CR-002/D2: a season lookup **outage** is not a refusal — it fails the apply
/// so the retry re-drives the unfinished rows instead of ending the mapping row
/// permanently.
#[tokio::test]
async fn script_apply_fails_the_apply_when_the_season_lookup_is_an_outage() {
    let fixture = ScriptApplyFixture::new();
    fixture
        .seasons
        .failure
        .lock()
        .unwrap()
        .replace(DomainError::service_unavailable(
            "season projection offline",
        ));
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "Marineblau")],
        )],
        ..Default::default()
    };
    let decisions = [create_decision("1. INT. OP")];
    let error = fixture.apply(&preview, &decisions).await;

    assert!(
        matches!(error, Err(DomainError::ServiceUnavailable { .. })),
        "an outage must fail the apply, got {error:?}"
    );
}

#[tokio::test]
async fn script_apply_reuses_the_piece_id_when_only_the_outfit_create_failed() {
    let fixture = ScriptApplyFixture::new();
    fixture
        .wardrobe
        .fail_assign_with
        .lock()
        .unwrap()
        .replace(DomainError::validation("simulated binding rejection"));
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "Marineblau")],
        )],
        ..Default::default()
    };
    let decisions = [create_decision("1. INT. OP")];
    let first = fixture.apply(&preview, &decisions).await.unwrap();

    assert_eq!(first.created_pieces, 1, "the piece exists");
    assert_eq!(first.created_outfits, 0, "the outfit was refused");
    assert!(fixture.wardrobe.assigned.lock().unwrap().is_empty());
    assert_eq!(first.unapplied_outfits.len(), 1);
    assert_eq!(
        first.unapplied_outfits[0].reason,
        UnappliedOutfitReason::CreateRejected
    );
    // The outfit's mapping row stayed a reservation: the refused step never
    // confirmed a version.
    let mapping = fixture
        .mappings
        .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
        .await
        .unwrap()
        .expect("outfit mapping row");
    assert_eq!(mapping.aggregate_version, version(0));

    // Retry with the binding allowed again: same id, now bound, no second
    // costume.
    let second = fixture.apply(&preview, &decisions).await.unwrap();
    assert!(
        second.unapplied_outfits.is_empty(),
        "{:?}",
        second.unapplied_outfits
    );
    assert_eq!(
        second.created_outfits, 1,
        "the retry creates the outfit the refusal blocked"
    );
    assert_eq!(
        fixture.wardrobe.created.lock().unwrap().len(),
        1,
        "the reserved piece id was reused"
    );
    let assigned = fixture.wardrobe.assigned.lock().unwrap().clone();
    assert_eq!(assigned.len(), 1, "the retry creates the outfit once");
    assert_eq!(
        fixture
            .mappings
            .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
            .await
            .unwrap()
            .unwrap()
            .aggregate_version,
        version(2),
        "create + notes (the outfit is a separate stream)"
    );
}

/// Design D7: the extracted garment description is what the import exists to
/// capture, so it must survive into the domain — and the binding must carry the
/// version the notes step left behind, not the one create returned.
#[tokio::test]
async fn script_apply_writes_the_description_as_notes_and_binds_at_that_version() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &[" BEN "],
            &[("ben", "  ölverschmierter Mechaniker-Overall  ")],
        )],
        ..Default::default()
    };
    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();
    assert!(result.unapplied_outfits.is_empty());

    // Verbatim name form, untouched by the case-insensitive identity match.
    let created = fixture.characters.created.lock().unwrap().clone();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].name, " BEN ");
    assert_eq!(created[0].season_id, fixture.season_id);

    let notes = fixture.wardrobe.notes.lock().unwrap().clone();
    assert_eq!(notes.len(), 1);
    // The planner trims the plan fields; the wording itself is verbatim.
    assert_eq!(notes[0].1, "ölverschmierter Mechaniker-Overall");

    // The piece stream is one event (create): the extracted wording lives on
    // the outfit's notes, and the character binding is the outfit's too.
    let id = fixture.wardrobe.created.lock().unwrap()[0];
    assert_eq!(fixture.wardrobe.version_of(&id), Some(version(1)));
    assert_eq!(
        fixture
            .mappings
            .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
            .await
            .unwrap()
            .unwrap()
            .aggregate_version,
        version(2)
    );
    // Group 4: the figure's row is keyed by its identity, not by the scene row.
    let figure = fixture
        .mappings
        .find(
            fixture.preview_id,
            &character_mapping_ref(&character_identity(" BEN ")),
            mapping_kind::CHARACTER,
            PRIMARY_ORDINAL,
        )
        .await
        .unwrap()
        .expect("figure mapping row keyed by identity");
    assert_eq!(figure.aggregate_id, created[0].id);
}

/// A rejected costume row is not applied, and its scene and figures still are
/// (spec: the reviewer decides each costume row independently).
#[tokio::test]
async fn script_apply_skips_a_rejected_costume_row_without_failing_the_scene() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "Marineblau"), ("Ben", "Silberkette")],
        )],
        ..Default::default()
    };
    let mut decision = create_decision("1. INT. OP");
    decision.outfit_decisions = vec![OutfitDecision {
        ordinal: 0,
        accepted: false,
    }];
    let result = fixture.apply(&preview, &[decision]).await.unwrap();

    assert_eq!(result.applied.len(), 1, "the scene applied");
    assert_eq!(result.created_characters, 1, "the figure applied");
    assert_eq!(result.created_outfits, 1, "only the accepted costume");
    assert_eq!(fixture.wardrobe.notes.lock().unwrap().len(), 1);
    // The rejected row is not recorded as an unapplied failure — the reviewer
    // chose it.
    assert!(result.unapplied_outfits.is_empty());
    // The rejected costume's mapping row was never written, so a later apply that
    // accepts it can still create it.
    assert!(
        fixture
            .mappings
            .find(fixture.preview_id, "1. INT. OP", mapping_kind::OUTFIT, 0)
            .await
            .unwrap()
            .is_none()
    );
}

/// The outfit/piece split: a look extracted from a shorthand carries derived
/// garments, each created with the category its hint resolved to.
#[tokio::test]
async fn script_apply_creates_each_piece_with_its_resolved_category() {
    use breakdown_core::shared::CostumeCategoryId;

    let fixture = ScriptApplyFixture::new();
    let top = CostumeCategoryId::new();
    let bottom = CostumeCategoryId::new();
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            characters: vec![DraftCharacter::from("ANKE")],
            outfits: vec![
                breakdown_core::ai::DraftOutfit {
                    character_ref: None,
                    character_name: "ANKE".to_owned(),
                    name: "OP".to_owned(),
                    notes: None,
                    source_quote: "in OP".to_owned(),
                    ..Default::default()
                }
                .with_pieces(&[
                    ("OP-Kasack", Some("Oberteil")),
                    ("OP-Hose", Some("Unterteil")),
                ]),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let categories = vec![
        breakdown_core::ai::CategoryVocabularyEntry {
            name: "Oberteil".to_owned(),
            id: top,
        },
        breakdown_core::ai::CategoryVocabularyEntry {
            name: "Unterteil".to_owned(),
            id: bottom,
        },
    ];
    let result = fixture
        .apply_with_categories(&preview, &[create_decision("1. INT. OP")], categories)
        .await
        .unwrap();

    assert_eq!(result.created_pieces, 2, "both derived garments created");
    assert_eq!(result.created_outfits, 1, "one look");
    assert_eq!(result.unapplied_outfits.len(), 0);
    let resolved: Vec<_> = fixture.wardrobe.categories.lock().unwrap().clone();
    assert_eq!(
        resolved.iter().map(|(_, id)| *id).collect::<Vec<_>>(),
        vec![Some(top), Some(bottom)],
        "each hint set its own category on its own piece"
    );
    // Row-flat piece ordinals: the two garments of the row are rows 0 and 1.
    for ordinal in [0, 1] {
        assert!(
            fixture
                .mappings
                .find(
                    fixture.preview_id,
                    "1. INT. OP",
                    mapping_kind::PIECE,
                    ordinal
                )
                .await
                .unwrap()
                .is_some(),
            "piece mapping row {ordinal} must exist"
        );
    }
}

/// Two outfits of one row keep distinct piece rows: the piece ordinal is
/// row-flat, so the same garment name on two figures never collapses.
#[tokio::test]
async fn script_apply_numbers_piece_rows_row_flat_across_one_rows_outfits() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            characters: vec![DraftCharacter::from("BEN"), DraftCharacter::from("ANKE")],
            outfits: vec![
                breakdown_core::ai::DraftOutfit {
                    character_ref: None,
                    character_name: "BEN".to_owned(),
                    name: "OP".to_owned(),
                    source_quote: "in OP".to_owned(),
                    ..Default::default()
                }
                .with_pieces(&[("OP-Schuhe", None)]),
                breakdown_core::ai::DraftOutfit {
                    character_ref: None,
                    character_name: "ANKE".to_owned(),
                    name: "OP".to_owned(),
                    source_quote: "in OP".to_owned(),
                    ..Default::default()
                }
                .with_pieces(&[("OP-Schuhe", None)]),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    assert_eq!(result.created_pieces, 2, "two figures, two fundus pieces");
    assert_eq!(result.created_outfits, 2);
    let mut ids = Vec::new();
    for ordinal in [0, 1] {
        let row = fixture
            .mappings
            .find(
                fixture.preview_id,
                "1. INT. OP",
                mapping_kind::PIECE,
                ordinal,
            )
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("piece mapping row {ordinal} must exist"));
        ids.push(row.aggregate_id);
    }
    assert_ne!(
        ids[0], ids[1],
        "the same garment name on two figures stays two pieces"
    );
}

/// An outage is not a per-row outcome: it must fail the whole apply so the job
/// is retried instead of silently leaving rows unwritten.
#[tokio::test]
async fn script_apply_propagates_an_infra_outage_instead_of_reporting_a_row() {
    let fixture = ScriptApplyFixture::new();
    fixture
        .characters
        .fail_with
        .lock()
        .unwrap()
        .replace(DomainError::service_unavailable("event store down"));
    let preview = ScriptContext {
        scenes: vec![row_with_outfit("1. INT. OP", &["BEN"], &[])],
        ..Default::default()
    };
    let error = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .expect_err("an outage must fail the apply");
    assert!(
        matches!(error, DomainError::ServiceUnavailable { .. }),
        "got {error:?}"
    );
    // The reservation survives, so the retry drives the same figure id.
    let figure = fixture
        .mappings
        .find(
            fixture.preview_id,
            &character_mapping_ref("ben"),
            mapping_kind::CHARACTER,
            PRIMARY_ORDINAL,
        )
        .await
        .unwrap()
        .expect("reservation persisted");
    assert!(figure.is_reserved(), "the row must stay a reservation");
    let id = figure.aggregate_id;
    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();
    assert_eq!(result.created_characters, 1);
    assert_eq!(
        fixture.characters.created.lock().unwrap()[0].id,
        id,
        "the retry must land on the reserved id"
    );
}

// ===========================================================================
// Provider contract: the grounding check runs in the extraction worker
// (openspec: ai-import-character-costumes, group 5)
// ===========================================================================

/// A client that answers with costumes of the reviewer's own choosing, so the
/// worker's server-side grounding check can be tested against a *returned*
/// entry rather than only against the pure helper.
#[derive(Clone)]
struct OutfitClient {
    outfits: Vec<breakdown_core::ai::DraftOutfit>,
}

#[async_trait]
impl LlmClient for OutfitClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: String::new(),
                    scene_number: Some(1),
                    characters: vec![breakdown_core::ai::DraftCharacter {
                        name: "RENEE".to_owned(),
                        category: CharacterCategory::default(),
                    }],
                    outfits: self.outfits.clone(),
                    ..Default::default()
                }],
                uncertainties: Vec::new(),
                scenes_detected: 0,
                scenes_extracted: 0,
                scenes_synthesized: 0,
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Task 5.2/5.3: a costume the model was not told about never reaches the
/// reviewer, and the row it came from is recorded as an uncertainty.
#[tokio::test]
async fn extraction_drops_an_ungrounded_costume_and_records_an_uncertainty() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker: ScriptImportWorker<FakeQueue, OutfitClient> = ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue: Arc::clone(&queue),
        client: Arc::new(OutfitClient {
            outfits: vec![
                // Quoted from the block: survives.
                breakdown_core::ai::DraftOutfit {
                    character_ref: None,
                    character_name: "renee".to_owned(),
                    name: "Mechaniker-Overall".to_owned(),
                    notes: Some("Ölverschmierter Overall".to_owned()),
                    source_quote: "ölverschmierten Mechaniker-Overall".to_owned(),
                    ..Default::default()
                },
                // Nowhere in the block: the prompt forbade it, the server checks.
                breakdown_core::ai::DraftOutfit {
                    character_ref: None,
                    character_name: "renee".to_owned(),
                    name: "Seidenkleid".to_owned(),
                    notes: Some("Seidenkleid".to_owned()),
                    source_quote: "in einem langen Seidenkleid aus Seide".to_owned(),
                    ..Default::default()
                },
            ],
        }),
        previews: Arc::clone(&previews) as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Ollama,
        model: "fixture".to_owned(),
        prompt: "fixture".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(&job, "test-worker", "I/T - OP RAUM 2\nRENEE (39) steigt aus dem Auto, trägt einen leicht ölverschmierten Mechaniker-Overall.")
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();

    assert_eq!(preview.scenes.len(), 1);
    assert_eq!(
        preview.scenes[0].outfits.len(),
        1,
        "only the grounded costume may survive: {:?}",
        preview.scenes[0].outfits
    );
    assert_eq!(
        preview.scenes[0].outfits[0].notes.as_deref(),
        Some("Ölverschmierter Overall")
    );
    // The dropped one is visible as missing, and does NOT block the apply. The
    // row also carries no TL;DR, which is a SECOND (independent) fact and is
    // reported too since issue #1081 — so the outfit drop is found by field, not
    // by position.
    let uncertainty = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.field == "outfits")
        .expect("the dropped outfit is reported");
    assert_eq!(uncertainty.kind, UncertaintyKind::DroppedRow);
    // The drop belongs to the ONLY scene in this preview, and `scene_index` is a
    // 0-based index into `scenes` — a 1-based value here would address a row that
    // does not exist and show the missing costume on the wrong scene.
    assert_eq!(uncertainty.scene_index, 0);
    assert_eq!(uncertainty.suggested_value.as_deref(), Some("Seidenkleid"));
    assert!(
        uncertainty.note.contains("ungrounded_quote"),
        "the note must carry the stable reason slug: {}",
        uncertainty.note
    );
    assert!(breakdown_core::ai::ensure_script_applyable(&preview, &[]).is_ok());
}

// ── Scene-relation persistence (issue #546 §5.8) ────────────────────────────

/// Pinned worker chain arithmetic: `CreateScene → AssignCharacter×n →
/// AddCostumeBeat×m` hangs exactly ONE event per step, and the mapping rows
/// record the scene-stream version after every confirmed beat — the phase
/// record a crashed apply re-drives from. (The aggregate-side arithmetic is
/// pinned in `test_ai_scene_chain_advances_exactly_one_version_per_step`.)
#[tokio::test]
async fn scene_apply_chain_appends_exactly_one_event_per_step() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN", "RENEE"],
            &[("Ben", "ölverschmierter Overall"), ("Renee", "Kasack")],
        )],
        ..Default::default()
    };
    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    let scene_id = result.applied[0].aggregate_id;
    let steps = fixture.steps();
    let assigns: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.starts_with("scene:assign:"))
        .map(|(index, _)| index)
        .collect();
    let beats: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.starts_with("scene:beat:"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(assigns.len(), 2, "one assign per figure: {steps:?}");
    assert_eq!(beats.len(), 2, "one beat per outfit: {steps:?}");
    assert_eq!(steps[0], "scene:create");
    assert_eq!(
        steps.iter().filter(|s| s.starts_with("character:")).count(),
        2,
        "one created figure per row name"
    );
    // Assigns come strictly before any beat (invariant I1).
    assert!(
        assigns
            .iter()
            .all(|assign| beats.iter().all(|beat| assign < beat)),
        "every AssignCharacter must precede every AddOutfitBeat: {steps:?}"
    );
    assert_eq!(fixture.scene_beats(scene_id).len(), 2);

    // The mapping rows record the phase versions: create = INITIAL(1),
    // assign ben = 2, assign renee = 3, beat ben = 4, beat renee = 5.
    assert_eq!(result.applied[0].version, version(1));
    let ben_beat = fixture.beat_mapping("ben", 0).await.expect("ben beat row");
    assert!(!ben_beat.is_reserved());
    assert_eq!(ben_beat.aggregate_id, scene_id);
    assert_eq!(ben_beat.aggregate_version, version(4));
    let renee_beat = fixture
        .beat_mapping("renee", 0)
        .await
        .expect("renee beat row");
    assert_eq!(renee_beat.aggregate_version, version(5));
    assert_eq!(fixture.scene_version_of(scene_id), version(5));
    assert_eq!(result.created_outfit_beats, 2);
}

/// Re-applying a fully applied preview adds no second beat: the confirmed
/// `scene_costume_beat` rows skip the dispatch entirely.
#[tokio::test]
async fn scene_beat_re_apply_adds_no_second_beat() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            &[("Ben", "ölverschmierter Overall")],
        )],
        ..Default::default()
    };
    let first = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();
    let scene_id = first.applied[0].aggregate_id;
    assert_eq!(first.created_outfit_beats, 1);

    assert_eq!(
        first.planned_character_assignments, 1,
        "the first apply assigned the row's figure"
    );
    let second = fixture.apply(&preview, &[]).await.unwrap();
    assert_eq!(
        second.created_outfit_beats, 0,
        "a re-apply must not add a second beat"
    );
    // `AssignCharacter` is state idempotent: the re-apply succeeds WITHOUT
    // emitting an event, so it must not report a link either. Counting the
    // dispatch instead of the append made a replay look like a full re-write, and
    // the corpus read-back then waited for links that never arrived (CodeRabbit
    // review, PR #1072).
    assert_eq!(
        second.planned_character_assignments, 0,
        "a re-apply must not claim to have re-assigned the figure"
    );
    assert_eq!(
        fixture.scene_beats(scene_id).len(),
        1,
        "the scene must not carry a duplicate beat"
    );
    assert_eq!(
        fixture
            .steps()
            .iter()
            .filter(|step| step.starts_with("scene:beat:"))
            .count(),
        1,
        "only the first apply may dispatch the beat"
    );
    let beat = fixture.beat_mapping("ben", 0).await.unwrap();
    assert!(!beat.is_reserved());
    assert_eq!(beat.aggregate_version, version(3));
}

/// Crash recovery: the confirm of ben's beat fails after the event appended.
/// The retry re-drives exactly the steps above the stored versions — renee's
/// figure lane — and settles ben's beat WITHOUT appending it a second time
/// (the identical-last guard is the aggregate's own fence against the
/// crash-window replay).
#[tokio::test]
async fn scene_beat_crash_between_steps_resumes_at_the_right_phase() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN", "RENEE"],
            &[("Ben", "Overall"), ("Renee", "Kasack")],
        )],
        ..Default::default()
    };
    // Inserts 1–6 are the scene/character/costume confirms of the first two
    // lanes; #7 is the confirm of ben's beat — crash right there.
    fixture.mappings.fail_nth_insert(7);
    let error = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .expect_err("the beat confirm must fail the apply");
    assert!(matches!(error, DomainError::ServiceUnavailable { .. }));

    let scene_id = fixture.scenes.created.lock().unwrap()[0];
    assert_eq!(
        fixture.scene_beats(scene_id).len(),
        1,
        "ben's beat DID append before the confirm crashed"
    );

    fixture
        .apply(&preview, &[])
        .await
        .expect("the retry must converge");

    // Exactly one beat per figure — ben's replayed dispatch was settled by
    // the identical-last guard, renee's lane was re-driven from its mapping.
    let scene_id = fixture.scenes.created.lock().unwrap()[0];
    assert_eq!(fixture.scene_beats(scene_id).len(), 2);
    assert_eq!(
        fixture
            .steps()
            .iter()
            .filter(|step| step.starts_with("scene:beat:"))
            .count(),
        2,
        "the retry must not append ben's beat twice"
    );
    let ben_beat = fixture.beat_mapping("ben", 0).await.unwrap();
    assert!(!ben_beat.is_reserved());
    assert_eq!(ben_beat.aggregate_version, version(4));
    let renee_beat = fixture.beat_mapping("renee", 0).await.unwrap();
    assert!(!renee_beat.is_reserved());
    assert_eq!(renee_beat.aggregate_version, version(5));
    assert_eq!(fixture.scene_version_of(scene_id), version(5));
}

/// The reviewer report distinguishes a costume dropped as ungrounded (never
/// created) from a costume whose scene beat was refused (created, bound, but
/// the scene relation is missing) — the two must never look identical.
#[tokio::test]
async fn a_refused_beat_is_reported_distinctly_from_the_ungrounded_drop() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![row_with_outfit(
            "1. INT. OP",
            &["BEN"],
            // "Ghost" names no figure of the row: dropped at plan time.
            &[("Ben", "Overall"), ("Ghost", "Nebelkulisse")],
        )],
        ..Default::default()
    };
    // Simulate a concurrent manual edit: the beat dispatch is refused.
    *fixture.scenes.fail_beat_with.lock().unwrap() = Some(DomainError::Validation {
        code: &breakdown_core::error_registry::SCENE_CHARACTER_NOT_IN_SCENE,
        reason: "character was removed from the scene".to_owned(),
        usage: None,
    });

    let result = fixture
        .apply(&preview, &[create_decision("1. INT. OP")])
        .await
        .unwrap();

    let refused: Vec<_> = result
        .unapplied_outfits
        .iter()
        .filter(|entry| entry.reason == UnappliedOutfitReason::BeatRejected)
        .collect();
    let dropped: Vec<_> = result
        .unapplied_outfits
        .iter()
        .filter(|entry| entry.reason == UnappliedOutfitReason::CharacterNotPlanned)
        .collect();
    assert_eq!(
        refused.len(),
        1,
        "the grounded costume whose beat was refused must be reported as BeatRejected: {:?}",
        result.unapplied_outfits
    );
    assert_eq!(refused[0].name, "Overall");
    assert_eq!(
        dropped.len(),
        1,
        "the ungrounded costume must stay the plan-time drop"
    );
    assert_eq!(dropped[0].name, "Nebelkulisse");
    // The refused costume itself exists and is bound — only the scene
    // relation is missing, and no beat was appended.
    assert_eq!(fixture.wardrobe.assigned.lock().unwrap().len(), 1);
    assert!(
        fixture
            .scene_beats(fixture.scenes.created.lock().unwrap()[0])
            .is_empty()
    );
    assert_eq!(result.created_outfit_beats, 0);
}

// ===========================================================================
// Script apply — episode groups (issue #581)
// ===========================================================================

/// A draft row carrying episode metadata, as the `Ep.:` scan produces it.
fn row_with_episode(draft_ref: &str, episode: DraftEpisode) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        scene_number: Some(1),
        episode: Some(episode),
        ..Default::default()
    }
}

fn create_group(ref_name: &str, number: i32) -> EpisodeGroupPlan {
    EpisodeGroupPlan {
        episode_ref: ref_name.to_owned(),
        target: EpisodeTarget::Create {
            number,
            name: Some(format!("Episode {number}")),
        },
    }
}

#[tokio::test]
async fn script_apply_scene_lands_in_the_created_episode() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_episode(
            "1. INT. OP",
            DraftEpisode {
                number: Some(3),
                title: None,
            },
        )],
        ..Default::default()
    };
    fixture
        .apply_with_groups(
            &preview,
            &[create_decision("1. INT. OP")],
            vec![create_group("ep:3", 3)],
        )
        .await
        .expect("apply");
    let episode_id = fixture.episodes.created.lock().unwrap()[0].id;
    // The row's scene was created in the episode the apply created. The
    // guards are scoped so no std Mutex lock is held across the mapping
    // `await` below (`await_holding_lock`).
    let (scene_count, scene_episode_id) = {
        let created_scenes = fixture.scenes.created_commands.lock().unwrap();
        (created_scenes.len(), created_scenes[0].episode_id)
    };
    assert_eq!(scene_count, 1);
    assert_eq!(
        scene_episode_id,
        breakdown_core::shared::EpisodeId::from_uuid(episode_id)
    );
    // The episode create happened BEFORE the scene create.
    let steps = fixture.steps();
    let episode_step = steps
        .iter()
        .position(|step| step.starts_with("episode:create"))
        .unwrap_or_else(|| panic!("journal: {steps:?}"));
    let scene_step = steps
        .iter()
        .position(|step| step.contains("scene:create"))
        .unwrap_or_else(|| panic!("journal: {steps:?}"));
    assert!(episode_step < scene_step, "journal: {steps:?}");
    // The episode mapping row is confirmed (version > 0), not a reservation.
    let mapping = fixture
        .mappings
        .find(
            fixture.preview_id,
            "ep:3",
            mapping_kind::EPISODE,
            PRIMARY_ORDINAL,
        )
        .await
        .unwrap()
        .expect("episode mapping row");
    assert_eq!(mapping.aggregate_id, episode_id);
    assert!(!mapping.is_reserved());
}

#[tokio::test]
async fn script_apply_two_rows_of_one_group_create_one_episode() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![
            row_with_episode(
                "1. INT. OP",
                DraftEpisode {
                    number: Some(3),
                    title: None,
                },
            ),
            row_with_episode(
                "2. INT. OP",
                DraftEpisode {
                    number: Some(3),
                    title: None,
                },
            ),
        ],
        ..Default::default()
    };
    let result = fixture
        .apply_with_groups(
            &preview,
            &[create_decision("1. INT. OP"), create_decision("2. INT. OP")],
            vec![create_group("ep:3", 3)],
        )
        .await
        .expect("apply");
    assert_eq!(result.applied.len(), 2);
    assert_eq!(result.created_episodes, 1);
    assert_eq!(fixture.episodes.created.lock().unwrap().len(), 1);
    // Both scenes were created (in distinct streams).
    assert_eq!(fixture.scenes.created.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn script_apply_retry_does_not_recreate_the_episode() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_episode(
            "1. INT. OP",
            DraftEpisode {
                number: Some(3),
                title: None,
            },
        )],
        ..Default::default()
    };
    let decisions = vec![create_decision("1. INT. OP")];
    let groups = vec![create_group("ep:3", 3)];
    let first = fixture
        .apply_with_groups(&preview, &decisions, groups.clone())
        .await
        .expect("first apply");
    assert_eq!(first.created_episodes, 1);
    // Retry: the confirmed episode mapping short-circuits, the scene mapping
    // too — nothing is re-created.
    let second = fixture
        .apply_with_groups(&preview, &[], groups)
        .await
        .expect("retry");
    assert_eq!(second.created_episodes, 0);
    assert_eq!(fixture.episodes.created.lock().unwrap().len(), 1);
    assert_eq!(fixture.scenes.created.lock().unwrap().len(), 1);
    // (issue #763 review) The retry hit a confirmed scene mapping, so the row
    // still sits where the FIRST apply put it — contributing NO entry is the
    // only attribution that cannot be wrong (the persisted summary is merged,
    // so the first apply's entry survives).
    assert!(
        second.applied_episodes.is_empty(),
        "a confirmed row must not be re-attributed to the retry's target: {:?}",
        second.applied_episodes
    );
}

/// Issue #763 review: a reapply whose `Create` target changed keeps the episode
/// the FIRST apply created (the mapping wins), so the plan's new number/title
/// must not label the summary — the persisted episode would contradict it.
#[tokio::test]
async fn script_apply_changed_create_target_is_not_relabelled() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_episode(
            "1. INT. OP",
            DraftEpisode {
                number: Some(3),
                title: None,
            },
        )],
        ..Default::default()
    };
    let first = fixture
        .apply_with_groups(
            &preview,
            &[create_decision("1. INT. OP")],
            vec![create_group("ep:3", 3)],
        )
        .await
        .expect("first apply");
    // The first apply created the episode from the plan, so it may label it.
    assert_eq!(first.applied_episodes.len(), 1);
    assert_eq!(first.applied_episodes[0].number, Some(3));
    assert_eq!(first.applied_episodes[0].name.as_deref(), Some("Episode 3"));

    // Reapply the same group with a CHANGED create target (a reviewer editing
    // the group). The mapping keeps episode 3; the summary must not claim 4.
    let second = fixture
        .apply_with_groups(&preview, &[], vec![create_group("ep:3", 4)])
        .await
        .expect("reapply");
    assert_eq!(second.created_episodes, 0);
    assert_eq!(fixture.episodes.created.lock().unwrap().len(), 1);
    assert!(
        second.applied_episodes.is_empty(),
        "a reapply that only re-confirmed mappings contributes no entry: {:?}",
        second.applied_episodes
    );
}

/// Issue #763 review (CodeRabbit): a reserved scene whose stream ALREADY holds
/// the append (the issue #182 crash window: the command appended, the mapping
/// write rolled back) is *recovered* by the next apply, not created by it. The
/// recovered row must not be counted again — the scene sits where the earlier
/// attempt put it.
#[tokio::test]
async fn script_apply_recovered_scene_row_is_not_counted() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let first = fixture
        .apply_with_groups(&preview, &[create_decision("1. INT. OP")], Vec::new())
        .await
        .expect("first apply");
    assert_eq!(first.applied_episodes.len(), 1);
    let scene_id = first.applied[0].aggregate_id;

    // Reproduce the crash window: the scene stream exists (the fake `create`
    // rejects a second append on it with `VersionConflict`), but the mapping row
    // is gone, so the retry re-derives the same id and recovers the stream.
    fixture.mappings.remove(fixture.preview_id, "1. INT. OP");

    let retry = fixture
        .apply_with_groups(&preview, &[create_decision("1. INT. OP")], Vec::new())
        .await
        .expect("recovered retry");
    assert_eq!(
        retry.applied[0].aggregate_id, scene_id,
        "the retry must converge on the already-appended scene"
    );
    assert!(
        retry.applied_episodes.is_empty(),
        "a recovered append belongs to the earlier attempt and must not be counted: {:?}",
        retry.applied_episodes
    );
}

/// Issue #763 review (CodeRabbit): the retry's target must not be recorded even
/// when the API edge resolved it — a confirmed row still belongs to the episode
/// the first apply put it in, not to the existing episode this retry names.
#[tokio::test]
async fn script_apply_retry_never_attributes_a_confirmed_row_to_another_episode() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    // First apply into episode A (the fixture's target), edge-resolved.
    let episode_a = fixture.episode_id;
    let first = fixture
        .apply_with_known_episodes(
            &preview,
            &[create_decision("1. INT. OP")],
            Vec::new(),
            vec![super::AppliedEpisodeIdentity {
                id: episode_a,
                number: 10,
                name: Some("Episode A".to_owned()),
            }],
        )
        .await
        .expect("first apply");
    assert_eq!(first.applied_episodes.len(), 1);
    assert_eq!(first.applied_episodes[0].id, episode_a.0);
    assert_eq!(first.applied_episodes[0].number, Some(10));

    // Retry that names a DIFFERENT existing episode B, resolvable at the edge.
    // The scene mapping is confirmed, so the retry dispatches nothing.
    let episode_b = breakdown_core::shared::EpisodeId::new();
    let second = fixture
        .apply_with_known_episodes(
            &preview,
            &[],
            Vec::new(),
            vec![super::AppliedEpisodeIdentity {
                id: episode_b,
                number: 20,
                name: Some("Episode B".to_owned()),
            }],
        )
        .await
        .expect("retry");
    assert!(
        second.applied_episodes.is_empty(),
        "the confirmed scene lives in A; the retry must not record B: {:?}",
        second.applied_episodes
    );
}

/// Issue #763 review counterpart: an episode the API edge resolved still labels
/// its entry, including on a reapply — that identity is authoritative for the
/// episode id, not derived from the request's plan.
#[tokio::test]
async fn script_apply_labels_from_the_edge_resolved_episode() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let known = vec![super::AppliedEpisodeIdentity {
        id: fixture.episode_id,
        number: 299,
        name: Some("Erlösung".to_owned()),
    }];
    let result = fixture
        .apply_with_known_episodes(
            &preview,
            &[create_decision("1. INT. OP")],
            Vec::new(),
            known,
        )
        .await
        .expect("apply");
    assert_eq!(result.applied_episodes.len(), 1);
    assert_eq!(result.applied_episodes[0].number, Some(299));
    assert_eq!(result.applied_episodes[0].name.as_deref(), Some("Erlösung"));
    assert_eq!(result.applied_episodes[0].applied_count, 1);
}

#[tokio::test]
async fn script_apply_rows_without_metadata_stay_in_the_picked_episode() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = fixture
        .apply_with_groups(&preview, &[create_decision("1. INT. OP")], Vec::new())
        .await
        .expect("apply");
    assert_eq!(result.created_episodes, 0);
    assert!(fixture.episodes.created.lock().unwrap().is_empty());
    assert_eq!(fixture.scenes.created.lock().unwrap().len(), 1);
}

// ===========================================================================
// Script apply — shooting days (issue #706)
// ===========================================================================

/// A draft row carrying shooting-day metadata, as the deterministic day scan
/// produces it.
fn row_with_day(draft_ref: &str, day: DraftShootingDay) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        scene_number: Some(1),
        shooting_day: Some(day),
        ..Default::default()
    }
}

fn accept_day(day_ref: &str) -> ShootingDayPlan {
    ShootingDayPlan {
        day_ref: day_ref.to_owned(),
        accepted: true,
    }
}

#[tokio::test]
async fn script_apply_creates_the_accepted_day_and_schedules_the_row() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_day(
            "1. INT. OP",
            DraftShootingDay {
                number: Some(1),
                label: Some("Tag 1".into()),
                score: None,
            },
        )],
        ..Default::default()
    };
    let result = fixture
        .apply_with_day_plans(
            &preview,
            &[create_decision("1. INT. OP")],
            Vec::new(),
            vec![accept_day("day:1")],
        )
        .await
        .expect("apply");
    assert_eq!(result.created_days, 1);
    assert_eq!(result.planned_scene_shoots, 1);
    // Exactly one day was created, with the verbatim first-occurrence label.
    let created_days = fixture.shooting_days.created.lock().unwrap().clone();
    assert_eq!(created_days.len(), 1);
    // The scene was linked onto the created day…
    let scheduled = fixture.scenes.scheduled.lock().unwrap().clone();
    assert_eq!(scheduled.len(), 1);
    assert_eq!(scheduled[0].1, created_days[0]);
    // …and the scene_shoot pair was planned.
    let planned = fixture.scene_shoots.planned.lock().unwrap().clone();
    assert_eq!(planned.len(), 1);
}

#[tokio::test]
async fn script_apply_shares_one_day_across_rows_of_the_same_group() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![
            row_with_day(
                "1. INT. OP",
                DraftShootingDay {
                    number: Some(1),
                    label: Some("Tag 1".into()),
                    score: None,
                },
            ),
            row_with_day(
                "2. INT. OP",
                DraftShootingDay {
                    number: Some(1),
                    label: Some("Tag 1".into()),
                    score: None,
                },
            ),
        ],
        ..Default::default()
    };
    let result = fixture
        .apply_with_day_plans(
            &preview,
            &[create_decision("1. INT. OP"), create_decision("2. INT. OP")],
            Vec::new(),
            vec![accept_day("day:1")],
        )
        .await
        .expect("apply");
    // One day per group — the second row reuses the resolved day.
    assert_eq!(result.created_days, 1);
    assert_eq!(result.planned_scene_shoots, 2);
    assert_eq!(fixture.shooting_days.created.lock().unwrap().len(), 1);
    assert_eq!(fixture.scenes.scheduled.lock().unwrap().len(), 2);
}

/// Issue #1061 acceptance criterion 1: the count is REPRODUCIBLE.
///
/// The rows of one day group are applied concurrently (`APPLY_ROW_CONCURRENCY`),
/// so a counter incremented per "row that took the create branch" reported 1, 2 or
/// 3 for the same document depending on scheduling. The counter is the number of
/// day aggregates this apply appended, so repeating the run has to report the
/// same number — one, for one group.
#[tokio::test]
async fn script_apply_reports_one_created_day_per_group_on_every_run() {
    let rows = ["1. INT. OP", "2. INT. OP", "3. INT. OP"];
    for run in 0..6 {
        let fixture = ScriptApplyFixture::new();
        let preview = ScriptContext {
            block_number: None,
            scenes: rows
                .iter()
                .map(|draft_ref| {
                    row_with_day(
                        draft_ref,
                        DraftShootingDay {
                            number: Some(1),
                            label: Some("Tag 1".into()),
                            score: None,
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        let decisions: Vec<ApplyMapping> = rows.iter().map(|row| create_decision(row)).collect();
        let result = fixture
            .apply_with_day_plans(&preview, &decisions, Vec::new(), vec![accept_day("day:1")])
            .await
            .expect("apply");
        assert_eq!(
            result.created_days, 1,
            "run {run}: three concurrent rows of one day group create exactly one day"
        );
        assert_eq!(
            fixture.shooting_days.created.lock().unwrap().len(),
            1,
            "run {run}: the counter agrees with the aggregates that exist"
        );
        assert_eq!(
            result.planned_scene_shoots,
            rows.len() as u32,
            "run {run}: every applied row is planned once"
        );
    }
}

#[tokio::test]
async fn script_apply_leaves_a_rejected_day_group_unscheduled() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_day(
            "1. INT. OP",
            DraftShootingDay {
                number: Some(1),
                label: Some("Tag 1".into()),
                score: None,
            },
        )],
        ..Default::default()
    };
    let result = fixture
        .apply_with_day_plans(
            &preview,
            &[create_decision("1. INT. OP")],
            Vec::new(),
            vec![ShootingDayPlan {
                day_ref: "day:1".into(),
                accepted: false,
            }],
        )
        .await
        .expect("apply");
    assert_eq!(result.created_days, 0);
    assert_eq!(result.planned_scene_shoots, 0);
    assert!(fixture.shooting_days.created.lock().unwrap().is_empty());
    assert!(fixture.scenes.scheduled.lock().unwrap().is_empty());
    // The scene itself still applied.
    assert_eq!(fixture.scenes.created.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn script_apply_day_group_without_a_decision_is_a_registered_conflict() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_day(
            "1. INT. OP",
            DraftShootingDay {
                number: Some(1),
                label: Some("Tag 1".into()),
                score: None,
            },
        )],
        ..Default::default()
    };
    let error = fixture
        .apply_with_day_plans(
            &preview,
            &[create_decision("1. INT. OP")],
            Vec::new(),
            Vec::new(),
        )
        .await
        .expect_err("a referenced day group must not silently apply unscheduled");
    match error {
        DomainError::Conflict { code, .. } => {
            assert_eq!(
                code.code, "ai-import.apply-missing-shooting-day-group",
                "the gate answers its own registered code"
            );
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
}

#[tokio::test]
async fn script_apply_day_is_idempotent_on_re_apply() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        block_number: None,
        scenes: vec![row_with_day(
            "1. INT. OP",
            DraftShootingDay {
                number: Some(1),
                label: Some("Tag 1".into()),
                score: None,
            },
        )],
        ..Default::default()
    };
    let decisions = vec![create_decision("1. INT. OP")];
    let day_plans = vec![accept_day("day:1")];
    let first = fixture
        .apply_with_day_plans(&preview, &decisions, Vec::new(), day_plans.clone())
        .await
        .expect("first apply");
    let second = fixture
        .apply_with_day_plans(&preview, &decisions, Vec::new(), day_plans)
        .await
        .expect("re-apply");
    // Nothing is created or planned twice.
    assert_eq!(second.created_days, 0);
    assert_eq!(second.planned_scene_shoots, 0);
    assert_eq!(first.created_days, 1);
    assert_eq!(fixture.shooting_days.created.lock().unwrap().len(), 1);
    assert_eq!(fixture.scene_shoots.planned.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// Decision Model scoring pass (issue #722): chunk-signal alignment, the
// summary-less synopsis contract, and usage accumulation — driven through
// the real ScriptImportWorker with a scripted LLM and a recording client.
// ---------------------------------------------------------------------------

/// Records every decision request's `state` payload and answers the full
/// rubric with calibrated "yes"/top-score distributions.
#[derive(Clone, Default)]
struct RecordingDecisionClient {
    states: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

#[async_trait::async_trait]
impl DecisionClient for RecordingDecisionClient {
    async fn decide(&self, req: DecisionRequest) -> Result<DecisionCallOutcome, DomainError> {
        self.states.lock().unwrap().push(req.state.clone());
        let mut answers = std::collections::BTreeMap::new();
        for name in req.questions.keys() {
            answers.insert(
                name.clone(),
                DecisionAnswer {
                    noul: Some(0.9),
                    choice: None,
                    score: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
                },
            );
        }
        Ok(DecisionCallOutcome {
            answers,
            usage: LlmCallUsage {
                tokens_in: 11,
                tokens_out: 0,
                cached_tokens_in: 0,
                energy_millijoules: 5,
            },
        })
    }
}

/// Script LLM client for the decision-usage persistence test (CodeRabbit
/// review, PR #1201): chunk `n` yields one scene for BEN with a plausible
/// summary and NO outfit, so Pass 2 has one paid decision request per chunk.
struct TwoChunkGapClient {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl LlmClient for TwoChunkGapClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let scene_number = u32::try_from(call + 1).unwrap_or(1);
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: format!("chunk-{scene_number}"),
                    scene_number: Some(scene_number),
                    mood: Some("I/T".into()),
                    summary: Some("Ben trägt einen Schutzhelm.".to_owned()),
                    characters: vec![DraftCharacter::from("BEN")],
                    outfits: Vec::new(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage {
                tokens_in: 10_000,
                tokens_out: 2_000,
                cached_tokens_in: 0,
                energy_millijoules: 18_000,
            },
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "TwoChunkGapClient only extracts scripts",
        ))
    }
}

fn gap_scoring_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    decision: Arc<super::DecisionPass>,
) -> ScriptImportWorker<FakeQueue, TwoChunkGapClient> {
    ScriptImportWorker {
        chunks: None,
        queue,
        client: Arc::new(TwoChunkGapClient {
            calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: Some(super::DecisionResolution::Available(decision)),
        vision: None,
    }
}

/// Answers every decision request like [`RecordingDecisionClient`], and flips
/// the fake queue's ownership read into a failure on the FIRST Pass-2 continuity
/// request (CodeRabbit review, PR #1201): that paid request returns, and the
/// NEXT gap's pre-call guard is the one that fails.
#[derive(Clone)]
struct FailOwnershipReadAfterFirstContinuity {
    queue_state: Arc<Mutex<FakeQueueState>>,
}

#[async_trait::async_trait]
impl DecisionClient for FailOwnershipReadAfterFirstContinuity {
    async fn decide(&self, req: DecisionRequest) -> Result<DecisionCallOutcome, DomainError> {
        let is_continuity = req.questions.contains_key(question_keys::OUTFIT_CONTINUITY);
        let mut answers = std::collections::BTreeMap::new();
        for name in req.questions.keys() {
            answers.insert(
                name.clone(),
                DecisionAnswer {
                    noul: Some(0.9),
                    choice: None,
                    score: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
                },
            );
        }
        if is_continuity {
            self.queue_state.lock().unwrap().fail_claim_read = true;
        }
        Ok(DecisionCallOutcome {
            answers,
            usage: LlmCallUsage {
                tokens_in: 11,
                tokens_out: 0,
                cached_tokens_in: 0,
                energy_millijoules: 5,
            },
        })
    }
}

/// CodeRabbit review, PR #1201: the failed ownership read propagates, but the
/// Decision-Model calls the attempt already paid for (both Pass-1 chunk scoring
/// and the successful Pass-2 requests) are recorded on the ledger with the
/// Decision component before it does. A SECOND failed attempt records only its
/// own calls (never the seeded prior entries again), and the successful retry
/// seeds its decision accumulator from every recorded entry and prices them with
/// the Decision Model's own rate card — never as extraction usage.
#[tokio::test]
async fn a_failed_ownership_read_records_its_decision_usage_and_the_retry_restores_it() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let decision = Arc::new(super::DecisionPass {
        client: Arc::new(FailOwnershipReadAfterFirstContinuity {
            queue_state: Arc::clone(&queue.state),
        }),
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
    });
    let worker = gap_scoring_worker(Arc::clone(&queue), Arc::clone(&previews), decision);
    let job = script_job(AiImportJobId::new());
    let script = "1. INT. WERKSTATT - TAG\nBen trägt einen Schutzhelm.\n\n2. INT. GARAGE - TAG\nBen repariert das Auto.";

    let error = worker
        .process_text(&job, "test-worker", script)
        .await
        .expect_err("a failed ownership read fails the attempt retryably");
    assert!(
        matches!(error, DomainError::ServiceUnavailable { .. }),
        "the read error keeps its own classification: {error:?}"
    );

    // The attempt paid for 2 chunk-scoring calls + 1 continuity request before
    // the next gap's ownership read failed: every one of them is on the ledger,
    // attributed to the Decision Model with the Decision component.
    let recorded = {
        let state = queue.state.lock().unwrap();
        state
            .appended_calls
            .iter()
            .filter(|call| call.component == breakdown_core::ai::BilledComponent::Decision)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        recorded.len(),
        3,
        "two Pass-1 scoring requests and the one paid Pass-2 request that succeeded"
    );
    for call in &recorded {
        assert_eq!(call.provider, LlmProvider::Neuralwatt);
        assert_eq!(call.model, "clef-flash");
        assert_eq!(call.usage.tokens_in, 11);
        assert_eq!(call.usage.energy_millijoules, 5);
    }

    // A SECOND failed attempt must persist ONLY its own three calls: the three
    // entries attempt 1 recorded are seeded into the accumulator for telemetry,
    // and re-writing the accumulator would append them again under a fresh key
    // (CodeRabbit review, PR #1201 round 3).
    queue.state.lock().unwrap().fail_claim_read = false;
    let second_decision = Arc::new(super::DecisionPass {
        client: Arc::new(FailOwnershipReadAfterFirstContinuity {
            queue_state: Arc::clone(&queue.state),
        }),
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
    });
    let second = gap_scoring_worker(Arc::clone(&queue), Arc::clone(&previews), second_decision);
    second
        .process_text(&job, "test-worker", script)
        .await
        .expect_err("the second attempt fails on its own failed ownership read");
    let after_two_failures = queue
        .state
        .lock()
        .unwrap()
        .appended_calls
        .iter()
        .filter(|call| call.component == breakdown_core::ai::BilledComponent::Decision)
        .count();
    assert_eq!(
        after_two_failures, 6,
        "two failed attempts, three Decision-Model calls each — the second attempt must not \
         re-record attempt 1's three"
    );

    // The retry runs with the ownership read healthy again and its own
    // recording decision client.
    queue.state.lock().unwrap().fail_claim_read = false;
    let recorder = RecordingDecisionClient::default();
    let retry_decision = Arc::new(super::DecisionPass {
        client: Arc::new(recorder.clone()),
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
    });
    let retry = gap_scoring_worker(Arc::clone(&queue), Arc::clone(&previews), retry_decision);
    retry
        .process_text(&job, "test-worker", script)
        .await
        .expect("the retry completes once the ownership read recovers");
    let fresh_calls = recorder.states.lock().unwrap().len() as u64;
    assert!(fresh_calls > 0, "the retry made its own decision calls");

    let state = queue.state.lock().unwrap();
    let telemetry = state.telemetry.first().expect("telemetry recorded");
    let decision_component = telemetry
        .cost
        .as_ref()
        .and_then(|cost| cost.decision.as_ref())
        .expect("the decision component is recorded");
    assert_eq!(
        decision_component.tokens_in,
        (6 + fresh_calls) * 11,
        "the retry's decision component carries the 6 recorded calls AND its own {fresh_calls}"
    );
    assert_eq!(decision_component.energy_millijoules, (6 + fresh_calls) * 5);
    assert_eq!(
        telemetry.tokens_in, 60_000,
        "the extraction component seeds only Extraction-component entries: the six chunk requests \
         of the three attempts (10 000 tokens each), none of the 6 Decision entries' 66"
    );
}

/// Two scripted calls: the FIRST chunk's scene carries a meta summary
/// (the #668 guard rewrites it to `null`) and an ungrounded costume (the
/// grounding check drops it); the SECOND chunk's scene is clean.
#[derive(Clone, Default)]
struct TwoChunkScoringLlmClient;

#[async_trait::async_trait]
impl LlmClient for TwoChunkScoringLlmClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        // Call order is the chunk order: extract_scenes yields exactly two
        // chunks for the two-heading fixture below. This client is only used
        // by the two-chunk test.
        thread_local! {
            static CALL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        let call = CALL.with(std::cell::Cell::get);
        CALL.with(|c| c.set(call + 1));
        let scene = if call == 0 {
            DraftScene {
                draft_ref: "chunk-1".to_owned(),
                scene_number: Some(1),
                mood: Some("I/T".into()),
                // Meta summary: `sanitize_meta_summary` rewrites it to null
                // and the synopsis score must degrade to the honest 0.0.
                summary: Some("Outline-style block with heading and day marker only.".to_owned()),
                characters: vec![DraftCharacter::from("BEN")],
                outfits: vec![DraftOutfit {
                    character_ref: None,
                    character_name: "BEN".to_owned(),
                    name: "Schutzhelm".to_owned(),
                    notes: Some("Schutzhelm".to_owned()),
                    // Never in the chunk text → dropped as ungrounded.
                    source_quote: "NICHT IM TEXT".to_owned(),
                    ..Default::default()
                }],
                ..Default::default()
            }
        } else {
            DraftScene {
                draft_ref: "chunk-2".to_owned(),
                scene_number: Some(2),
                mood: Some("I/T".into()),
                summary: Some("Ben repariert das Auto.".to_owned()),
                characters: vec![DraftCharacter::from("BEN")],
                outfits: Vec::new(),
                ..Default::default()
            }
        };
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![scene],
                uncertainties: Vec::new(),
                scenes_detected: 0,
                scenes_extracted: 0,
                scenes_synthesized: 0,
            },
            LlmCallUsage::default(),
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "TwoChunkScoringLlmClient only extracts scripts",
        ))
    }
}

fn scoring_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    decision: Arc<super::DecisionPass>,
) -> ScriptImportWorker<FakeQueue, TwoChunkScoringLlmClient> {
    ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue,
        client: Arc::new(TwoChunkScoringLlmClient),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: Some(super::DecisionResolution::Available(decision)),
        vision: None,
    }
}

#[tokio::test]
async fn scoring_receives_chunk_local_grounding_signals_and_honors_the_summary_contract() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let recorder = RecordingDecisionClient::default();
    let decision = Arc::new(super::DecisionPass {
        client: Arc::new(recorder.clone()),
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
    });
    let worker = scoring_worker(Arc::clone(&queue), Arc::clone(&previews), decision);
    let job = script_job(AiImportJobId::new());
    // Two INT./EXT. headings → exactly two chunks, one scene each.
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen trägt einen Schutzhelm.\n\n2. INT. GARAGE - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let states: Vec<serde_json::Value> = recorder
        .states
        .lock()
        .unwrap()
        .clone()
        .into_iter()
        .filter(|state| state["kind"] == "script_chunk")
        .collect();
    assert_eq!(
        states.len(),
        2,
        "one single-pass decision request per chunk"
    );
    // Chunk 1's scene was scored with ITS OWN signals: the ungrounded
    // costume drop is visible and the summary is the REWRITTEN (null) one.
    let chunk1_scene = &states[0]["scenes"][0];
    assert_eq!(chunk1_scene["grounding"]["dropped_outfits"], 1);
    assert_eq!(chunk1_scene["grounding"]["scene_number_match"], true);
    assert!(chunk1_scene["summary"].is_null());
    // Chunk 2's scene must NOT inherit chunk 1's signals (the job-wide
    // vectors would have leaked dropped=1 and the sanitized flag here).
    let chunk2_scene = &states[1]["scenes"][0];
    assert_eq!(chunk2_scene["grounding"]["dropped_outfits"], 0);
    assert_eq!(chunk2_scene["summary"], "Ben repariert das Auto.");

    // Preview contract: the sanitized chunk-1 scene carries the honest 0.0;
    // the clean chunk-2 scene carries a computed score (NOT the None that a
    // summary-less row would get).
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 2);
    assert_eq!(preview.scenes[0].summary, None, "#668 guard rewrote it");
    assert_eq!(preview.scenes[0].synopsis_score, Some(0.0));
    assert!(preview.scenes[0].scene_score.is_some());
    assert_eq!(
        preview.scenes[1].summary.as_deref(),
        Some("Ben repariert das Auto.")
    );
    let synopsis = preview.scenes[1].synopsis_score.unwrap();
    assert!((synopsis - (0.9_f32 * 0.9 * (0.5 + 0.5))).abs() < 1e-5);
    assert!(
        preview.scenes[1]
            .scoring
            .as_ref()
            .unwrap()
            .sub_scores
            .contains_key(question_keys::CHARACTERS_COMPLETE)
    );

    // Decision usage accumulates into the job's DECISION component, never into
    // the extraction counters (issue #768): two chunk requests (11 input tokens
    // / 5 mJ each) plus one Pass-2 continuity request per wardrobe gap the
    // merged preview still carries. The extraction client reports a default
    // (zero) usage, so the extraction component is exactly 0 here — which is
    // what makes the split visible at all.
    let continuity_calls = {
        let all = recorder.states.lock().unwrap();
        all.iter()
            .filter(|state| state["kind"] == "outfit_continuity")
            .count()
    };
    let state = queue.state.lock().unwrap();
    let telemetry = state.telemetry.first().expect("telemetry recorded");
    assert_eq!(telemetry.tokens_in, 0, "extraction component only");
    assert_eq!(telemetry.energy_millijoules, 0);
    let decision_component = telemetry
        .cost
        .as_ref()
        .and_then(|cost| cost.decision.as_ref())
        .expect("the decision component records the scoring usage");
    assert_eq!(
        decision_component.tokens_in,
        22 + (continuity_calls as u64) * 11
    );
    assert_eq!(
        decision_component.energy_millijoules,
        10 + (continuity_calls as u64) * 5
    );

    // Issue #767: the rubric names the Decision Model that produced the stars,
    // so a client can say WHICH model scored the row instead of only showing
    // five glyphs.
    let rubric = preview.scenes[1]
        .scoring
        .as_ref()
        .expect("a scored row carries its rubric");
    assert_eq!(rubric.decision_provider, Some(LlmProvider::Neuralwatt));
    assert_eq!(rubric.decision_model.as_deref(), Some("clef-flash"));
    assert!(!rubric.scoring_failed);

    // … and the job-level outcome records that the configured pass RAN with
    // that same pair — the answer to "did my configuration reach the worker?"
    // that a star-less preview could never give (issue #767).
    let decision = telemetry
        .decision
        .as_ref()
        .expect("a configured Decision Model records its outcome");
    assert_eq!(decision.outcome, breakdown_core::ai::DecisionOutcome::Ran);
    assert_eq!(decision.provider, Some(LlmProvider::Neuralwatt));
    assert_eq!(decision.model.as_deref(), Some("clef-flash"));
    assert_eq!(decision.failed_rows, 0);
}

// ===========================================================================
// Decision telemetry (issue #767): the silent-degradation paths
// ===========================================================================

/// A permanently failing decision endpoint: the bounded quick retry gives up,
/// the unit's rows degrade to `None`, and the rubric keeps the honest
/// `scoring_failed` flag. This is the third of #767's four silent paths — the
/// one that used to reach the user as nothing but empty space.
struct FailingDecisionClient;

#[async_trait::async_trait]
impl DecisionClient for FailingDecisionClient {
    async fn decide(&self, _req: DecisionRequest) -> Result<DecisionCallOutcome, DomainError> {
        Err(DomainError::ServiceUnavailable {
            code: &breakdown_core::error_registry::AI_IMPORT_DISABLED,
            reason: "decision endpoint down".into(),
            retry_after: None,
            usage: None,
        })
    }
}

/// A credential vault that refuses every read — the production failure
/// (credential fetch) that used to disable the scoring pass behind an invisible
/// `warn`, leaving no trace on the job (issue #767).
struct UnreadableCredentialVault;

#[async_trait::async_trait]
impl breakdown_core::settings::CredentialVault for UnreadableCredentialVault {
    async fn store(
        &self,
        _settings_id: uuid::Uuid,
        _provider: &str,
        _secret: breakdown_core::settings::SecretValue,
    ) -> Result<breakdown_core::settings::VaultBinding, DomainError> {
        Err(DomainError::validation(
            "vault is read-only in this fixture",
        ))
    }

    async fn fetch(
        &self,
        _settings_id: uuid::Uuid,
        _vault_key_id: &str,
    ) -> Result<breakdown_core::settings::SecretValue, DomainError> {
        Err(DomainError::ServiceUnavailable {
            code: &breakdown_core::error_registry::AI_IMPORT_DISABLED,
            reason: "vault unavailable".into(),
            retry_after: None,
            usage: None,
        })
    }

    async fn destroy(
        &self,
        _settings_id: uuid::Uuid,
        _vault_key_id: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn check(&self) -> Result<(), DomainError> {
        Ok(())
    }
}

/// A resolved worker config whose decision slot the caller chooses.
fn worker_decision_config(
    decision: Option<crate::queries::ai_config::AiWorkerDecisionConfig>,
) -> crate::queries::ai_config::AiWorkerConfig {
    crate::queries::ai_config::AiWorkerConfig {
        config_id: uuid::Uuid::now_v7(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: Some("fixture prompt".to_owned()),
        vault_key_id: format!("settings-{}", uuid::Uuid::now_v7()),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        decision,
        zdr_attested: false,
        vision: None,
    }
}

/// Criterion 5 of issue #767: a decision client that could not be built (the
/// credential/transport failure) must leave the job SUCCEEDING with honestly
/// `None` scores — and must record `client_unavailable`, which is what makes
/// the degradation visible after the fact.
#[tokio::test]
async fn unbuilt_decision_client_keeps_the_job_green_and_records_client_unavailable() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let recorder = RecordingDecisionClient::default();
    let mut worker = scoring_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::new(super::DecisionPass {
            client: Arc::new(recorder.clone()),
            provider: LlmProvider::Neuralwatt,
            model: "clef-flash".to_owned(),
        }),
    );
    // Exactly what the worker loop hands over when the build failed: the reason
    // survives, the pass does not.
    worker.decision = Some(super::DecisionResolution::Unavailable {
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
    });

    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen trägt einen Schutzhelm.\n\n2. INT. GARAGE - TAG\nBen repariert das Auto.",
        )
        .await
        .expect("a scoring outage must never fail the job");

    // No request was issued at all — therefore no score could be invented.
    assert!(
        recorder.states.lock().unwrap().is_empty(),
        "an unbuilt client must not issue a decision request"
    );
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 2);
    for scene in &preview.scenes {
        assert_eq!(scene.scene_score, None);
        assert_eq!(scene.synopsis_score, None);
        assert_eq!(scene.scoring, None, "no request, no rubric");
    }

    let state = queue.state.lock().unwrap();
    assert_eq!(state.succeeded, vec![job.id], "the job still succeeded");
    let decision = state.telemetry[0]
        .decision
        .as_ref()
        .expect("the job records WHY it ran without scoring");
    assert_eq!(
        decision.outcome,
        breakdown_core::ai::DecisionOutcome::ClientUnavailable
    );
    // The resolved triple is named even though it produced nothing: that is the
    // difference between "your config never arrived" and "your config arrived
    // but the credential failed".
    assert_eq!(decision.provider, Some(LlmProvider::Neuralwatt));
    assert_eq!(decision.model.as_deref(), Some("clef-flash"));
    assert_eq!(decision.failed_rows, 0);
}

/// The first of #767's silent paths: NO decision config at all. The job runs
/// (unchanged behaviour) but now records `skipped_no_config`, so "did my
/// configuration reach the worker?" is answerable from the job view.
#[tokio::test]
async fn job_without_a_decision_config_records_skipped_no_config() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker(Arc::clone(&queue), Arc::clone(&previews), 4);
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. KITCHEN - DAY\nA\n2. EXT. PARK - NIGHT\nB",
        )
        .await
        .unwrap();

    let state = queue.state.lock().unwrap();
    let decision = state.telemetry[0]
        .decision
        .as_ref()
        .expect("an unconfigured job records the absence");
    assert_eq!(
        decision.outcome,
        breakdown_core::ai::DecisionOutcome::SkippedNoConfig
    );
    assert_eq!(decision.provider, None);
    assert_eq!(decision.model, None);
    assert_eq!(decision.failed_rows, 0);
}

/// The third of #767's silent paths: the scoring call itself failed after the
/// quick retry. Each row keeps its honest `scoring_failed` rubric AND the job
/// counts how many rows it left unscored.
#[tokio::test]
async fn failed_scoring_request_counts_its_rows_and_records_scoring_failed() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = scoring_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::new(super::DecisionPass {
            client: Arc::new(FailingDecisionClient),
            provider: LlmProvider::Neuralwatt,
            model: "clef-flash".to_owned(),
        }),
    );
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen trägt einen Schutzhelm.\n\n2. INT. GARAGE - TAG\nBen repariert das Auto.",
        )
        .await
        .expect("a scoring outage must never fail the job");

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 2);
    for scene in &preview.scenes {
        assert_eq!(scene.scene_score, None, "never fabricate a score");
        assert_eq!(scene.synopsis_score, None);
        let rubric = scene.scoring.as_ref().expect("the failed unit is marked");
        assert!(rubric.scoring_failed);
        assert_eq!(rubric.decision_provider, Some(LlmProvider::Neuralwatt));
        assert_eq!(rubric.decision_model.as_deref(), Some("clef-flash"));
    }

    let state = queue.state.lock().unwrap();
    assert_eq!(state.succeeded, vec![job.id]);
    let decision = state.telemetry[0].decision.as_ref().expect("recorded");
    assert_eq!(
        decision.outcome,
        breakdown_core::ai::DecisionOutcome::ScoringFailed
    );
    assert_eq!(
        decision.failed_rows, 2,
        "one unscored row per failed chunk request"
    );
}

/// The credential half of the `client_unavailable` path (#767): the worker loop
/// resolves a configured triple, the vault read fails, and the resolution
/// states WHY instead of collapsing into the `None` a missing config produces.
#[tokio::test]
async fn unreadable_decision_credential_resolves_to_unavailable() {
    let config = worker_decision_config(Some(crate::queries::ai_config::AiWorkerDecisionConfig {
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
        vault_key_id: format!("settings-{}", uuid::Uuid::now_v7()),
    }));
    let resolution = super::worker_loop::resolve_decision(
        &UnreadableCredentialVault,
        &config,
        AiImportJobId::new(),
        std::time::Duration::from_secs(1),
    )
    .await
    .expect("a configured Decision Model resolves, it is never silently dropped");
    match resolution {
        super::DecisionResolution::Unavailable { provider, model } => {
            assert_eq!(provider, LlmProvider::Neuralwatt);
            assert_eq!(model, "clef-flash");
        }
        super::DecisionResolution::Available(_) => {
            panic!("the vault refused the credential, so no client may exist")
        }
    }
}

/// An unconfigured user resolves to nothing — and never reads a credential.
#[tokio::test]
async fn resolve_decision_without_a_config_resolves_to_nothing() {
    let config = worker_decision_config(None);
    assert!(
        super::worker_loop::resolve_decision(
            &UnreadableCredentialVault,
            &config,
            AiImportJobId::new(),
            std::time::Duration::from_secs(1),
        )
        .await
        .is_none(),
        "no configuration means no pass (the failure vault would have errored otherwise)"
    );
}

/// A schedule LLM client whose single row carries NO day label — the shape
/// that makes the schedule scoring pass have nothing to score.
#[derive(Clone, Default)]
struct UnlabelledScheduleClient;

#[async_trait]
impl LlmClient for UnlabelledScheduleClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "UnlabelledScheduleClient only extracts schedules",
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Ok(LlmCallOutcome::new(
            ShootingSchedule {
                block_id: None,
                rows: vec![ShootingScheduleRow {
                    row_ref: "row-0".to_owned(),
                    scene_number: Some(1),
                    episode_number: None,
                    // No day label: nothing for the schedule pass to score.
                    shooting_day_label: None,
                    date: None,
                    location: None,
                    order: None,
                    shooting_day_score: None,
                    shot_suffix: None,
                    cast_refs: Vec::new(),
                }],
                cast_legend: BTreeMap::default(),
            },
            LlmCallUsage::default(),
        ))
    }
}

/// A native CSV schedule is parsed by the production tool, so a configured
/// Decision Model must NOT be reported as having run: no scoring request is
/// issued for those rows at all (issue #767 review).
#[tokio::test]
async fn a_native_csv_schedule_records_skipped_not_applicable_even_with_a_configured_decision_model()
 {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let recorder = RecordingDecisionClient::default();
    let mut worker = schedule_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::new(RecordingScheduleClient::default()),
    );
    worker.decision = Some(super::DecisionResolution::Available(Arc::new(
        super::DecisionPass {
            client: Arc::new(recorder.clone()),
            provider: LlmProvider::Neuralwatt,
            model: "clef-flash".to_owned(),
        },
    )));
    let job = schedule_job(SourceFormat::Csv);

    worker
        .process(
            &job,
            "test-worker",
            b"scene_number,shooting_day_label\n1,T1\n".as_slice(),
        )
        .await
        .expect("the native CSV path never scores");

    assert!(
        recorder.states.lock().unwrap().is_empty(),
        "a CSV schedule must never issue a decision request"
    );
    let state = queue.state.lock().unwrap();
    let decision = state.telemetry[0]
        .decision
        .as_ref()
        .expect("every completed job records its decision outcome");
    assert_eq!(
        decision.outcome,
        breakdown_core::ai::DecisionOutcome::SkippedNotApplicable,
        "no model produced those rows, so the pass must not claim it ran"
    );
    assert_eq!(decision.provider, None);
    assert_eq!(decision.model, None);
    assert_eq!(decision.failed_rows, 0);
}

/// The schedule pass answered NOTHING and no row had an assignment to score:
/// the failure must still be recorded (issue #767 review — the outcome used to
/// be derived from the row count alone, so this job claimed `ran`).
#[tokio::test]
async fn a_failed_schedule_scoring_request_without_labelled_rows_records_scoring_failed() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let mut worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::new(UnlabelledScheduleClient),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        // CodeRabbit review, PR #967: the flat branch's prompt (unused here).
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    worker.decision = Some(super::DecisionResolution::Available(Arc::new(
        super::DecisionPass {
            client: Arc::new(FailingDecisionClient),
            provider: LlmProvider::Neuralwatt,
            model: "clef-flash".to_owned(),
        },
    )));
    let job = schedule_job(SourceFormat::PlainText);

    worker
        .process(&job, "test-worker", b"T1 - scene 1: kitchen\n".as_slice())
        .await
        .expect("a scoring outage must never fail the job");

    let state = queue.state.lock().unwrap();
    let decision = state.telemetry[0]
        .decision
        .as_ref()
        .expect("every completed job records its decision outcome");
    assert_eq!(
        decision.outcome,
        breakdown_core::ai::DecisionOutcome::ScoringFailed,
        "the request failed even though no row had an assignment to score"
    );
    assert_eq!(
        decision.failed_rows, 0,
        "an unlabelled row was never in scope, so it is not a failed row"
    );
}

// ── Pass 2 apply: a continued outfit reuses the source scene's Outfit
// (OpenSpec `ai-import-decision-outfit-continuity`, design D3) ──

/// A continued look in `target`, continuing `source`'s explicit outfit.
fn continued_row(source_ref: &str, draft_ref: &str) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        scene_number: Some(2),
        characters: vec![DraftCharacter::from("BEN")],
        outfits: vec![breakdown_core::ai::DraftOutfit {
            character_ref: None,
            character_name: "BEN".to_owned(),
            name: "Zivil-Look".to_owned(),
            notes: None,
            source_quote: String::new(),
            origin: breakdown_core::ai::DraftOutfitOrigin::ContinuedFromScene,
            provenance: Some(breakdown_core::ai::DraftOutfitProvenance {
                source_draft_ref: Some(source_ref.to_owned()),
                source_scene_number: Some(1),
                confidence: 0.9,
            }),
            pieces: Vec::new(),
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn script_apply_binds_a_continuation_to_the_source_outfit() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]),
            continued_row("1. INT. WOHNUNG", "2. INT. OP"),
        ],
        ..Default::default()
    };
    let decisions = [
        create_decision("1. INT. WOHNUNG"),
        create_decision("2. INT. OP"),
    ];
    let result = fixture.apply(&preview, &decisions).await.unwrap();

    assert!(
        result.unapplied_outfits.is_empty(),
        "{:?}",
        result.unapplied_outfits
    );
    // Exactly ONE look for the figure ...
    let outfits = fixture.wardrobe.assigned.lock().unwrap().clone();
    assert_eq!(outfits.len(), 1, "a continuation creates no second Outfit");
    assert_eq!(result.created_outfits, 1);
    // ... referenced by BOTH scenes' beats.
    let scene_ids = fixture.scenes.created.lock().unwrap().clone();
    assert_eq!(scene_ids.len(), 2);
    let mut beat_outfits: Vec<Uuid> = Vec::new();
    for scene_id in scene_ids {
        for (_, outfit_id) in fixture.scenes.beats_of(scene_id) {
            beat_outfits.push(outfit_id);
        }
    }
    assert_eq!(beat_outfits.len(), 2, "one beat per scene");
    assert_eq!(
        beat_outfits[0], beat_outfits[1],
        "both scenes cast the same Outfit aggregate"
    );
    assert_eq!(beat_outfits[0], outfits[0].0);
}

/// A row that wears a CONTINUED look must not run concurrently with the row that
/// creates the source outfit: `resolve_continued_outfit` reads that row's
/// CONFIRMED `outfit` mapping, and a continuation that reads too early is
/// reported as `ContinuityUnresolved` and never retried (design D3).
///
/// The plan lists the continuation FIRST, so nothing but the dependency ordering
/// can make it resolve: under a plain row fan-out both rows start together and
/// the continuation looks up an outfit that does not exist yet.
#[tokio::test]
async fn a_continuation_waits_for_the_row_that_creates_its_source_outfit() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            continued_row("1. INT. WOHNUNG", "2. INT. OP"),
            row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]),
        ],
        ..Default::default()
    };
    let decisions = [
        create_decision("2. INT. OP"),
        create_decision("1. INT. WOHNUNG"),
    ];
    let result = fixture.apply(&preview, &decisions).await.unwrap();

    assert!(
        result.unapplied_outfits.is_empty(),
        "the continuation must wait for its source row, got {:?}",
        result.unapplied_outfits
    );
    assert_eq!(
        result.created_outfits, 1,
        "a continuation creates no second Outfit"
    );
    let outfits = fixture.wardrobe.assigned.lock().unwrap().clone();
    assert_eq!(outfits.len(), 1);
    let mut beat_outfits: Vec<Uuid> = Vec::new();
    for scene_id in fixture.scenes.created.lock().unwrap().clone() {
        for (_, outfit_id) in fixture.scenes.beats_of(scene_id) {
            beat_outfits.push(outfit_id);
        }
    }
    assert_eq!(beat_outfits.len(), 2, "one beat per scene");
    assert!(
        beat_outfits
            .iter()
            .all(|outfit_id| *outfit_id == outfits[0].0),
        "both scenes cast the source Outfit"
    );
}

#[tokio::test]
async fn re_applying_a_continuation_adds_no_second_outfit_or_beat() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]),
            continued_row("1. INT. WOHNUNG", "2. INT. OP"),
        ],
        ..Default::default()
    };
    let decisions = [
        create_decision("1. INT. WOHNUNG"),
        create_decision("2. INT. OP"),
    ];
    fixture.apply(&preview, &decisions).await.unwrap();
    let after_first = fixture.scenes.beats.lock().unwrap().len();
    // The retry re-drives the same plan; every mapping row is confirmed.
    let retried = fixture.apply(&preview, &decisions).await.unwrap();
    assert!(
        retried.unapplied_outfits.is_empty(),
        "{:?}",
        retried.unapplied_outfits
    );
    assert_eq!(
        fixture.wardrobe.assigned.lock().unwrap().len(),
        1,
        "no second Outfit"
    );
    assert_eq!(
        fixture.scenes.beats.lock().unwrap().len(),
        after_first,
        "no second beat"
    );
}

#[tokio::test]
async fn a_continuation_whose_source_was_rejected_is_reported() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]),
            continued_row("1. INT. WOHNUNG", "2. INT. OP"),
        ],
        ..Default::default()
    };
    let mut source_decision = create_decision("1. INT. WOHNUNG");
    source_decision.outfit_decisions = vec![breakdown_core::ai::OutfitDecision {
        ordinal: 0,
        accepted: false,
    }];
    let decisions = [source_decision, create_decision("2. INT. OP")];
    let result = fixture.apply(&preview, &decisions).await.unwrap();

    assert_eq!(
        result.created_outfits, 0,
        "the rejected source creates nothing"
    );
    assert_eq!(
        result.unapplied_outfits.len(),
        1,
        "{:?}",
        result.unapplied_outfits
    );
    assert_eq!(
        result.unapplied_outfits[0].reason,
        breakdown_core::ai::UnappliedOutfitReason::ContinuityUnresolved
    );
}

#[tokio::test]
async fn script_apply_honours_a_continuity_selection() {
    // OpenSpec `ai-import-decision-outfit-continuity`: the reviewer resolves a
    // wardrobe gap by picking the continuation candidate; the apply plans the
    // row and binds the beat to the source scene's look.
    let fixture = ScriptApplyFixture::new();
    // A gap needs plausible action (design D1), or no candidate is offered.
    let mut source = row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]);
    source.summary = Some("Ben wartet auf den Anruf.".to_owned());
    let mut gap = row_with_outfit("2. INT. OP", &["BEN"], &[]);
    gap.summary = Some("Ben betritt den OP.".to_owned());
    let preview = ScriptContext {
        scenes: vec![source, gap],
        ..Default::default()
    };
    let decisions = [
        create_decision("1. INT. WOHNUNG"),
        create_decision("2. INT. OP"),
    ];
    let selections = vec![breakdown_core::ai::OutfitContinuitySelection {
        scene_index: 1,
        character_identity: "ben".to_owned(),
        candidate: breakdown_core::ai::OutfitContinuityCandidate::Continued,
    }];
    let result = fixture
        .apply_with_continuity(&preview, &decisions, &selections)
        .await
        .unwrap();
    assert!(
        result.unapplied_outfits.is_empty(),
        "{:?}",
        result.unapplied_outfits
    );
    assert_eq!(result.created_outfits, 1, "the selection creates no look");
    let scene_ids = fixture.scenes.created.lock().unwrap().clone();
    let second = *scene_ids.last().expect("two scenes created");
    assert_eq!(
        fixture.scenes.beats_of(second).len(),
        1,
        "the gap scene got its beat"
    );
}

#[tokio::test]
async fn script_apply_refuses_a_selection_the_preview_does_not_offer() {
    let fixture = ScriptApplyFixture::new();
    let mut source = row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]);
    source.summary = Some("Ben wartet auf den Anruf.".to_owned());
    let mut gap = row_with_outfit("2. INT. OP", &["BEN"], &[]);
    gap.summary = Some("Ben betritt den OP.".to_owned());
    let preview = ScriptContext {
        scenes: vec![source, gap],
        ..Default::default()
    };
    let decisions = [
        create_decision("1. INT. WOHNUNG"),
        create_decision("2. INT. OP"),
    ];
    // The location never changed, so the preview offers no context candidate.
    let selections = vec![breakdown_core::ai::OutfitContinuitySelection {
        scene_index: 1,
        character_identity: "ben".to_owned(),
        candidate: breakdown_core::ai::OutfitContinuityCandidate::Inferred,
    }];
    let error = fixture
        .apply_with_continuity(&preview, &decisions, &selections)
        .await
        .expect_err("an unoffered candidate is a client bug");
    match error {
        DomainError::Conflict { code, .. } => {
            assert_eq!(code.code, "ai-import.apply-unknown-continuity-candidate");
        }
        other => panic!("expected the registered conflict, got {other:?}"),
    }
    assert!(
        fixture.scenes.created.lock().unwrap().is_empty(),
        "nothing may be dispatched"
    );
}

/// CodeRabbit review (PR #746): a beat's mapping address must come from the
/// immutable preview, not from the plan. Re-applying after the reviewer accepts
/// a previously rejected outfit must give THAT scene its beat and leave the later
/// row's address untouched.
#[tokio::test]
async fn accepting_a_previously_rejected_outfit_keeps_every_beat_address() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]),
            row_with_outfit("2. INT. OP", &["BEN"], &[("BEN", "OP-Kleidung")]),
        ],
        ..Default::default()
    };
    let accepted = [
        create_decision("1. INT. WOHNUNG"),
        create_decision("2. INT. OP"),
    ];
    let reject_first = [
        ApplyMapping {
            draft_ref: "1. INT. WOHNUNG".to_owned(),
            decision: breakdown_core::ai::ApplyMappingDecision::Create,
            outfit_decisions: vec![breakdown_core::ai::OutfitDecision {
                ordinal: 0,
                accepted: false,
            }],
        },
        create_decision("2. INT. OP"),
    ];

    // Apply 1: scene 1 contradictorily rejected — only scene 2 gets a beat.
    fixture.apply(&preview, &reject_first).await.unwrap();
    let scene_ids = fixture.scenes.created.lock().unwrap().clone();
    assert_eq!(scene_ids.len(), 2);
    assert!(fixture.scenes.beats_of(scene_ids[0]).is_empty());
    assert_eq!(fixture.scenes.beats_of(scene_ids[1]).len(), 1);

    // Apply 2: the reviewer accepts scene 1's outfit. Before the fix, scene 1's
    // beat took position 0 — already confirmed for scene 2 — and was dropped
    // silently as "Settled".
    let result = fixture.apply(&preview, &accepted).await.unwrap();
    assert!(
        result.unapplied_outfits.is_empty(),
        "{:?}",
        result.unapplied_outfits
    );
    assert_eq!(
        fixture.scenes.beats_of(scene_ids[0]).len(),
        1,
        "the newly accepted scene must get its beat"
    );
    assert_eq!(
        fixture.scenes.beats_of(scene_ids[1]).len(),
        1,
        "and the later scene must not gain a second one"
    );
    // The later row's address did not move: its beat still points at its own look.
    assert_eq!(result.created_outfit_beats, 1, "only the new beat appended");
}

/// CodeRabbit review (PR #746): a reviewer-selected gap row is addressed from the
/// immutable draft, so adding another selection later must not shift it.
#[tokio::test]
async fn a_continuity_selection_keeps_its_address_when_others_are_added() {
    let fixture = ScriptApplyFixture::new();
    let mut source = row_with_outfit("1. INT. WOHNUNG", &["BEN"], &[("BEN", "Zivil-Look")]);
    source.summary = Some("Ben wartet.".to_owned());
    let mut gap_a = row_with_outfit("2. INT. OP", &["BEN"], &[]);
    gap_a.summary = Some("Ben betritt den OP.".to_owned());
    let mut gap_b = row_with_outfit("3. INT. ITS", &["BEN"], &[]);
    gap_b.summary = Some("Ben wacht auf.".to_owned());
    let preview = ScriptContext {
        scenes: vec![source, gap_a, gap_b],
        ..Default::default()
    };
    let decisions = [
        create_decision("1. INT. WOHNUNG"),
        create_decision("2. INT. OP"),
        create_decision("3. INT. ITS"),
    ];
    let selection = |scene_index: usize| breakdown_core::ai::OutfitContinuitySelection {
        scene_index,
        character_identity: "ben".to_owned(),
        candidate: breakdown_core::ai::OutfitContinuityCandidate::Continued,
    };

    // Apply 1 selects the LATER gap only.
    let later_only = [selection(2)];
    let first = fixture
        .apply_with_continuity(&preview, &decisions, &later_only)
        .await
        .unwrap();
    assert_eq!(first.created_outfit_beats, 2, "source beat + selected beat");

    // Apply 2 adds the earlier gap. Its address is its own row, so the later
    // selection keeps the mapping row it already confirmed.
    let both = [selection(1), selection(2)];
    let second = fixture
        .apply_with_continuity(&preview, &decisions, &both)
        .await
        .unwrap();
    assert!(
        second.unapplied_outfits.is_empty(),
        "{:?}",
        second.unapplied_outfits
    );
    assert_eq!(
        second.created_outfit_beats, 1,
        "only the newly selected scene appended a beat"
    );
    let scene_ids = fixture.scenes.created.lock().unwrap().clone();
    let beats: usize = scene_ids
        .iter()
        .map(|scene| fixture.scenes.beats_of(*scene).len())
        .sum();
    assert_eq!(beats, 3, "one beat per scene: source, gap A, gap B");
}

// ===========================================================================
// Per-component cost pricing (issue #768)
// ===========================================================================

/// Pricing read model with an explicit row set: `(provider, model)` →
/// `ModelPricing`. The point of these tests is that a *second* row exists (and
/// is consulted), which the API/infra fakes (all `pricing: null`) cannot show.
#[derive(Clone, Default)]
struct MapPricingRepo {
    rows: Arc<Mutex<Vec<(LlmProvider, String, breakdown_core::ai::ModelPricing)>>>,
}

impl MapPricingRepo {
    fn with_row(
        self,
        provider: LlmProvider,
        model: &str,
        pricing: breakdown_core::ai::ModelPricing,
    ) -> Self {
        self.rows
            .lock()
            .unwrap()
            .push((provider, model.to_owned(), pricing));
        self
    }
}

#[async_trait]
impl breakdown_core::ai::AiModelPricingRepository for MapPricingRepo {
    async fn find_for_model(
        &self,
        provider: LlmProvider,
        model: &str,
    ) -> Result<Option<breakdown_core::ai::ModelPricing>, DomainError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|(row_provider, row_model, _)| *row_provider == provider && row_model == model)
            .map(|(_, _, pricing)| pricing.clone()))
    }

    async fn list_for_provider(
        &self,
        provider: LlmProvider,
    ) -> Result<Vec<breakdown_core::ai::ModelPricingRow>, DomainError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(row_provider, _, _)| *row_provider == provider)
            .map(
                |(row_provider, row_model, pricing)| breakdown_core::ai::ModelPricingRow {
                    provider: *row_provider,
                    model: row_model.clone(),
                    pricing: pricing.clone(),
                },
            )
            .collect())
    }

    async fn upsert_batch(
        &self,
        _entries: Vec<breakdown_core::ai::ModelPricingRow>,
    ) -> Result<(), DomainError> {
        Ok(())
    }
}

fn pricing_at(
    input_nano_per_million: i64,
    output_nano_per_million: i64,
    energy_nano_per_kwh: i64,
    source: breakdown_core::ai::PricingSource,
) -> breakdown_core::ai::ModelPricing {
    breakdown_core::ai::ModelPricing {
        currency: breakdown_core::ai::Currency::Usd,
        input_nano_per_million,
        output_nano_per_million,
        cached_input_nano_per_million: None,
        energy_nano_per_kwh: Some(energy_nano_per_kwh),
        energy_capped_by_token: true,
        image_output_nano_per_million: None,
        image_nano_per_unit: None,
        pricing_source: source,
        price_as_of: Timestamp::from_second(1_768_564_800).expect("static valid timestamp"),
    }
}

/// One chunk, one scene, no figures: the decision pass issues exactly ONE
/// scoring request (no Pass-2 continuity gap exists without characters), so the
/// two accumulators are exactly countable.
#[derive(Clone, Default)]
struct SingleChunkUsageClient;

#[async_trait]
impl LlmClient for SingleChunkUsageClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: "chunk-1".to_owned(),
                    scene_number: Some(1),
                    mood: Some("I/T".into()),
                    summary: Some("Ben repariert das Auto.".to_owned()),
                    characters: Vec::new(),
                    outfits: Vec::new(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            // The extraction component's usage (issue #675/#768).
            LlmCallUsage {
                tokens_in: 10_000,
                tokens_out: 2_000,
                cached_tokens_in: 0,
                energy_millijoules: 18_000,
            },
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "SingleChunkUsageClient only extracts scripts",
        ))
    }
}

fn cost_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    pricing: Arc<dyn breakdown_core::ai::AiModelPricingRepository>,
    decision: Option<super::DecisionResolution>,
) -> ScriptImportWorker<FakeQueue, SingleChunkUsageClient> {
    ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue,
        client: Arc::new(SingleChunkUsageClient),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: Some(pricing),
        decision,
        vision: None,
    }
}

/// The extraction rate card and the Decision Model's own rate card are
/// deliberately different, and the Decision Model sits on a DIFFERENT provider:
/// the exact configuration issue #768 reports as mispriced.
fn mixed_provider_pricing() -> Arc<MapPricingRepo> {
    Arc::new(
        MapPricingRepo::default()
            // Extraction: Neuralwatt `deepseek-v4-flash`.
            .with_row(
                LlmProvider::Neuralwatt,
                "deepseek-v4-flash",
                pricing_at(
                    1_000_000_000,  // $1.00 / 1M in
                    2_000_000_000,  // $2.00 / 1M out
                    10_000_000_000, // $10.00 / kWh
                    breakdown_core::ai::PricingSource::CuratedSeed,
                ),
            )
            // Decision: EURouter `clef-flash`, its own (cheaper) card.
            .with_row(
                LlmProvider::EURouter,
                "clef-flash",
                pricing_at(
                    292_500_000,   // $0.2925 / 1M in
                    1_170_000_000, // $1.17 / 1M out
                    2_000_000_000, // $2.00 / kWh
                    breakdown_core::ai::PricingSource::ProviderLive,
                ),
            ),
    )
}

fn decision_pass(provider: LlmProvider, model: &str) -> super::DecisionResolution {
    super::DecisionResolution::Available(Arc::new(super::DecisionPass {
        client: Arc::new(RecordingDecisionClient::default()),
        provider,
        model: model.to_owned(),
    }))
}

fn the_only_telemetry(queue: &FakeQueue) -> Telemetry {
    let state = queue.state.lock().unwrap();
    assert_eq!(state.telemetry.len(), 1, "one completion telemetry write");
    state.telemetry[0].clone()
}

#[tokio::test]
async fn a_decision_model_on_its_own_rate_card_is_priced_separately() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = cost_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        mixed_provider_pricing(),
        Some(decision_pass(LlmProvider::EURouter, "clef-flash")),
    );
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let telemetry = the_only_telemetry(&queue);
    // The recorded telemetry is the EXTRACTION component only (issue #768): the
    // decision tokens are not folded in.
    assert_eq!(telemetry.tokens_in, 10_000);
    assert_eq!(telemetry.tokens_out, 2_000);
    assert_eq!(telemetry.energy_millijoules, 18_000);

    let cost = telemetry.cost.expect("cost snapshot recorded");

    // Extraction component: its own usage, its own rates.
    let token = cost.token_cost.as_ref().expect("extraction token cost");
    assert_eq!(token.tokens_in, 10_000);
    assert_eq!(token.tokens_out, 2_000);
    assert_eq!(token.input_rate_nano_per_million, 1_000_000_000);
    assert_eq!(token.output_rate_nano_per_million, 2_000_000_000);
    // 10_000 × $1/1M = 10_000_000 nano; 2_000 × $2/1M = 4_000_000 nano.
    assert_eq!(token.total_nano, 14_000_000);
    let energy = cost.energy_cost.as_ref().expect("extraction energy cost");
    // 18_000 mJ × $10/kWh = 50_000 nano, uncapped.
    assert_eq!(energy.effective_capped_nano, 50_000);

    // Decision component: ONE scoring request (11 in, 5 mJ) priced with
    // EURouter/clef-flash rates, never the extraction rates.
    let decision = cost.decision.as_ref().expect("decision component present");
    assert_eq!(decision.provider, LlmProvider::EURouter);
    assert_eq!(decision.model, "clef-flash");
    assert_eq!(decision.status, breakdown_core::ai::CostStatus::Known);
    assert_eq!(decision.tokens_in, 11);
    assert_eq!(decision.tokens_out, 0);
    assert_eq!(decision.energy_millijoules, 5);
    assert_eq!(decision.input_rate_nano_per_million, Some(292_500_000));
    assert_eq!(decision.output_rate_nano_per_million, Some(1_170_000_000));
    assert_eq!(decision.currency, Some(breakdown_core::ai::Currency::Usd));
    assert_eq!(
        decision.pricing_source,
        Some(breakdown_core::ai::PricingSource::ProviderLive)
    );
    // 11 × $0.2925/1M = 3_217.5 -> half-up 3_218 nano (an extraction-rate
    // substitution would have produced 11_000 nano).
    assert_eq!(decision.token_cost_nano, Some(3_218));
    // 5 mJ × $2/kWh = 2.77 -> 3 nano (extraction rate would give 14).
    assert_eq!(decision.energy_cost_nano, Some(3));

    // The total is the sum the user pays, in one currency.
    assert_eq!(
        cost.total.status,
        breakdown_core::ai::CostTotalStatus::Known
    );
    assert_eq!(cost.total.currency, Some(breakdown_core::ai::Currency::Usd));
    assert_eq!(cost.total.total_nano, Some(14_050_000 + 3_221));
}

#[tokio::test]
async fn an_unpriced_decision_model_degrades_only_its_own_component() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // The extraction row exists; the decision model has no row at all.
    let pricing = Arc::new(MapPricingRepo::default().with_row(
        LlmProvider::Neuralwatt,
        "deepseek-v4-flash",
        pricing_at(
            1_000_000_000,
            2_000_000_000,
            10_000_000_000,
            breakdown_core::ai::PricingSource::CuratedSeed,
        ),
    ));
    let worker = cost_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        pricing,
        Some(decision_pass(LlmProvider::Ollama, "unpriced-local")),
    );
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let cost = the_only_telemetry(&queue).cost.expect("cost snapshot");
    // The extraction component is untouched.
    assert_eq!(cost.status, breakdown_core::ai::CostStatus::Known);
    assert_eq!(
        cost.token_cost.as_ref().map(|token| token.total_nano),
        Some(14_000_000)
    );
    // The decision component states its usage and refuses a rate.
    let decision = cost.decision.as_ref().expect("decision component present");
    assert_eq!(decision.status, breakdown_core::ai::CostStatus::Unknown);
    assert_eq!(decision.tokens_in, 11, "usage kept");
    assert_eq!(decision.input_rate_nano_per_million, None);
    assert_eq!(decision.token_cost_nano, None, "never a fabricated 0");
    assert_eq!(decision.energy_cost_nano, None);
    // And the total refuses a partial sum.
    assert_eq!(
        cost.total.status,
        breakdown_core::ai::CostTotalStatus::Incomplete
    );
    assert_eq!(cost.total.total_nano, None);
}

/// Two chunks, each reporting the same energy but a very different token count:
/// the per-request energy cap binds on the second chunk only (issue #794).
#[derive(Clone, Default)]
struct TwoChunkUsageClient {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for TwoChunkUsageClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        // Call order is the chunk order: `extract_scenes` yields exactly two
        // chunks for the two-heading fixture of the test below.
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let usage = if call == 0 {
            LlmCallUsage {
                tokens_in: 10_000,
                tokens_out: 0,
                cached_tokens_in: 0,
                energy_millijoules: 18_000,
            }
        } else {
            LlmCallUsage {
                tokens_in: 1,
                tokens_out: 0,
                cached_tokens_in: 0,
                energy_millijoules: 18_000,
            }
        };
        Ok(LlmCallOutcome::new(
            ScriptContext {
                block_number: None,
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: format!("chunk-{}", call + 1),
                    scene_number: Some(u32::try_from(call).unwrap_or(0) + 1),
                    mood: Some("I/T".into()),
                    summary: Some("Ben repariert das Auto.".to_owned()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            usage,
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "TwoChunkUsageClient only extracts scripts",
        ))
    }
}

fn per_request_cost_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    pricing: Arc<dyn breakdown_core::ai::AiModelPricingRepository>,
) -> ScriptImportWorker<FakeQueue, TwoChunkUsageClient> {
    ScriptImportWorker {
        // Issue #871: resume disabled — the pre-#871 path (chunk 0).
        chunks: None,
        queue,
        client: Arc::new(TwoChunkUsageClient::default()),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: Some(pricing),
        decision: None,
        vision: None,
    }
}

#[tokio::test]
async fn the_energy_cap_is_applied_per_provider_request() {
    // Issue #794: Neuralwatt caps energy per request. Two chunks report the same
    // 18_000 mJ each but 10_000 vs. 1 input tokens, so the cap binds on the
    // second chunk only. Capping the job's sums would report
    // min(100_000, 10_001_000) = 100_000 and claim nothing was capped.
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let pricing = Arc::new(MapPricingRepo::default().with_row(
        LlmProvider::Neuralwatt,
        "deepseek-v4-flash",
        pricing_at(
            1_000_000_000,  // $1.00 / 1M in
            2_000_000_000,  // $2.00 / 1M out
            10_000_000_000, // $10.00 / kWh
            breakdown_core::ai::PricingSource::CuratedSeed,
        ),
    ));
    let worker = per_request_cost_worker(Arc::clone(&queue), Arc::clone(&previews), pricing);
    let job = script_job(AiImportJobId::new());
    // Two INT. headings → exactly two chunks, one request each.
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen traegt einen Schutzhelm.\n\n2. INT. GARAGE - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let telemetry = the_only_telemetry(&queue);
    // The recorded telemetry is the aggregate of both requests, unchanged.
    assert_eq!(telemetry.tokens_in, 10_001);
    assert_eq!(telemetry.tokens_out, 0);
    assert_eq!(telemetry.energy_millijoules, 36_000);

    let cost = telemetry.cost.expect("cost snapshot recorded");
    let token = cost.token_cost.as_ref().expect("extraction token cost");
    assert_eq!(token.total_nano, 10_001_000);
    let energy = cost.energy_cost.as_ref().expect("extraction energy cost");
    // 18_000 mJ at $10/kWh = 50_000 nano per request, uncapped in sum.
    assert_eq!(energy.raw_energy_nano, 100_000);
    // The second request is capped at its own 1_000-nano token cost.
    assert_eq!(energy.effective_capped_nano, 50_000 + 1_000);
    assert!(energy.capped_by_token_cost);
    assert_eq!(
        cost.total.status,
        breakdown_core::ai::CostTotalStatus::Known
    );
    assert_eq!(cost.total.total_nano, Some(10_001_000 + 51_000));
}

#[tokio::test]
async fn a_job_without_a_decision_pass_records_no_decision_component() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = cost_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        mixed_provider_pricing(),
        None,
    );
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let cost = the_only_telemetry(&queue).cost.expect("cost snapshot");
    assert!(cost.decision.is_none(), "no pass, no component");
    assert_eq!(
        cost.total.status,
        breakdown_core::ai::CostTotalStatus::Known
    );
    // Extraction-only jobs keep the pre-#768 meaning: the total is the
    // extraction component.
    assert_eq!(cost.total.total_nano, Some(14_000_000 + 50_000));
}

// --- Issue #871 workstream B/C review regressions -------------------------

/// Deterministic in-memory [`breakdown_core::ai::AiImportChunkStore`] for the
/// worker-level resume test (issue #871, D-B6).
///
/// Deliberately minimal: the production store's claim fence and its
/// fingerprint compare-and-set are Postgres properties and are covered by
/// `integration-tests/tests/ai_import_chunk_resume.rs`. Here the store only has
/// to answer "which chunks are already paid for".
#[derive(Clone, Default)]
struct InMemoryChunkStore {
    chunks: Arc<Mutex<Vec<breakdown_core::ai::StoredChunk>>>,
}

impl InMemoryChunkStore {
    fn with_prefix(prefix: u32) -> Self {
        Self::with_prefix_tokens(prefix, 100)
    }

    /// Same as [`Self::with_prefix`], with an explicit per-chunk stored usage.
    ///
    /// The re-drive must never count that usage again (it is already on the job
    /// row's ledger), so a test can set it to the arithmetic that would make a
    /// regression visible (issue #971).
    fn with_prefix_tokens(prefix: u32, tokens_in: u64) -> Self {
        let store = Self::default();
        {
            let mut chunks = store.chunks.lock().unwrap();
            for index in 0..prefix {
                chunks.push(stored_chunk(index, tokens_in));
            }
        }
        store
    }
}

#[async_trait]
impl breakdown_core::ai::AiImportChunkStore for InMemoryChunkStore {
    async fn load(
        &self,
        _job_id: AiImportJobId,
    ) -> Result<Vec<breakdown_core::ai::StoredChunk>, DomainError> {
        let mut chunks = self.chunks.lock().unwrap().clone();
        chunks.sort_by_key(|chunk| chunk.chunk_index);
        Ok(chunks)
    }

    async fn begin_extraction(
        &self,
        _job_id: AiImportJobId,
        _worker_id: &str,
        _fingerprint: &breakdown_core::ai::ExtractionFingerprint,
        _key: &str,
    ) -> Result<breakdown_core::ai::ChunkSetState, DomainError> {
        Ok(breakdown_core::ai::ChunkSetState::Compatible)
    }

    async fn put(
        &self,
        _job_id: AiImportJobId,
        _worker_id: &str,
        _extraction_key: &str,
        chunk: &breakdown_core::ai::StoredChunk,
    ) -> Result<(), DomainError> {
        let mut chunks = self.chunks.lock().unwrap();
        chunks.retain(|stored| stored.chunk_index != chunk.chunk_index);
        chunks.push(chunk.clone());
        Ok(())
    }

    async fn clear(&self, _job_id: AiImportJobId) -> Result<u64, DomainError> {
        let mut chunks = self.chunks.lock().unwrap();
        let cleared = u64::try_from(chunks.len()).unwrap_or(u64::MAX);
        chunks.clear();
        Ok(cleared)
    }
}

/// One stored chunk carrying `tokens_in` of usage, so the cost regression can
/// tell a resumed (already paid) chunk from a fresh call.
fn stored_chunk(index: u32, tokens_in: u64) -> breakdown_core::ai::StoredChunk {
    breakdown_core::ai::StoredChunk {
        chunk_index: index,
        payload: ScriptContext {
            scenes: vec![DraftScene {
                // The merge rewrites `draft_ref` with the server-owned
                // `stable_draft_ref`, so the summary is what lets the resume
                // test prove WHICH chunk a preview row came from.
                summary: Some(format!("resumed chunk {index}")),
                ..Default::default()
            }],
            ..ScriptContext::default()
        },
        usage: LlmCallUsage {
            tokens_in,
            ..LlmCallUsage::default()
        },
        repair: None,
    }
}

/// Records the `source_text` of every script extraction request and answers one
/// row per chunk, so a test can assert the CALL COUNT (never wall clock) and
/// which chunks were actually sent (issue #871, D-B6).
#[derive(Clone, Default)]
struct CountingScriptClient {
    seen: Arc<Mutex<Vec<String>>>,
    /// The full requests, mirroring [`RecordingScheduleClient::requests`].
    requests: Arc<Mutex<Vec<LlmChatRequest>>>,
}

impl CountingScriptClient {
    fn calls(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<LlmChatRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl LlmClient for CountingScriptClient {
    async fn chat_constrained(
        &self,
        request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        self.seen.lock().unwrap().push(request.source_text.clone());
        self.requests.lock().unwrap().push(request);
        Ok(LlmCallOutcome::new(
            ScriptContext {
                scenes: vec![DraftScene {
                    summary: Some("fresh call".to_owned()),
                    ..Default::default()
                }],
                ..ScriptContext::default()
            },
            LlmCallUsage {
                tokens_in: 50,
                ..LlmCallUsage::default()
            },
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "CountingScriptClient only extracts scripts",
        ))
    }
}

/// A four-scene script: one `INT.` heading per chunk, so `chunks_total == 4`.
const FOUR_SCENE_SCRIPT: &str = "1. INT. SCENE 1 - DAY\nA\n\n2. INT. SCENE 2 - DAY\nB\n\n3. INT. SCENE 3 - DAY\nC\n\n4. INT. SCENE 4 - DAY\nD";

/// The bytes `process_text` hands the model per chunk, in chunk order — the
/// same `heading` + `\n` + `text` assembly the byte budget counts.
fn chunk_source_bytes(script: &str) -> Vec<u64> {
    breakdown_core::ai::extract_scenes(script)
        .iter()
        .map(|chunk| u64::try_from(chunk.heading.len() + 1 + chunk.text.len()).unwrap_or(u64::MAX))
        .collect()
}

/// Issue #1081: a worker that HAS a chunk store, so the persisted summary repair
/// (and its replay on resume) can be asserted. Same composition as
/// [`resume_worker`], with the client under test injected.
fn repair_worker<C: LlmClient + 'static>(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    store: Arc<InMemoryChunkStore>,
    client: C,
) -> ScriptImportWorker<FakeQueue, C> {
    ScriptImportWorker {
        chunks: Some(store as Arc<dyn breakdown_core::ai::AiImportChunkStore>),
        queue,
        client: Arc::new(client),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
    }
}

fn resume_worker(
    queue: Arc<FakeQueue>,
    previews: Arc<MemoryAiPreviewStore>,
    store: Arc<InMemoryChunkStore>,
) -> ScriptImportWorker<FakeQueue, CountingScriptClient> {
    ScriptImportWorker {
        chunks: Some(store as Arc<dyn breakdown_core::ai::AiImportChunkStore>),
        queue,
        client: Arc::new(CountingScriptClient::default()),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
    }
}

/// Issue #871 (D-B6, task 5.6): a job with stored chunks `0..25` issues exactly
/// `chunks_total - 25` calls and never re-asks for the stored ones — asserted on
/// the call count, never on wall clock.
#[tokio::test]
async fn a_resumed_script_job_pays_only_for_the_missing_chunks() {
    let queue = Arc::new(FakeQueue::default());
    // Issue #970 round 13: a stored chunk exists only because an earlier attempt
    // paid for it AND appended its usage to the job row's ledger (the append is
    // the write that precedes the chunk-store write), so the resumed attempt
    // models that row state here.
    let prior = LlmCallUsage {
        tokens_in: 100,
        ..LlmCallUsage::default()
    };
    queue.seed_billed_call(LlmProvider::Neuralwatt, "deepseek-v4-flash", prior);
    queue.seed_billed_call(LlmProvider::Neuralwatt, "deepseek-v4-flash", prior);
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let store = Arc::new(InMemoryChunkStore::with_prefix(2));
    let worker = resume_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
    );
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(&job, "w-resume", FOUR_SCENE_SCRIPT)
        .await
        .unwrap();

    // Call count and the chunks actually sent: 4 chunks, 2 stored → 2 calls,
    // and the stored prefix is never re-asked.
    let calls = worker.client.calls();
    assert_eq!(calls.len(), 2, "4 chunks - 2 stored = 2 paid calls");
    for call in &calls {
        // The chunk's own heading is its first line; `<document-context>`
        // legitimately names the neighbouring scene's location (issue #1113),
        // so the neighbour bracket is not the chunk identity.
        let heading = call.lines().next().unwrap_or_default();
        assert!(
            !heading.contains("SCENE 1") && !heading.contains("SCENE 2"),
            "a stored chunk must never be re-requested: {call}"
        );
    }
    // The new chunks are the ones that were missing.
    let headings: Vec<&str> = calls
        .iter()
        .map(|call| call.lines().next().unwrap_or_default())
        .collect();
    assert!(headings.iter().any(|heading| heading.contains("SCENE 3")));
    assert!(headings.iter().any(|heading| heading.contains("SCENE 4")));
    // Merge completeness: every scene of the document reaches the preview.
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 4, "all four scenes in the preview");
    let summaries: Vec<Option<&str>> = preview
        .scenes
        .iter()
        .map(|scene| scene.summary.as_deref())
        .collect();
    assert_eq!(
        summaries,
        vec![
            Some("resumed chunk 0"),
            Some("resumed chunk 1"),
            Some("fresh call"),
            Some("fresh call"),
        ],
        "the stored prefix and the fresh calls assemble the SAME preview"
    );

    // Token sum (D-B4): the resumed chunks' usage is NOT lost — 2 × 100 on the
    // row's ledger (seeded) plus 2 × 50 fresh = 300. The stored chunks replay
    // their payload only, so nothing is counted twice.
    let telemetry = the_only_telemetry(&queue);
    assert_eq!(telemetry.tokens_in, 300);

    // Monotone progress frames (Finding 1 regression): a stored chunk must not
    // rewind `chunk` to 1 and must not add its bytes a second time.
    let bytes = chunk_source_bytes(FOUR_SCENE_SCRIPT);
    let frames: Vec<breakdown_core::ai::AiImportProgress> = queue
        .progress_frames()
        .into_iter()
        .filter(|frame| frame.stage == breakdown_core::ai::AiImportStage::Extracting)
        .collect();
    assert!(!frames.is_empty(), "the worker published progress");
    for frame in &frames {
        assert_eq!(
            frame.resumed_from,
            Some(2),
            "every frame of a resumed attempt reports the stored prefix"
        );
        assert!(
            frame.chunk.unwrap_or(0) >= 2,
            "chunk never rewinds below the resume point (got {:?})",
            frame.chunk
        );
    }
    let first_new = frames
        .iter()
        .find(|frame| frame.chunk == Some(3))
        .expect("a frame after the first newly extracted chunk");
    assert_eq!(
        first_new.done_bytes,
        Some(bytes[0] + bytes[1] + bytes[2]),
        "done_bytes counts each chunk exactly once"
    );
}

/// Issue #871 (Finding 2 + Finding 1 regression): a breaker that refuses the
/// next PAID call holds the job with the stored progress, and the stored prefix
/// is merged without consulting the breaker at all.
#[tokio::test]
async fn a_breaker_hold_keeps_the_stored_chunk_progress() {
    let queue = Arc::new(FakeQueue::default());
    {
        let mut state = queue.state.lock().unwrap();
        state.breaker = Some(breakdown_core::ai::ProviderBreakerSnapshot {
            state: breakdown_core::ai::ProviderBreakerState::Open,
            consecutive_failures: 3,
            flap_count: 0,
            retry_at: Some(Timestamp::now() + SignedDuration::from_mins(5)),
            trial_job: None,
        });
    }
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let store = Arc::new(InMemoryChunkStore::with_prefix(2));
    let worker = resume_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
    );
    let job = script_job(AiImportJobId::new());
    let result = worker
        .process_text(&job, "w-hold", FOUR_SCENE_SCRIPT)
        .await
        .unwrap();

    // A hold hands the job back without a preview handle and without a failure.
    assert_eq!(result, "", "a hold returns no preview handle");
    assert!(
        queue.state.lock().unwrap().failed.is_empty(),
        "a hold is not a failure"
    );
    // Not one paid call: the breaker was consulted only for a NEW chunk.
    assert!(
        worker.client.calls().is_empty(),
        "no provider request while the breaker refuses"
    );
    let holds = queue.holds();
    assert_eq!(holds.len(), 1, "exactly one hold");
    assert_eq!(
        holds[0].chunks_done, 2,
        "the hold reports the two chunks that are already stored"
    );
    assert_eq!(
        holds[0].state,
        breakdown_core::ai::ProviderBreakerState::Open
    );
}

// ── Per-run mapping cache (live-test finding: apply duration) ───────────────
//
// The apply is an idempotency-checked write loop over one preview's mapping
// table. Every aggregate it creates used to start with its own `find`, so a
// 57-scene script paid hundreds of strictly sequential SQL round trips that all
// answered questions this run already knows. These tests pin the two halves of
// the contract: a primed run reads nothing back, and a write is never rolled
// back by the cache.

/// A confirmed mapping row of the cache tests' preview.
fn cached_row(preview_id: AiImportJobId, draft_ref: &str, version: u64) -> AiImportMapping {
    AiImportMapping {
        preview_id,
        draft_ref: draft_ref.to_owned(),
        aggregate_kind: breakdown_core::ai::mapping_kind::SCENE.to_owned(),
        ordinal: breakdown_core::ai::PRIMARY_ORDINAL,
        aggregate_id: Uuid::now_v7(),
        aggregate_version: breakdown_core::shared::AggregateVersion(version),
    }
}

#[tokio::test]
async fn a_listed_preview_answers_every_find_without_the_store() {
    let preview_id = AiImportJobId::new();
    let store = FakeMappings::default();
    let row = cached_row(preview_id, "scene-a", 3);
    store.insert(row.clone()).await.unwrap();
    let cache = CachedMappings::new(store.clone());

    // The apply's first act (`resolved_decisions`) lists the preview. Not
    // audit-context resolution: the idempotency rows ARE the apply's own state,
    // which is why the production call site carries the same suppression.
    let listed = cache
        .list_by_preview(preview_id) // ast-grep-ignore: cqrs-boundary
        .await
        .unwrap();
    assert_eq!(listed.len(), 1, "the listing primes the cache");
    assert_eq!(
        store.find_calls(),
        0,
        "a listing is one query, never one per row"
    );

    // Every later lookup — the hit and the miss — is answered in memory. The
    // miss matters most: 8 of 10 lookups in a fresh apply are "no row yet".
    for _ in 0..10 {
        assert_eq!(
            cache
                .find(
                    preview_id,
                    "scene-a",
                    breakdown_core::ai::mapping_kind::SCENE,
                    0
                )
                .await
                .unwrap(),
            Some(row.clone())
        );
        assert_eq!(
            cache
                .find(
                    preview_id,
                    "scene-z",
                    breakdown_core::ai::mapping_kind::SCENE,
                    0
                )
                .await
                .unwrap(),
            None
        );
    }
    assert_eq!(
        store.find_calls(),
        0,
        "a listed preview never sends the store a per-row find"
    );
}

#[tokio::test]
async fn an_unlisted_preview_still_asks_the_store_for_an_absent_row() {
    let preview_id = AiImportJobId::new();
    let store = FakeMappings::default();
    let cache = CachedMappings::new(store.clone());

    // Nothing listed yet: a miss does NOT prove absence (another run may
    // confirm that row), so the answer must come from the store.
    assert_eq!(
        cache
            .find(
                preview_id,
                "scene-a",
                breakdown_core::ai::mapping_kind::SCENE,
                0
            )
            .await
            .unwrap(),
        None
    );
    assert_eq!(store.find_calls(), 1, "an unprimed miss asks the store");
}

#[tokio::test]
async fn reserve_and_confirm_mirror_into_the_cache_and_never_roll_back() {
    let preview_id = AiImportJobId::new();
    let store = FakeMappings::default();
    let cache = CachedMappings::new(store.clone());
    cache
        .list_by_preview(preview_id) // ast-grep-ignore: cqrs-boundary
        .await
        .unwrap();

    let reserved = cache
        .reserve(AiImportMapping::reservation(
            preview_id,
            "scene-a".to_owned(),
            breakdown_core::ai::mapping_kind::SCENE.to_owned(),
            breakdown_core::ai::PRIMARY_ORDINAL,
            Uuid::now_v7(),
        ))
        .await
        .unwrap();
    assert!(reserved.is_reserved(), "the reservation is visible as such");
    assert_eq!(
        cache
            .find(
                preview_id,
                "scene-a",
                breakdown_core::ai::mapping_kind::SCENE,
                0
            )
            .await
            .unwrap()
            .map(|mapping| mapping.aggregate_id),
        Some(reserved.aggregate_id),
        "the reserved id is what the next step drives"
    );

    let mut confirmed = reserved.clone();
    confirmed.aggregate_version = breakdown_core::shared::AggregateVersion(4);
    cache.insert(confirmed.clone()).await.unwrap();
    assert_eq!(
        cache
            .find(
                preview_id,
                "scene-a",
                breakdown_core::ai::mapping_kind::SCENE,
                0
            )
            .await
            .unwrap()
            .map(|mapping| mapping.aggregate_version.0),
        Some(4)
    );

    // A late duplicate must not roll the confirmed row back to its reservation
    // (the SQL upsert guards this with `WHERE ... < EXCLUDED`; the cache has to
    // mirror it or a re-dispatch would drive the wrong expected version).
    let mut stale = confirmed.clone();
    stale.aggregate_version = breakdown_core::shared::AggregateVersion(1);
    cache.insert(stale).await.unwrap();
    assert_eq!(
        cache
            .find(
                preview_id,
                "scene-a",
                breakdown_core::ai::mapping_kind::SCENE,
                0
            )
            .await
            .unwrap()
            .map(|mapping| mapping.aggregate_version.0),
        Some(4),
        "a non-advancing confirm leaves the cached version alone"
    );
    assert_eq!(
        store.find_calls(),
        0,
        "not one of these steps re-reads the table"
    );
}

#[tokio::test]
async fn a_relisting_replaces_the_cached_slice() {
    let preview_id = AiImportJobId::new();
    let store = FakeMappings::default();
    store
        .insert(cached_row(preview_id, "scene-a", 1))
        .await
        .unwrap();
    let cache = CachedMappings::new(store.clone());
    cache
        .list_by_preview(preview_id) // ast-grep-ignore: cqrs-boundary
        .await
        .unwrap();

    // A dev reset (or a rolled-back reservation) drops the row from the table.
    store.remove(preview_id, "scene-a");
    assert_eq!(
        cache
            .list_by_preview(preview_id) // ast-grep-ignore: cqrs-boundary
            .await
            .unwrap()
            .len(),
        0,
        "the second listing is the complete truth"
    );
    assert_eq!(
        cache
            .find(
                preview_id,
                "scene-a",
                breakdown_core::ai::mapping_kind::SCENE,
                0
            )
            .await
            .unwrap(),
        None,
        "a row that vanished from the store vanishes from the cache"
    );
}

// ===========================================================================
// The per-run mapping cache inside the REAL workers
// (`perf/ai-import-apply-mapping-cache` review findings 1, 3 and 4)
//
// The tests above exercise `CachedMappings` in isolation. These drive the
// production workers with the cache the API handler wires, and count what the
// workers actually asked the store and the season projection for — the gap that
// let the schedule apply keep its N+1 reads go unnoticed.
// ===========================================================================

/// A script-apply worker wired exactly like `apply_ai_import`: the mapping port
/// is the per-run read-through cache, not the raw repository.
fn cached_script_apply_worker(
    fixture: &ScriptApplyFixture,
    mappings: Arc<CachedMappings<FakeMappings>>,
) -> ApplyWorker<
    FakeSceneCommands,
    FakeCharacterCommands,
    FakeWardrobeCommands,
    FakeEpisodeCommands,
    FakeShootingDayCommands,
    FakeSceneShootCommands,
    CachedMappings<FakeMappings>,
    FakeQueue,
    FakeSeasonRepo,
> {
    ApplyWorker {
        scene_commands: Arc::clone(&fixture.scenes),
        character_commands: Arc::clone(&fixture.characters),
        wardrobe_commands: Arc::clone(&fixture.wardrobe),
        episode_commands: Arc::clone(&fixture.episodes),
        shooting_day_commands: Arc::clone(&fixture.shooting_days),
        scene_shoot_commands: Arc::clone(&fixture.scene_shoots),
        mappings,
        queue: Arc::clone(&fixture.queue),
        season_repo: Arc::clone(&fixture.seasons),
    }
}

/// One apply run behind a **fresh** per-run cache — what a new HTTP request
/// gets. The fakes are shared, so the store keeps every row the run confirms.
async fn cached_script_apply(
    fixture: &ScriptApplyFixture,
    preview: &ScriptContext,
    decisions: &[ApplyMapping],
) -> Result<super::ScriptApplyResult, DomainError> {
    let cache = Arc::new(CachedMappings::new((*fixture.mappings).clone()));
    cached_script_apply_worker(fixture, cache)
        .apply_script(ApplyScriptRequest {
            acknowledged_uncertainties: Vec::new(),
            categories: Vec::new(),
            continuity_selections: Vec::new(),
            actor: UserId::from_sub("apply-test-user"),
            preview_id: fixture.preview_id,
            preview,
            decisions,
            episode_id: fixture.episode_id,
            season_id: fixture.season_id,
            project_id: None,
            block_id: fixture.block_id,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
            telemetry: None,
            known_episodes: Vec::new(),
        })
        .await
}

/// Review finding 2: an unprimed cache must not roll a confirmed store row back
/// to a version the SQL upsert rejected.
#[tokio::test]
async fn an_unlisted_insert_never_rolls_back_a_confirmed_store_row() {
    let preview_id = AiImportJobId::new();
    let store = FakeMappings::default();
    let confirmed = cached_row(preview_id, "scene-a", 4);
    let confirmed_id = confirmed.aggregate_id;
    store.insert(confirmed).await.unwrap();

    // A fresh, UNPRIMED cache: it has never listed this preview, so the key is
    // unknown rather than known-absent.
    let cache = CachedMappings::new(store.clone());
    let mut stale = cached_row(preview_id, "scene-a", 1);
    // Re-derive the kind/ordinal of `cached_row` but give it a DIFFERENT id, so
    // a rollback is visible in the answer instead of hidden by an equal uuid.
    stale.aggregate_id = Uuid::now_v7();
    assert_ne!(stale.aggregate_id, confirmed_id);
    cache.insert(stale).await.unwrap();

    // The store kept version 4 (its `WHERE ... < EXCLUDED` guard rejected the
    // stale write), so the cache must report the store's winner — not version 1
    // under the wrong aggregate id.
    let found = cache
        .find(
            preview_id,
            "scene-a",
            breakdown_core::ai::mapping_kind::SCENE,
            0,
        )
        .await
        .unwrap()
        .expect("the store's confirmed row is the answer");
    assert_eq!(
        found.aggregate_version.0, 4,
        "an unprovable insert must leave the confirmed version alone"
    );
    assert_eq!(
        found.aggregate_id, confirmed_id,
        "the confirmed aggregate id is the one every later step must drive"
    );
}

/// Review findings 1 + 4 on `ApplyWorker`: primed cache ⇒ no per-aggregate store
/// read, and the archived-season verdict is paid at most once per run.
#[tokio::test]
async fn script_apply_with_cached_mappings_reads_mappings_and_season_at_most_once() {
    let fixture = ScriptApplyFixture::new();
    let preview = ScriptContext {
        scenes: vec![
            row_with_outfit(
                "1. INT. OP",
                &["BEN", "LEA"],
                &[("Ben", "Kittel"), ("Lea", "Kasack")],
            ),
            row_with_outfit("2. INT. FLUR", &["BEN"], &[("Ben", "Mantel")]),
        ],
        ..Default::default()
    };
    let decisions = vec![
        create_decision(&preview.scenes[0].draft_ref),
        create_decision(&preview.scenes[1].draft_ref),
    ];

    let first = cached_script_apply(&fixture, &preview, &decisions)
        .await
        .expect("the first apply must succeed");
    assert_eq!(first.created_outfits, 3);
    assert_eq!(
        fixture.mappings.find_calls(),
        0,
        "a primed cache answers every scene/character/piece/outfit/beat find in memory"
    );
    assert_eq!(
        fixture.seasons.find_calls(),
        1,
        "three outfits, one archived-season read"
    );

    // A second request re-applies the same preview behind a FRESH cache; every
    // mapping row is already confirmed, so nothing is created and nothing is
    // re-read.
    let second = cached_script_apply(&fixture, &preview, &decisions)
        .await
        .expect("the re-apply must converge");
    assert_eq!(second.created_outfits, 0, "the re-apply creates no outfit");
    assert_eq!(
        fixture.mappings.find_calls(),
        0,
        "the second run primes instead of reading row by row"
    );
    assert_eq!(
        fixture.seasons.find_calls(),
        1,
        "an already-created plan pays no season read at all"
    );
}

/// Review finding 1: a preview that creates no outfit must never touch the
/// season projection — otherwise a `projection_season` outage breaks a pure
/// scene import that CR-002/D2 does not gate at all.
#[tokio::test]
async fn script_apply_without_outfits_never_queries_the_season_projection() {
    let fixture = ScriptApplyFixture::new();
    *fixture.seasons.failure.lock().unwrap() = Some(DomainError::service_unavailable(
        "season projection offline",
    ));
    let preview = ScriptContext {
        scenes: vec![DraftScene {
            draft_ref: "1. INT. OP".to_owned(),
            scene_number: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let decisions = vec![create_decision("1. INT. OP")];

    let applied = cached_script_apply(&fixture, &preview, &decisions)
        .await
        .expect("a scene-only apply must not depend on the season projection");
    assert_eq!(applied.applied.len(), 1);
    assert_eq!(fixture.scenes.created.lock().unwrap().len(), 1);
    assert_eq!(
        fixture.seasons.find_calls(),
        0,
        "no outfit step means no archived-season lookup"
    );
}

/// Two-scene / two-day schedule fixture whose mapping port can be swapped for
/// the per-run cache the API handler wires.
struct CachedScheduleFixture {
    scene_commands: Arc<FakeSceneCommands>,
    shooting_days: Arc<FakeShootingDayCommands>,
    scene_shoots: Arc<FakeSceneShootCommands>,
    mappings: Arc<FakeMappings>,
    preview: breakdown_core::ai::MergedPreview,
    preview_id: AiImportJobId,
}

impl CachedScheduleFixture {
    fn new() -> Self {
        let episode_id = breakdown_core::shared::EpisodeId::new();
        let mut scenes = Vec::new();
        let mut rows = Vec::new();
        for (number, label) in [(1, "Day 1"), (2, "Day 2")] {
            scenes.push(breakdown_core::scene::views::SceneView {
                scene_score: None,
                synopsis_score: None,
                id: Uuid::now_v7(),
                episode_id,
                scene_number: Some(number),
                location: None,
                mood: None,
                is_schedule_set: false,
                summary: None,
                script_day: None,
                shooting_day_ids: Vec::new(),
                assigned_characters: Vec::new(),
                outfit_beats: Vec::new(),
                version: breakdown_core::shared::AggregateVersion::INITIAL,
                updated_at: Timestamp::now(),
                source: Some(SceneSource::Manual),
            });
            rows.push(ShootingScheduleRow {
                row_ref: format!("row-{number}"),
                scene_number: Some(number),
                shooting_day_label: Some(label.to_owned()),
                ..ShootingScheduleRow::default()
            });
        }
        let schedule = ShootingSchedule {
            block_id: None,
            rows,
            cast_legend: BTreeMap::default(),
        };
        Self {
            scene_commands: Arc::new(FakeSceneCommands::default()),
            shooting_days: Arc::new(FakeShootingDayCommands::default()),
            scene_shoots: Arc::new(FakeSceneShootCommands::default()),
            mappings: Arc::new(FakeMappings::default()),
            preview: merge_schedule_to_scenes(&schedule, &scenes, &HashMap::new()),
            preview_id: AiImportJobId::new(),
        }
    }

    /// A fresh per-run cache over the shared store — one HTTP request's view.
    fn fresh_cache(&self) -> Arc<CachedMappings<FakeMappings>> {
        Arc::new(CachedMappings::new((*self.mappings).clone()))
    }

    async fn apply_with<M>(
        &self,
        mappings: Arc<CachedMappings<M>>,
    ) -> Result<super::ScheduleApplyResult, DomainError>
    where
        M: AiImportMappingRepository + 'static,
    {
        ScheduleApplyWorker {
            scene_commands: Arc::clone(&self.scene_commands),
            shooting_day_commands: Arc::clone(&self.shooting_days),
            scene_shoot_commands: Arc::clone(&self.scene_shoots),
            mappings,
        }
        .apply(ScheduleApplyRequest {
            actor: UserId::from_sub("schedule-test-user"),
            preview_id: self.preview_id,
            preview: &self.preview,
            project_id: None,
        })
        .await
    }
}

/// Review findings 3 + 4 on `ScheduleApplyWorker`: the run primes the cache once
/// (no N+1 pairs/day reads), and a cache that went stale between `list_by_preview`
/// and `reserve` cannot make the run re-drive a pair the store already confirmed.
#[tokio::test]
async fn schedule_apply_with_cached_mappings_primes_once_and_skips_concurrent_confirms() {
    let fixture = CachedScheduleFixture::new();

    // What a concurrent apply that started first holds: it listed the preview
    // while it was still empty, so it answers "no row" for everything.
    let stale = fixture.fresh_cache();
    stale
        .list_by_preview(fixture.preview_id) // ast-grep-ignore: cqrs-boundary
        .await
        .unwrap();

    let first = fixture
        .apply_with(fixture.fresh_cache())
        .await
        .expect("the first schedule apply must succeed");
    assert_eq!(first.created_days, 2);
    assert_eq!(first.planned_scene_shoots, 2);
    assert_eq!(
        fixture.mappings.find_calls(),
        0,
        "priming once removes every per-day and per-pair find"
    );

    let second = fixture
        .apply_with(fixture.fresh_cache())
        .await
        .expect("the re-apply must converge");
    assert_eq!(
        (second.created_days, second.planned_scene_shoots),
        (0, 0),
        "a confirmed pair and a confirmed day are not re-dispatched"
    );
    assert_eq!(
        fixture.mappings.find_calls(),
        0,
        "the re-apply primes instead of reading row by row"
    );

    // The priming is unconditional, so a cache that went stale between two
    // requests heals on the next request instead of answering outdated rows.
    // (The narrower window — a confirm that lands *after* the prime but before
    // the `reserve` — is pinned by
    // `schedule_apply_skips_a_pair_a_concurrent_apply_confirmed_after_the_prime`.)
    let third = fixture
        .apply_with(stale)
        .await
        .expect("a stale cache must degrade to a no-op, never to a conflict");
    assert_eq!(
        (third.created_days, third.planned_scene_shoots),
        (0, 0),
        "a pair the store already confirmed is neither created nor planned twice"
    );
    assert_eq!(
        fixture.scene_commands.scheduled.lock().unwrap().len(),
        2,
        "each (scene, day) pair is linked exactly once"
    );
    assert_eq!(
        fixture.shooting_days.created.lock().unwrap().len(),
        2,
        "each day is created exactly once"
    );
}

/// Mapping store that reproduces the race the schedule apply has no
/// `claim_apply_run` lock against: a **concurrent** apply confirms a pair
/// *after* this run's `list_by_preview` prime but *before* its `reserve`.
#[derive(Clone, Default)]
struct RacingMappings {
    inner: FakeMappings,
    /// `(aggregate_kind, aggregate_id)` a competing run confirmed; the first
    /// `reserve` of that kind gets the confirm injected ahead of itself.
    armed: Arc<Mutex<Option<(String, Uuid)>>>,
}

impl RacingMappings {
    fn new(inner: FakeMappings) -> Self {
        Self {
            inner,
            armed: Arc::new(Mutex::new(None)),
        }
    }

    /// Arm "another run confirms this kind of row right before our reserve".
    fn race(&self, aggregate_kind: &str, aggregate_id: Uuid) {
        *self.armed.lock().unwrap() = Some((aggregate_kind.to_owned(), aggregate_id));
    }
}

#[async_trait]
impl AiImportMappingRepository for RacingMappings {
    async fn find(
        &self,
        preview_id: AiImportJobId,
        draft_ref: &str,
        aggregate_kind: &str,
        ordinal: i32,
    ) -> Result<Option<AiImportMapping>, DomainError> {
        self.inner
            .find(preview_id, draft_ref, aggregate_kind, ordinal)
            .await
    }

    async fn reserve(&self, mapping: AiImportMapping) -> Result<AiImportMapping, DomainError> {
        let raced = {
            let mut armed = self.armed.lock().unwrap();
            match armed.as_ref() {
                Some((kind, aggregate_id)) if *kind == mapping.aggregate_kind => {
                    Some(*aggregate_id).inspect(|_| *armed = None)
                }
                _ => None,
            }
        };
        if let Some(aggregate_id) = raced {
            // The competing run's confirm lands first: durable id, confirmed
            // version (so the row is no longer a bare reservation).
            self.inner
                .insert(AiImportMapping {
                    aggregate_id,
                    aggregate_version: breakdown_core::shared::AggregateVersion(1),
                    ..mapping.clone()
                })
                .await?;
        }
        // Insert-if-absent: the confirmed row is what the caller gets back.
        self.inner.reserve(mapping).await
    }

    async fn insert(&self, mapping: AiImportMapping) -> Result<(), DomainError> {
        self.inner.insert(mapping).await
    }

    async fn list_by_preview(
        &self,
        preview_id: AiImportJobId,
    ) -> Result<Vec<AiImportMapping>, DomainError> {
        // Decorator delegate of the port itself, not a write-side consumer:
        // it resolves no audit context (`project_id` never comes from here).
        self.inner
            .list_by_preview(preview_id) // ast-grep-ignore: cqrs-boundary
            .await
    }
}

/// Review finding 3: `reserve` returning an already-confirmed row must end the
/// row's work. Without the check the run re-dispatches `schedule_scene` at the
/// scene version it read before the race — a real aggregate answers that with
/// `409 VersionConflict` and the client loses the whole apply.
#[tokio::test]
async fn schedule_apply_skips_a_pair_a_concurrent_apply_confirmed_after_the_prime() {
    let fixture = CachedScheduleFixture::new();
    let store = RacingMappings::new((*fixture.mappings).clone());
    // The competing run's SceneShootId: a different id than this run derives, so
    // the guard's skip is visible in the store's answer.
    let competing_id = Uuid::now_v7();
    store.race(mapping_kind::SCENE_SHOOT, competing_id);

    let result = fixture
        .apply_with(Arc::new(CachedMappings::new(store.clone())))
        .await
        .expect("a pair confirmed by a concurrent run must not fail the apply");

    // Only the raced pair is skipped: its day is still created, its scene is
    // never re-scheduled, and the other pair of the plan goes through.
    assert_eq!(result.created_days, 2);
    assert_eq!(
        result.planned_scene_shoots, 1,
        "the pair the competing run confirmed is not planned a second time"
    );
    assert_eq!(
        fixture.scene_commands.scheduled.lock().unwrap().len(),
        1,
        "only the unraced pair is linked"
    );
    let pairs: Vec<AiImportMapping> = fixture
        .mappings
        .values
        .lock()
        .unwrap()
        .values()
        .filter(|mapping| mapping.aggregate_kind == mapping_kind::SCENE_SHOOT)
        .cloned()
        .collect();
    assert_eq!(pairs.len(), 2);
    let raced = pairs
        .iter()
        .find(|mapping| mapping.aggregate_id == competing_id)
        .expect("the competing confirm is what the store keeps");
    assert_eq!(
        raced.aggregate_version.0, 1,
        "the run must leave the competing confirm untouched"
    );
}

// ── Row concurrency (live-test finding: apply duration) ────────────────────
//
// Measured against a real single-node SierraDB: an `EAPPEND` returns only once
// its partition watermark is confirmed, and the confirmation loop batches. Eight
// concurrent appends were confirmed inside one ~0.3 s tick, while the same eight
// appends serially paid up to ~2 s each — so the row loop must not dispatch one
// row at a time. These tests pin that structurally, never by timing.

#[tokio::test]
async fn rows_dispatch_concurrently_up_to_the_bound_and_keep_plan_order() {
    let queue = Arc::new(FakeQueue::default());
    let mappings = Arc::new(FakeMappings::default());
    let commands = Arc::new(FakeSceneCommands::default());
    let worker = script_apply_worker(
        Arc::clone(&commands),
        Arc::clone(&mappings),
        Arc::clone(&queue),
    );

    const ROWS: usize = 4;
    const _: () = assert!(ROWS <= super::workers::APPLY_ROW_CONCURRENCY);

    let preview = ScriptContext {
        block_number: None,
        title: Some("concurrency fixture".to_owned()),
        scenes: (0..ROWS)
            .map(|index| DraftScene {
                draft_ref: format!("row-{index}"),
                scene_number: Some(u32::try_from(index + 1).expect("row index fits u32")),
                ..Default::default()
            })
            .collect(),
        uncertainties: Vec::new(),
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let decisions: Vec<ApplyMapping> = (0..ROWS)
        .map(|index| create_decision(&format!("row-{index}")))
        .collect();

    // The barrier only releases once EVERY row sits in its scene reservation.
    // A serial row loop would block on the first row forever, so passing this
    // test IS the proof that the rows run at the same time.
    mappings.arm_scene_reserve_barrier(ROWS);

    let preview_id = AiImportJobId::new();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        worker.apply_script(ApplyScriptRequest {
            continuity_selections: Vec::new(),
            acknowledged_uncertainties: Vec::new(),
            categories: Vec::new(),
            actor: UserId::from_sub("ai-test-user"),
            preview_id,
            preview: &preview,
            decisions: &decisions,
            episode_id: breakdown_core::shared::EpisodeId::new(),
            season_id: breakdown_core::shared::SeasonId::new(),
            project_id: None,
            block_id: breakdown_core::shared::BlockId::new(),
            episode_groups: Vec::new(),
            known_episodes: Vec::new(),
            shooting_days: Vec::new(),
            telemetry: None,
        }),
    )
    .await
    .expect("a serial row loop would deadlock on the barrier and time out")
    .expect("apply succeeds");

    // Every row created exactly one scene, and the summary carries them all —
    // aggregated in PLAN order (the ids themselves are derived from the draft
    // refs, so the plan's order is reproducible).
    let created = commands.created.lock().unwrap().clone();
    assert_eq!(created.len(), ROWS, "every row created exactly one scene");
    assert_eq!(
        result.applied.len(),
        ROWS,
        "each row contributes exactly one scene to the summary"
    );
    let planned: Vec<Uuid> = preview
        .scenes
        .iter()
        .map(|scene| {
            super::schedule_apply::derive_id(
                preview_id,
                &scene.draft_ref,
                breakdown_core::ai::mapping_kind::SCENE,
                breakdown_core::ai::PRIMARY_ORDINAL,
            )
        })
        .collect();
    let summarised: Vec<Uuid> = result
        .applied
        .iter()
        .map(|scene| scene.aggregate_id)
        .collect();
    assert_eq!(
        summarised, planned,
        "the summary is aggregated in PLAN order, not completion order"
    );
}

// ===========================================================================
// reasoning_effort resolution (2026-11-20 output-budget investigation,
// review finding 8)
//
// A job's paid request carries `reasoning_effort` from ONE chain: explicit
// configuration, else the curated profile, else no field. The chain used to be
// written twice (script + schedule builder), and only the wire serialization was
// tested — so removing the field from one builder, or changing the precedence,
// stayed green.
// ===========================================================================

/// The precedence matrix, tested once instead of per worker.
#[test]
fn the_effort_resolution_prefers_explicit_then_the_curated_profile() {
    use breakdown_core::ai::{ReasoningEffort, ReasoningEffortChoice};

    // An explicit level wins over the curated profile: `glm-5.3-flash` has one
    // (`low`), and the user's choice must still reach the provider.
    assert_eq!(
        super::workers::resolved_reasoning_effort(
            LlmProvider::Neuralwatt,
            "glm-5.3-flash",
            ReasoningEffortChoice::High,
        ),
        Some(ReasoningEffort::High),
        "explicit configuration beats the curated default"
    );
    // `Auto` on the profiled pair: the measured 85 % saving applies.
    assert_eq!(
        super::workers::resolved_reasoning_effort(
            LlmProvider::Neuralwatt,
            "glm-5.3-flash",
            ReasoningEffortChoice::Auto,
        ),
        Some(ReasoningEffort::Low),
        "the curated profile pins `low` for glm-5.3-flash"
    );
    // `Auto` on an unprofiled pair sends NO field at all — not an invented one.
    assert_eq!(
        super::workers::resolved_reasoning_effort(
            LlmProvider::Neuralwatt,
            "kimi-k3",
            ReasoningEffortChoice::Auto,
        ),
        None,
        "an unprofiled model gets the provider's own default"
    );
}

/// The SCRIPT request builder actually carries the resolved value (the matrix
/// above proves the rule; this proves the wiring).
#[tokio::test]
async fn the_script_worker_sends_the_resolved_reasoning_effort() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let store = Arc::new(InMemoryChunkStore::with_prefix(0));
    let mut worker = resume_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
    );
    // `deepseek-v4-flash` has no curated profile, so only the explicit level can
    // produce a wire value — which is exactly the wiring under test.
    worker.reasoning_effort = breakdown_core::ai::ReasoningEffortChoice::High;
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(&job, "w-effort", FOUR_SCENE_SCRIPT)
        .await
        .unwrap();

    let requests = worker.client.requests();
    assert!(
        !requests.is_empty(),
        "the worker must have called the model"
    );
    for request in &requests {
        assert_eq!(
            request.reasoning_effort.as_deref(),
            Some("high"),
            "every paid script request carries the configured level"
        );
    }
}

/// The SCHEDULE request builder carries it too — the second copy that used to
/// exist is what this pins.
#[tokio::test]
async fn the_schedule_worker_sends_the_resolved_reasoning_effort() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingScheduleClient::default());
    let mut worker = schedule_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&client),
    );
    worker.reasoning_effort = breakdown_core::ai::ReasoningEffortChoice::High;
    let job = schedule_job(SourceFormat::PlainText);
    worker
        .process(&job, "w-effort", b"T1\n1\n".as_slice())
        .await
        .unwrap();

    let requests = client.requests.lock().unwrap().clone();
    assert!(
        !requests.is_empty(),
        "the worker must have called the model"
    );
    for request in &requests {
        assert_eq!(
            request.reasoning_effort.as_deref(),
            Some("high"),
            "every paid schedule request carries the configured level"
        );
    }
}

/// `Auto` on an unprofiled pair sends NOTHING — a request body without the field
/// is what keeps providers that do not declare it from answering `400`.
#[tokio::test]
async fn an_unprofiled_model_sends_no_reasoning_effort_field() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingScheduleClient::default());
    let worker = schedule_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&client),
    );
    // `schedule_worker` defaults to `Auto` and `deepseek-v4-flash`.
    let job = schedule_job(SourceFormat::PlainText);
    worker
        .process(&job, "w-effort", b"T1\n1\n".as_slice())
        .await
        .unwrap();

    let requests = client.requests.lock().unwrap().clone();
    assert!(!requests.is_empty());
    assert_eq!(requests[0].reasoning_effort, None);
}

// ===========================================================================
// Issue #960 — page-streaming multimodal PDF schedule extraction
// ===========================================================================

/// Vision client that records every multimodal page call and returns a fixed
/// per-page extraction, so the worker's page loop can be driven without a
/// network call.
#[derive(Clone, Default)]
struct RecordingVisionScheduleClient {
    page_numbers: Arc<Mutex<Vec<u32>>>,
    contexts: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl LlmClient for RecordingVisionScheduleClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "RecordingVisionScheduleClient only extracts schedule pages",
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        // The legacy rollback target exercises the flat-text path.
        Ok(LlmCallOutcome::new(
            ShootingSchedule {
                block_id: None,
                rows: vec![ShootingScheduleRow {
                    row_ref: "flat-0".to_owned(),
                    scene_number: Some(1),
                    episode_number: None,
                    shooting_day_label: Some("T1".to_owned()),
                    date: None,
                    location: None,
                    order: None,
                    shooting_day_score: None,
                    shot_suffix: None,
                    cast_refs: Vec::new(),
                }],
                cast_legend: BTreeMap::default(),
            },
            LlmCallUsage::default(),
        ))
    }

    async fn chat_vision_constrained(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::SchedulePageExtraction>, DomainError> {
        assert!(
            request
                .page
                .png_bytes
                .starts_with(&[0x89, b'P', b'N', b'G']),
            "page {} must carry a PNG",
            request.page.page_number
        );
        assert!(
            request.user_context.contains("<carry-over"),
            "page {} must carry the carry-over context",
            request.page.page_number
        );
        self.page_numbers
            .lock()
            .unwrap()
            .push(request.page.page_number);
        self.contexts
            .lock()
            .unwrap()
            .push(request.user_context.clone());
        Ok(LlmCallOutcome::new(
            breakdown_core::ai::SchedulePageExtraction {
                legend_entries: Vec::new(),
                rows: vec![breakdown_core::ai::SchedulePageRow {
                    row_ref: format!("page-{}", request.page.page_number),
                    scene_ref: Some(format!("294.{}", request.page.page_number)),
                    shooting_day_label: Some("1. Drehtag: Mo. 18.10.2021".to_owned()),
                    date: None,
                    location: Some("KLINIKUM".to_owned()),
                    order: Some(1),
                    cast_codes: Vec::new(),
                }],
                end_of_page_shooting_day_label: None,
                end_of_page_date: None,
            },
            LlmCallUsage::default(),
        ))
    }
}

/// A spatial PDF schedule is extracted PAGE BY PAGE through the multimodal
/// vision seam (issue #960): one `chat_vision_constrained` call per page, each
/// carrying the carry-over context, with rows merged through `ScheduleCarryOver`.
///
/// Skipped silently when Poppler is unavailable (same contract as the spatial
/// adapter tests).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_worker_streams_a_spatial_pdf_page_by_page_through_vision() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingVisionScheduleClient::default());
    let previews_handle = Arc::clone(&previews);
    let worker = ScheduleImportWorker {
        queue,
        client: Arc::clone(&client),
        previews: previews_handle as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture prompt".to_owned(),
        // CodeRabbit review, PR #967: the flat branch's prompt (unused here).
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let handle = worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await
        .expect("a spatial PDF schedule must stream through the vision seam");

    let seen_pages = client.page_numbers.lock().unwrap().clone();
    assert_eq!(
        seen_pages,
        vec![1],
        "the one-page fixture must produce exactly one page call"
    );
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ShootingSchedule = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(preview.rows[0].row_ref, "page-1");
    assert_eq!(preview.rows[0].episode_number, Some(294));
    assert_eq!(preview.rows[0].scene_number, Some(1));
    assert_eq!(
        preview.rows[0].shooting_day_label.as_deref(),
        Some("1. Drehtag: Mo. 18.10.2021")
    );
}

/// Issue #970 (CodeRabbit review, PR #967): when the breaker holds the job
/// AFTER page 1 succeeded, page 1's billed usage travels with the failure and
/// is persisted on the job row BEFORE the hold — a re-drive resumes the
/// accounting instead of losing the paid call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_breaker_hold_persists_the_billed_pages_usage() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // The breaker starts CLOSED (page 1 is billed) and the client OPENS it
    // during the page-2 call, so the hold happens AFTER a billed page — the
    // exact accounting-loss shape of issue #970.
    let client = Arc::new(HoldOnSecondPageVisionClient {
        page_numbers: Arc::default(),
        queue_state: Arc::clone(&queue.state),
    });
    let worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::clone(&client),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let result = worker
        .process(&job, "test-worker", &two_page_pdf())
        .await
        .expect("a hold is not a failure");

    assert_eq!(result, "", "a hold returns no preview handle");
    assert!(
        queue.state.lock().unwrap().failed.is_empty(),
        "a hold is not a failure"
    );
    assert_eq!(queue.holds().len(), 1, "the job is held");
    let recorded = queue.partial_usage();
    assert_eq!(
        recorded.len(),
        1,
        "the pages billed before the hold are persisted once"
    );
    assert_eq!(recorded[0].tokens_in, 100, "page 1's billed usage");
    assert_eq!(recorded[0].tokens_out, 40);
}

/// Vision client for the failed-ownership-read ledger test: every page answers
/// a valid extraction WITH usage, so a duplicated ledger append is observable.
struct BilledPageVisionClient;

#[async_trait]
impl LlmClient for BilledPageVisionClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "BilledPageVisionClient only extracts schedule pages",
        ))
    }

    async fn chat_vision_constrained(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::SchedulePageExtraction>, DomainError> {
        Ok(LlmCallOutcome::new(
            breakdown_core::ai::SchedulePageExtraction {
                legend_entries: Vec::new(),
                rows: vec![breakdown_core::ai::SchedulePageRow {
                    row_ref: format!("page-{}", request.page.page_number),
                    scene_ref: Some(format!("294.{}", request.page.page_number)),
                    shooting_day_label: Some("1. Drehtag: Mo. 18.10.2021".to_owned()),
                    date: None,
                    location: Some("KLINIKUM".to_owned()),
                    order: Some(1),
                    cast_codes: Vec::new(),
                }],
                end_of_page_shooting_day_label: None,
                end_of_page_date: None,
            },
            breakdown_core::ai::LlmCallUsage {
                tokens_in: 100,
                tokens_out: 40,
                cached_tokens_in: 0,
                energy_millijoules: 0,
            },
        ))
    }
}

/// CodeRabbit review, PR #1201 (issue #1188): when the ownership read fails
/// after page 1 was billed and its ledger append landed, the failure must NOT
/// carry page 1's usage again. The failure handler appends whatever it is
/// handed under a FRESH key, so re-carrying `page_calls` would record page 1
/// twice and every later cost snapshot of the job would inherit the duplicate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_guards_failed_ownership_read_carries_no_already_persisted_usage() {
    let queue = Arc::new(FakeQueue::default());
    // Flip `claim_is_held` into a failed read on the FIRST accepted ledger
    // append: page 1 is paid for and persisted before page 2's guard asks.
    queue.state.lock().unwrap().fail_claim_after_append = true;
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::new(BilledPageVisionClient),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let error = worker
        .process(&job, "test-worker", &two_page_pdf())
        .await
        .expect_err("a failed ownership read must fail the attempt, not complete it");
    assert!(
        matches!(error, DomainError::ServiceUnavailable { .. }),
        "the read error keeps its own classification: {error:?}"
    );
    let recorded = queue.partial_usage();
    assert_eq!(
        recorded.len(),
        1,
        "page 1's paid request was already on the ledger — the guard failure must not append it a second time"
    );
    assert_eq!(recorded[0].tokens_in, 100);
    assert_eq!(recorded[0].tokens_out, 40);
}

/// Vision client: page 1 answers a valid extraction WITH usage, page 2
/// returns the breaker sentinel — the exact hold-after-a-billed-page shape.
#[derive(Clone)]
struct HoldOnSecondPageVisionClient {
    page_numbers: Arc<Mutex<Vec<u32>>>,
    /// The fake queue's state: the client opens the breaker during the page-2
    /// call, so the hold (with its `retry_at`) follows a BILLED page.
    queue_state: Arc<Mutex<FakeQueueState>>,
}

#[async_trait]
impl LlmClient for HoldOnSecondPageVisionClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "HoldOnSecondPageVisionClient only extracts schedule pages",
        ))
    }

    async fn chat_vision_constrained(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::SchedulePageExtraction>, DomainError> {
        self.page_numbers
            .lock()
            .unwrap()
            .push(request.page.page_number);
        if request.page.page_number > 1 {
            // Open the breaker with a probe time BEFORE failing, so the
            // hold that follows parks the job instead of releasing it.
            self.queue_state.lock().unwrap().breaker =
                Some(breakdown_core::ai::ProviderBreakerSnapshot {
                    state: breakdown_core::ai::ProviderBreakerState::Open,
                    consecutive_failures: 3,
                    flap_count: 0,
                    retry_at: Some(Timestamp::now() + SignedDuration::from_mins(5)),
                    trial_job: None,
                });
        }
        if request.page.page_number == 1 {
            Ok(LlmCallOutcome::new(
                breakdown_core::ai::SchedulePageExtraction {
                    legend_entries: Vec::new(),
                    rows: vec![breakdown_core::ai::SchedulePageRow {
                        row_ref: "300.33".into(),
                        scene_ref: Some("300.33".into()),
                        shooting_day_label: None,
                        date: None,
                        location: None,
                        order: Some(1),
                        cast_codes: Vec::new(),
                    }],
                    end_of_page_shooting_day_label: None,
                    end_of_page_date: None,
                },
                breakdown_core::ai::LlmCallUsage {
                    tokens_in: 100,
                    tokens_out: 40,
                    cached_tokens_in: 0,
                    energy_millijoules: 0,
                },
            ))
        } else {
            Err(super::provider_health::breaker_open_error())
        }
    }
}

/// A hand-built two-page PDF (same construction as [`tiny_script_pdf`], with
/// `/Count 2` and a second page object).
fn two_page_pdf() -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut add_object = |object: String| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(object.as_bytes());
    };
    add_object("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj".to_owned());
    add_object("2 0 obj\n<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>\nendobj".to_owned());
    add_object("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj".to_owned());
    add_object(
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj".to_owned(),
    );
    let stream = "BT /F1 12 Tf 72 720 Td (1. INT. KITCHEN - DAY) Tj ET";
    add_object(format!(
        "5 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
        stream.len(),
        stream
    ));
    add_object("6 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 7 0 R >>\nendobj".to_owned());
    let stream2 = "BT /F1 12 Tf 72 720 Td (2. INT. OFFICE - NIGHT) Tj ET";
    add_object(format!(
        "7 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
        stream2.len(),
        stream2
    ));
    let xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n0 8\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    pdf
}

/// The Ollama vision transport refuses a non-Ollama request (the local-only
/// transport has no provider-policy gate to hide behind — issue #960).
#[tokio::test]
async fn ollama_vision_rejects_non_ollama_provider() {
    use super::OllamaChatClient;
    use breakdown_core::ai::{LlmVisionPageInput, LlmVisionRequest};

    let client = OllamaChatClient::new(2, std::time::Duration::from_secs(30))
        .expect("an Ollama client builds");
    let request = LlmVisionRequest {
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture".to_owned(),
        user_context: "fixture".to_owned(),
        page: LlmVisionPageInput {
            page_number: 1,
            png_bytes: Vec::new(),
            spatial_text_hint: None,
        },
        max_tokens: 1024,
        response_schema: None,
        reasoning_effort: None,
        zdr_attested: false,
    };
    let error = client
        .chat_vision_constrained(&request)
        .await
        .expect_err("a misrouted vision request must fail closed");
    assert!(
        error.to_string().contains("non-Ollama"),
        "unexpected error: {error}"
    );
}

/// Issue #970 round-8 regression (CodeRabbit review, PR #967): a FAILED
/// `recorded_usage` read propagates BEFORE any paid call — the worker must not
/// continue from zero, because the completion-time overwrite would erase the
/// persisted total.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_usage_read_fails_the_job_before_any_paid_call() {
    let queue = Arc::new(FakeQueue::default());
    queue.state.lock().unwrap().fail_recorded_usage = true;
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let client = Arc::new(RecordingVisionScheduleClient::default());
    let worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::clone(&client),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let result = worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await;

    assert!(
        result.is_err(),
        "the failed usage read must fail the job: {result:?}"
    );
    assert!(
        client.page_numbers.lock().unwrap().is_empty(),
        "no paid page call may start on an unknown accounting state"
    );
    assert!(queue.state.lock().unwrap().failed.is_empty());
}

/// Issue #970 (CodeRabbit review, PR #967 round 9): a FAILED outer attempt
/// whose billed usage rides the error, followed by a SUCCESSFUL retry, keeps
/// BOTH usages exactly once — and a later hold persists the sum, never a
/// duplicate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successful_retry_after_a_billed_failure_counts_usage_once() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // The breaker starts CLOSED (page 1 is billed across two attempts) and
    // the client OPENS it during the page-2 call, so the hold follows billed
    // work — the exact accounting shape of issue #970.
    let client = Arc::new(BilledRetryThenHoldVisionClient {
        calls: Arc::default(),
        queue_state: Arc::clone(&queue.state),
    });
    let worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::clone(&client),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let result = worker
        .process(&job, "test-worker", &two_page_pdf())
        .await
        .expect("a hold is not a failure");

    assert_eq!(result, "", "a hold returns no preview handle");
    let recorded = queue.partial_usage();
    // One ledger entry per PAID REQUEST (issue #970, CodeRabbit review PR #967
    // round 13): the discarded first attempt's answer (30) and the successful
    // retry (100) stay separate, so the #794 energy cap can price each on its
    // own.
    assert_eq!(
        recorded
            .iter()
            .map(|call| call.tokens_in)
            .collect::<Vec<_>>(),
        vec![30, 100],
        "failed attempt and successful retry, exactly once each: {recorded:?}"
    );
}

/// Vision client: page 1 fails ONCE with a transient billed error, then
/// succeeds; page 2 returns the breaker sentinel.
#[derive(Clone)]
struct BilledRetryThenHoldVisionClient {
    calls: Arc<Mutex<Vec<u32>>>,
    /// The fake queue's state: the client opens the breaker during the
    /// page-2 call, so the hold (with its `retry_at`) follows billed work.
    queue_state: Arc<Mutex<FakeQueueState>>,
}

#[async_trait]
impl LlmClient for BilledRetryThenHoldVisionClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "BilledRetryThenHoldVisionClient only extracts schedule pages",
        ))
    }

    async fn chat_vision_constrained(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::SchedulePageExtraction>, DomainError> {
        let call = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(request.page.page_number);
            calls.len()
        };
        if request.page.page_number > 1 {
            // Open the breaker with a probe time BEFORE failing, so the
            // hold that follows parks the job instead of releasing it.
            self.queue_state.lock().unwrap().breaker =
                Some(breakdown_core::ai::ProviderBreakerSnapshot {
                    state: breakdown_core::ai::ProviderBreakerState::Open,
                    consecutive_failures: 3,
                    flap_count: 0,
                    retry_at: Some(Timestamp::now() + SignedDuration::from_mins(5)),
                    trial_job: None,
                });
            return Err(super::provider_health::breaker_open_error());
        }
        if call == 1 {
            // First attempt of page 1: transient provider failure that still
            // billed tokens (a truncated answer the attempt discards).
            return Err(
                DomainError::llm_provider_unavailable("LLM provider returned HTTP 503")
                    .with_billed_usage(vec![breakdown_core::ai::LlmCallUsage {
                        tokens_in: 30,
                        tokens_out: 0,
                        cached_tokens_in: 0,
                        energy_millijoules: 0,
                    }]),
            );
        }
        Ok(LlmCallOutcome::new(
            breakdown_core::ai::SchedulePageExtraction {
                legend_entries: Vec::new(),
                rows: vec![breakdown_core::ai::SchedulePageRow {
                    row_ref: "300.33".into(),
                    scene_ref: Some("300.33".into()),
                    shooting_day_label: None,
                    date: None,
                    location: None,
                    order: Some(1),
                    cast_codes: Vec::new(),
                }],
                end_of_page_shooting_day_label: None,
                end_of_page_date: None,
            },
            breakdown_core::ai::LlmCallUsage {
                tokens_in: 100,
                tokens_out: 40,
                cached_tokens_in: 0,
                energy_millijoules: 0,
            },
        ))
    }
}

/// Issue #970 (CodeRabbit review, PR #967 round 10): a terminal
/// (non-breaker) failure whose error carries billed usage persists it on the
/// RUNNING job row BEFORE `mark_failed` — the dead-letter path keeps the
/// accounting of the billed responses the attempt discarded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_failure_persists_its_carried_usage() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // Page 1: a terminal Validation failure that carries billed usage.
    let client = Arc::new(TerminalBilledValidationClient::default());
    let worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::clone(&client),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "qwen3-vl".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let result = worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await;

    assert!(result.is_err(), "the terminal failure surfaces");
    // The usage is persisted on the RUNNING row before the failure propagates
    // (the worker loop's handler performs the terminal `mark_failed`).
    let recorded = queue.partial_usage();
    assert_eq!(
        recorded.len(),
        1,
        "the carried usage is persisted before the failure: {recorded:?}"
    );
    assert_eq!(recorded[0].tokens_in, 60);
}

/// Issue #970 round-13 regression (CodeRabbit review, PR #967): the re-drive
/// seeds the job row's **per-request billed-call ledger**, so the #794 energy
/// cap still applies per request after a hold.
///
/// The rate card is 1 nano/token and 1 nano/mJ (`input = 1_000_000` nano per
/// million tokens, `energy = 3_600_000_000` nano per kWh), which makes the two
/// hypotheses arithmetically distinguishable:
///
/// * per request: `min(1_000, 100) + min(10, 5_000)` = **110** nano;
/// * one aggregate entry: `min(1_010 token, 5_100 raw)` = **1_010** nano.
#[tokio::test]
async fn a_re_drive_prices_the_seeded_ledger_per_request() {
    let queue = Arc::new(FakeQueue::default());
    // The billed-call ledger of the attempt that held: two PAID requests, the
    // first energy-light (its energy stays uncapped), the second token-light
    // (its energy is capped hard).
    queue.seed_billed_call(
        LlmProvider::Neuralwatt,
        "deepseek-v4-flash",
        LlmCallUsage {
            tokens_in: 1_000,
            energy_millijoules: 100,
            ..LlmCallUsage::default()
        },
    );
    queue.seed_billed_call(
        LlmProvider::Neuralwatt,
        "deepseek-v4-flash",
        LlmCallUsage {
            tokens_in: 10,
            energy_millijoules: 5_000,
            ..LlmCallUsage::default()
        },
    );
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        chunks: None,
        queue: Arc::clone(&queue),
        // A zero-usage answer keeps the seeded ledger the only priced usage.
        client: Arc::new(ZeroUsageScriptClient),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: Some(Arc::new(MapPricingRepo::default().with_row(
            LlmProvider::Neuralwatt,
            "deepseek-v4-flash",
            pricing_at(
                1_000_000,     // 1 nano per token
                1_000_000,     // 1 nano per output token
                3_600_000_000, // 1 nano per mJ
                breakdown_core::ai::PricingSource::CuratedSeed,
            ),
        ))),
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let telemetry = the_only_telemetry(&queue);
    let cost = telemetry.cost.expect("cost snapshot recorded");
    let energy = cost.energy_cost.as_ref().expect("extraction energy cost");
    assert_eq!(
        energy.raw_energy_nano, 5_100,
        "the uncapped figure is the sum over the requests"
    );
    assert_eq!(
        energy.effective_capped_nano, 110,
        "the cap is applied per request, never to the summed seed"
    );
    assert!(energy.capped_by_token_cost);
    // The token figure stays the aggregate one, priced once over the sum
    // (issue #794).
    let token = cost.token_cost.as_ref().expect("extraction token cost");
    assert_eq!(token.tokens_in, 1_010);
    assert_eq!(token.total_nano, 1_010);
}

/// Issue #970 round-14 regression (CodeRabbit review, PR #967): the re-drive may
/// run under a DIFFERENT `(provider, model)` than the attempt that billed the
/// persisted requests, so the ledger carries the pair with every request and the
/// completion snapshot prices each group with its own rate card.
///
/// CodeRabbit's example: 100 prior tokens at 1 nano/token plus 50 new tokens at
/// 10 nano/token cost **600** nano. Pricing everything with the current card
/// would report 1_500.
///
/// The detail blocks (rates) are withheld for a mixed job — one rate set cannot
/// describe two cards — while the summed figure stays the component total.
#[tokio::test]
async fn a_re_drive_prices_each_billed_pair_with_its_own_rate_card() {
    let queue = Arc::new(FakeQueue::default());
    // The held attempt billed 100 tokens with EURouter `cheap-model`.
    queue.seed_billed_call(
        LlmProvider::EURouter,
        "cheap-model",
        LlmCallUsage {
            tokens_in: 100,
            ..LlmCallUsage::default()
        },
    );
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let pricing = Arc::new(
        MapPricingRepo::default()
            // 1 nano per token.
            .with_row(
                LlmProvider::EURouter,
                "cheap-model",
                pricing_at(
                    1_000_000,
                    1_000_000,
                    3_600_000_000,
                    breakdown_core::ai::PricingSource::CuratedSeed,
                ),
            )
            // 10 nano per token — the pair this re-drive runs on.
            .with_row(
                LlmProvider::Neuralwatt,
                "deepseek-v4-flash",
                pricing_at(
                    10_000_000,
                    10_000_000,
                    3_600_000_000,
                    breakdown_core::ai::PricingSource::CuratedSeed,
                ),
            ),
    );
    let worker = ScriptImportWorker {
        chunks: None,
        queue: Arc::clone(&queue),
        // `CountingScriptClient` answers every chunk with 50 tokens.
        client: Arc::new(CountingScriptClient::default()),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: Some(pricing),
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen repariert das Auto.",
        )
        .await
        .unwrap();

    let telemetry = the_only_telemetry(&queue);
    assert_eq!(
        telemetry.tokens_in, 150,
        "both attempts' tokens are the job total"
    );
    let cost = telemetry.cost.expect("cost snapshot recorded");
    assert_eq!(cost.status, breakdown_core::ai::CostStatus::Known);
    assert_eq!(
        cost.total.total_nano,
        Some(600),
        "100 x 1 nano (EURouter cheap-model) + 50 x 10 nano (Neuralwatt          deepseek-v4-flash): each group on its own card"
    );
    assert_eq!(
        cost.token_cost, None,
        "no single rate set describes two cards"
    );
    assert_eq!(cost.energy_cost, None);
}

/// Issue #970 round-14 regression (CodeRabbit review, PR #967): a transient
/// database error on the successful call's ledger append must not drop a paid
/// request. The append is retried with ONE stable key (so a commit whose
/// acknowledgement was lost cannot double-add it), and only after the bound does
/// the job fail.
#[tokio::test]
async fn a_transient_ledger_append_failure_is_retried_and_keeps_the_usage() {
    let queue = Arc::new(FakeQueue::default());
    // The first two attempts fail, the third lands.
    queue.state.lock().unwrap().fail_appends = 2;
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        chunks: None,
        queue: Arc::clone(&queue),
        // 50 billed tokens per call.
        client: Arc::new(CountingScriptClient::default()),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. WERKSTATT - TAG\nBen repariert das Auto.",
        )
        .await
        .expect("a transient append failure is retried, not propagated");

    let state = queue.state.lock().unwrap();
    assert_eq!(
        state.append_attempts, 3,
        "two failures then the retry that lands"
    );
    assert_eq!(
        state.partial_usage,
        vec![LlmCallUsage {
            tokens_in: 50,
            ..LlmCallUsage::default()
        }],
        "the paid request reaches the ledger exactly once"
    );
    drop(state);
    assert_eq!(the_only_telemetry(&queue).tokens_in, 50);
}

/// Script client that bills nothing: the seeded ledger is the only usage in the
/// test above.
#[derive(Clone, Default)]
struct ZeroUsageScriptClient;

#[async_trait]
impl LlmClient for ZeroUsageScriptClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                scenes: vec![DraftScene {
                    summary: Some("zero-usage call".to_owned()),
                    ..Default::default()
                }],
                ..ScriptContext::default()
            },
            LlmCallUsage::default(),
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "ZeroUsageScriptClient only extracts scripts",
        ))
    }
}

/// Issue #970 round-13 regression (CodeRabbit review, PR #967): a worker that
/// died between its completion-time telemetry write and `mark_succeeded` must
/// not be counted twice by the re-drive.
///
/// The old seed read the completion-time counters, which already covered the
/// whole job, and the stored chunks then replayed their usage ON TOP — a
/// 100-token chunk came back as 200. Now the seed is the ledger (the crashed
/// attempt's paid requests, appended before each chunk was stored) and the
/// stored chunks replay their payload only: 200 seeded + 2 × 50 fresh = 300,
/// never 500.
///
/// The zero-fresh-call variant of the same window (a COMPLETE chunk set, so the
/// re-drive pays for nothing) is
/// [`a_completion_total_from_before_the_crash_is_reported_once`] — issue #971.
#[tokio::test]
async fn a_crashed_attempts_completion_total_is_not_counted_twice() {
    let queue = Arc::new(FakeQueue::default());
    // The crashed attempt appended both paid requests to the row's ledger
    // before storing the chunks; its completion telemetry may or may not have
    // landed — the re-drive must not care either way.
    let prior = LlmCallUsage {
        tokens_in: 100,
        ..LlmCallUsage::default()
    };
    queue.seed_billed_call(LlmProvider::Neuralwatt, "deepseek-v4-flash", prior);
    queue.seed_billed_call(LlmProvider::Neuralwatt, "deepseek-v4-flash", prior);
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let store = Arc::new(InMemoryChunkStore::with_prefix(2));
    let worker = resume_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
    );
    let job = script_job(AiImportJobId::new());
    worker
        .process_text(&job, "test-worker", FOUR_SCENE_SCRIPT)
        .await
        .unwrap();

    let telemetry = the_only_telemetry(&queue);
    assert_eq!(
        telemetry.tokens_in, 300,
        "2 × 100 seeded + 2 × 50 fresh: the stored chunks are not re-counted"
    );
}

/// Issue #971 regression (CodeRabbit review, PR #967 round 8): the PURE
/// reproduction of the crash window — every chunk was stored by the attempt that
/// then wrote its completion total (100 tokens for the job) and died before
/// `mark_succeeded`.
///
/// The re-drive therefore pays for nothing (the chunk set is complete), but it
/// still replays all four stored chunks. Seeding the row's completion total and
/// adding the replay back — the arithmetic the issue reported — answers 200 for
/// 100 billed tokens. The ledger seed plus payload-only replay answers 100: the
/// completion counters are never read back, so the window between the two
/// writes cannot double anything (Option A of the issue; shipped with #970's
/// `billed_calls` column, so Option B's atomic write is not needed).
///
/// The fixture models BOTH halves of the crashed row — the ledger (4 × 25) and
/// the landed completion total (`job.telemetry.tokens_in = 100`) — because a
/// regression that starts reading the counters back is only visible when the
/// job carries one (CodeRabbit review, PR #972): with `telemetry: None` the
/// test would report 100 either way.
#[tokio::test]
async fn a_completion_total_from_before_the_crash_is_reported_once() {
    let queue = Arc::new(FakeQueue::default());
    // Four chunks of 25 tokens: the crashed attempt billed 100 in total and
    // appended each request to the row's ledger before storing its chunk.
    let prior = LlmCallUsage {
        tokens_in: 25,
        ..LlmCallUsage::default()
    };
    for _ in 0..4 {
        queue.seed_billed_call(LlmProvider::Neuralwatt, "deepseek-v4-flash", prior);
    }
    // The completion write of that attempt DID land, so the reclaimed row still
    // carries its total. Reading it back on top of the ledger is the regression
    // this test has to catch: it would answer 200.
    let mut job = script_job(AiImportJobId::new());
    job.telemetry = Some(JobTelemetrySummary {
        tokens_in: 100,
        ..JobTelemetrySummary::default()
    });
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // The COMPLETE chunk set — the crashed attempt stored all four, so the
    // re-drive has no paid work left (issue #871 D-B6).
    let store = Arc::new(InMemoryChunkStore::with_prefix_tokens(4, 25));
    let worker = resume_worker(
        Arc::clone(&queue),
        Arc::clone(&previews),
        Arc::clone(&store),
    );
    let handle = worker
        .process_text(&job, "test-worker", FOUR_SCENE_SCRIPT)
        .await
        .unwrap();

    assert!(
        worker.client.calls().is_empty(),
        "a complete chunk set issues no paid call: {:?}",
        worker.client.calls()
    );
    // The stored chunks still contribute their PAYLOAD, so the preview is
    // complete — the accounting is the only thing the replay must not move.
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        preview.scenes.len(),
        4,
        "every stored chunk reaches the preview"
    );

    let telemetry = the_only_telemetry(&queue);
    assert_eq!(
        telemetry.tokens_in, 100,
        "the crashed attempt's 100 tokens are reported ONCE, never 200 (issue #971) — \
         the job row's own `telemetry.tokens_in` is not read back"
    );
    assert_eq!(
        telemetry.energy_millijoules, 0,
        "the ledger carries no energy, so the completion total carries none either"
    );
    assert_eq!(telemetry.chunk_count, 4, "the whole job is covered");
}

/// Vision client: a TERMINAL (non-breaker, non-retryable) failure that
/// carries the attempt's billed usage.
#[derive(Clone, Default)]
struct TerminalBilledValidationClient {
    page_numbers: Arc<Mutex<Vec<u32>>>,
}

#[async_trait]
impl LlmClient for TerminalBilledValidationClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "TerminalBilledValidationClient only extracts schedule pages",
        ))
    }

    async fn chat_vision_constrained(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::SchedulePageExtraction>, DomainError> {
        self.page_numbers
            .lock()
            .unwrap()
            .push(request.page.page_number);
        Err(
            DomainError::validation("unrecoverable decode failure").with_billed_usage(vec![
                breakdown_core::ai::LlmCallUsage {
                    tokens_in: 60,
                    tokens_out: 10,
                    cached_tokens_in: 0,
                    energy_millijoules: 0,
                },
            ]),
        )
    }
}

// ===========================================================================
// Issue #1013 — the page-image pair carries the pages, the assistant pair the
// flat text
// ===========================================================================

/// Vision client that records the `(provider, model, zdr_attested)` of every
/// multimodal page call, so a test can prove WHICH pair the worker put on the
/// wire. It refuses the flat path on purpose: a page call that leaks into the
/// assistant client (or a flat call that leaks into this one) must fail loudly.
#[derive(Clone, Default)]
struct RecordingPagePairClient {
    calls: Arc<Mutex<Vec<(LlmProvider, String, bool)>>>,
}

#[async_trait]
impl LlmClient for RecordingPagePairClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "RecordingPagePairClient only extracts schedule pages",
        ))
    }

    async fn extract_schedule(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        Err(DomainError::validation(
            "the flat-text path must never reach the page-image client (issue #1013)",
        ))
    }

    async fn chat_vision_constrained(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::SchedulePageExtraction>, DomainError> {
        self.calls.lock().unwrap().push((
            request.provider,
            request.model.clone(),
            request.zdr_attested,
        ));
        Ok(LlmCallOutcome::new(
            breakdown_core::ai::SchedulePageExtraction {
                legend_entries: Vec::new(),
                rows: vec![breakdown_core::ai::SchedulePageRow {
                    row_ref: format!("page-{}", request.page.page_number),
                    scene_ref: Some(format!("294.{}", request.page.page_number)),
                    shooting_day_label: Some("1. Drehtag: Mo. 18.10.2021".to_owned()),
                    date: None,
                    location: Some("KLINIKUM".to_owned()),
                    order: Some(1),
                    cast_codes: Vec::new(),
                }],
                end_of_page_shooting_day_label: None,
                end_of_page_date: None,
            },
            // One million input tokens per page call, so a cost assertion has a
            // countable figure (issue #1013, criterion 5).
            LlmCallUsage {
                tokens_in: 1_000_000,
                ..LlmCallUsage::default()
            },
        ))
    }
}

/// Acceptance criterion 2 of issue #1013, direction A: with a vision slot
/// configured, every PAGE goes to the vision pair and the assistant (text)
/// client is never asked to carry an image — the exact defect the slot fixes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_pages_go_to_the_vision_pair_and_never_to_the_assistant_client() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    // The assistant pair is a TEXT-only client: it would reject an image call.
    let assistant = Arc::new(RecordingVisionScheduleClient::default());
    let page_pair = Arc::new(RecordingPagePairClient::default());
    let worker = ScheduleImportWorker {
        queue,
        client: Arc::clone(&assistant),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        // Issue #1013: the page-image pair, on a different provider with its own
        // (attested) account.
        vision: Some(super::ScheduleVision {
            client: Arc::clone(&page_pair) as Arc<dyn LlmClient>,
            provider: LlmProvider::Ovhcloud,
            model: "qwen3-vl-30b-a3b".to_owned(),
            zdr_attested: true,
        }),
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::Pdf);

    let handle = worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await
        .expect("a spatial PDF schedule must stream through the vision seam");
    assert!(!handle.is_empty());

    let calls = page_pair.calls.lock().unwrap().clone();
    assert!(
        !calls.is_empty(),
        "the configured vision pair must serve the pages"
    );
    for (provider, model, zdr_attested) in calls {
        assert_eq!(provider, LlmProvider::Ovhcloud);
        assert_eq!(model, "qwen3-vl-30b-a3b");
        assert!(
            zdr_attested,
            "the VISION account's attestation must travel, not the assistant's"
        );
    }
    // Direction B of the same criterion: the assistant client saw no page.
    assert!(
        assistant.page_numbers.lock().unwrap().is_empty(),
        "a page image must never reach the assistant (text) client"
    );
}

/// Acceptance criterion 2 of issue #1013, direction B: the FLAT-text path keeps
/// the assistant pair even when a vision slot is configured — the vision client
/// must stay completely unused (its `extract_schedule` errors on purpose).
#[tokio::test]
async fn flat_text_schedule_keeps_the_assistant_pair_with_a_vision_slot_configured() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let assistant = Arc::new(RecordingScheduleClient::default());
    let page_pair = Arc::new(RecordingPagePairClient::default());
    let worker = ScheduleImportWorker {
        queue: Arc::clone(&queue),
        client: Arc::clone(&assistant),
        previews: previews as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        flat_prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision: Some(super::ScheduleVision {
            client: Arc::clone(&page_pair) as Arc<dyn LlmClient>,
            provider: LlmProvider::Ovhcloud,
            model: "qwen3-vl-30b-a3b".to_owned(),
            zdr_attested: false,
        }),
        zdr_attested: false,
    };
    let job = schedule_job(SourceFormat::PlainText);

    worker
        .process(&job, "test-worker", b"1 T1 KLINIKUM\n".as_slice())
        .await
        .expect("the flat-text path must run on the assistant pair");

    let flat_requests = assistant.requests.lock().unwrap().clone();
    assert!(
        !flat_requests.is_empty(),
        "the flat path must call the assistant client"
    );
    for request in flat_requests {
        assert_eq!(request.provider, LlmProvider::Neuralwatt);
        assert_eq!(request.model, "deepseek-v4-flash");
    }
    assert!(
        page_pair.calls.lock().unwrap().is_empty(),
        "the page-image pair must not be touched by flat text"
    );
    assert!(
        queue.state.lock().unwrap().succeeded.contains(&job.id),
        "the job must still succeed"
    );
}

/// Issue #1013 (review): one shared predicate decides whether a schedule job
/// sends PAGE IMAGES, and both consumers must agree on it — the worker's
/// extraction path (which transport carries the pages) and the worker loop
/// (whether a page transport has to be resolved at all before the worker is
/// built). A job that does not stream must never make the loop resolve — and
/// fail on — a vision credential it will not use.
///
/// Issue #1024 removed the last parser that could not render pages, so the
/// predicate is now purely about the SOURCE FORMAT: every PDF adapter renders,
/// neither CSV nor plain text ever sends an image.
#[test]
fn page_image_streaming_has_exactly_one_definition() {
    assert!(
        super::workers::streams_page_images(SourceFormat::Pdf),
        "a PDF is the ONLY shape that streams page images"
    );
    for format in [SourceFormat::PlainText, SourceFormat::Csv] {
        assert!(
            !super::workers::streams_page_images(format),
            "{format:?} never sends a page image"
        );
    }
}

/// Acceptance criterion 5 of issue #1013: the page calls are priced from the
/// VISION pair's own rate card, and an unpriced vision pair degrades the
/// snapshot to `unknown` instead of borrowing the assistant pair's price.
///
/// Both halves matter: pricing the pages with the text row would silently
/// under- (or over-) report a Drehplan import, and a fabricated zero would be
/// worse than an honest "unknown".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_prices_page_calls_with_the_vision_pairs_own_rate_card() {
    fn page_worker(
        pricing: Arc<dyn breakdown_core::ai::AiModelPricingRepository>,
        page_pair: Arc<RecordingPagePairClient>,
    ) -> ScheduleImportWorker<FakeQueue, RecordingVisionScheduleClient, PdfInspectorExtractor> {
        ScheduleImportWorker {
            queue: Arc::new(FakeQueue::default()),
            client: Arc::new(RecordingVisionScheduleClient::default()),
            previews: Arc::new(MemoryAiPreviewStore::default()) as Arc<dyn AiPreviewStore>,
            extractor: PdfInspectorExtractor::default(),
            provider: LlmProvider::Neuralwatt,
            model: "deepseek-v4-flash".to_owned(),
            prompt: "fixture prompt".to_owned(),
            flat_prompt: "fixture prompt".to_owned(),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            bounds: AiImportBounds::default(),
            pricing: Some(pricing),
            decision: None,
            vision: Some(super::ScheduleVision {
                client: page_pair,
                provider: LlmProvider::Ovhcloud,
                model: "qwen3-vl-30b-a3b".to_owned(),
                zdr_attested: false,
            }),
            zdr_attested: false,
        }
    }

    // Both rows exist and DELIBERATELY differ: the assistant row bills 1 USD per
    // million input tokens, the vision row 2 USD. A page call therefore costs
    // 2_000_000_000 nano — pricing it with the assistant's row would halve it.
    let both = MapPricingRepo::default()
        .with_row(
            LlmProvider::Neuralwatt,
            "deepseek-v4-flash",
            pricing_at(
                1_000_000_000,
                0,
                0,
                breakdown_core::ai::PricingSource::CuratedSeed,
            ),
        )
        .with_row(
            LlmProvider::Ovhcloud,
            "qwen3-vl-30b-a3b",
            pricing_at(
                2_000_000_000,
                0,
                0,
                breakdown_core::ai::PricingSource::CuratedSeed,
            ),
        );
    let page_pair = Arc::new(RecordingPagePairClient::default());
    let worker = page_worker(Arc::new(both), Arc::clone(&page_pair));
    let job = schedule_job(SourceFormat::Pdf);
    worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await
        .expect("the page path must run");
    let page_calls = page_pair.calls.lock().unwrap().len() as i64;
    assert!(page_calls > 0, "the fixture must bill at least one page");
    let cost = worker
        .queue
        .state
        .lock()
        .unwrap()
        .telemetry
        .last()
        .and_then(|telemetry| telemetry.cost.clone())
        .expect("the schedule path records a cost snapshot");
    assert_eq!(cost.status, breakdown_core::ai::CostStatus::Known);
    assert_eq!(
        cost.total.total_nano,
        Some(page_calls * 2_000_000_000),
        "every page is priced from the VISION row (2 USD/M), not the assistant's (1 USD/M)"
    );

    // Only the ASSISTANT row exists: the vision group has no rate card, so the
    // extraction component is honestly `unknown` — never the assistant's price.
    let assistant_only = MapPricingRepo::default().with_row(
        LlmProvider::Neuralwatt,
        "deepseek-v4-flash",
        pricing_at(
            1_000_000_000,
            0,
            0,
            breakdown_core::ai::PricingSource::CuratedSeed,
        ),
    );
    let page_pair = Arc::new(RecordingPagePairClient::default());
    let worker = page_worker(Arc::new(assistant_only), page_pair);
    let job = schedule_job(SourceFormat::Pdf);
    worker
        .process(&job, "test-worker", &tiny_script_pdf())
        .await
        .expect("the page path must still run");
    let cost = worker
        .queue
        .state
        .lock()
        .unwrap()
        .telemetry
        .last()
        .and_then(|telemetry| telemetry.cost.clone())
        .expect("the schedule path records a cost snapshot");
    assert_eq!(
        cost.status,
        breakdown_core::ai::CostStatus::Unknown,
        "an unpriced vision pair must not be priced with the assistant's row"
    );
    assert_eq!(cost.total.total_nano, None);
}

// ===========================================================================
// Issue #1013 — the bounded VLM structural-zoning pass (fail-open)
// ===========================================================================

/// Extractor that returns a fixture document and renders a synthetic PNG, so
/// the zoning pass can be driven without Poppler. Its fingerprint is NOT the
/// legacy one, i.e. it claims to be able to render pages.
#[derive(Clone, Copy)]
struct ZoneFixtureExtractor;

impl breakdown_core::ai::DocumentStructureExtractor for ZoneFixtureExtractor {
    fn parser_fingerprint(&self) -> &'static str {
        "zone-fixture-v1"
    }

    async fn extract(
        &self,
        _bytes: &[u8],
        _options: breakdown_core::ai::ExtractionOptions,
    ) -> Result<breakdown_core::ai::StructuredDocument, DomainError> {
        // No banner and no scene heading this build recognises: the
        // deterministic Pass 0 finds no script page and widens.
        let mut page = breakdown_core::ai::StructuredPage::new(1, 595.0, 842.0);
        page.push_block(
            breakdown_core::ai::BlockKind::Paragraph,
            breakdown_core::ai::NormalizedBBox::new(0.1, 0.2, 0.9, 0.4),
            "Ein unbekanntes Szenenformat ohne erkennbare Überschrift.",
        );
        Ok(breakdown_core::ai::StructuredDocument::new(
            "zone-fixture-v1",
            vec![page],
        ))
    }

    async fn render_page(
        &self,
        _bytes: &[u8],
        page_number: u32,
        _options: breakdown_core::ai::RenderOptions,
    ) -> Result<breakdown_core::ai::RenderedPage, DomainError> {
        Ok(breakdown_core::ai::RenderedPage {
            page_number,
            png_bytes: vec![0x89, b'P', b'N', b'G', 0, 0, 0],
        })
    }
}

/// Vision client that answers the zoning question with a fixed plan and records
/// how often it was asked.
#[derive(Clone, Default)]
struct RecordingZoneClient {
    calls: Arc<Mutex<usize>>,
    /// When set, the answer is refused — the fail-open case.
    fail: bool,
    /// When set, the answer is refused with a LOST CLAIM — the one refusal that
    /// must NOT be fail-open (CodeRabbit review, PR #1018).
    lost_claim: bool,
    /// When set, the GUARDED call answers a failed ownership read carrying
    /// `usage` (CodeRabbit review, PR #1206): must propagate, not fail open.
    guard_read_failure: bool,
    /// The usage each answer reports — non-zero so the billed-call ledger keeps
    /// the entry (a zero-usage entry is dropped by `record_attempt_usage`).
    usage: LlmCallUsage,
}

#[async_trait]
impl LlmClient for RecordingZoneClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation("zone client only labels zones"))
    }

    async fn chat_vision_zone_labels_guarded(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
        _guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::ZoneLabelAnswer>, GuardedCallError> {
        if self.guard_read_failure {
            *self.calls.lock().unwrap() += 1;
            return Err(GuardedCallError::guard(
                DomainError::service_unavailable("the ownership read failed (test)"),
                vec![self.usage],
            ));
        }
        self.chat_vision_zone_labels(request)
            .await
            .map_err(GuardedCallError::Provider)
    }

    async fn chat_vision_zone_labels(
        &self,
        request: &breakdown_core::ai::LlmVisionRequest,
    ) -> Result<LlmCallOutcome<breakdown_core::ai::ZoneLabelAnswer>, DomainError> {
        *self.calls.lock().unwrap() += 1;
        if self.lost_claim {
            return Err(DomainError::conflict(
                "worker lost its claim on the AI import job mid-processing",
            ));
        }
        if self.fail {
            return Err(DomainError::service_unavailable("zoning provider is down"));
        }
        Ok(LlmCallOutcome::new(
            breakdown_core::ai::ZoneLabelAnswer {
                pages: vec![breakdown_core::ai::ZoneLabelPage {
                    page_number: request.page.page_number,
                    zone: "script_body".to_owned(),
                    confidence: Some("high".to_owned()),
                    anchors: Vec::new(),
                }],
            },
            self.usage,
        ))
    }
}

fn zone_worker(
    client: Arc<RecordingZoneClient>,
    vision: Option<super::ScheduleVision>,
) -> ScriptImportWorker<FakeQueue, RecordingZoneClient, ZoneFixtureExtractor> {
    ScriptImportWorker {
        chunks: None,
        queue: Arc::new(FakeQueue::default()),
        client,
        previews: Arc::new(MemoryAiPreviewStore::default()) as Arc<dyn AiPreviewStore>,
        extractor: ZoneFixtureExtractor,
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds::default(),
        pricing: None,
        decision: None,
        vision,
    }
}

fn zone_vision(client: Arc<RecordingZoneClient>) -> super::ScheduleVision {
    super::ScheduleVision {
        client,
        provider: LlmProvider::Ovhcloud,
        model: "qwen3-vl-30b-a3b".to_owned(),
        zdr_attested: false,
    }
}

fn zone_script_job() -> AiImportJob {
    let mut job = schedule_job(SourceFormat::Pdf);
    job.document_kind = DocumentKind::Script;
    job
}

/// Criterion 6: a document the deterministic pass cannot zone ASKS the vision
/// pair — the seam `DocumentZones::fell_back_to_script_body` was named for.
///
/// The fixture deliberately carries no heading this build recognises, which is
/// exactly the shape that sets the fallback flag. Note what the assertion does
/// NOT claim: a zone plan cannot invent headings, so the chunk set is decided by
/// the slicer either way (see the PR body's finding on the trigger).
#[tokio::test]
async fn an_unrecognised_template_asks_the_vlm_pass_for_zones() {
    let zone_client = Arc::new(RecordingZoneClient::default());
    let worker = zone_worker(
        Arc::new(RecordingZoneClient::default()),
        Some(zone_vision(Arc::clone(&zone_client))),
    );
    let job = zone_script_job();
    // The outcome (0 chunks → a validation error) is the same with and without
    // the pass; what this test pins is that the pass RAN.
    if let Err(error) = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
    {
        tracing::debug!(%error, "expected: the heading-less fixture yields no chunk");
    }
    assert_eq!(
        *zone_client.calls.lock().unwrap(),
        1,
        "one page → one zoning question"
    );
}

/// Without a vision slot the pass never runs — the pre-#1013 behaviour.
#[tokio::test]
async fn no_vision_slot_means_no_zoning_question() {
    let zone_client = Arc::new(RecordingZoneClient::default());
    let worker = zone_worker(Arc::new(RecordingZoneClient::default()), None);
    let job = zone_script_job();
    if let Err(error) = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
    {
        tracing::debug!(%error, "expected: the heading-less fixture yields no chunk");
    }
    assert_eq!(*zone_client.calls.lock().unwrap(), 0);
}

/// Criterion 6(d) and 8: an unavailable structural helper degrades to today's
/// widened segmentation instead of failing the import — and the degradation is
/// visible as the `zone_detection` diagnostic.
#[tokio::test]
async fn an_unavailable_zoning_pass_still_imports_with_the_diagnostic() {
    let zone_client = Arc::new(RecordingZoneClient {
        fail: true,
        ..RecordingZoneClient::default()
    });
    let worker = zone_worker(
        Arc::new(RecordingZoneClient::default()),
        Some(zone_vision(Arc::clone(&zone_client))),
    );
    let job = zone_script_job();
    // The helper outage must not be what fails the job: the deterministic
    // widened fallback decides the outcome, and for a fixture with no
    // recognisable heading that outcome is the ordinary "no scene heading"
    // validation error — never a zoning error.
    let error = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
        .expect_err("a heading-less fixture still cannot produce chunks");
    assert!(
        error.to_string().contains("scene heading"),
        "the failure must be the deterministic one, not the structural helper: {error}"
    );
    assert_eq!(
        *zone_client.calls.lock().unwrap(),
        1,
        "the pass was attempted once, then failed open"
    );
}

/// CodeRabbit review, PR #1018 (Major, Data Integrity): every zoning page is a
/// paid request, so its usage belongs on the job row's billed-call ledger —
/// against the VISION pair, because that is who billed it. Without the append the
/// cost snapshot and the per-model pricing never see the zoning spend, and the
/// entries of the pages before a failure are lost with the accumulated answer.
#[tokio::test]
async fn each_zoning_page_reaches_the_ledger_with_the_vision_pair() {
    let usage = LlmCallUsage {
        tokens_in: 640,
        tokens_out: 96,
        cached_tokens_in: 0,
        energy_millijoules: 4,
    };
    let zone_client = Arc::new(RecordingZoneClient {
        usage,
        ..RecordingZoneClient::default()
    });
    let worker = zone_worker(
        Arc::new(RecordingZoneClient::default()),
        Some(zone_vision(Arc::clone(&zone_client))),
    );
    let queue = Arc::clone(&worker.queue);
    let job = zone_script_job();
    // The fixture has no heading, so the import itself still fails — the run is
    // only here to drive the zoning pass.
    if let Err(error) = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
    {
        tracing::debug!(%error, "expected: the heading-less fixture yields no chunk");
    }
    assert_eq!(
        *zone_client.calls.lock().unwrap(),
        1,
        "one page → one paid zoning request"
    );
    assert_eq!(
        queue.state.lock().unwrap().appended_calls,
        vec![breakdown_core::ai::BilledCall {
            provider: LlmProvider::Ovhcloud,
            model: "qwen3-vl-30b-a3b".to_owned(),
            usage,
            component: breakdown_core::ai::BilledComponent::Extraction,
        }],
        "the page's usage is on the ledger, attributed to the pair that billed it"
    );
}

/// CodeRabbit review, PR #1018 (Minor, Stability): "fail-open" has exactly one
/// exception. A lost claim means another worker owns the job, so the `Conflict`
/// propagates instead of being absorbed by the widened segmentation — the same
/// rule the schedule page loop follows.
#[tokio::test]
async fn a_lost_claim_is_never_absorbed_by_the_fail_open_fallback() {
    let zone_client = Arc::new(RecordingZoneClient {
        lost_claim: true,
        ..RecordingZoneClient::default()
    });
    let worker = zone_worker(
        Arc::new(RecordingZoneClient::default()),
        Some(zone_vision(Arc::clone(&zone_client))),
    );
    let job = zone_script_job();
    let error = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
        .expect_err("a lost claim abandons the job");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "the lost claim must surface as the conflict it is: {error:?}"
    );
    assert!(
        !error.to_string().contains("scene heading"),
        "the deterministic fallback must not have run: {error}"
    );
}

/// CodeRabbit review, PR #1206: a failed ownership read from the guarded
/// zoning call is a `GuardedCallError::Guard`, not a provider error — it must
/// propagate through `ZoningFailure::Ownership` instead of widening
/// segmentation as an unavailable helper would. Its separately carried billed
/// usage is persisted before propagating.
#[tokio::test]
async fn an_ownership_read_failure_in_guarded_zoning_propagates_and_records_usage() {
    let usage = LlmCallUsage {
        tokens_in: 12,
        tokens_out: 3,
        cached_tokens_in: 0,
        energy_millijoules: 2,
    };
    let zone_client = Arc::new(RecordingZoneClient {
        guard_read_failure: true,
        usage,
        ..RecordingZoneClient::default()
    });
    let worker = zone_worker(
        Arc::new(RecordingZoneClient::default()),
        Some(zone_vision(Arc::clone(&zone_client))),
    );
    let queue = Arc::clone(&worker.queue);
    let job = zone_script_job();
    let error = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
        .expect_err("a failed ownership read must not be absorbed by the fallback");
    assert!(
        matches!(error, DomainError::ServiceUnavailable { .. }),
        "the ownership read failure propagates as itself: {error:?}"
    );
    assert!(
        !error.to_string().contains("scene heading"),
        "the deterministic fallback must not have run: {error}"
    );
    assert_eq!(
        *zone_client.calls.lock().unwrap(),
        1,
        "one page → one guarded zoning question"
    );
    assert_eq!(
        queue.state.lock().unwrap().appended_calls,
        vec![breakdown_core::ai::BilledCall {
            provider: LlmProvider::Ovhcloud,
            model: "qwen3-vl-30b-a3b".to_owned(),
            usage,
            component: breakdown_core::ai::BilledComponent::Extraction,
        }],
        "the guard's separately carried usage is persisted before propagating"
    );
}

/// CodeRabbit review, PR #1018 round 2: a successful zone answer that reports NO
/// usage metadata is still a BILLED call. `record_attempt_usage` drops all-zero
/// entries, so the zoning pass cannot use it — dropping the entry would turn a
/// call priced at zero into an absent call (the cost snapshot separates
/// "calls == 0" from "calls with zero counters"), while the schedule-page path
/// keeps such entries.
#[tokio::test]
async fn a_zero_usage_zoning_answer_still_reaches_the_ledger() {
    let zone_client = Arc::new(RecordingZoneClient::default());
    let worker = zone_worker(
        Arc::new(RecordingZoneClient::default()),
        Some(zone_vision(Arc::clone(&zone_client))),
    );
    let queue = Arc::clone(&worker.queue);
    let job = zone_script_job();
    if let Err(error) = worker
        .process(&job, "test-worker", b"pdf-bytes".as_slice())
        .await
    {
        tracing::debug!(%error, "expected: the heading-less fixture yields no chunk");
    }
    assert_eq!(
        *zone_client.calls.lock().unwrap(),
        1,
        "one page → one paid zoning request"
    );
    assert_eq!(
        queue.state.lock().unwrap().appended_calls,
        vec![breakdown_core::ai::BilledCall {
            provider: LlmProvider::Ovhcloud,
            model: "qwen3-vl-30b-a3b".to_owned(),
            usage: LlmCallUsage::default(),
            component: breakdown_core::ai::BilledComponent::Extraction,
        }],
        "a zero-usage answer is a recorded call, not an absent one"
    );
}

// ===========================================================================
// `created_days` counts appends, not "rows that took the create branch"
// (issue #1061, found while building the issue #1045 acceptance harness)
// ===========================================================================

/// The script apply runs its rows CONCURRENTLY in batches of
/// [`super::workers::APPLY_ROW_CONCURRENCY`], and — unlike the schedule apply,
/// which keeps one day cache for the whole run — it deliberately keeps the day
/// cache **row-local** (concurrent rows are supposed to converge through
/// `derive_id` + `ExpectedVersion::Empty` instead of serialising behind a lock).
///
/// That convergence is why a recovered creation used to be reported as a
/// creation: a row (or a retry) that reaches `create` *after* the
/// `ShootingDayCreated` was appended does not fail, it RECOVERS the current
/// version — the documented "the race path is the crash path" behaviour — and
/// the counter incremented on "I took the create branch" (issue #1061: one
/// applied day group reported as two). `AppliedDay.created` is now the
/// `appended` half of the dispatch, so a recovery is not a creation, and the
/// count is the number of day aggregates this apply actually created.
#[tokio::test]
async fn a_recovered_day_creation_is_not_reported_as_created() {
    let mappings = Arc::new(FakeMappings::default());
    let days = Arc::new(FakeShootingDayCommands::default());
    let worker = ScheduleApplyWorker {
        scene_commands: Arc::new(FakeSceneCommands::default()),
        shooting_day_commands: Arc::clone(&days),
        scene_shoot_commands: Arc::new(FakeSceneShootCommands::default()),
        mappings: Arc::clone(&mappings),
    };
    let preview_id = AiImportJobId::new();
    let actor = UserId::from_sub("day-counter");
    let episode_id = breakdown_core::shared::EpisodeId::new();
    let draft = || super::schedule_apply::DayDraft {
        preview_id,
        draft_ref: "day:1".to_owned(),
        episode_id,
        label: Some("TAG 1".to_owned()),
        date: None,
        project_id: None,
        confidence: None,
    };

    // The documented crash window, built the way the race builds it: the day
    // command APPENDS and the confirming mapping write fails, so the row is left
    // as a bare RESERVATION. (CodeRabbit review, PR #1067: the previous version
    // instead REMOVED the row, which tests recovery from a missing mapping — a
    // `resolve_day` that regressed to treating a reserved row as confirmed would
    // still have passed it.)
    mappings.fail_nth_insert(1);
    let failed = worker
        .resolve_day(actor.clone(), draft())
        .await
        .expect_err("the confirming mapping write fails");
    assert!(
        matches!(failed, DomainError::ServiceUnavailable { .. }),
        "a failed confirm surfaces as the outage it is: {failed:?}"
    );
    assert_eq!(
        days.created.lock().unwrap().len(),
        1,
        "the day command DID append before the mapping write failed"
    );
    let reserved = mappings.reservations();
    let reservation = reserved
        .last()
        .cloned()
        .expect("the reservation survives the failed confirm");
    assert!(
        reservation.is_reserved(),
        "a failed confirm must leave the mapping RESERVED, got {reservation:?}"
    );

    // The retry finds the reservation, cannot treat it as a finished day, and
    // re-drives the command onto the same derived id: the adapter answers with
    // the current version instead of appending a duplicate. The day already
    // existed, so this call RECOVERED it — it did not create it (issue #1061) —
    // while the schedule apply still reports a day it drove into existence.
    let recovered = worker
        .resolve_day(actor.clone(), draft())
        .await
        .expect("a recovered creation is not an error");
    assert_eq!(
        recovered.creation,
        DayCreation::Recovered,
        "a recovering re-drive appended nothing"
    );
    assert!(
        !recovered.creation.appended(),
        "a recovered day creation appended nothing, so the script apply must not \
         count it as a created day"
    );
    assert!(
        recovered.creation.drove_the_day(),
        "the schedule apply keeps counting a day its run recovered (issue #1061, \
         acceptance criterion 4)"
    );
    assert_eq!(
        recovered.id.0, reservation.aggregate_id,
        "the derived id keeps the aggregate single"
    );
    assert_eq!(
        days.created.lock().unwrap().len(),
        1,
        "one day group is one aggregate, however many rows took the create branch"
    );

    // The control: once the confirm succeeded, the same row is a HIT.
    let confirmed = worker
        .resolve_day(actor, draft())
        .await
        .expect("a confirmed mapping resolves without a command");
    assert_eq!(
        confirmed.creation,
        DayCreation::Existing,
        "a confirmed mapping is a hit: no command was dispatched, so nothing was \
         created or recovered"
    );
    assert!(!confirmed.creation.drove_the_day());
    assert_eq!(confirmed.id, recovered.id);
}

/// Issue #1061, the other half of the same truth: the day is counted by the call
/// that APPENDS it, which is not necessarily the call that inserted the
/// reservation.
///
/// `reserve` is insert-if-absent, so a row of the same day group can be handed a
/// sibling's still-unconfirmed reservation. Every row then dispatches the same
/// `create` and exactly one wins the `ExpectedVersion::Empty` check — and the
/// winner can be a row that inserted nothing. Counting
/// "I inserted the reservation AND I appended" would report 0 created days for a
/// day that exists (nondeterministically, depending on scheduling); counting the
/// append reports 1 in either direction.
#[tokio::test]
async fn a_day_appended_under_a_sibling_reservation_is_counted_once() {
    let mappings = Arc::new(FakeMappings::default());
    let days = Arc::new(FakeShootingDayCommands::default());
    let worker = ScheduleApplyWorker {
        scene_commands: Arc::new(FakeSceneCommands::default()),
        shooting_day_commands: Arc::clone(&days),
        scene_shoot_commands: Arc::new(FakeSceneShootCommands::default()),
        mappings: Arc::clone(&mappings),
    };
    let preview_id = AiImportJobId::new();
    let actor = UserId::from_sub("day-race");
    let episode_id = breakdown_core::shared::EpisodeId::new();
    let draft = || super::schedule_apply::DayDraft {
        preview_id,
        draft_ref: "day:1".to_owned(),
        episode_id,
        label: Some("TAG 1".to_owned()),
        date: None,
        project_id: None,
        confidence: None,
    };

    // The sibling row got here first: its reservation is durable, its command has
    // not appended yet.
    let sibling_id = breakdown_core::shared::ShootingDayId::new();
    mappings
        .reserve(AiImportMapping::reservation(
            preview_id,
            "day:1".to_owned(),
            mapping_kind::SHOOTING_DAY.to_owned(),
            PRIMARY_ORDINAL,
            sibling_id.0,
        ))
        .await
        .expect("the sibling's reservation is durable");

    // This call did not insert the reservation — and it is the one that appends.
    let created = worker
        .resolve_day(actor.clone(), draft())
        .await
        .expect("a day appended under a sibling reservation is not an error");
    assert!(
        created.creation.appended(),
        "this call appended ShootingDayCreated, so it is the call that created the day"
    );
    assert_eq!(
        created.id, sibling_id,
        "the sibling's reserved id is the aggregate, not the id this call derived"
    );

    // The sibling's own (re-)drive now recovers what this call appended: one day
    // group is one created day, whichever row won the race.
    let sibling = worker
        .resolve_day(actor, draft())
        .await
        .expect("the sibling converges on the confirmed mapping");
    assert_eq!(
        sibling.creation,
        DayCreation::Existing,
        "the sibling's confirmed mapping answers the lookup: this call created nothing"
    );
    assert_eq!(sibling.id, created.id);
    assert_eq!(
        days.created.lock().unwrap().len(),
        1,
        "one day group is one aggregate, however many rows drove the create"
    );
}

// ===========================================================================
// Character-list hygiene (issue #1080, ASD-ST100)
// ===========================================================================

/// A model answer whose `characters` list carries a real figure plus four
/// values observed live on `292.pdf`: punctuation, truncated JSON and the
/// extraction's own field vocabulary.
#[derive(Clone, Default)]
struct FakeLlmClientWithDebrisCast;

#[async_trait]
impl LlmClient for FakeLlmClientWithDebrisCast {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: "1. I/T - KLINIKUM".to_owned(),
                    scene_number: Some(1),
                    summary: Some("LEYLA prüft die OP-Kleidung.".to_owned()),
                    characters: vec![
                        // The `(OT)` marker makes the DETERMINISTIC ladder answer
                        // `extra`, so the assertion below proves the surviving
                        // figure is still classified after the drop.
                        DraftCharacter {
                            name: "LEYLA SHERBAZ (OT)".to_owned(),
                            category: CharacterCategory::Guest,
                        },
                        DraftCharacter::from(":"),
                        DraftCharacter::from("draft_ref"),
                        DraftCharacter::from("}]}],"),
                        DraftCharacter::from(">LEYLA SHERBAZ"),
                    ],
                    // Both quotes are verbatim in the chunk, so the outfit check
                    // rejects the debris look for its missing FIGURE, not for its
                    // grounding.
                    outfits: vec![
                        DraftOutfit {
                            character_ref: None,
                            character_name: "LEYLA SHERBAZ (OT)".to_owned(),
                            name: "OP-Kleidung".to_owned(),
                            notes: None,
                            source_quote: "OP-Kleidung".to_owned(),
                            origin: DraftOutfitOrigin::ExplicitQuote,
                            provenance: None,
                            pieces: Vec::new(),
                        },
                        DraftOutfit {
                            character_ref: None,
                            character_name: ":".to_owned(),
                            name: "Kittel".to_owned(),
                            notes: None,
                            source_quote: "Kittel".to_owned(),
                            origin: DraftOutfitOrigin::ExplicitQuote,
                            provenance: None,
                            pieces: Vec::new(),
                        },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

/// Issue #1080: a value that cannot identify a figure never reaches the preview
/// as a cast member — and the reviewer is told it was dropped instead of finding
/// it in the season's cast list after the apply.
#[tokio::test]
async fn script_worker_drops_a_cast_value_that_names_nobody() {
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker_with_client(
        Arc::clone(&queue),
        Arc::clone(&previews),
        FakeLlmClientWithDebrisCast,
    );
    let job = script_job(AiImportJobId::new());

    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "1. I/T - KLINIKUM\nLEYLA SHERBAZ trägt OP-Kleidung. Der Kittel liegt bereit.",
        )
        .await
        .expect("debris in the cast list must not fail the job");

    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    let row = &preview.scenes[0];

    // Per-CHARACTER, not per-row: the real figure keeps its place and its
    // extracted category, only the four fragments are gone.
    let names: Vec<&str> = row
        .characters
        .iter()
        .map(|character| character.name.as_str())
        .collect();
    assert_eq!(names, vec!["LEYLA SHERBAZ (OT)"]);
    assert_eq!(
        row.characters[0].category,
        CharacterCategory::Extra,
        "the surviving figure is still classified by the deterministic ladder"
    );
    // The real figure keeps her look; the fragment's look has no figure left, so
    // the outfit guard removes it and reports it under `outfits`.
    let looks: Vec<&str> = row
        .outfits
        .iter()
        .map(|outfit| outfit.name.as_str())
        .collect();
    assert_eq!(looks, vec!["OP-Kleidung"]);

    // Each dropped value is a non-blocking `DroppedRow` naming it, so the
    // reviewer sees the extraction named something unusable.
    let drops: Vec<&Uncertainty> = preview
        .uncertainties
        .iter()
        .filter(|uncertainty| uncertainty.field == UNCERTAINTY_FIELD_CHARACTERS)
        .collect();
    let dropped: Vec<&str> = drops
        .iter()
        .filter_map(|uncertainty| uncertainty.suggested_value.as_deref())
        .collect();
    assert_eq!(dropped, vec![":", "draft_ref", "}]}],", ">LEYLA SHERBAZ"]);
    for uncertainty in &drops {
        assert_eq!(uncertainty.scene_index, 0);
        assert_eq!(uncertainty.kind, UncertaintyKind::DroppedRow);
        assert!(
            !uncertainty.kind.blocks_apply(),
            "a dropped fragment must not make the preview unappliable"
        );
        let value = uncertainty.suggested_value.as_deref().unwrap_or_default();
        assert!(
            uncertainty.note.contains(value),
            "the note must name the offending value, got: {}",
            uncertainty.note
        );
    }

    // The job still succeeds and the outfit drop of the fragment is reported too.
    assert_eq!(queue.state.lock().unwrap().succeeded, vec![job.id]);
    assert!(
        preview.uncertainties.iter().any(
            |uncertainty| uncertainty.field == "outfits" && uncertainty.note.contains("Kittel")
        ),
        "the fragment's look is reported as dropped, not silently lost"
    );
}

#[tokio::test]
async fn script_worker_backfills_location_from_chunk_heading() {
    // Issue #1113: the extraction answered `location: null` for scenes whose
    // heading states the place, so first-appearance figures offered no
    // candidate at all. The heading is server-side truth (same doctrine as the
    // scene number and mood backfills), including a heading without a leading
    // scene number.
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        chunks: None,
        queue: Arc::clone(&queue),
        client: Arc::new(FakeLlmClientWithoutSceneNumber),
        previews: Arc::clone(&previews) as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: 4,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "11 I/T - KLINIKUM / MAGISTRALE / TREPPE\nFrida sitzt im Rollstuhl.\n\n\
             I/T - NOTAUFNAHME / SCHOCKBOX 1\nViktoria räumt die Schockbox auf.",
        )
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes.len(), 2);
    assert_eq!(
        preview.scenes[0].location.as_deref(),
        Some("KLINIKUM / MAGISTRALE / TREPPE")
    );
    assert_eq!(
        preview.scenes[1].location.as_deref(),
        Some("NOTAUFNAHME / SCHOCKBOX 1")
    );
    let state = queue.state.lock().unwrap();
    assert_eq!(state.succeeded, vec![job.id]);
}

#[tokio::test]
async fn script_worker_keeps_the_models_extracted_location() {
    // Issue #1113: the deterministic heading scan is a BACKFILL — a model that
    // answered a location keeps it (same rule as mood).
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = ScriptImportWorker {
        chunks: None,
        queue: Arc::clone(&queue),
        client: Arc::new(FakeLlmClientWithLocation),
        previews: Arc::clone(&previews) as Arc<dyn AiPreviewStore>,
        extractor: PdfInspectorExtractor::default(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash".to_owned(),
        prompt: "fixture prompt".to_owned(),
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        bounds: AiImportBounds {
            max_chunks_per_script: 4,
            ..AiImportBounds::default()
        },
        pricing: None,
        decision: None,
        vision: None,
    };
    let job = script_job(AiImportJobId::new());
    let handle = worker
        .process_text(
            &job,
            "test-worker",
            "11 I/T - KLINIKUM / MAGISTRALE / TREPPE\nFrida sitzt im Rollstuhl.",
        )
        .await
        .unwrap();
    let payload = previews.get(&handle).await.unwrap().unwrap();
    let preview: ScriptContext = serde_json::from_slice(&payload).unwrap();
    assert_eq!(preview.scenes[0].location.as_deref(), Some("MODELLORT"));
}

#[derive(Clone, Default)]
struct FakeLlmClientWithLocation;

#[async_trait]
impl LlmClient for FakeLlmClientWithLocation {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Ok(LlmCallOutcome::new(
            ScriptContext {
                title: Some("fixture".to_owned()),
                scenes: vec![DraftScene {
                    draft_ref: "fixture-scene".to_owned(),
                    location: Some("MODELLORT".to_owned()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            LlmCallUsage::default(),
        ))
    }
}

// ===========================================================================
// Claim-loss usage preservation (CodeRabbit review, PR #1206)
// ===========================================================================

/// Provider whose guarded call reports a claim loss together with the usage of
/// a response already billed — the shape the hosted client produces when its
/// final guard refuses before a truncation retry.
#[derive(Clone, Default)]
struct GuardedClaimLossClient {
    usage: LlmCallUsage,
}

#[async_trait]
impl LlmClient for GuardedClaimLossClient {
    async fn chat_constrained(
        &self,
        _request: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError> {
        Err(DomainError::validation(
            "GuardedClaimLossClient only answers guarded calls",
        ))
    }

    async fn chat_constrained_guarded(
        &self,
        _request: LlmChatRequest,
        _guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<ScriptContext>, GuardedCallError> {
        Err(GuardedCallError::guard(
            DomainError::conflict("worker lost its claim before the retry (test)"),
            vec![self.usage],
        ))
    }
}

/// CodeRabbit review, PR #1206: the script caller records the completed-call
/// usage carried by a claim-lost failure before abandoning the job. An expired
/// lease that still names this worker accepts the owner-fenced ledger append;
/// a reclaimed row parks the same entry in the durable usage spool.
#[tokio::test]
async fn a_claim_lost_failure_records_its_billed_usage_before_abandoning() {
    let usage = LlmCallUsage {
        tokens_in: 70,
        tokens_out: 30,
        cached_tokens_in: 0,
        energy_millijoules: 5,
    };
    let queue = Arc::new(FakeQueue::default());
    let previews = Arc::new(MemoryAiPreviewStore::default());
    let worker = script_worker_with_client(
        Arc::clone(&queue),
        Arc::clone(&previews),
        GuardedClaimLossClient { usage },
    );
    let job = script_job(AiImportJobId::new());
    let error = worker
        .process_text(
            &job,
            "test-worker",
            "1. INT. KITCHEN - DAY\nA\n2. EXT. PARK - NIGHT\nB",
        )
        .await
        .expect_err("a lost claim must abandon the job");
    assert!(
        matches!(error, DomainError::Conflict { .. }),
        "the claim loss surfaces as Conflict: {error:?}"
    );
    assert_eq!(
        queue.state.lock().unwrap().appended_calls,
        vec![breakdown_core::ai::BilledCall {
            provider: LlmProvider::Neuralwatt,
            model: "deepseek-v4-flash".to_owned(),
            usage,
            component: breakdown_core::ai::BilledComponent::Extraction,
        }],
        "the usage billed before the claim loss reaches the ledger before abandoning"
    );
}
