// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::document::CastDirectory;
use crate::ai::preview::characters::{
    cast_directory_matches, character_identity, grounded_text, has_background_marker,
    name_without_parenthetical,
};
use crate::ai::preview::chunk_context::ExistingSeasonCharacter;
use crate::ai::preview::continuity::UNCERTAINTY_FIELD_CHARACTERS;
use crate::ai::preview::schedule::{Uncertainty, UncertaintyKind};
use crate::ai::preview::types::{DraftOutfit, DraftScene, RejectedOutfit, RejectedOutfitReason};
use crate::character::category::CharacterCategory;

/// The deterministic role-precedence ladder of issue #961 (ADR-041 `D5`).
///
/// 1. an explicit `CastDirectory` match wins unconditionally — even when the
///    cast line carried `(OT)`: a silent episodic lead is `guest`, a named
///    `KOMPARSE` is `extra` without any inline marker;
/// 2. an existing season `Character` read-model entry;
/// 3. an inline background marker (`(OT)`, `(O.T.)`, `Off-Text`, `Statist`,
///    `Komparse`) — strictly `extra`, never a promotion to `guest`;
/// 4. a numbered/generic role with zero dialogue across the whole script;
/// 5. the grounded `main_cast` default.
///
/// Only a genuine conflict between two `CastDirectory` categories produces an
/// uncertainty, and exactly one — zero LLM hedging, zero `(OT)` false positives.
#[must_use]
pub fn resolve_character_category(
    name: &str,
    scene_index: usize,
    directory: &CastDirectory,
    existing_season_cast: &[ExistingSeasonCharacter],
    zero_dialogue_roles: &[String],
) -> (CharacterCategory, Option<Uncertainty>) {
    let matches = cast_directory_matches(name, directory);
    if let Some(first) = matches.first() {
        let conflicting = matches
            .iter()
            .any(|entry| entry.declared_category != first.declared_category);
        let uncertainty = conflicting.then(|| Uncertainty {
            scene_index,
            field: UNCERTAINTY_FIELD_CHARACTERS.to_owned(),
            note: format!(
                "{}: the cast directory declares conflicting categories {}",
                character_identity(name),
                matches
                    .iter()
                    .map(|entry| entry.declared_category.as_str())
                    .collect::<Vec<_>>()
                    .join(" vs ")
            ),
            suggested_value: Some(first.declared_category.as_str().to_owned()),
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
        return (first.declared_category, uncertainty);
    }

    // An inline `(OT)` attached to a scene cue is not part of the figure's
    // identity when matching the season read model (issue #961).
    let identity = character_identity(name_without_parenthetical(name));
    if let Some(known) = existing_season_cast.iter().find(|character| {
        character_identity(name_without_parenthetical(&character.name)) == identity
    }) {
        return (known.category, None);
    }
    if has_background_marker(name) {
        return (CharacterCategory::Extra, None);
    }
    if zero_dialogue_roles.contains(&identity) {
        return (CharacterCategory::Extra, None);
    }
    (CharacterCategory::MainCast, None)
}

/// Prefix of the mapping `draft_ref` that holds a figure shared by several draft
/// rows.
///
/// A `Character` is a **season** concept, not a scene concept: one script names
/// the same figures in dozens of scenes (measured live: 268 character mentions
/// over 131 scenes). Keying the idempotency row by the scene row that mentioned
/// the name would therefore create one aggregate per mention and destroy exactly
/// the continuity this application exists to manage, so the figure's row is keyed
/// by its normalised name under this prefix instead.
///
/// The prefix keeps the two key spaces disjoint by construction: a scene
/// reference produced by [`super::planner::stable_draft_ref`] always begins with the scene
/// ordinal, never with `@`.
pub const CHARACTER_REF_PREFIX: &str = "@character/";

/// The mapping reference for the figure identified by `identity`.
pub fn character_mapping_ref(identity: &str) -> String {
    format!("{CHARACTER_REF_PREFIX}{identity}")
}

/// Bind every outfit to the cast entry its [`DraftOutfit::character_ref`] names
/// (issue #1089, lever 1), returning how many outfits were bound.
///
/// This is the join the lever exists for: the extraction no longer has to spell a
/// name that a SEPARATELY extracted cast list must contain, it points at its own
/// entry, and the server resolves the pointer. A resolving ref wins over a
/// disagreeing `character_name` — a self-reference is the stronger statement, and
/// letting the name override it would preserve exactly the defect lever (1)
/// removes.
///
/// An out-of-range ref is IGNORED, never a rejection: an answer may number a list
/// it then does not fully emit, and the free-text name is still the grounded
/// fallback the existing checks apply. Nothing is invented either way — a ref that
/// does not resolve leaves the outfit exactly as the model wrote it.
///
/// Idempotent: a bound outfit's ref is cleared, so a second call is a no-op. That
/// is what lets the worker call this BEFORE the #1080 cast guard (the indices are
/// the model's own list, and that guard drops entries, so resolving afterwards
/// would bind to the WRONG figure) while [`verify_draft_outfits_against`] calls it
/// again for callers that never did — the probe, for instance.
pub fn resolve_outfit_character_refs(scene: &mut DraftScene) -> u32 {
    if scene
        .outfits
        .iter()
        .all(|outfit| outfit.character_ref.is_none())
    {
        return 0;
    }
    // Borrow the names once: the loop below holds `outfits` mutably.
    let names: Vec<String> = scene
        .characters
        .iter()
        .map(|character| character.name.clone())
        .collect();
    let mut bound = 0u32;
    for outfit in &mut scene.outfits {
        let Some(index) = outfit.character_ref.take() else {
            continue;
        };
        let Some(name) = usize::try_from(index)
            .ok()
            .and_then(|index| names.get(index))
        else {
            continue;
        };
        outfit.character_name.clone_from(name);
        bound = bound.saturating_add(1);
    }
    bound
}

/// Keep only outfits that are (a) traceable to the supplied chunk text and
/// (b) attributable to a character of this scene; return the rejects so the
/// caller can record them as uncertainties.
///
/// Both checks are server-side on purpose: the prompt forbids invention, but a
/// prompt is an instruction, not a guarantee. Grounding runs at the **outfit**
/// level (design D1): screenplays name a look by shorthand (`"in OP"`) and never
/// enumerate its garments, so grounding each individual piece would reject every
/// genuinely derived garment. A rejected outfit takes its pieces with it — they
/// exist only as part of that look.
pub fn verify_draft_outfits(scene: &mut DraftScene, chunk_text: &str) -> Vec<RejectedOutfit> {
    verify_draft_outfits_against(scene, &[chunk_text])
}

/// Kerning-aware variant (issue #961): a model that saw the normalized prompt
/// view may quote `"Mik k o"` as `"Mikko"` (or the other way round), so a
/// verbatim `source_quote` is accepted against EITHER view. The check stays
/// grounded — a quote absent from both is still rejected.
#[must_use]
pub fn verify_draft_outfits_with_normalized(
    scene: &mut DraftScene,
    raw_text: &str,
    normalized_text: &str,
) -> Vec<RejectedOutfit> {
    if raw_text == normalized_text {
        verify_draft_outfits(scene, raw_text)
    } else {
        verify_draft_outfits_against(scene, &[raw_text, normalized_text])
    }
}

pub(super) fn verify_draft_outfits_against(
    scene: &mut DraftScene,
    texts: &[&str],
) -> Vec<RejectedOutfit> {
    // Issue #1089 (lever 1): a self-referencing answer is bound to the cast entry
    // it names BEFORE the free-text identity below is matched, so what the check
    // sees is the canonical figure and not the model's spelling. A no-op when no
    // outfit carries a ref, which is every answer written before the field
    // existed.
    resolve_outfit_character_refs(scene);
    let mut rejected = Vec::new();
    let characters: Vec<String> = scene
        .characters
        .iter()
        .map(|c| character_identity(&c.name))
        .collect();
    let haystacks: Vec<String> = texts.iter().map(|text| grounded_text(text)).collect();

    let mut kept: Vec<DraftOutfit> = Vec::with_capacity(scene.outfits.len());
    for outfit in std::mem::take(&mut scene.outfits) {
        let quote = grounded_text(&outfit.source_quote);
        if quote.is_empty() || !haystacks.iter().any(|haystack| haystack.contains(&quote)) {
            rejected.push(RejectedOutfit {
                reason: RejectedOutfitReason::UngroundedQuote,
                character_name: outfit.character_name,
                name: outfit.name,
            });
            continue;
        }
        let name = character_identity(&outfit.character_name);
        if !characters.iter().any(|known| known == &name) {
            rejected.push(RejectedOutfit {
                reason: RejectedOutfitReason::UnlistedCharacter,
                character_name: outfit.character_name,
                name: outfit.name,
            });
            continue;
        }
        kept.push(outfit);
    }
    scene.outfits = kept;
    rejected
}
