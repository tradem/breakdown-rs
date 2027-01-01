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
use crate::ai::runtime::run_with_renewal;
use crate::ai::workers::decision::{DecisionResolution, ScheduleVision};
use crate::ai::workers::job_ops::{
    acquire_for_claim, append_zoning_usage, fail_payload_load, release_permit_logging_errors,
};
use crate::ai::workers::retry::{JobClaimGuard, ensure_claim_holds};
use crate::ai::workers::schedule_worker::{ZONING_PROMPT, max_zoning_pages_from_env};
use breakdown_core::ai::{
    AiDocumentSource, AiImportBounds, AiImportChunkStore, AiImportJob, AiImportJobId,
    AiImportQueue, AiModelPricingRepository, AiPreviewStore, ChunkSetState,
    DEFAULT_MAX_RENDER_BYTES, DocumentKind, DocumentStructureExtractor, ExistingSeasonCharacter,
    ExtractionFingerprint, GuardedCallError, LlmClient, RenderOptions, SegmentedScript,
    StoredChunk, extract_scenes_with_zones, is_scene_heading, max_rendered_total_bytes_from_env,
    render_schedule_page_spatial_hint,
};
use breakdown_core::error::DomainError;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) mod fold;
mod process;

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
    /// [`breakdown_core::ai::CostStatus::Unknown`], never a fabricated price.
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

/// Why the bounded VLM structural-zoning pass produced no answer
/// (issue #1013, issue #1188).
///
/// The two kinds cannot share one error: the fail-open fallback is allowed to
/// absorb an unavailable helper, never an ownership answer (a lost claim or a
/// failed ownership read) — CodeRabbit review, PR #1201.
pub(in crate::ai::workers) enum ZoningFailure {
    /// The worker has no right to spend on this job: the claim is gone
    /// (`Conflict`) or the ownership read itself failed (any other error).
    /// `segment_with_optional_zones` propagates it as the error it is.
    Ownership(DomainError),
    /// The pass itself is unavailable — rendering, provider, budget, or a
    /// rejected answer. Fail-open by contract.
    Unavailable(DomainError),
}

/// Classify an error the zoning pass got from anything BESIDES the ownership
/// guard: a `Conflict` is the adapter's own lost-claim verdict and stays
/// non-fail-open (CodeRabbit review, PR #1018); everything else is "the helper
/// is unavailable".
fn zoning_failure(error: DomainError) -> ZoningFailure {
    if matches!(&error, DomainError::Conflict { .. }) {
        ZoningFailure::Ownership(error)
    } else {
        ZoningFailure::Unavailable(error)
    }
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
            if crate::ai::heartbeat::claim_lost(heartbeat.as_ref()) {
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
    pub(in crate::ai::workers) async fn open_chunk_set(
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
            prompt_hash: crate::ai::chunk_store::prompt_hash(effective_prompt),
            chunker_version: breakdown_core::ai::preview::CHUNKER_VERSION,
            // ADR-041 D7 (issue #958): a different structure extractor cuts
            // different chunk boundaries, so a stored prefix must never resume
            // across two of them.
            parser_fingerprint: self.extractor.parser_fingerprint().to_owned(),
            // ADR-041 D7 (issue #959): the accepted zone/anchor plan is part of
            // what a chunk *is*, so a changed plan (another pass accepting
            // different page zones or cut anchors) invalidates the stored
            // prefix exactly like a changed parser does.
            structural_plan_digest: crate::ai::chunk_store::structural_plan_digest(&segmented.plan),
        };
        let key = crate::ai::chunk_store::fingerprint_key(&fingerprint);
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
    /// Fail-open has exactly ONE exception: the ownership guard. A lost claim
    /// (`Conflict`) or a **failed ownership read** — the queue contract says an
    /// `Err` from `claim_is_held` is neither proof of the claim nor proof of
    /// its loss — propagates instead of being absorbed by the widened fallback
    /// (CodeRabbit review, PR #1018 and PR #1201). Misreading a database error
    /// as "the zoning helper is unavailable" would complete the import with
    /// widened segmentation instead of retrying the read.
    pub(in crate::ai::workers) async fn segment_with_optional_zones(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        pdf_bytes: &[u8],
        document: &breakdown_core::ai::StructuredDocument,
        heartbeat: Option<&crate::ai::heartbeat::LeaseHeartbeat>,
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
            // An ownership failure is NOT a fail-open condition (CodeRabbit
            // review, PR #1018 and PR #1201): a lost claim means the new owner
            // is already redoing the work, and a failed ownership read is a
            // database error to retry — not evidence the helper is unavailable.
            Err(ZoningFailure::Ownership(error)) => return Err(error),
            Err(ZoningFailure::Unavailable(error)) => {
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
    pub(in crate::ai::workers) async fn detect_zones_with_vlm(
        &self,
        job: &AiImportJob,
        worker_id: &str,
        pdf_bytes: &[u8],
        document: &breakdown_core::ai::StructuredDocument,
        heartbeat: Option<&crate::ai::heartbeat::LeaseHeartbeat>,
    ) -> Result<breakdown_core::ai::ZoneLabelAnswer, ZoningFailure> {
        let Some(vision) = self.vision.as_ref() else {
            return Err(ZoningFailure::Unavailable(DomainError::validation(
                "no vision slot configured for the structural-zoning pass",
            )));
        };
        let page_count = document.page_count();
        let max_pages = max_zoning_pages_from_env();
        if page_count > max_pages {
            return Err(ZoningFailure::Unavailable(DomainError::validation(
                format!(
                    "document has {page_count} pages, more than AI_IMPORT_MAX_ZONING_PAGES ({max_pages}); \
                 the VLM zoning pass is skipped"
                ),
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
                .await
                .map_err(zoning_failure)?;
            rendered_total = rendered_total.saturating_add(rendered.png_bytes.len());
            if rendered_total > max_rendered_total {
                return Err(ZoningFailure::Unavailable(DomainError::validation(
                    format!(
                        "rendered zoning pages exceed the document-wide byte ceiling \
                     ({rendered_total} > {max_rendered_total})"
                    ),
                )));
            }
            // `render_page` awaited, so another worker may own the job by now —
            // stop BEFORE the paid request instead of buying a page for a job
            // this worker no longer holds (same rule as the schedule path).
            // The guard's failure is NOT absorbed by the zoning fallback: a lost
            // claim or a failed ownership read both mean this worker may not
            // continue with the document (issue #1188, PR #1201 review).
            ensure_claim_holds(self.queue.as_ref(), heartbeat, job.id, worker_id)
                .await
                .map_err(ZoningFailure::Ownership)?;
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
            // Issue #1205: the client awaits the last ownership guard after
            // its breaker read and immediately before the billable request, so
            // a lease that lapsed during that wait costs no page.
            let claim = JobClaimGuard {
                queue: self.queue.as_ref(),
                heartbeat,
                job_id: job.id,
                worker_id,
            };
            let outcome = match vision
                .client
                .chat_vision_zone_labels_guarded(&request, Some(&claim))
                .await
            {
                Ok(outcome) => outcome,
                // Issue #1202 review: a guard error is NOT a provider error.
                // A failed ownership read (`ServiceUnavailable` et al.) must
                // propagate through `ZoningFailure::Ownership`, never widen the
                // deterministic segmentation as an unavailable helper would.
                // Its separately carried usage is still persisted first.
                Err(GuardedCallError::Guard { error, usage }) => {
                    if !usage.is_empty() {
                        append_zoning_usage(
                            self.queue.as_ref(),
                            self.previews.usage_spool(),
                            job,
                            worker_id,
                            vision.provider,
                            &vision.model,
                            &usage,
                        )
                        .await;
                    }
                    return Err(ZoningFailure::Ownership(error));
                }
                Err(GuardedCallError::Provider(error)) => {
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
                    return Err(zoning_failure(error));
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

    pub(in crate::ai::workers) fn start_heartbeat(
        &self,
        id: AiImportJobId,
        worker_id: &str,
    ) -> Option<LeaseHeartbeat> {
        let lease = self.queue.lease_window()?;
        LeaseHeartbeat::start(Arc::clone(&self.queue), id, worker_id, lease)
    }

    pub(in crate::ai::workers) async fn fail(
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
