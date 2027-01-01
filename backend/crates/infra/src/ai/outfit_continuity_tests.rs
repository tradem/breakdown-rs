// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Tests for the Pass-2 runner (OpenSpec change
//! `ai-import-decision-outfit-continuity`).

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use breakdown_core::ai::{
    DecisionAnswer, DecisionCallOutcome, DecisionClient, DecisionRequest, DraftCharacter,
    DraftOutfit, DraftOutfitOrigin, DraftPiece, DraftScene, LlmCallUsage, LlmProvider,
    ScriptContext, UncertaintyKind, UsageAccumulator, question_keys,
};
use breakdown_core::error::DomainError;

use super::*;
use crate::ai::workers::DecisionPass;

/// Answers every choice question with the supplied distribution.
struct ChoiceClient {
    distribution: Vec<(&'static str, f32)>,
}

#[async_trait]
impl DecisionClient for ChoiceClient {
    async fn decide(&self, req: DecisionRequest) -> Result<DecisionCallOutcome, DomainError> {
        let mut answers = BTreeMap::new();
        for name in req.questions.keys() {
            answers.insert(
                name.clone(),
                DecisionAnswer {
                    choice: Some(
                        self.distribution
                            .iter()
                            .map(|(key, value)| ((*key).to_owned(), *value))
                            .collect(),
                    ),
                    ..Default::default()
                },
            );
        }
        Ok(DecisionCallOutcome {
            answers,
            usage: LlmCallUsage {
                tokens_in: 11,
                tokens_out: 0,
                cached_tokens_in: 0,
                energy_millijoules: 3,
            },
        })
    }
}

struct FailingClient;

#[async_trait]
impl DecisionClient for FailingClient {
    async fn decide(&self, _req: DecisionRequest) -> Result<DecisionCallOutcome, DomainError> {
        Err(DomainError::validation("decision endpoint refused"))
    }
}

fn pass(client: Arc<dyn DecisionClient>) -> DecisionPass {
    DecisionPass {
        client,
        provider: LlmProvider::Neuralwatt,
        model: "clef-flash".to_owned(),
    }
}

fn outfit(character: &str, name: &str) -> DraftOutfit {
    DraftOutfit {
        character_ref: None,
        character_name: character.to_owned(),
        name: name.to_owned(),
        notes: None,
        source_quote: format!("{character} in {name}"),
        origin: DraftOutfitOrigin::ExplicitQuote,
        provenance: None,
        pieces: vec![DraftPiece {
            name: "Hemd".to_owned(),
            category_hint: None,
            description: None,
        }],
    }
}

fn scene(draft_ref: &str, location: &str, characters: &[&str]) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        scene_number: Some(1),
        location: Some(location.to_owned()),
        summary: Some(format!("action of {draft_ref}")),
        characters: characters
            .iter()
            .map(|name| DraftCharacter::from(*name))
            .collect(),
        ..Default::default()
    }
}

fn preview(scenes: Vec<DraftScene>) -> ScriptContext {
    ScriptContext {
        block_number: None,
        title: None,
        scenes,
        uncertainties: Vec::new(),
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    }
}

fn continuous_preview() -> ScriptContext {
    let mut source = scene("source", "WOHNUNG", &["BEN"]);
    source.outfits.push(outfit("BEN", "Zivil-Look"));
    preview(vec![source, scene("target", "OP-SAAL", &["BEN"])])
}

#[tokio::test]
async fn a_continuation_attaches_a_continued_from_scene_outfit() {
    let mut preview = continuous_preview();
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.9),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.05),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps, 1);
    assert_eq!(report.continued, 1);
    let attached = &preview.scenes[1].outfits;
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].name, "Zivil-Look");
    assert!(attached[0].pieces.is_empty());
    assert!(attached[0].origin.is_continuation());
    let provenance = attached[0]
        .provenance
        .as_ref()
        .expect("a Pass-2 row carries its provenance");
    assert_eq!(provenance.source_draft_ref.as_deref(), Some("source"));
    assert!((provenance.confidence - 0.9).abs() < f32::EPSILON);
    assert!(
        preview.uncertainties.is_empty(),
        "a confident continuation needs no review entry"
    );
}

#[tokio::test]
async fn an_inference_attaches_a_context_look_and_a_review_entry() {
    let mut preview = continuous_preview();
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.05),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.9),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.inferred, 1);
    let attached = &preview.scenes[1].outfits;
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].name, "Kontext-Look (OP-SAAL)");
    assert!(attached[0].pieces.is_empty(), "the script named no garment");
    assert_eq!(attached[0].origin, DraftOutfitOrigin::InferredFromContext);
    assert!(attached[0].provenance.is_some());
    assert_eq!(preview.uncertainties.len(), 1);
    assert_eq!(preview.uncertainties[0].kind, UncertaintyKind::DroppedRow);
    assert!(!preview.uncertainties[0].kind.blocks_apply());
    assert_eq!(preview.uncertainties[0].candidates.len(), 1);
}

#[tokio::test]
async fn a_gap_answer_records_the_script_derivable_candidates_only() {
    let mut preview = continuous_preview();
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.2),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.1),
                (question_keys::CONTINUITY_REPORT_GAP, 0.7),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps_reported, 1);
    assert!(preview.scenes[1].outfits.is_empty(), "nothing was invented");
    let uncertainty = &preview.uncertainties[0];
    assert_eq!(uncertainty.field, "outfits");
    assert_eq!(uncertainty.candidates.len(), 2);
    assert!(uncertainty.candidates[0].origin.is_continuation());
    assert_eq!(uncertainty.candidates[1].name, "Kontext-Look (OP-SAAL)");
}

#[tokio::test]
async fn a_first_appearance_offers_no_candidates() {
    // Design D4 C2: no prior outfit and no location ⇒ a plain gap, no choices.
    let mut gap_scene = scene("only", "OP-SAAL", &["BEN"]);
    gap_scene.location = None;
    let mut preview = preview(vec![gap_scene]);
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.1),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.1),
                (question_keys::CONTINUITY_REPORT_GAP, 0.8),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps_reported, 1);
    assert!(preview.uncertainties[0].candidates.is_empty());
}

#[tokio::test]
async fn a_decision_failure_keeps_extraction_and_offers_deterministic_candidates() {
    let mut before = continuous_preview();
    let mut preview = before.clone();
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(FailingClient))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.undecided, 1);
    assert_eq!(report.gaps_reported, 1);
    assert_eq!(report.unresolved(), 0);
    assert_eq!(
        preview.scenes[1].outfits, before.scenes[1].outfits,
        "a failed decision never attaches an outfit"
    );
    // Issue #1108 review: the paid failure must not starve the picker — the
    // same script-grounded candidates the apply accepts are still offered.
    assert_eq!(preview.uncertainties.len(), 1);
    let uncertainty = &preview.uncertainties[0];
    assert_eq!(uncertainty.scene_index, 1);
    assert_eq!(uncertainty.kind, UncertaintyKind::DroppedRow);
    assert_eq!(uncertainty.candidates.len(), 2);
    assert!(uncertainty.candidates[0].origin.is_continuation());
    assert_eq!(uncertainty.candidates[1].name, "Kontext-Look (OP-SAAL)");
    // The extraction itself is never discarded.
    before.scenes[0].outfits.clear();
    assert!(!preview.scenes[0].outfits.is_empty());
}

#[tokio::test]
async fn a_lost_claim_stops_before_the_next_paid_request() {
    let mut source = scene("source", "WOHNUNG", &["BEN"]);
    source.outfits.push(outfit("BEN", "Zivil-Look"));
    let mut preview = preview(vec![
        source,
        scene("target", "OP-SAAL", &["BEN"]),
        scene("target2", "OP-SAAL", &["ANNA"]),
    ]);
    let mut usage = UsageAccumulator::default();
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.9),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.05),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut usage,
        &[],
        || Box::pin(async { Err(DomainError::conflict("worker lost its claim")) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps, 2);
    assert_eq!(report.continued, 0);
    assert_eq!(report.gaps_reported, 2);
    assert_eq!(report.unresolved(), 0);
    assert_eq!(usage.calls, 0, "no paid decision after the claim is lost");
    assert!(preview.scenes[1].outfits.is_empty());
    assert!(preview.scenes[2].outfits.is_empty());
    // Issue #1108 review: stopping the paid half still surfaces deterministic
    // offers for every gap it did not resolve.
    assert_eq!(preview.uncertainties.len(), 2);
    assert!(
        preview
            .uncertainties
            .iter()
            .all(|uncertainty| uncertainty.field == "outfits"
                && uncertainty.kind == UncertaintyKind::DroppedRow)
    );
}

/// CodeRabbit review, PR #1201: a failed ownership read is neither proof of
/// the claim nor proof of its loss, so Pass 2 propagates the read error instead
/// of logging "claim lost" and completing the job on the deterministic fallback.
#[tokio::test]
async fn a_failed_ownership_read_propagates_instead_of_stopping_as_claim_loss() {
    let mut preview = continuous_preview();
    let mut usage = UsageAccumulator::default();
    let error = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.9),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.05),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut usage,
        &[],
        || Box::pin(async { Err(DomainError::service_unavailable("ownership read failed")) }),
    )
    .await
    .expect_err("a failed ownership read must not be swallowed as a lost claim");
    assert!(
        matches!(error, DomainError::ServiceUnavailable { .. }),
        "the read error keeps its own classification: {error:?}"
    );
    assert_eq!(usage.calls, 0, "no paid decision was started");
}

#[tokio::test]
async fn a_preview_without_gaps_is_a_no_op() {
    let mut preview = preview(vec![scene("s1", "OP", &[])]);
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(FailingClient))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report, ContinuityPassReport::default());
}

#[tokio::test]
async fn pass_two_telemetry_accumulates_into_the_job_usage() {
    let mut preview = continuous_preview();
    let mut usage = UsageAccumulator::default();
    run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.9),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.05),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut usage,
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(usage.usage.tokens_in, 11);
    assert_eq!(usage.usage.energy_millijoules, 3);
    assert_eq!(usage.calls, 1, "one recorded Decision-Model call");
}

#[tokio::test]
async fn a_stub_scenes_cast_member_is_offered_a_context_candidate_without_a_paid_call() {
    // Issue #1108: a scene without plausible action never buys a decision, but
    // its cast figure must still be offered a script-grounded candidate.
    let mut stub = scene("stub", "OP-SAAL", &["BEN"]);
    stub.summary = None;
    let mut preview = preview(vec![stub]);
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(FailingClient))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps, 1);
    assert_eq!(report.gaps_reported, 1);
    assert_eq!(report.undecided, 0, "no paid request was made");
    assert!(preview.scenes[0].outfits.is_empty(), "nothing was invented");
    let uncertainty = &preview.uncertainties[0];
    assert_eq!(uncertainty.kind, UncertaintyKind::DroppedRow);
    assert_eq!(uncertainty.candidates.len(), 1);
    assert_eq!(
        uncertainty.candidates[0].character_identity.as_deref(),
        Some("ben")
    );
    assert_eq!(uncertainty.candidates[0].name, "Kontext-Look (OP-SAAL)");
}

#[tokio::test]
async fn a_first_appearance_gap_offers_its_scene_context_candidate() {
    // Issue #1108: no prior outfit, but the scene's own location yields a
    // candidate the reviewer can pick.
    let mut preview = preview(vec![scene("only", "OP-SAAL", &["BEN"])]);
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.1),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.1),
                (question_keys::CONTINUITY_REPORT_GAP, 0.8),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps_reported, 1);
    assert!(preview.scenes[0].outfits.is_empty(), "nothing was invented");
    let uncertainty = &preview.uncertainties[0];
    assert_eq!(uncertainty.candidates.len(), 1);
    assert_eq!(uncertainty.candidates[0].name, "Kontext-Look (OP-SAAL)");
    assert_eq!(
        uncertainty.candidates[0].character_identity.as_deref(),
        Some("ben")
    );
}

#[tokio::test]
async fn an_inferred_look_carries_the_gap_figures_identity() {
    let mut preview = preview(vec![scene("only", "OP-SAAL", &["BEN"])]);
    run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.05),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.9),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(
        preview.uncertainties[0].candidates[0]
            .character_identity
            .as_deref(),
        Some("ben")
    );
}

#[tokio::test]
async fn deterministic_offers_are_reported_without_a_decision_model() {
    // Issue #1108 review: the worker must call the pass even when no Decision
    // Model is configured, so the picker offers the candidates completeness
    // advertises.
    let mut stub = scene("stub", "OP-SAAL", &["BEN"]);
    stub.summary = None;
    let mut preview = preview(vec![scene("action", "FLUR", &["ANNA"]), stub]);
    let mut usage = UsageAccumulator::default();
    let report = run_outfit_continuity_pass(None, &mut preview, &mut usage, &[], || {
        Box::pin(async { Ok(()) })
    })
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps, 2);
    assert_eq!(report.gaps_reported, 2);
    assert_eq!(report.undecided, 0);
    assert_eq!(report.unresolved(), 0);
    assert_eq!(usage.calls, 0, "no Decision Model means no paid call");
    assert!(preview.scenes[0].outfits.is_empty());
    assert!(preview.scenes[1].outfits.is_empty());
    assert_eq!(preview.uncertainties.len(), 2);
    let action = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.scene_index == 0)
        .expect("the actionable gap is offered");
    assert_eq!(action.candidates.len(), 1);
    assert_eq!(action.candidates[0].name, "Kontext-Look (FLUR)");
    assert_eq!(
        action.candidates[0].character_identity.as_deref(),
        Some("anna")
    );
    let stub = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.scene_index == 1)
        .expect("the actionless gap is offered");
    assert!(stub.note.contains("without actionable text"));
    assert_eq!(stub.candidates[0].name, "Kontext-Look (OP-SAAL)");
}

#[tokio::test]
async fn a_failed_paid_request_still_offers_a_later_actionless_gap() {
    // Issue #1108 review: an earlier paid-request failure stops the paid loop
    // but must not swallow the deterministic offers of later actionless gaps.
    let mut stub = scene("stub", "OP-SAAL", &["ANNA"]);
    stub.summary = None;
    let mut preview = preview(vec![scene("action", "OP-SAAL", &["BEN"]), stub]);
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(FailingClient))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.gaps, 2);
    assert_eq!(report.undecided, 1);
    assert_eq!(report.gaps_reported, 2);
    assert_eq!(report.unresolved(), 0);
    assert_eq!(preview.uncertainties.len(), 2);
    let stub = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.scene_index == 1)
        .expect("the later actionless gap is still offered");
    assert_eq!(stub.candidates.len(), 1);
    assert_eq!(stub.candidates[0].name, "Kontext-Look (OP-SAAL)");
    assert_eq!(
        stub.candidates[0].character_identity.as_deref(),
        Some("anna")
    );
}

#[tokio::test]
async fn offers_are_rebuilt_against_the_final_preview_after_an_inferred_outfit_attaches() {
    // Issue #1108 review: the first scene infers an outfit for BEN at FLUR;
    // the second scene (actionless) stays undressed. Offers collected before
    // the attachment would advertise an `Inferred` candidate for scene 2, but
    // the apply derives a same-context prior from scene 1 and accepts only
    // `Continued` — the displayed pick would answer 409.
    let mut stub = scene("second", "FLUR", &["BEN"]);
    stub.summary = None;
    let mut preview = preview(vec![scene("first", "FLUR", &["BEN"]), stub]);
    let report = run_outfit_continuity_pass(
        Some(&pass(Arc::new(ChoiceClient {
            distribution: vec![
                (question_keys::CONTINUITY_CONTINUE_PREVIOUS, 0.05),
                (question_keys::CONTINUITY_INFER_NEW_OUTFIT, 0.9),
                (question_keys::CONTINUITY_REPORT_GAP, 0.05),
            ],
        }))),
        &mut preview,
        &mut UsageAccumulator::default(),
        &[],
        || Box::pin(async { Ok(()) }),
    )
    .await
    .expect("the pass returns its report");
    assert_eq!(report.inferred, 1);
    assert_eq!(report.gaps_reported, 1);
    assert_eq!(preview.scenes[0].outfits.len(), 1);
    assert_eq!(preview.scenes[0].outfits[0].name, "Kontext-Look (FLUR)");
    let stored = preview
        .uncertainties
        .iter()
        .find(|uncertainty| uncertainty.scene_index == 1)
        .expect("the actionless gap is offered");
    assert_eq!(stored.candidates.len(), 1);
    assert_eq!(
        stored.candidates[0].origin,
        DraftOutfitOrigin::ContinuedFromScene
    );
    assert_eq!(stored.candidates[0].name, "Kontext-Look (FLUR)");
    assert_eq!(stored.candidates[0].source_draft_ref, "first");
    // Independent restatement of the apply's validation authority: the final
    // gap offers exactly this candidate list.
    let final_gap = undressed_cast_gaps(&preview)
        .into_iter()
        .find(|gap| gap.scene_index == 1)
        .expect("scene 2 is still undressed");
    let final_prior = prior_outfit(&preview, 1, "ben");
    let accepted = continuity_candidates(&final_gap, final_prior, &preview.scenes[1]);
    assert_eq!(stored.candidates, accepted);
}
