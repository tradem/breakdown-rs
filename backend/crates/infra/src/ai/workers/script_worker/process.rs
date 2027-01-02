// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::provider_health::is_breaker_open;
use crate::ai::workers::apply_worker::validate_chunk_count;
use crate::ai::workers::decision::{
    DecisionResolution, compute_cost_snapshot, decision_cost_input, decision_telemetry,
};
use crate::ai::workers::job_ops::resolved_reasoning_effort;
use crate::ai::workers::provider_gate::ProviderGate;
use crate::ai::workers::retry::{JobClaimGuard, ensure_claim_holds, retry_chat};
use crate::ai::workers::script_worker::ScriptImportWorker;
use crate::ai::workers::script_worker::fold::{
    RepairableField, bounded_dropped_name, fill_repairable_fields, fold_chunk_rows,
    missing_repairable_fields, needs_summary, retained_scene_number, retry_row_for,
    source_text_len, summary_signals,
};
use crate::ai::workers::usage::{
    append_billed_calls_with_retry, attributed, attributed_billable, combined_decision_usage,
    drain_usage_spool, hold_job, record_attempt_usage, record_decision_usage, trial_pending,
};
use breakdown_core::ai::{
    AiImportJob, AiImportProgress, AiImportQueue, AiImportStage, BilledCall, BilledComponent,
    DocumentKind, DocumentStructureExtractor, DraftScene, ExistingSeasonCharacter, LlmCallUsage,
    LlmChatRequest, LlmClient, SceneNeighbors, ScriptContext, SegmentedScript, StoredChunk,
    Telemetry, TelemetryApplyState, UNCERTAINTY_FIELD_CHARACTERS, UNCERTAINTY_FIELD_SCENE_NUMBER,
    UNCERTAINTY_FIELD_SUMMARY, Uncertainty, UncertaintyKind, UsageAccumulator,
    block_body_states_action, block_body_states_prose, category_conflict_uncertainties,
    ensure_unique_draft_refs, has_summary, neighbor_brackets, normalize_kerning,
    parse_location_from_heading, parse_script_day, recover_declared_cast,
    recover_unplaced_declared_cast, render_document_context, resolve_character_category,
    resolve_outfit_character_refs, sanitize_meta_summary, stable_draft_ref,
    verify_draft_characters, verify_draft_outfits_with_normalized, zero_dialogue_generic_roles,
};
use breakdown_core::error::DomainError;
use serde_json::to_vec;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

impl<Q, C, E> ScriptImportWorker<Q, C, E>
where
    Q: AiImportQueue + 'static,
    C: LlmClient + 'static,
    E: DocumentStructureExtractor + 'static,
{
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
        // CodeRabbit review, PR #1201: a failed earlier attempt records the
        // Decision-Model calls it already paid for on the ledger with the
        // Decision component. Those entries belong to the decision accumulator
        // (and its own rate card), never to the extraction seed — but only while
        // the same decision pair is still configured to price them; an entry
        // from a changed or now-unavailable Decision Model stays in the
        // extraction groups, priced by the pair that actually billed it.
        let decision_pair = self
            .decision
            .as_ref()
            .and_then(DecisionResolution::pass)
            .map(|pass| (pass.provider, pass.model.clone()));
        let (prior_decision, prior_extraction): (Vec<BilledCall>, Vec<BilledCall>) =
            prior_calls.into_iter().partition(|call| {
                call.component == BilledComponent::Decision
                    && decision_pair.as_ref().is_some_and(|(provider, model)| {
                        call.provider == *provider && call.model == *model
                    })
            });
        extraction_usage.record_all(&BilledCall::usages(&prior_extraction));
        // The prior Decision-component entries are few and are only merged into
        // the completion snapshot; `decision_usage` itself stays THIS attempt's
        // calls, so the failure path never re-persists an earlier attempt's
        // entries under a fresh key (CodeRabbit review, PR #1201 round 3).
        let mut prior_decision_usage = UsageAccumulator::default();
        prior_decision_usage.record_all(&BilledCall::usages(&prior_decision));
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
        let mut decision_scoring = crate::ai::decision_scoring::ScoringReport::default();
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
        crate::ai::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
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
        // retries. Built once and borrowed: it reads the live heartbeat flag and
        // the job row (issue #1188), so the answer is always the current one.
        let claim = JobClaimGuard {
            queue: self.queue.as_ref(),
            heartbeat: heartbeat.as_ref(),
            job_id: job.id,
            worker_id,
        };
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
            // Issue #1190: an unreadable trial status (`None`) is still in play,
            // so it is re-read too; only a known non-holder (`Some(false)`) skips
            // the read.
            if gate.trial != Some(false) {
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
            ensure_claim_holds(self.queue.as_ref(), heartbeat.as_ref(), job.id, worker_id).await?;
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
                        ensure_claim_holds(
                            self.queue.as_ref(),
                            heartbeat.as_ref(),
                            job.id,
                            worker_id,
                        )
                        .await?;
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
                            if gate.trial != Some(false) {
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
                            ensure_claim_holds(
                                self.queue.as_ref(),
                                heartbeat.as_ref(),
                                job.id,
                                worker_id,
                            )
                            .await?;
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
                                        ensure_claim_holds(
                                            self.queue.as_ref(),
                                            heartbeat.as_ref(),
                                            job.id,
                                            worker_id,
                                        )
                                        .await?;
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
                                Err(mut failure) => {
                                    // Issue #1092: a lost claim ends the WHOLE
                                    // attempt, not just this repair. The repair
                                    // is best-effort only towards the provider;
                                    // towards the claim it is not — the job may
                                    // already belong to another worker. Stopping
                                    // here is what keeps the next chunk from
                                    // being bought at all.
                                    //
                                    // Issue #1202 review: completed paid
                                    // responses still reach accounting before the
                                    // abandon. `record_attempt_usage` appends to
                                    // the owner-fenced row (works while the row
                                    // still names this worker) and parks the
                                    // usage in the durable spool when another
                                    // owner or a DB outage rejects the append.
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
                        let scoring = crate::ai::decision_scoring::score_script_chunk(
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
                    // new owner (issue #222).
                    //
                    // Issue #1202 review: the requests already billed still
                    // reach accounting BEFORE the abandon. An expired lease that
                    // still names this worker accepts the owner-fenced ledger
                    // append; when another owner already holds the row the
                    // append is fence-rejected and the usage spool keeps the
                    // entry for the new owner's next attempt to drain.
                    if failure.claim_lost {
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
                crate::ai::workers::publish_progress(&*self.queue, job.id, worker_id, &progress)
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
        let continuity = match crate::ai::outfit_continuity::run_outfit_continuity_pass(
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
            // Issue #1188: the same ownership question as every other paid call
            // — the job row decides, not the stale heartbeat flag. The guard's
            // verdict travels as its own result (CodeRabbit review, PR #1201):
            // a confirmed lost claim stops the pass, while a failed ownership
            // read fails the attempt retryably instead of masquerading as a
            // lost claim.
            || {
                Box::pin(crate::ai::workers::retry::ensure_claim_holds(
                    self.queue.as_ref(),
                    heartbeat.as_ref(),
                    job.id,
                    worker_id,
                ))
            },
        )
        .await
        {
            Ok(report) => report,
            Err(error) => {
                // CodeRabbit review, PR #1201: the failed ownership read is
                // retryable, but this attempt has already paid for
                // Decision-Model calls — the chunk scoring requests and the
                // Pass-2 requests that succeeded before the read failed. Those
                // live only in `decision_usage`, so record them on the ledger
                // with the Decision component BEFORE propagating: the next
                // attempt seeds its decision accumulator from them and prices
                // them with the Decision Model's own rate card instead of
                // dropping the paid calls for good.
                record_decision_usage(
                    self.queue.as_ref(),
                    self.previews.usage_spool(),
                    job.id,
                    worker_id,
                    self.decision.as_ref(),
                    // THIS attempt's calls only: `decision_usage` never carries
                    // a previous attempt's seeded entries (CodeRabbit review,
                    // PR #1201 round 3).
                    &decision_usage.per_call,
                    Uuid::now_v7(),
                )
                .await;
                return Err(error);
            }
        };

        // Storing boundary (issue #664): the last visibility gap is the
        // preview upload, not a silent stall at "extracting".
        progress.stage = AiImportStage::StoringPreview;
        progress.chunk = Some(chunk_count);
        crate::ai::workers::publish_progress(&*self.queue, job.id, worker_id, &progress).await?;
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
                            // requests are priced with this worker's pair. The
                            // Decision-component prior entries were lifted into
                            // the decision accumulator above (CodeRabbit review,
                            // PR #1201), so they are not priced a second time
                            // here.
                            &prior_extraction,
                            &attributed(self.provider, &self.model, &attempt_calls),
                            // Both components, each with its own rate card
                            // (issue #768); the decision accumulator merges the
                            // calls earlier attempts recorded on the ledger with
                            // this attempt's own (PR #1201).
                            decision_cost_input(
                                self.decision.as_ref(),
                                combined_decision_usage(&prior_decision_usage, &decision_usage),
                            ),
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
}
