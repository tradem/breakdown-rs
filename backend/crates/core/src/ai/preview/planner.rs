// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::apply_plan::{
    ApplyGateError, ApplyMapping, ApplyMappingDecision, CharacterApplyPlan, ContinuationPlan,
    EpisodeTarget, OfferedContinuityGap, OutfitApplyPlan, PieceApplyPlan, PlannedEpisode,
    PlannedShootingDay, SceneApplyCommand, SceneApplyPlan, ScriptApplyPlan, UnappliedOutfit,
    UnappliedOutfitReason, ensure_script_applyable,
};
use crate::ai::preview::characters::{character_identity, names_a_figure};
use crate::ai::preview::continuity::{
    OutfitContinuityCandidate, OutfitContinuitySelection, ReviewerDecisions, draft_row_ref,
    resolve_category, resolve_continuation, validate_continuity_selections,
};
use crate::ai::preview::markers::{DraftEpisode, DraftShootingDay};
use crate::ai::preview::types::{DraftOutfitProvenance, ScriptContext};
use crate::ai::views::AiImportJobId;
use crate::character::category::CharacterCategory;
use crate::scene::commands::{CreateScene, UpdateSceneDetails};
use crate::scene::events::SceneSource;
use crate::shared::{EpisodeId, ProjectId};
use std::collections::HashMap;
use uuid::Uuid;

/// Plan the apply of one reviewed script preview.
///
/// A row yields its **scene** command, the **figures** it names and the
/// **outfits** of those figures, in that dispatch order: an outfit belongs to a
/// figure the same row planned (spec `ai-costume-extraction`), so the
/// prerequisite is planned first and the worker never has to look one up. Each
/// outfit carries its own constituent pieces, which the worker creates before
/// the outfit itself.
pub fn plan_scene_apply(
    preview: &ScriptContext,
    mappings: &[ApplyMapping],
    episode_id: EpisodeId,
    project_id: Option<ProjectId>,
    preview_id: AiImportJobId,
    decisions: &ReviewerDecisions<'_>,
) -> Result<ScriptApplyPlan, ApplyGateError> {
    let ReviewerDecisions {
        episode_groups,
        shooting_days,
        acknowledged_uncertainties: acknowledged,
        categories,
        continuity_selections,
    } = *decisions;
    ensure_script_applyable(preview, acknowledged)?;
    // A continuity selection the preview does not offer refuses the whole plan
    // (client bug), so the validated list is what the row loop reads.
    let continuations = validate_continuity_selections(preview, continuity_selections)?;
    // Issue #1045: record what was OFFERED, not just what was chosen. An
    // unselected gap leaves no outfit and therefore no `UnappliedOutfit` row, so
    // without this list a figure the extraction never dressed is indistinguish-
    // able from a figure the reviewer deliberately left undressed.
    let offered_gaps = offered_continuity_gaps(preview, &continuations);
    // Preview-derived beat positions (design D3, review finding): a beat's
    // mapping address is the figure's position in the IMMUTABLE preview — every
    // earlier outfit of that figure counts, whatever its review decision or
    // attribution. Deriving it from the plan would shift the position as soon as
    // the reviewer accepts an outfit they rejected before, and the shifted row
    // would then find the OTHER row's confirmed mapping row and silently get no
    // beat. Same doctrine as the piece offsets below.
    let mut beat_ordinals: HashMap<(usize, usize), usize> = HashMap::new();
    {
        let mut figure_cursor: HashMap<String, usize> = HashMap::new();
        for (row_index, draft) in preview.scenes.iter().enumerate() {
            for (outfit_index, outfit) in draft.outfits.iter().enumerate() {
                let next = figure_cursor
                    .entry(character_identity(&outfit.character_name))
                    .or_insert(0);
                beat_ordinals.insert((row_index, outfit_index), *next);
                *next += 1;
            }
        }
    }
    let mut plan = ScriptApplyPlan {
        offered_gaps,
        ..ScriptApplyPlan::default()
    };

    for (index, draft) in preview.scenes.iter().enumerate() {
        let draft_ref = draft_row_ref(draft, index);
        let mapping = mappings
            .iter()
            .find(|mapping| mapping.draft_ref == draft_ref)
            .ok_or_else(|| ApplyGateError::MissingMapping(draft_ref.clone()))?;
        // A row with episode metadata is resolved against the request's group
        // targets; a group the request forgot is a client bug, not a default.
        // Everything else — no metadata, ungroupable metadata, and every
        // `Update` decision — applies to the explicitly picked target episode.
        //
        // The `Update` exclusion is not cosmetic (CodeRabbit review): updating a
        // scene changes its details only, so the scene keeps the episode it is
        // already in. Planning the row against the group's episode would make
        // the applied-episode summary name an episode the scene does not live
        // in.
        let group_ref = match mapping.decision {
            ApplyMappingDecision::Update { .. } => None,
            ApplyMappingDecision::Create => {
                draft.episode.as_ref().and_then(DraftEpisode::group_key)
            }
        };
        let episode = group_ref
            .map(|group_ref| {
                let group = episode_groups
                    .iter()
                    .find(|group| group.episode_ref == group_ref)
                    .ok_or_else(|| ApplyGateError::MissingEpisodeGroup(group_ref.clone()))?;
                match &group.target {
                    EpisodeTarget::Existing { episode_id } => {
                        Ok(PlannedEpisode::Existing(*episode_id))
                    }
                    EpisodeTarget::Create { number, name } => Ok(PlannedEpisode::New {
                        episode_ref: group_ref,
                        number: *number,
                        name: name.clone(),
                    }),
                }
            })
            .transpose()?
            .unwrap_or(PlannedEpisode::Existing(episode_id));
        // A row with day metadata is resolved against the request's day
        // decisions; a group the request forgot is a client bug, not a
        // default (mirrors the episode-group rule above). Everything else —
        // no metadata, ungroupable metadata, and every rejected group —
        // applies unscheduled (issue #706).
        let shooting_day = draft
            .shooting_day
            .as_ref()
            .and_then(DraftShootingDay::group_key)
            .map(|day_ref| {
                let plan = shooting_days
                    .iter()
                    .find(|plan| plan.day_ref == day_ref)
                    .ok_or_else(|| ApplyGateError::MissingShootingDayGroup(day_ref.clone()))?;
                if plan.accepted {
                    Ok(PlannedShootingDay::Group {
                        day_ref,
                        label: draft
                            .shooting_day
                            .as_ref()
                            .and_then(DraftShootingDay::display_label),
                        score: draft.shooting_day.as_ref().and_then(|day| day.score),
                    })
                } else {
                    Ok(PlannedShootingDay::None)
                }
            })
            .transpose()?
            .unwrap_or(PlannedShootingDay::None);
        let details = draft.scene_details();
        let scene = match mapping.decision {
            ApplyMappingDecision::Create => SceneApplyCommand::Create(CreateScene {
                id: Uuid::now_v7(),
                // Placeholder for `PlannedEpisode::New` rows — dispatch
                // resolves the created episode's id and ignores this field.
                episode_id: match &episode {
                    PlannedEpisode::Existing(episode_id) => *episode_id,
                    PlannedEpisode::New { .. } => episode_id,
                },
                project_id,
                details,
                // Planned by the AI apply, so the provenance is AI-extracted;
                // the document id is the import job id, the draft ref the
                // external_ref (mirrors `ApplyWorker::create_scene_reserved`).
                source: SceneSource::AiExtracted {
                    document_id: preview_id.as_uuid(),
                    external_ref: Some(draft_ref.clone()),
                    confidence: None,
                },
            }),
            ApplyMappingDecision::Update {
                aggregate_id,
                version,
            } => SceneApplyCommand::Update(UpdateSceneDetails {
                id: aggregate_id,
                details,
                project_id,
                version,
            }),
        };

        // A row that names no figure plans none (the "Block 100 / Tag 1" outline
        // case), and a name written twice inside one row is still one figure.
        let mut characters: Vec<CharacterApplyPlan> = Vec::with_capacity(draft.characters.len());
        for (ordinal, character) in draft.characters.iter().enumerate() {
            let name = &character.name;
            // A value that cannot identify a figure plans no figure (issue
            // #1080). The preview boundary already dropped it and reported it as
            // a `DroppedRow` uncertainty, so this is the backstop for a preview
            // STORED before that guard existed: a stored preview is immutable
            // and re-appliable, and the debris must not become a `Character`
            // either way.
            if !names_a_figure(name) {
                continue;
            }
            let identity = character_identity(name);
            // The same figure is often named by several rows. A later
            // non-default classification corrects an earlier grounded
            // default: the cast section is document-global evidence the
            // first row simply lacked (CodeRabbit #692 — first-wins alone
            // would freeze a default the document later refines). Among
            // differing non-default signals the first one wins,
            // deterministic; the reviewer corrects it in the Cast screen
            // (#678).
            if let Some(known) = characters
                .iter_mut()
                .find(|known| known.identity == identity)
            {
                if known.category == CharacterCategory::default()
                    && character.category != CharacterCategory::default()
                {
                    known.category = character.category;
                }
                continue;
            }
            characters.push(CharacterApplyPlan {
                ordinal,
                name: name.clone(),
                identity,
                category: character.category,
            });
        }

        // An outfit belongs to a figure of THIS row. Extraction already rejects
        // an unattributable outfit, so an unmatched name here means a preview
        // that never went through `verify_draft_outfits`: report it instead of
        // creating a look that has nothing to belong to.
        //
        // Pieces are numbered row-flat across every outfit of the row: two
        // figures may legitimately wear the same garment (`OP-Schuhe`), and a
        // per-outfit ordinal would collapse them onto one `piece` mapping row.
        //
        // The per-outfit start offset is computed from the IMMUTABLE preview,
        // before any decision or attribution filter. The ordinal IS the
        // idempotency key (`(preview_id, draft_ref, 'piece', ordinal)`), and
        // `derive_id` hashes it — so numbering only accepted, attributable
        // outfits would renumber every later outfit whenever the reviewer
        // accepts (or a retry re-derives) a different set: a re-apply that
        // accepts a previously rejected outfit would find the next outfit's
        // confirmed mapping row and bind THAT piece to this look, duplicating
        // the other one. The preview is immutable, so its own numbering is the
        // only stable key.
        let piece_offsets: Vec<usize> = draft
            .outfits
            .iter()
            .scan(0usize, |next, outfit| {
                let start = *next;
                *next += outfit
                    .pieces
                    .iter()
                    .filter(|piece| !piece.name.trim().is_empty())
                    .count();
                Some(start)
            })
            .collect();
        let mut outfits: Vec<OutfitApplyPlan> = Vec::with_capacity(draft.outfits.len());
        for (ordinal, outfit) in draft.outfits.iter().enumerate() {
            if !mapping.outfit_accepted(ordinal) {
                continue;
            }
            let identity = character_identity(&outfit.character_name);
            let Some(character) = characters.iter().find(|known| known.identity == identity) else {
                plan.unapplied_outfits.push(UnappliedOutfit {
                    draft_ref: draft_ref.clone(),
                    ordinal,
                    character_name: outfit.character_name.clone(),
                    name: outfit.name.clone(),
                    reason: UnappliedOutfitReason::CharacterNotPlanned,
                    detail: None,
                });
                continue;
            };
            // Pass 2 continuation (design D3): this row creates NOTHING — the
            // look already exists in the source row and the apply only adds the
            // beat. The source is resolved here, from the immutable preview, so
            // the worker dispatches against a mapping key it never re-derives.
            let continuation = if outfit.origin.is_continuation() {
                // A continuation's source lives in its provenance; a missing one
                // is reported, never guessed.
                let source = outfit
                    .provenance
                    .as_ref()
                    .and_then(DraftOutfitProvenance::continuation_source);
                if let Some(continuation) = source.and_then(|(source_draft_ref, _)| {
                    resolve_continuation(preview, source_draft_ref, &identity)
                }) {
                    Some(continuation)
                } else {
                    let source_draft_ref = source
                        .map_or_else(|| "<missing>".to_owned(), |(source, _)| source.to_owned());
                    plan.unapplied_outfits.push(UnappliedOutfit {
                        draft_ref: draft_ref.clone(),
                        ordinal,
                        character_name: outfit.character_name.clone(),
                        name: outfit.name.clone(),
                        reason: UnappliedOutfitReason::ContinuityUnresolved,
                        detail: Some(format!(
                            "source row {source_draft_ref} carries no outfit for this figure"
                        )),
                    });
                    continue;
                }
            } else {
                None
            };
            let mut next_piece_ordinal = piece_offsets[ordinal];
            let pieces = if continuation.is_some() {
                // A continued look owns no garments of its own.
                Vec::new()
            } else {
                outfit
                    .pieces
                    .iter()
                    .filter(|piece| !piece.name.trim().is_empty())
                    .map(|piece| {
                        let piece_ordinal = next_piece_ordinal;
                        next_piece_ordinal += 1;
                        PieceApplyPlan {
                            ordinal: piece_ordinal,
                            outfit_ordinal: ordinal,
                            name: piece.name.trim().to_owned(),
                            category_id: resolve_category(
                                categories,
                                piece.category_hint.as_deref(),
                            ),
                            category_hint: piece.category_hint.clone(),
                            notes: piece
                                .description
                                .as_deref()
                                .map(str::trim)
                                .filter(|text| !text.is_empty())
                                .map(str::to_owned),
                        }
                    })
                    .collect()
            };
            outfits.push(OutfitApplyPlan {
                ordinal,
                character_identity: character.identity.clone(),
                character_name: character.name.clone(),
                name: outfit.name.trim().to_owned(),
                notes: outfit
                    .notes
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned),
                source_quote: outfit.source_quote.clone(),
                pieces,
                continuation,
                beat_ordinal: beat_ordinals
                    .get(&(index, ordinal))
                    .copied()
                    .unwrap_or_default(),
                from_continuity_selection: false,
            });
        }

        // ── Reviewer-resolved wardrobe gaps ──
        // A gap has no extracted outfit, so the reviewer's pick synthesizes the
        // row. Its address is NOT a rank among the selections — that shifts when
        // the reviewer adds or drops another selection of the same row. The
        // figure's position in the draft's own character list is immutable and
        // unique per figure within the row, and the synthetic rows carry their
        // own mapping kinds, so they can never collide with an extracted row.
        for selection in continuations.get(&index).into_iter().flatten().copied() {
            let identity = selection.character_identity.clone();
            let resolved: Option<(String, String, Option<ContinuationPlan>)> =
                match selection.candidate {
                    OutfitContinuityCandidate::Continued => crate::ai::continuity::prior_outfit(
                        preview, index, &identity,
                    )
                    .and_then(|prior| {
                        let source_ref = draft_row_ref(prior.scene, prior.scene_index);
                        resolve_continuation(preview, &source_ref, &identity).map(|plan| {
                            (
                                prior.outfit.name.trim().to_owned(),
                                prior.outfit.source_quote.clone(),
                                Some(plan),
                            )
                        })
                    }),
                    OutfitContinuityCandidate::Inferred => {
                        crate::ai::continuity::context_look_name(draft)
                            .map(|name| (name, String::new(), None))
                    }
                };
            // The figure's position in the draft's own character list — the
            // immutable address of a request-carried row.
            let draft_ordinal = characters
                .iter()
                .find(|known| known.identity == identity)
                .map_or_default(|known| known.ordinal);
            let Some((name, source_quote, continuation)) = resolved else {
                plan.unapplied_outfits.push(UnappliedOutfit {
                    draft_ref: draft_ref.clone(),
                    ordinal: draft_ordinal,
                    character_name: identity,
                    name: String::new(),
                    reason: UnappliedOutfitReason::ContinuityUnresolved,
                    detail: Some(
                        "the selected candidate is no longer derivable from the preview".to_owned(),
                    ),
                });
                continue;
            };
            let Some(character) = characters.iter().find(|known| known.identity == identity) else {
                plan.unapplied_outfits.push(UnappliedOutfit {
                    draft_ref: draft_ref.clone(),
                    ordinal: draft_ordinal,
                    character_name: identity,
                    name,
                    reason: UnappliedOutfitReason::CharacterNotPlanned,
                    detail: None,
                });
                continue;
            };
            outfits.push(OutfitApplyPlan {
                ordinal: draft_ordinal,
                character_identity: character.identity.clone(),
                character_name: character.name.clone(),
                name,
                notes: None,
                source_quote,
                pieces: Vec::new(),
                continuation,
                beat_ordinal: draft_ordinal,
                from_continuity_selection: true,
            });
        }

        plan.scenes.push(SceneApplyPlan {
            draft_ref,
            episode,
            shooting_day,
            // Issue #722: the row's hybrid scene score becomes the applied
            // scene's `SceneSource::AiExtracted.confidence` — `None` stays
            // honest `None` (no decision model / failed scoring pass).
            confidence: draft.scene_score,
            scene,
            characters,
            outfits,
        });
    }
    // Issue #677 (CodeRabbit #692): the same figure is often named by several
    // rows, and the cast section is document-global evidence. Reconcile the
    // per-row classifications preview-wide by identity: a later non-default
    // signal corrects an earlier grounded default; among differing
    // non-default signals the first one wins — deterministic, and the
    // reviewer corrects it in the Cast screen (#678). The dispatch reads the
    // plan, so the reconciled category is what every row's figure gets.
    let mut resolved_categories: std::collections::HashMap<String, CharacterCategory> =
        std::collections::HashMap::new();
    for scene in &plan.scenes {
        for character in &scene.characters {
            let entry = resolved_categories
                .entry(character.identity.clone())
                .or_insert(character.category);
            if *entry == CharacterCategory::default()
                && character.category != CharacterCategory::default()
            {
                *entry = character.category;
            }
        }
    }
    for scene in &mut plan.scenes {
        for character in &mut scene.characters {
            if let Some(category) = resolved_categories.get(&character.identity) {
                character.category = *category;
            }
        }
    }

    Ok(plan)
}

/// Record the preview's continuity gaps for the plan's completeness report
/// (issue #1045): the offered candidate kinds plus whether the request resolved
/// the gap.
///
/// The candidate list comes from [`crate::ai::continuity::continuity_candidates`] —
/// the same derivation `validate_continuity_selections` accepts a selection
/// against — so the report can never advertise a candidate the apply would
/// refuse. `resolved` is read off the validated selection map rather than the
/// raw request, so a selection the gate rejected can never be reported as a
/// resolution.
pub(super) fn offered_continuity_gaps(
    preview: &ScriptContext,
    resolved: &HashMap<usize, Vec<&OutfitContinuitySelection>>,
) -> Vec<OfferedContinuityGap> {
    let gaps = crate::ai::continuity::undressed_cast_gaps(preview);
    let mut offered = Vec::with_capacity(gaps.len());
    // Sweep in scene order so each figure's most recent EARLIER dressed row is
    // known in O(1) — the same prior `validate_continuity_selections` computes,
    // kept as a sweep for the same reason (a per-gap scan is quadratic on the
    // corpus' ~150 gaps).
    let mut dressed: HashMap<String, (usize, usize)> = HashMap::new();
    let mut scene_cursor = 0usize;
    for gap in &gaps {
        while scene_cursor < gap.scene_index {
            for (outfit_index, outfit) in preview.scenes[scene_cursor].outfits.iter().enumerate() {
                dressed.insert(
                    character_identity(&outfit.character_name),
                    (scene_cursor, outfit_index),
                );
            }
            scene_cursor += 1;
        }
        let prior = dressed
            .get(&gap.character_identity)
            .map(
                |(scene_index, outfit_index)| crate::ai::continuity::PriorOutfit {
                    scene_index: *scene_index,
                    scene: &preview.scenes[*scene_index],
                    outfit: &preview.scenes[*scene_index].outfits[*outfit_index],
                },
            );
        let candidates = crate::ai::continuity::continuity_candidates(
            gap,
            prior,
            &preview.scenes[gap.scene_index],
        )
        .into_iter()
        .map(|candidate| {
            if candidate.origin.is_continuation() {
                OutfitContinuityCandidate::Continued
            } else {
                OutfitContinuityCandidate::Inferred
            }
        })
        .collect();
        offered.push(OfferedContinuityGap {
            scene_index: gap.scene_index,
            draft_ref: gap.draft_ref.clone(),
            scene_number: gap.scene_number,
            character_identity: gap.character_identity.clone(),
            character_name: gap.character_name.clone(),
            candidates,
            resolved: resolved.get(&gap.scene_index).is_some_and(|selections| {
                selections
                    .iter()
                    .any(|selection| selection.character_identity == gap.character_identity)
            }),
        });
    }
    offered
}

/// One outfit beat slot of a figure's lane: the outfit in plan order plus
/// its PER-FIGURE position, which is what the `scene_outfit_beat` mapping
/// rows are addressed by (issue #546 §5.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutfitBeatSlot<'a> {
    /// Position of this outfit among the figure's beats of the row,
    /// 0..n-1 in plan order — deliberately NOT the row-flat `ordinal`, which
    /// two figures would collide on.
    pub per_figure_order: usize,
    pub outfit: &'a OutfitApplyPlan,
}

/// One figure's lane of the scene-apply chain: the figure itself plus its
/// outfit beats, filtered from the row's flat outfit list (issue #546
/// §5.8). Pure re-grouping — no extraction behaviour, no LLM call.
#[derive(Debug, Clone)]
pub struct SceneBeatLane<'a> {
    pub character: &'a CharacterApplyPlan,
    /// The figure's outfits of this row, plan order kept, numbered per
    /// figure 0..n-1. An outfit whose identity matches no figure of the row
    /// never appears in any lane — [`ScriptApplyPlan::unapplied_outfits`]
    /// already reported it at plan time.
    pub beats: Vec<OutfitBeatSlot<'a>>,
}

/// Re-group a draft row's flat outfit list into per-figure beat lanes.
///
/// The extraction produces `outfits` flat across all figures with the
/// ordinal as a PER-SCENE position, while `AddOutfitBeat` orders per figure
/// (aggregate-computed `max + 1`) and the beat mapping rows need a
/// collision-free per-figure address. This function is the single place
/// that defines the mapping between the two: filter the row's outfits by
/// the lane figure's identity, keep the plan order, number 0..n-1 per
/// figure.
pub fn scene_beat_lanes(row: &SceneApplyPlan) -> Vec<SceneBeatLane<'_>> {
    row.characters
        .iter()
        .map(|character| {
            let mut per_figure_order = 0usize;
            let beats = row
                .outfits
                .iter()
                .filter(|outfit| outfit.character_identity == character.identity)
                .map(|outfit| {
                    let slot = OutfitBeatSlot {
                        per_figure_order,
                        outfit,
                    };
                    per_figure_order += 1;
                    slot
                })
                .collect();
            SceneBeatLane { character, beats }
        })
        .collect()
}

/// Deterministic, unique and document-traceable reference for a preview row.
///
/// The model's own `draft_ref` is deliberately **not** trusted. Observed live
/// on a 93-page German production script: 55 of 131 preview rows carried an
/// invented placeholder (`scene_1`, `scene_2`, …), and those placeholders are
/// reused across chunks. The apply step resolves a row against its mapping with
/// `mappings.find(|m| m.draft_ref == draft_ref)`, so a repeated reference makes
/// several preview rows resolve to the SAME decision — a silent correctness
/// bug, not a cosmetic one.
///
/// The reference is therefore built from facts the server already owns: the
/// chunk's real heading (which `extract_scenes` read out of the document) and a
/// globally unique scene ordinal. The first scene of a chunk carries the bare
/// heading; further scenes split out of the same chunk are numbered, so
/// multi-scene chunks stay distinguishable without inventing a syntax the
/// model has to guess.
pub fn stable_draft_ref(
    scene_ordinal: usize,
    chunk_heading: &str,
    index_in_chunk: usize,
) -> String {
    let base = format!("{scene_ordinal}. {}", chunk_heading.trim());
    if index_in_chunk == 0 {
        base
    } else {
        format!("{base} ({})", index_in_chunk + 1)
    }
}
