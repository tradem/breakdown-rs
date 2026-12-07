// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3 (neuralwatt)

//! Scene completeness of a reviewed script apply (issue #1045, ASD-ST100).
//!
//! An apply that ends in `done` with an empty `unapplied_outfits` list is **not**
//! proof that the episode is complete: that list only records outfits the
//! extraction *produced* and the apply could not bind. A figure the extraction
//! never dressed, a scene whose synopsis stayed blank, a row the extraction gave
//! no cast and a row that applied unscheduled all leave the result looking
//! clean — measured on the golden corpus, that was 85 of 126 cast links without
//! a look in one document alone.
//!
//! This module is the single place that compares what the plan is about to write
//! against the completeness contract, so every surface (the apply summary, the
//! job read, the acceptance test) reports the same verdict from the same
//! derivation instead of re-deriving it per consumer.
//!
//! The verdict is **reported, never enforced**. A blank synopsis or an
//! unscheduled scene can be a legitimate reviewer decision, and refusing the
//! whole apply for one incomplete row would discard the complete ones and
//! re-charge a paid model import. `ensure_script_applyable` keeps the
//! pre-review gate (unresolved *uncertainties*); this is the post-apply verdict,
//! and a non-empty list is the machine-readable "succeeded, but not complete".

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::preview::{
    OutfitContinuityCandidate, PlannedShootingDay, SceneApplyCommand, ScriptApplyPlan,
};

/// Which part of the completeness contract one gap violates.
///
/// Ordered by how a reviewer reads a scene: its synopsis, its cast, the looks of
/// that cast, then its schedule slot. The report emits the fields in that order
/// per scene, so a diff between two runs stays stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompletenessField {
    /// The scene applies without a non-blank synopsis (contract item 2).
    Synopsis,
    /// The scene applies with no cast member at all (contract item 3). A
    /// genuinely cast-free scene is a legitimate outcome — the acceptance
    /// manifest must then declare it, because an unexplained omission and a
    /// deliberate one look identical in the applied read model.
    Cast,
    /// A cast member of the scene has no look, so the apply writes no outfit
    /// beat for that figure (contract item 4).
    CastLook,
    /// The scene applies without a shooting-day assignment (contract item 5).
    ShootingDay,
}

/// The figure a [`CompletenessField::CastLook`] gap belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CompletenessCharacter {
    /// Preview-wide identity key ([`super::preview::character_identity`]).
    pub identity: String,
    /// The figure's name as the document wrote it (display only).
    pub name: String,
}

/// One item of the completeness contract a fully accepted apply did not satisfy.
///
/// Every gap names the row it belongs to and the field it violates, so a failure
/// report can be acted on without SQL access or a projection dump — the
/// requirement the acceptance harness is built around (issue #1045).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CompletenessGap {
    /// The preview row's stable mapping reference ([`super::preview::draft_row_ref`]).
    pub draft_ref: String,
    /// The document's own scene number, when the row carries one.
    #[serde(default)]
    pub scene_number: Option<u32>,
    pub field: CompletenessField,
    /// The figure the gap belongs to — `Some` exactly for
    /// [`CompletenessField::CastLook`].
    #[serde(default)]
    pub character: Option<CompletenessCharacter>,
    /// For [`CompletenessField::CastLook`]: the candidate kinds the preview
    /// offered for this gap, in offer order. Empty means the server had nothing
    /// script-grounded to offer, so the reviewer could not have resolved it —
    /// the distinction between "left unselected" and "unresolvable" is what makes
    /// the gap actionable instead of an accusation.
    #[serde(default)]
    pub offered_candidates: Vec<OutfitContinuityCandidate>,
    /// Whether the preview offered this gap for review at all (i.e. the scene
    /// carries plausible action and the figure has no extracted look). `false`
    /// with [`CompletenessField::CastLook`] means the extraction silently lost
    /// the look instead of surfacing a gap — the failure mode of issue #1045.
    #[serde(default)]
    pub offered_for_review: bool,
}

/// The completeness verdict of one planned script apply.
///
/// Scenes are visited in plan order and fields in
/// [`CompletenessField`] order, so two runs over the same plan produce the same
/// list. An empty result is the only verdict that means "complete": the caller
/// must never infer completeness from an empty
/// [`ScriptApplyPlan::unapplied_outfits`].
#[must_use]
pub fn scene_completeness(plan: &ScriptApplyPlan) -> Vec<CompletenessGap> {
    let mut gaps = Vec::new();
    // Enumerated because the offered gaps are matched by POSITION: a document may
    // repeat a heading, so two rows of the same figure can share both their
    // `draft_ref` and the figure identity, and a reference-keyed lookup would
    // hand the second row the first row's candidates (hiding an offer the
    // reviewer could have taken). `ScriptApplyPlan::scenes` holds one row per
    // preview row in preview order, and
    // [`crate::ai::offered_gaps`](ScriptApplyPlan::offered_gaps) records that
    // position (`OfferedContinuityGap::scene_index`).
    for (row_index, row) in plan.scenes.iter().enumerate() {
        let details = scene_details(&row.scene);
        if !has_text(details.summary.as_deref()) {
            gaps.push(CompletenessGap {
                draft_ref: row.draft_ref.clone(),
                scene_number: details.scene_number,
                field: CompletenessField::Synopsis,
                character: None,
                offered_candidates: Vec::new(),
                offered_for_review: false,
            });
        }
        if row.characters.is_empty() {
            gaps.push(CompletenessGap {
                draft_ref: row.draft_ref.clone(),
                scene_number: details.scene_number,
                field: CompletenessField::Cast,
                character: None,
                offered_candidates: Vec::new(),
                offered_for_review: false,
            });
        }
        for character in &row.characters {
            // Any planned outfit of this figure is a look: an extracted row and
            // a reviewer-resolved gap are equally applied, and a continued look
            // carries no pieces of its own but is still the beat the scene needs.
            let dressed = row
                .outfits
                .iter()
                .any(|outfit| outfit.character_identity == character.identity);
            if dressed {
                continue;
            }
            let offered = plan.offered_gaps.iter().find(|gap| {
                gap.scene_index == row_index && gap.character_identity == character.identity
            });
            gaps.push(CompletenessGap {
                draft_ref: row.draft_ref.clone(),
                scene_number: details.scene_number,
                field: CompletenessField::CastLook,
                character: Some(CompletenessCharacter {
                    identity: character.identity.clone(),
                    name: character.name.clone(),
                }),
                offered_candidates: offered.map_or_else(Vec::new, |gap| gap.candidates.clone()),
                offered_for_review: offered.is_some(),
            });
        }
        if matches!(&row.shooting_day, PlannedShootingDay::None) {
            gaps.push(CompletenessGap {
                draft_ref: row.draft_ref.clone(),
                scene_number: details.scene_number,
                field: CompletenessField::ShootingDay,
                character: None,
                offered_candidates: Vec::new(),
                offered_for_review: false,
            });
        }
    }
    gaps
}

/// The details either scene command writes.
///
/// A row that updates an existing scene carries the full [`SceneDetails`] it
/// writes, so the verdict reads the same field for both dispatch kinds — a
/// completeness check that skipped updates would pass exactly the re-applied
/// rows the corpus harness reads back.
fn scene_details(command: &SceneApplyCommand) -> &crate::scene::SceneDetails {
    match command {
        SceneApplyCommand::Create(command) => &command.details,
        SceneApplyCommand::Update(command) => &command.details,
    }
}

/// Whether an optional free-text field carries content.
///
/// Whitespace-only is blank: the extraction writes `" "` for a synopsis it could
/// not ground, and a report that treated that as present would hide the very
/// gap it exists to find.
fn has_text(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

#[cfg(test)]
#[path = "completeness_tests.rs"]
mod completeness_tests;
