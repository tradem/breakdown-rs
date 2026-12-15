// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

pub use super::provider_health::{BREAKER_OPEN_REASON, breaker_open_error, is_breaker_open};
use anyhow::Error as AnyhowError;
use breakdown_core::ai::{
    AiImportBounds, AiImportChunkStore, AiImportJob, AiImportJobId, AiImportMapping,
    AiImportMappingRepository, AiImportProgress, AiImportQueue, AiImportStage,
    AiModelPricingRepository, AppliedEpisode, ApplyGateError, ApplyMapping, ApplyMappingDecision,
    ApplyProgress, ApplyRunId, ApplyStage, BilledCall, CategoryVocabularyEntry, CharacterApplyPlan,
    ChunkSetState, CompletenessGap, CostBreakdown, DEFAULT_MAX_RENDER_BYTES, DecisionClient,
    DecisionOutcome, DecisionTelemetry, DocumentKind, DocumentStructureExtractor, DraftOutfit,
    DraftScene, EpisodeGroupPlan, ExistingSeasonCharacter, ExtractionFingerprint, HoldEvidence,
    LlmCallUsage, LlmChatRequest, LlmClient, LlmProvider, LlmVisionPageInput, LlmVisionRequest,
    MergedPreview, OutfitApplyPlan, PRIMARY_ORDINAL, PieceApplyPlan, PlannedEpisode,
    PlannedShootingDay, ProviderBreakerSnapshot, ProviderBreakerState, ProviderHold, RenderOptions,
    ReviewerDecisions, SceneApplyCommand, SceneApplyPlan, SceneNeighbors, ScheduleCarryOver,
    ScriptContext, SegmentedScript, ShootingDayPlan, ShootingSchedule, SourceFormat, StoredChunk,
    Telemetry, TelemetryApplyState, UNCERTAINTY_FIELD_CHARACTERS, UNCERTAINTY_FIELD_SCENE_NUMBER,
    UNCERTAINTY_FIELD_SUMMARY, UnappliedOutfit, UnappliedOutfitReason, Uncertainty,
    UncertaintyAcknowledgement, UncertaintyKind, UsageAccumulator, block_body_states_action,
    block_body_states_prose, category_conflict_uncertainties, character_mapping_ref, draft_row_ref,
    ensure_merge_applyable, ensure_unique_draft_refs, extract_scenes_with_zones, has_summary,
    is_scene_heading, mapping_kind, max_rendered_total_bytes_from_env, merge_schedule_to_scenes,
    neighbor_brackets, normalize_kerning, parse_location_from_heading, parse_script_day,
    plan_scene_apply, recover_declared_cast, recover_unplaced_declared_cast,
    render_document_context, render_schedule_carry_over_context, render_schedule_page_spatial_hint,
    resolve_character_category, resolve_outfit_character_refs, sanitize_meta_summary,
    scene_beat_lanes, scene_completeness, scene_heading_key, stable_draft_ref,
    verify_draft_characters, verify_draft_outfits_with_normalized, zero_dialogue_generic_roles,
};
use breakdown_core::character::commands::CreateCharacter;
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::episode::commands::CreateEpisode;
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::{
    AI_IMPORT_APPLY_IN_FLIGHT, AI_IMPORT_APPLY_MISSING_EPISODE_GROUP,
    AI_IMPORT_APPLY_MISSING_MAPPING, AI_IMPORT_APPLY_MISSING_SHOOTING_DAY_GROUP,
    AI_IMPORT_APPLY_UNKNOWN_CONTINUITY_CANDIDATE,
};
use breakdown_core::error_registry::{SCENE_CHARACTER_ALREADY_ASSIGNED, SCENE_VALIDATION};
use breakdown_core::outfit::commands::{AddPieceToOutfit, CreateOutfit, UpdateOutfitNotes};
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::piece::commands::{CreatePiece, SetPieceCategory, UpdatePieceNotes};
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::scene::commands::{AddOutfitBeat, AssignCharacter, CreateScene};
use breakdown_core::scene::events::{SceneDetails, SceneSource};
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::commands::PlanSceneShoot;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::shared::{
    AggregateVersion, BlockId, EpisodeId, LexicalSortKey, ProjectId, SceneShootId, SeasonId,
    ShootingDayId, UserId,
};
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "worker_mutation_tests.rs"]
mod worker_mutation_tests;
use serde_json::to_vec;
use uuid::Uuid;

use super::heartbeat::LeaseHeartbeat;
use super::mapping_metrics::scope_mapping_writes;
use super::pdf_inspector::PdfInspectorExtractor;
use super::pg_concurrency::{PgAiConcurrencyLimiter, PgAiConcurrencyPermit};
use super::preview_store::{AiDocumentSource, AiPreviewStore, AiUsageSpool, SpooledUsage};
use super::provider_registry::default_reasoning_effort;

/// The `reasoning_effort` ONE request carries (2026-11-20 output-budget
/// investigation).
///
/// Precedence: an explicitly configured level wins, otherwise the curated
/// profile pins one for the pairs whose saving is measured, otherwise `None`
/// sends no field at all and the provider's own default applies.
///
/// ONE function for both import paths: the script and the schedule request
/// builder used to carry an identical inline copy of this chain, so a later rule
/// change — or the loss of the field in one of them — could drift silently. The
/// wire string is applied at the request site, not here (this stays a value).
pub(super) fn resolved_reasoning_effort(
    provider: LlmProvider,
    model: &str,
    choice: breakdown_core::ai::ReasoningEffortChoice,
) -> Option<breakdown_core::ai::ReasoningEffort> {
    choice
        .effort()
        .or_else(|| default_reasoning_effort(provider, model))
}
use super::runtime::run_with_renewal;
use super::schedule_apply::{
    AppliedDay, DayDraft, ScheduleApplyWorker, created_now, derive_id, recover_version,
};
use crate::photo::sagas::is_transient;
use crate::retry::{effective_in_attempt_delay, retry_hint_of};

/// Acquire capacity for an already-claimed job and link the permit to it.
///
/// The job is claimed first so the permit can be charged to
/// `job.user_id` — the user whose work it is — rather than to a synthetic
/// per-worker identity that would make the per-user ceiling meaningless
/// (issue #180).
///
/// `Ok(None)` means the ceiling is saturated. The claim is then handed back so
/// the job is immediately runnable by another worker instead of sitting
/// `running` until its lease lapses, and it is *not* charged a retry: it never
/// ran, so a saturated ceiling must not be able to dead-letter it.
///
/// A failure to hand the claim back is logged rather than propagated: the
/// job's lease still expires, so recovery is delayed, not lost, and reporting
/// the release failure would mask the real outcome ("no capacity").
async fn acquire_for_claim<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    limiter: &PgAiConcurrencyLimiter,
    job: &AiImportJob,
    worker_id: &str,
) -> Result<Option<PgAiConcurrencyPermit>, DomainError> {
    let Some(permit) = limiter
        .try_acquire_as(job.user_id.as_str(), worker_id)
        .await?
    else {
        tracing::info!(
            job_id = %job.id.as_uuid(),
            worker_id,
            "AI import capacity saturated; returning the claim unrun"
        );
        if let Err(error) = queue.release_claim(job.id, worker_id).await {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                worker_id,
                %error,
                "failed to return an unrun AI import claim; it will be \
                 recovered when the lease expires"
            );
        }
        return Ok(None);
    };

    // Link the permit to the claim so a future reclaim of this job can release
    // it if *this* worker dies.
    //
    // A failure here aborts the job rather than proceeding unlinked, for two
    // reasons. `attach_permit` is owner-fenced, so the overwhelmingly likely
    // error is `Conflict` — this worker's lease lapsed and another worker
    // already owns the job. Continuing would burn LLM spend on work whose
    // every terminal write is destined to be rejected. And on any other error
    // the permit would be invisible to reclaim, so a crash from here on would
    // leak the capacity until the lease expires — the exact leak this change
    // exists to close.
    if let Err(error) = queue.attach_permit(job.id, worker_id, permit.id()).await {
        tracing::warn!(
            job_id = %job.id.as_uuid(),
            worker_id,
            permit_id = %permit.id(),
            %error,
            "failed to link the AI concurrency permit to its job; abandoning \
             the claim rather than running it untracked"
        );
        release_permit_logging_errors(permit, job.id).await;
        return Err(error);
    }
    Ok(Some(permit))
}

/// Publish throttled extraction progress (issue #664), treating the write
/// as **advisory**: a lost claim ([`DomainError::Conflict`]) still propagates
/// — a displaced worker must abort before its next billable LLM call — but
/// every other error (e.g. a transient queue/DB failure) is logged and
/// swallowed. Propagating those would abort the job WITHOUT a `mark_failed`
/// call, leaving it stuck `running` until its lease lapses; a missed
/// progress frame costs a stale-looking spinner for one stage interval, a
/// killed job costs the whole run.
pub(crate) async fn publish_progress<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    id: AiImportJobId,
    worker_id: &str,
    progress: &AiImportProgress,
) -> Result<(), DomainError> {
    // Stamp the frame with the server's clock (issue #762) HERE, in the single
    // funnel every worker frame goes through: the stamp describes exactly this
    // write, so no call site can forget it and no two frames can disagree.
    let mut frame = progress.clone();
    frame.written_at = Some(jiff::Timestamp::now());
    if let Err(error) = queue.mark_progress(id, worker_id, &frame).await {
        if matches!(error, DomainError::Conflict { .. }) {
            return Err(error);
        }
        tracing::warn!(
            job_id = %id.as_uuid(),
            worker_id,
            %error,
            "advisory AI import progress write failed; continuing the job"
        );
    }
    Ok(())
}

/// Terminate a job whose payload could not be loaded, choosing the terminal
/// state by *why* the load failed (issue #181).
///
/// A `NotFound` means the durable bytes are gone. Retrying could only
/// re-discover the same absence while consuming a claim and a concurrency
/// permit each time, so the job goes straight to
/// [`JobStatus::PayloadUnavailable`](breakdown_core::ai::JobStatus::PayloadUnavailable),
/// bypassing the remaining retry budget.
///
/// Every other error keeps the ordinary retry semantics: a
/// `ServiceUnavailable` is transient (the storage backend is unreachable, the
/// bytes may well still be there) and stays retryable; anything else fails
/// this attempt permanently and dead-letters through the budget.
pub(crate) async fn fail_payload_load<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    id: AiImportJobId,
    worker_id: &str,
    error: &DomainError,
) -> Result<(), DomainError> {
    if matches!(error, DomainError::NotFound { .. }) {
        return queue
            .mark_payload_unavailable(id, worker_id, &error.to_string(), Some(error.code().code))
            .await;
    }
    queue
        .mark_failed(
            id,
            worker_id,
            &error.to_string(),
            Some(error.code().code),
            matches!(error, DomainError::ServiceUnavailable { .. }),
            error.retry_after(),
        )
        .await
}

/// Return capacity, logging rather than propagating a release failure.
///
/// The job's own outcome is what the caller must report. A failed release is
/// recovered by the permit's drop hook or its lease, so masking the job result
/// with it would trade a real signal for a recoverable one.
async fn release_permit_logging_errors(permit: PgAiConcurrencyPermit, job_id: AiImportJobId) {
    let permit_id = permit.id();
    if let Err(error) = permit.release().await {
        tracing::warn!(
            job_id = %job_id.as_uuid(),
            %permit_id,
            %error,
            "failed to release an AI concurrency permit; it will be reclaimed \
             by its drop hook or lease"
        );
    }
}

/// Script import pipeline. It is deliberately independent of HTTP and can be
/// driven by a queue worker or deterministic integration tests.
///
/// `E` is the document-structure adapter (ADR-041 `D1`, issue #958), held **by
/// value** and dispatched statically — never `Arc<dyn
/// DocumentStructureExtractor>`. The default keeps the flat-text adapter, which
/// is what the deterministic worker tests drive; the composition root wires the
/// enum chosen by `AI_DOCUMENT_PARSER`.
pub struct ScriptImportWorker<Q, C, E = PdfInspectorExtractor> {
    pub queue: Arc<Q>,
    pub client: Arc<C>,
    pub previews: Arc<dyn AiPreviewStore>,
    pub extractor: E,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
    pub prompt: String,
    /// Configured `reasoning_effort` (2026-11-20 investigation). `Auto` defers
    /// to the curated profile, then to the provider's own default.
    pub reasoning_effort: breakdown_core::ai::ReasoningEffortChoice,
    pub bounds: AiImportBounds,
    /// Pricing read model for the completion cost snapshot (issue #675).
    /// `None` in test fakes — the snapshot then degrades to
    /// [`CostStatus::Unknown`], never a fabricated price.
    pub pricing: Option<Arc<dyn AiModelPricingRepository>>,
    /// Optional best-effort Decision Model scoring pass (issue #722).
    /// `None` = no decision model configured — the extraction runs exactly
    /// like a pre-#722 job and every score stays honestly `None`.
    ///
    /// Since issue #767 the slot also carries *why* no pass exists: a
    /// configured-but-unbuildable client is a different user-visible fact than
    /// "nothing was configured", and the completion telemetry records which
    /// one happened.
    pub decision: Option<DecisionResolution>,
    /// Durable per-chunk results (issue #871, workstream B). `None` runs the
    /// pre-#871 path — every attempt starts at chunk 0 — which is also what the
    /// worker test harnesses use.
    pub chunks: Option<Arc<dyn AiImportChunkStore>>,
    /// The page-image pair, used ONLY by the bounded structural-zoning pass
    /// (issue #1013). `None` means the deterministic Pass 0 is the only
    /// producer of zones — the pre-#1013 behaviour.
    ///
    /// The same slot serves both document kinds: a schedule sends its pages
    /// through it, a script asks it to LABEL pages when the deterministic pass
    /// recognised no script body at all.
    pub vision: Option<ScheduleVision>,
}

/// Why a claimed job has — or has not — a Decision Model scoring pass
/// (issue #767).
///
/// The worker used to receive a bare `Option<Arc<DecisionPass>>`, which cannot
/// distinguish "the user configured no Decision Model" from "a Decision Model
/// was configured but its client could not be built". Both produced no stars
/// and no explanation, which is exactly the defect #767 reports. The worker
/// loop resolves the configuration and now hands the reason over, so the
/// completion write records the outcome class instead of silence.
#[derive(Clone)]
pub enum DecisionResolution {
    /// Configured and built: the pass runs, and each unit's own failure
    /// (after the bounded quick retry) is recorded per row.
    Available(Arc<DecisionPass>),
    /// Configured, but the credential fetch or the transport build failed.
    /// Best-effort by contract: the job still runs, without scoring.
    Unavailable {
        provider: breakdown_core::ai::LlmProvider,
        model: String,
    },
}

impl DecisionResolution {
    /// The built pass, when this resolution produced one. The only scoring
    /// entry point — callers cannot accidentally score with a resolution that
    /// failed to build.
    fn pass(&self) -> Option<&Arc<DecisionPass>> {
        match self {
            Self::Available(pass) => Some(pass),
            Self::Unavailable { .. } => None,
        }
    }
}

/// The job-level Decision Model outcome recorded with the completion telemetry
/// (issue #767).
///
/// `native_csv` distinguishes the one legitimate "nothing to score" case: a
/// native CSV schedule's rows came from the production tool, so no model
/// produced them and there is no scoring pass to miss. It is therefore decided
/// **before** the resolution: a configured Decision Model must never make a
/// CSV parse report `ran`, because no request was issued for it.
fn decision_telemetry(
    resolution: Option<&DecisionResolution>,
    native_csv: bool,
    scoring: super::decision_scoring::ScoringReport,
) -> DecisionTelemetry {
    if native_csv {
        return DecisionTelemetry {
            provider: None,
            model: None,
            outcome: DecisionOutcome::SkippedNotApplicable,
            failed_rows: 0,
        };
    }
    match resolution {
        Some(DecisionResolution::Available(pass)) => DecisionTelemetry {
            provider: Some(pass.provider),
            model: Some(pass.model.clone()),
            // `is_failure` — NOT `failed_rows > 0`: a pass whose requests never
            // answered is a failure even when no row had anything to score
            // (issue #767 review).
            outcome: if scoring.is_failure() {
                DecisionOutcome::ScoringFailed
            } else {
                DecisionOutcome::Ran
            },
            failed_rows: scoring.failed_rows,
        },
        Some(DecisionResolution::Unavailable { provider, model }) => DecisionTelemetry {
            provider: Some(*provider),
            model: Some(model.clone()),
            outcome: DecisionOutcome::ClientUnavailable,
            failed_rows: 0,
        },
        None => DecisionTelemetry {
            provider: None,
            model: None,
            outcome: DecisionOutcome::SkippedNoConfig,
            failed_rows: 0,
        },
    }
}

/// The resolved Decision Model configuration for one worker (issue #722,
/// design D3): client + `(provider, model)` pair the worker scores with.
pub struct DecisionPass {
    pub client: Arc<dyn DecisionClient>,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
}

/// The resolved PAGE-IMAGE pair of one schedule job (issue #1013).
///
/// Held as `Arc<dyn LlmClient>` rather than a second generic parameter on
/// [`ScheduleImportWorker`]: the vision provider can have a different concrete
/// transport than the text one (`OllamaChatClient` for a local `ollama` vision
/// model, the OpenAI-compatible client for a hosted one), and a network-bound
/// dynamic dispatch does not justify threading a second type parameter through
/// every construction site and test harness. The flat-text path keeps using the
/// worker's own `client`.
#[derive(Clone)]
pub struct ScheduleVision {
    /// The transport that carries page images (its credential is already
    /// resolved into it).
    pub client: Arc<dyn LlmClient>,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
    /// The attestation of the VISION provider ACCOUNT — a different account
    /// than the extraction one as soon as the providers differ (issue #968).
    pub zdr_attested: bool,
}

/// Whether ONE schedule job streams PAGE IMAGES through the multimodal vision
/// seam (issues #960/#1013).
///
/// **This is the single source of truth for the question, on purpose.** Two
/// places must agree on it: [`ScheduleImportWorker::process`], which decides
/// which transport carries the pages, and the worker loop, which decides
/// whether a page transport has to be RESOLVED at all before the worker is
/// built. Two copies of the condition would drift, and the drift is not benign
/// in either direction: a job that streams but resolved no client would send its
/// pages to the assistant pair, and a job that does NOT stream but resolves one
/// fails before `process` on a credential it never uses (issue #1013 review).
///
/// A page image is only sent for a PDF: native CSV is parsed in-process and
/// plain text is one flat request. Since issue #1024 EVERY PDF adapter can
/// render pages (the pure-Rust engine renders in-process, and the `docling`
/// sidecar delegates to it), so the answer no longer depends on which parser
/// was selected — the former `legacy-pdftotext` exception is gone with that
/// adapter.
pub(crate) fn streams_page_images(source_format: breakdown_core::ai::SourceFormat) -> bool {
    source_format == breakdown_core::ai::SourceFormat::Pdf
}

impl<Q, C, E> ScriptImportWorker<Q, C, E>
where
    Q: AiImportQueue + 'static,
    C: LlmClient + 'static,
    E: DocumentStructureExtractor + 'static,
{
    /// Claim and process the next runnable script job.
    ///
    /// Uses the plain `claim_next_kind` (no permit reconciliation). Use this
    /// for ad-hoc invocations where a concurrency permit is not held.
    pub async fn run_once(
        &self,
        worker_id: &str,
        source: &dyn AiDocumentSource,
    ) -> Result<bool, DomainError> {
        let Some(job) = self
            .queue
            .claim_next_kind(worker_id, DocumentKind::Script)
            .await?
        else {
            return Ok(false);
        };
        let bytes = match source.load(&job.source_handle).await {
            Ok(bytes) => bytes,
            Err(error) => {
                fail_payload_load(&*self.queue, job.id, worker_id, &error).await?;
                return Err(error);
            }
        };
        self.process(&job, worker_id, &bytes).await.map(|_| true)
    }

    /// Claim and process the next runnable script job under a concurrency
    /// permit charged to the job's own user (issue #180).
    ///
    /// The order is **claim, then acquire**, not the reverse. Acquiring first
    /// would mean acquiring before the owning user is known — the permit could
    /// only be charged to a synthetic per-worker identity, and the per-user
    /// ceiling (`AI_IMPORT_MAX_CONCURRENT_JOBS_PER_USER`) would never bind.
    /// Claiming first yields the job's `user_id`, so the slot is charged to
    /// the user whose work it is.
    ///
    /// The claim also releases the permit of a worker that died holding this
    /// job, *before* the acquisition below — otherwise, at a saturated
    /// ceiling, the reclaiming worker would be refused the very slot the dead
    /// worker is still occupying, and the job could never make progress.
    ///
    /// When no capacity is available the claim is handed back with
    /// `release_claim` so the job is runnable again immediately, without being
    /// charged a retry.
    ///
    /// **Both** leases are renewed for the whole run. The permit lease is kept
    /// alive by [`run_with_renewal`], and the job claim by a [`LeaseHeartbeat`]
    /// started *before* the source load — a slow or hung fetch of a large PDF
    /// can outlive a lease on its own, and without the heartbeat the claim
    /// would lapse while this worker was still working on it.
    pub async fn run_once_with_permit(
        &self,
        worker_id: &str,
        source: &dyn AiDocumentSource,
        limiter: &PgAiConcurrencyLimiter,
    ) -> Result<bool, DomainError> {
        let Some((job, _released)) = self
            .queue
            .claim_next_kind_reconciling(worker_id, DocumentKind::Script)
            .await?
        else {
            return Ok(false);
        };
        // Captured before the acquisition so the renewal loop can only
        // under-estimate the lease window it has, never over-estimate it.
        let acquired_no_later_than = tokio::time::Instant::now();
        let Some(permit) = acquire_for_claim(&*self.queue, limiter, &job, worker_id).await? else {
            return Ok(false);
        };
        let result = run_with_renewal(&permit, acquired_no_later_than, async {
            // Started before the load: `process` starts its own heartbeat for
            // the LLM loop, but the fetch and PDF extraction ahead of it are
            // unprotected otherwise.
            let heartbeat = self.start_heartbeat(job.id, worker_id);
            let bytes = match source.load(&job.source_handle).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    // Stop renewing before the terminal write so the heartbeat
                    // cannot race the failure.
                    if let Some(heartbeat) = heartbeat {
                        heartbeat.stop();
                    }
                    fail_payload_load(&*self.queue, job.id, worker_id, &error).await?;
                    return Err(error);
                }
            };
            if super::heartbeat::claim_lost(heartbeat.as_ref()) {
                // Another worker owns the job now; every terminal write of
                // ours would be rejected, so stop before the LLM spend.
                return Err(DomainError::conflict(format!(
                    "AI import job {} was reclaimed while its source loaded",
                    job.id.as_uuid()
                )));
            }
            if let Some(heartbeat) = heartbeat {
                heartbeat.stop();
            }
            self.process(&job, worker_id, &bytes).await
        })
        .await;
        release_permit_logging_errors(permit, job.id).await;
        result.map(|_| true)
    }

    /// Open this attempt's chunk set and return the resume point (issue #871,
    /// D-B2/B7).
    ///
    /// 1. build the extraction fingerprint (`document_digest | provider | model |
    ///    sha256(effective prompt) | chunker_version`) and compare-and-set it;
    /// 2. on a mismatch the store deletes the whole set and the attempt restarts
    ///    at 0 — never a partial resume across two models, two prompts or two
    ///    chunkings;
    /// 3. load the rows (the store deletes a tail beyond a hole) and derive the
    ///    cursor as the contiguous prefix length.
    ///
    /// Without a store (tests, and a build without resume) the answer is
    /// `(0, empty, empty key)` — exactly the pre-#871 behaviour.
    ///
    /// The structural plan digest is the fourth fingerprint dimension (ADR-041
    /// `D7`, issue #959): a retry that accepted a different anchor plan must
    /// restart at chunk `0` instead of splicing two plans into one preview.
    async fn open_chunk_set(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        effective_prompt: &str,
        chunk_count: u32,
        segmented: &SegmentedScript,
    ) -> Result<(u32, HashMap<u32, StoredChunk>, String), DomainError> {
        let Some(store) = &self.chunks else {
            return Ok((0, HashMap::new(), String::new()));
        };
        let fingerprint = ExtractionFingerprint {
            document_digest: job.document_digest.clone(),
            provider: self.provider,
            model: self.model.clone(),
            prompt_hash: super::chunk_store::prompt_hash(effective_prompt),
            chunker_version: breakdown_core::ai::preview::CHUNKER_VERSION,
            // ADR-041 D7 (issue #958): a different structure extractor cuts
            // different chunk boundaries, so a stored prefix must never resume
            // across two of them.
            parser_fingerprint: self.extractor.parser_fingerprint().to_owned(),
            // ADR-041 D7 (issue #959): the accepted zone/anchor plan is part of
            // what a chunk *is*, so a changed plan (another pass accepting
            // different page zones or cut anchors) invalidates the stored
            // prefix exactly like a changed parser does.
            structural_plan_digest: super::chunk_store::structural_plan_digest(&segmented.plan),
        };
        let key = super::chunk_store::fingerprint_key(&fingerprint);
        // `begin_extraction` logs `#871 chunk resume invalidated` (with
        // `components` and `deleted_chunks`) when it drops a mismatched set.
        let _state: ChunkSetState = store
            .begin_extraction(job.id, worker_id, &fingerprint, &key)
            .await?;
        let stored_chunks = store.load(job.id).await?;
        let resumed_from = breakdown_core::ai::resume_cursor(&stored_chunks);
        if resumed_from >= chunk_count {
            // Every chunk is already stored: this attempt only merges, which is
            // the correct (and free) outcome.
            tracing::info!(
                job_id = %job.id.as_uuid(),
                resumed_from,
                chunks = chunk_count,
                "#871 chunk resume: the stored set already covers the whole document"
            );
        }
        let stored = stored_chunks
            .into_iter()
            .map(|chunk| (chunk.chunk_index, chunk))
            .collect();
        Ok((resumed_from, stored, key))
    }

    /// `worker_id` must be the id that claimed `job`: every lifecycle write is
    /// owner-fenced, so passing a foreign id makes the job's completion fail
    /// with `DomainError::Conflict`.
    pub async fn process(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        pdf_bytes: &[u8],
    ) -> Result<String, DomainError> {
        self.process_with_cast(job, worker_id, pdf_bytes, &[]).await
    }

    /// Same as [`Self::process`], with the season cast pre-loaded by the worker
    /// read boundary (issue #961). The slice is borrowed by value — never an
    /// `Arc`, never a repository call inside the extraction loop.
    pub async fn process_with_cast(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        pdf_bytes: &[u8],
        existing_season_cast: &[ExistingSeasonCharacter],
    ) -> Result<String, DomainError> {
        if job.document_kind != DocumentKind::Script {
            return Err(DomainError::validation(
                "script worker received a non-script job",
            ));
        }
        // Issue #1013 (CodeRabbit review, PR #1018): the fetch heartbeat is
        // stopped before `process` is entered, and the chunk loop's own
        // heartbeat only starts in `process_segmented_with_cast` — so the PDF
        // extraction AND the paid VLM zoning pass would run unowned. Cover them
        // here: a job reclaimed mid-zoning must not keep buying page calls.
        let heartbeat = self.start_heartbeat(job.id, worker_id);
        // ADR-041 D1/D3 (issues #958/#959): the port returns the structured IR
        // and Pass 0 classifies its pages BEFORE a single chunk is cut. Only
        // `ScriptBody` prose becomes a chunk, so the cast list, the
        // `SCRIPT REPORT` index and the multi-page `SYNOPSIS` can no longer glue
        // themselves onto the last scene — the bug that made the model invent
        // scenes and dump episode-wide characters into the final one.
        let document = self
            .extractor
            .extract(pdf_bytes, breakdown_core::ai::ExtractionOptions::default())
            .await?;
        let segmented = self
            .segment_with_optional_zones(job, worker_id, pdf_bytes, &document, heartbeat.as_ref())
            .await?;
        // The chunk loop renews the same claim from its own heartbeat; two
        // heartbeats must not renew one claim concurrently.
        if let Some(heartbeat) = heartbeat {
            heartbeat.stop();
        }
        self.process_segmented_with_cast(job, worker_id, &segmented, existing_season_cast)
            .await
    }

    /// Segment a document, running the bounded VLM structural-zoning pass ONLY
    /// when the deterministic Pass 0 recognised no script body (issue #1013).
    ///
    /// **Fail-open, never fail-closed.** A provider denial (egress gate), a
    /// timeout, a malformed answer, an exhausted budget or an adapter that
    /// cannot render pages all end in the same place: one `warn`, today's
    /// widened segmentation, and the `zone_detection` diagnostic the preview
    /// renders. A screenplay must never fail to import because the structural
    /// helper was unavailable.
    ///
    /// The pass is skipped entirely for the `legacy-pdftotext` adapter: it
    /// refuses `render_page` by name, so attempting it would only produce a
    /// noisy error per page.
    ///
    /// Fail-open has exactly ONE exception: a lost claim. Another worker owns
    /// the job then, so the `Conflict` of [`ensure_claim_holds`] propagates
    /// instead of being absorbed by the widened fallback (CodeRabbit review, PR
    /// #1018).
    async fn segment_with_optional_zones(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        pdf_bytes: &[u8],
        document: &breakdown_core::ai::StructuredDocument,
        heartbeat: Option<&super::heartbeat::LeaseHeartbeat>,
    ) -> Result<SegmentedScript, DomainError> {
        let mut zones = breakdown_core::ai::classify_document_zones(document, is_scene_heading);
        let recognised = zones.has_script_body();
        if recognised {
            return Ok(extract_scenes_with_zones(document, &zones));
        }
        // The deterministic pass found no script page: this is the seam the VLM
        // structural pass was designed for.
        match self
            .detect_zones_with_vlm(job, worker_id, pdf_bytes, document, heartbeat)
            .await
        {
            Ok(answer) => match answer.validate(document) {
                Ok(vlm_zones) => {
                    let mut segmented = extract_scenes_with_zones(document, &vlm_zones);
                    segmented
                        .plan
                        .set_source(breakdown_core::ai::PlanSource::Vlm);
                    tracing::info!(
                        worker_id,
                        job_id = %job.id.as_uuid(),
                        pages = vlm_zones.pages().len(),
                        chunks = segmented.chunks.len(),
                        "ai-import: VLM structural zoning re-zoned an unrecognised template (issue #1013)"
                    );
                    return Ok(segmented);
                }
                Err(error) => {
                    // A rejected answer is a BOUNDED validation failure, not a
                    // retry storm: log once and keep today's widening.
                    tracing::warn!(
                        worker_id,
                        job_id = %job.id.as_uuid(),
                        reason = %error,
                        "ai-import: VLM zone answer rejected; falling back to the widened deterministic segmentation (issue #1013)"
                    );
                }
            },
            // A lost claim is NOT a fail-open condition (CodeRabbit review, PR
            // #1018): the new owner is already redoing the work, so falling
            // back would let this worker keep going with no right to the result.
            Err(error) if matches!(error, DomainError::Conflict { .. }) => return Err(error),
            Err(error) => {
                tracing::warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "ai-import: VLM structural zoning unavailable; falling back to the widened deterministic segmentation (issue #1013)"
                );
            }
        }
        zones.widen_to_script_body();
        Ok(extract_scenes_with_zones(document, &zones))
    }

    /// One bounded VLM page-label loop (issue #1013).
    ///
    /// Renders, sends and drops ONE page at a time — the same ownership rule the
    /// schedule path follows, so retained image memory is one page and the
    /// document-wide byte ceiling still applies. Bounded twice: by page count
    /// (`AI_IMPORT_MAX_ZONING_PAGES`) and by rendered bytes.
    ///
    /// Two further rules come from the schedule page loop, both from the
    /// CodeRabbit review of PR #1018: the claim is re-checked before every paid
    /// request (a reclaimed job must not keep buying pages), and every paid
    /// request goes on the job row's billed-call ledger **before** the loop
    /// continues — attributed to the VISION pair, because that is who billed it.
    async fn detect_zones_with_vlm(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        pdf_bytes: &[u8],
        document: &breakdown_core::ai::StructuredDocument,
        heartbeat: Option<&super::heartbeat::LeaseHeartbeat>,
    ) -> Result<breakdown_core::ai::ZoneLabelAnswer, DomainError> {
        let Some(vision) = self.vision.as_ref() else {
            return Err(DomainError::validation(
                "no vision slot configured for the structural-zoning pass",
            ));
        };
        let page_count = document.page_count();
        let max_pages = max_zoning_pages_from_env();
        if page_count > max_pages {
            return Err(DomainError::validation(format!(
                "document has {page_count} pages, more than AI_IMPORT_MAX_ZONING_PAGES ({max_pages}); \
                 the VLM zoning pass is skipped"
            )));
        }
        let max_rendered_total = max_rendered_total_bytes_from_env();
        let mut rendered_total = 0_usize;
        let mut answer = breakdown_core::ai::ZoneLabelAnswer::default();
        for page in &document.pages {
            let rendered = self
                .extractor
                .render_page(
                    pdf_bytes,
                    page.page_number,
                    RenderOptions::new(
                        breakdown_core::ai::DEFAULT_TARGET_DPI,
                        DEFAULT_MAX_RENDER_BYTES,
                    ),
                )
                .await?;
            rendered_total = rendered_total.saturating_add(rendered.png_bytes.len());
            if rendered_total > max_rendered_total {
                return Err(DomainError::validation(format!(
                    "rendered zoning pages exceed the document-wide byte ceiling \
                     ({rendered_total} > {max_rendered_total})"
                )));
            }
            // `render_page` awaited, so another worker may own the job by now —
            // stop BEFORE the paid request instead of buying a page for a job
            // this worker no longer holds (same rule as the schedule path).
            ensure_claim_holds(heartbeat, job.id, worker_id)?;
            let hint = render_schedule_page_spatial_hint(page);
            let request = breakdown_core::ai::LlmVisionRequest {
                provider: vision.provider,
                model: vision.model.clone(),
                prompt: ZONING_PROMPT.to_owned(),
                user_context: format!(
                    "Document: {} pages. Label page {} of {}.",
                    page_count, page.page_number, page_count
                ),
                page: breakdown_core::ai::LlmVisionPageInput {
                    page_number: page.page_number,
                    png_bytes: rendered.png_bytes,
                    spatial_text_hint: hint,
                },
                max_tokens: self.bounds.max_tokens_per_req,
                response_schema: None,
                // The assistant model's effort choice does not describe this
                // model (issue #1013 §5.1): defer to the provider default.
                reasoning_effort: None,
                zdr_attested: vision.zdr_attested,
            };
            let outcome = match vision.client.chat_vision_zone_labels(&request).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    // A rejected answer may still have been billed (the adapter
                    // attaches the usage of a decoded-but-invalid response), so
                    // persist what it carries before the fail-open fallback.
                    if let Some(calls) = error.billed_usage() {
                        append_zoning_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job,
                            worker_id,
                            vision.provider,
                            &vision.model,
                            calls,
                        )
                        .await;
                    }
                    return Err(error);
                }
            };
            // The ledger append comes BEFORE the loop continues: a later page's
            // failure, or a rejected answer, must not discard the paid requests
            // of the pages before it.
            append_zoning_usage(
                self.queue.as_ref(),
                self.previews.usage_spool(),
                job,
                worker_id,
                vision.provider,
                &vision.model,
                outcome.calls(),
            )
            .await;
            answer.pages.extend(outcome.output.pages);
            // `rendered` is dropped here: the next page renders into a fresh
            // allocation, so no PNG is retained (same rule as the page loop).
        }
        tracing::debug!(
            worker_id,
            job_id = %job.id.as_uuid(),
            pages = answer.pages.len(),
            "ai-import: VLM zone labels collected"
        );
        Ok(answer)
    }

    /// Process already extracted **flat text**. This seam keeps PDF subprocess
    /// tests separate from deterministic worker tests.
    ///
    /// The text is segmented through `SegmentedScript::from_flat_text`, i.e. the
    /// single-zone (`ScriptBody`) seam: a caller that already has flat text has
    /// no page structure to classify, and inventing one would change what the
    /// existing string-level tests pin. Production goes through
    /// [`Self::process`] → [`Self::process_segmented`] with the zone-aware
    /// segmentation of the extracted document.
    pub async fn process_text(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        text: &str,
    ) -> Result<String, DomainError> {
        let segmented = SegmentedScript::from_flat_text(text);
        self.process_segmented(job, worker_id, &segmented).await
    }

    /// Process one already segmented script (ADR-041 `D3`, issue #959).
    ///
    /// A script job makes one LLM call per chunk (up to `max_chunks_per_script`
    /// of up to `request_timeout_secs` each), which far outlives a single lease
    /// window. A [`LeaseHeartbeat`] therefore renews the claim while the loop
    /// runs, and the loop aborts as soon as the heartbeat reports the claim
    /// was lost — continuing would burn LLM spend on a job another worker has
    /// already taken over.
    pub async fn process_segmented(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        segmented: &SegmentedScript,
    ) -> Result<String, DomainError> {
        self.process_segmented_with_cast(job, worker_id, segmented, &[])
            .await
    }

    /// Process one segmented script with the pre-loaded season cast available
    /// to the deterministic category resolver (issue #961).
    pub async fn process_segmented_with_cast(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        segmented: &SegmentedScript,
        existing_season_cast: &[ExistingSeasonCharacter],
    ) -> Result<String, DomainError> {
        let started = Instant::now();
        let heartbeat = self.start_heartbeat(job.id, worker_id);
        let chunks = &segmented.chunks;
        // Issue #961: the directory and the neighbour brackets are built ONCE
        // for this extraction and borrowed by every chunk. No `Arc`, no
        // repository lookup in the loop, no re-parse per scene.
        let cast_directory = &segmented.cast_directory;
        // The normalized view is computed once per chunk and reused by the
        // document-level cast fallback after the chunk loop (issue #1107).
        let normalized_chunk_texts: Vec<String> = chunks
            .iter()
            .map(|chunk| normalize_kerning(&chunk.text, cast_directory))
            .collect();
        let chunk_neighbors = neighbor_brackets(chunks);
        let zero_dialogue_roles = zero_dialogue_generic_roles(chunks);
        // Aligned with the preview rows the chunk loop pushes; Pass 2 indexes it
        // by `gap.scene_index` (one preview row may come from a model split).
        let mut scene_neighbors: Vec<SceneNeighbors> = Vec::new();
        // Which chunk text produced each preview row, aligned with
        // `scene_neighbors`; the after-loop cast fallback reads the scene's own
        // text through it.
        let mut scene_chunk_indices: Vec<usize> = Vec::new();
        // The block the DOCUMENT states (issue #827), from the deterministic
        // `Block:` page-header scan — zero extra LLM tokens. Deliberately
        // separate from the job's import TARGET (`job.target`): "the script
        // says block 2" and "this import writes into block 1" are two facts,
        // and only keeping them apart lets a reviewer compare them before the
        // apply's cross-block guard would refuse the run.
        let script_block = segmented.block_number;
        // Issue #1023: how many scenes the DOCUMENT declares on its scene-index
        // pages. `None` for a document without an index — then the chunk count is
        // the only statement available and stays the fallback.
        let declared_scene_count = segmented
            .declared_scene_count
            .and_then(|declared| u32::try_from(declared).ok());
        let chunk_count = u32::try_from(chunks.len()).map_err(|error| {
            DomainError::validation(format!(
                "script chunk count exceeds telemetry range: {error}"
            ))
        })?;
        // Issue #1023 (review rounds 1 and 6): ONE block carries one scene identity only
        // when EVERY block was actually reconciled against the document — a count match
        // is not identity, because a degraded index can declare N scenes without
        // identifying a single chunk. With identity resolved, a model row beyond the
        // first cannot be a scene of its own; without it, the pre-#1023 multi-row
        // behaviour stays, because there the chunker's cut is not a scene contract and a
        // model split may be the only evidence of a scene it merged.
        let one_scene_per_block =
            !chunks.is_empty() && chunks.iter().all(|chunk| chunk.scene_number.is_some());
        // Whether the chunker's cut and the document's own scene index AGREE — the
        // statement the corpus gate itself makes (issue #1023/#959): the index was
        // read (`declared_scene_count`), it declares exactly as many scenes as the
        // cut produced, no `SceneIndex`-vs-body drift was reported, and the numbers
        // are distinct. `one_scene_per_block` alone is NOT that statement (review
        // round 4): it only asks whether every chunk carries SOME number, and a
        // number can be read out of a body heading — so a numbered but
        // unreconciled chunk may still hold two scenes, and the flat-text seam
        // declares no index at all (`declared_scene_count == None`).
        let identity_reconciled = one_scene_per_block
            && segmented.uncertainties.is_empty()
            && segmented.declared_scene_count == Some(chunks.len())
            && {
                let mut numbers: Vec<u32> = chunks
                    .iter()
                    .filter_map(|chunk| chunk.scene_number)
                    .collect();
                numbers.sort_unstable();
                numbers.dedup();
                numbers.len() == chunks.len()
            };
        if let Err(error) = validate_chunk_count(chunks.len(), self.bounds.max_chunks_per_script) {
            self.fail(job.id, worker_id, &error).await?;
            return Err(error);
        }
        if chunks.is_empty() {
            let error =
                DomainError::validation("script did not contain an INT./EXT. scene heading");
            self.fail(job.id, worker_id, &error).await?;
            return Err(error);
        }

        // Issue #827: the DETERMINISTIC scan's block seeds the stored preview
        // here, not in the per-chunk merge below — otherwise a preview whose
        // header the scan read but the model did not repeat would be stored
        // without the block the document states (CodeRabbit review). The
        // model only ever fills a gap (`is_none` guard in the chunk loop).
        let mut context = ScriptContext {
            block_number: script_block,
            ..ScriptContext::default()
        };
        // Issue #675: real token/energy usage accumulated across all chunks.
        // Issue #768: this accumulator is the **extraction** component only —
        // the Decision-Model calls (chunk scoring + Pass-2 continuity) feed
        // `decision_usage` below, so each component is priced with the rate card
        // of the model that actually consumed it.
        // Issue #794: it keeps the per-call ledger too, because the provider
        // caps energy per request — the summed counters cannot be re-split.
        let mut extraction_usage = UsageAccumulator::default();
        // Issue #970 (CodeRabbit review PR #967): the job row's **per-request
        // billed-call ledger** carries every paid request of the earlier
        // attempts, so the completion-time telemetry covers the whole job and
        // not only this attempt.
        //
        // It is seeded entry by entry, never as one aggregate (CodeRabbit
        // review, PR #967 round 13): the sum of the entries cannot be re-split,
        // and the #794 energy cap is per request. It is also the ONLY seed —
        // the completion-time counters are not read back, so a crash between
        // the telemetry write and `mark_succeeded` cannot count a replayed
        // stored chunk twice (CodeRabbit review, PR #967 round 13).
        //
        // A FAILED read propagates BEFORE any paid work: continuing from zero
        // would lose the persisted accounting (CodeRabbit review, PR #967
        // round 8) — the failed read is not evidence of zero.
        // Issue #1093: a paid call whose ledger write failed during an earlier
        // attempt is parked in the durable spool. It is a paid request of THIS
        // job, so it is drained into the ledger BEFORE the seed is read —
        // otherwise the completion telemetry and the cost snapshot of this
        // attempt would omit it for good.
        drain_usage_spool(
            self.queue.as_ref(),
            self.previews.usage_spool(),
            job.id,
            worker_id,
        )
        .await?;
        let prior_calls = self.queue.recorded_billed_calls(job.id).await?;
        extraction_usage.record_all(&BilledCall::usages(&prior_calls));
        let mut decision_usage = UsageAccumulator::default();
        // Issue #970 round 14: this attempt's OWN requests, priced with this
        // worker's pair at completion. The prior attempts' entries stay
        // attributed to the pair that billed them (a re-drive may run under a
        // different model), so the cost snapshot never prices an old request
        // with a new rate card.
        let mut attempt_calls: Vec<LlmCallUsage> = Vec::new();
        // Issue #668: count of meta-summaries the deterministic guard
        // rewrote to `null` across the whole job — the prompt/model
        // regression signal logged before the job succeeds.
        let mut meta_rewrites = 0usize;
        // Issue #1081 (TL;DR gaps): `summaries_retried` counts the rows the
        // bounded re-request filled in, `summary_gaps` the rows that still reach
        // the preview without a summary. Both are job-level signals: the gap
        // count is the rate the field report measured at 20-30 % of scenes, and
        // the retry count is what one extra call per affected chunk bought.
        let mut summaries_retried = 0u32;
        let mut summary_gaps = 0u32;
        // Issue #1089 (lever 3, the field-driven generalisation of the same
        // seam): `characters_retried` counts the rows whose EMPTY cast the one
        // bounded re-request filled, `character_gaps` the rows that still reach
        // the preview without a cast member. The pair is the measurement the
        // lever owes: it says how much of the `scenes_without_characters` column
        // of the cross-model matrix (`config/ai_model_parity.tsv`) the SAME paid
        // call recovered — and, by subtraction, how much a paid cast-only
        // re-request would still have to buy.
        let mut characters_retried = 0u32;
        let mut character_gaps = 0u32;
        // Per-chunk scoring signals (issue #722): sanitized-summary flags
        // and dropped-costume counts, aligned with the scenes each chunk
        // pushes into `context.scenes`.
        let mut sanitized_flags: Vec<bool> = Vec::new();
        let mut dropped_costumes: Vec<usize> = Vec::new();
        // Issue #1080: draft "figures" whose name cannot identify anybody —
        // JSON debris, punctuation, the extraction's own field vocabulary. The
        // job-level count is the prompt/model regression signal (a live run put
        // nine of them into one season's cast list).
        let mut characters_dropped = 0u32;
        // Scene reconciliation counters (issue #758). `scenes_extracted` counts
        // the rows the MODEL returned; `scenes_synthesized` counts rows rebuilt
        // from the deterministic heading after a chunk returned no rows at all.
        // The two never overlap, so `chunk_count > scenes_extracted` keeps
        // naming the shortfall even when the synthesized rows preserve every
        // scene.
        let mut scenes_extracted = 0u32;
        let mut scenes_synthesized = 0u32;
        // Issue #1023: model rows folded back into the first row of their chunk
        // because they merely restated its heading. Counted so the fold is
        // observable — a fold happening on every chunk is a prompt/model
        // regression signal, not a silent repair.
        let mut scenes_folded = 0u32;
        // Issue #961: a conflicting cast-directory identity is reported ONCE
        // per job, even when several scenes/rows mention the same figure.
        let mut conflict_notified: Vec<String> = Vec::new();
        // Preview rows whose own Decision Model scoring request failed after
        // the bounded quick retry, plus whether any request failed at all
        // (issue #767). Summed across chunks and recorded in the job's decision
        // telemetry, which is what turns "no stars on some rows" into an
        // explainable, persisted fact.
        let mut decision_scoring = super::decision_scoring::ScoringReport::default();
        // Issue #762: the source-text bytes of every chunk, in chunk order —
        // exactly the bytes the model is handed below (`source_text`). Their
        // sum is this attempt's byte budget, their per-chunk values are the
        // increments of the published numerator.
        let chunks_bytes: Vec<u64> = chunks
            .iter()
            .map(|chunk| u64::try_from(source_text_len(chunk)).unwrap_or(u64::MAX))
            .collect();
        // Throttled live progress (issue #664): published once after
        // chunking, once per completed chunk, and at the storing boundary —
        // NEVER per LLM token. Owner-fenced, so a displaced worker's write
        // is rejected and it aborts before its next billable call.
        let mut progress = AiImportProgress {
            // Issue #871: set from the stored chunk prefix below, once the
            // chunk store has been read.
            resumed_from: None,
            stage: AiImportStage::Extracting,
            chunk: Some(0),
            chunks_total: Some(chunk_count),
            episodes_seen: Vec::new(),
            // Issue #827: the block the script states, published from the very
            // first frame (the document is already fully scanned). `None` is
            // honest absence — the client then renders the import target as
            // the associated block instead of an empty field.
            block_number: script_block,
            // ETA anchor (issue #762). `claim_next*` stamps `updated_at = now()`
            // in the same statement that flips the job to `running` and clears
            // `progress`, so this anchor and the counters next to it always
            // belong to the CURRENT attempt: a retry restarts the estimate
            // instead of inheriting the previous attempt's rate.
            started_at: Some(job.updated_at),
            // Byte budget (issue #762) — published below, once the chunks are
            // known. Chunk cost is heterogeneous (one scene per chunk, scene
            // lengths differ by an order of magnitude), so bytes are the
            // materially better ETA basis than the chunk count.
            done_bytes: None,
            total_bytes: None,
            // Stamped by `publish_progress` with the actual write time.
            written_at: None,
        };
        progress.set_byte_budget(chunks_bytes.iter().copied().fold(0u64, u64::saturating_add));

        // Issue #871 (workstream B, D-B7): open this attempt's chunk set. The
        // fingerprint decides whether the stored chunks belong to the SAME
        // configuration; a mismatch deletes them and restarts at chunk 0 rather
        // than resuming across two models, two prompts or two chunkings.
        let (resumed_from, stored, extraction_key) = self
            .open_chunk_set(job, worker_id, &self.prompt, chunk_count, segmented)
            .await?;
        if resumed_from > 0 {
            // The bar must not snap back to zero (D-B5): the first frame already
            // reports the stored prefix, and `resumed_from` is what lets a client
            // derive a rate from `chunk - resumed_from` instead of reading 25
            // chunks in one second.
            progress.chunk = Some(resumed_from);
            progress.resumed_from = Some(resumed_from);
            // The bytes and episodes of the resumed chunks are already known, so
            // the first frame starts where the stored prefix ends.
            progress.record_done_bytes(
                chunks_bytes
                    .iter()
                    .take(resumed_from as usize)
                    .copied()
                    .fold(0u64, u64::saturating_add),
            );
            for resumed_chunk in chunks.iter().take(resumed_from as usize) {
                progress.record_episode(resumed_chunk.episode.as_ref());
            }
            tracing::info!(
                job_id = %job.id.as_uuid(),
                resumed_from,
                chunks = chunk_count,
                "#871 chunk resume: continuing at the first uncompleted chunk"
            );
        }
        if let Some(first) = chunks.first() {
            progress.record_episode(first.episode.as_ref());
        }
        super::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
        // Issue #871: the breaker consult for THIS attempt, bound to the pair the
        // attempt actually resolved (`resolve_config`), not to the enqueue-time
        // snapshot.
        let mut gate = ProviderGate {
            queue: self.queue.as_ref(),
            provider: self.provider,
            model: &self.model,
            threshold: self.bounds.breaker_failure_threshold,
            enabled: self.bounds.breaker_enabled,
            // Issue #942 W1: this attempt carries the half-open trial token, so
            // its first chunk's call is a single, un-retried trial.
            trial: trial_pending(
                self.queue.as_ref(),
                self.provider,
                &self.model,
                job.id,
                self.bounds.breaker_enabled,
            )
            .await,
        };
        // Issue #1092: the claim guard every paid call of this attempt consults
        // between its tries — the same question the loop already asks before
        // each chunk (`ensure_claim_holds`), asked at the seam that owns the
        // retries. Built once and borrowed: it reads the live heartbeat flag, so
        // the answer is always the current one.
        let claim = || ensure_claim_holds(heartbeat.as_ref(), job.id, worker_id);
        for (chunk_index, chunk) in chunks.iter().enumerate() {
            // Issue #942 W1 follow-up: trial ownership is a fact about the NEXT
            // paid call, not about the whole attempt. A successful first chunk
            // closes the breaker through `record_success` — which clears the
            // token — so without this re-read every later chunk of the same
            // attempt would keep running un-retried and a transient failure there
            // would skip `max_attempt_retries` entirely. Re-read only while a
            // trial is still in play, so a non-trial attempt pays nothing; the
            // budget stays fixed WITHIN one `retry_bounded` invocation, which is
            // what keeps the trial a single request.
            if gate.trial {
                let trial = trial_pending(
                    self.queue.as_ref(),
                    self.provider,
                    &self.model,
                    job.id,
                    self.bounds.breaker_enabled,
                )
                .await;
                gate = ProviderGate { trial, ..gate };
            }
            // Hoisted because the grounding check below must verify a quote
            // against the bytes the model was given. Issue #961 adds a
            // dictionary-gated normalized view for Ghostscript kerning splits;
            // the check accepts BOTH that view and the verbatim chunk, never an
            // arbitrary paraphrase, and never the trailing context block.
            let raw_scene_text = format!("{}\n{}", chunk.heading, chunk.text);
            let normalized_text = normalized_chunk_texts
                .get(chunk_index)
                .map_or("", String::as_str);
            let normalized_scene_text = format!("{}\n{}", chunk.heading, normalized_text);
            // The context is trailing metadata, not scene prose: the heading
            // stays the first line and the prompt marks the block as reference
            // only, so a cast name can never be quoted as wardrobe evidence.
            let document_context =
                render_document_context(cast_directory, chunk_neighbors.get(chunk_index));
            let source_text = format!("{normalized_scene_text}\n\n{document_context}");
            let request = LlmChatRequest {
                provider: self.provider,
                model: self.model.clone(),
                prompt: self.prompt.clone(),
                source_text: source_text.clone(),
                max_tokens: self.bounds.max_tokens_per_req,
                response_schema: None,
                // Explicit level, else the curated profile, else no field (see
                // `resolved_reasoning_effort` — shared with the schedule path).
                reasoning_effort: resolved_reasoning_effort(
                    self.provider,
                    &self.model,
                    self.reasoning_effort,
                )
                .map(|effort| effort.as_str().to_owned()),
            };
            // Issue #1081: the bounded summary re-request sends the SAME request
            // the extraction got, so the clone has to be taken before the paid
            // call moves it. A retry that changed the prompt would be a second
            // experiment, not a repair.
            let summary_retry_request = request.clone();
            // Stop before the next paid call: another worker owns the job.
            ensure_claim_holds(heartbeat.as_ref(), job.id, worker_id)?;
            let index = u32::try_from(chunk_index).map_err(|error| {
                DomainError::validation(format!("script chunk index exceeds range: {error}"))
            })?;
            // Issue #871 (D-B3): a chunk inside the stored prefix was already
            // paid for and already produced its rows — resume it from the store
            // instead of asking (and paying) again. It is fed through the SAME
            // merge body below, so a resumed attempt assembles an identical
            // preview.
            let resumed_chunk = stored.get(&index);
            let call_result = if let Some(stored_chunk) = resumed_chunk {
                Ok((stored_chunk.payload.clone(), Vec::new()))
            } else {
                // Issue #871 (D-A5): the chunk boundary before a PAID call is
                // the mid-run abort point. The in-flight request is NOT
                // aborted (an aborted HTTP request is not refunded), so the
                // only honest saving is not starting the next one — the
                // overspend bound is exactly one chunk per worker. Stored
                // prefix chunks make no call, so they never consult the
                // breaker.
                if !gate.admits().await {
                    // No paid call was started, so there is no provider
                    // failure to narrate (issue #942 W2 synthesizes one).
                    hold_job(
                        self.queue.as_ref(),
                        &self.bounds,
                        job.id,
                        worker_id,
                        &gate,
                        index,
                        None,
                    )
                    .await?;
                    return Ok(String::new());
                }
                retry_chat(
                    self.client.as_ref(),
                    request,
                    self.bounds.max_attempt_retries as usize,
                    &gate,
                    Some(&claim),
                )
                .await
            };
            match call_result {
                Ok((partial, call_calls)) => {
                    // Issue #970 (CodeRabbit review PR #967 round 13): the paid
                    // requests go on the job row's ledger BEFORE the chunk is
                    // stored. A crash between the two writes then re-pays the
                    // chunk and counts it twice — which is honest, the provider
                    // billed it twice — while the opposite order could store a
                    // chunk whose accounting the ledger never received.
                    append_billed_calls_with_retry(
                        self.queue.as_ref(),
                        self.previews.usage_spool(),
                        job.id,
                        worker_id,
                        &attributed(self.provider, &self.model, &call_calls),
                        Uuid::now_v7(),
                    )
                    .await?;
                    // Issue #871 (D-B3): store the freshly paid result BEFORE the
                    // merge consumes it — the stored unit is the raw parse, and a
                    // crash after this write but before the merge costs nothing.
                    //
                    // Issue #1081 (review round 1): the raw parse and its usage are
                    // kept in scope, because the bounded summary repair below writes
                    // the SAME row again with the repair attached — the stored unit
                    // stays the first paid call, never the merge's output.
                    let mut stored_parse: Option<ScriptContext> = None;
                    let mut stored_usage = LlmCallUsage::default();
                    if resumed_chunk.is_none()
                        && let Some(store) = &self.chunks
                    {
                        // Re-check the claim right before the write: the store's
                        // row lock is the real fence, but stopping here keeps a
                        // displaced worker from even attempting it.
                        ensure_claim_holds(heartbeat.as_ref(), job.id, worker_id)?;
                        // The stored unit is one paid call, so its usage is the
                        // summed counters. The job row's ledger keeps the
                        // per-request entries the pricing needs.
                        let parse = partial.clone();
                        let usage = LlmCallUsage::total(&call_calls);
                        store
                            .put(
                                job.id,
                                worker_id,
                                &extraction_key,
                                &StoredChunk {
                                    chunk_index: index,
                                    payload: parse.clone(),
                                    usage,
                                    // No repair yet: the paid re-request below is
                                    // what fills this, in its own `put`.
                                    repair: None,
                                },
                            )
                            .await?;
                        stored_parse = Some(parse);
                        stored_usage = usage;
                    }
                    // Index of the first scene THIS chunk pushes (issue
                    // #722): the scoring pass slices the chunk's scenes out
                    // of the preview.
                    let chunk_first_scene = context.scenes.len();
                    // The tail of `stable_draft_ref`: the chunk's own 1-based scene
                    // position, DERIVED from how many rows the preview already
                    // carries instead of counted by hand (issue #1097). The old
                    // counter was only advanced for a chunk the model answered
                    // with NO rows, so every normally extracted row of every chunk
                    // carried ordinal 0 — and two chunks whose heading is the same
                    // (`I/T - KLINIKUM / OP` twice, the norm in a broadcast script
                    // whose slug lines carry no scene number) produced the SAME
                    // reference, which made such a preview unapplyable (the apply
                    // keys its mappings by `draft_ref`). Two rows of ONE chunk stay
                    // apart through the index suffix.
                    let chunk_ordinal = chunk_first_scene + 1;
                    // Issue #758: the model's own row count for THIS chunk,
                    // captured before the loop consumes the vector. Zero rows
                    // is the one unambiguous loss signal; a merged
                    // index+body heading legitimately yields a single row, so
                    // "fewer rows than headings" is NOT a defect.
                    let chunk_model_rows = partial.scenes.len();
                    scenes_extracted = scenes_extracted
                        .saturating_add(u32::try_from(chunk_model_rows).unwrap_or(u32::MAX));
                    // Issue #675: accumulate real token/energy usage across
                    // every chunk of the job (extraction component, #768) —
                    // `record_all` keeps every REQUEST in the ledger (#794).
                    // Empty for a resumed chunk: its entries came from the
                    // seed above.
                    attempt_calls.extend_from_slice(&call_calls);
                    extraction_usage.record_all(&call_calls);
                    if context.title.is_none() {
                        context.title = partial.title;
                    }
                    // Block fallback (issue #827): the deterministic scan is
                    // authoritative — it already seeded `context.block_number`
                    // above — so the model's value only fills a gap the scan
                    // could not read (a header in a foreign shape). Both the
                    // preview and the progress stay honest about that.
                    if let Some(block) = partial.block_number
                        && context.block_number.is_none()
                    {
                        context.block_number = Some(block);
                    }
                    if let Some(block) = partial.block_number
                        && progress.block_number.is_none()
                    {
                        progress.block_number = Some(block);
                    }
                    // Issue #1023 (review round 1): fold the rows this chunk's
                    // block does not own BEFORE the per-row pipeline runs, so the
                    // retained row carries everything the folded rows extracted,
                    // the row indices the model's uncertainties name still exist,
                    // and one document scene never reaches the preview as two own
                    // identities.
                    let mut folded = fold_chunk_rows(
                        partial.scenes,
                        &chunk.heading,
                        (&raw_scene_text, &normalized_scene_text),
                        one_scene_per_block,
                    );
                    // Issue #1081: a chunk that answered without a TL;DR for a
                    // block that STATES prose gets exactly ONE bounded re-request
                    // before anything downstream sees the row. Measured live
                    // (292.pdf, three runs, two provider families): roughly half
                    // the scenes that arrived blank were prose blocks the model
                    // simply answered `null` for, and the omission was silent —
                    // the preview carried `summary: null`, no uncertainty and no
                    // log line, so a quarter of the episode's cards rendered
                    // without a synopsis and nothing said why.
                    //
                    // Bounded on purpose: one extra call per affected chunk, no
                    // retry of the retry. The re-request is the SAME request
                    // (`summary_retry_request`), so it is a repair and not a
                    // second experiment, and only the MISSING summary is taken
                    // from the answer — every other field of the first answer
                    // stays authoritative. A block with no prose (a cross-cut
                    // stub: day marker, cast list, `Wechselschnitt mit Bild n`)
                    // is NOT re-requested: there is nothing to summarise, so the
                    // call would buy nothing and the row is left (correctly) blank.
                    // Two gates, two questions (review round 5): the paid
                    // re-request is worth it only for a block that states PROSE
                    // (`SUMMARY_PROSE_MIN_WORDS`), while a blank TL;DR is REPORTED
                    // for any block that states an action sentence at all — a short
                    // scene like `Ben prüft die Kostüme.` is far below the paid
                    // threshold yet its missing synopsis is still a model gap the
                    // reviewer must see. A cast list or a cross-cut stub states no
                    // sentence, so it gets neither.
                    let prose_block = block_body_states_prose(&chunk.text);
                    let action_block = block_body_states_action(&chunk.text);
                    // Per retained row: did the REPAIR answer a meta-summary that the
                    // #668 guard discarded? That rewrite is a scoring signal on the row
                    // even when it left the synopsis blank (review round 7), exactly like
                    // the fold's own rewrite flag — without it a scored preview would say
                    // `None` (nothing scored) about a summary that WAS scored and found to
                    // be junk.
                    let mut repair_rewritten: Vec<bool> = Vec::new();
                    // Per retained row: did the SEAM fill this row's cast (issue
                    // #1089, review round 1)? The recovery counter is derived from
                    // this flag AFTER the #1080 verifier ran, so a repaired cast
                    // that named nobody is reported as a gap instead of being
                    // counted as recovered and as a gap in the same log line.
                    let mut repair_cast_filled: Vec<bool> = Vec::new();
                    // Did this chunk enter the repair path at all? The cast-gap
                    // note has to tell "the re-request ran and returned no usable
                    // cast" apart from "no re-request was bought, because the paid
                    // gate is the missing TL;DR" (review round 1).
                    let mut repair_ran = false;
                    // The PAID gate stays the #1081 summary trigger, and that is a
                    // deliberate cost decision rather than an oversight (issue
                    // #1089, lever 3): what the seam FILLS and REPORTS is now
                    // field-driven ([`REPAIRABLE_FIELDS`]), but it still BUYS at
                    // most the one call a missing TL;DR already paid for. A
                    // cast-only gap is repaired for free whenever such a call
                    // happens (the two gaps are the same under-answering
                    // behaviour, so they co-occur); letting a cast gap buy a call
                    // of its own would add up to one extra call per prose chunk —
                    // real money that no measurement has yet justified, so it is
                    // not adopted here. `characters_retried` vs `character_gaps`
                    // is the number that decides it.
                    if prose_block && folded.rows.iter().any(needs_summary) {
                        // The cast-gap note distinguishes "this chunk bought a
                        // re-request that did not supply a cast" from "no
                        // re-request was bought at all" (review round 1), so the
                        // fact is recorded on ENTRY: a failed call also did not
                        // supply one.
                        repair_ran = true;
                        // Issue #1081 (review round 1): a resumed chunk carries the
                        // repair it ALREADY paid for, so the stored answer is
                        // replayed instead of bought again. A chunk stored before
                        // the `repair` slot existed answers `None` and takes the
                        // paid path below — the same path a fresh chunk takes.
                        let replayed = resumed_chunk.and_then(|stored| stored.repair.clone());
                        let repaired = if let Some(stored_repair) = replayed {
                            tracing::info!(
                                job_id = %job.id.as_uuid(),
                                chunk_index = chunk.index,
                                heading = %chunk.heading,
                                "ai-extraction: replaying the stored summary repair instead of buying it again (issue #1081)"
                            );
                            Some(stored_repair)
                        } else {
                            // The trial snapshot is a fact about the NEXT paid call
                            // (review round 5, same reasoning as the chunk loop): a
                            // successful primary call closes the breaker and clears
                            // the token, so a stale `gate.trial` would run the repair
                            // with zero retries and a single 503 would leave the
                            // synopsis blank for no reason.
                            if gate.trial {
                                let trial = trial_pending(
                                    self.queue.as_ref(),
                                    self.provider,
                                    &self.model,
                                    job.id,
                                    self.bounds.breaker_enabled,
                                )
                                .await;
                                gate = ProviderGate { trial, ..gate };
                            }
                            ensure_claim_holds(heartbeat.as_ref(), job.id, worker_id)?;
                            match retry_chat(
                                self.client.as_ref(),
                                summary_retry_request,
                                self.bounds.max_attempt_retries as usize,
                                &gate,
                                Some(&claim),
                            )
                            .await
                            {
                                Ok((retried, retried_calls)) => {
                                    // The SUCCESS path needs the same care as the
                                    // failure path (review round 5): a ledger write
                                    // that fails here would return before the repair
                                    // is stored, so a reclaimed attempt would pay for
                                    // the repair again AND its usage would be missing
                                    // from the cost. One key, two windows, then fail.
                                    let ledger_key = Uuid::now_v7();
                                    if let Err(error) = append_billed_calls_with_retry(
                                        self.queue.as_ref(),
                                        self.previews.usage_spool(),
                                        job.id,
                                        worker_id,
                                        &attributed(self.provider, &self.model, &retried_calls),
                                        ledger_key,
                                    )
                                    .await
                                    {
                                        record_attempt_usage(
                                            self.queue.as_ref(),
                                            self.previews.usage_spool(),
                                            job.id,
                                            worker_id,
                                            // The FIRST window appended the
                                            // unfiltered list, and a zero-usage
                                            // response is still a billed call
                                            // (`append_zoning_usage`): filtering
                                            // here would write a SHORTER ledger
                                            // under the same key, and the key
                                            // guard makes the difference
                                            // unrecoverable (issue #1093,
                                            // CodeRabbit review PR #1104).
                                            Some(attributed(
                                                self.provider,
                                                &self.model,
                                                &retried_calls,
                                            )),
                                            ledger_key,
                                        )
                                        .await;
                                        return Err(error);
                                    }
                                    attempt_calls.extend_from_slice(&retried_calls);
                                    extraction_usage.record_all(&retried_calls);
                                    // Persist the repair with the chunk — the
                                    // ledger first (#970), then the row — so a
                                    // crash-resume replays this answer instead
                                    // of paying for it twice.
                                    if let Some(store) = self.chunks.as_ref()
                                        && let Some(payload) = resumed_chunk
                                            .map(|stored| &stored.payload)
                                            .or(stored_parse.as_ref())
                                    {
                                        ensure_claim_holds(heartbeat.as_ref(), job.id, worker_id)?;
                                        store
                                            .put(
                                                job.id,
                                                worker_id,
                                                &extraction_key,
                                                &StoredChunk {
                                                    chunk_index: index,
                                                    payload: payload.clone(),
                                                    usage: resumed_chunk
                                                        .map_or(stored_usage, |stored| {
                                                            stored.usage
                                                        }),
                                                    repair: Some(retried.clone()),
                                                },
                                            )
                                            .await?;
                                    }
                                    Some(retried)
                                }
                                Err(failure) => {
                                    // Issue #1092: a lost claim ends the WHOLE
                                    // attempt, not just this repair. The repair
                                    // is best-effort only towards the provider;
                                    // towards the claim it is not — the job now
                                    // belongs to another worker, and every write
                                    // of this one (the ledger append included)
                                    // would be refused by the fence. Stopping
                                    // here is what keeps the next chunk from
                                    // being bought at all.
                                    if failure.claim_lost {
                                        return Err(failure.error);
                                    }
                                    // A best-effort repair never fails the job:
                                    // the first answer is complete enough to
                                    // preview, and the per-row report below
                                    // names the gap either way. Its billed
                                    // requests still go on the ledger — the
                                    // provider charged for them — and, unlike a
                                    // repair failure, a LEDGER failure is not
                                    // best-effort (review round 1): the resumed
                                    // attempt reads its prior calls from that
                                    // ledger, so a silently missing entry would
                                    // under-report the cost of a chunk that was
                                    // paid for. Same `?` as the primary path
                                    // above, which is the #970 doctrine.
                                    let billed = failure.usage.unwrap_or_default();
                                    if !billed.is_empty() {
                                        // ONE idempotency key for BOTH write windows
                                        // (review round 3): if the first window's write
                                        // COMMITS but its acknowledgement is lost, the
                                        // storage-side guard sees this key again and
                                        // appends nothing, so the usage cannot be
                                        // counted twice. A fresh key in the second
                                        // window was exactly that double count.
                                        let ledger_key = Uuid::now_v7();
                                        if let Err(error) = append_billed_calls_with_retry(
                                            self.queue.as_ref(),
                                            self.previews.usage_spool(),
                                            job.id,
                                            worker_id,
                                            &attributed(self.provider, &self.model, &billed),
                                            ledger_key,
                                        )
                                        .await
                                        {
                                            // Review round 2: `?` alone dropped the
                                            // numbers on the floor. Give the usage its
                                            // own write window first — the same
                                            // bounded, idempotency-keyed route the
                                            // in-flight-chunk path uses before a hold or
                                            // a terminal failure (issue #970), i.e. a
                                            // SECOND set of attempts against a database
                                            // that may have recovered — and only then
                                            // fail the attempt. Continuing silently was
                                            // the round-1 defect; failing with the
                                            // number unrecorded was this one.
                                            record_attempt_usage(
                                                self.queue.as_ref(),
                                                self.previews.usage_spool(),
                                                job.id,
                                                worker_id,
                                                // Same list as the first window
                                                // above — the key guard would
                                                // make any difference permanent
                                                // (issue #1093, CodeRabbit review
                                                // PR #1104).
                                                Some(attributed(
                                                    self.provider,
                                                    &self.model,
                                                    &billed,
                                                )),
                                                ledger_key,
                                            )
                                            .await;
                                            return Err(error);
                                        }
                                        attempt_calls.extend_from_slice(&billed);
                                        extraction_usage.record_all(&billed);
                                    }
                                    tracing::warn!(
                                        job_id = %job.id.as_uuid(),
                                        chunk_index = chunk.index,
                                        heading = %chunk.heading,
                                        error = %failure.error,
                                        "ai-extraction: the bounded summary re-request failed; the row keeps its blank synopsis (issue #1081)"
                                    );
                                    None
                                }
                            }
                        };
                        if let Some(repaired) = repaired {
                            let mut filled_here = 0u32;
                            repair_rewritten = vec![false; folded.rows.len()];
                            repair_cast_filled = vec![false; folded.rows.len()];
                            // RAW reply counts, taken before the fold merges rows
                            // (review round 5): with `one_scene_per_block` two
                            // unnumbered rows fold to one, so a post-fold count of
                            // 1 would call a two-row answer "single-row" and reopen
                            // the positional guess.
                            let repaired_model_rows = repaired.scenes.len();
                            // Fold the REPLY under the RECONCILED flag, not under
                            // `one_scene_per_block` (review round 6): merging extra
                            // rows into the chunk's own row also merges their
                            // SUMMARIES, so on an unreconciled chunk the fold itself
                            // could hand A the summary of B and the identity match
                            // would then copy it faithfully. Keeping the reply's rows
                            // distinct is what lets the matcher see that A is still
                            // blank.
                            let retried_rows = fold_chunk_rows(
                                repaired.scenes,
                                &chunk.heading,
                                (&raw_scene_text, &normalized_scene_text),
                                identity_reconciled,
                            );
                            // Rows are matched on the IDENTITY the document
                            // states, never on position (review round 1): the two
                            // answers are independent model outputs, so a
                            // multi-row chunk can answer `[A, B, C]` and then
                            // `[A, C, B]` — copying by index would hand B the
                            // summary of C, and a wrong TL;DR on the wrong scene
                            // is worse than a blank one, because a blank one is
                            // reported and a wrong one is not.
                            // Position may stand in for identity only when the
                            // document's own index RECONCILED the cut (so a chunk
                            // really is one scene — review round 4) and the first
                            // answer agrees by being a single row.
                            let positional_match_is_safe = identity_reconciled
                                && chunk_model_rows == 1
                                && repaired_model_rows == 1;
                            // Indexed rather than `iter_mut`: the matcher needs
                            // the WHOLE retained slice to tell a unique identity
                            // from a duplicated one (review round 5).
                            for index_in_chunk in 0..folded.rows.len() {
                                // Every field the seam may fill, not just the one
                                // that bought the call (issue #1089, lever 3).
                                let gaps = missing_repairable_fields(&folded.rows[index_in_chunk]);
                                if gaps.is_empty() {
                                    continue;
                                }
                                let Some(retried_row) = retry_row_for(
                                    &folded.rows[index_in_chunk],
                                    &folded.rows,
                                    &retried_rows.rows,
                                    chunk.scene_number,
                                    positional_match_is_safe,
                                    index_in_chunk == 0,
                                ) else {
                                    continue;
                                };
                                let filled = fill_repairable_fields(
                                    &mut folded.rows[index_in_chunk],
                                    retried_row,
                                    &gaps,
                                );
                                // The #668 guard runs on the candidate too — a
                                // re-request that answers with a meta-summary must
                                // not slip one into the preview, and its rewrite
                                // still counts as the prompt regression it is.
                                if filled.summary_rewritten {
                                    meta_rewrites = meta_rewrites.saturating_add(1);
                                    repair_rewritten[index_in_chunk] = true;
                                }
                                if filled.summary {
                                    summaries_retried = summaries_retried.saturating_add(1);
                                }
                                if filled.characters {
                                    // Not counted here: the verifier runs later
                                    // and may drop what the re-request supplied.
                                    // `repair_cast_filled` carries the fact to the
                                    // post-verification count (issue #1089, review
                                    // round 1).
                                    if let Some(flag) = repair_cast_filled.get_mut(index_in_chunk) {
                                        *flag = true;
                                    }
                                }
                                if filled.summary || filled.characters {
                                    filled_here = filled_here.saturating_add(1);
                                }
                            }
                            tracing::info!(
                                job_id = %job.id.as_uuid(),
                                chunk_index = chunk.index,
                                heading = %chunk.heading,
                                filled = filled_here,
                                "ai-extraction: the bounded summary re-request answered where the extraction had not (issue #1081)"
                            );
                        }
                    }
                    scenes_folded = scenes_folded
                        .saturating_add(u32::try_from(folded.folded).unwrap_or(u32::MAX));
                    for extra in &folded.unreconciled {
                        // The document declares ONE scene for this block, so a
                        // second row is content that had to be merged rather than
                        // an identity: reporting it keeps the reviewer in the loop
                        // (and blocks the apply until acknowledged).
                        context.uncertainties.push(Uncertainty {
                            scene_index: chunk_first_scene,
                            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
                            note: format!(
                                "the model returned a second row ({extra:?}) for the scene {:?}, \
                                 which the document declares once; its content was merged into that scene",
                                chunk.heading
                            ),
                            suggested_value: None,
                            kind: UncertaintyKind::FieldAmbiguity,
                            candidates: Vec::new(),
                        });
                    }
                    if folded.heading_unmatched {
                        // The document declares ONE scene for this block, and the model
                        // restated no heading of it: which row carries the document's
                        // scene number is then decided by answer ORDER — a blocking
                        // ambiguity, not a silent choice (issue #1023 review).
                        context.uncertainties.push(Uncertainty {
                            scene_index: chunk_first_scene,
                            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
                            note: format!(
                                "none of the model's {} rows restates the heading {:?} of the scene \
                                 the document declares once, so which row carries its scene number \
                                 is decided by answer order",
                                folded.folded + 1,
                                chunk.heading
                            ),
                            suggested_value: None,
                            kind: UncertaintyKind::FieldAmbiguity,
                            candidates: Vec::new(),
                        });
                    }
                    for conflict in &folded.conflicts {
                        context.uncertainties.push(Uncertainty {
                            scene_index: chunk_first_scene,
                            field: "extraction".to_owned(),
                            note: conflict.clone(),
                            suggested_value: None,
                            kind: UncertaintyKind::DroppedRow,
                            candidates: Vec::new(),
                        });
                    }
                    // The fold's original→retained row mapping, kept for the
                    // uncertainty remap below (the model's `scene_index` names a
                    // row of THIS chunk).
                    let retained_rows = folded.retained;
                    let summary_rewritten = folded.summary_rewritten;
                    // Recovery scans the whole chunk text, so it is safe only
                    // when this chunk owns one retained row. An unnumbered chunk
                    // that produced distinct scene rows keeps several rows and
                    // has no row-specific source evidence, so distributing the
                    // chunk-wide cast scan would attach one scene's cast line to
                    // another (CodeRabbit review, PR #1109).
                    let single_retained_row = folded.rows.len() == 1;
                    for (index_in_chunk, mut scene) in folded.rows.into_iter().enumerate() {
                        // Server-side truth beats the model's draft_ref: the
                        // heading comes from the document (extract_scenes) and
                        // the ordinal guarantees uniqueness, so the apply
                        // mapping can no longer resolve several preview rows
                        // to one decision via a repeated placeholder.
                        scene.draft_ref =
                            stable_draft_ref(chunk_ordinal, &chunk.heading, index_in_chunk);
                        // Server-side truth beats the prompt (same doctrine as
                        // `draft_ref` above): `extract_scenes` read the leading
                        // number out of the document heading. When the model
                        // omits `scene_number` despite the heading carrying one,
                        // the preview row rendered "?" for a number the document
                        // states (issue #581 user report). Only the FIRST scene
                        // of a chunk backfills — the heading is that scene's
                        // heading; a model-split further scene is not.
                        //
                        // The DOCUMENT's number is authoritative, not merely a
                        // gap-filler (issue #1023 review): once the ordered
                        // alignment has bound this block to an index entry, a model
                        // number that disagrees (`7` in the index, `8` answered)
                        // used to win, so the preview row and `scene_details()`
                        // carried a scene identity the document never bound to that
                        // block. The model's number survives only when the document
                        // states none.
                        if index_in_chunk == 0 {
                            scene.scene_number =
                                retained_scene_number(chunk.scene_number, scene.scene_number);
                        }

                        // Set-shorthand mood (issue #721): `extract_scenes`
                        // parsed the heading's interior/exterior + time token
                        // into the canonical shorthand (`I/T`, `A/N`, …). The
                        // backfill is narrowly scoped: ONLY the first scene of
                        // a chunk (the heading is that scene's heading) and
                        // ONLY when the model left `mood` empty — any
                        // model-provided value remains unchanged. The
                        // deterministic scan then fills the gap (same
                        // server-truth doctrine as `scene_number` above).
                        if scene.mood.is_none() && index_in_chunk == 0 {
                            scene.mood.clone_from(&chunk.mood);
                        }

                        // Location (issue #1113): the heading states the place,
                        // so a model that left `location` blank must not strip
                        // a first-appearance scene of its only script-grounded
                        // look (`Kontext-Look (<location>)`). Same server-truth
                        // doctrine as `scene_number`/`mood` — scoped to the
                        // first scene of the chunk (the heading is that scene's
                        // heading) and never overriding a non-blank model value.
                        if index_in_chunk == 0
                            && scene
                                .location
                                .as_deref()
                                .is_none_or(|location| location.trim().is_empty())
                        {
                            scene.location = parse_location_from_heading(&chunk.heading);
                        }

                        // Episode metadata: the deterministic `Ep.:` scan of the
                        // document is authoritative — INCLUDING the title-page
                        // title enrichment (the scan carries the `(294)
                        // "Freundschaft"` heading the bare page-header markers
                        // never had); the LLM's `episode` field (issue #581
                        // prompt rule) only fills in when the scan found no
                        // marker for this chunk (foreign notation). The old
                        // model-wins rule let the model's titleless
                        // `{number: 294}` overwrite the scan's enriched value.
                        // Symmetrically (CodeRabbit review): a model TITLE
                        // survives when the scan carries none and the numbers
                        // agree — the bare page-header marker must not erase
                        // the model's extracted episode heading.
                        if chunk.episode.is_some() {
                            let mut effective = chunk.episode.clone().unwrap_or_default();
                            let model_title = scene
                                .episode
                                .as_ref()
                                .filter(|model| model.number == effective.number)
                                .and_then(|model| model.title.clone());
                            if effective.title.is_none() {
                                effective.title = model_title;
                            }
                            scene.episode = Some(effective);
                        }
                        // Shooting-day metadata (issue #706): the deterministic
                        // day scan of the document is authoritative (same
                        // doctrine as the `Ep.:` scan above); the model's
                        // verbatim `script_day` (grounded prompt rule) only
                        // normalizes into a day group when the scan found no
                        // marker for this chunk. An unparseable label still
                        // groups by its verbatim text; a blank one stays
                        // unscheduled — never invented.
                        if chunk.shooting_day.is_some() {
                            scene.shooting_day.clone_from(&chunk.shooting_day);
                        } else if scene.shooting_day.is_none() {
                            scene.shooting_day =
                                scene.script_day.as_deref().and_then(parse_script_day);
                        }
                        // Issue #668: deterministic post-extraction guard —
                        // the prompt bans meta-summaries, but a prompt is an
                        // instruction, not a guarantee (same doctrine as the
                        // costume check below). A summary that describes the
                        // block's shape/emptiness instead of scene content is
                        // set to `null` BEFORE the preview is stored, so the
                        // garbage can no longer flow through apply →
                        // projection → app. Each rewrite is counted and
                        // logged so prompt/model regressions stay observable.
                        // Issue #722: remember whether the guard fired for
                        // THIS scene — the synopsis score degrades to the
                        // honest 0.0 for it (issue #722 §3.2).
                        // Issue #961 (D5): the deterministic ladder decides
                        // EVERY role type after the model answered. The cast
                        // directory wins over an inline `(OT)` on a listed
                        // name; only UNLISTED background markers become extra.
                        // One uncertainty per (row, identity), never one per
                        // repeated mention of the same figure.
                        //
                        // Issue #1080 (ASD-ST100): the `characters` list is only
                        // worded as "the name verbatim from the script" — nothing
                        // refused a value that cannot name anybody, so a
                        // malformed answer turned its own JSON debris (`}]}],`),
                        // punctuation (`.`, `:`) and the extraction's field
                        // vocabulary (`draft_ref`, `name_placeholder`) into
                        // season characters, each cast in scenes and counted by
                        // the completeness verdict like a real figure. The drop is
                        // per CHARACTER and reported as a non-blocking
                        // `DroppedRow`, so the reviewer reads "this value named
                        // nobody" instead of finding the fragment in the cast
                        // list afterwards — and a row that also names a real
                        // figure keeps it, with its category and its looks.
                        // Issue #1089 (lever 1): bind a self-referencing outfit to
                        // the cast entry it names.
                        //
                        // Issue #1107: the cast directory is authoritative for a
                        // DECLARED figure, not only for its category. A
                        // `KOMPARSEN` extra printed on the block's own cast-list
                        // line stayed out of the preview whenever the model left
                        // it out of the JSON, so the apply never created it and
                        // the season read model disagreed with the document. This
                        // guard restores only names the block states on a line of
                        // their own (cast entry or cue), never one inferred from
                        // prose; the category ladder below classifies it like any
                        // other figure.
                        if single_retained_row {
                            recover_declared_cast(&mut scene, normalized_text, cast_directory);
                        }
                        // The binding itself now happens EARLIER, in
                        // `fold_chunk_rows`, on each ORIGINAL row — resolving here,
                        // after the fold merged same-heading rows, would read a
                        // folded row's ref against the merged cast and put its look
                        // on the retained row's first figure (CodeRabbit review).
                        // So this call finds nothing left for any row that went
                        // through that fold, which is every row: it stays as the
                        // idempotent backstop the pipeline documents, the same one
                        // the grounding check below
                        // (`verify_draft_outfits_with_normalized`) calls for callers
                        // that never resolved at all.
                        resolve_outfit_character_refs(&mut scene);
                        let row_index = context.scenes.len();
                        for dropped in verify_draft_characters(&mut scene) {
                            characters_dropped = characters_dropped.saturating_add(1);
                            context.uncertainties.push(Uncertainty {
                                // 0-based index of the row pushed below, like the
                                // outfit drops above.
                                scene_index: row_index,
                                field: UNCERTAINTY_FIELD_CHARACTERS.to_owned(),
                                note: format!(
                                    "the extraction listed {:?} as a figure of row {}, but the \
                                     value names nobody, so it was dropped",
                                    bounded_dropped_name(&dropped),
                                    scene.draft_ref,
                                ),
                                suggested_value: Some(dropped),
                                kind: UncertaintyKind::DroppedRow,
                                candidates: Vec::new(),
                            });
                        }
                        for character in &mut scene.characters {
                            let (category, uncertainty) = resolve_character_category(
                                &character.name,
                                row_index,
                                cast_directory,
                                existing_season_cast,
                                &zero_dialogue_roles,
                            );
                            character.category = category;
                            if let Some(uncertainty) = uncertainty
                                && !conflict_notified.contains(&uncertainty.note)
                            {
                                conflict_notified.push(uncertainty.note.clone());
                                context.uncertainties.push(uncertainty);
                            }
                        }
                        // The fold may already have dropped a meta-summary, and the guard
                        // then finds `None` — the rewrite signal (#722) rides along so the
                        // telemetry counter and the scoring penalty stay honest (issue #1023
                        // review).
                        // The TELEMETRY counter and the SCORING guard are two facts, not one
                        // (issue #1023 review): a meta-summary that the fold replaced with a
                        // VALID summary is still a prompt regression worth counting, but the
                        // surviving summary must not be scored `0.0` like a lost one.
                        let just_rewritten = sanitize_meta_summary(&mut scene);
                        // The repair's own rewrite is a third source of the same signal
                        // (review round 7): a candidate the guard discarded left the row
                        // blank, and a scored preview must say `Some(0.0)` about it, not
                        // `None`.
                        let repaired_rewrite = repair_rewritten
                            .get(index_in_chunk)
                            .copied()
                            .unwrap_or(false);
                        let (rewritten, penalize) = summary_signals(
                            just_rewritten,
                            (index_in_chunk == 0 && summary_rewritten) || repaired_rewrite,
                            scene.summary.is_some(),
                        );
                        if rewritten {
                            meta_rewrites += 1;
                            tracing::warn!(
                                job_id = %job.id.as_uuid(),
                                draft_ref = %scene.draft_ref,
                                "ai-extraction: meta-summary rewritten to null — model violated the #607 prompt ban (issue #668)"
                            );
                        }
                        sanitized_flags.push(penalize);
                        // Issue #1081: a prose block whose TL;DR the model dropped —
                        // and the bounded re-request above could not recover — is
                        // never silent. The gap becomes a non-blocking `DroppedRow`
                        // uncertainty naming the chunk, so the reviewer reads "the
                        // model could not summarise this scene" instead of an empty
                        // card that looks like a script without action.
                        //
                        // Scoped to blocks that state ACTION
                        // ([`block_body_states_action`]): a cross-cut stub (day
                        // marker, cast list, `Wechselschnitt mit Bild <n>`) has no
                        // action to summarise, so its `null` is the CORRECT answer
                        // and a note would be noise on ~11 % of a corpus pass (23 of
                        // 209 chunks). Those rows surface in the apply's
                        // `CompletenessField::Synopsis` verdict, which is the surface
                        // for "this scene applies without a synopsis" — see the
                        // ai-import instructions.
                        //
                        // A GUARD-NULLED meta-summary is reported too (review round
                        // 1): `penalize` only explains the blank when a scoring pass
                        // actually ran — with no decision model configured, the row
                        // reached the preview as `summary: null` + `synopsis_score:
                        // null` + no note at all, which is exactly the silent blank
                        // this change exists to remove. So the report is not gated on
                        // `penalize`; the NOTE says which cause it is, and the score
                        // stays `None` (unscored) versus `Some(0.0)` (scored and
                        // guard-nulled) as #722 requires.
                        if action_block && !has_summary(&scene) {
                            summary_gaps = summary_gaps.saturating_add(1);
                            // The note describes what ACTUALLY happened (review round 7): a short
                            // action block never bought a re-request, so claiming one was made and
                            // came back empty would put a lie in the stored preview.
                            let attempted = prose_block;
                            let cause = match (penalize, attempted) {
                                (true, _) => {
                                    "the model answered with a description of the block \
                                              instead of the scene, which the #668 guard discarded, \
                                              and no usable TL;DR replaced it"
                                }
                                (false, true) => "the bounded re-request did not supply one either",
                                (false, false) => {
                                    "the block is below the paid-repair threshold, so \
                                                   no re-request was bought for it"
                                }
                            };
                            context.uncertainties.push(Uncertainty {
                                // 0-based index of the row pushed just below.
                                scene_index: context.scenes.len(),
                                field: UNCERTAINTY_FIELD_SUMMARY.to_owned(),
                                note: format!(
                                    "chunk {} answered without a TL;DR for the scene {:?} although its \
                                     block states action; {cause}, so the row applies with a blank \
                                     synopsis (issue #1081)",
                                    chunk.index, chunk.heading
                                ),
                                suggested_value: None,
                                kind: UncertaintyKind::DroppedRow,
                                candidates: Vec::new(),
                            });
                        }
                        // Issue #1089 (lever 3): the seam reports EVERY repairable
                        // field it could not fill, not only the one that happened
                        // to BUY the call. A block that states action names
                        // figures, so an empty cast there is an omission the
                        // reviewer must see — the same non-blocking shape the
                        // TL;DR gap uses, under its own field name, so the two
                        // stay countable apart (the corpus gate carries the
                        // read-model mirror as `scenes_without_cast`).
                        // Issue #1089 (lever 3, review round 1): the recovery is
                        // counted HERE, after `verify_draft_characters` ran, and
                        // only for a cast that survived it. Counting the fill at
                        // the seam instead reported one row as recovered AND as a
                        // gap whenever the re-request answered `":"` or another
                        // value the #1080 drop path removes.
                        if repair_cast_filled
                            .get(index_in_chunk)
                            .copied()
                            .unwrap_or(false)
                            && !scene.characters.is_empty()
                        {
                            characters_retried = characters_retried.saturating_add(1);
                        }
                        if action_block && scene.characters.is_empty() {
                            character_gaps = character_gaps.saturating_add(1);
                            // Which cause applies is a fact about THIS chunk, not
                            // about its block kind: a prose block whose summaries
                            // are all present buys no re-request at all, so
                            // blaming the re-request for a cast-only gap would be
                            // a false statement in the reviewer's note.
                            let cause = if repair_ran {
                                "the bounded re-request did not supply one either"
                            } else if prose_block {
                                "the cast gap alone does not buy a re-request, because \
                                 the paid gate is the missing TL;DR (issue #1081), so \
                                 none was made"
                            } else {
                                "the block is below the paid-repair threshold, so no \
                                 re-request was bought for it"
                            };
                            context.uncertainties.push(Uncertainty {
                                // 0-based index of the row pushed just below.
                                scene_index: context.scenes.len(),
                                field: RepairableField::Characters.uncertainty_field().to_owned(),
                                note: format!(
                                    "chunk {} answered without a cast for the scene {:?} although \
                                     its block states action; {cause}, so the row applies with no \
                                     cast member (issue #1089)",
                                    chunk.index, chunk.heading
                                ),
                                suggested_value: None,
                                kind: UncertaintyKind::DroppedRow,
                                candidates: Vec::new(),
                            });
                        }
                        // Server-side truth beats the prompt too (design D5): a
                        // prompt forbids inventing an outfit, but a prompt is an
                        // instruction, not a guarantee. Everything the check drops
                        // is recorded as a non-blocking `DroppedRow` uncertainty,
                        // so a hallucinated outfit cannot reach the reviewer and
                        // a missing one is still visible as missing — without
                        // making the whole preview unappliable (design D9).
                        // Issue #722: count the drops of THIS scene — a
                        // grounding penalty input for the scene score.
                        let mut scene_dropped = 0usize;
                        for rejected in verify_draft_outfits_with_normalized(
                            &mut scene,
                            &raw_scene_text,
                            &normalized_scene_text,
                        ) {
                            scene_dropped += 1;
                            context.uncertainties.push(Uncertainty {
                                // 0-based index of the row pushed just below.
                                // The retired `scene_ordinal` counter was 1-based
                                // and GLOBAL, so using it here attached every drop
                                // to the NEXT preview row — and pointed past the
                                // end of the list for the last scene, so the
                                // reviewer would see the missing outfit on the
                                // wrong scene.
                                scene_index: context.scenes.len(),
                                field: "outfits".to_owned(),
                                note: format!(
                                    "{}: outfit of {:?} ({:?}) was dropped; row {}",
                                    rejected.reason,
                                    rejected.character_name,
                                    rejected.name,
                                    scene.draft_ref,
                                ),
                                suggested_value: Some(rejected.name),
                                kind: UncertaintyKind::DroppedRow,
                                candidates: Vec::new(),
                            });
                        }
                        dropped_costumes.push(scene_dropped);
                        context.scenes.push(scene);
                    }
                    // The model's uncertainties name the CHUNK's rows, and the
                    // fold above moved them (issue #1023 review): remap every index
                    // through the retained-row mapping, so a doubt about a folded
                    // row lands on the preview row that now carries its content
                    // instead of on a row that does not exist (or on the next
                    // chunk's row). The mapping is chunk-local and the preview is
                    // global, hence `chunk_first_scene`.
                    let mut chunk_uncertainties = partial.uncertainties;
                    for uncertainty in &mut chunk_uncertainties {
                        // A row index with no retained row (a chunk that answered with
                        // no rows at all, or an index the provider invented) must not
                        // stay as it is: it would name a row of ANOTHER chunk. The
                        // chunk's own row is the honest target (issue #1023 review).
                        let retained = retained_rows
                            .get(uncertainty.scene_index)
                            .copied()
                            .unwrap_or(0);
                        uncertainty.scene_index = chunk_first_scene.saturating_add(retained);
                    }
                    context.uncertainties.extend(chunk_uncertainties);
                    // Best-effort Decision Model scoring pass (issue #722,
                    // design D3): ONE single-pass decision request per chunk
                    // evaluates the whole rubric; any failure logs a warning
                    // and leaves the scores honestly `None`. The extraction
                    // result above is never discarded because of it.
                    if let Some(decision) =
                        self.decision.as_ref().and_then(DecisionResolution::pass)
                    {
                        let ambiguities: Vec<usize> = (chunk_first_scene..context.scenes.len())
                            .map(|scene_index| {
                                context
                                    .uncertainties
                                    .iter()
                                    .filter(|uncertainty| {
                                        uncertainty.scene_index == scene_index
                                            && uncertainty.kind.blocks_apply()
                                    })
                                    .count()
                            })
                            .collect();
                        let scenes = &mut context.scenes[chunk_first_scene..];
                        let scoring = super::decision_scoring::score_script_chunk(
                            decision,
                            &chunk.heading,
                            &chunk.text,
                            chunk.scene_number,
                            chunk.mood.as_deref(),
                            chunk.shooting_day.as_ref(),
                            scenes,
                            // The guard vectors are job-wide (one entry per
                            // pushed scene); the scoring pass receives the
                            // CHUNK-LOCAL slice aligned with `scenes` —
                            // otherwise scene i of chunk n+1 reads the
                            // signals of scene i of chunk 1.
                            &sanitized_flags[chunk_first_scene..],
                            &dropped_costumes[chunk_first_scene..],
                            &ambiguities,
                            // The Decision Model's own accumulator (#768): these
                            // tokens are billed at ITS rate card, never the
                            // extraction model's.
                            &mut decision_usage,
                        )
                        .await;
                        // Rows whose own scoring request failed (issue #767):
                        // summed across chunks into the job-level decision
                        // telemetry, so a partially scored import says so.
                        decision_scoring.merge(scoring);
                    }
                    // Issue #758 (silent data loss): a chunk that returned no
                    // rows used to vanish without a trace — the job still
                    // reached `succeeded` and the preview simply carried fewer
                    // rows than the document had headings (measured live: 57
                    // headings, 4 rows). Dropping the row must never be the
                    // default behaviour, so the scene is rebuilt from the
                    // document metadata the deterministic scan already parsed
                    // (`heading`, `scene_number`, `mood`, `episode`,
                    // `shooting_day`) with empty content fields, plus a
                    // non-blocking `DroppedRow` uncertainty that names the
                    // degradation for the reviewer. Deliberately placed AFTER
                    // the Decision scoring pass: a row without content has
                    // nothing to score, and scoring must not invent a value for
                    // it.
                    if chunk_model_rows == 0 {
                        tracing::warn!(
                            job_id = %job.id.as_uuid(),
                            chunk_index = chunk.index,
                            chunk = chunk_index + 1,
                            chunks = chunk_count,
                            heading = %chunk.heading,
                            "ai-extraction: chunk produced no scenes; rebuilding the row from the document heading (issue #758)"
                        );
                        scenes_synthesized = scenes_synthesized.saturating_add(1);
                        context.uncertainties.push(Uncertainty {
                            // 0-based index of the row pushed just below.
                            scene_index: context.scenes.len(),
                            field: "extraction".to_owned(),
                            note: format!(
                                "chunk produced no rows; row carries document metadata only (heading {:?})",
                                chunk.heading
                            ),
                            suggested_value: None,
                            kind: UncertaintyKind::DroppedRow,
                            candidates: Vec::new(),
                        });
                        context.scenes.push(DraftScene {
                            draft_ref: stable_draft_ref(chunk_ordinal, &chunk.heading, 0),
                            scene_number: chunk.scene_number,
                            mood: chunk.mood.clone(),
                            episode: chunk.episode.clone(),
                            shooting_day: chunk.shooting_day.clone(),
                            // Every content field stays empty: this row states
                            // what the DOCUMENT says about the scene and never
                            // what a model failed to extract.
                            ..DraftScene::default()
                        });
                    }
                    // Issue #961: one neighbour bracket per preview row, so a
                    // model that split one chunk into several scenes still
                    // gives every Pass-2 gap the same transition evidence.
                    if let Some(neighbors) = chunk_neighbors.get(chunk_index) {
                        let pushed = context.scenes.len().saturating_sub(chunk_first_scene);
                        for _ in 0..pushed {
                            scene_neighbors.push(neighbors.clone());
                        }
                    }
                    let pushed_rows = context.scenes.len().saturating_sub(chunk_first_scene);
                    for _ in 0..pushed_rows {
                        scene_chunk_indices.push(chunk_index);
                    }
                }
                Err(mut failure) => {
                    // Issue #1092: a lost claim is neither a hold nor a failure.
                    // The new owner is already redoing the chunk, so a `fail`
                    // would charge ITS attempt a retry for a job it never lost,
                    // and a `hold` would park a row this worker no longer owns —
                    // both writes are refused by the fence anyway. Abandon the
                    // job with the claim's own (non-retryable, non-provider)
                    // error instead: the outer handler leaves a `Conflict` to the
                    // new owner (issue #222). The in-flight requests' usage is
                    // deliberately not persisted — see
                    // [`CallFailure::claim_lost`].
                    if failure.claim_lost {
                        return Err(failure.error);
                    }
                    // Issue #871: the gate can refuse mid-attempt — from the top
                    // of `retry_bounded`, from the pre-sleep re-check, or from the
                    // client-internal guard. That is a HOLD, never a failure:
                    // `mark_failed` would charge a retry (and, because the sentinel
                    // is not `ServiceUnavailable`, dead-letter the job outright) for
                    // a call the breaker prevented.
                    if is_breaker_open(&failure.error) {
                        // Issue #942 W2: the hold persists the failure that fired
                        // — a client timeout, an HTTP status with its hint, or the
                        // bounded provider body — instead of a bare code.
                        // Issue #970: the in-flight chunk's attempt may have
                        // billed earlier responses before the refusal — the
                        // chunk store cannot carry them (only completed chunks
                        // are stored), so persist them on the row.
                        record_attempt_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job.id,
                            worker_id,
                            attributed_billable(self.provider, &self.model, failure.usage.take()),
                            Uuid::now_v7(),
                        )
                        .await;
                        hold_job(
                            self.queue.as_ref(),
                            &self.bounds,
                            job.id,
                            worker_id,
                            &gate,
                            index,
                            failure.evidence.as_deref(),
                        )
                        .await?;
                        return Ok(String::new());
                    }
                    // Issue #970 (CodeRabbit review PR #967 round 10): the
                    // terminal failure may carry the in-flight chunk's orphan
                    // usage — persist it before failing the job (the row is
                    // still 'running', the fence holds).
                    record_attempt_usage(
                        self.queue.as_ref(),
                        self.previews.usage_spool(),
                        job.id,
                        worker_id,
                        attributed_billable(self.provider, &self.model, failure.usage.take()),
                        Uuid::now_v7(),
                    )
                    .await;
                    self.fail(job.id, worker_id, &failure.error).await?;
                    return Err(failure.error);
                }
            }
            // Stored prefix chunks were already reflected in the initial frame
            // (`chunk = resumed_from`, `done_bytes = sum(0..resumed_from)`):
            // re-publishing them here would rewind `chunk` to `1..=resumed_from`
            // and double-count their bytes.
            if resumed_chunk.is_none() {
                // Chunk completed (issue #664): 1-based counter + episodes
                // discovered up to and including this chunk, in first-seen order.
                progress.chunk = Some(u32::try_from(chunk_index + 1).map_err(|error| {
                    DomainError::validation(format!(
                        "script chunk index exceeds telemetry range: {error}"
                    ))
                })?);
                progress.record_episode(chunk.episode.as_ref());
                // Issue #762: count the bytes just extracted, so the published
                // numerator advances with the same cadence as the chunk counter.
                progress.record_done_bytes(chunks_bytes.get(chunk_index).copied().unwrap_or(0));
                super::workers::publish_progress(&*self.queue, job.id, worker_id, &progress)
                    .await?;
            }
        }
        // Issue #1107 follow-up (corpus run 49402933236): a `KOMPARSEN` entry
        // like `292.pdf`'s `Mutter mit Kind` is declared on page 2 and described
        // only in a scene's action line, never printed as a cast/cue line, so
        // `recover_declared_cast` cannot see it and the model sometimes omits it.
        // The document-level fallback restores it only when the whole preview
        // lacks the figure and exactly one scene's own text names all of its
        // distinctive words (`Mutter` + `Kind` → scene 28) — every other case is
        // left alone rather than guessed.
        let scene_texts: Vec<&str> = scene_chunk_indices
            .iter()
            .map(|&chunk_index| {
                normalized_chunk_texts
                    .get(chunk_index)
                    .map_or("", String::as_str)
            })
            .collect();
        let restored =
            recover_unplaced_declared_cast(&mut context.scenes, &scene_texts, cast_directory);
        if !restored.is_empty() {
            for recovered in &restored {
                if let Some(uncertainty) = &recovered.uncertainty
                    && !conflict_notified.contains(&uncertainty.note)
                {
                    conflict_notified.push(uncertainty.note.clone());
                    context.uncertainties.push(uncertainty.clone());
                }
            }
            let restored_names: Vec<&str> = restored
                .iter()
                .map(|recovered| recovered.name.as_str())
                .collect();
            tracing::info!(
                job_id = %job.id.as_uuid(),
                figures = ?restored_names,
                "ai-extraction: restored declared cast figures no row carried (issue #1107)"
            );
            for recovered in &restored {
                let before = context.uncertainties.len();
                context.uncertainties.retain(|uncertainty| {
                    !(uncertainty.scene_index == recovered.scene_index
                        && uncertainty.field == UNCERTAINTY_FIELD_CHARACTERS
                        && uncertainty.kind == UncertaintyKind::DroppedRow
                        && uncertainty
                            .note
                            .ends_with("applies with no cast member (issue #1089)"))
                });
                if context.uncertainties.len() < before {
                    character_gaps = character_gaps.saturating_sub(1);
                }
            }
        }
        // Issue #1097: a preview row's `draft_ref` is the apply's mapping KEY, so
        // the row set must be 1:1 with the decisions a client can send. A repeated
        // reference makes the WHOLE preview unapplyable (deciding every row trips
        // `ai-import.apply-duplicate-mapping`, and the documented remedy — reload
        // the preview — reproduces the same rows), which is a dead end rather than
        // a signal. The producer above now keeps the references apart; this pass
        // makes that a guarantee instead of a property the next counter bug can
        // take away. It runs BEFORE Pass 2, which stamps continuity provenance with
        // the references it reads — a rename after it would leave those pointing at
        // a row that no longer carries that value.
        let renamed_refs = ensure_unique_draft_refs(&mut context.scenes);
        if renamed_refs > 0 {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                renamed = renamed_refs,
                preview_rows = context.scenes.len(),
                "ai-extraction: preview rows repeated a draft_ref; suffixed it so every row stays \
                 addressable (issue #1097)"
            );
        }
        // Pass 2 (OpenSpec `ai-import-decision-outfit-continuity`): after EVERY
        // chunk is extracted and merged, a cross-scene scan asks the Decision
        // Model what each undressed figure most probably wears. Best-effort by
        // contract — a provider failure logs and ends the pass, and the preview
        // is stored either way (the extraction is already paid for). It runs
        // BEFORE the storing announcement so the progress stage never claims
        // "storing" while a paid request is still outstanding.
        let continuity = super::outfit_continuity::run_outfit_continuity_pass(
            // No Decision Model configured (or its resolution failed) still
            // runs deterministic gap reporting, so the reviewer can resolve
            // the offers completeness advertises (issue #1108).
            self.decision
                .as_ref()
                .and_then(DecisionResolution::pass)
                .map(Arc::as_ref),
            &mut context,
            // Pass 2 is a Decision-Model pass too (#768): its calls belong to
            // the decision component.
            &mut decision_usage,
            &scene_neighbors,
            || super::heartbeat::claim_lost(heartbeat.as_ref()),
        )
        .await;

        // Storing boundary (issue #664): the last visibility gap is the
        // preview upload, not a silent stall at "extracting".
        progress.stage = AiImportStage::StoringPreview;
        progress.chunk = Some(chunk_count);
        super::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
        // Issue #695: document-global category conflicts only become visible
        // once every chunk's rows are merged — collect them here, where the
        // whole preview exists, so the reviewer sees the conflict before the
        // apply instead of the plan's first-non-default reconciliation rule.
        // Structural reconciliation findings (ADR-041 D3, issue #959): a scene
        // the `SCRIPT REPORT` index lists but the body does not contain (or the
        // reverse) is a code-keyed drift the reviewer must see BEFORE applying.
        // `scene_index` is the CHUNK index the segmentation attached the finding
        // to — the row the reviewer would look at for the gap, not a preview-row
        // ordinal (a chunk can yield several rows).
        context
            .uncertainties
            .extend(segmented.uncertainties.iter().cloned());
        context
            .uncertainties
            .extend(category_conflict_uncertainties(&context));
        // Issue #758: stamp the reconciliation counters on the stored preview so
        // the reviewer sees "detected vs extracted" BEFORE applying and the
        // shortfall cannot hide behind the row count. Server-derived truth, set
        // here rather than taken from the model's answer.
        // Issue #1023: `scenes_detected` is what the DOCUMENT declares, not what
        // the chunker happened to cut. The chunk count stays the fallback for a
        // document that prints no scene index. Before this the two were the same
        // number by construction, so `40 detected / 71 produced` was visible in
        // the job row and alarmed nobody.
        let scenes_detected = declared_scene_count.unwrap_or(chunk_count);
        context.scenes_detected = scenes_detected;
        context.scenes_extracted = scenes_extracted;
        context.scenes_synthesized = scenes_synthesized;
        // One job-level line for the reconciliation outcome: a nonzero
        // `scenes_synthesized`, or any divergence between the document's
        // heading count and the model's row count, is the prompt/model
        // regression signal an operator can alert on.
        if scenes_synthesized > 0 || scenes_extracted != scenes_detected {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                scenes_detected,
                scenes_extracted,
                scenes_synthesized,
                scenes_folded,
                preview_rows = context.scenes.len(),
                "ai-extraction: preview rows diverge from the detected scene headings (issue #758)"
            );
        }
        if scenes_folded > 0 {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                folded = scenes_folded,
                scenes_detected,
                preview_rows = context.scenes.len(),
                "ai-extraction: folded model rows that repeated their chunk heading (issue #1023)"
            );
        }
        let payload = to_vec(&context).map_err(|error| {
            DomainError::validation(format!("could not serialize script preview: {error}"))
        })?;
        // Issue #668: the job-level rewrite count as the counter signal —
        // nonzero means the configured extraction model ignored the #607
        // prompt ban and the guard had to enforce it mechanically.
        if meta_rewrites > 0 {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                rewrites = meta_rewrites,
                chunks = chunk_count,
                "ai-extraction: meta-summary guard rewrote {} scene summaries to null (issue #668)",
                meta_rewrites
            );
        }
        // Issue #1080: the job-level drop count. A nonzero value means the
        // configured extraction model wrote values into the `characters` list
        // that cannot name a figure — the prompt/model regression signal, and
        // the counter that makes the per-row `DroppedRow` notes unnecessary to
        // search for.
        if characters_dropped > 0 {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                dropped = characters_dropped,
                scenes = context.scenes.len(),
                "ai-extraction: {} draft figures named no figure and were dropped (issue #1080)",
                characters_dropped
            );
        }
        // Issue #1081: the job-level TL;DR rate. A nonzero gap count is the
        // measured field condition (20-30 % of scenes arrived without a synopsis),
        // so it is logged with the retry count next to it — the pair answers
        // "how many rows lost their TL;DR, and how many of those one bounded
        // re-request recovered?" without a second investigation.
        // The pair is emitted when EITHER half is nonzero (review round 1): a pass
        // that recovered every TL;DR gap has `summary_gaps == 0`, and gating on the
        // gap alone would delete the recovery from the only place it is measured.
        if summary_gaps > 0 {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                gaps = summary_gaps,
                retried_filled = summaries_retried,
                scenes = context.scenes.len(),
                "ai-extraction: {} scenes reach the preview without a TL;DR ({} recovered by the bounded re-request, issue #1081)",
                summary_gaps,
                summaries_retried
            );
        } else if summaries_retried > 0 {
            tracing::info!(
                job_id = %job.id.as_uuid(),
                retried_filled = summaries_retried,
                scenes = context.scenes.len(),
                "ai-extraction: every TL;DR gap was recovered by the bounded re-request ({} rows, issue #1081)",
                summaries_retried
            );
        }
        // Issue #1089 (lever 3): the cast half of the same seam, logged apart from
        // the TL;DR pair because it answers a different question — how many rows
        // the call that was bought anyway recovered for free, and how many would
        // still need a paid cast-only request. That second number is what decides
        // whether widening the paid gate is worth its money; it is reported, never
        // guessed.
        // Same two-sided condition as the TL;DR pair above: a pass that repaired
        // every cast gap would otherwise log nothing at all, which is exactly the
        // outcome the lever is supposed to make visible (review round 1).
        if character_gaps > 0 {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                gaps = character_gaps,
                retried_filled = characters_retried,
                scenes = context.scenes.len(),
                "ai-extraction: {} scenes reach the preview without a cast member ({} recovered by the bounded re-request, issue #1089)",
                character_gaps,
                characters_retried
            );
        } else if characters_retried > 0 {
            tracing::info!(
                job_id = %job.id.as_uuid(),
                retried_filled = characters_retried,
                scenes = context.scenes.len(),
                "ai-extraction: every cast gap was recovered by the bounded re-request ({} rows, issue #1089)",
                characters_retried
            );
        }
        // Pass-2 telemetry: the counters a prompt/model regression would move.
        if continuity.gaps > 0 {
            tracing::info!(
                job_id = %job.id.as_uuid(),
                gaps = continuity.gaps,
                continued = continuity.continued,
                inferred = continuity.inferred,
                reported = continuity.gaps_reported,
                undecided = continuity.undecided,
                unresolved = continuity.unresolved(),
                "ai-extraction: outfit-continuity pass finished"
            );
        }
        let handle = self.previews.put(job.id, payload).await?;
        // Stop renewing before the terminal writes so a heartbeat cannot race
        // the completion and re-extend a lease that is about to be released.
        if let Some(heartbeat) = heartbeat {
            heartbeat.stop();
        }
        self.queue
            .record_worker_telemetry(
                job.id,
                worker_id,
                Telemetry {
                    provider: Some(self.provider),
                    model: Some(self.model.clone()),
                    doc_kind: Some(DocumentKind::Script),
                    chunk_count,
                    // Fully specified (no `..Default` spread) so a deleted
                    // field is a compile error, not a surviving mutant
                    // (issue #307): real token/energy counts measured across
                    // all chunks (issue #675).
                    // Extraction component only (issue #768): the
                    // Decision-Model usage is recorded on the cost snapshot's
                    // `decision` component and priced with the Decision Model's
                    // own rate card, never folded in here.
                    tokens_in: extraction_usage.usage.tokens_in,
                    tokens_out: extraction_usage.usage.tokens_out,
                    cached_tokens_in: extraction_usage.usage.cached_tokens_in,
                    energy_millijoules: extraction_usage.usage.energy_millijoules,
                    latency_total: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                    // Scene reconciliation counters (issue #758): what the
                    // document said, what the model produced, and how many rows
                    // had to be rebuilt from the heading.
                    scenes_detected,
                    scenes_extracted,
                    scenes_synthesized,
                    // Cost snapshot computed from the pricing row active at
                    // completion, persisted before `mark_succeeded` (issue
                    // #675). The job only reached preview; the apply outcome
                    // (if any) is recorded by the apply path as `Applied`.
                    cost: Some(
                        compute_cost_snapshot(
                            self.pricing.as_deref(),
                            // Issue #970 round 14: the prior requests keep the
                            // pair that billed them; this attempt's own
                            // requests are priced with this worker's pair.
                            &prior_calls,
                            &attributed(self.provider, &self.model, &attempt_calls),
                            // Both components, each with its own rate card
                            // (issue #768).
                            decision_cost_input(self.decision.as_ref(), decision_usage),
                        )
                        .await,
                    ),
                    apply_state: TelemetryApplyState::NotApplied,
                    // Whether the Decision Model ran, was never configured, or
                    // could not be built (issue #767) — the job-level answer a
                    // star-less preview cannot give on its own.
                    decision: Some(decision_telemetry(
                        self.decision.as_ref(),
                        false,
                        decision_scoring,
                    )),
                },
            )
            .await?;
        self.queue
            .mark_succeeded(job.id, worker_id, &handle)
            .await?;
        Ok(handle)
    }

    fn start_heartbeat(&self, id: AiImportJobId, worker_id: &str) -> Option<LeaseHeartbeat> {
        let lease = self.queue.lease_window()?;
        LeaseHeartbeat::start(Arc::clone(&self.queue), id, worker_id, lease)
    }

    async fn fail(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        error: &DomainError,
    ) -> Result<(), DomainError> {
        self.queue
            .mark_failed(
                id,
                worker_id,
                &error.to_string(),
                Some(error.code().code),
                // The taxonomy is the one source of truth for retryability
                // (issue #927): a variant check here silently disagreed with
                // `is_retryable()` the moment a terminal provider failure
                // (quota exhausted) joined the family.
                error.is_retryable(),
                error.retry_after(),
            )
            .await
    }
}

/// The resolved Decision Model of a job plus the usage it actually consumed,
/// as the cost snapshot needs it (issue #768).
///
/// `None` when the job ran no Decision-Model pass **or** the pass issued no
/// billable call (a configured pass on a preview with nothing to score spends
/// nothing). An absent component is not an unknown one: it means "this job has
/// no decision cost".
///
/// The accumulator carries the **per-call** ledger: the energy cap is applied
/// per provider request (issue #794), so the summed counters alone cannot be
/// priced honestly.
type DecisionUsage = (breakdown_core::ai::LlmProvider, String, UsageAccumulator);

/// The cost snapshot's Decision-Model input, or `None` when no call happened.
///
/// **The call count decides, not the counters** (issue #768): a provider answer
/// may report no usage metadata at all, so an all-zero [`LlmCallUsage`] is a
/// recorded call with zero counters. Dropping it would hide the component — and
/// with it the honest `unknown`/`incomplete` verdict of an unpriced Decision
/// Model — from a job that did spend on one.
fn decision_cost_input(
    decision: Option<&DecisionResolution>,
    accumulated: UsageAccumulator,
) -> Option<DecisionUsage> {
    if accumulated.calls == 0 {
        return None;
    }
    let pass = decision.and_then(DecisionResolution::pass)?;
    Some((pass.provider, pass.model.clone(), accumulated))
}

/// Look up one `(provider, model)` pricing row, degrading a read-model outage to
/// "unpriced" instead of failing a succeeded import (issue #675). `None` also
/// means "this component may not be priced", which the cost fold turns into an
/// honest `unknown`/`incomplete` rather than a fabricated number.
async fn find_pricing_row(
    repo: Option<&dyn AiModelPricingRepository>,
    provider: breakdown_core::ai::LlmProvider,
    model: &str,
) -> Option<breakdown_core::ai::ModelPricing> {
    let repo = repo?;
    match repo.find_for_model(provider, model).await {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(
                provider = provider.as_str(),
                model,
                %error,
                "ai-extraction: pricing lookup failed; recording unknown cost"
            );
            None
        }
    }
}

/// Compute the immutable per-import cost snapshot (issue #675, design D3/D4;
/// per-component pricing since issue #768).
///
/// Prices the **extraction** usage with the extraction model's rate card and the
/// **Decision-Model** usage with the Decision Model's own rate card — two
/// separate lookups, because they are allowed to be different provider/model
/// pairs (split billing, #722/#723). Honest-degradation rule, applied per
/// component: a missing pricing row (e.g. Ollama, unpriced custom model) or an
/// unwired / failing repository yields `unknown` for **that** component — never
/// a fabricated zero price, never the other component's rate — while the raw
/// token/energy telemetry is still recorded.
///
/// Both components are priced over their **per-call** ledgers, so a provider
/// that caps energy per request is billed as the sum of those caps (issue
/// #794).
async fn compute_cost_snapshot(
    pricing: Option<&dyn AiModelPricingRepository>,
    prior: &[BilledCall],
    // This attempt's paid requests, ALREADY attributed to the pair that billed
    // them. Attributed rather than assumed since issue #1013: one schedule
    // attempt can span two pairs (page images on the vision pair, flat text on
    // the assistant pair), and each group must be priced with its OWN rate card.
    attempt_calls: &[BilledCall],
    decision: Option<DecisionUsage>,
) -> CostBreakdown {
    let decision_component = match decision {
        Some((decision_provider, decision_model, usage)) => {
            let row = find_pricing_row(pricing, decision_provider, &decision_model).await;
            Some(breakdown_core::ai::cost::decision_cost_breakdown(
                decision_provider,
                &decision_model,
                usage.priced_calls(),
                row.as_ref(),
            ))
        }
        None => None,
    };

    // Issue #970 round 14: group the extraction requests by the pair that
    // billed them. The pair comes from configuration, so the ledger can span
    // several; every group is priced with its OWN rate card and keeps its own
    // per-request energy caps.
    let mut groups: Vec<(LlmProvider, String, Vec<LlmCallUsage>)> = Vec::new();
    for call in prior.iter().chain(attempt_calls.iter()) {
        match groups
            .iter_mut()
            .find(|(grouped_provider, grouped_model, _)| {
                *grouped_provider == call.provider && *grouped_model == call.model
            }) {
            Some((_, _, calls)) => calls.push(call.usage),
            None => groups.push((call.provider, call.model.clone(), vec![call.usage])),
        }
    }
    // Resolve each group's pricing row (one lookup per pair, as before).
    let mut rows: Vec<Option<breakdown_core::ai::ModelPricing>> = Vec::with_capacity(groups.len());
    for (group_provider, group_model, _) in &groups {
        let row = find_pricing_row(pricing, *group_provider, group_model).await;
        if row.is_none() {
            tracing::debug!(
                provider = group_provider.as_str(),
                model = group_model.as_str(),
                "ai-extraction: extraction pricing unavailable; recording unknown extraction cost"
            );
        }
        rows.push(row);
    }

    let priced: Vec<breakdown_core::ai::cost::ExtractionGroup<'_>> = groups
        .iter()
        .zip(rows.iter())
        .map(
            |((_, _, calls), row)| breakdown_core::ai::cost::ExtractionGroup {
                pricing: row.as_ref(),
                calls: calls.as_slice(),
            },
        )
        .collect();

    breakdown_core::ai::cost::cost_breakdown_grouped(&priced, decision_component.as_ref())
}

/// Source bytes of one chunk exactly as the model receives them (issue #762).
///
/// `process_segmented` assembles the request body as `format!("{heading}\n{text}")`,
/// so the byte budget must count those same three parts: a budget measured on
/// the raw document would make the published fraction drift away from the work
/// that is actually left.
/// Whether a model row beyond the first merely restates the heading of the chunk
/// it came from (issue #1023).
///
/// The deterministic chunker cuts one block per scene the document declares, so a
/// row that says nothing but the chunk heading again is the block's own layout
/// residue being read as a new scene. The comparison runs on the same normalized
/// key the index alignment uses (`scene_heading_key`: label, day column and
/// whitespace folded away), and accepts a trailing `(2)` / `(3)` numbering suffix —
/// the exact shape the measured over-production took
/// (`65. I/T - KLINIKUM / PATIENTENZIMMER EDDI (2) … (11)`).
pub(super) fn restates_chunk_heading(scene: &DraftScene, chunk_heading: &str) -> bool {
    let chunk_key = scene_heading_key(chunk_heading);
    if chunk_key.is_empty() {
        return false;
    }
    let row_key = scene_heading_key(&scene.draft_ref);
    if row_key == chunk_key {
        return true;
    }
    row_key.strip_prefix(&chunk_key).is_some_and(|rest| {
        // The remainder must be a COMPLETE numbering suffix — `(`, one or more
        // ASCII digits, `)` and then nothing (issue #1023 review). Accepting any
        // remainder that merely STARTS with `(` and a digit folded a genuinely
        // different set into the chunk's scene: `I/T - KLINIKUM / PATIENTENZIMMER
        // EDDI (2) / FLUR` matched a chunk ending in `EDDI` and lost its content
        // and its row.
        let Some(inner) = rest.trim_start().strip_prefix('(') else {
            return false;
        };
        let Some(digits) = inner.strip_suffix(')') else {
            return false;
        };
        !digits.is_empty() && digits.chars().all(|digit| digit.is_ascii_digit())
    })
}

/// One chunk's model rows after the issue-#1023 fold.
///
/// The deterministic chunker cuts one block per scene the document declares, so a
/// block cannot own two scene identities. Everything a folded row extracted is
/// merged into the row that survives, and every doubt keeps pointing at a row that
/// exists.
pub(super) struct FoldedChunkRows {
    /// The rows that survive, in order; the first one is the chunk's own scene.
    pub(super) rows: Vec<DraftScene>,
    /// Retained position of every ORIGINAL model row — a folded row maps to the
    /// row its content was merged into. This is what an uncertainty's
    /// `scene_index` must be remapped through.
    pub(super) retained: Vec<usize>,
    /// How many rows were folded away (`scenes_folded`).
    pub(super) folded: usize,
    /// Verbatim `draft_ref`s of folded rows that did NOT restate the chunk
    /// heading: distinct content, so the reviewer is told instead of being handed
    /// one row that silently absorbed another scene.
    pub(super) unreconciled: Vec<String>,
    /// Folded rows whose value CONFLICTED with the retained row's (the retained
    /// one wins; the other is named here so the loss is visible).
    pub(super) conflicts: Vec<String>,
    /// The chunk declares ONE scene, answered with SEVERAL rows, and none of them
    /// restates its heading: response order decided which row carries the document's
    /// scene number (issue #1023 review).
    pub(super) heading_unmatched: bool,
    /// A meta-summary was dropped by the fold's own sanitize. The later
    /// `sanitize_meta_summary` then sees `None` and reports nothing, which would silently
    /// lose the #722 rewrite signal (telemetry counter and scoring guard flag) — so the
    /// fold carries it (issue #1023 review).
    pub(super) summary_rewritten: bool,
}

/// The scene number a preview row carries when the DOCUMENT states one for the
/// chunk it came from (issue #1023 review).
///
/// Server-side truth is not a fallback here: once the ordered alignment bound the
/// chunk to an index entry, the document's number IS the row's identity, and a
/// model that answered a different number (`8` for the index's `7`) must not
/// repoint the row — `scene_details()` and the apply mapping follow
/// `scene_number`. The model's number survives only where the document states
/// none (a script without a scene index).
pub(super) fn retained_scene_number(
    document_number: Option<u32>,
    model_number: Option<u32>,
) -> Option<u32> {
    document_number.or(model_number)
}

/// Fold the model rows a chunk's single document scene does not own (issue #1023,
/// review round 1).
///
/// Two shapes fold into the chunk's first row:
///
/// - a row that merely RESTATES the chunk heading — the block's own layout residue
///   read as a second scene (the measured `292.pdf` mode: 71 rows for 40 scenes, one
///   scene split into eleven rows carrying an identical summary);
/// - when `one_scene_per_block` (the chunk carries the document's scene number),
///   ANY further row — the document declares one scene for this block, so a second
///   row cannot be a scene identity of its own. Its content is merged and the fold
///   is reported, never silently accepted as an extra scene.
///
/// `one_scene_per_block` is the document-level statement "the scene list the
/// document prints and the blocks the chunker cut agree", decided by the caller
/// from `declared_scene_count == chunk_count`. It is `false` for a document that
/// prints no index — there the chunker's cut is not a scene contract, and
/// multi-row chunks are the pre-#1023 behaviour.
pub(super) fn fold_chunk_rows(
    rows: Vec<DraftScene>,
    chunk_heading: &str,
    chunk_text: (&str, &str),
    one_scene_per_block: bool,
) -> FoldedChunkRows {
    let original_len = rows.len();
    let mut rows = rows;
    // Issue #1089 (lever 1, CodeRabbit review): consume every outfit's
    // self-reference on the ORIGINAL row, BEFORE any two rows are merged.
    //
    // `character_ref` is a position in the SAME row's `characters` list (see
    // [`DraftOutfit::character_ref`]), and the merge below appends a folded row's
    // cast AFTER the retained row's — so a ref resolved afterwards is read against
    // another answer's list. The shape that breaks: the retained row lists
    // `[ANNA]`, the folded one lists `[BEN]` and gives BEN's look
    // `character_ref = 0`; the merged cast is `[ANNA, BEN]`, the ref binds ANNA,
    // and the grounding check accepts the outfit because its quote is present and
    // ANNA is listed — the stored preview puts BEN's look on ANNA with no
    // uncertainty anywhere.
    //
    // Resolved HERE rather than at the worker's call site so every path that folds
    // rows is covered by construction: the fresh answer, a resumed chunk's stored
    // payload, and the bounded re-request's own answer all reach the merge through
    // this function. A ref that does NOT bind (an out-of-range index) is consumed
    // as well, so nothing survives to be rebound against the merged list later.
    for row in &mut rows {
        resolve_outfit_character_refs(row);
    }
    // The chunk's OWN row is the one that RESTATES its heading — never merely the first
    // one the model happened to answer (`[LABOR, OP]` for a chunk headed `OP` must keep
    // `OP`, because the document's scene number is stamped onto the retained row; issue
    // #1023 review). With no restating row the first one stays the anchor.
    let matched = rows
        .iter()
        .position(|row| restates_chunk_heading(row, chunk_heading));
    // Only a MULTI-row answer has an identity to decide: with one row the document's
    // scene number lands on it whatever the model called it (a paraphrase is a prompt
    // miss, not an ambiguity), while several non-matching rows leave the choice to
    // answer ORDER.
    let heading_unmatched = one_scene_per_block && rows.len() > 1 && matched.is_none();
    let primary = matched.unwrap_or(0);
    let mut surviving: Vec<DraftScene> = Vec::with_capacity(original_len);
    if rows.is_empty() {
        return FoldedChunkRows {
            rows: surviving,
            retained: Vec::new(),
            folded: 0,
            unreconciled: Vec::new(),
            conflicts: Vec::new(),
            heading_unmatched: false,
            summary_rewritten: false,
        };
    }
    let primary_row = rows.remove(primary);
    let mut retained: Vec<usize> = vec![0; original_len];
    surviving.push(primary_row);
    let mut unreconciled: Vec<String> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    let mut summary_rewritten = false;
    let mut folded = 0usize;
    for (position, scene) in rows.into_iter().enumerate() {
        // `position` counts the rows WITHOUT the primary one: map it back to the
        // original model-row order the uncertainties use.
        let original = if position < primary {
            position
        } else {
            position + 1
        };
        let restates = restates_chunk_heading(&scene, chunk_heading);
        if !restates && !one_scene_per_block {
            retained[original] = surviving.len();
            surviving.push(scene);
            continue;
        }
        if !restates {
            unreconciled.push(scene.draft_ref.clone());
        }
        if let Some(base) = surviving.first_mut() {
            merge_folded_row(
                base,
                scene,
                chunk_text,
                &mut conflicts,
                &mut summary_rewritten,
            );
        }
        folded = folded.saturating_add(1);
        retained[original] = 0;
    }
    FoldedChunkRows {
        rows: surviving,
        retained,
        folded,
        unreconciled,
        conflicts,
        heading_unmatched,
        summary_rewritten,
    }
}

/// Merge one folded row into the row that survives. Identical values are
/// deduplicated by name; a value that CONFLICTS with the retained row's is kept
/// from the retained row and recorded in `conflicts` (the reviewer must see the
/// other candidate instead of a silent overwrite).
fn merge_folded_row(
    base: &mut DraftScene,
    extra: DraftScene,
    chunk_text: (&str, &str),
    conflicts: &mut Vec<String>,
    summary_rewritten: &mut bool,
) {
    let draft_ref = base.draft_ref.clone();
    for character in extra.characters {
        if !base
            .characters
            .iter()
            .any(|existing| existing.name == character.name)
        {
            base.characters.push(character);
        }
    }
    for outfit in extra.outfits {
        match base.outfits.iter_mut().find(|existing| {
            existing.character_name == outfit.character_name && existing.name == outfit.name
        }) {
            Some(existing) => {
                merge_folded_outfit(existing, outfit, chunk_text, &draft_ref, conflicts);
            }
            None => base.outfits.push(outfit),
        }
    }
    // The summary is compared AFTER the meta-summary guard (issue #1023 review): the
    // later sanitizer nulls a meta-summary, so comparing the raw values kept the
    // garbage and discarded the folded row's real summary.
    let (summary, rewritten) = sanitized_summary(base.summary.take());
    base.summary = summary;
    *summary_rewritten = *summary_rewritten || rewritten;
    let (extra_summary, extra_rewritten) = sanitized_summary(extra.summary);
    *summary_rewritten = *summary_rewritten || extra_rewritten;
    merge_scalar(
        &mut base.summary,
        extra_summary,
        "summary",
        &draft_ref,
        conflicts,
    );
    merge_scalar(
        &mut base.location,
        extra.location,
        "location",
        &draft_ref,
        conflicts,
    );
    merge_scalar(
        &mut base.script_day,
        extra.script_day,
        "script_day",
        &draft_ref,
        conflicts,
    );
    // Mood is compared like `location` and `script_day` (issue #1023 review): the
    // document backfill only fills a `None`, so a silent first-wins left two
    // extractions disagreeing about the set shorthand with nothing on the row.
    merge_scalar(&mut base.mood, extra.mood, "mood", &draft_ref, conflicts);
    if base.episode.is_none() {
        base.episode = extra.episode;
    }
    if base.shooting_day.is_none() {
        base.shooting_day = extra.shooting_day;
    }
    if base.scene_number.is_none() {
        base.scene_number = extra.scene_number;
    }
}

/// Merge two extractions of the SAME look (same `character_name` + `name`) that a
/// fold brought together (issue #1023 review).
///
/// A same-name outfit is the same look, so its garments are UNIONED (deduplicated by
/// piece name) instead of one extraction being discarded. What cannot be unioned —
/// the free-form notes and the quoted source — is kept from the retained row and the
/// other value is NAMED, because a silent overwrite would lose script text.
fn merge_folded_outfit(
    retained: &mut DraftOutfit,
    extra: DraftOutfit,
    chunk_text: (&str, &str),
    draft_ref: &str,
    conflicts: &mut Vec<String>,
) {
    // Grounding decides whose CONTENT the look keeps (issue #1023 review): the quote is
    // what keeps the outfit alive (`verify_draft_outfits_with_normalized` drops an
    // outfit whose quote the chunk never states), and a garment list belongs to the
    // quote that supports it — an unsupported extraction must not smuggle its pieces in
    // under the other one's quote. The check stays at the OUTFIT level (a piece carries
    // no quote of its own); what is left out is always named.
    let quotes_differ = retained.source_quote != extra.source_quote;
    let (retained_grounded, extra_grounded) = if quotes_differ {
        (
            outfit_quote_is_grounded(retained, chunk_text),
            outfit_quote_is_grounded(&extra, chunk_text),
        )
    } else {
        (true, true)
    };
    // Both supported (or neither — the later verification reports the drop): the two
    // extractions describe one look, so their pieces are additive. Exactly one
    // supported: only ITS pieces are, and the other side's are named.
    let (keep_retained_pieces, keep_extra_pieces) = match (retained_grounded, extra_grounded) {
        (true, false) => (true, false),
        (false, true) => (false, true),
        _ => (true, true),
    };
    // The kept side's pieces are the look; the other side's are set aside first so a
    // garment the kept extraction ALSO grounds is not reported as lost.
    let unsupported_retained = if keep_retained_pieces {
        Vec::new()
    } else {
        std::mem::take(&mut retained.pieces)
    };
    let unsupported_extra = if keep_extra_pieces {
        for piece in extra.pieces {
            if !retained.pieces.iter().any(|known| known.name == piece.name) {
                retained.pieces.push(piece);
            }
        }
        Vec::new()
    } else {
        extra.pieces
    };
    for piece in unsupported_retained.into_iter().chain(unsupported_extra) {
        if retained.pieces.iter().any(|known| known.name == piece.name) {
            continue;
        }
        conflicts.push(format!(
            "a folded row of {draft_ref:?} agreed on the outfit {:?} of {:?}, but its quote is \
             not in the chunk text; the garment {:?} of that extraction was not merged",
            retained.name, retained.character_name, piece.name
        ));
    }
    // The DESCRIPTION follows the same rule as the pieces (issue #1023 review): a
    // description belongs to the quote that grounds it, so an unsupported extraction's
    // notes never survive — in EITHER direction — and what is dropped is named.
    match (keep_retained_pieces, keep_extra_pieces) {
        // Both supported (or neither): the usual fill-or-report.
        (true, true) => merge_scalar(
            &mut retained.notes,
            extra.notes,
            &format!("description of the outfit {:?}", retained.name),
            draft_ref,
            conflicts,
        ),
        // The folded extraction is the supported one: its description becomes the look's.
        (false, true) => {
            if let Some(notes) = retained.notes.take()
                && Some(&notes) != extra.notes.as_ref()
            {
                conflicts.push(format!(
                    "a folded row of {draft_ref:?} agreed on the outfit {:?} of {:?}, but its \
                     quote is not in the chunk text; its description {notes:?} was not merged",
                    retained.name, retained.character_name
                ));
            }
            retained.notes = extra.notes;
        }
        // The retained extraction is the supported one: the folded description is dropped
        // and named — it must not be able to fill a `None` here.
        _ => {
            if let Some(notes) = extra.notes
                && retained.notes.as_ref() != Some(&notes)
            {
                conflicts.push(format!(
                    "a folded row of {draft_ref:?} agreed on the outfit {:?} of {:?}, but its \
                     quote is not in the chunk text; its description {notes:?} was not merged",
                    retained.name, retained.character_name
                ));
            }
        }
    }
    if quotes_differ {
        if !retained_grounded && extra_grounded {
            retained.source_quote = extra.source_quote;
        } else if retained_grounded {
            conflicts.push(format!(
                "a folded row of {draft_ref:?} quoted the outfit {:?} of {:?} as {:?}; the row \
                 kept {:?}",
                retained.name, retained.character_name, extra.source_quote, retained.source_quote
            ));
        }
    }
}

/// The character value as a reviewer-facing note shows it: at most
/// `DROPPED_NAME_NOTE_CHARS` characters (issue #1080).
///
/// A name that cannot identify a figure is by construction SHORT (`.`,
/// `}]}],`, `draft_ref`), but it is a field of a model answer, so nothing bounds
/// its length. The cap keeps a malformed answer from pasting an arbitrary
/// fragment of itself into the reviewer's card — the same intent
/// `MAX_COMPLETION_DETAIL_CHARS` has for provider diagnoses.
fn bounded_dropped_name(name: &str) -> String {
    const DROPPED_NAME_NOTE_CHARS: usize = 40;
    let mut bounded: String = name.chars().take(DROPPED_NAME_NOTE_CHARS).collect();
    if name.chars().nth(DROPPED_NAME_NOTE_CHARS).is_some() {
        bounded.push('…');
    }
    bounded
}

/// Whether the chunk text supports this outfit's quote (issue #1023 review).
///
/// The production predicate is [`verify_draft_outfits_with_normalized`] — it drops an
/// outfit whose `source_quote` the chunk never states — so the fold asks THAT
/// predicate instead of re-deriving its normalization. The probe lists the outfit's
/// own character (the character rule is not what is under test here) and carries only
/// this look.
fn outfit_quote_is_grounded(outfit: &DraftOutfit, chunk_text: (&str, &str)) -> bool {
    let mut probe = DraftScene {
        characters: vec![outfit.character_name.as_str().into()],
        outfits: vec![outfit.clone()],
        ..DraftScene::default()
    };
    verify_draft_outfits_with_normalized(&mut probe, chunk_text.0, chunk_text.1).is_empty()
}

/// The two signals a row's summary sanitize produces (issue #722, issue #1023 review):
/// the TELEMETRY rewrite counter and the SCORING guard flag.
///
/// `just_rewritten` — the guard nulled a meta-summary in this row now.
/// `folded_rewrite` — the fold already dropped one of the row's candidates.
/// `summary_survives` — the row ends up with a usable summary (a valid one may have
/// REPLACED the meta-summary).
///
/// Returns `(count_as_rewrite, penalize_score)`: counting follows any rewrite (the model
/// violated the prompt ban), penalising only follows a row that LOST its summary.
pub(super) fn summary_signals(
    just_rewritten: bool,
    folded_rewrite: bool,
    summary_survives: bool,
) -> (bool, bool) {
    let rewritten = just_rewritten || folded_rewrite;
    (rewritten, rewritten && !summary_survives)
}

/// The summary a row may keep: [`sanitize_meta_summary`] nulls a meta-summary, and the
/// fold must compare the SURVIVING values (issue #1023 review).
fn sanitized_summary(summary: Option<String>) -> (Option<String>, bool) {
    let mut probe = DraftScene {
        summary,
        ..DraftScene::default()
    };
    let rewritten = sanitize_meta_summary(&mut probe);
    (probe.summary, rewritten)
}

/// One field the bounded repair pass may fill from the single re-request
/// (issue #1089 lever 3: #1081's summary-only pass, made field-driven).
///
/// The pass is a SEAM, not a summary special case: it asks at most once per
/// chunk, and fills every field this list names that came back empty. Adding a
/// field here widens what the SAME paid call repairs and reports; it never adds
/// a call. Which field BUYS the call is [`needs_summary`]'s business.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RepairableField {
    /// The TL;DR synopsis (issue #1081).
    Summary,
    /// The scene's cast list. A block that states action names figures, so an
    /// empty list there is an omission — and this is the field the cross-model
    /// matrix measures as `scenes_without_characters`.
    Characters,
}

impl RepairableField {
    /// Whether `row` came back without this field.
    fn is_missing(self, row: &DraftScene) -> bool {
        match self {
            Self::Summary => needs_summary(row),
            Self::Characters => row.characters.is_empty(),
        }
    }

    /// The uncertainty vocabulary this field reports under.
    const fn uncertainty_field(self) -> &'static str {
        match self {
            Self::Summary => UNCERTAINTY_FIELD_SUMMARY,
            Self::Characters => UNCERTAINTY_FIELD_CHARACTERS,
        }
    }
}

/// Every field the one bounded re-request fills, in report order.
const REPAIRABLE_FIELDS: &[RepairableField] =
    &[RepairableField::Summary, RepairableField::Characters];

/// The repairable fields `row` is missing, empty when it is complete.
fn missing_repairable_fields(row: &DraftScene) -> Vec<RepairableField> {
    REPAIRABLE_FIELDS
        .iter()
        .copied()
        .filter(|field| field.is_missing(row))
        .collect()
}

/// What one [`fill_repairable_fields`] call actually wrote.
#[derive(Debug, Default)]
struct RepairFill {
    summary: bool,
    characters: bool,
    /// The candidate summary the #668 meta-summary guard discarded — counted
    /// even when nothing was written, because it is a prompt regression signal.
    summary_rewritten: bool,
}

/// Fill every missing repairable field of `row` from the re-request's answer.
///
/// `gaps` is passed in rather than recomputed so the caller's decision (which
/// fields it is about to fill) and the fill itself cannot disagree.
fn fill_repairable_fields(
    row: &mut DraftScene,
    retried: &DraftScene,
    gaps: &[RepairableField],
) -> RepairFill {
    let mut filled = RepairFill::default();
    for field in gaps {
        match field {
            RepairableField::Summary => {
                // The #668 guard runs on the candidate too — a re-request that
                // answers with a meta-summary must not slip one into the preview.
                let (candidate, rewritten) = sanitized_summary(retried.summary.clone());
                filled.summary_rewritten = rewritten;
                let Some(summary) = candidate else {
                    continue;
                };
                if summary.trim().is_empty() {
                    continue;
                }
                row.summary = Some(summary);
                filled.summary = true;
            }
            RepairableField::Characters => {
                // An empty answer is not a repair: it would only relabel the gap
                // as filled. The cast is copied verbatim and still passes through
                // `verify_draft_characters` + the category ladder below, exactly
                // like a first-answer cast, so junk cannot ride in through here.
                if retried.characters.is_empty() {
                    continue;
                }
                row.characters.clone_from(&retried.characters);
                filled.characters = true;
            }
        }
    }
    filled
}

/// Whether this row still needs a TL;DR (issue #1081).
///
/// Deliberately asked AFTER the #668 meta-summary guard: a summary the guard
/// nulls is not a summary, and re-requesting one for it would pay for a value the
/// guard throws away again — the guard's own signal (rewrite counter, warn,
/// `synopsis_score = Some(0.0)`) is the report for that case.
///
/// This is the field predicate that BUYS the bounded re-request (issue #1089);
/// the other repairable fields ride along on it, see the paid gate in
/// [`ScriptExtractionWorker`]'s chunk loop.
fn needs_summary(row: &DraftScene) -> bool {
    sanitized_summary(row.summary.clone())
        .0
        .is_none_or(|text| text.trim().is_empty())
}

/// The row of the bounded RE-REQUEST that may supply `row`'s missing repairable
/// fields (#1081 for the TL;DR, generalised to every [`REPAIRABLE_FIELDS`] entry
/// by issue #1089).
///
/// It answers "which row of the re-request is THIS row?", never "which field does
/// this row need?" — the caller pairs the result with its own gap list.
///
/// Matched on the identity the DOCUMENT states, never on the position: the
/// re-request is an independent model answer over the same block, so a multi-row
/// chunk can order the rows differently (`[A, B, C]` then `[A, C, B]`) and a
/// positional copy would attach C's summary to B. A wrong TL;DR on the wrong scene
/// is worse than a blank one — a blank one is reported, a wrong one silently isn't.
///
/// Unambiguous or nothing:
///
/// - the row carries a `scene_number` and the re-request states exactly that
///   number once — that is the match;
/// - the row carries none, and the CHUNK is known to be a single document scene
///   while BOTH answers are one row — position is then the identity, because there
///   is nothing to mix up. Two conditions, both learned from review rounds 2 and 3:
///   a one-row reply to a two-row chunk identifies neither row, and with
///   `one_scene_per_block == false` the chunker's cut is not a scene contract, so
///   two single-row answers may legitimately be two DIFFERENT scenes;
/// - everything else (a number stated twice, two unnumbered rows) leaves the
///   summary missing, and the caller's gap report names it.
pub(super) fn retry_row_for<'a>(
    row: &DraftScene,
    retained: &[DraftScene],
    repaired: &'a [DraftScene],
    chunk_scene_number: Option<u32>,
    positional_match_is_safe: bool,
    stamps_document_number: bool,
) -> Option<&'a DraftScene> {
    match row.scene_number {
        Some(number) => {
            // A row that will be STAMPED with the document's number must not carry a
            // different one (review round 7): the pipeline overrides the model here,
            // so a reply numbered 13 matched against a row the document calls scene
            // 12 would move scene 13's TL;DR onto scene 12.
            if stamps_document_number
                && chunk_scene_number.is_some_and(|document| document != number)
            {
                return None;
            }
            // The identity has to be unique on THIS side too (review round 5): two
            // retained rows can both claim the same number, and a reply naming it
            // once would then fill both blanks with one summary.
            if retained
                .iter()
                .filter(|candidate| candidate.scene_number == Some(number))
                .count()
                > 1
            {
                return None;
            }
            let mut matches = repaired
                .iter()
                .filter(|candidate| candidate.scene_number == Some(number));
            let only = matches.next()?;
            matches.next().is_none().then_some(only)
        }
        None => match repaired {
            [only] if positional_match_is_safe => {
                // Even then the reply must not CONTRADICT the document: a sole row
                // numbered 13 says nothing about the document's scene 12 (review
                // round 5).
                match (only.scene_number, chunk_scene_number) {
                    (Some(stated), Some(document)) if stated != document => None,
                    _ => Some(only),
                }
            }
            _ => None,
        },
    }
}

/// Fill `retained` from `extra`, or record the disagreement when both sides state
/// a DIFFERENT value.
fn merge_scalar(
    retained: &mut Option<String>,
    extra: Option<String>,
    field: &str,
    draft_ref: &str,
    conflicts: &mut Vec<String>,
) {
    let Some(extra) = extra else {
        return;
    };
    match retained.as_deref() {
        None => *retained = Some(extra),
        Some(kept) if kept == extra => {}
        Some(kept) => conflicts.push(format!(
            "a folded row of {draft_ref:?} stated a different {field} ({extra:?}); the row kept {kept:?}"
        )),
    }
}

fn source_text_len(chunk: &breakdown_core::ai::SceneChunk) -> usize {
    chunk
        .heading
        .len()
        .saturating_add(1)
        .saturating_add(chunk.text.len())
}

/// Append one zoning page's paid requests to the job row's billed-call ledger,
/// attributed to the pair that billed them (issue #1013, CodeRabbit review PR
/// #1018).
///
/// Deliberately NOT [`record_attempt_usage`]: that helper drops all-zero entries,
/// which is right where it was introduced (a breaker hold's orphaned usage), but
/// wrong here — a successful zone answer whose provider reported no usage
/// metadata is still a **billed call**, and the schedule-page path keeps it too.
/// Dropping it would turn a call priced at zero into an absent call, and the cost
/// snapshot relies on that distinction (`calls == 0` means "spent nothing").
///
/// The zoning pass is fail-open, so a ledger write must never fail the import: a
/// write that still fails after the bounded retry is the honest last resort
/// (`warn`), exactly like [`record_attempt_usage`].
async fn append_zoning_usage<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    job: &AiImportJob,
    worker_id: &str,
    provider: LlmProvider,
    model: &str,
    calls: &[LlmCallUsage],
) {
    if calls.is_empty() {
        return;
    }
    if let Err(error) = append_billed_calls_with_retry(
        queue,
        spool,
        job.id,
        worker_id,
        &attributed(provider, model, calls),
        Uuid::now_v7(),
    )
    .await
    {
        tracing::warn!(
            worker_id,
            job_id = %job.id.as_uuid(),
            %error,
            "ai-import: a zoning page's billed usage could not be persisted (issue #1013)"
        );
    }
}

/// Refuse further billable work when the heartbeat observed a lost claim
/// (issue #970 round 14, CodeRabbit review PR #967).
///
/// Every paid call is preceded by this check: a worker whose lease lapsed has
/// no right to spend the user's money on work the new owner is already redoing,
/// and the ledger fence would only reject the write *after* the request. A
/// missing heartbeat (`None`) is the no-lease (in-memory/test) configuration,
/// never a lost claim.
fn ensure_claim_holds(
    heartbeat: Option<&super::heartbeat::LeaseHeartbeat>,
    id: AiImportJobId,
    worker_id: &str,
) -> Result<(), DomainError> {
    if super::heartbeat::claim_lost(heartbeat) {
        return Err(claim_lost_error(id, worker_id));
    }
    Ok(())
}

/// The job was reclaimed by another worker while this one was still working.
/// Surfaced as a `Conflict` so the caller abandons the job instead of retrying
/// — the new owner is already redoing the work.
fn claim_lost_error(id: AiImportJobId, worker_id: &str) -> DomainError {
    DomainError::conflict(format!(
        "worker {worker_id} lost its claim on AI import job {} mid-processing",
        id.as_uuid()
    ))
}

/// Schedule import pipeline. CSV is parsed native; PDF/plain-text input is
/// extracted to text and passed to an LLM client implementing
/// `extract_schedule`. The extraction path is derived from the job's persisted
/// `source_format`, never from a caller-supplied flag (issue #221).
pub struct ScheduleImportWorker<Q, C, E = PdfInspectorExtractor> {
    pub queue: Arc<Q>,
    pub client: Arc<C>,
    pub previews: Arc<dyn AiPreviewStore>,
    /// See [`ScriptImportWorker::extractor`] — same port, same by-value wiring.
    pub extractor: E,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
    pub prompt: String,
    /// The FLAT-path prompt (CodeRabbit review, PR #967): used by the
    /// legacy-PDF / plain-text branch, whose input is flattened text and whose
    /// output schema is `ShootingSchedule`. The page-streaming vision branch
    /// keeps `prompt` (page image in, `SchedulePageExtraction` out).
    pub flat_prompt: String,
    /// See [`ScriptImportWorker::reasoning_effort`].
    pub reasoning_effort: breakdown_core::ai::ReasoningEffortChoice,
    /// The AI config's zero-data-retention attestation (issue #968). Carried
    /// into every vision request so the pre-egress gate can resolve the
    /// effective provider policy for THIS configuration.
    pub zdr_attested: bool,
    pub bounds: AiImportBounds,
    /// See [`ScriptImportWorker::pricing`] (issue #675).
    pub pricing: Option<Arc<dyn AiModelPricingRepository>>,
    /// See [`ScriptImportWorker::decision`] (issue #767 for the resolution
    /// enum).
    pub decision: Option<DecisionResolution>,
    /// The PAGE-IMAGE pair (issue #1013). `None` sends pages to the assistant
    /// pair — the behaviour of every configuration that predates the slot.
    pub vision: Option<ScheduleVision>,
}

impl<Q, C, E> ScheduleImportWorker<Q, C, E>
where
    Q: AiImportQueue + 'static,
    C: LlmClient + 'static,
    E: DocumentStructureExtractor + 'static,
{
    pub async fn run_once(
        &self,
        worker_id: &str,
        source: &dyn AiDocumentSource,
    ) -> Result<bool, DomainError> {
        let Some(job) = self
            .queue
            .claim_next_kind(worker_id, DocumentKind::Schedule)
            .await?
        else {
            return Ok(false);
        };
        let bytes = match source.load(&job.source_handle).await {
            Ok(bytes) => bytes,
            Err(error) => {
                fail_payload_load(&*self.queue, job.id, worker_id, &error).await?;
                return Err(error);
            }
        };
        self.process(&job, worker_id, &bytes).await.map(|_| true)
    }

    /// Claim and process the next runnable schedule job under a concurrency
    /// permit charged to the job's own user. See
    /// [`ScriptImportWorker::run_once_with_permit`] for the full
    /// claim-then-acquire and dual-lease-renewal rationale (issue #180).
    pub async fn run_once_with_permit(
        &self,
        worker_id: &str,
        source: &dyn AiDocumentSource,
        limiter: &PgAiConcurrencyLimiter,
    ) -> Result<bool, DomainError> {
        let Some((job, _released)) = self
            .queue
            .claim_next_kind_reconciling(worker_id, DocumentKind::Schedule)
            .await?
        else {
            return Ok(false);
        };
        let acquired_no_later_than = tokio::time::Instant::now();
        let Some(permit) = acquire_for_claim(&*self.queue, limiter, &job, worker_id).await? else {
            return Ok(false);
        };
        let result = run_with_renewal(&permit, acquired_no_later_than, async {
            let heartbeat = self.start_heartbeat(job.id, worker_id);
            let bytes = match source.load(&job.source_handle).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    if let Some(heartbeat) = heartbeat {
                        heartbeat.stop();
                    }
                    fail_payload_load(&*self.queue, job.id, worker_id, &error).await?;
                    return Err(error);
                }
            };
            if super::heartbeat::claim_lost(heartbeat.as_ref()) {
                return Err(DomainError::conflict(format!(
                    "AI import job {} was reclaimed while its source loaded",
                    job.id.as_uuid()
                )));
            }
            if let Some(heartbeat) = heartbeat {
                heartbeat.stop();
            }
            self.process(&job, worker_id, &bytes).await
        })
        .await;
        release_permit_logging_errors(permit, job.id).await;
        result.map(|_| true)
    }

    /// `worker_id` must be the id that claimed `job`: every lifecycle write is
    /// owner-fenced, so passing a foreign id makes the job's completion fail
    /// with `DomainError::Conflict`.
    pub async fn process(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        bytes: &[u8],
    ) -> Result<String, DomainError> {
        if job.document_kind != DocumentKind::Schedule {
            return Err(DomainError::validation(
                "schedule worker received a non-schedule job",
            ));
        }
        let started = Instant::now();
        // The extraction path is derived from the job's persisted source
        // format, never from a caller-supplied flag — the worker loop and the
        // processor cannot disagree (issue #221).
        let native_csv = job.source_format.uses_native_csv();
        // Native CSV parsing is fast and needs no heartbeat; the LLM path can
        // outlive the lease, so renew the claim while it runs.
        let heartbeat = (!native_csv)
            .then(|| self.start_heartbeat(job.id, worker_id))
            .flatten();
        // Throttled live progress (issue #664): one frame at the extraction
        // boundary and one at the storing boundary — a schedule job is a
        // single LLM/Native-CSV unit, so there is no per-chunk cadence.
        let mut progress = AiImportProgress {
            // Issue #871: set from the stored chunk prefix below, once the
            // chunk store has been read.
            resumed_from: None,
            block_number: None,
            stage: if native_csv {
                AiImportStage::Extracting
            } else {
                AiImportStage::ExtractingText
            },
            chunk: Some(0),
            chunks_total: Some(1),
            episodes_seen: Vec::new(),
            // ETA anchor (issue #762), same contract as the script worker:
            // the claim stamps `updated_at`, the counters restart with it.
            // No byte budget: a schedule is ONE extraction unit, so there is
            // no meaningful numerator/denominator pair to publish — `None` is
            // the honest absence, and the client falls back to the counters.
            started_at: Some(job.updated_at),
            done_bytes: None,
            total_bytes: None,
            // Stamped by `publish_progress` with the actual write time.
            written_at: None,
        };
        super::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
        // Issue #675: usage of the single LLM call (zeros for the native CSV
        // path, which never invokes an LLM). Extraction component only — the
        // schedule scoring call feeds `decision_usage` (issue #768). The
        // per-call ledger (#794) is a single entry here, but it goes through the
        // same type as the script worker's chunk ledger.
        let mut extraction_usage = UsageAccumulator::default();
        // Issue #970 (CodeRabbit review PR #967): the job row's per-request
        // billed-call ledger resumes the accounting — the accumulator (and
        // with it the completion-time telemetry overwrite and the cost
        // snapshot) covers every billed call of the job, not only this
        // attempt's. Seeded entry by entry, never as one aggregate: the #794
        // energy cap is per request (CodeRabbit review, PR #967 round 13).
        // A FAILED read propagates BEFORE any paid work: continuing from zero
        // would lose the persisted accounting (CodeRabbit review, PR #967
        // round 8) — the failed read is not evidence of zero.
        // Issue #1093: a paid call whose ledger write failed during an earlier
        // attempt is parked in the durable spool. It is a paid request of THIS
        // job, so it is drained into the ledger BEFORE the seed is read —
        // otherwise the completion telemetry and the cost snapshot of this
        // attempt would omit it for good.
        drain_usage_spool(
            self.queue.as_ref(),
            self.previews.usage_spool(),
            job.id,
            worker_id,
        )
        .await?;
        let prior_calls = self.queue.recorded_billed_calls(job.id).await?;
        extraction_usage.record_all(&BilledCall::usages(&prior_calls));
        // Issue #970 round 14: this attempt's own requests, priced with this
        // worker's pair at completion (the prior entries keep theirs).
        let mut attempt_calls: Vec<LlmCallUsage> = Vec::new();
        // Issue #1013: the page requests of this attempt, attributed to the vision
        // pair (or the assistant pair when no vision slot is configured). Kept
        // separate from `attempt_calls` so each pair is priced with its own row.
        let mut page_billed_calls: Vec<BilledCall> = Vec::new();
        let mut decision_usage = UsageAccumulator::default();
        // Rows the schedule scoring request left unscored and whether that
        // request failed (issue #767); both stay empty on the native CSV path,
        // which never scores at all.
        let mut decision_scoring = super::decision_scoring::ScoringReport::default();
        // Issue #960: a spatial PDF schedule streams PAGE BY PAGE through the
        // multimodal vision seam with carry-over day state; the legacy-pdftotext
        // rollback target (`AI_DOCUMENT_PARSER=legacy`) keeps the pre-#960
        // single flat-text request. The condition lives in
        // [`streams_page_images`] because the worker loop must ask the SAME
        // question before it resolves a page transport (issue #1013 review).
        let page_streaming = streams_page_images(job.source_format);
        // Issue #1013: the extraction requests of THIS attempt are billed to the
        // pair that actually serves them — the vision pair when pages stream and
        // one is configured, otherwise the assistant pair. The breaker consult
        // below is therefore bound to that same pair: a text outage must not
        // hold a page-image job (and vice versa), which is the isolation
        // acceptance criterion of the vision slot.
        let (extraction_provider, extraction_model) = match (&self.vision, page_streaming) {
            (Some(vision), true) => (vision.provider, vision.model.as_str()),
            _ => (self.provider, self.model.as_str()),
        };
        // Issue #871: the breaker consult for this attempt, bound to the pair the
        // attempt resolved. A schedule job is ONE extraction unit, so this is its
        // only boundary.
        let gate = ProviderGate {
            queue: self.queue.as_ref(),
            provider: extraction_provider,
            model: extraction_model,
            threshold: self.bounds.breaker_failure_threshold,
            enabled: self.bounds.breaker_enabled,
            trial: trial_pending(
                self.queue.as_ref(),
                extraction_provider,
                extraction_model,
                job.id,
                self.bounds.breaker_enabled,
            )
            .await,
        };
        let mut schedule = if native_csv {
            super::csv_schedule::parse_schedule_csv(bytes)?
        } else {
            if !gate.admits().await {
                hold_job(
                    self.queue.as_ref(),
                    &self.bounds,
                    job.id,
                    worker_id,
                    &gate,
                    0,
                    None,
                )
                .await?;
                return Ok(String::new());
            }
            if page_streaming {
                let (parsed, page_calls) = match self
                    .extract_pdf_pages(
                        job,
                        worker_id,
                        bytes,
                        &gate,
                        &mut progress,
                        heartbeat.as_ref(),
                    )
                    .await
                {
                    // Issue #871: a breaker refusal is a HOLD (same rationale as
                    // the flat path below).
                    Err(mut failure) if is_breaker_open(&failure.error) => {
                        // Issue #970 (CodeRabbit review PR #967): persist the
                        // usage of the pages billed before the hold, so the
                        // re-drive's accounting resumes instead of restarting.
                        record_attempt_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job.id,
                            worker_id,
                            // Issue #1013: the pages billed before the hold belong to the PAGE pair.
                            attributed_billable(
                                extraction_provider,
                                extraction_model,
                                failure.usage.take(),
                            ),
                            Uuid::now_v7(),
                        )
                        .await;
                        hold_job(
                            self.queue.as_ref(),
                            &self.bounds,
                            job.id,
                            worker_id,
                            &gate,
                            0,
                            failure.evidence.as_deref(),
                        )
                        .await?;
                        return Ok(String::new());
                    }
                    Err(mut failure) => {
                        // Issue #1092: a lost claim is neither a hold nor a
                        // failure — the pages this worker already bought stay on
                        // the ledger (that write needs the claim, and it already
                        // happened per page), but nothing further may be spent or
                        // written. Abandon with the claim's own error.
                        if failure.claim_lost {
                            return Err(failure.error);
                        }
                        // Issue #970 (CodeRabbit review PR #967 round 10): a
                        // terminal (non-breaker) failure may carry the pages'
                        // billed usage — persist it while the row is still
                        // 'running', before the failure path.
                        record_attempt_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job.id,
                            worker_id,
                            // Issue #1013: the page ledger is the vision pair's.
                            attributed_billable(
                                extraction_provider,
                                extraction_model,
                                failure.usage.take(),
                            ),
                            Uuid::now_v7(),
                        )
                        .await;
                        return Err(failure.error);
                    }
                    Ok(outcome) => outcome,
                };
                // The pages' requests are already on the job row's ledger (one
                // append per page) and in this attempt's own ledger (the page
                // loop fills it); this accumulator covers them so the
                // completion-time telemetry is complete.
                //
                // Issue #1013: the page ledger is kept SEPARATE from the flat
                // ledger, because the two are priced against different pairs —
                // folding them together would price the vision model's requests
                // with the assistant model's rate card.
                page_billed_calls.extend(attributed(
                    extraction_provider,
                    extraction_model,
                    &page_calls,
                ));
                extraction_usage.record_all(&page_calls);
                parsed
            } else {
                let source_text = match job.source_format {
                    // A legacy-pdftotext PDF cannot render pages: the flattened
                    // document is what the flat adapter always produced (the
                    // pre-#960 rollback path).
                    SourceFormat::Pdf => self
                        .extractor
                        .extract(bytes, breakdown_core::ai::ExtractionOptions::default())
                        .await?
                        .flattened_text(),
                    // `Csv` never reaches this branch (`native_csv` above), so the
                    // fallback is exactly `PlainText`.
                    _ => String::from_utf8(bytes.to_vec()).map_err(|error| {
                        DomainError::validation(format!(
                            "schedule document is not UTF-8 text: {error}"
                        ))
                    })?,
                };
                let request = LlmChatRequest {
                    provider: self.provider,
                    model: self.model.clone(),
                    // The flat path speaks the flat prompt's contract
                    // (CodeRabbit review, PR #967) — never the page-image
                    // prompt the vision branch uses.
                    prompt: self.flat_prompt.clone(),
                    source_text,
                    max_tokens: self.bounds.max_tokens_per_req,
                    response_schema: None,
                    // Same resolution as the script path above.
                    reasoning_effort: resolved_reasoning_effort(
                        self.provider,
                        &self.model,
                        self.reasoning_effort,
                    )
                    .map(|effort| effort.as_str().to_owned()),
                };
                // Issue #1092: the flat schedule call is ONE paid call with the
                // same in-attempt retries as a script chunk, so it consults the
                // same claim guard — a lease that lapses during a backoff must
                // not buy a second request.
                let claim = || ensure_claim_holds(heartbeat.as_ref(), job.id, worker_id);
                let (parsed, call_calls) = match retry_schedule(
                    self.client.as_ref(),
                    request,
                    self.bounds.max_attempt_retries as usize,
                    &gate,
                    Some(&claim),
                )
                .await
                {
                    // Issue #871: a breaker refusal is a HOLD. Propagating it through
                    // `?` would leave the job `running` until its lease lapsed (900 s
                    // by default), because the outer handler treats `Conflict` as
                    // non-permanent and writes nothing.
                    //
                    // Issue #970: the flat call's own attempt may have billed
                    // earlier responses before the refusal — persist them
                    // before parking.
                    Err(mut failure) if is_breaker_open(&failure.error) => {
                        record_attempt_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job.id,
                            worker_id,
                            attributed_billable(self.provider, &self.model, failure.usage.take()),
                            Uuid::now_v7(),
                        )
                        .await;
                        hold_job(
                            self.queue.as_ref(),
                            &self.bounds,
                            job.id,
                            worker_id,
                            &gate,
                            0,
                            failure.evidence.as_deref(),
                        )
                        .await?;
                        return Ok(String::new());
                    }
                    Err(mut failure) => {
                        // Issue #1092: a lost claim is not a failure. The new
                        // owner is already redoing the schedule extraction, so
                        // nothing may be written (the fence would refuse it) and
                        // nothing may be spent.
                        if failure.claim_lost {
                            return Err(failure.error);
                        }
                        // Issue #970 (CodeRabbit review PR #967 round 10): see
                        // the page-loop arm above.
                        record_attempt_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job.id,
                            worker_id,
                            attributed_billable(self.provider, &self.model, failure.usage.take()),
                            Uuid::now_v7(),
                        )
                        .await;
                        return Err(failure.error);
                    }
                    Ok(outcome) => outcome,
                };
                append_billed_calls_with_retry(
                    self.queue.as_ref(),
                    self.previews.usage_spool(),
                    job.id,
                    worker_id,
                    &attributed(self.provider, &self.model, &call_calls),
                    Uuid::now_v7(),
                )
                .await?;
                attempt_calls.extend_from_slice(&call_calls);
                extraction_usage.record_all(&call_calls);
                parsed
            }
        };
        // Best-effort Decision Model scoring pass for LLM-extracted
        // schedules (issue #722 §3.3): one single-pass request scores the
        // day assignments; any failure degrades the scores to `None`
        // without failing the job. The native CSV path never scores — its
        // rows came from the production tool, not from a model.
        if let Some(decision) = self.decision.as_ref().and_then(DecisionResolution::pass)
            && !native_csv
        {
            let scoring = super::decision_scoring::score_schedule_rows(
                decision,
                &mut schedule.rows,
                // The decision component's own accumulator (#768).
                &mut decision_usage,
            )
            .await;
            // A schedule scores in ONE request, so a failure marks every row
            // that had an assignment to score (issue #767).
            decision_scoring.merge(scoring);
        }
        if schedule.block_id.is_none() {
            schedule.block_id = job.block_id;
        }
        // After extraction, before the preview upload (issue #664).
        progress.stage = AiImportStage::StoringPreview;
        progress.chunk = Some(1);
        super::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
        let payload = to_vec(&schedule).map_err(|error| {
            DomainError::validation(format!("could not serialize schedule preview: {error}"))
        })?;
        let handle = self.previews.put(job.id, payload).await?;
        // Stop renewing before the terminal writes so a heartbeat cannot race
        // the completion.
        if let Some(heartbeat) = heartbeat {
            heartbeat.stop();
        }
        // Issue #1013: the two ledgers are merged ONLY for pricing, each keeping
        // the pair that billed it. The flat path contributes the assistant
        // pair's requests, the page path the vision pair's (which is the
        // assistant pair again when no vision slot is configured).
        let mut attempt_billed_calls = attributed(self.provider, &self.model, &attempt_calls);
        attempt_billed_calls.extend(page_billed_calls);
        self.queue
            .record_worker_telemetry(
                job.id,
                worker_id,
                Telemetry {
                    provider: (!native_csv).then_some(self.provider),
                    model: (!native_csv).then(|| self.model.clone()),
                    doc_kind: Some(DocumentKind::Schedule),
                    // Fully specified (no `..Default` spread) so a deleted
                    // field is a compile error, not a surviving mutant
                    // (issue #307). Real token/energy counts (issue #675).
                    chunk_count: 0,
                    // A schedule document has no scene headings, so there is
                    // nothing to reconcile (issue #758).
                    scenes_detected: 0,
                    scenes_extracted: 0,
                    scenes_synthesized: 0,
                    // Extraction component only (issue #768): the
                    // Decision-Model usage is recorded on the cost snapshot's
                    // `decision` component and priced with the Decision Model's
                    // own rate card, never folded in here.
                    tokens_in: extraction_usage.usage.tokens_in,
                    tokens_out: extraction_usage.usage.tokens_out,
                    cached_tokens_in: extraction_usage.usage.cached_tokens_in,
                    energy_millijoules: extraction_usage.usage.energy_millijoules,
                    latency_total: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                    // Cost snapshot (issue #675): `not_applicable` for the
                    // native CSV path (no LLM), computed for the LLM path.
                    cost: Some(if native_csv {
                        CostBreakdown::not_applicable()
                    } else {
                        compute_cost_snapshot(
                            self.pricing.as_deref(),
                            // Issue #970 round 14: see the script worker.
                            &prior_calls,
                            // Issue #1013: the page requests carry the vision
                            // pair, the flat requests the assistant pair.
                            &attempt_billed_calls,
                            decision_cost_input(self.decision.as_ref(), decision_usage),
                        )
                        .await
                    }),
                    // The job only reached preview; the apply outcome (if any)
                    // is recorded by the apply path as `Applied`.
                    apply_state: TelemetryApplyState::NotApplied,
                    // The job-level decision outcome (issue #767); the native
                    // CSV path reports `skipped_not_applicable` because no
                    // model produced those rows.
                    decision: Some(decision_telemetry(
                        self.decision.as_ref(),
                        native_csv,
                        decision_scoring,
                    )),
                },
            )
            .await?;
        self.queue
            .mark_succeeded(job.id, worker_id, &handle)
            .await?;
        Ok(handle)
    }

    /// Page-streaming multimodal extraction of a PDF shooting schedule
    /// (issue #960, ADR-041 `D5`).
    ///
    /// Walks `1..=K` pages: render one page on demand, send it with the
    /// carry-over context through `chat_vision_constrained`, drop the PNG,
    /// merge the page into [`ScheduleCarryOver`]. Retained image memory is one
    /// page, and the document-wide rendered-byte ceiling
    /// ([`AI_IMPORT_MAX_RENDERED_TOTAL_BYTES`]) aborts the job as a validation
    /// error instead of accumulating `K` images. Progress frames publish
    /// `chunk = page_idx` / `chunks_total = page_count` (issue #664).
    async fn extract_pdf_pages(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        bytes: &[u8],
        gate: &ProviderGate<'_, impl AiImportQueue + ?Sized>,
        progress: &mut AiImportProgress,
        // Issue #970 round 14 (CodeRabbit review, PR #967): the page loop
        // awaits a render between two paid calls, so ownership must be
        // re-checked before the request — a reclaimed job would otherwise be
        // billed by a worker that no longer owns it.
        heartbeat: Option<&LeaseHeartbeat>,
    ) -> Result<(ShootingSchedule, Vec<LlmCallUsage>), CallFailure> {
        let document = self
            .extractor
            .extract(bytes, breakdown_core::ai::ExtractionOptions::default())
            .await
            .map_err(CallFailure::from)?;
        let page_count = u32::try_from(document.page_count()).unwrap_or(u32::MAX);
        let max_rendered_total = max_rendered_total_bytes_from_env();
        let render_dpi = breakdown_core::ai::DEFAULT_TARGET_DPI;
        let mut carry_over = ScheduleCarryOver::default();
        let mut rows: Vec<breakdown_core::ai::ShootingScheduleRow> = Vec::new();
        let mut rendered_total = 0_usize;
        // Issue #675: usage accumulates across EVERY paid page call, so the
        // cost snapshot of an 8-page schedule covers all 8 pages exactly.
        // Per request, not per page (issue #970, CodeRabbit review PR #967
        // round 13): one page attempt may re-request its answer, and the #794
        // energy cap applies to each request.
        let mut page_calls: Vec<LlmCallUsage> = Vec::new();
        // Issue #1013: which transport and which ACCOUNT carry the pages. The
        // vision slot is OPTIONAL — without it the assistant pair serves the
        // pages, which is the pre-#1013 behaviour and stays byte-identical.
        let page_transport: &dyn LlmClient = match &self.vision {
            Some(vision) => vision.client.as_ref(),
            None => self.client.as_ref(),
        };
        let page_zdr_attested = match &self.vision {
            Some(vision) => vision.zdr_attested,
            None => self.zdr_attested,
        };
        // The config's `reasoning_effort` was validated against the ASSISTANT
        // pair; a different vision model may not accept it, so a page call on a
        // distinct pair defers to that provider's own default.
        let page_reasoning_effort = match &self.vision {
            Some(_) => breakdown_core::ai::ReasoningEffortChoice::Auto,
            None => self.reasoning_effort,
        };
        // Issue #942 W1 follow-up, mirrored from the script chunk loop
        // (CodeRabbit review, PR #967 round 8): trial ownership is a fact
        // about the NEXT paid call. A successful page 1 closes the breaker and
        // clears the token — without this re-read every later page of a trial
        // would keep running with zero retries even though the trial is over.
        // The budget stays fixed WITHIN one `retry_bounded` call.
        let mut gate = ProviderGate {
            trial: gate.trial,
            ..*gate
        };
        // Issue #1092: the page loop's claim guard. The loop re-checks the
        // heartbeat before every page (issue #970 round 14), but a page's OWN
        // in-attempt retries sit inside `retry_bounded` — a lease that lapses
        // during that backoff would otherwise buy a second image request with a
        // claim this worker no longer holds.
        let claim = || ensure_claim_holds(heartbeat, job.id, worker_id);

        for (index, page) in document.pages.iter().enumerate() {
            let page_number = page.page_number;
            if gate.trial {
                // Issue #1013: the trial token belongs to the PAGE pair, not to
                // the assistant pair the config's `model` names.
                let trial = trial_pending(
                    self.queue.as_ref(),
                    gate.provider,
                    gate.model,
                    job.id,
                    self.bounds.breaker_enabled,
                )
                .await;
                gate = ProviderGate { trial, ..gate };
            }
            // Publish the page boundary BEFORE the billable call so a stalled
            // page is visible in the progress stream (issue #664).
            progress.stage = AiImportStage::Extracting;
            progress.chunk = Some(u32::try_from(index + 1).unwrap_or(u32::MAX));
            progress.chunks_total = Some(page_count);
            if let Err(error) =
                super::workers::publish_progress(&*self.queue, job.id, worker_id, progress).await
            {
                return Err(CallFailure::from(error));
            }
            let rendered = self
                .extractor
                .render_page(
                    bytes,
                    page_number,
                    RenderOptions::new(render_dpi, DEFAULT_MAX_RENDER_BYTES),
                )
                .await
                .map_err(CallFailure::from)?;
            rendered_total = rendered_total.saturating_add(rendered.png_bytes.len());
            // Issue #970 round 14: `render_page` awaited, so another worker may
            // own the job by now — stop BEFORE the paid request instead of
            // paying for a page the new owner is already extracting.
            ensure_claim_holds(heartbeat, job.id, worker_id).map_err(CallFailure::from)?;
            if rendered_total > max_rendered_total {
                return Err(CallFailure::from(DomainError::validation(format!(
                    "rendered schedule pages exceed the document-wide byte ceiling \
                     ({rendered_total} > {max_rendered_total})"
                ))));
            }

            let spatial_hint = render_schedule_page_spatial_hint(page);
            let mut user_context =
                render_schedule_carry_over_context(&carry_over, page_number, page_count);
            if let Some(hint) = spatial_hint.as_deref() {
                user_context.push_str("\n<spatial-text-hint>\n");
                user_context.push_str(hint);
                user_context.push_str("\n</spatial-text-hint>");
            }
            let vision_request = LlmVisionRequest {
                // Issue #1013: the PAGE pair, never the assistant pair. A
                // text-only assistant model must not receive an image content
                // part, which is exactly the defect this slot fixes.
                provider: gate.provider,
                model: gate.model.to_owned(),
                prompt: self.prompt.clone(),
                user_context,
                page: LlmVisionPageInput {
                    page_number,
                    png_bytes: rendered.png_bytes,
                    spatial_text_hint: None,
                },
                max_tokens: self.bounds.max_tokens_per_req,
                response_schema: None,
                reasoning_effort: resolved_reasoning_effort(
                    gate.provider,
                    gate.model,
                    page_reasoning_effort,
                )
                .map(|effort| effort.as_str().to_owned()),
                // Issue #968: the attestation of the account that will RECEIVE
                // the image travels with the request. Issue #1013: that can be a
                // different account than the extraction one.
                zdr_attested: page_zdr_attested,
            };
            let (extraction, call_calls) = match retry_schedule_page(
                page_transport,
                vision_request,
                self.bounds.max_attempt_retries as usize,
                &gate,
                Some(&claim),
            )
            .await
            {
                Ok(outcome) => outcome,
                // Issue #970 (CodeRabbit review PR #967): the pages billed
                // BEFORE this failure are already on the job row's ledger (the
                // successful pages appended theirs below), so only the
                // failure's own orphaned requests travel with it — the hold
                // persists those and a re-drive resumes the accounting.
                Err(failure) => return Err(failure),
            };
            // Issue #970 round 13: the page's paid requests go on the job row's
            // ledger as soon as the call returned — a crash later in the
            // document cannot lose them, and the next attempt seeds from them.
            append_billed_calls_with_retry(
                self.queue.as_ref(),
                self.previews.usage_spool(),
                job.id,
                worker_id,
                // Issue #1013: the page's requests belong to the pair that
                // billed them, so the ledger prices them with the right row.
                &attributed(gate.provider, gate.model, &call_calls),
                Uuid::now_v7(),
            )
            .await
            .map_err(CallFailure::from)?;
            page_calls.extend(call_calls);
            carry_over.apply_page(extraction, &mut rows);
            // The RenderedPage is dropped here: the next iteration renders the
            // next page into a fresh allocation.
        }

        // CodeRabbit review, PR #967: the legend is complete after the last
        // page — resolve every row's raw cast codes against the final legend
        // (rows from pages BEFORE the legend page included), dropping codes
        // that remain unknown.
        carry_over.finalize_cast_refs(&mut rows);
        Ok((
            ShootingSchedule {
                block_id: None,
                rows,
                cast_legend: carry_over.cast_legend,
            },
            page_calls,
        ))
    }

    fn start_heartbeat(&self, id: AiImportJobId, worker_id: &str) -> Option<LeaseHeartbeat> {
        let lease = self.queue.lease_window()?;
        LeaseHeartbeat::start(Arc::clone(&self.queue), id, worker_id, lease)
    }

    // No `fail` helper here: this worker's only failure path is the payload
    // load, which routes through `fail_payload_load` so an absent payload is
    // distinguished from unreachable storage (issue #181). `process` surfaces
    // its own errors to the caller.
}

/// Prompt for the bounded VLM structural-zoning pass (issue #1013, ADR-041
/// `D3`): labels and anchors ONLY — the model must never transcribe the page,
/// because a re-typed sentence would invalidate every `source_quote`
/// `verify_draft_outfits` checks.
const ZONING_PROMPT: &str = "You label the STRUCTURE of one screenplay page. \
Answer with JSON only: {\"pages\":[{\"page_number\":<n>,\"zone\":\"title_page|cast_list|scene_index|front_matter|script_body\",\"confidence\":\"high|medium|low\",\"anchors\":[\"P<NN>.B<NN>\"]}]}. \
`zone` classifies the page: a cover/metadata page is title_page, a cast directory is cast_list, \
a scene manifest (\"SCRIPT REPORT\"/\"DREHPLAN\") is scene_index, narrative front matter \
(\"SYNOPSIS\", character bios) is front_matter, and the actual screenplay text is script_body. \
`anchors` lists the blocks where a new scene starts, using the block ids of the supplied spatial hint. \
NEVER transcribe, paraphrase or summarise the page text: zone names, confidence and anchors only.";

/// How many pages the VLM zoning pass may render, from
/// `AI_IMPORT_MAX_ZONING_PAGES` (issue #1013 open question O3: bounded by page
/// COUNT as well as by rendered bytes). Absent or unparsable → the default; a
/// `0` disables the pass, which is the honest way to say "never spend money on
/// the structural helper".
fn max_zoning_pages_from_env() -> usize {
    std::env::var("AI_IMPORT_MAX_ZONING_PAGES")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(12)
}

/// Deterministic merge operation. A zero-scene input is explicitly blocked so
/// schedules cannot be applied before the script has produced real scenes.
pub struct MergeWorker;

impl MergeWorker {
    pub fn merge(
        schedule: &ShootingSchedule,
        scenes: &[breakdown_core::scene::views::SceneView],
        episode_numbers: &std::collections::HashMap<EpisodeId, i32>,
    ) -> Result<MergedPreview, DomainError> {
        if scenes.is_empty() {
            return Err(DomainError::conflict(
                "merge is pending until the block has applied scenes",
            ));
        }
        Ok(merge_schedule_to_scenes(schedule, scenes, episode_numbers))
    }

    pub fn validate_for_apply(preview: &MergedPreview) -> Result<(), DomainError> {
        ensure_merge_applyable(preview).map_err(|error| DomainError::conflict(error.to_string()))
    }
}

/// How many draft rows one script apply works on at the same time.
///
/// Measured against a real single-node SierraDB (see the PR body): an `EAPPEND`
/// returns once its partition watermark is confirmed, and the confirmation loop
/// batches. 8 concurrent appends were confirmed inside one ~0.3 s tick, while 8
/// *serial* appends paid up to ~2 s each — so this constant is the throughput
/// knob, not a cosmetic one. It is deliberately conservative: the rows already
/// fan out into several commands each, and the Postgres pool is 20.
pub(crate) const APPLY_ROW_CONCURRENCY: usize = 8;

/// Immutable per-run inputs every row of one script apply needs.
struct RowApplyContext<'a> {
    actor: &'a UserId,
    preview_id: AiImportJobId,
    project_id: Option<ProjectId>,
    season_id: SeasonId,
    block_id: BlockId,
    /// The archived verdict of the target season (CR-002/D2), resolved lazily by
    /// the first outfit create (see `run_script_apply`); `None` when the read
    /// failed permanently, so every outfit step refuses.
    ///
    /// A `OnceCell`, not an `Option`: rows are applied concurrently, so "one read
    /// per run" has to be a shared, initialize-at-most-once value. Rows that
    /// create no outfit never initialize it.
    season_archived: &'a tokio::sync::OnceCell<Option<bool>>,
}

/// The run-level progress state one finished row advances (issues #762, #800).
///
/// Bundled so [`ApplyWorker::note_row_completed`] stays under the
/// `too_many_arguments` lint (AGENTS.md §3, cf. [`RowDayLink`]), and `Copy` so the
/// concurrent row futures each take a cheap handle set instead of borrowing the
/// locals through a closure.
#[derive(Clone, Copy)]
struct RowProgress<'a> {
    preview_id: AiImportJobId,
    run_id: ApplyRunId,
    applied_counter: &'a std::sync::atomic::AtomicU32,
    /// The highest `applied` value a frame has been published for.
    published: &'a tokio::sync::Mutex<u32>,
    progress_tx: &'a tokio::sync::watch::Sender<ApplyProgress>,
    template: &'a ApplyProgress,
    stride: u32,
}

/// The requested number/name an applied-episode summary entry may be labelled
/// with: `None` unless THIS apply created the episode (issue #763 — on a
/// reapply the mapping wins and the persisted episode keeps the first values).
type AppliedEpisodeLabel = Option<(Option<i32>, Option<String>)>;

/// What one applied row contributes to the run's result.
///
/// The row no longer writes into the shared `ScriptApplyResult`, so the caller
/// can aggregate in PLAN order after concurrent rows have finished. Every field
/// is a counter the run sums, except `applied_summary`, which the caller feeds
/// through `record_applied_episode` in the same plan order.
#[derive(Default)]
struct RowApplyOutcome {
    /// The row's scene, `None` only if a bug ever returns before dispatching it.
    scene: Option<UuidVersion>,
    /// `(episode, label)` for the per-episode summary; only set when THIS call
    /// dispatched the row (issue #763).
    applied_summary: Option<(EpisodeId, AppliedEpisodeLabel)>,
    /// The row's wall-clock time, kept as a `Duration`: rows of a cached
    /// re-apply are often sub-millisecond, and summing truncated milliseconds
    /// made the run's average report 0 ms.
    row_elapsed: Duration,
    created_episodes: u32,
    created_characters: u32,
    created_pieces: u32,
    created_outfits: u32,
    created_outfit_beats: u32,
    /// Scene→figure links this row made — see
    /// [`ScriptApplyResult::planned_character_assignments`].
    planned_character_assignments: u32,
    created_days: u32,
    planned_scene_shoots: u32,
    unapplied_outfits: Vec<UnappliedOutfit>,
}

/// Apply worker for reviewed script rows.
///
/// One accepted draft row applies as up to three kinds of aggregate: its
/// **scene**, the **figures** it names, and the **costumes** of those figures.
/// Every kind is checked against the persisted mapping before it dispatches, so
/// a crash or a concurrent duplicate cannot create a second Scene, Character or
/// Costume.
pub struct ApplyWorker<C, CH, CO, E, SD, SS, M, Q, SR> {
    pub scene_commands: Arc<C>,
    pub character_commands: Arc<CH>,
    pub wardrobe_commands: Arc<CO>,
    /// Episode creation for draft episode groups the reviewer mapped to a NEW
    /// episode (issue #581). Never used to look an episode up: targets that
    /// already exist reach the worker as a resolved id inside the plan.
    pub episode_commands: Arc<E>,
    /// Shooting-day creation for accepted draft day groups and the scene-link
    /// dispatch of the group's rows (issue #706). Never used to look a day up:
    /// accepted groups always create the day under the row's resolved episode
    /// via the shared reservation protocol.
    pub shooting_day_commands: Arc<SD>,
    /// Scene-shoot planning for the scene→day links of accepted day groups
    /// (issue #706) — the same pair idempotency the schedule apply runs.
    pub scene_shoot_commands: Arc<SS>,
    pub mappings: Arc<M>,
    pub queue: Arc<Q>,
    /// Season read model, used for exactly one thing: refusing the **outfit**
    /// step when the target season is archived (CR-002/D2, issue #533). See
    /// `apply_costume` step 3 for why this is a dispatch precondition and not
    /// an audit-context lookup.
    pub season_repo: Arc<SR>,
}

/// Parameters for one reserved scene create in the script apply path.
/// Bundled so `create_scene_reserved` stays under the `too_many_arguments`
/// lint (an `#[allow]` would violate AGENTS.md §3).
struct ReservedSceneDraft {
    preview_id: AiImportJobId,
    draft_ref: String,
    candidate_id: Uuid,
    episode_id: EpisodeId,
    project_id: Option<ProjectId>,
    details: SceneDetails,
}

/// Parameters for one reserved episode create in the script apply path
/// (issue #581). Bundled so `create_episode_reserved` stays under the
/// `too_many_arguments` lint (an `#[allow]` would violate AGENTS.md §3, cf.
/// `ReservedSceneDraft`).
struct ReservedEpisodeDraft {
    preview_id: AiImportJobId,
    /// The draft episode group's stable ref (`ep:<n>` / `ep-t:<title>`).
    episode_ref: String,
    block_id: BlockId,
    project_id: ProjectId,
    number: i32,
    name: Option<String>,
}

/// What one script apply produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptApplyResult {
    /// Scene aggregates, one per applied draft row — the historical
    /// `applied_count` of the endpoint.
    pub applied: Vec<UuidVersion>,
    /// Figures this apply appended. A figure an earlier row of the same preview
    /// already created is not counted again: that dedup is the whole point of
    /// keying a figure's mapping row by its name identity.
    pub created_characters: u32,
    /// Fundus `Piece`s this apply created. A piece an earlier attempt already
    /// created is not counted again — its `piece` mapping row short-circuits.
    pub created_pieces: u32,
    /// `Outfit`s this apply created. A look an earlier attempt already created
    /// is not counted again (deterministic id + mapping row).
    pub created_outfits: u32,
    /// Outfit beats this apply appended to the row scenes' streams (issue
    /// #546 §5.8). A settled beat (already present from an earlier apply) is
    /// not counted again. Infra-internal reporting: the wire response carries
    /// the per-outfit refusals (`unapplied_outfits`), from which the applied
    /// beats are exactly the accepted outfits absent from that list.
    pub created_outfit_beats: u32,
    /// Episodes this apply created for draft episode groups mapped to a NEW
    /// episode (issue #581). A group an earlier attempt (or a concurrent
    /// duplicate) already created is not counted again — the mapping row
    /// short-circuits, mirroring the figure dedup.
    pub created_episodes: u32,
    /// Shooting days this apply created for accepted draft day groups
    /// (issue #706). A group an earlier attempt already created is not
    /// counted again — the mapping row short-circuits.
    pub created_days: u32,
    /// Scene→shooting-day links this apply planned (`scene_shoot` pairs,
    /// issue #706). A link an earlier attempt already confirmed is not
    /// counted again.
    pub planned_scene_shoots: u32,
    /// Scene→figure links this apply made (`AssignCharacter` per figure of the
    /// row, BEFORE any beat). A link an earlier attempt already made is not
    /// counted again.
    ///
    /// The counter exists because `CreateScene` emits its event with an EMPTY
    /// cast and the assignments are separate commands: a readable scene row does
    /// NOT prove that its cast links projected, and the read model's
    /// `assigned_characters` is written by the scene projector in further events
    /// (CodeRabbit review, PR #1072).
    pub planned_character_assignments: u32,
    /// Outfits that did not become an `Outfit`, each with its reason. Reported,
    /// never dropped: a silently missing look is the failure mode this change
    /// exists to remove (design D5).
    ///
    /// This list is NOT a completeness signal (issue #1045): it only records
    /// looks the extraction produced and the apply could not bind, so a figure
    /// the extraction never dressed leaves no entry here at all. Read
    /// [`Self::unresolved_completeness`] for the verdict.
    pub unapplied_outfits: Vec<UnappliedOutfit>,
    /// The plan's completeness verdict (issue #1045): every accepted row that
    /// applies without a synopsis, without cast, with a cast member that has no
    /// look, or without a shooting-day assignment. Empty is the only value that
    /// means "complete".
    pub unresolved_completeness: Vec<CompletenessGap>,
    /// The episodes this apply dispatched rows into, in first-applied order,
    /// each with its own row count (issue #763). The apply is the only place
    /// that knows both halves — the resolved target episode of every row and how
    /// many rows went there — so THIS REQUEST's response is built from it; no
    /// projection is consulted on the write path.
    ///
    /// It is not the persisted summary (issue #864): the job's read edge derives
    /// that from the confirmed mappings plus the scenes they point at, so a
    /// cancelled handler future cannot lose it and a row reconciled onto an
    /// existing scene is attributed to that scene's own episode. The two can
    /// therefore disagree in exactly those two situations, by design — the
    /// response answers "what did this request just do", the job answers "where
    /// are this job's rows".
    pub applied_episodes: Vec<AppliedEpisode>,
}

/// A figure as far as this apply is concerned.
#[derive(Debug, Clone)]
enum Figure {
    Resolved(UuidVersion),
    /// `CreateCharacter` was refused; the detail is what the reviewer sees
    /// alongside the costumes that could therefore not be bound.
    Unavailable(String),
}

/// Outcome of one chain step: done, or refused for this row.
///
/// The two failure classes must not be collapsed. A `Refused` step is a per-row
/// outcome the reviewer can act on (reported in `unapplied_outfits`); an `Err`
/// from the surrounding `Result` is an infrastructure outage that fails the
/// whole apply, so the retry re-drives the unfinished rows from their
/// reservations instead of leaving them silently unwritten.
enum ChainStep<T> {
    Done(T),
    Refused(UnappliedOutfitReason, String),
}

/// What the piece chain of one outfit produced.
struct PieceChainOutcome {
    /// Pieces this call appended `PieceCreated` for (retries skip the rest).
    created: u32,
    /// The pieces in plan order — the outfit's `piece_ids`.
    piece_ids: Vec<Uuid>,
}

/// What the outfit step produced.
struct OutfitChainOutcome {
    /// This call appended `OutfitCreated`.
    created: bool,
    /// The outfit's aggregate id — the beat step casts it into the row's
    /// scene stream (issue #546 §5.8).
    outfit_id: Uuid,
}

/// What one beat dispatch produced (issue #546 §5.8).
enum BeatAttempt {
    /// This call appended the `CostumeBeatAdded`.
    Appended,
    /// The beat already exists (confirmed mapping row, a folded replay or
    /// the identical-last guard): settled without appending.
    Settled,
    /// The scene refused the beat for a costume that is fully applied —
    /// reported to the reviewer as `BeatRejected`, distinct from the
    /// plan-time drop where the costume never came into existence.
    Refused(DomainError),
}

/// Split "the domain refused this row" from "a dependency is down".
///
/// A refusal is a per-row outcome the reviewer can act on; an outage is not, and
/// must fail the whole apply so the retry re-drives the unfinished rows from
/// their reservations instead of leaving them silently unwritten.
fn is_infra_outage(error: &DomainError) -> bool {
    matches!(
        error,
        DomainError::ServiceUnavailable { .. } | DomainError::Internal { .. }
    )
}

/// The version chain one AI `Piece` leaves behind.
///
/// `projection_ai_import_mapping` stores the aggregate version after every step,
/// which makes the **version the phase record** of a crashed apply: a retry
/// re-drives only the steps above the stored version and can never append the
/// same event twice. The phase flags come from the plan, which is deterministic
/// for a given preview, so the thresholds a retry computes are the thresholds
/// the crashed attempt computed. The arithmetic is pinned by
/// `test_ai_apply_chain_advances_exactly_one_version_per_step`.
#[derive(Debug, Clone, Copy)]
struct PiecePhases {
    /// A resolved category hint makes the piece dispatch `SetPieceCategory`
    /// after the create; an unresolved hint must not dispatch a clearing
    /// command. It also shifts the notes event one version later.
    has_category: bool,
}

impl PiecePhases {
    /// `CreatePiece` appends exactly one event, landing on `INITIAL`.
    const CREATED: AggregateVersion = AggregateVersion::INITIAL;
    /// Version reached after `SetPieceCategory` appended.
    const CATEGORIZED: AggregateVersion = AggregateVersion(2);

    /// Version reached after `UpdatePieceNotes` appended: the notes event is the
    /// third event when a category was set first, the second otherwise.
    fn notes_version(self) -> AggregateVersion {
        if self.has_category {
            AggregateVersion(3)
        } else {
            AggregateVersion(2)
        }
    }
}

/// Version reached on an outfit stream after `CreateOutfit` appended: the
/// outfit's chain is create (→ `INITIAL`) plus an optional
/// `UpdateOutfitNotes` (→ [`OUTFIT_NOTED`]). No guards are needed beyond these
/// two thresholds, so they stay plain constants (the piece chain needs the
/// category-dependent `notes_version` instead).
const OUTFIT_CREATED: AggregateVersion = AggregateVersion::INITIAL;
/// Version reached on an outfit stream after `UpdateOutfitNotes` appended.
const OUTFIT_NOTED: AggregateVersion = AggregateVersion(2);

/// The scene details as the planner resolved them — the same payload whichever
/// command the row was decided as.
fn planned_details(command: &SceneApplyCommand) -> SceneDetails {
    match command {
        SceneApplyCommand::Create(command) => command.details.clone(),
        SceneApplyCommand::Update(command) => command.details.clone(),
    }
}

/// A draft-row position as a mapping ordinal. i32 bounds are far above any
/// preview's row count, but a `as` cast would silently wrap; fail loudly.
fn ordinal_of(index: usize) -> Result<i32, DomainError> {
    i32::try_from(index).map_err(|_| {
        DomainError::validation("AI apply row index exceeds the mapping ordinal range")
    })
}

/// The aggregate name a planned outfit is created with.
///
/// The extraction names the look; the aggregate requires a non-blank name, so a
/// blank extraction falls back to the neutral `Outfit` (the notes carry the
/// script's own wording either way).
fn outfit_name(outfit: &OutfitApplyPlan) -> String {
    let name = outfit.name.trim();
    if name.is_empty() {
        "Outfit".to_string()
    } else {
        name.chars().take(120).collect()
    }
}

/// The aggregate name a planned piece is created with.
///
/// A piece name is derived by the model from the outfit (`OP-Kasack`), so it is
/// usually a label already; a blank one falls back to a neutral generic name
/// because `CreatePiece` rejects a blank name.
fn piece_name(piece: &PieceApplyPlan) -> String {
    let name = piece.name.trim();
    if name.is_empty() {
        "Kleidungsstück".to_string()
    } else {
        name.chars().take(120).collect()
    }
}

/// Reviewed script apply request. `episode_id`, `season_id`, `project_id` and
/// `block_id` are resolved by the API edge from the target episode / job block
/// and are never looked up by this write-side worker (CQRS boundary, AGENTS.md
/// §1). Figures and costumes are season-scoped aggregates, so the season
/// cannot be derived here. `episode_groups` carries the reviewer's per-group
/// episode targets (issue #581); a NEW episode is created under `block_id`.
pub struct ApplyScriptRequest<'a> {
    pub actor: UserId,
    pub preview_id: AiImportJobId,
    pub preview: &'a ScriptContext,
    pub decisions: &'a [ApplyMapping],
    pub episode_id: EpisodeId,
    pub season_id: SeasonId,
    pub project_id: Option<ProjectId>,
    /// Parent of episodes a group creates (issue #581) — the job's block,
    /// resolved at the API edge.
    pub block_id: BlockId,
    /// Per-group episode targets keyed by the preview's group refs. Absent
    /// groups (rows without episode metadata) apply to `episode_id`.
    pub episode_groups: Vec<EpisodeGroupPlan>,
    /// Display identities of the episodes rows can land in, resolved at the API
    /// edge (issue #763): the target episode plus every episode an *existing*
    /// group target names. The worker only reads them to label the
    /// [`ScriptApplyResult::applied_episodes`] summary it already counts; a
    /// missing entry degrades that entry's number/name to `None` and never
    /// fails the apply — a display label must not be able to block a write.
    pub known_episodes: Vec<AppliedEpisodeIdentity>,
    /// Per-day decisions keyed by the preview's day-group refs (issue #706).
    /// An accepted group's rows are scheduled onto a NEW episode-scoped day;
    /// a rejected group's rows apply unscheduled.
    pub shooting_days: Vec<ShootingDayPlan>,
    /// Reviewer acknowledgements of blocking uncertainties (issue #663).
    /// Request-carried: the stored preview is immutable, so the resolution
    /// travels with the other reviewer decisions and the apply gate counts
    /// only unacknowledged blockers.
    pub acknowledged_uncertainties: Vec<UncertaintyAcknowledgement>,
    /// The target season's category vocabulary, loaded at the API edge (CQRS
    /// boundary). The planner turns a piece's `category_hint` into one of these
    /// ids; the write side never reads that projection. An empty list is
    /// legitimate: every piece is then created uncategorized.
    pub categories: Vec<CategoryVocabularyEntry>,
    /// Per-gap continuity resolutions (OpenSpec
    /// `ai-import-decision-outfit-continuity`). Each entry names a gap scene and
    /// the candidate the reviewer picked; the planner validates every one
    /// against the preview's own candidate list.
    pub continuity_selections: Vec<breakdown_core::ai::OutfitContinuitySelection>,
    pub telemetry: Option<Telemetry>,
}

/// Whether one planned row was applied by **this** call, or settled by a
/// mapping an earlier attempt already confirmed (issue #763 review).
///
/// The distinction matters for the applied-episode summary: an already-applied
/// row sits where the earlier attempt put it, so the episode this request names
/// is not necessarily the scene's home. Counting it is still correct (the row
/// did land), labelling it from the request is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppliedRowState {
    /// This call dispatched the row's command and confirmed its mapping.
    AppliedNow,
    /// The row's mapping was already confirmed; nothing was dispatched.
    AlreadyApplied,
}

/// Count one applied row into the per-episode summary (issue #763).
///
/// The label is taken from the first authoritative source, in order:
///
/// 1. `requested_label` — the plan's own number/title, passed ONLY when this
///    apply created the episode (and the row was applied by this call). A
///    reapply of an episode group keeps the mapped episode, so the request's
///    `Create` target can disagree with what is persisted; labelling from it
///    would make the summary and the episode contradict each other.
/// 2. `known_episodes` — the identities the API edge resolved before dispatch
///    (the primary target episode and every *existing* group target).
/// 3. nothing — the entry keeps its `applied_count` with `number`/`name` unset,
///    which every client renders as "no known target" instead of a guess.
fn record_applied_episode(
    applied: &mut Vec<AppliedEpisode>,
    episode_id: EpisodeId,
    requested_label: Option<(Option<i32>, Option<String>)>,
    known_episodes: &[AppliedEpisodeIdentity],
) {
    if let Some(entry) = applied.iter_mut().find(|entry| entry.id == episode_id.0) {
        entry.applied_count += 1;
        // A label found later outranks an unlabelled first sighting of the same
        // episode (a group's first row may precede the authoritative one).
        if entry.number.is_none() && entry.name.is_none() {
            if let Some((number, name)) = requested_label {
                entry.number = number;
                entry.name = name;
            } else if let Some(known) = known_episodes.iter().find(|known| known.id == episode_id) {
                entry.number = Some(known.number);
                entry.name.clone_from(&known.name);
            }
        }
        return;
    }
    let identity = requested_label.or_else(|| {
        known_episodes
            .iter()
            .find(|known| known.id == episode_id)
            .map(|known| (Some(known.number), known.name.clone()))
    });
    let (number, name) = identity.unwrap_or((None, None));
    if number.is_none() && name.is_none() {
        // Expected on a reapply (the persisted episode owns the values) and on
        // a row an earlier attempt already applied. The count remains true.
        tracing::debug!(
            episode_id = %episode_id.0,
            "recording an unlabelled applied-episode entry: no authoritative identity for this apply"
        );
    }
    applied.push(AppliedEpisode {
        id: episode_id.0,
        number,
        name,
        applied_count: 1,
    });
}

/// Display identity of one episode an apply may land rows in (issue #763).
///
/// Resolved where a projection read is legitimate — the API edge — and carried
/// into the apply so the write path never queries one (CQRS boundary). The
/// worker only ever *labels* with it.
///
/// Since issue #899 the type lives in `core` next to the **persisted** apply
/// request ([`breakdown_core::ai::ApplyRunRequest`]): the durable run carries it
/// across a request boundary, so it has to be a serializable domain type rather
/// than an infra-local one. Re-exported here so the worker's own signature
/// keeps reading in its historical vocabulary.
pub use breakdown_core::ai::AppliedEpisodeIdentity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UuidVersion {
    pub aggregate_id: uuid::Uuid,
    pub version: breakdown_core::shared::AggregateVersion,
}

/// The mapping address one beat is recorded under: kind, mapping `draft_ref`,
/// ordinal.
///
/// `draft_ref` is the FINAL key — consumers hand it to `find`/`reserve` verbatim
/// and never re-derive it. An extracted row's key is the figure's preview-wide
/// mapping reference ([`character_mapping_ref`], not the raw identity):
/// re-deriving it at one call site but not another is what made the
/// scene-version recovery loop look up a key no row is stored under (PR #746
/// review).
#[derive(Debug)]
struct BeatAddress<'a> {
    kind: &'static str,
    draft_ref: std::borrow::Cow<'a, str>,
    ordinal: usize,
}

/// Resolve the mapping address of one planned outfit's beat.
///
/// The ordinal comes from the planner, which derives it from the IMMUTABLE
/// preview (or, for a reviewer-selected gap row, from the draft's own character
/// list) — never from the plan. A plan-derived position shifts when the reviewer
/// changes a decision, and the shifted row would then find another row's
/// confirmed mapping row and silently get no beat (review finding).
///
/// Extracted rows are keyed per FIGURE: one figure can wear a look in several
/// scenes, and the ordinal is its position across the whole preview. Selected
/// gap rows are request-carried and have no preview index, so they get their own
/// kind and are keyed by the row plus the figure's draft position; the two
/// namespaces can therefore never collide.
fn beat_address<'a>(row: &'a SceneApplyPlan, outfit: &'a OutfitApplyPlan) -> BeatAddress<'a> {
    if outfit.from_continuity_selection {
        BeatAddress {
            kind: mapping_kind::SCENE_OUTFIT_BEAT_CONTINUITY,
            draft_ref: std::borrow::Cow::Borrowed(row.draft_ref.as_str()),
            ordinal: outfit.beat_ordinal,
        }
    } else {
        BeatAddress {
            kind: mapping_kind::SCENE_OUTFIT_BEAT,
            // The figure's preview-wide mapping reference — the same key the
            // `character` rows use and the one beat rows are stored under.
            draft_ref: std::borrow::Cow::Owned(character_mapping_ref(&outfit.character_identity)),
            ordinal: outfit.beat_ordinal,
        }
    }
}

/// Where one outfit beat's command points. Bundled so `apply_outfit_beat`
/// stays under the `too_many_arguments` lint (an `#[allow]` would violate
/// AGENTS.md §3, cf. `OutfitDispatch`).
struct BeatDispatch<'a> {
    actor: UserId,
    preview_id: AiImportJobId,
    project_id: Option<ProjectId>,
    /// The scene aggregate the beat mutates — the stream whose version the
    /// row's mapping rows jointly track.
    scene_id: Uuid,
    character_id: Uuid,
    /// The mapping address this beat is recorded under (see [`beat_address`]).
    beat: BeatAddress<'a>,
    outfit_id: Uuid,
    /// The running scene-stream version of the row, advanced in place.
    scene_version: &'a mut AggregateVersion,
}

impl<C, CH, CO, E, SD, SS, M, Q, SR> ApplyWorker<C, CH, CO, E, SD, SS, M, Q, SR>
where
    C: SceneCommands + 'static,
    CH: CharacterCommands + 'static,
    CO: PieceCommands + OutfitCommands + 'static,
    E: EpisodeCommands + 'static,
    SD: ShootingDayCommands + 'static,
    SS: SceneShootCommands + 'static,
    M: AiImportMappingRepository + 'static,
    Q: AiImportQueue + 'static,
    SR: SeasonRepository + 'static,
{
    /// Resolve the `Outfit` a continued look references (design D3).
    ///
    /// The SOURCE row's `outfit` mapping row is the durable record of the aggregate
    /// that row created; a continuation creates none. A missing row (the reviewer
    /// rejected the source outfit) and a row that never reached its create (the
    /// apply crashed earlier, or the source row was dropped from the plan) both mean
    /// there is no look to reference — reported as
    /// [`UnappliedOutfitReason::ContinuityUnresolved`], never fabricated.
    async fn resolve_continued_outfit(
        &self,
        preview_id: AiImportJobId,
        continuation: &breakdown_core::ai::ContinuationPlan,
    ) -> Result<Option<Uuid>, DomainError> {
        let ordinal = ordinal_of(continuation.source_outfit_ordinal)?;
        let stored = self
            .mappings
            .find(
                // ast-grep-ignore: cqrs-boundary
                preview_id,
                &continuation.source_draft_ref,
                mapping_kind::OUTFIT,
                ordinal,
            )
            .await?;
        match stored {
            Some(mapping) if mapping.aggregate_version >= OUTFIT_CREATED => {
                Ok(Some(mapping.aggregate_id))
            }
            _ => Ok(None),
        }
    }

    /// Apply one reviewed script preview, publishing the run's progress
    /// (issues #762, #800).
    ///
    /// The wrapper owns the run's **lifecycle**, which is why it sits here and
    /// not in the handler: it claims the single-flight slot, installs the
    /// run-scoped drop guard, and clears the run's payload on every exit path
    /// (success, failure, and — via the guard — a dropped future).
    ///
    /// The claim is what makes a run unique. Without it two accepted applies of
    /// one `succeeded` job interleave their counters, and the first to finish
    /// clears the slot out from under the other one; the loser now answers
    /// `409 ai-import.apply-in-flight` instead.
    pub async fn apply_script(
        &self,
        request: ApplyScriptRequest<'_>,
    ) -> Result<ScriptApplyResult, DomainError> {
        let preview_id = request.preview_id;
        let run_id = ApplyRunId::new();
        if !self.queue.claim_apply_run(preview_id, run_id).await? {
            return Err(DomainError::Conflict {
                code: &AI_IMPORT_APPLY_IN_FLIGHT,
                reason: "another apply run already owns this job's progress slot".to_string(),
            });
        }
        // Armed for exactly as long as this future lives: a client that
        // disconnects mid-apply drops it, and the guard clears this run's
        // payload instead of leaving "applying 12/57" behind for the whole
        // staleness window (issue #800 #4).
        let mut guard = ApplyRunGuard::new(Arc::clone(&self.queue), preview_id, run_id);
        let result = self.run_script_apply(request, run_id).await;
        // The run ended, either way. Advisory: clearing the run progress must
        // never turn a successful apply into a failure, nor replace the real
        // error on the way out.
        match self
            .queue
            .mark_apply_progress(preview_id, run_id, None)
            .await
        {
            Ok(()) => guard.disarm(),
            // A failed clear leaves this run holding the slot, which would
            // answer `409 ai-import.apply-in-flight` to the next apply until the
            // staleness window passed (issue #800 review). Keeping the guard
            // armed is the free retry: `Drop` runs as this function returns and
            // issues the clear once more. A store that keeps failing falls back
            // to the stale-claim steal — the documented backstop.
            Err(error) => {
                tracing::warn!(
                    job_id = %preview_id.as_uuid(),
                    run_id = %run_id.as_uuid(),
                    %error,
                    "failed to clear the AI import apply progress; retrying once \
                     as the run's guard drops, otherwise the stream closes on its \
                     staleness window"
                );
            }
        }
        result
    }

    /// Execute a script apply under a slot the CALLER already owns (issue #899).
    ///
    /// The durable run path claims the slot with `begin_apply_run` before this
    /// is called, so the worker must not claim again — the single-flight
    /// predicate would refuse its own owner. What stays here is the work
    /// itself and the run-scoped `run_id` every fenced progress write carries.
    ///
    /// The progress payload is **not** cleared here: the terminal transition
    /// (`complete_apply_run` / `fail_apply_run`) does that, so a run whose task
    /// dies leaves a stale payload for the takeover path to reclaim instead of
    /// erasing the evidence that work was asked for (design D3).
    pub async fn apply_script_run(
        &self,
        request: ApplyScriptRequest<'_>,
        run_id: ApplyRunId,
    ) -> Result<ScriptApplyResult, DomainError> {
        self.run_script_apply(request, run_id).await
    }

    /// The actual script apply (see [`Self::apply_script`] for the public
    /// entry point).
    async fn run_script_apply(
        &self,
        request: ApplyScriptRequest<'_>,
        run_id: ApplyRunId,
    ) -> Result<ScriptApplyResult, DomainError> {
        let ApplyScriptRequest {
            actor,
            preview_id,
            preview,
            decisions,
            episode_id,
            season_id,
            project_id,
            block_id,
            episode_groups,
            known_episodes,
            shooting_days,
            acknowledged_uncertainties,
            categories,
            continuity_selections,
            telemetry,
        } = request;
        // The planner is the single source of what an apply dispatches; the
        // worker never re-derives the reviewer's decisions itself, so plan and
        // dispatch cannot drift apart.
        let decisions = self
            .resolved_decisions(preview_id, preview, decisions)
            .await?;
        // The two client-bug refusals answer their own registered codes
        // (issue #663) so the grouped apply screen can point at the stale
        // row/group instead of rendering the generic `domain.conflict`. The
        // uncertainty refusal keeps the generic conflict here: the API-edge
        // pre-check renders it as 409 `ai-import.apply-blocked` with the
        // blocking items in its extensions (this check stays authoritative).
        let plan = plan_scene_apply(
            preview,
            &decisions,
            episode_id,
            project_id,
            preview_id,
            &ReviewerDecisions {
                episode_groups: &episode_groups,
                shooting_days: &shooting_days,
                acknowledged_uncertainties: &acknowledged_uncertainties,
                // The target season's category vocabulary, loaded by the API
                // edge and carried in the request (CQRS boundary: the planner
                // never reads that projection).
                categories: &categories,
                continuity_selections: &continuity_selections,
            },
        )
        .map_err(|error| match error {
            ApplyGateError::MissingMapping(draft_ref) => DomainError::Conflict {
                code: &AI_IMPORT_APPLY_MISSING_MAPPING,
                reason: format!("no mapping decision for draft row {draft_ref}"),
            },
            ApplyGateError::MissingEpisodeGroup(episode_ref) => DomainError::Conflict {
                code: &AI_IMPORT_APPLY_MISSING_EPISODE_GROUP,
                reason: format!("no episode group {episode_ref} in the preview"),
            },
            ApplyGateError::MissingShootingDayGroup(day_ref) => DomainError::Conflict {
                code: &AI_IMPORT_APPLY_MISSING_SHOOTING_DAY_GROUP,
                reason: format!("no shooting day group {day_ref} in the preview"),
            },
            // OpenSpec `ai-import-decision-outfit-continuity`: a continuity
            // selection the immutable preview does not derive is the reviewer's
            // screen being stale, not a domain refusal.
            ApplyGateError::UnknownContinuityCandidate(draft_ref) => DomainError::Conflict {
                code: &AI_IMPORT_APPLY_UNKNOWN_CONTINUITY_CANDIDATE,
                reason: format!("draft row {draft_ref} has no such continuity candidate"),
            },
            other => DomainError::conflict(other.to_string()),
        })?;
        // Issue #1045: the completeness verdict is derived from the plan, the
        // only thing that knows what this run will write. Computed before the
        // plan is consumed below, and independent of dispatch outcomes: a row
        // whose look is refused at dispatch time is reported through
        // `unapplied_outfits`, not here.
        let unresolved_completeness = scene_completeness(&plan);
        // Fully specified (no `..Default` spread) so a deleted field is a
        // compile error instead of a silent default (mutation hardening,
        // issue #585; same pattern as PR #358).
        let mut result = ScriptApplyResult {
            applied: Vec::with_capacity(plan.scenes.len()),
            created_characters: 0,
            created_pieces: 0,
            created_outfits: 0,
            created_outfit_beats: 0,
            planned_character_assignments: 0,
            created_episodes: 0,
            created_days: 0,
            planned_scene_shoots: 0,
            unapplied_outfits: plan.unapplied_outfits,
            unresolved_completeness,
            applied_episodes: Vec::new(),
        };
        // NOTE: the per-row resolution maps (`figures`, `resolved_episodes`,
        // `resolved_days`) live in `apply_row` now. They were caches for one
        // sequential walk; with concurrent rows they would have to be shared and
        // locked, and the per-run mapping cache makes re-resolving a figure /
        // episode group / day group cost nothing. The durable record that keeps
        // two rows from creating the same aggregate is the mapping, never these
        // maps (CQRS boundary: everything crossing a request boundary goes
        // through the mapping).
        //
        // Monotonic fallback planned-order allocation for the scene-shoot links
        // (issue #706): script extraction carries no per-day order, so rows are
        // ordered by PLAN position. Every PLANNED row consumes one increment on
        // every attempt — including a row whose pair is already confirmed (its
        // early return runs after the allocation) — so a partial-run retry
        // cannot reallocate a confirmed row's order to a later row (CodeRabbit
        // review). Allocated here, in plan order, BEFORE any row is dispatched:
        // with concurrent rows the completion order is not the plan order, and
        // `planned_order` must stay deterministic across retries.
        let planned_orders: Vec<Option<LexicalSortKey>> = {
            let mut counter: u32 = 0;
            let mut orders = Vec::with_capacity(plan.scenes.len());
            for row in &plan.scenes {
                if matches!(row.shooting_day, PlannedShootingDay::Group { .. }) {
                    counter = counter.checked_add(1).ok_or_else(|| {
                        DomainError::validation("cannot allocate a unique fallback planned order")
                    })?;
                    let order = LexicalSortKey::new(format!("{counter:08}"))
                        .map_err(|error| DomainError::validation(error.to_string()))?;
                    orders.push(Some(order));
                } else {
                    orders.push(None);
                }
            }
            orders
        };
        // Issue #762: the apply's own progress. The plan is the total (the
        // worker holds it already — never a projection read), the anchor is
        // this run's start, and the throttled writes below keep the dedicated
        // apply stream fed without a per-row write storm.
        let mut apply_progress = ApplyProgress {
            stage: ApplyStage::Applying,
            applied: 0,
            total: u32::try_from(plan.scenes.len()).unwrap_or(u32::MAX),
            started_at: jiff::Timestamp::now(),
            updated_at: jiff::Timestamp::now(),
            run_id,
        };
        // At most ~20 frames for the row phase, and always the last row: a
        // 57-row apply is fine per row, a 5000-row one is not.
        let progress_stride = (apply_progress.total / 20).max(1);
        self.publish_apply_progress(preview_id, run_id, &apply_progress)
            .await;
        // The counters only change at row boundaries, so the heartbeat follows
        // them through this channel instead of re-reading the row (issue #800
        // #3): one slow row must not be able to look like a dead process.
        let (progress_tx, progress_rx) = tokio::sync::watch::channel(apply_progress.clone());
        // Bound (not `let _ =`, which would drop it immediately): the heartbeat
        // lives until the end of this function, so it covers the row phase and
        // the trailing work.
        let _heartbeat =
            ApplyRunHeartbeat::spawn(Arc::clone(&self.queue), preview_id, run_id, progress_rx);

        // CR-002/D2 wants the outfit step refused on an archived target season.
        // Resolved lazily on the FIRST outfit create (`version < OUTFIT_CREATED`),
        // then reused for the rest of the run: at most one SQL trip per script
        // apply, and zero when the plan creates no new outfits. The `OnceCell` is
        // what keeps that "once" true while rows run concurrently.
        let season_archived: tokio::sync::OnceCell<Option<bool>> = tokio::sync::OnceCell::new();

        // Wall-clock accounting for the live-test question "why does an import
        // of 50-60 scenes take so long". One line at the end answers it without
        // per-row log noise: total, per-row distribution and the write counts the
        // response reports.
        let apply_started = Instant::now();
        let mut row_elapsed_total = Duration::ZERO;
        let mut row_elapsed_max = Duration::ZERO;

        // Rows are applied CONCURRENTLY, bounded by `APPLY_ROW_CONCURRENCY`.
        //
        // Why this is the fix and not a micro-optimisation (measured against a
        // real dev SierraDB, see the PR): an `EAPPEND` returns once the
        // partition watermark is confirmed, and the single-node confirmation
        // loop batches — 8 concurrent appends were confirmed in ONE ~0.3 s tick,
        // while the same 8 appends serially paid up to ~2 s each. The unit of
        // cost is therefore the append, and a serial row loop pays it once per
        // append (hundreds of times per script). Concurrency amortises the tick
        // AND removes the serial round-trip chain.
        //
        // Ordering guarantees that must survive (all preserved below):
        // * `applied` (and every counter) is aggregated in PLAN order;
        // * the applied-episode summary merges in plan order;
        // * the fallback scene-shoot order is allocated in plan order, above;
        // * a row's own steps stay strictly ordered (scene → figures → beats →
        //   day link): the scene stream has one expected version per row.
        // Owned handles, cloned per row: the futures must not borrow locals
        // through a closure (that makes the future's lifetime non-general and a
        // `JoinSet::spawn` of `apply_script` stop compiling), and every one of
        // them is cheap to clone.
        let row_ctx = std::sync::Arc::new(RowApplyContext {
            actor: &actor,
            preview_id,
            project_id,
            season_id,
            block_id,
            season_archived: &season_archived,
        });
        let applied_counter = std::sync::atomic::AtomicU32::new(0);
        // The highest `applied` value a frame was written for — see
        // [`ApplyWorker::note_row_completed`] for why the write needs a gate.
        let published_applied = tokio::sync::Mutex::new(0u32);
        let row_progress = RowProgress {
            preview_id,
            run_id,
            applied_counter: &applied_counter,
            published: &published_applied,
            progress_tx: &progress_tx,
            template: &apply_progress,
            stride: progress_stride,
        };
        // Bounded, ordered concurrency without a stream combinator: rows are
        // applied in batches of `APPLY_ROW_CONCURRENCY`, and each batch is joined
        // before the next one starts. `try_join_all` preserves the input order, so
        // `outcomes` is filled in PLAN order — the aggregation below depends on it
        // — and a failing row aborts the run at its batch boundary (rows already
        // committed stay committed, exactly like the sequential abort did).
        //
        // ONE exception, and it is a DATA dependency, not an ordering preference:
        // a row that wears a CONTINUED look resolves the `Outfit` of the row that
        // introduced it (`resolve_continued_outfit` reads that row's confirmed
        // `outfit` mapping). A continuation that reads too early reports
        // `ContinuityUnresolved` and never retries (design D3), so those rows run
        // after the concurrent phase, in plan order — the order the sequential
        // loop gave them, which is also what keeps a chain of continuations
        // (`scene 5 → 4 → 3`) working: every row's source is either a plain row of
        // the phase above or an earlier continuation row of this one.
        let rows: Vec<(usize, &SceneApplyPlan, Option<LexicalSortKey>)> = plan
            .scenes
            .iter()
            .zip(planned_orders)
            .enumerate()
            .map(|(index, (row, planned_order))| (index, row, planned_order))
            .collect();
        let (concurrent_rows, continuation_rows): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|(_, row, _)| !row_needs_a_source_outfit(row));

        // (issue #900 M1) Scope task-local mapping-write counters around the row
        // phase so concurrent applies on the same replica never mix their ops,
        // durations or pool gauges, and a cache-served re-apply reports zeros:
        // each row pays `reserve` → command append → `confirm` per mapped
        // aggregate, and neither the connection wait nor the statement time is
        // visible in the row total today. Rows run concurrently, so a per-row sum
        // would double-count interleaved rows — the phase total divided by the
        // row count is the honest per-row figure, and that is exactly what
        // decomposes `row_ms_avg`.
        // (issue #900 M2) The append counters are taken at the same boundaries:
        // the decision table compares this run's append count against the ≈740 its
        // mapping rows imply, and a count far above it means duplicate writes. The
        // counters are process-wide (an append happens inside an actor task the
        // dispatcher no longer owns), so on a quiet instance the delta is this run
        // — see `kameo_es::write_metrics` for why it cannot be per-run exactly.
        let appends_before = kameo_es::append_metrics();
        let (outcomes, mapping_writes) = scope_mapping_writes(async {
            let mut outcomes: Vec<Option<RowApplyOutcome>> =
                (0..plan.scenes.len()).map(|_| None).collect();
            for batch in concurrent_rows.chunks(APPLY_ROW_CONCURRENCY) {
                let row_futures = batch.iter().map(|(index, row, planned_order)| {
                    let index = *index;
                    let row = *row;
                    let planned_order = planned_order.clone();
                    let row_ctx = std::sync::Arc::clone(&row_ctx);
                    async move {
                        let outcome = self.apply_row(&row_ctx, row, planned_order).await?;
                        self.note_row_completed(&row_progress).await;
                        Ok::<(usize, RowApplyOutcome), DomainError>((index, outcome))
                    }
                });
                for (index, outcome) in futures::future::try_join_all(row_futures).await? {
                    outcomes[index] = Some(outcome);
                }
            }
            // The rows whose looks continue another row's: strictly after the phase
            // above, and still in plan order.
            for (index, row, planned_order) in continuation_rows {
                let outcome = self.apply_row(&row_ctx, row, planned_order).await?;
                self.note_row_completed(&row_progress).await;
                outcomes[index] = Some(outcome);
            }
            Ok::<_, DomainError>(outcomes)
        })
        .await;
        let outcomes = outcomes?;
        for outcome in outcomes {
            let outcome = outcome.ok_or_else(|| {
                DomainError::validation("a planned row finished without an outcome")
            })?;
            row_elapsed_total = row_elapsed_total.saturating_add(outcome.row_elapsed);
            row_elapsed_max = row_elapsed_max.max(outcome.row_elapsed);
            let scene = outcome
                .scene
                .ok_or_else(|| DomainError::validation("an applied row reported no scene"))?;
            result.applied.push(scene);
            result.created_episodes += outcome.created_episodes;
            result.created_characters += outcome.created_characters;
            result.created_pieces += outcome.created_pieces;
            result.created_outfits += outcome.created_outfits;
            result.created_outfit_beats += outcome.created_outfit_beats;
            result.planned_character_assignments += outcome.planned_character_assignments;
            result.created_days += outcome.created_days;
            result.planned_scene_shoots += outcome.planned_scene_shoots;
            result.unapplied_outfits.extend(outcome.unapplied_outfits);
            // (issue #763) The per-episode summary merges in PLAN order. A row a
            // confirmed mapping already settled contributes nothing: its episode
            // target is not the scene's home.
            if let Some((episode_id, requested_label)) = outcome.applied_summary {
                record_applied_episode(
                    &mut result.applied_episodes,
                    episode_id,
                    requested_label,
                    &known_episodes,
                );
            }
        }

        // Every row is dispatched; the trailing work (episode summary,
        // telemetry) is still running (issue #762). The heartbeat stays alive
        // for it — the summary can be slow for a large plan too.
        // (issue #900 M1) What the row phase actually spent inside the mapping
        // write path, split into "waited for a pooled connection" and "the
        // statement itself" (see `mapping_metrics` for the task-local scoping).
        // `*_per_row` is the decomposition of `row_ms_avg` above; the pool gauges
        // are the instant the last write entered `pool.acquire()`, or 0 when every
        // row was cache-served. (issue #900 M2) The append delta is taken over the
        // same window, with the same caveat its counters carry: they are
        // process-wide, so the number is this run's share only on a quiet instance.
        let appends = kameo_es::append_metrics().since(appends_before);
        let planned_rows = u64::from(apply_progress.total);
        let per_row_divisor = (planned_rows.max(1)) as f64;
        tracing::info!(
            job_id = %preview_id.as_uuid(),
            run_id = %run_id.as_uuid(),
            rows = apply_progress.total,
            elapsed_ms = apply_started.elapsed().as_millis() as u64,
            row_ms_avg = row_elapsed_total
                .checked_div(apply_progress.total)
                .unwrap_or_default()
                .as_millis() as u64,
            row_ms_max = row_elapsed_max.as_millis() as u64,
            mapping_reserve_ops = mapping_writes.reserve_ops,
            mapping_insert_ops = mapping_writes.insert_ops,
            mapping_acquire_ms_total = mapping_writes.acquire.as_millis() as u64,
            mapping_statement_ms_total = mapping_writes.statement.as_millis() as u64,
            mapping_acquire_ms_per_row = mapping_writes.acquire.as_secs_f64() * 1_000.0
                / per_row_divisor,
            mapping_statement_ms_per_row = mapping_writes.statement.as_secs_f64() * 1_000.0
                / per_row_divisor,
            db_pool_size = mapping_writes.pool_size,
            db_pool_num_idle = mapping_writes.pool_num_idle,
            event_appends = appends.append_attempts,
            appended_events = appends.appended_events,
            append_conflicts = appends.version_conflicts,
            event_appends_per_row = appends.append_attempts as f64 / per_row_divisor,
            applied = result.applied.len(),
            created_episodes = result.created_episodes,
            created_characters = result.created_characters,
            created_pieces = result.created_pieces,
            created_outfits = result.created_outfits,
            created_outfit_beats = result.created_outfit_beats,
            created_days = result.created_days,
            planned_scene_shoots = result.planned_scene_shoots,
            unapplied_outfits = result.unapplied_outfits.len(),
            "AI import apply row phase finished",
        );
        // Every row wrote only its OWN snapshot, so the template still says
        // `applied: 0`: without this the finalizing frame (and the heartbeat that
        // carries it) would report zero completed rows for the rest of the run.
        apply_progress.applied = u32::try_from(result.applied.len()).unwrap_or(u32::MAX);
        apply_progress.stage = ApplyStage::Finalizing;
        apply_progress.updated_at = jiff::Timestamp::now();
        progress_tx.send_replace(apply_progress.clone());
        self.publish_apply_progress(preview_id, run_id, &apply_progress)
            .await;
        if let Some(telemetry) = telemetry {
            // Fenced to THIS run (issue #899): a run that went silent long
            // enough to be taken over can still finish afterwards, and its
            // unfenced write would stamp the new run's slot with the old run's
            // accept signal. Telemetry is never part of the apply's success
            // contract, so a lost fence is logged, not fatal.
            // Never fatal (review of #899): a telemetry write that fails must
            // not turn a run whose rows are already committed into a `failed`
            // outcome the runner then persists. The schedule branch has always
            // been warn-only here, and both now say the same thing.
            match self
                .queue
                .record_run_telemetry(preview_id, run_id, telemetry)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    tracing::warn!(
                        job_id = %preview_id.as_uuid(),
                        run_id = %run_id.as_uuid(),
                        "skipped AI import apply telemetry: the run no longer owns the slot"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        job_id = %preview_id.as_uuid(),
                        run_id = %run_id.as_uuid(),
                        %error,
                        "failed to record AI import apply telemetry after a successful apply"
                    );
                }
            }
        }
        Ok(result)
    }

    /// Advance the run's own progress after one row finished (issues #762, #800).
    ///
    /// Two ordering facts this must respect now that rows run concurrently:
    ///
    /// * the heartbeat follows the counters through the watch channel, so it must
    ///   never see a smaller `applied` than before;
    /// * `mark_apply_progress` compares only the run's status and id, so a frame
    ///   with a LOWER count that lands after a higher one is stored and the bar
    ///   moves backwards until the next write. Rows of one batch finish out of
    ///   order, so the comparison and the write happen under one lock: that is
    ///   what makes the stored order follow the counter order.
    ///
    /// The `None` clear path is untouched by this (it never routes through here),
    /// which is why the monotonic rule stays in the worker instead of the SQL.
    async fn note_row_completed(&self, progress: &RowProgress<'_>) {
        let applied = progress
            .applied_counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .saturating_add(1);
        let mut published = progress.published.lock().await;
        if applied < *published {
            return;
        }
        *published = applied;
        let snapshot = ApplyProgress {
            applied,
            ..progress.template.clone()
        };
        // The heartbeat follows the counters through the channel, so it learns
        // every row boundary (issue #800 #3) without a per-row store write.
        progress.progress_tx.send_replace(snapshot.clone());
        if applied >= snapshot.total || applied.is_multiple_of(progress.stride) {
            self.publish_apply_progress(progress.preview_id, progress.run_id, &snapshot)
                .await;
        }
    }

    /// Publish one apply-progress frame, treating the write as **advisory**
    /// (issue #762).
    ///
    /// A failed progress write must never abort an apply: the rows already
    /// dispatched are committed, and losing a visibility frame costs a stale
    /// bar, not a broken import. Every error is therefore logged and swallowed
    /// — the opposite trade-off from the owner-fenced worker writes, where a
    /// lost claim must abort before the next billable call.
    async fn publish_apply_progress(
        &self,
        preview_id: AiImportJobId,
        run_id: ApplyRunId,
        progress: &ApplyProgress,
    ) {
        let mut frame = progress.clone();
        frame.updated_at = jiff::Timestamp::now();
        if let Err(error) = self
            .queue
            .mark_apply_progress(preview_id, run_id, Some(&frame))
            .await
        {
            tracing::warn!(
                job_id = %preview_id.as_uuid(),
                run_id = %run_id.as_uuid(),
                %error,
                "advisory AI import apply progress write failed; continuing the apply"
            );
        }
    }

    /// Apply ONE draft row, from its episode down to its scene-shoot links.
    ///
    /// Extracted from the row loop so rows can be applied concurrently: every
    /// row owns its own aggregate streams (`scene`, its figures, its pieces and
    /// outfits, its day links), so nothing in here is shared mutable state. The
    /// three resolution maps are row-local on purpose:
    ///
    /// * the per-run mapping cache makes their lookups free (a confirmed row
    ///   costs no round trip), so re-resolving per row is cheaper than
    ///   serializing rows behind a shared map;
    /// * concurrent rows racing on the same figure / episode group / day group
    ///   converge through the established protocol (`derive_id` +
    ///   `ExpectedVersion::Empty` + `created_now`), so a race's loser recovers
    ///   instead of duplicating — the race path is the crash path.
    ///
    /// `planned_order` is pre-allocated by the caller in PLAN order, never at
    /// completion time: the fallback scene-shoot order must stay deterministic
    /// across retries and independent of scheduling.
    async fn apply_row(
        &self,
        ctx: &RowApplyContext<'_>,
        row: &SceneApplyPlan,
        planned_order: Option<LexicalSortKey>,
    ) -> Result<RowApplyOutcome, DomainError> {
        let RowApplyContext {
            actor: _,
            preview_id,
            project_id,
            season_id,
            block_id,
            season_archived,
        } = ctx;
        // One `UserId` clone per row (the body clones it per command, exactly as
        // it did when it ran inline in the loop); everything else is `Copy`.
        let actor = ctx.actor.clone();
        let preview_id = *preview_id;
        let project_id = *project_id;
        let season_id = *season_id;
        let block_id = *block_id;
        let season_archived = *season_archived;
        // Row-local resolution caches (see the method docs).
        let mut figures: HashMap<String, Figure> = HashMap::new();
        let mut resolved_episodes: HashMap<String, (EpisodeId, bool)> = HashMap::new();
        let mut resolved_days: HashMap<String, AppliedDay> = HashMap::new();
        let mut outcome = RowApplyOutcome::default();
        let row_started = Instant::now();
        // `(episode, created by THIS apply)` — the flag decides whether the
        // requested number/title may label the summary entry (issue #763).
        let row_episode: (EpisodeId, bool) = match &row.episode {
            PlannedEpisode::Existing(episode_id) => (*episode_id, false),
            PlannedEpisode::New {
                episode_ref,
                number,
                name,
            } => {
                // `CreateEpisode` carries a denormalized series reference;
                // the API edge always resolves it from the target episode.
                // A missing series is an API-edge contract violation,
                // surfaced as a validation failure instead of an episode
                // without a series.
                let Some(project_id) = project_id else {
                    return Err(DomainError::validation(
                        "apply cannot create an episode without a series context",
                    ));
                };
                let (episode_id, created_now) =
                    if let Some(resolved) = resolved_episodes.get(episode_ref) {
                        *resolved
                    } else {
                        let (episode_id, created) = self
                            .create_episode_reserved(
                                actor.clone(),
                                ReservedEpisodeDraft {
                                    preview_id,
                                    episode_ref: episode_ref.clone(),
                                    block_id,
                                    project_id,
                                    number: *number,
                                    name: name.clone(),
                                },
                            )
                            .await?;
                        if created {
                            outcome.created_episodes += 1;
                        }
                        resolved_episodes.insert(episode_ref.clone(), (episode_id, created));
                        (episode_id, created)
                    };
                (episode_id, created_now)
            }
        };
        let (scene, row_state) = self
            .apply_scene_row(actor.clone(), preview_id, row_episode.0, project_id, row)
            .await?;
        outcome.scene = Some(scene);
        // (issue #763) Count the row into the per-episode summary — but ONLY
        // when this call dispatched it. A row a confirmed mapping already
        // settled stays where that earlier attempt put it, so attributing it
        // to THIS request's episode would record an episode id that need not
        // hold the scene (CodeRabbit review): the retry's target is not the
        // scene's home, and neither its id nor its edge-resolved label may be
        // claimed. The persisted summary is merged, not replaced, so the
        // earlier apply's correct entry survives a retry.
        //
        // The plan's number/title may only label an entry when THIS apply
        // created the episode: on a reapply the mapping wins and the
        // persisted episode keeps the first apply's values, so the request's
        // `Create` target can disagree with it. Otherwise the edge-resolved
        // `known_episodes` identity labels the entry, and an unknown label
        // stays `None` (never a guess).
        if row_state == AppliedRowState::AppliedNow {
            let requested_label = match (&row.episode, row_episode.1) {
                (PlannedEpisode::New { number, name, .. }, true) => {
                    Some((Some(*number), name.clone()))
                }
                _ => None,
            };
            outcome.applied_summary = Some((row_episode.0, requested_label));
        }

        for character in &row.characters {
            if self
                .resolve_figure(
                    actor.clone(),
                    preview_id,
                    season_id,
                    project_id,
                    character,
                    &mut figures,
                )
                .await?
            {
                outcome.created_characters += 1;
            }
        }

        // ── Scene relation (issue #546 §5.8) ──
        // ScenePhases: the row's `scene` mapping row and its
        // `scene_costume_beat` rows hold versions of the SAME stream (the
        // scene aggregate). Recover the stream version as the MAX across
        // all of them — a single row can lag the stream when a previous
        // apply crashed between a beat append and its confirm. Confirms
        // stay only-moves-forward, so no row can exceed the stream and
        // the max is exact at every quiet point.
        let lanes = scene_beat_lanes(row);
        let mut scene_version = scene.version;
        for lane in &lanes {
            for slot in &lane.beats {
                let address = beat_address(row, slot.outfit);
                let stored = self
                    .mappings
                    .find(
                        // ast-grep-ignore: cqrs-boundary
                        preview_id,
                        &address.draft_ref,
                        address.kind,
                        ordinal_of(address.ordinal)?,
                    )
                    .await?;
                if let Some(stored) = stored {
                    scene_version = scene_version.max(stored.aggregate_version);
                }
            }
        }

        // One `AssignCharacter` per figure of the row, BEFORE any beat:
        // a beat may only exist for a figure in `assigned_characters`
        // (the handler answers 422 `scene.character-not-in-scene`
        // otherwise).
        for lane in &lanes {
            let Some(Figure::Resolved(resolved)) =
                figures.get(&character_mapping_ref(&lane.character.identity))
            else {
                // Unavailable figures are reported per costume below.
                continue;
            };
            let (reached, appended) = self
                .assign_figure_to_scene(
                    actor.clone(),
                    project_id,
                    scene.aggregate_id,
                    resolved.aggregate_id,
                    scene_version,
                )
                .await?;
            scene_version = reached;
            if appended {
                outcome.planned_character_assignments += 1;
            }
        }

        for lane in &lanes {
            let lane_ref = character_mapping_ref(&lane.character.identity);
            let character_id = match figures.get(&lane_ref) {
                Some(Figure::Resolved(resolved)) => resolved.aggregate_id,
                Some(Figure::Unavailable(detail)) => {
                    for slot in &lane.beats {
                        outcome.unapplied_outfits.push(unapplied(
                            row,
                            slot.outfit,
                            UnappliedOutfitReason::CharacterUnavailable,
                            Some(detail.clone()),
                        ));
                    }
                    continue;
                }
                None => {
                    // Unreachable through the planner, which only pairs an
                    // outfit with a figure of the same row; reported rather
                    // than assumed, because an ownerless look is exactly
                    // what must never be created.
                    for slot in &lane.beats {
                        outcome.unapplied_outfits.push(unapplied(
                            row,
                            slot.outfit,
                            UnappliedOutfitReason::CharacterNotPlanned,
                            None,
                        ));
                    }
                    continue;
                }
            };
            for slot in &lane.beats {
                let outfit = slot.outfit;
                // Continuation (OpenSpec `ai-import-decision-outfit-continuity`,
                // design D3): a continued look creates NOTHING. The source
                // scene already owns the `Outfit`; this row contributes only
                // the beat, so the reference is by identity and no second
                // aggregate (nor a duplicate piece set) can appear.
                if let Some(continuation) = outfit.continuation.as_ref() {
                    let resolved = self
                        .resolve_continued_outfit(preview_id, continuation)
                        .await?;
                    let Some(outfit_id) = resolved else {
                        tracing::warn!(
                            draft_ref = %row.draft_ref,
                            outfit_ordinal = outfit.ordinal,
                            source_draft_ref = %continuation.source_draft_ref,
                            "AI apply could not resolve the source outfit of a continuation"
                        );
                        outcome.unapplied_outfits.push(unapplied(
                            row,
                            outfit,
                            UnappliedOutfitReason::ContinuityUnresolved,
                            Some(format!(
                                "source outfit of row {} was not created by this apply",
                                continuation.source_draft_ref
                            )),
                        ));
                        continue;
                    };
                    match self
                        .apply_outfit_beat(BeatDispatch {
                            actor: actor.clone(),
                            preview_id,
                            project_id,
                            scene_id: scene.aggregate_id,
                            character_id,
                            beat: beat_address(row, outfit),
                            outfit_id,
                            scene_version: &mut scene_version,
                        })
                        .await?
                    {
                        BeatAttempt::Appended => outcome.created_outfit_beats += 1,
                        BeatAttempt::Settled => {}
                        BeatAttempt::Refused(error) => {
                            tracing::warn!(
                                draft_ref = %row.draft_ref,
                                outfit_ordinal = outfit.ordinal,
                                error = %error,
                                "AI apply could not add one continued outfit beat"
                            );
                            outcome.unapplied_outfits.push(unapplied(
                                row,
                                outfit,
                                UnappliedOutfitReason::BeatRejected,
                                Some(error.to_string()),
                            ));
                        }
                    }
                    continue;
                }
                // Step 1 — the outfit's constituent pieces in the season
                // fundus. They must exist before the outfit can reference
                // them, so a refused piece stops the look here.
                let pieces = match self
                    .apply_outfit_pieces(
                        actor.clone(),
                        OutfitPieceDispatch {
                            preview_id,
                            season_id,
                            project_id,
                            row,
                            outfit,
                        },
                    )
                    .await?
                {
                    ChainStep::Done(pieces) => pieces,
                    ChainStep::Refused(reason, detail) => {
                        tracing::warn!(
                            draft_ref = %row.draft_ref,
                            outfit_ordinal = outfit.ordinal,
                            reason = ?reason,
                            error = %detail,
                            "AI apply could not create the pieces of one outfit"
                        );
                        outcome.unapplied_outfits.push(unapplied(
                            row,
                            outfit,
                            reason,
                            Some(detail),
                        ));
                        continue;
                    }
                };
                outcome.created_pieces += pieces.created;
                // Step 2 — the look itself, referencing those pieces.
                let applied = match self
                    .apply_outfit(
                        actor.clone(),
                        OutfitDispatch {
                            preview_id,
                            season_id,
                            project_id,
                            row,
                            outfit,
                            character_id,
                            piece_ids: pieces.piece_ids,
                            season_archived,
                        },
                    )
                    .await?
                {
                    ChainStep::Done(applied) => applied,
                    ChainStep::Refused(reason, detail) => {
                        tracing::warn!(
                            draft_ref = %row.draft_ref,
                            outfit_ordinal = outfit.ordinal,
                            reason = ?reason,
                            error = %detail,
                            "AI apply could not finish one outfit row"
                        );
                        outcome.unapplied_outfits.push(unapplied(
                            row,
                            outfit,
                            reason,
                            Some(detail),
                        ));
                        continue;
                    }
                };
                if applied.created {
                    outcome.created_outfits += 1;
                }
                // Step 3 — the outfit chain fully succeeded: persist the
                // scene relation as its beat (issue #546 §5.8).
                match self
                    .apply_outfit_beat(BeatDispatch {
                        actor: actor.clone(),
                        preview_id,
                        project_id,
                        scene_id: scene.aggregate_id,
                        character_id,
                        beat: beat_address(row, outfit),
                        outfit_id: applied.outfit_id,
                        scene_version: &mut scene_version,
                    })
                    .await?
                {
                    BeatAttempt::Appended => outcome.created_outfit_beats += 1,
                    BeatAttempt::Settled => {}
                    BeatAttempt::Refused(error) => {
                        tracing::warn!(
                            draft_ref = %row.draft_ref,
                            outfit_ordinal = outfit.ordinal,
                            error = %error,
                            "AI apply could not add one outfit beat"
                        );
                        outcome.unapplied_outfits.push(unapplied(
                            row,
                            outfit,
                            UnappliedOutfitReason::BeatRejected,
                            Some(error.to_string()),
                        ));
                    }
                }
            }
        }

        // ── Shooting-day assignment (issue #706) ──
        // After the beats: `scene_version` now holds the row's current
        // scene-stream version (max across the row's mapping rows, advanced
        // in place by every dispatch above), so the link dispatches at the
        // reached version. A `None` row — no day metadata, ungroupable
        // label, or a group the reviewer rejected — stays unscheduled.
        if let PlannedShootingDay::Group {
            day_ref,
            label,
            score,
        } = &row.shooting_day
        {
            // Episode-scoped day key (CodeRabbit review, issue #706): a
            // day number is NOT episode-unique — a multi-episode script
            // repeats `Tag 1` per episode, so the same `day_ref` must
            // resolve to one day PER EPISODE. Keying by the row's
            // resolved episode keeps episode 2's scenes off episode 1's
            // day (and keeps the mapping draft_ref, which the id is
            // derived from, retry-stable).
            let day_key = format!("{}:{day_ref}", row_episode.0.0);
            let day = if let Some(day) = resolved_days.get(&day_key) {
                *day
            } else {
                let day = self
                    .day_linker()
                    .resolve_day(
                        actor.clone(),
                        DayDraft {
                            preview_id,
                            draft_ref: day_key.clone(),
                            episode_id: row_episode.0,
                            label: label.clone(),
                            date: None,
                            project_id,
                            // Issue #722: the accepted group's
                            // hybrid day score becomes the created
                            // day's `ShootingDaySource::AiExtracted
                            // .confidence`; `None` stays honest.
                            confidence: *score,
                        },
                    )
                    .await?;
                // Rows of one day group run CONCURRENTLY with a row-local day
                // cache, so this counter counts the append and nothing else: a
                // sibling row that recovered the day (or this row recovering a
                // crashed attempt's append) did not create it (issue #1061).
                if day.creation.appended() {
                    outcome.created_days += 1;
                }
                resolved_days.insert(day_key, day);
                day
            };
            // Pre-allocated in plan order by `run_script_apply`; a planned
            // row without one is a caller bug, surfaced instead of guessed.
            let planned_order = planned_order.clone().ok_or_else(|| {
                DomainError::validation(
                    "a scheduled row reached the day link without a planned order",
                )
            })?;
            let scheduled = self
                .schedule_row_on_day(
                    actor.clone(),
                    RowDayLink {
                        preview_id,
                        project_id,
                        scene_id: scene.aggregate_id,
                        day: day.id,
                        scene_version: &mut scene_version,
                        planned_order,
                    },
                )
                .await?;
            if scheduled {
                outcome.planned_scene_shoots += 1;
            }
        }
        // The row is done. Its counters are aggregated — and the progress
        // frame published — by the caller once this row's future resolves
        // (see `run_script_apply`).
        outcome.row_elapsed = row_started.elapsed();
        Ok(outcome)
    }

    /// Fill in the decisions the reviewer did not send because their rows are
    /// already applied.
    ///
    /// A retried apply legitimately carries no decisions at all: every row it
    /// completed is resolved by its confirmed mapping, which the dispatch below
    /// short-circuits on. The planner still needs a decision per row to plan that
    /// row's figures and costumes — the ones a first attempt may have crashed
    /// before reaching — so each already-mapped row gets a decision pointing at
    /// its own aggregate. It is never dispatched (a confirmed scene mapping is a
    /// no-op), and its costume rows default to accepted, which is the documented
    /// default for a row the reviewer did not touch.
    async fn resolved_decisions(
        &self,
        preview_id: AiImportJobId,
        preview: &ScriptContext,
        decisions: &[ApplyMapping],
    ) -> Result<Vec<ApplyMapping>, DomainError> {
        // Read the idempotency projection (non-audit): this is what lets a
        // retried apply skip the rows it already finished. Derived audit context
        // (`project_id`, `season_id`) comes from the API-edge request, never here.
        let confirmed: HashMap<String, AiImportMapping> = self
            .mappings
            .list_by_preview(preview_id) // ast-grep-ignore: cqrs-boundary
            .await?
            .into_iter()
            .filter(|mapping| {
                !mapping.is_reserved() && mapping.aggregate_kind == mapping_kind::SCENE
            })
            .map(|mapping| (mapping.draft_ref.clone(), mapping))
            .collect();
        let mut resolved: Vec<ApplyMapping> = decisions.to_vec();
        for (index, draft) in preview.scenes.iter().enumerate() {
            let reference = draft_row_ref(draft, index);
            if resolved
                .iter()
                .any(|decision| decision.draft_ref == reference)
            {
                continue;
            }
            if let Some(mapping) = confirmed.get(&reference) {
                resolved.push(ApplyMapping {
                    draft_ref: reference,
                    decision: ApplyMappingDecision::Update {
                        aggregate_id: mapping.aggregate_id,
                        version: mapping.aggregate_version,
                    },
                    outfit_decisions: Vec::new(),
                });
            }
        }
        Ok(resolved)
    }

    /// Apply one draft row's scene, returning the aggregate it now points at.
    ///
    /// A confirmed mapping is a no-op: the row's figures and costumes are still
    /// driven below, so a crash between the scene create and a costume create is
    /// finished by the retry instead of losing the costume.
    async fn apply_scene_row(
        &self,
        actor: UserId,
        preview_id: AiImportJobId,
        episode_id: EpisodeId,
        project_id: Option<ProjectId>,
        row: &SceneApplyPlan,
    ) -> Result<(UuidVersion, AppliedRowState), DomainError> {
        let draft_ref = row.draft_ref.clone();
        let stored = self
            .mappings
            .find(preview_id, &draft_ref, mapping_kind::SCENE, PRIMARY_ORDINAL) // ast-grep-ignore: cqrs-boundary
            .await?;
        // A confirmed mapping means this row already applied: a retry — or a
        // concurrent duplicate that confirmed first — is a no-op returning the
        // stored id/version instead of re-dispatching (issue #338).
        // Re-dispatching an `Update` here would also fail in production:
        // identical details are rejected as unchanged.
        if let Some(confirmed) = stored.as_ref().filter(|mapping| !mapping.is_reserved()) {
            return Ok((
                UuidVersion {
                    aggregate_id: confirmed.aggregate_id,
                    version: confirmed.aggregate_version,
                },
                // The row sits where an EARLIER attempt put it — this request's
                // episode target need not be that place (issue #763).
                AppliedRowState::AlreadyApplied,
            ));
        }
        // A reservation means a previous attempt already claimed an aggregate id
        // for this draft. The reservation wins over the client-supplied decision:
        // the reserved stream may already hold our append (crash after create,
        // before confirm), so switching targets would orphan it. Reusing the
        // reserved id also converges concurrent duplicates onto one stream, whose
        // `ExpectedVersion::Empty` guard turns the loser into a `recover_version`
        // success — mirroring the schedule apply path.
        let details = planned_details(&row.scene);
        let reserved_id = stored
            .filter(breakdown_core::ai::AiImportMapping::is_reserved)
            .map(|mapping| mapping.aggregate_id);
        let mut appended = true;
        let (aggregate_id, version) = if let Some(candidate_id) = reserved_id {
            let (id, version, appended_now) = self
                .create_scene_reserved(
                    actor,
                    ReservedSceneDraft {
                        preview_id,
                        draft_ref,
                        candidate_id,
                        episode_id,
                        project_id,
                        details,
                    },
                )
                .await?;
            appended = appended_now;
            (id, version)
        } else {
            match &row.scene {
                SceneApplyCommand::Create(_) => {
                    let (id, version, appended_now) = self
                        .create_scene_reserved(
                            actor,
                            ReservedSceneDraft {
                                preview_id,
                                draft_ref: draft_ref.clone(),
                                // Derived, never the planner's fresh id: an apply id
                                // must be re-derivable after a crash so the
                                // aggregate's `ExpectedVersion::Empty` guard rejects
                                // the duplicate instead of creating a second scene
                                // (issue #182). The planner's id is not used.
                                candidate_id: derive_id(
                                    preview_id,
                                    &draft_ref,
                                    mapping_kind::SCENE,
                                    PRIMARY_ORDINAL,
                                ),
                                episode_id,
                                project_id,
                                details,
                            },
                        )
                        .await?;
                    appended = appended_now;
                    (id, version)
                }
                SceneApplyCommand::Update(command) => {
                    let command = command.clone();
                    let new_version = self
                        .scene_commands
                        .update_details(actor, command.clone())
                        .await?;
                    self.mappings
                        .insert(AiImportMapping {
                            preview_id,
                            draft_ref,
                            aggregate_kind: mapping_kind::SCENE.to_owned(),
                            ordinal: PRIMARY_ORDINAL,
                            aggregate_id: command.id,
                            aggregate_version: new_version,
                        })
                        .await?;
                    (command.id, new_version)
                }
            }
        };
        Ok((
            UuidVersion {
                aggregate_id,
                version,
            },
            if appended {
                AppliedRowState::AppliedNow
            } else {
                // The reserved stream already held our append: another attempt
                // (a crash retry, or the winner of a concurrent duplicate race)
                // created this scene, and it may live in a different episode than
                // this request names. Count nothing.
                AppliedRowState::AlreadyApplied
            },
        ))
    }

    /// Resolve the figure one draft row names to an aggregate id, creating it on
    /// first sight. Returns whether this call appended a `CharacterCreated`.
    ///
    /// The lookup key is the figure's *identity* rather than the draft row that
    /// mentioned it, so the same name across a whole preview becomes one
    /// Character — which is what makes its costumes continuous across scenes.
    async fn resolve_figure(
        &self,
        actor: UserId,
        preview_id: AiImportJobId,
        season_id: SeasonId,
        project_id: Option<ProjectId>,
        character: &CharacterApplyPlan,
        figures: &mut HashMap<String, Figure>,
    ) -> Result<bool, DomainError> {
        let key = character_mapping_ref(&character.identity);
        if figures.contains_key(&key) {
            return Ok(false);
        }
        let stored = self
            .mappings
            .find(preview_id, &key, mapping_kind::CHARACTER, PRIMARY_ORDINAL) // ast-grep-ignore: cqrs-boundary
            .await?;
        if let Some(confirmed) = stored.as_ref().filter(|mapping| !mapping.is_reserved()) {
            figures.insert(
                key,
                Figure::Resolved(UuidVersion {
                    aggregate_id: confirmed.aggregate_id,
                    version: confirmed.aggregate_version,
                }),
            );
            return Ok(false);
        }
        let row = match stored {
            // A reservation from a crashed attempt: re-drive onto that id.
            Some(reserved) => reserved,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        key.clone(),
                        mapping_kind::CHARACTER.to_owned(),
                        PRIMARY_ORDINAL,
                        derive_id(preview_id, &key, mapping_kind::CHARACTER, PRIMARY_ORDINAL),
                    ))
                    .await?
            }
        };
        let attempt = self
            .character_commands
            .create(
                actor,
                CreateCharacter {
                    id: row.aggregate_id,
                    season_id,
                    project_id,
                    // Verbatim: the script's own wording is the figure's name.
                    // `character_identity` is a matching key, never a value.
                    name: character.name.clone(),
                    // The extracted role type (issue #677): the
                    // classification the extraction read from the
                    // document's cast sections. The serde default keeps
                    // this MainCast when the document does not say
                    // otherwise — a grounded default, never an invented
                    // guess; the reviewer corrects it in the Cast screen
                    // (issue #678) when the classification was wrong.
                    category: character.category,
                },
            )
            .await;
        let outcome = match created_now(attempt) {
            Ok(outcome) => outcome,
            Err(error) => {
                if is_infra_outage(&error) {
                    return Err(error);
                }
                tracing::warn!(
                    name = %character.name,
                    error = %error,
                    "AI apply could not create a figure; its costumes are reported unapplied"
                );
                figures.insert(key, Figure::Unavailable(error.to_string()));
                return Ok(false);
            }
        };
        self.confirm(&row, outcome.version).await?;
        figures.insert(
            key,
            Figure::Resolved(UuidVersion {
                aggregate_id: row.aggregate_id,
                version: outcome.version,
            }),
        );
        Ok(outcome.appended)
    }

    /// Drive one outfit's constituent pieces into the season fundus:
    /// `CreatePiece` → optional `SetPieceCategory` → optional
    /// `UpdatePieceNotes`, confirming the mapping row after every step.
    ///
    /// Pieces are separate aggregates with their own streams, so each gets its
    /// own `piece` mapping row (addressed by the row's `draft_ref` and the
    /// ROW-FLAT piece position). `Err` is reserved for an unavailable
    /// dependency, which must fail the whole apply; a step the domain refused
    /// is reported as [`ChainStep::Refused`] so the other outfits still apply.
    async fn apply_outfit_pieces(
        &self,
        actor: UserId,
        dispatch: OutfitPieceDispatch<'_>,
    ) -> Result<ChainStep<PieceChainOutcome>, DomainError> {
        let OutfitPieceDispatch {
            preview_id,
            season_id,
            project_id,
            row,
            outfit,
        } = dispatch;
        let mut created = 0;
        let mut piece_ids = Vec::with_capacity(outfit.pieces.len());
        for piece in &outfit.pieces {
            match self
                .apply_piece(
                    actor.clone(),
                    PieceDispatch {
                        preview_id,
                        season_id,
                        project_id,
                        row,
                        piece,
                    },
                )
                .await?
            {
                ChainStep::Done((piece_id, appended)) => {
                    if appended {
                        created += 1;
                    }
                    piece_ids.push(piece_id);
                }
                ChainStep::Refused(reason, detail) => {
                    return Ok(ChainStep::Refused(reason, detail));
                }
            }
        }
        Ok(ChainStep::Done(PieceChainOutcome { created, piece_ids }))
    }

    /// Drive one `Piece` through its version chain
    /// (`CreatePiece` → optional `SetPieceCategory` → optional
    /// `UpdatePieceNotes`), confirming the mapping row after every step.
    ///
    /// Returns the piece id and whether this call created it.
    async fn apply_piece(
        &self,
        actor: UserId,
        dispatch: PieceDispatch<'_>,
    ) -> Result<ChainStep<(Uuid, bool)>, DomainError> {
        let PieceDispatch {
            preview_id,
            season_id,
            project_id,
            row,
            piece,
        } = dispatch;
        let ordinal = ordinal_of(piece.ordinal)?;
        let phases = PiecePhases {
            has_category: piece.category_id.is_some(),
        };
        let stored = self
            .mappings
            .find(preview_id, &row.draft_ref, mapping_kind::PIECE, ordinal) // ast-grep-ignore: cqrs-boundary
            .await?;
        let mapping = match stored {
            Some(row) => row,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        row.draft_ref.clone(),
                        mapping_kind::PIECE.to_owned(),
                        ordinal,
                        derive_id(preview_id, &row.draft_ref, mapping_kind::PIECE, ordinal),
                    ))
                    .await?
            }
        };
        let id = mapping.aggregate_id;
        let mut version = mapping.aggregate_version;
        let mut created = false;

        if version < PiecePhases::CREATED {
            let attempt = PieceCommands::create(
                &*self.wardrobe_commands,
                actor.clone(),
                CreatePiece {
                    id,
                    name: piece_name(piece),
                    // The category is set in its own step so a crashed apply
                    // converges on the same stream: `CreatePiece` seeds the
                    // repertoire, `SetPieceCategory` classifies.
                    category_id: None,
                    season_id: Some(season_id),
                    project_id,
                },
            )
            .await;
            let outcome = match created_now(attempt) {
                Ok(outcome) => outcome,
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::PieceRejected,
                        error.to_string(),
                    ));
                }
            };
            version = outcome.version;
            created = outcome.appended;
            self.confirm(&mapping, version).await?;
        }

        if let Some(category_id) = piece.category_id
            && version < PiecePhases::CATEGORIZED
        {
            let attempt = PieceCommands::set_category(
                &*self.wardrobe_commands,
                actor.clone(),
                SetPieceCategory {
                    id,
                    category_id: Some(category_id),
                    project_id,
                    version,
                },
            )
            .await;
            match attempt {
                Ok(next) => {
                    version = next;
                    self.confirm(&mapping, version).await?;
                }
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    // A category is metadata, not the garment: the piece
                    // exists and the look can still be assembled, so the
                    // refusal is logged and the chain continues.
                    tracing::warn!(
                        piece = %id,
                        error = %error,
                        "AI apply could not set the category of a piece"
                    );
                    version = recover_version(Err(error)).unwrap_or(version);
                }
            }
        }

        if let Some(notes) = piece.notes.as_deref()
            && version < phases.notes_version()
        {
            let attempt = PieceCommands::update_notes(
                &*self.wardrobe_commands,
                actor.clone(),
                UpdatePieceNotes {
                    id,
                    notes: notes.to_owned(),
                    project_id,
                    version,
                },
            )
            .await;
            version = match recover_version(attempt) {
                Ok(version) => version,
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::NotesRejected,
                        error.to_string(),
                    ));
                }
            };
            self.confirm(&mapping, version).await?;
        }

        Ok(ChainStep::Done((id, created)))
    }

    /// Drive one `Outfit` through `CreateOutfit` (with its pieces) plus optional
    /// `UpdateOutfitNotes`, confirming the mapping row after every step.
    ///
    /// The archived-season precondition (CR-002/D2, issue #533) is checked here
    /// because the domain refuses the create: resolving it as a dispatch
    /// precondition keeps the reviewer's report honest instead of surfacing it as
    /// an aggregate validation error.
    async fn apply_outfit(
        &self,
        actor: UserId,
        dispatch: OutfitDispatch<'_>,
    ) -> Result<ChainStep<OutfitChainOutcome>, DomainError> {
        let OutfitDispatch {
            preview_id,
            season_id,
            project_id,
            row,
            outfit,
            character_id,
            piece_ids,
            season_archived,
        } = dispatch;
        let ordinal = ordinal_of(outfit.ordinal)?;
        // A selected gap row carries its own kind: its ordinal is the figure's
        // draft position, so sharing the extracted rows' namespace could collide.
        let kind = if outfit.from_continuity_selection {
            mapping_kind::OUTFIT_CONTINUITY
        } else {
            mapping_kind::OUTFIT
        };
        let stored = self
            .mappings
            .find(preview_id, &row.draft_ref, kind, ordinal) // ast-grep-ignore: cqrs-boundary
            .await?;
        let mapping = match stored {
            Some(row) => row,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        row.draft_ref.clone(),
                        kind.to_owned(),
                        ordinal,
                        derive_id(preview_id, &row.draft_ref, kind, ordinal),
                    ))
                    .await?
            }
        };
        let id = mapping.aggregate_id;
        let mut version = mapping.aggregate_version;
        let mut created = false;
        // Whether the notes phase is still owed, judged from the mapping BEFORE
        // the recovery loop below can push the stream past `OUTFIT_NOTED` by
        // re-adding missing pieces. Reading the live `version` after the loop
        // would conclude "notes already written" and drop them silently.
        let notes_pending = version < OUTFIT_NOTED;

        if version < OUTFIT_CREATED {
            // `get_or_try_init` makes the read initialize-exactly-once even when
            // several rows reach their first outfit at the same time; an outage
            // is returned (never cached) so the run aborts as before.
            let archived = *season_archived
                .get_or_try_init(|| async {
                    // CR-002/D2: non-audit dispatch precondition (refuse outfit
                    // creation on an archived season; `project_id` comes from
                    // the API edge request, AGENTS.md §1).
                    match self
                        .season_repo
                        .find_by_id(season_id.0) // ast-grep-ignore: cqrs-boundary
                        .await
                    {
                        Ok(season) => Ok(Some(season.archived)),
                        Err(error) if is_infra_outage(&error) => Err(error),
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                season = %season_id.0,
                                "AI apply could not resolve the target season; every outfit step will be refused",
                            );
                            Ok(None)
                        }
                    }
                })
                .await?;
            match archived {
                Some(true) => {
                    tracing::info!(
                        season = %season_id.0,
                        "AI apply refused the outfit step: the target season is archived"
                    );
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::BindingRejected,
                        DomainError::conflict("target season is archived").to_string(),
                    ));
                }
                Some(false) => {}
                None => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::BindingRejected,
                        DomainError::conflict("target season could not be resolved").to_string(),
                    ));
                }
            }
            let attempt = OutfitCommands::create(
                &*self.wardrobe_commands,
                actor.clone(),
                CreateOutfit {
                    id,
                    character_id,
                    name: outfit_name(outfit),
                    piece_ids: piece_ids.clone(),
                    project_id,
                },
            )
            .await;
            match attempt {
                Ok((_, next)) => {
                    version = next;
                    created = true;
                }
                // A crash between the create and its confirm — or a retry that
                // lost its mapping write — lands here: the stream exists, so
                // re-add any piece it is missing instead of creating it again.
                Err(DomainError::VersionConflict { current, .. })
                    if current != AggregateVersion(0) =>
                {
                    tracing::info!(
                        current = current.0,
                        "recovered an AI apply outfit from its own reserved stream"
                    );
                    // Each successful `AddPieceToOutfit` appends an event and
                    // advances the stream, so the NEXT call must use the version
                    // the previous one reached — dispatching them all at
                    // `current` made every call after the first a version
                    // conflict that was logged and swallowed: those pieces were
                    // never added, and the mapping then confirmed a stale version
                    // that also lost the notes below.
                    let mut reached = current;
                    for piece_id in &piece_ids {
                        let added = OutfitCommands::add_piece(
                            &*self.wardrobe_commands,
                            actor.clone(),
                            AddPieceToOutfit {
                                id,
                                piece_id: *piece_id,
                                project_id,
                                version: reached,
                            },
                        )
                        .await;
                        match recover_version(added) {
                            // An already-contained piece is a state-based no-op
                            // at the aggregate (`Ok(vec![])`), so it also lands
                            // here; `max` keeps the reached version exact.
                            Ok(next) => reached = reached.max(next),
                            Err(error) if is_infra_outage(&error) => return Err(error),
                            // A genuine refusal is reported, never silent.
                            Err(error) => {
                                tracing::warn!(
                                    outfit = %id,
                                    error = %error,
                                    "AI apply could not add a recovered piece to the outfit"
                                );
                            }
                        }
                    }
                    version = reached;
                }
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::CreateRejected,
                        error.to_string(),
                    ));
                }
            }
            self.confirm(&mapping, version).await?;
        }

        if let Some(notes) = outfit.notes.as_deref()
            && notes_pending
        {
            let attempt = OutfitCommands::update_notes(
                &*self.wardrobe_commands,
                actor.clone(),
                UpdateOutfitNotes {
                    id,
                    notes: notes.to_owned(),
                    project_id,
                    version,
                },
            )
            .await;
            version = match recover_version(attempt) {
                Ok(version) => version,
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::NotesRejected,
                        error.to_string(),
                    ));
                }
            };
            self.confirm(&mapping, version).await?;
        }

        Ok(ChainStep::Done(OutfitChainOutcome {
            created,
            outfit_id: id,
        }))
    }

    /// Assign one figure of the row to the row's scene (issue #546 §5.8),
    /// advancing the shared scene-stream version.
    ///
    /// Recovery, not failure: a `CharacterAlreadyAssigned` conflict means an
    /// earlier attempt — or an earlier row naming the same figure — assigned
    /// it already; the goal state holds and no event is appended. A stale
    /// expected version folds into the version the stream reached via
    /// [`recover_version`]: for a create-row the scene id came from this
    /// apply's reservation, so the conflict proves our own earlier append.
    /// For an update-row the fold may ride a concurrent manual edit; the beat
    /// dispatch below still verifies every command against the aggregate, so
    /// the fold can never invent a beat — it can only proceed at the stream's
    /// real version or be refused per costume as `BeatRejected`.
    /// Assign one figure to one scene, reporting the reached version AND whether
    /// this call appended (`false` when the figure was already there — the
    /// idempotent repeat the projector/retry path produces).
    async fn assign_figure_to_scene(
        &self,
        actor: UserId,
        project_id: Option<ProjectId>,
        scene_id: Uuid,
        character_id: Uuid,
        version: AggregateVersion,
    ) -> Result<(AggregateVersion, bool), DomainError> {
        let attempt = self
            .scene_commands
            .assign_character(
                actor,
                AssignCharacter {
                    id: scene_id,
                    character_id,
                    project_id,
                    version,
                },
            )
            .await;
        // Appended iff the scene stream ADVANCED: `AssignCharacter` is state
        // idempotent, so an already-assigned figure returns its current version
        // without emitting an event, and counting that as a write would inflate the
        // counter on every replay (the read-back would then wait for links that are
        // never coming).
        match attempt {
            Ok(reached) => Ok((reached, reached > version)),
            Err(DomainError::Conflict { code, .. })
                if *code == SCENE_CHARACTER_ALREADY_ASSIGNED =>
            {
                Ok((version, false))
            }
            // A concurrent writer moved the stream: the reached version is
            // recoverable, but whether THIS call appended is undecidable, and a
            // counter must not guess (issue #404 doctrine: never claim a write on an
            // unknown append state).
            Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
                tracing::info!(
                    current = current.0,
                    "recovered AI apply scene version from a concurrent assignment"
                );
                Ok((current, false))
            }
            Err(error) => Err(error),
        }
    }

    /// Add one costume beat for a fully applied costume (issue #546 §5.8),
    /// running the mapping-row phase protocol of [`CostumePhases`] against
    /// the SCENE stream.
    ///
    /// The `scene_outfit_beat` row is addressed by the figure's mapping
    /// reference plus the outfit's per-figure position and carries the
    /// SCENE aggregate id. **Shared-stream collision:** the row's `scene`
    /// mapping row and every `scene_costume_beat` row of the same draft hold
    /// versions of the same scene stream — never read one of them alone;
    /// recover the stream version as the max across all of the row's rows
    /// (`apply_script` does) and rely on confirms being only-moves-forward.
    async fn apply_outfit_beat(
        &self,
        dispatch: BeatDispatch<'_>,
    ) -> Result<BeatAttempt, DomainError> {
        let BeatDispatch {
            actor,
            preview_id,
            project_id,
            scene_id,
            character_id,
            beat,
            outfit_id,
            scene_version,
        } = dispatch;
        let ordinal = ordinal_of(beat.ordinal)?;
        // `BeatAddress` already carries the final mapping key, so the recovery
        // loop and this dispatch can never disagree on it.
        let lane_ref = beat.draft_ref.as_ref();
        let stored = self
            .mappings
            .find(preview_id, lane_ref, beat.kind, ordinal) // ast-grep-ignore: cqrs-boundary
            .await?;
        let mapping = match stored {
            Some(row) => row,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        lane_ref.to_owned(),
                        beat.kind.to_owned(),
                        ordinal,
                        // The beat row pins the SCENE id — the aggregate it
                        // mutates — not a derived id: the scene already exists
                        // by the time a beat is dispatched.
                        scene_id,
                    ))
                    .await?
            }
        };
        // A confirmed row means the beat already exists: re-applying the
        // preview adds no second beat (idempotency over the mapping rows).
        if !mapping.is_reserved() {
            *scene_version = (*scene_version).max(mapping.aggregate_version);
            return Ok(BeatAttempt::Settled);
        }
        let beat = |version: AggregateVersion| {
            AddOutfitBeat {
                id: scene_id,
                character_id,
                outfit_id,
                // The extracted wording lives on the outfit's notes; a beat
                // note is a crew cue the extraction does not produce.
                note: None,
                project_id,
                version,
            }
        };
        let mut version = *scene_version;
        let attempt = self
            .scene_commands
            .add_outfit_beat(actor.clone(), beat(version))
            .await;
        match attempt {
            Ok(next) => {
                *scene_version = next;
                self.confirm(&mapping, next).await?;
                return Ok(BeatAttempt::Appended);
            }
            Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
                // A crash between the beat append and its confirm — or a
                // concurrent writer — moved the stream. Re-dispatch ONCE at
                // the reached version below; the aggregate's guards then
                // decide (identical-last settles, append lands, refusal
                // reports), so a foreign move can never settle an absent
                // beat silently.
                tracing::info!(
                    current = current.0,
                    "recovered an AI apply scene beat from a moved scene stream"
                );
                version = current;
            }
            // The identical-last guard is the only `scene.validation`
            // refusal `AddOutfitBeat` can produce (pinned in
            // `add_costume_beat_refuses_identical_last_as_the_only_validation_error`):
            // the beat already exists as the character's last beat at
            // exactly this version — settle the row, append nothing.
            Err(DomainError::Validation { code, .. }) if *code == SCENE_VALIDATION => {
                *scene_version = (*scene_version).max(version);
                self.confirm(&mapping, version).await?;
                return Ok(BeatAttempt::Settled);
            }
            Err(error) if is_infra_outage(&error) => return Err(error),
            Err(error) => return Ok(BeatAttempt::Refused(error)),
        }
        let attempt = self
            .scene_commands
            .add_outfit_beat(actor, beat(version))
            .await;
        match attempt {
            Ok(next) => {
                *scene_version = next;
                self.confirm(&mapping, next).await?;
                Ok(BeatAttempt::Appended)
            }
            Err(DomainError::Validation { code, .. }) if *code == SCENE_VALIDATION => {
                *scene_version = (*scene_version).max(version);
                self.confirm(&mapping, version).await?;
                Ok(BeatAttempt::Settled)
            }
            Err(error) if is_infra_outage(&error) => Err(error),
            Err(error) => Ok(BeatAttempt::Refused(error)),
        }
    }

    /// Advance a mapping row to the version the aggregate just reached. The
    /// repository only moves forward, so a late duplicate can never roll a
    /// confirmed phase back onto a reservation.
    async fn confirm(
        &self,
        mapping: &AiImportMapping,
        version: AggregateVersion,
    ) -> Result<(), DomainError> {
        self.mappings
            .insert(AiImportMapping {
                preview_id: mapping.preview_id,
                draft_ref: mapping.draft_ref.clone(),
                aggregate_kind: mapping.aggregate_kind.clone(),
                ordinal: mapping.ordinal,
                aggregate_id: mapping.aggregate_id,
                aggregate_version: version,
            })
            .await
    }

    /// Reserve the aggregate id for `(preview_id, episode_ref, 'episode', 0)`
    /// and create the episode one draft episode group maps to (issue #581,
    /// mirroring [`Self::create_scene_reserved`]).
    ///
    /// The mapping row is keyed by the GROUP ref, not a draft row ref, so
    /// every row of the group converges on ONE episode. A reservation means a
    /// previous attempt already claimed the aggregate id: the reservation
    /// wins, the create is re-driven through `created_now` (our own earlier
    /// append), and the confirm finishes the interrupted attempt. Returns the
    /// episode id and whether THIS call appended the `EpisodeCreated` (not
    /// counted again on a retry).
    async fn create_episode_reserved(
        &self,
        actor: UserId,
        draft: ReservedEpisodeDraft,
    ) -> Result<(EpisodeId, bool), DomainError> {
        let ReservedEpisodeDraft {
            preview_id,
            episode_ref,
            block_id,
            project_id,
            number,
            name,
        } = draft;
        let stored = self
            .mappings
            .find(
                preview_id,
                &episode_ref,
                mapping_kind::EPISODE,
                PRIMARY_ORDINAL,
            )
            .await?;
        let candidate_id = match stored {
            Some(mapping) => mapping.aggregate_id,
            None => {
                // Derived, never generated fresh: the id must be re-derivable
                // after a crash so a retry converges on the same stream
                // (issue #182, mirroring the scene reservation).
                derive_id(
                    preview_id,
                    &episode_ref,
                    mapping_kind::EPISODE,
                    PRIMARY_ORDINAL,
                )
            }
        };
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                preview_id,
                episode_ref,
                mapping_kind::EPISODE.to_owned(),
                PRIMARY_ORDINAL,
                candidate_id,
            ))
            .await?;
        let id = reservation.aggregate_id;
        let outcome = created_now(
            self.episode_commands
                .create(
                    actor,
                    CreateEpisode {
                        id,
                        block_id,
                        project_id,
                        number,
                        name,
                    },
                )
                .await,
        )?;
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: id,
                aggregate_version: outcome.version,
            })
            .await?;
        Ok((EpisodeId::from_uuid(id), outcome.appended))
    }

    /// Reserve `candidate_id` for `(preview_id, draft_ref, 'scene', 0)` *before*
    /// dispatching `CreateScene`, then confirm the mapping — mirroring the
    /// schedule apply path (issue #338).
    ///
    /// The reservation is insert-if-absent: concurrent duplicates (or a retry
    /// after a crashed confirm) converge on the winning row's id, and the
    /// command runs against that id. A `VersionConflict` on the reserved
    /// stream proves our own earlier append, so `recover_version` treats it
    /// as success instead of duplicating the scene.
    /// Create the scene under its reserved id, reporting whether THIS call
    /// appended the `SceneCreated` event.
    ///
    /// `false` means the reserved stream already held our append — a crash
    /// retry, or a concurrent duplicate that won the `ExpectedVersion::Empty`
    /// race and was recovered through `created_now` (issue #763 review). The
    /// applied-episode summary must not count such a row again: the scene sits
    /// where the winning attempt put it, which is not necessarily this request's
    /// episode target.
    async fn create_scene_reserved(
        &self,
        actor: UserId,
        draft: ReservedSceneDraft,
    ) -> Result<(Uuid, AggregateVersion, bool), DomainError> {
        let ReservedSceneDraft {
            preview_id,
            draft_ref,
            candidate_id,
            episode_id,
            project_id,
            details,
        } = draft;
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                preview_id,
                draft_ref,
                mapping_kind::SCENE.to_owned(),
                PRIMARY_ORDINAL,
                candidate_id,
            ))
            .await?;
        let id = reservation.aggregate_id;
        let outcome = created_now(
            self.scene_commands
                .create(
                    actor,
                    CreateScene {
                        id,
                        episode_id,
                        project_id,
                        details,
                        // AI-provenance for the script import (issue #517):
                        // the document id is the import job id, the draft_ref
                        // the external_ref. Confidence is `None` — the preview
                        // pipeline carries no model confidence, so we record no
                        // invented value.
                        source: SceneSource::AiExtracted {
                            document_id: preview_id.as_uuid(),
                            external_ref: Some(reservation.draft_ref.clone()),
                            confidence: None,
                        },
                    },
                )
                .await,
        )?;
        let version = outcome.version;
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: id,
                aggregate_version: version,
            })
            .await?;
        Ok((id, version, outcome.appended))
    }

    /// The schedule-apply machinery driving one row's day resolution and
    /// scene link (issue #706) — the same reservation protocol the schedule
    /// path runs, built from this worker's own ports.
    fn day_linker(&self) -> ScheduleApplyWorker<C, SD, SS, M> {
        ScheduleApplyWorker {
            scene_commands: Arc::clone(&self.scene_commands),
            shooting_day_commands: Arc::clone(&self.shooting_day_commands),
            scene_shoot_commands: Arc::clone(&self.scene_shoot_commands),
            mappings: Arc::clone(&self.mappings),
        }
    }

    /// Link one applied scene row to its accepted day group's shooting day
    /// (issue #706): dispatch `ScheduleSceneOnShootingDay` with the same
    /// recover-once pattern the costume beats run, then plan the `scene_shoot`
    /// pair through the schedule path's reservation protocol (reserve →
    /// command → confirm). Returns whether this call planned a pair.
    ///
    /// Only a *confirmed* pair mapping ends the work (mirrors the schedule
    /// path): a reservation means a previous attempt died between the command
    /// and the confirm, so the row must be re-driven onto the reserved id.
    async fn schedule_row_on_day(
        &self,
        actor: UserId,
        link: RowDayLink<'_>,
    ) -> Result<bool, DomainError> {
        let RowDayLink {
            preview_id,
            project_id,
            scene_id,
            day,
            scene_version,
            planned_order,
        } = link;
        let day_linker = self.day_linker();
        let pair_key = format!("scene-shoot:{}:{}", scene_id, day.0);
        // `planned_order` arrives pre-allocated in PLAN order (issue #706): the
        // allocation must be independent of dispatch order and reproducible on a
        // retry, so it can no longer be derived from a counter advanced here.
        // It is consumed by the confirmed-pair early return below exactly like
        // before — every planned row owns one order on every attempt.
        // Read the idempotency projection (non-audit): the spec requires the
        // mapping lookup so a retried apply re-drives an unfinished pair
        // instead of planning a second scene shoot. Not audit-context
        // resolution — project_id comes from the request. (Suppression
        // directive on the find line below.)
        if self
            .mappings
            .find(
                preview_id,
                &pair_key,
                mapping_kind::SCENE_SHOOT,
                PRIMARY_ORDINAL,
            ) // ast-grep-ignore: cqrs-boundary
            .await?
            .is_some_and(|mapping| !mapping.is_reserved())
        {
            return Ok(false);
        }

        // Step 1 (reserve): make the SceneShootId durable before the command
        // so a crash between append and confirm retries onto the same
        // aggregate. The id is derived deterministically from (preview_id,
        // pair_key) so a retry re-derives the SAME id (issue #182).
        let scene_shoot_id = SceneShootId::from_uuid(derive_id(
            preview_id,
            &pair_key,
            mapping_kind::SCENE_SHOOT,
            PRIMARY_ORDINAL,
        ));
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                preview_id,
                pair_key,
                mapping_kind::SCENE_SHOOT.to_owned(),
                PRIMARY_ORDINAL,
                scene_shoot_id.0,
            ))
            .await?;
        let scene_shoot_id = SceneShootId::from_uuid(reservation.aggregate_id);

        // Step 2a (scene link): state-idempotent; a stale version — a crash
        // between the link append and the pair confirm — recovers once at the
        // reached version (same pattern as the costume beats above).
        let mut version = *scene_version;
        version = match day_linker
            .schedule_scene(actor.clone(), scene_id, day, project_id, version)
            .await
        {
            Ok(next) => next,
            Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
                tracing::info!(
                    current = current.0,
                    "recovered an AI apply scene-day link from a moved scene stream"
                );
                current
            }
            Err(error) => return Err(error),
        };
        *scene_version = (*scene_version).max(version);

        // Step 2b (scene_shoot pair): dispatch onto the reserved stream — a
        // retry re-drives it, the adapter's ExpectedVersion::Empty then
        // reports the current version (recovery). The planned order was
        // allocated above, before the confirmed-pair early return.

        // Step 2c (command): a retry re-dispatches onto the reserved stream,
        // which already carries the SceneShootPlanned event — the adapter's
        // ExpectedVersion::Empty then reports the current version (recovery).
        let version = recover_version(
            self.scene_shoot_commands
                .plan(
                    actor,
                    PlanSceneShoot {
                        id: scene_shoot_id,
                        scene_id,
                        shooting_day_id: day,
                        project_id,
                        planned_order,
                    },
                )
                .await
                .map(|(_, version)| version),
        )?;

        // Step 3 (confirm).
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: scene_shoot_id.0,
                aggregate_version: version,
            })
            .await?;
        Ok(true)
    }
}

/// Where one costume row's commands point. Bundled so `apply_costume` stays
/// under the `too_many_arguments` lint (an `#[allow]` would violate AGENTS.md §3,
/// cf. `ReservedSceneDraft`).
struct OutfitPieceDispatch<'a> {
    preview_id: AiImportJobId,
    /// Resolved by the API edge; the write side never looks a season up (CQRS
    /// boundary). A `Piece`'s repertoire is seeded from it.
    season_id: SeasonId,
    project_id: Option<ProjectId>,
    row: &'a SceneApplyPlan,
    outfit: &'a OutfitApplyPlan,
}

/// Where ONE piece's commands point. Bundled so `apply_piece` stays under the
/// `too_many_arguments` lint (an `#[allow]` would violate AGENTS.md §3).
struct PieceDispatch<'a> {
    preview_id: AiImportJobId,
    season_id: SeasonId,
    project_id: Option<ProjectId>,
    row: &'a SceneApplyPlan,
    piece: &'a PieceApplyPlan,
}

/// Where ONE outfit's commands point. Bundled for the same reason.
struct OutfitDispatch<'a> {
    preview_id: AiImportJobId,
    season_id: SeasonId,
    project_id: Option<ProjectId>,
    row: &'a SceneApplyPlan,
    outfit: &'a OutfitApplyPlan,
    /// The figure this row's outfit belongs to, created or resolved above.
    character_id: Uuid,
    /// The ids of the outfit's pieces, created in the step before.
    piece_ids: Vec<Uuid>,
    /// The archived verdict of the target season, resolved lazily ONCE on the
    /// first outfit create (`None` outer = not queried yet; `Some(None)` =
    /// permanent lookup failure, so every outfit step refuses).
    ///
    /// CR-002/D2 requires the outfit step to refuse an archived season; it used
    /// to re-read the same season row per outfit (one SQL round trip per look,
    /// hundreds per script). The read is now taken on the first outfit the run
    /// actually creates and then reused: the verdict can only go stale *within*
    /// one apply, and every other phase of the same run already works against
    /// the season it resolved then. A plan that creates no outfit never pays the
    /// read at all.
    season_archived: &'a tokio::sync::OnceCell<Option<bool>>,
}

/// The per-row day-link context of the script apply (issue #706). Bundled so
/// `ApplyWorker::schedule_row_on_day` stays under the `too_many_arguments`
/// lint (an `#[allow]` would violate AGENTS.md §3, cf. `ReservedSceneDraft`).
struct RowDayLink<'a> {
    preview_id: AiImportJobId,
    project_id: Option<ProjectId>,
    scene_id: Uuid,
    day: ShootingDayId,
    /// The row's running scene-stream version, advanced in place.
    scene_version: &'a mut AggregateVersion,
    /// The row's fallback planned order, allocated in PLAN order before any row
    /// was dispatched (issue #706). Never allocated here: with concurrent rows
    /// the arrival order is not the plan order, and a retry must reproduce the
    /// first attempt's allocation.
    planned_order: LexicalSortKey,
}

/// `true` when this row wears a look that CONTINUES another row's outfit.
///
/// Such a row may not run concurrently with the row that introduced the look: it
/// resolves that row's confirmed `outfit` mapping, and reading before the confirm
/// reports `ContinuityUnresolved` with no retry (design D3). The row loop in
/// [`ApplyWorker::run_script_apply`] uses this to give those rows their own phase.
fn row_needs_a_source_outfit(row: &SceneApplyPlan) -> bool {
    row.outfits
        .iter()
        .any(|outfit| outfit.continuation.is_some())
}

/// A costume row that did not become a `Costume`, shaped for the reviewer.
fn unapplied(
    row: &SceneApplyPlan,
    outfit: &OutfitApplyPlan,
    reason: UnappliedOutfitReason,
    detail: Option<String>,
) -> UnappliedOutfit {
    UnappliedOutfit {
        draft_ref: row.draft_ref.clone(),
        ordinal: outfit.ordinal,
        character_name: outfit.character_name.clone(),
        name: outfit.name.clone(),
        reason,
        detail,
    }
}

pub fn validate_chunk_count(chunk_count: usize, max_chunks: u32) -> Result<(), DomainError> {
    if chunk_count > max_chunks as usize {
        return Err(DomainError::validation(format!(
            "script contains {chunk_count} chunks, exceeding max_chunks_per_script {max_chunks}"
        )));
    }
    Ok(())
}

/// Park a claimed job on its provider's breaker (issue #871, D-A5).
///
/// Deliberately not `mark_failed`: a hold spends **no** retry, appends **no**
/// attempt row, and points `next_attempt_at` at the breaker's probe time. The
/// chunk loop calls this instead of the failure path whenever the breaker
/// refuses the next paid call — mid-run (the chunk boundary) or at the start of
/// an attempt.
///
/// `chunks_done` is the number of chunks this attempt already knows to be
/// stored (a resumed prefix, or the index of the chunk the breaker refused):
/// the `ProviderHold` carries it so the held job keeps its progress.
///
/// `evidence` is the bounded failure that parked the job (issue #942 W2). It is
/// persisted on the attempt history — one row per hold *series* — because a hold
/// that carried only a problem code left the operator with nothing to grep.
/// The already-billed usage an error carries (issue #970): a breaker
/// sentinel's orphaned usage, or a provider failure's billed-responses
/// payload. `None` for any other error.
fn orphaned_usage(error: &AnyhowError) -> Option<Vec<LlmCallUsage>> {
    let domain = error.downcast_ref::<DomainError>()?;
    let mut calls = super::provider_health::orphaned_usage(domain).unwrap_or_default();
    if let Some(billed) = domain.billed_usage() {
        calls.extend_from_slice(billed);
    }
    calls.retain(|call| *call != LlmCallUsage::default());
    (!calls.is_empty()).then_some(calls)
}

/// Attribute this attempt's billed requests to the pair that billed them
/// (issue #970, CodeRabbit review PR #967 round 14).
fn attributed(provider: LlmProvider, model: &str, calls: &[LlmCallUsage]) -> Vec<BilledCall> {
    calls
        .iter()
        .map(|usage| BilledCall {
            provider,
            model: model.to_owned(),
            usage: *usage,
        })
        .collect()
}

/// The billable calls of a failed attempt or a hold, attributed to the pair that
/// billed them — and `None` when there is nothing to record.
///
/// Two filters live here so [`record_attempt_usage`] can stay a plain
/// "write these and warn if that failed" seam (and under the
/// `too_many_arguments` lint): no usage carried at all means the request never
/// reached the provider, and a response that reported no usage metadata
/// contributes nothing to the accounting — appending an all-zero entry would
/// only grow the ledger. Deliberately NOT used where an append window has an
/// UNFILTERED sibling: a zero-usage response is still a billed call
/// (`append_zoning_usage` documents it), and two windows under one key must
/// write the same list — the key guard makes any difference permanent (issue
/// #1093, CodeRabbit review PR #1104).
fn attributed_billable(
    provider: LlmProvider,
    model: &str,
    calls: Option<Vec<LlmCallUsage>>,
) -> Option<Vec<BilledCall>> {
    let calls: Vec<LlmCallUsage> = calls?
        .into_iter()
        .filter(|call| *call != LlmCallUsage::default())
        .collect();
    (!calls.is_empty()).then(|| attributed(provider, model, &calls))
}

/// Append billed requests with a bounded retry and ONE stable key (issue #970,
/// CodeRabbit review PR #967 round 14).
///
/// A transient database error must not lose a paid request: the ledger is the
/// only record of it, and the next attempt cannot recover what was never
/// written. The key is created once and reused on every retry, so a commit whose
/// acknowledgement was lost cannot add the same requests twice (the storage-side
/// guard keys on it).
///
/// Issue #1093: the retry cannot survive an outage longer than itself, and the
/// ledger lives in the SAME PostgreSQL as the job row — so the final failure
/// parks the calls in `spool`, a durable store in a different service. That is
/// the one write path for every billed-request append site, which is why the
/// summary repair (#1081), the orphaned usage before a hold (#970) and the
/// zoning pass (#1013) need no special case. The error still propagates: a
/// worker that cannot write its ledger cannot do its other writes either, and
/// no caller's control flow depends on the spool.
async fn append_billed_calls_with_retry<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
    calls: &[BilledCall],
    key: Uuid,
) -> Result<(), DomainError> {
    if calls.is_empty() {
        return Ok(());
    }
    let mut last_error = None;
    for attempt in 0..=2 {
        match queue.append_billed_calls(id, worker_id, calls, key).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                tracing::warn!(
                    job_id = %id.as_uuid(),
                    attempt,
                    "billed-call ledger append failed; retrying with the same idempotency key"
                );
                last_error = Some(error);
            }
        }
    }
    let error = last_error.unwrap_or_else(|| {
        DomainError::service_unavailable("billed-call ledger append failed (test sentinel)")
    });
    // Issue #1093: park the usage outside PostgreSQL under the SAME key, so the
    // next attempt of this job drains it into the ledger exactly once. A spool
    // write that fails too is logged with both errors — that is the honest last
    // resort, and it is the only case in which the accounting is really lost.
    let spooled = SpooledUsage {
        key,
        calls: calls.to_vec(),
    };
    match spool.spool(id, spooled).await {
        Ok(()) => tracing::warn!(
            job_id = %id.as_uuid(),
            calls = calls.len(),
            %error,
            "billed-call ledger append failed after retries; parked the usage in the durable \
             spool, the next attempt drains it (issue #1093)"
        ),
        Err(spool_error) => tracing::error!(
            job_id = %id.as_uuid(),
            calls = calls.len(),
            %error,
            %spool_error,
            "billed-call ledger append failed after retries AND the usage could not be parked \
             outside PostgreSQL; the accounting of this paid call is lost (issue #1093)"
        ),
    }
    Err(error)
}

/// Append an attempt's orphaned billed requests to the running job row's
/// ledger before a hold (issue #970, CodeRabbit review PR #967).
///
/// The entries are **per request** (CodeRabbit review, PR #967 round 13): the
/// job row's ledger is what the next attempt seeds from, and the #794 energy
/// cap is applied per request, so an aggregate entry would overstate the energy
/// the provider capped. Best-effort by contract: a failed write is logged and
/// the hold proceeds — losing the accounting note must never block the hold
/// that protects the provider — but the result is never silently discarded.
async fn record_attempt_usage<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
    calls: Option<Vec<BilledCall>>,
    key: Uuid,
) {
    // The caller pre-attributes through [`attributed_billable`], which also drops
    // the all-zero entries and answers `None` when nothing is left to record —
    // so an absent usage never reaches this seam in the first place.
    let Some(calls) = calls else {
        return;
    };
    // Bounded retry (issue #970, CodeRabbit review PR #967 round 11): a
    // transient write failure must not silently lose the accounting note.
    // After the bound the warning is the honest last resort — the hold (or
    // terminal failure) proceeds, because blocking it cannot recover the
    // write either.
    // One idempotency key per hold/failure, reused verbatim across write
    // retries (issue #970, CodeRabbit review PR #967 round 12): a lost
    // acknowledgement after commit cannot double-add the additive counters —
    // the storage-side guard keys on it.
    // The KEY is a parameter (review round 3): the caller may already have tried
    // this exact write under it, and a second window with a FRESH key would append
    // the same usage twice if the first commit's acknowledgement was lost.
    if let Err(error) =
        append_billed_calls_with_retry(queue, spool, id, worker_id, &calls, key).await
    {
        // The append helper has already parked the calls in the durable spool
        // or reported that it could not (issue #1093) — this line records what
        // the CALLER does next, which is unchanged: hold or fail anyway.
        tracing::warn!(
            job_id = %id.as_uuid(),
            %error,
            "the hold/failure proceeds without this attempt's orphaned billed requests in the \
             ledger; the spool verdict above decides whether a later attempt still counts them"
        );
        // The park is not this attempt's last chance (issue #1093, CodeRabbit
        // review PR #1104): the three retries have no backoff, so the database
        // can recover between the last one and the caller's terminal write
        // (`mark_failed` with `retryable = false` dead-letters the job, and a
        // dead-lettered job is never claimed again — so no later drain would
        // run). Draining once here closes that window: with a recovered ledger
        // the entry lands now and is released; with a ledger that is still down
        // the terminal write below fails too and the job stays claimable.
        // Best-effort by the same rule as the caller: a hold or a terminal
        // failure must never be blocked by the accounting.
        if let Err(drain_error) = drain_usage_spool(queue, spool, id, worker_id).await {
            tracing::warn!(
                job_id = %id.as_uuid(),
                %drain_error,
                "the post-park drain could not run; the entry stays spooled for the next attempt"
            );
        }
    }
}

/// Drain the durable usage spool into the job row's ledger (issue #1093).
///
/// Runs at the TOP of an attempt, before
/// [`AiImportQueue::recorded_billed_calls`] seeds the accumulator: an entry
/// parked by an earlier attempt is a paid request OF THIS JOB, and the
/// completion-time telemetry and cost snapshot must count it. Without this the
/// one case the ledger cannot cover stays uncovered — a PostgreSQL outage that
/// outlived the bounded append retry — and the job's cost is silently too low.
///
/// Each entry is appended under ITS OWN key, which the ledger's per-entry guard
/// makes a permanent no-op on a replay, and is released only after the append
/// committed. A failed release is a warning, not an error: the entry is simply
/// re-appended (and dropped) by the next drain.
///
/// Fails closed on the READ and the APPEND — an attempt that cannot write the
/// ledger cannot perform its other writes either, so swallowing the error would
/// only postpone the same failure to a less informative place.
async fn drain_usage_spool<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
) -> Result<(), DomainError> {
    for entry in spool.spooled(id).await? {
        let calls = entry.calls.len();
        append_billed_calls_with_retry(queue, spool, id, worker_id, &entry.calls, entry.key)
            .await?;
        if let Err(error) = spool.release(id, entry.key).await {
            tracing::warn!(
                job_id = %id.as_uuid(),
                key = %entry.key,
                %error,
                "could not release a drained usage entry; the next drain re-appends it and the \
                 ledger's per-entry key guard drops it (issue #1093)"
            );
        }
        tracing::info!(
            job_id = %id.as_uuid(),
            key = %entry.key,
            calls,
            "drained a parked paid-call usage entry into the ledger (issue #1093)"
        );
    }
    Ok(())
}

pub(super) async fn hold_job<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    bounds: &AiImportBounds,
    id: AiImportJobId,
    worker_id: &str,
    gate: &ProviderGate<'_, Q>,
    chunks_done: u32,
    evidence: Option<&HoldEvidence>,
) -> Result<(), DomainError> {
    let breaker = gate
        .breaker()
        .await
        .unwrap_or_else(ProviderBreakerSnapshot::closed);
    // `until` is the breaker's next probe. Without one (a `closed` row that
    // raced us) the job is released rather than held — a hold with no resume
    // time would be an unbounded wait.
    let Some(until) = breaker.retry_at else {
        return queue.release_claim(id, worker_id).await;
    };
    let hold = ProviderHold {
        chunks_done,
        ..super::provider_watch::hold_for(
            gate.provider,
            gate.model,
            breaker.state,
            until,
            bounds.max_provider_hold_secs,
        )
    };
    // Issue #942 W2: the hold travels WITH its reason. `None` means "no paid
    // call was started" (the breaker was already open) — `mark_held` then
    // writes its own synthesized reason rather than an empty row.
    queue
        .mark_held(id, worker_id, hold, bounds.max_provider_hold_secs, evidence)
        .await
}

/// Whether `job_id` holds the `half_open` trial token (issue #942 W1).
///
/// A failed read answers `false` — the pre-#942 behaviour: without a readable
/// verdict the attempt runs its configured budget rather than being demoted to a
/// single call on a guess.
async fn trial_pending<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    provider: LlmProvider,
    model: &str,
    job_id: AiImportJobId,
    breaker_enabled: bool,
) -> bool {
    if !breaker_enabled {
        return false;
    }
    queue
        .provider_breaker(provider, model)
        .await
        .is_ok_and(|snapshot| snapshot.is_trial_for(job_id))
}

/// Whether an error is the **provider's** failure rather than a generic
/// transient one (issue #871, D-A1).
///
/// `is_transient` matches every `ServiceUnavailable`, which includes the mapping
/// DB, payload storage and the pricing read model. Only the provider's own code
/// may move the breaker counter: a storage hiccup says nothing about the
/// endpoint, and counting it would let one dependency outage hold every job of a
/// perfectly healthy provider.
fn is_provider_failure(error: &AnyhowError) -> bool {
    error.downcast_ref::<DomainError>().is_some_and(|domain| {
        domain.code().code == super::provider_watch::PROVIDER_UNAVAILABLE_CODE
    })
}

/// A breaker consult bound to one `(provider, model)` pair and one queue
/// (issue #871, D-A5).
///
/// It is a thin adapter so the retry loop and the chunk loop can ask "may this
/// pair be called right now?" without knowing about SQL, and so a test queue
/// (whose default verdict is `closed`) keeps the pre-#871 behaviour.
pub(super) struct ProviderGate<'a, Q: AiImportQueue + ?Sized> {
    pub(super) queue: &'a Q,
    pub(super) provider: LlmProvider,
    pub(super) model: &'a str,
    /// The consecutive-failure threshold (`AI_IMPORT_BREAKER_FAILURE_THRESHOLD`).
    pub(super) threshold: u32,
    /// `AI_IMPORT_BREAKER_ENABLED`. When false the gate admits everything and
    /// records nothing: the switch has to disable the breaker, not merely its
    /// log line.
    pub(super) enabled: bool,
    /// Whether **this** job holds the `half_open` trial token (issue #942 W1).
    ///
    /// While true the retry loop runs exactly **one** request: the trial exists
    /// to answer "does the model's chat path work again?" and three 120 s
    /// timeouts answer it no better than one — they just cost 6 minutes of a
    /// held permit (and possibly three billed generations) per probe window.
    pub(super) trial: bool,
}

impl<Q: AiImportQueue + ?Sized> ProviderGate<'_, Q> {
    /// The in-attempt retry budget for this attempt (issue #942 W1).
    ///
    /// A trial gets **zero** retries: one request, so a broken model costs
    /// `1 × request_timeout` per window instead of `(1 + max_retries) ×`.
    const fn attempt_retries(&self, configured: usize) -> usize {
        if self.trial { 0 } else { configured }
    }

    /// Whether a paid call may be started. A failed read **admits**: this
    /// consult only ever saves money, so a database hiccup must not stop the
    /// pipeline.
    async fn admits(&self) -> bool {
        if !self.enabled {
            return true;
        }
        self.queue
            .provider_admits(self.provider, self.model)
            .await
            .unwrap_or(true)
    }

    /// Record one **retryable provider failure** (issue #871, D-A3) and report
    /// whether it opened the breaker.
    ///
    /// Without this the breaker could never open from real traffic: the counter
    /// is only ever incremented here, so an unwired worker would ship a breaker
    /// whose claim filter, holds and expiry machinery were all inert.
    async fn record_failure(&self, retry_after: Option<std::time::Duration>) -> bool {
        if !self.enabled {
            return false;
        }
        // Issue #926: the provider's own wait rides in the outcome, so the
        // breaker's `retry_at` — and with it the probe schedule and every hold's
        // `until` — already respects it. A hint-less failure reports `None` and
        // keeps the pre-#926 behaviour exactly.
        let decision = self
            .queue
            .record_provider_outcome(
                self.provider,
                self.model,
                breakdown_core::ai::ProviderOutcome::RetryableFailure { retry_after },
                self.threshold,
            )
            .await
            .unwrap_or_else(|error| {
                // Best-effort: a failed write must not fail the job.
                tracing::warn!(%error, "#871 provider breaker: could not record a failure");
                breakdown_core::ai::provider_health::BreakerDecision::unchanged(
                    breakdown_core::ai::provider_health::BreakerCounters {
                        state: ProviderBreakerState::Closed,
                        consecutive_failures: 0,
                        flap_count: 0,
                        closed_at: None,
                        retry_at: None,
                    },
                )
            });
        decision.opened
    }

    /// Record that a paid call **succeeded**: reset the counter and, when that
    /// closes a half-open breaker, release the pair's held jobs (D-A6 — a close
    /// on a paid call is as good as a close on a probe).
    async fn record_success(&self) {
        if !self.enabled {
            return;
        }
        let decision = self
            .queue
            .record_provider_outcome(
                self.provider,
                self.model,
                breakdown_core::ai::ProviderOutcome::Success,
                self.threshold,
            )
            .await;
        match decision {
            Ok(decision) if decision.closed => {
                // The held rows must stop claiming a wait that is over.
                match self
                    .queue
                    .release_held_jobs(self.provider, self.model)
                    .await
                {
                    Ok(released) if !released.is_empty() => tracing::warn!(
                        provider = self.provider.as_str(),
                        model = self.model,
                        released = released.len(),
                        "#871 provider breaker: closed on a successful paid call — held jobs released"
                    ),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(
                        %error,
                        "#871 provider breaker: could not release held jobs after a close"
                    ),
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "#871 provider breaker: could not record a success");
            }
        }
    }

    /// The current verdict, for building the hold the worker parks the job with.
    async fn breaker(&self) -> Option<ProviderBreakerSnapshot> {
        self.queue
            .provider_breaker(self.provider, self.model)
            .await
            .ok()
    }
}

/// In-attempt backoff: the shared exponential formula (issue #925) at the
/// base every provider site uses, capped at the analytic bound the permit
/// accounting multiplies with (issue #871, `core::ai::MAX_ATTEMPT_BACKOFF_SECS`).
const ATTEMPT_BACKOFF: crate::retry::Backoff = crate::retry::Backoff::EqualJitter {
    base: crate::retry::BACKOFF_BASE,
    max: Duration::from_secs(breakdown_core::ai::MAX_ATTEMPT_BACKOFF_SECS),
};

/// A paid call's failure **plus** the evidence a hold must persist
/// (issue #942 W2).
///
/// Why a second field instead of a richer `DomainError`: the breaker refusal is
/// a synthetic `DomainError::Conflict` sentinel that deliberately discards the
/// real failure (nothing may charge a retry for a call that never ran), and
/// `retry_chat`/`retry_schedule` downcast the anyhow chain back to a
/// `DomainError`. Before #942 the evidence therefore vanished exactly where it
/// was needed: `mark_held` persisted only the problem *code*, so a held job
/// could not distinguish a client timeout from an HTTP status from a bounded
/// provider body. Carrying it beside the error keeps the sentinel's semantics
/// intact (the classification the retry loop acts on is unchanged) while the
/// hold site can still hand the operator the narrative.
#[derive(Debug)]
struct CallFailure {
    /// What the retry loop acted on — the sentinel, or the real failure.
    error: DomainError,
    /// The bounded narrative of the failure that fired, when there was one.
    /// `None` when no paid call was started at all (the breaker was already
    /// open), where `mark_held` synthesizes its own reason. Boxed: the `Err`
    /// variant must stay below the `result_large_err` threshold.
    evidence: Option<Box<HoldEvidence>>,
    /// The paid requests COMPLETED before the failure (issue #970, CodeRabbit
    /// review PR #967), one entry per request: a hold must persist them, so a
    /// re-drive resumes the accounting instead of losing them, and the #794
    /// energy cap stays per request. `None` when the failure carries no
    /// completed-call usage. A boxed SLICE (not `Box<Vec<_>>`, clippy
    /// `box_collection`): 16 bytes, so the `Err` variant stays below the
    /// `result_large_err` threshold.
    usage: Option<Vec<LlmCallUsage>>,
    /// Whether the loop stopped because this worker no longer holds the job
    /// (issue #1092).
    ///
    /// A claim loss is neither a provider failure nor a hold: the job belongs to
    /// a new owner who is already redoing the work, so the call sites must
    /// abandon it without a `fail` or a `hold` write. `fail` would charge the
    /// re-drive a retry for a job it never lost, and both writes are refused by
    /// the ledger fence anyway (`ensure_claim_owned`) — but only *after* the
    /// request, which is exactly what the guard prevents.
    claim_lost: bool,
}

impl From<DomainError> for CallFailure {
    fn from(error: DomainError) -> Self {
        Self {
            error,
            evidence: None,
            usage: None,
            claim_lost: false,
        }
    }
}

impl CallFailure {
    /// The loop's own verdict that the claim is gone (issue #1092).
    ///
    /// No usage rides along: the requests this invocation billed are exactly the
    /// ones the job row's ledger can no longer accept (its fence answers
    /// `Conflict` once another worker owns the row), so carrying them would only
    /// promise a write that cannot land. The re-drive re-pays and re-counts, which
    /// is honest — the provider billed it twice.
    const fn claim_lost(error: DomainError) -> Self {
        Self {
            error,
            evidence: None,
            usage: None,
            claim_lost: true,
        }
    }
}

/// The bounded evidence of one failed provider call (issue #942 W2).
///
/// The summary is `DomainError::to_string()`, whose provider detail the
/// classifier already caps at 400 characters; the extra clamp here is the
/// belt-and-braces bound so no call site can persist an unbounded body.
fn hold_evidence(error: &AnyhowError) -> HoldEvidence {
    let code = error
        .downcast_ref::<DomainError>()
        .map(|domain| domain.code().code.to_string());
    let mut summary = error.to_string();
    if summary.chars().count() > MAX_HOLD_SUMMARY_CHARS {
        summary = summary.chars().take(MAX_HOLD_SUMMARY_CHARS).collect();
    }
    HoldEvidence { summary, code }
}

/// Bound on the persisted hold narrative (issue #942 W2).
///
/// `mark_failed` uses the same order of magnitude (`LEFT(…, 1000)` in the
/// column, a 400-character provider detail in the classifier); this constant
/// keeps a pathological error chain from bloating the attempt row.
const MAX_HOLD_SUMMARY_CHARS: usize = 1000;

/// The pre-call ownership guard every paid call passes through (issue #1092).
///
/// `None` means "no lease to check" — the in-memory queue used by tests and by a
/// deployment without a heartbeat — never "the claim is held". The production
/// answer is one call, [`ensure_claim_holds`] over the attempt's heartbeat, so the
/// primary extraction, the schedule path (flat and page-streaming) and the #1081
/// summary repair all ask the same question at the same seam.
///
/// A borrowed trait object rather than a generic parameter: the three retry
/// helpers are already generic over the client and the queue, and a fourth type
/// parameter would leak into every call site without buying anything. The `Sync`
/// bound is what keeps `retry_bounded`'s future `Send`, which the worker spawn
/// requires.
type ClaimHook<'a> = Option<&'a (dyn Fn() -> Result<(), DomainError> + Sync)>;

/// Retry a transient LLM provider failure at most `max_retries` times with
/// backoff, then return the last error. The shared saga retry helper loops
/// forever on transient errors; a provider outage must not retry without bound
/// (unbounded cost, and the concurrency permit is held for the whole outage).
///
/// Since issue #871 the loop also consults the provider breaker at the **top of
/// every iteration** (the first attempt included) and again before each backoff
/// sleep. Checking only before the sleep is not enough: another worker can open
/// the breaker *during* that sleep, and the loop would then still call. An open
/// breaker costs neither a call nor a delay — it short-circuits with
/// [`breaker_open_error`], which the chunk loop turns into a hold (D-A5).
///
/// Since issue #1092 the loop also consults the caller's **claim guard** at the
/// same two points, and for the same reason the breaker is checked twice: a
/// worker whose lease lapsed while it slept must not start another paid request.
/// The claim is a different fact from the breaker (a different table, and one
/// that can flip while the process is still running), so `gate.admits()` cannot
/// answer it — and the ledger fence (`ensure_claim_owned`) only refuses the
/// *write*, i.e. after the provider has been paid. Because `gate.admits()` is an
/// await of its own (a breaker read against PostgreSQL), the guard is asked a
/// **third** time after it admits and immediately before the request: that is the
/// last moment at which a lost claim still costs nothing (CodeRabbit review PR
/// #1103). A lost claim is therefore reported as [`CallFailure::claim_lost`],
/// never as a retryable provider failure: the loop stops at once, and the call
/// sites abandon the job instead of holding or failing it.
async fn retry_bounded<F, Fut, T>(
    mut op: F,
    max_retries: usize,
    gate: &ProviderGate<'_, impl AiImportQueue + ?Sized>,
    // Issue #1092: the pre-call ownership guard, checked at the top of every
    // iteration, again immediately before the request (after the awaited breaker
    // read) and again before each backoff sleep. `None` is the no-lease
    // (in-memory/test) configuration, never a lost claim. A plain `Fn` rather
    // than a state object: the guard is a *question about now*, and a closure
    // keeps the answer where it is owned (`ensure_claim_holds` over the
    // heartbeat), while a test can answer it from an `AtomicBool` without a
    // clock. `Sync` because the future this loop returns crosses a spawn.
    claim: ClaimHook<'_>,
    // Issue #970 (CodeRabbit review PR #967 round 9): the caller-owned sink
    // for the requests billed by FAILED attempts. The successful attempt's
    // ledger travels in `Ok`; the failed attempts' requests would otherwise be
    // dropped exactly when a later attempt succeeds — so the caller merges the
    // sink into the outcome's ledger. Per request, never one running total
    // (round 13): the #794 energy cap is applied per request.
    billed: &mut Vec<LlmCallUsage>,
) -> Result<T, CallFailure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, AnyhowError>>,
{
    // Issue #942 W1: a trial run is a single request. Read once, before the
    // first call, so the decision cannot change mid-loop.
    let max_retries = gate.attempt_retries(max_retries);
    let mut attempt: usize = 0;
    // Issue #942 W2: the last REAL failure, captured before any breaker refusal
    // replaces it with the sentinel. Diagnostic only — it never changes which
    // retry the loop grants.
    let mut evidence: Option<Box<HoldEvidence>> = None;
    // Issue #970 (CodeRabbit review PR #967): the requests billed by the
    // attempts' COMPLETED responses, collected across iterations into the
    // caller's sink — every sentinel this loop returns carries them, so a hold
    // persists them and a re-drive resumes the accounting.
    let carried_usage = &mut *billed;
    loop {
        // Issue #1092: the claim is the cheapest and most fundamental question
        // of the two, and it is asked first: a worker that lost the job has no
        // right to spend anything, whatever the breaker says.
        if let Some(claim) = claim
            && let Err(error) = claim()
        {
            return Err(CallFailure::claim_lost(error));
        }
        if !gate.admits().await {
            return Err(CallFailure {
                error: breaker_open_error(),
                evidence: evidence.take(),
                usage: Some(carried_usage.clone()),
                claim_lost: false,
            });
        }
        // Issue #1092 (CodeRabbit review PR #1103): ask again, because
        // `gate.admits()` is itself an await — a breaker read against
        // PostgreSQL. The heartbeat sets the lost-claim flag from its own task,
        // so the verdict above can be stale by the time the breaker answers; the
        // client's own pre-flight check inspects provider health, never job
        // ownership. This is the LAST point at which a lost claim still costs
        // nothing, so it is checked here, immediately before the request.
        if let Some(claim) = claim
            && let Err(error) = claim()
        {
            return Err(CallFailure::claim_lost(error));
        }
        match op().await {
            Ok(value) => {
                // Issue #871 (D-A3): a successful paid call resets the pair's
                // failure counter and may close a half-open breaker.
                gate.record_success().await;
                return Ok(value);
            }
            Err(error) => {
                // Record EVERY retryable provider failure, including the one that
                // exhausts the budget — recording only inside the retry arm made
                // the last failure of every chunk invisible, and a deployment with
                // `AI_IMPORT_MAX_ATTEMPT_RETRIES=0` recorded nothing at all, so the
                // breaker could never open from real traffic (issue #871 review).
                //
                // The classifier is the provider CODE, not `is_transient`: the
                // latter also matches the mapping DB, payload storage and the
                // pricing read model, and those say nothing about the endpoint
                // (D-A1 — counting them would let a storage hiccup open a breaker
                // for every user of a healthy provider).
                // Issue #927: only a RETRYABLE provider failure may move the
                // breaker counter. A quota-exhausted `429` carries the same
                // provider code but is terminal: counting it would let three
                // such verdicts open the breaker, and the hold that follows
                // would park a job that has nothing left to wait for instead of
                // dead-lettering it with the provider narrative.
                // Issue #942 W2: remember WHY this call failed *before* any
                // sentinel can replace it. This is the only place the real
                // failure is visible — the hold that may follow is built from it.
                evidence = Some(Box::new(hold_evidence(&error)));
                if let Some(calls) = orphaned_usage(&error) {
                    carried_usage.extend(calls);
                }
                if is_provider_failure(&error)
                    && is_transient(&error)
                    && gate.record_failure(retry_hint_of(&error)).await
                {
                    // It opened on this very failure: stop now instead of sleeping
                    // and calling into an endpoint the fleet has just stopped
                    // calling.
                    return Err(CallFailure {
                        error: breaker_open_error(),
                        evidence: evidence.take(),
                        // Issue #970: this failure's own billed requests ride
                        // the sentinel the hold persists.
                        usage: Some(carried_usage.clone()),
                        claim_lost: false,
                    });
                }
                if !is_transient(&error) || attempt >= max_retries {
                    // A real failure, not a hold: the caller fails the job with
                    // the provider narrative through `mark_failed`.
                    return Err(CallFailure {
                        error: error
                            .downcast::<DomainError>()
                            .unwrap_or_else(|other| DomainError::validation(other.to_string())),
                        evidence: None,
                        // Issue #970: a breaker sentinel from the client's
                        // mid-attempt refusal carries the attempt's
                        // already-billed responses — and any earlier
                        // iteration's billed requests ride along.
                        usage: Some(carried_usage.clone()),
                        claim_lost: false,
                    });
                }
                attempt += 1;
                // Re-check the claim before the sleep (issue #1092): the lease can
                // expire *during* the backoff — that is the whole window this
                // loop opens — and another worker may reclaim the job while this
                // one waits. Stopping here is what keeps the next paid request
                // from happening at all; the ledger fence would otherwise reject
                // its write after the provider had charged it.
                if let Some(claim) = claim
                    && let Err(error) = claim()
                {
                    return Err(CallFailure::claim_lost(error));
                }
                // Re-check before the sleep: the verdict we read a moment ago can
                // already be stale, and sleeping on a dead endpoint holds the
                // permit for nothing.
                if !gate.admits().await {
                    return Err(CallFailure {
                        error: breaker_open_error(),
                        evidence: evidence.take(),
                        // Issue #970: prior iterations' billed requests ride
                        // the sentinel the hold persists.
                        usage: Some(carried_usage.clone()),
                        claim_lost: false,
                    });
                }
                // `attempt` is the 1-based retry counter, as it was for the
                // pre-#925 formula: the first retry waits ~1 s, not ~500 ms.
                //
                // Issue #926: a server-requested wait (`Retry-After` /
                // `X-RateLimit-Reset`) is a **floor** on that delay, clamped to
                // `MAX_IN_ATTEMPT_HINT_SECS`. The hint rides in the error payload,
                // so it survived the `await` — and honouring it here, in the
                // scheduler that already exists, is what keeps the sleep OUT of
                // the provider call: sleeping there would hold the concurrency
                // permit for the hint's whole duration (the #871 anti-pattern).
                let planned = ATTEMPT_BACKOFF.delay(attempt);
                let wait = effective_in_attempt_delay(planned, retry_hint_of(&error));
                if wait > planned {
                    tracing::debug!(
                        planned_ms = planned.as_millis(),
                        wait_ms = wait.as_millis(),
                        attempt,
                        "#926 provider asked to wait; in-attempt backoff raised to the hint"
                    );
                }
                tokio::time::sleep(wait).await;
            }
        }
    }
}

async fn retry_chat<C, Q>(
    client: &C,
    request: LlmChatRequest,
    max_retries: usize,
    gate: &ProviderGate<'_, Q>,
    // Issue #1092: the caller's claim guard, consulted between tries.
    claim: ClaimHook<'_>,
) -> Result<(ScriptContext, Vec<LlmCallUsage>), CallFailure>
where
    C: LlmClient + ?Sized,
    Q: AiImportQueue + ?Sized,
{
    // Issue #942 W2: the failure and its evidence travel together, so the chunk
    // loop can hold the job WITH the reason the provider refused.
    // Issue #970 (CodeRabbit review PR #967 round 9): failed attempts' billed
    // usage rides the sink and merges into the successful attempt's outcome.
    let mut billed: Vec<LlmCallUsage> = Vec::new();
    let outcome = retry_bounded(
        || async {
            client
                .chat_constrained(request.clone())
                .await
                .map_err(AnyhowError::new)
        },
        max_retries,
        gate,
        claim,
        &mut billed,
    )
    .await?;
    // Failed attempts first, then the successful attempt's own requests, in
    // billing order — one ledger entry per paid request.
    billed.extend_from_slice(outcome.calls());
    Ok((outcome.output, billed))
}

async fn retry_schedule<C, Q>(
    client: &C,
    request: LlmChatRequest,
    max_retries: usize,
    gate: &ProviderGate<'_, Q>,
    // Issue #1092: the caller's claim guard, consulted between tries.
    claim: ClaimHook<'_>,
) -> Result<(ShootingSchedule, Vec<LlmCallUsage>), CallFailure>
where
    C: LlmClient + ?Sized,
    Q: AiImportQueue + ?Sized,
{
    // Issue #970 (CodeRabbit review PR #967 round 9): see `retry_chat`.
    let mut billed: Vec<LlmCallUsage> = Vec::new();
    let outcome = retry_bounded(
        || async {
            client
                .extract_schedule(request.clone())
                .await
                .map_err(AnyhowError::new)
        },
        max_retries,
        gate,
        claim,
        &mut billed,
    )
    .await?;
    billed.extend_from_slice(outcome.calls());
    Ok((outcome.output, billed))
}

/// One multimodal schedule-page call with the bounded in-attempt retry
/// budget (issue #960). Mirrors [`retry_schedule`] for the vision seam.
async fn retry_schedule_page<C, Q>(
    client: &C,
    request: LlmVisionRequest,
    max_retries: usize,
    gate: &ProviderGate<'_, Q>,
    // Issue #1092: the caller's claim guard, consulted between tries.
    claim: ClaimHook<'_>,
) -> Result<
    (
        breakdown_core::ai::SchedulePageExtraction,
        Vec<LlmCallUsage>,
    ),
    CallFailure,
>
where
    C: LlmClient + ?Sized,
    Q: AiImportQueue + ?Sized,
{
    // The request is borrowed through the retry closure (CodeRabbit review,
    // PR #967): every attempt re-uses the SAME `LlmVisionRequest`, so the page
    // PNG is never duplicated per retry — the single-page allocation bound of
    // issue #960 holds with zero clones and no `Arc`.
    // Issue #970 (CodeRabbit review PR #967 round 9): see `retry_chat`.
    let mut billed: Vec<LlmCallUsage> = Vec::new();
    let outcome = retry_bounded(
        || async {
            client
                .chat_vision_constrained(&request)
                .await
                .map_err(AnyhowError::new)
        },
        max_retries,
        gate,
        claim,
        &mut billed,
    )
    .await?;
    billed.extend_from_slice(outcome.calls());
    Ok((outcome.output, billed))
}

/// Heartbeat cadence of one apply run's progress payload (issue #800 #3).
///
/// A quarter of the stream's staleness window: four consecutive missed
/// heartbeats still leave the run looking live, while a payload that stops
/// moving really does mean the process is gone. Derived from
/// [`ApplyProgress::STALE_AFTER`] rather than a second literal, so retuning the
/// window retunes the cadence with it.
pub(super) fn apply_heartbeat_interval() -> std::time::Duration {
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
pub(super) struct ApplyRunHeartbeat {
    handle: tokio::task::JoinHandle<()>,
}

impl ApplyRunHeartbeat {
    pub(super) fn spawn<Q>(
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
pub(super) struct ApplyRunGuard<Q: AiImportQueue + 'static> {
    queue: Arc<Q>,
    id: AiImportJobId,
    run_id: ApplyRunId,
    armed: bool,
}

impl<Q: AiImportQueue + 'static> ApplyRunGuard<Q> {
    pub(super) fn new(queue: Arc<Q>, id: AiImportJobId, run_id: ApplyRunId) -> Self {
        Self {
            queue,
            id,
            run_id,
            armed: true,
        }
    }

    /// The run ended on its normal path and has already cleared its own
    /// progress: nothing left to do if the future is dropped afterwards.
    fn disarm(&mut self) {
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

#[cfg(test)]
#[path = "provider_gate_tests.rs"]
mod provider_gate_tests;
