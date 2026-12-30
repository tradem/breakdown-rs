// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::schedule_apply::{AppliedDay, DayDraft, derive_id};
use crate::ai::workers::apply_worker::{
    AppliedRowState, ApplyWorker, BeatAttempt, BeatDispatch, ChainStep, Figure, OutfitDispatch,
    OutfitPieceDispatch, ReservedEpisodeDraft, ReservedSceneDraft, RowApplyContext,
    RowApplyOutcome, RowDayLink, RowProgress, UuidVersion, beat_address, ordinal_of,
    planned_details, unapplied,
};
use breakdown_core::ai::{
    AiImportJobId, AiImportMapping, AiImportMappingRepository, AiImportQueue, ApplyMapping,
    ApplyMappingDecision, ApplyProgress, ApplyRunId, PRIMARY_ORDINAL, PlannedEpisode,
    PlannedShootingDay, SceneApplyCommand, SceneApplyPlan, ScriptContext, UnappliedOutfitReason,
    character_mapping_ref, draft_row_ref, mapping_kind, scene_beat_lanes,
};
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::shared::{EpisodeId, LexicalSortKey, ProjectId, UserId};
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use std::collections::HashMap;
use std::time::Instant;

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
    pub(in crate::ai::workers) async fn note_row_completed(&self, progress: &RowProgress<'_>) {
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
    pub(in crate::ai::workers) async fn publish_apply_progress(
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
    pub(in crate::ai::workers) async fn apply_row(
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
                        // Non-audit idempotency read: a confirmed beat mapping
                        // already carries the aggregate version this loop needs.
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
    pub(in crate::ai::workers) async fn resolved_decisions(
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
    pub(in crate::ai::workers) async fn apply_scene_row(
        &self,
        actor: UserId,
        preview_id: AiImportJobId,
        episode_id: EpisodeId,
        project_id: Option<ProjectId>,
        row: &SceneApplyPlan,
    ) -> Result<(UuidVersion, AppliedRowState), DomainError> {
        let draft_ref = row.draft_ref.clone();
        // Non-audit idempotency read: a confirmed scene mapping means this row
        // already applied, so the retry returns the stored id/version.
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
}
