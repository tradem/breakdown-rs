// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::apply_plan::{
    ApplyGateError, ContinuationPlan, EpisodeGroupPlan, ShootingDayPlan,
};
use crate::ai::preview::characters::character_identity;
use crate::ai::preview::schedule::{Uncertainty, UncertaintyAcknowledgement, UncertaintyKind};
use crate::ai::preview::types::{DraftOutfitProvenance, DraftScene, ScriptContext};
use crate::character::category::CharacterCategory;
use crate::shared::CostumeCategoryId;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use utoipa::ToSchema;

/// The canonical `Uncertainty::field` value for the cast-classification
/// concept (issue #826). One string for the whole concept: the script prompt
/// requires the model to use it, and the #695 conflict scan below emits it, so
/// the review panel never shows `category`, `characters.category`,
/// `character_category` and `role_type` as if they were four different
/// questions. The acknowledgement keys on `(scene_index, field)`, so this is
/// also what keeps one doubt from being acknowledged twice.
pub const UNCERTAINTY_FIELD_CHARACTERS: &str = "characters";

/// Per-identity category signals collected across one preview (issue #695).
pub(super) struct CategorySignals {
    /// Scene index where the identity first appeared — the `scene_index` the
    /// conflict uncertainty is attached to, so the #663 acknowledgement flow
    /// can match it by `(scene_index, field)`.
    pub(super) first_scene: usize,
    /// Distinct non-default category slugs in first-seen order. The default
    /// (`main_cast`) is deliberately absent: a non-default classification
    /// already *corrects* the default (see `plan_scene_apply`), so only two
    /// differing non-default signals are a genuine conflict.
    pub(super) slugs: Vec<&'static str>,
}

/// Surface document-global character-category conflicts as blocking
/// `Uncertainty`s (issue #695).
///
/// The extraction classifies per scene block; a conflict — the same figure
/// named under two cast sections with differing non-default categories — is
/// only visible by comparing rows, and the apply plan's reconciliation rule
/// (first non-default wins) would silently hide it. This pure scan collects
/// the per-identity signals across the **whole** document and emits one
/// `Uncertainty` (kind `field_ambiguity`, field
/// [`UNCERTAINTY_FIELD_CHARACTERS`]) per conflicting identity, so the reviewer
/// decides before the apply — with the one-tap acknowledgement of issue #663 as
/// the resolution path.
///
/// `suggested_value` mirrors what the apply plan would pick (the first
/// non-default signal); it is display-only, exactly like every other
/// uncertainty's suggestion.
#[must_use]
pub fn category_conflict_uncertainties(preview: &ScriptContext) -> Vec<Uncertainty> {
    // Insertion-ordered per identity: `Vec` for the order, map for the lookup.
    let mut identities: Vec<String> = Vec::new();
    let mut signals: std::collections::HashMap<String, CategorySignals> =
        std::collections::HashMap::new();
    for (scene_index, scene) in preview.scenes.iter().enumerate() {
        for character in &scene.characters {
            let identity = character_identity(&character.name);
            if identity.is_empty() {
                continue;
            }
            let entry = signals.entry(identity.clone()).or_insert_with(|| {
                identities.push(identity.clone());
                CategorySignals {
                    first_scene: scene_index,
                    slugs: Vec::new(),
                }
            });
            if character.category != CharacterCategory::default() {
                let slug = character.category.as_str();
                if !entry.slugs.contains(&slug) {
                    entry.slugs.push(slug);
                }
            }
        }
    }
    identities
        .iter()
        .filter_map(|identity| {
            let signal = signals.get(identity)?;
            let (first, second) = match (signal.slugs.first(), signal.slugs.get(1)) {
                (Some(first), Some(second)) => (*first, *second),
                // Fewer than two non-default signals: no genuine conflict.
                _ => return None,
            };
            Some(Uncertainty {
                scene_index: signal.first_scene,
                // The canonical field name for the cast-classification concept
                // (issue #826) — the SAME string the script prompt requires the
                // model to use, so a conflict this scan surfaces and a doubt the
                // model raised for the same figure land under one key in the
                // review panel and in the `(scene_index, field)` acknowledgement.
                field: UNCERTAINTY_FIELD_CHARACTERS.to_owned(),
                note: format!(
                    "{identity}: conflicting category signals across rows: {first} vs {second}"
                ),
                suggested_value: Some((*first).to_owned()),
                kind: UncertaintyKind::FieldAmbiguity,
                // Category conflicts carry no wardrobe candidates: the choice
                // the reviewer makes is a cast classification (issue #695).
                candidates: Vec::new(),
            })
        })
        .collect()
}

/// Resolve the OUTLET a continued look really creates its aggregate from.
///
/// Pass 2 can chain continuations (scene 5 continues scene 4, which continues
/// scene 3), but only the row that introduced the look ever creates an
/// `Outfit`. Following the chain to that row keeps the apply a single create plus
/// N beats instead of N-1 empty `Outfit` aggregates (design D3). The walk is
/// bounded by the scene count: a row may only continue an EARLIER row, so a
/// cycle is impossible, and the bound keeps a corrupt preview from looping.
pub(super) fn resolve_continuation(
    preview: &ScriptContext,
    source_draft_ref: &str,
    identity: &str,
) -> Option<ContinuationPlan> {
    let mut current_ref = source_draft_ref.to_owned();
    for _ in 0..preview.scenes.len() {
        let (_, scene) = preview
            .scenes
            .iter()
            .enumerate()
            .find(|(index, scene)| draft_row_ref(scene, *index) == current_ref)?;
        let ordinal = scene
            .outfits
            .iter()
            .position(|outfit| character_identity(&outfit.character_name) == identity)?;
        // Follow the chain through the PROVENANCE: the origin itself is only a
        // wire slug now.
        match scene.outfits[ordinal]
            .provenance
            .as_ref()
            .and_then(DraftOutfitProvenance::continuation_source)
        {
            Some((source_draft_ref, _)) => source_draft_ref.clone_into(&mut current_ref),
            None => {
                return Some(ContinuationPlan {
                    source_draft_ref: current_ref,
                    source_outfit_ordinal: ordinal,
                    character_identity: identity.to_owned(),
                });
            }
        }
    }
    None
}

/// The mapping reference of one draft row, falling back to its position for a
/// row the model left without a reference.
///
/// Shared by the planner and the apply worker: they must resolve a row to the
/// same reference the mapping is keyed by, or a retry would look one row up or
/// down and silently re-dispatch the wrong aggregate.
#[must_use]
pub fn draft_row_ref(draft: &DraftScene, index: usize) -> String {
    if draft.draft_ref.is_empty() {
        format!("scene-{index}")
    } else {
        draft.draft_ref.clone()
    }
}

/// The separator a repeated mapping reference is numbered with (`<ref>#2`).
pub(super) const DRAFT_REF_REPEAT_SEPARATOR: char = '#';

/// Guarantee that no two preview rows share a mapping reference (issue #1097).
///
/// `draft_ref` is a **label** to the preview and a **key** to the apply: the
/// apply refuses a second decision for one reference
/// (`ai-import.apply-duplicate-mapping`), and a client can only send one
/// decision per visible row. A preview whose rows repeat the value is therefore
/// unapplyable *by construction* — deciding every row trips the refusal, and the
/// documented remedy (reload the preview) reproduces the same rows. Measured on
/// `293.pdf`: two rows carried one reference, so the whole document was a dead
/// end for the corpus sweep.
///
/// [`super::planner::stable_draft_ref`] is built to keep the references apart, and the producer
/// has to be right about its ordinal; this pass makes the 1:1 relation between
/// rows and sendable decisions **independent of that**. The first row of a
/// reference keeps it verbatim (that is the value a reviewer may already have
/// seen) and every later row is suffixed `#2`, `#3`, … until it is unused, so a
/// genuinely duplicated *decision* stays a client bug while a duplicated row set
/// never becomes unapplyable.
///
/// Returns how many rows were renamed. A nonzero count is a producer regression —
/// the caller logs it, it is never a normal state. Idempotent: a second pass over
/// its own output renames nothing.
pub fn ensure_unique_draft_refs(rows: &mut [DraftScene]) -> usize {
    let mut seen: HashSet<String> = HashSet::with_capacity(rows.len());
    let mut renamed = 0usize;
    for (index, row) in rows.iter_mut().enumerate() {
        let current = draft_row_ref(row, index);
        let mut candidate = current.clone();
        let mut ordinal = 1usize;
        while !seen.insert(candidate.clone()) {
            ordinal += 1;
            candidate = format!("{current}{DRAFT_REF_REPEAT_SEPARATOR}{ordinal}");
        }
        if candidate != current {
            renamed += 1;
            row.draft_ref = candidate;
        }
    }
    renamed
}

/// The reviewer's request-side plan inputs — bundled so `plan_scene_apply`
/// stays under the `too_many_arguments` lint (an `#[allow]` would violate
/// AGENTS.md §3, cf. `ReservedSceneDraft`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ReviewerDecisions<'a> {
    /// Per-episode-group targets (issue #581).
    pub episode_groups: &'a [EpisodeGroupPlan],
    /// Per-shooting-day-group decisions (issue #706).
    pub shooting_days: &'a [ShootingDayPlan],
    /// Acknowledged blocking uncertainties (issue #663).
    pub acknowledged_uncertainties: &'a [UncertaintyAcknowledgement],
    /// The target season's category vocabulary, resolved at the API edge
    /// (`CostumeCategoryView`), used to turn a piece's `category_hint` into a
    /// category id (CQRS boundary: the write side never reads that projection).
    pub categories: &'a [CategoryVocabularyEntry],
    /// Per-gap continuity resolutions (OpenSpec
    /// `ai-import-decision-outfit-continuity`): the reviewer picked one of the
    /// candidates the preview offered for a wardrobe gap. An unselected gap
    /// stays without an outfit — never with an invented one.
    pub continuity_selections: &'a [OutfitContinuitySelection],
}

/// The reviewer's resolution of ONE wardrobe gap: which of the offered
/// candidates the scene's figure should wear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OutfitContinuitySelection {
    /// Index of the gap scene in [`ScriptContext::scenes`] — the same index the
    /// gap [`Uncertainty`] carries.
    pub scene_index: usize,
    /// The figure's preview-wide identity, as the gap reported it.
    pub character_identity: String,
    /// The candidate the reviewer picked.
    pub candidate: OutfitContinuityCandidate,
}

/// The candidate kinds a gap can offer — at most one of each per gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutfitContinuityCandidate {
    /// Continue the figure's most recent earlier look (Option A).
    Continued,
    /// A look derived from the scene's own location (Option B).
    Inferred,
}

/// Validate the request's continuity selections against the preview's own
/// derivation, and return them grouped by gap scene.
///
/// The preview is immutable, so its candidate list is the only authority: a
/// selection it does not offer is a client bug (stale screen, hand-built
/// request), never a value the server invents a fallback for.
///
/// A request may legitimately select EVERY gap, so the pass is indexed rather
/// than scanned: one map over the gaps, one order-preserving sweep over the
/// preview for the figures' most recent earlier dressed rows, and one set for
/// duplicate detection. Per-selection scans over the preview made a valid
/// maximum-size request quadratic (review finding).
pub(super) fn validate_continuity_selections<'a>(
    preview: &'a ScriptContext,
    selections: &'a [OutfitContinuitySelection],
) -> Result<HashMap<usize, Vec<&'a OutfitContinuitySelection>>, ApplyGateError> {
    if selections.is_empty() {
        return Ok(HashMap::new());
    }
    let gaps = crate::ai::continuity::undressed_cast_gaps(preview);
    // Cheap rejection before any indexing: more selections than gaps can only be
    // a stale or hand-built request, and the excess names no gap at all.
    if let Some(unknown) = selections.get(gaps.len()) {
        let draft_ref = preview.scenes.get(unknown.scene_index).map_or_else(
            || unknown.scene_index.to_string(),
            |scene| draft_row_ref(scene, unknown.scene_index),
        );
        return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
    }
    let mut by_gap: HashMap<(usize, &str), usize> = HashMap::with_capacity(gaps.len());
    for (position, gap) in gaps.iter().enumerate() {
        by_gap.insert((gap.scene_index, gap.character_identity.as_str()), position);
    }
    // Sweep in scene order so each figure's most recent EARLIER dressed row is
    // known in O(1) when its selection comes up.
    let mut ordered: Vec<&OutfitContinuitySelection> = selections.iter().collect();
    ordered.sort_by_key(|selection| selection.scene_index);
    let mut dressed: HashMap<String, (usize, usize)> = HashMap::new();
    let mut scene_cursor = 0usize;
    let mut seen: HashSet<(usize, &str)> = HashSet::with_capacity(ordered.len());
    let mut validated: HashMap<usize, Vec<&OutfitContinuitySelection>> = HashMap::new();
    for selection in ordered {
        let Some(&gap_position) =
            by_gap.get(&(selection.scene_index, selection.character_identity.as_str()))
        else {
            let draft_ref = preview.scenes.get(selection.scene_index).map_or_else(
                || selection.scene_index.to_string(),
                |scene| draft_row_ref(scene, selection.scene_index),
            );
            return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
        };
        let gap = &gaps[gap_position];
        let draft_ref = draft_row_ref(&preview.scenes[gap.scene_index], gap.scene_index);
        // Two selections for one gap would plan two looks for one figure in one
        // scene: refused instead of silently keeping the last.
        if !seen.insert((selection.scene_index, gap.character_identity.as_str())) {
            return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
        }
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
        let offered = crate::ai::continuity::continuity_candidates(
            gap,
            prior,
            &preview.scenes[gap.scene_index],
        )
        .iter()
        .any(|candidate| {
            candidate.origin.is_continuation()
                == matches!(selection.candidate, OutfitContinuityCandidate::Continued)
        });
        if !offered {
            return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
        }
        validated
            .entry(gap.scene_index)
            .or_default()
            .push(selection);
    }
    Ok(validated)
}

/// One entry of the target season's category vocabulary, as the API edge
/// loaded it for the planner. Deliberately a plain `(name, id)` pair: the
/// planner is pure and must not depend on the read-model view type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CategoryVocabularyEntry {
    pub name: String,
    pub id: CostumeCategoryId,
}

/// Resolve a piece's extracted `category_hint` against the season vocabulary.
///
/// Matching is case-insensitive and whitespace-trimmed: the model writes
/// `Oberteil`, `oberteil` and ` Oberteil ` for the same category, and the
/// vocabulary is authored by humans. Folding uses Unicode lowercase (as
/// [`character_identity`] does), not `eq_ignore_ascii_case`: the vocabulary is
/// German, so `Hüte`/`hüte` and `Überwurf`/`überwurf` must match too — an
/// ASCII-only comparison silently left exactly those pieces uncategorized. A
/// hint that matches nothing yields `None` — an unknown hint is not an error,
/// the piece is simply created without a category (spec
/// `ai-costume-extraction`).
#[must_use]
pub(super) fn resolve_category(
    categories: &[CategoryVocabularyEntry],
    hint: Option<&str>,
) -> Option<CostumeCategoryId> {
    let hint = hint?.trim().to_lowercase();
    if hint.is_empty() {
        return None;
    }
    categories
        .iter()
        .find(|entry| entry.name.trim().to_lowercase() == hint)
        .map(|entry| entry.id)
}
