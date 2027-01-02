// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::heartbeat::LeaseHeartbeat;
use crate::ai::pdf_inspector::PdfInspectorExtractor;
use crate::ai::pg_concurrency::PgAiConcurrencyLimiter;
use crate::ai::provider_health::is_breaker_open;
use crate::ai::runtime::run_with_renewal;
use crate::ai::workers::decision::{
    DecisionResolution, ScheduleVision, compute_cost_snapshot, decision_cost_input,
    decision_telemetry, schedule_extraction_pair, streams_page_images,
};
use crate::ai::workers::job_ops::{
    acquire_for_claim, fail_payload_load, release_permit_logging_errors, resolved_reasoning_effort,
};
use crate::ai::workers::provider_gate::ProviderGate;
use crate::ai::workers::retry::{
    CallFailure, JobClaimGuard, ensure_claim_holds, retry_schedule, retry_schedule_page,
};
use crate::ai::workers::usage::{
    append_billed_calls_with_retry, attributed, attributed_billable, drain_usage_spool, hold_job,
    record_attempt_usage, trial_pending,
};
use breakdown_core::ai::{
    AiDocumentSource, AiImportBounds, AiImportJob, AiImportJobId, AiImportProgress, AiImportQueue,
    AiImportStage, AiModelPricingRepository, AiPreviewStore, BilledCall, CostBreakdown,
    DEFAULT_MAX_RENDER_BYTES, DocumentKind, DocumentStructureExtractor, LlmCallUsage,
    LlmChatRequest, LlmClient, LlmVisionPageInput, LlmVisionRequest, RenderOptions,
    ScheduleCarryOver, ShootingSchedule, SourceFormat, Telemetry, TelemetryApplyState,
    UsageAccumulator, max_rendered_total_bytes_from_env, render_schedule_carry_over_context,
    render_schedule_page_spatial_hint,
};
use breakdown_core::error::DomainError;
use serde_json::to_vec;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Schedule import pipeline. CSV is parsed native; PDF/plain-text input is
/// extracted to text and passed to an LLM client implementing
/// `extract_schedule`. The extraction path is derived from the job's persisted
/// `source_format`, never from a caller-supplied flag (issue #221).
pub struct ScheduleImportWorker<Q, C, E = PdfInspectorExtractor> {
    pub queue: Arc<Q>,
    pub client: Arc<C>,
    pub previews: Arc<dyn AiPreviewStore>,
    /// See [`super::script_worker::ScriptImportWorker::extractor`] — same port, same by-value wiring.
    pub extractor: E,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
    pub prompt: String,
    /// The FLAT-path prompt (CodeRabbit review, PR #967): used by the
    /// legacy-PDF / plain-text branch, whose input is flattened text and whose
    /// output schema is `ShootingSchedule`. The page-streaming vision branch
    /// keeps `prompt` (page image in, `SchedulePageExtraction` out).
    pub flat_prompt: String,
    /// See [`super::script_worker::ScriptImportWorker::reasoning_effort`].
    pub reasoning_effort: breakdown_core::ai::ReasoningEffortChoice,
    /// The AI config's zero-data-retention attestation (issue #968). Carried
    /// into every vision request so the pre-egress gate can resolve the
    /// effective provider policy for THIS configuration.
    pub zdr_attested: bool,
    pub bounds: AiImportBounds,
    /// See [`super::script_worker::ScriptImportWorker::pricing`] (issue #675).
    pub pricing: Option<Arc<dyn AiModelPricingRepository>>,
    /// See [`super::script_worker::ScriptImportWorker::decision`] (issue #767 for the resolution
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
    /// [`super::script_worker::ScriptImportWorker::run_once_with_permit`] for the full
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
            if crate::ai::heartbeat::claim_lost(heartbeat.as_ref()) {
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
        crate::ai::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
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
        let mut decision_scoring = crate::ai::decision_scoring::ScoringReport::default();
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
        let (extraction_provider, extraction_model) = schedule_extraction_pair(
            self.provider,
            &self.model,
            self.vision
                .as_ref()
                .map(|vision| (vision.provider, vision.model.as_str())),
            page_streaming,
        );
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
            crate::ai::csv_schedule::parse_schedule_csv(bytes)?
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
                        // happened per page), and nothing further may be spent.
                        // Abandon with the claim's own error.
                        //
                        // Issue #1202 review: the failing invocation's own
                        // completed-but-unpersisted requests (e.g. the billed
                        // response before a guard refusal) still reach accounting
                        // before the abandon — owner-fenced append when the row
                        // still names this worker, durable spool otherwise.
                        if failure.claim_lost {
                            record_attempt_usage(
                                self.queue.as_ref(),
                                self.previews.usage_spool(),
                                job.id,
                                worker_id,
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
                let claim = JobClaimGuard {
                    queue: self.queue.as_ref(),
                    heartbeat: heartbeat.as_ref(),
                    job_id: job.id,
                    worker_id,
                };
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
                        // nothing may be spent and no lifecycle write may land
                        // (the fence would refuse it).
                        //
                        // Issue #1202 review: the completed requests already
                        // billed still reach accounting before the abandon —
                        // owner-fenced append when the row still names this
                        // worker, durable spool otherwise.
                        if failure.claim_lost {
                            record_attempt_usage(
                                self.queue.as_ref(),
                                self.previews.usage_spool(),
                                job.id,
                                worker_id,
                                attributed_billable(
                                    self.provider,
                                    &self.model,
                                    failure.usage.take(),
                                ),
                                Uuid::now_v7(),
                            )
                            .await;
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
            let scoring = crate::ai::decision_scoring::score_schedule_rows(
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
        crate::ai::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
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
    pub(in crate::ai::workers) async fn extract_pdf_pages(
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
        let claim = JobClaimGuard {
            queue: self.queue.as_ref(),
            heartbeat,
            job_id: job.id,
            worker_id,
        };

        for (index, page) in document.pages.iter().enumerate() {
            let page_number = page.page_number;
            // Issue #1190: an unreadable trial status (`None`) is still in play,
            // so it is re-read too; only a known non-holder (`Some(false)`) skips
            // the read.
            if gate.trial != Some(false) {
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
                crate::ai::workers::publish_progress(&*self.queue, job.id, worker_id, progress)
                    .await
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
            //
            // No usage rides along: `page_calls` holds the EARLIER pages'
            // requests, and each one was already appended to the job row's
            // ledger when its page succeeded (`append_billed_calls_with_retry`
            // below). Carrying them here would make the caller's failure handler
            // append them a second time under a fresh key — the ledger
            // deduplicates by key, not by payload — and every cost snapshot of
            // the job would inherit the duplicate (CodeRabbit review, PR #1201).
            // Nothing has been bought for THIS page yet.
            ensure_claim_holds(self.queue.as_ref(), heartbeat, job.id, worker_id)
                .await
                .map_err(|error| CallFailure::guard_failed(error, &[]))?;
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

    pub(in crate::ai::workers) fn start_heartbeat(
        &self,
        id: AiImportJobId,
        worker_id: &str,
    ) -> Option<LeaseHeartbeat> {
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
pub(in crate::ai::workers) const ZONING_PROMPT: &str = "You label the STRUCTURE of one screenplay page. \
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
pub(in crate::ai::workers) fn max_zoning_pages_from_env() -> usize {
    std::env::var("AI_IMPORT_MAX_ZONING_PAGES")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(12)
}
