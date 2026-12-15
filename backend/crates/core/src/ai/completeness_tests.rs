// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: glm-5.3 (neuralwatt)

//! Completeness contract of a planned script apply (issue #1045).
//!
//! The tests are written as **mutation pairs**: one baseline plan that is
//! complete, then one test per single mutation that must be caught with the
//! exact field, row and figure. That is the "prove the gate bites" requirement
//! of the issue — an assertion nobody has ever seen fail is not a gate.

use super::*;
use crate::ai::preview::{
    ApplyMapping, ApplyMappingDecision, DraftCharacter, DraftOutfit, DraftOutfitOrigin, DraftPiece,
    DraftScene, DraftShootingDay, OutfitContinuityCandidate, OutfitContinuitySelection,
    ReviewerDecisions, SceneApplyCommand, ScriptContext, ShootingDayPlan, plan_scene_apply,
};
use crate::shared::{AggregateVersion, EpisodeId};
use uuid::Uuid;

/// A row that satisfies every completeness item: numbered, with a synopsis, one
/// cast member, that member's extracted look and a shooting-day marker.
fn complete_row(draft_ref: &str, number: u32) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        scene_number: Some(number),
        location: Some("Klinik".to_owned()),
        summary: Some("BEN wartet auf den Befund.".to_owned()),
        characters: vec![DraftCharacter::from("BEN")],
        outfits: vec![outfit("BEN", "OP-Kleidung")],
        shooting_day: Some(DraftShootingDay {
            number: Some(1),
            label: Some("Tag 1".to_owned()),
            score: None,
        }),
        ..Default::default()
    }
}

fn outfit(character: &str, name: &str) -> DraftOutfit {
    DraftOutfit {
        character_ref: None,
        character_name: character.to_owned(),
        name: name.to_owned(),
        notes: None,
        source_quote: "BEN trägt OP-Kleidung.".to_owned(),
        origin: DraftOutfitOrigin::default(),
        provenance: None,
        pieces: vec![DraftPiece {
            name: "Kasack".to_owned(),
            category_hint: None,
            description: None,
        }],
    }
}

fn preview_of(scenes: Vec<DraftScene>) -> ScriptContext {
    ScriptContext {
        block_number: None,
        title: None,
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
        scenes,
        uncertainties: Vec::new(),
    }
}

fn create_decisions(preview: &ScriptContext) -> Vec<ApplyMapping> {
    preview
        .scenes
        .iter()
        .enumerate()
        .map(|(index, row)| ApplyMapping {
            draft_ref: crate::ai::preview::draft_row_ref(row, index),
            decision: ApplyMappingDecision::Create,
            outfit_decisions: Vec::new(),
        })
        .collect()
}

fn plan(
    preview: &ScriptContext,
    decisions: &[ApplyMapping],
    days: &[ShootingDayPlan],
    selections: &[OutfitContinuitySelection],
) -> ScriptApplyPlan {
    plan_scene_apply(
        preview,
        decisions,
        EpisodeId::new(),
        None,
        crate::ai::AiImportJobId(Uuid::now_v7()),
        &ReviewerDecisions {
            episode_groups: &[],
            shooting_days: days,
            acknowledged_uncertainties: &[],
            categories: &[],
            continuity_selections: selections,
        },
    )
    .expect("plan")
}

/// Plan the preview with every row accepted and every day group accepted.
fn plan_all(preview: &ScriptContext) -> ScriptApplyPlan {
    let decisions = create_decisions(preview);
    plan(
        preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        &[],
    )
}

#[test]
fn a_fully_accepted_plan_has_no_completeness_gap() {
    let preview = preview_of(vec![complete_row("1. INT. KLINIK", 1)]);
    let plan = plan_all(&preview);
    // The premise of every other test: this baseline is genuinely complete, so a
    // single mutation below is the ONLY reason a gap appears.
    assert_eq!(scene_completeness(&plan), Vec::new());
    assert!(plan.scenes[0].outfits.len() == 1, "the look is planned");
    assert_eq!(plan.unapplied_outfits.len(), 0);
}

#[test]
fn a_blank_synopsis_is_reported() {
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.summary = None;
    let plan = plan_all(&preview_of(vec![row]));
    assert_eq!(
        scene_completeness(&plan),
        vec![CompletenessGap {
            draft_ref: "1. INT. KLINIK".to_owned(),
            scene_number: Some(1),
            field: CompletenessField::Synopsis,
            character: None,
            offered_candidates: Vec::new(),
            offered_for_review: false,
        }]
    );
}

#[test]
fn a_whitespace_only_synopsis_is_blank() {
    // The extraction writes `" "` for a synopsis it could not ground; treating
    // that as present would hide exactly the gap this change exists to find.
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.summary = Some("   \n ".to_owned());
    let plan = plan_all(&preview_of(vec![row]));
    assert_eq!(
        scene_completeness(&plan)
            .iter()
            .map(|gap| gap.field)
            .collect::<Vec<_>>(),
        vec![CompletenessField::Synopsis]
    );
}

#[test]
fn a_scene_without_cast_is_reported() {
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.characters = Vec::new();
    row.outfits = Vec::new();
    let plan = plan_all(&preview_of(vec![row]));
    assert_eq!(
        scene_completeness(&plan)
            .iter()
            .map(|gap| gap.field)
            .collect::<Vec<_>>(),
        vec![CompletenessField::Cast]
    );
}

#[test]
fn a_cast_member_without_a_look_is_reported() {
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.outfits = Vec::new();
    let plan = plan_all(&preview_of(vec![row]));
    // The extraction produced no look at all. `unapplied_outfits` stays empty —
    // that list only records looks the extraction DID produce — which is exactly
    // why the completeness report is the only signal that can catch this.
    assert_eq!(plan.unapplied_outfits.len(), 0);
    assert_eq!(
        scene_completeness(&plan),
        vec![CompletenessGap {
            draft_ref: "1. INT. KLINIK".to_owned(),
            scene_number: Some(1),
            field: CompletenessField::CastLook,
            character: Some(CompletenessCharacter {
                identity: "ben".to_owned(),
                name: "BEN".to_owned(),
            }),
            // A first appearance has no prior look to continue, so the
            // scene's own context is the script-grounded candidate offered
            // (issue #1108).
            offered_candidates: vec![OutfitContinuityCandidate::Inferred],
            offered_for_review: true,
        }]
    );
}

#[test]
fn an_unselected_offer_is_reported_with_the_candidates_it_had() {
    // Two rows for the same figure: row 2 has no extracted look, so the preview
    // offers the reviewer a continuation (and, because the location changed, a
    // context look). Leaving both unselected must be visible as a gap that names
    // the offers — the "accept all suggestions" surface of the issue.
    let mut second = complete_row("2. INT. WOHNUNG", 2);
    second.location = Some("Wohnung".to_owned());
    second.outfits = Vec::new();
    second.shooting_day = None;
    let preview = preview_of(vec![complete_row("1. INT. KLINIK", 1), second]);
    let plan = plan_all(&preview);
    let gaps = scene_completeness(&plan);
    assert_eq!(gaps.len(), 2, "cast look + missing day: {gaps:?}");
    assert_eq!(gaps[0].field, CompletenessField::CastLook);
    assert_eq!(gaps[0].draft_ref, "2. INT. WOHNUNG");
    assert_eq!(
        gaps[0].offered_candidates,
        vec![
            OutfitContinuityCandidate::Continued,
            OutfitContinuityCandidate::Inferred
        ]
    );
    assert!(gaps[0].offered_for_review);
}

#[test]
fn resolving_the_offered_gap_removes_the_cast_look_gap() {
    // Same preview as above, but the reviewer accepted the first script-grounded
    // candidate: the look is now planned and the gap disappears.
    let mut second = complete_row("2. INT. WOHNUNG", 2);
    second.location = Some("Wohnung".to_owned());
    second.outfits = Vec::new();
    let preview = preview_of(vec![complete_row("1. INT. KLINIK", 1), second]);
    let decisions = create_decisions(&preview);
    let selection = OutfitContinuitySelection {
        scene_index: 1,
        character_identity: "ben".to_owned(),
        candidate: OutfitContinuityCandidate::Continued,
    };
    let plan = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        std::slice::from_ref(&selection),
    );
    assert_eq!(scene_completeness(&plan), Vec::new());
    assert_eq!(plan.scenes[1].outfits.len(), 1);
    assert!(plan.scenes[1].outfits[0].from_continuity_selection);
    assert!(
        plan.offered_gaps
            .iter()
            .any(|gap| gap.draft_ref == "2. INT. WOHNUNG" && gap.resolved)
    );
}

#[test]
fn resolving_a_first_appearances_context_offer_removes_the_cast_look_gap() {
    // Issue #1108: a figure the extraction never dressed in its first scene is
    // offered the scene-context candidate, and selecting it plans the look.
    let mut first = complete_row("1. INT. KLINIK", 1);
    first.outfits = Vec::new();
    let preview = preview_of(vec![first]);
    let decisions = create_decisions(&preview);
    let selection = OutfitContinuitySelection {
        scene_index: 0,
        character_identity: "ben".to_owned(),
        candidate: OutfitContinuityCandidate::Inferred,
    };
    let plan = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        std::slice::from_ref(&selection),
    );
    assert_eq!(scene_completeness(&plan), Vec::new());
    assert_eq!(plan.scenes[0].outfits.len(), 1);
    assert!(plan.scenes[0].outfits[0].name.starts_with("Kontext-Look"));
    assert!(plan.scenes[0].outfits[0].from_continuity_selection);
}

#[test]
fn a_stub_scenes_cast_member_is_offered_and_resolvable() {
    // Issue #1108: a blank synopsis stub keeps its cast, so the figure must
    // still be offered a script-grounded look instead of staying undressed.
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.summary = None;
    row.outfits = Vec::new();
    let preview = preview_of(vec![row]);
    let decisions = create_decisions(&preview);
    let without_selection = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        &[],
    );
    let cast_look = scene_completeness(&without_selection)
        .into_iter()
        .find(|gap| gap.field == CompletenessField::CastLook)
        .expect("cast look gap");
    assert_eq!(
        cast_look.offered_candidates,
        vec![OutfitContinuityCandidate::Inferred]
    );
    assert!(cast_look.offered_for_review);

    let selection = OutfitContinuitySelection {
        scene_index: 0,
        character_identity: "ben".to_owned(),
        candidate: OutfitContinuityCandidate::Inferred,
    };
    let resolved = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        std::slice::from_ref(&selection),
    );
    assert_eq!(
        scene_completeness(&resolved)
            .into_iter()
            .filter(|gap| gap.field == CompletenessField::CastLook)
            .count(),
        0
    );
}

#[test]
fn the_reported_offers_are_exactly_what_the_gate_accepts() {
    // Anti-drift guard: the report must never advertise a candidate the apply
    // refuses. A gap whose offer list is empty refuses every selection, and a gap
    // that offers `Continued` accepts exactly that.
    let mut first = complete_row("1. INT. KLINIK", 1);
    first.outfits = Vec::new();
    let preview = preview_of(vec![first]);
    let decisions = create_decisions(&preview);
    let plan = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        &[],
    );
    let gap = scene_completeness(&plan)
        .into_iter()
        .find(|gap| gap.field == CompletenessField::CastLook)
        .expect("cast look gap");
    assert_eq!(
        gap.offered_candidates,
        vec![OutfitContinuityCandidate::Inferred]
    );

    let refused = plan_scene_apply(
        &preview,
        &decisions,
        EpisodeId::new(),
        None,
        crate::ai::AiImportJobId(Uuid::now_v7()),
        &ReviewerDecisions {
            episode_groups: &[],
            shooting_days: &[ShootingDayPlan {
                day_ref: "day:1".to_owned(),
                accepted: true,
            }],
            acknowledged_uncertainties: &[],
            categories: &[],
            continuity_selections: &[OutfitContinuitySelection {
                scene_index: 0,
                character_identity: "ben".to_owned(),
                candidate: OutfitContinuityCandidate::Continued,
            }],
        },
    );
    assert!(matches!(
        refused,
        Err(crate::ai::ApplyGateError::UnknownContinuityCandidate(_))
    ));
}

#[test]
fn a_scene_without_a_shooting_day_is_reported() {
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.shooting_day = None;
    let plan = plan_all(&preview_of(vec![row]));
    assert_eq!(
        scene_completeness(&plan)
            .iter()
            .map(|gap| gap.field)
            .collect::<Vec<_>>(),
        vec![CompletenessField::ShootingDay]
    );
}

#[test]
fn a_rejected_day_group_leaves_the_scene_unscheduled_and_reported() {
    // A rejected day group is a deliberate reviewer decision, but the applied
    // scene still has no day — the report states the fact, and the summary's
    // `skipped_day_groups` explains why. Neither replaces the other.
    let preview = preview_of(vec![complete_row("1. INT. KLINIK", 1)]);
    let decisions = create_decisions(&preview);
    let plan = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: false,
        }],
        &[],
    );
    assert_eq!(
        scene_completeness(&plan)
            .iter()
            .map(|gap| gap.field)
            .collect::<Vec<_>>(),
        vec![CompletenessField::ShootingDay]
    );
}

#[test]
fn an_update_row_is_checked_like_a_create_row() {
    // Re-applying a review onto an existing scene writes the same `SceneDetails`,
    // so a blank synopsis there is the same gap — a check that skipped updates
    // would pass exactly the rows the corpus harness re-reads.
    let mut row = complete_row("1. INT. KLINIK", 1);
    row.summary = None;
    let preview = preview_of(vec![row]);
    let plan = plan(
        &preview,
        &[ApplyMapping {
            draft_ref: "1. INT. KLINIK".to_owned(),
            decision: ApplyMappingDecision::Update {
                aggregate_id: Uuid::now_v7(),
                version: AggregateVersion::INITIAL,
            },
            outfit_decisions: Vec::new(),
        }],
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        &[],
    );
    assert!(matches!(plan.scenes[0].scene, SceneApplyCommand::Update(_)));
    assert_eq!(
        scene_completeness(&plan)
            .iter()
            .map(|gap| gap.field)
            .collect::<Vec<_>>(),
        vec![CompletenessField::Synopsis]
    );
}

#[test]
fn the_report_is_deterministic_and_in_plan_order() {
    // A failure report is diffed between runs, so both the scene order and the
    // field order inside a scene must be stable — and the second scene's gaps
    // must not be interleaved with the first's.
    let mut first = complete_row("1. INT. KLINIK", 1);
    first.summary = None;
    first.shooting_day = None;
    let mut second = complete_row("2. INT. KLINIK", 2);
    second.outfits = Vec::new();
    let preview = preview_of(vec![first, second]);
    let decisions = create_decisions(&preview);
    let days = [ShootingDayPlan {
        day_ref: "day:1".to_owned(),
        accepted: false,
    }];
    let once = scene_completeness(&plan(&preview, &decisions, &days, &[]));
    let twice = scene_completeness(&plan(&preview, &decisions, &days, &[]));
    assert_eq!(once, twice);
    assert_eq!(
        once.iter()
            .map(|gap| (gap.draft_ref.as_str(), gap.field))
            .collect::<Vec<_>>(),
        vec![
            ("1. INT. KLINIK", CompletenessField::Synopsis),
            ("1. INT. KLINIK", CompletenessField::ShootingDay),
            ("2. INT. KLINIK", CompletenessField::CastLook),
            ("2. INT. KLINIK", CompletenessField::ShootingDay),
        ]
    );
}

#[test]
fn an_empty_plan_is_complete_vacuously() {
    // No accepted rows means nothing to be incomplete about; the caller reports
    // `applied_count == 0` separately. A gap here would be an invented failure.
    let plan = plan_scene_apply(
        &preview_of(Vec::new()),
        &[],
        EpisodeId::new(),
        None,
        crate::ai::AiImportJobId(Uuid::now_v7()),
        &ReviewerDecisions::default(),
    )
    .expect("plan");
    assert_eq!(scene_completeness(&plan), Vec::new());
}

#[test]
fn a_second_row_sharing_the_draft_ref_keeps_its_own_offers() {
    // CodeRabbit review, PR #1058: a document may print one heading twice (a
    // pick-up scene), so two preview rows can share `draft_ref` AND the figure
    // identity. Matching the offered gap by reference alone handed the SECOND row
    // the FIRST row's (empty) candidate list, which reported a resolvable gap as
    // unresolvable — the report then hid an offer the reviewer could have taken.
    //
    // Layout: an undressed BEN row, then a dressed BEN row that gives him a prior
    // look, then a second undressed row with the FIRST row's reference. Only the
    // third row can offer `Continued`; the first cannot.
    let repeated = || "2. INT. WOHNUNG".to_owned();

    let mut first = complete_row(&repeated(), 2);
    first.outfits = Vec::new();
    let dressed = complete_row("3. INT. FLUR", 3);
    let mut second = complete_row(&repeated(), 2);
    second.outfits = Vec::new();

    let preview = preview_of(vec![first, dressed, second]);
    let decisions = create_decisions(&preview);
    let plan = plan(
        &preview,
        &decisions,
        &[ShootingDayPlan {
            day_ref: "day:1".to_owned(),
            accepted: true,
        }],
        &[],
    );
    assert_eq!(
        plan.scenes.len(),
        preview.scenes.len(),
        "the plan holds one row per preview row, in preview order — the invariant \
         the report's positional match relies on"
    );

    let gaps = scene_completeness(&plan);
    let cast_looks: Vec<_> = gaps
        .iter()
        .filter(|gap| gap.field == CompletenessField::CastLook)
        .collect();
    assert_eq!(cast_looks.len(), 2, "two undressed rows: {cast_looks:?}");

    // Row 0 has no earlier dressed row, so it offers only its own scene
    // context (issue #1108) — never a continuation.
    assert_eq!(
        cast_looks[0].offered_candidates,
        vec![OutfitContinuityCandidate::Inferred],
        "the first repeated row has no prior look to continue"
    );
    assert!(
        cast_looks[0].offered_for_review,
        "it was still offered for review — that is the extraction-gap signal"
    );
    // Row 2 shares the reference but has a prior look, so its offer must survive.
    assert_eq!(
        cast_looks[1].offered_candidates,
        vec![OutfitContinuityCandidate::Continued],
        "the second row's own offer must not be replaced by the first row's"
    );
}
