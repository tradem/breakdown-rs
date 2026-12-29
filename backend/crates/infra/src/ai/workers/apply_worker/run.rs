// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use super::{
    APPLY_ROW_CONCURRENCY, ApplyScriptRequest, ApplyWorker, RowApplyContext, RowApplyOutcome,
    RowProgress, ScriptApplyResult, record_applied_episode, row_needs_a_source_outfit,
};
use crate::ai::mapping_metrics::scope_mapping_writes;
use breakdown_core::ai::{
    AiImportMappingRepository, AiImportQueue, ApplyGateError, ApplyProgress, ApplyRunId,
    ApplyStage, PlannedShootingDay, ReviewerDecisions, SceneApplyPlan, plan_scene_apply,
    scene_completeness,
};
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::{
    AI_IMPORT_APPLY_MISSING_EPISODE_GROUP, AI_IMPORT_APPLY_MISSING_MAPPING,
    AI_IMPORT_APPLY_MISSING_SHOOTING_DAY_GROUP, AI_IMPORT_APPLY_UNKNOWN_CONTINUITY_CANDIDATE,
};
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::shared::LexicalSortKey;
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ai::workers::apply_heartbeat::ApplyRunHeartbeat;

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
    /// The actual script apply (see [`Self::apply_script`] for the public
    /// entry point).
    pub(in crate::ai::workers) async fn run_script_apply(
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
        // row was cache-served.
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
}
