// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Pass 2 — the cross-scene outfit continuity scan (OpenSpec change
//! `ai-import-decision-outfit-continuity`).
//!
//! Runs once per script job, after every chunk is extracted and merged, over the
//! merged [`ScriptContext`]. For each wardrobe gap (a figure the scene names, in
//! a scene with real action, with no extracted outfit — design D1) it asks the
//! Decision Model one calibrated choice question (design D2) and records the
//! answer:
//!
//! - **Option A** — attach a `ContinuedFromScene` outfit; the apply then binds
//!   this scene's beat to the source scene's `Outfit` (design D3);
//! - **Option B** — attach an `InferredFromContext` look whose name is the
//!   scene's own location, with no pieces (the script states no garment);
//! - **Option C / low confidence** — record a non-blocking gap uncertainty that
//!   carries only the candidates the script actually supports (design D4).
//!
//! Every undressed cast figure that stays unresolved — an actionless scene, a
//! figure the paid pass did not reach, or any gap left when no Decision Model is
//! configured, its initialization failed or a paid request stopped the pass —
//! receives a deterministic gap uncertainty rebuilt against the FINAL preview,
//! so the reviewer's picker offers exactly what the apply will accept (issue
//! #1108).
//!
//! The paid half is **best-effort**: a provider failure logs and ends it,
//! leaving the extracted preview untouched. Nothing here may fail a job that
//! already paid for its extraction.

use std::collections::HashMap;
use std::pin::Pin;

use breakdown_core::ai::{
    ContinuityOutcome, DecisionRequest, DraftOutfit, DraftOutfitCandidate, DraftOutfitOrigin,
    DraftOutfitProvenance, OutfitContinuityGap, SceneNeighbors, ScriptContext, Uncertainty,
    UncertaintyKind, UsageAccumulator, character_identity, context_look_name,
    continuity_candidates, continuity_questions, continuity_state, draft_row_ref,
    has_plausible_action, prior_outfit, question_keys, resolve_continuity_outcome,
    undressed_cast_gaps,
};

use breakdown_core::error::DomainError;

use super::workers::DecisionPass;

/// The `field` a Pass-2 gap uncertainty is attached to.
pub const CONTINUITY_FIELD: &str = "outfits";

/// What one Pass 2 run did — telemetry and tests only, never persisted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContinuityPassReport {
    /// Gaps the eligibility gate let through.
    pub gaps: usize,
    /// Gaps resolved to Option A (a continued look).
    pub continued: usize,
    /// Gaps resolved to Option B (a context look).
    pub inferred: usize,
    /// Gaps surfaced as a non-blocking uncertainty (paid Option C / low
    /// confidence, or the deterministic fallback offer).
    pub gaps_reported: usize,
    /// Gaps whose decision request failed or was never sent (claim lost).
    pub undecided: usize,
}

impl ContinuityPassReport {
    /// Gaps that produced no row and no uncertainty. The deterministic fallback
    /// covers every undressed gap, so a completed pass reports 0 here; a nonzero
    /// value would name a gap neither the paid pass nor the fallback accounted
    /// for.
    #[must_use]
    pub fn unresolved(&self) -> usize {
        self.gaps
            .saturating_sub(self.continued + self.inferred + self.gaps_reported)
    }
}

/// What the paid half left for one gap. Attached looks are applied before any
/// uncertainty is stored, so unresolved offers carry the evidence needed to
/// rebuild their candidates against the final preview.
enum PaidGapOutcome {
    /// An inferred context look was attached; this uncertainty is the
    /// informational notice, not a selectable gap offer.
    Notice(Uncertainty),
    /// The gap stayed unresolved; `confidence` is the paid decision's reported
    /// probability when the candidates came from an Option-C answer.
    Rebuild {
        note: String,
        confidence: Option<f32>,
    },
}

/// The awaited pre-call ownership question this pass asks before every paid
/// request (issue #1188).
///
/// Boxed and `Send` because the pass runs inside the worker's spawned task: an
/// async closure cannot promise a `Send` future on its own. The answer is the
/// owner-fenced job-row read of `workers::retry::ensure_claim_holds`, not the
/// stale heartbeat flag alone: `Ok(())` while this worker holds the claim, a
/// `Conflict` once it does not, and any other error when the ownership read
/// itself failed.
pub type ClaimCheck<'a> =
    Pin<Box<dyn std::future::Future<Output = Result<(), DomainError>> + Send + 'a>>;

/// Run Pass 2 over the merged preview.
///
/// `claim` is awaited before every paid request: a worker whose lease lapsed
/// must stop rather than spend on a job another worker now owns. It asks the
/// production guard (issue #1188), which reads the job row rather than trusting
/// the heartbeat flag alone — this pass spends money like any other, so it gets
/// the same authoritative answer.
///
/// A confirmed lost claim ends the paid half of the pass (the deterministic
/// offers below still run, so the preview the caller stores carries them). A
/// **failed ownership read** is not proof of either the claim or its loss, so it
/// propagates instead of being misread as a lost claim (CodeRabbit review,
/// PR #1201) — best-effort covers provider failures, never a database error the
/// caller must retry.
pub async fn run_outfit_continuity_pass<'a>(
    // `None` when no Decision Model is configured or its resolution failed:
    // deterministic gap reporting still runs so the picker matches the apply's
    // candidates (issue #1108).
    pass: Option<&DecisionPass>,
    preview: &mut ScriptContext,
    // The Decision Model's own accumulator (issue #768): it counts the calls as
    // well as their usage, so a 2xx answer that reports no usage is still a
    // recorded Decision-Model call.
    usage: &mut UsageAccumulator,
    // Pass-1 neighbour brackets, aligned with `preview.scenes` (issue #961).
    // An empty slice is the honest degradation when no segmentation metadata
    // is available; the decision then sees `null` neighbours.
    neighbors: &[SceneNeighbors],
    claim: impl Fn() -> ClaimCheck<'a>,
) -> Result<ContinuityPassReport, DomainError> {
    let gaps = undressed_cast_gaps(preview);
    let mut report = ContinuityPassReport {
        gaps: gaps.len(),
        ..Default::default()
    };
    if gaps.is_empty() {
        return Ok(report);
    }
    let questions = continuity_questions();
    // Rows and uncertainties are collected first and written afterwards: every
    // paid request must see the SAME evidence, so a look this pass attached can
    // never become the source of a later gap in the same run.
    let mut attached: Vec<(usize, DraftOutfit)> = Vec::new();
    let mut paid: Vec<Option<PaidGapOutcome>> = (0..gaps.len()).map(|_| None).collect();
    for (position, gap) in gaps.iter().enumerate() {
        let scene = &preview.scenes[gap.scene_index];
        // An actionless scene never buys a paid decision (design D1) and an
        // unavailable model has no pass to ask; both leave the deterministic
        // offer to the final-preview loop below.
        let Some(pass) = pass else {
            continue;
        };
        if !has_plausible_action(scene) {
            continue;
        }
        let prior = prior_outfit(preview, gap.scene_index, &gap.character_identity);
        match claim().await {
            Ok(()) => {}
            Err(DomainError::Conflict { .. }) => {
                tracing::warn!(
                    remaining = gaps.len() - position,
                    "ai outfit-continuity: claim lost, Pass 2 stops"
                );
                break;
            }
            // CodeRabbit review, PR #1201: a failed ownership read is neither
            // proof of the claim nor proof of its loss — propagate it as the
            // read error it is instead of logging "claim lost" and completing
            // the job on the deterministic fallback.
            Err(error) => return Err(error),
        }
        let request = DecisionRequest {
            provider: pass.provider,
            model: pass.model.clone(),
            state: continuity_state(scene, gap, prior, neighbors.get(gap.scene_index)),
            questions: questions.clone(),
        };
        let outcome =
            match super::decision_scoring::decide_with_quick_retry(pass.client.as_ref(), request)
                .await
            {
                Ok(outcome) => outcome,
                Err(error) => {
                    // Best-effort by contract: a decision outage must never cost
                    // the extraction the job already paid for.
                    tracing::warn!(
                        %error,
                        scene_index = gap.scene_index,
                        "ai outfit-continuity: decision request failed, Pass 2 stops"
                    );
                    report.undecided += 1;
                    break;
                }
            };
        usage.record(outcome.usage);
        let answer = outcome.answers.get(question_keys::OUTFIT_CONTINUITY);
        let resolved = answer.and_then(|answer| resolve_continuity_outcome(answer, prior));
        let Some(resolved) = resolved else {
            report.undecided += 1;
            continue;
        };
        match resolved {
            ContinuityOutcome::Continue {
                prior: source,
                confidence,
            } => {
                attached.push((
                    position,
                    DraftOutfit {
                        character_name: gap.character_name.clone(),
                        // Pass-2 derives this look from the scene, never from a
                        // model answer, so there is no cast list to reference
                        // (issue #1089 lever 1).
                        character_ref: None,
                        name: source.name,
                        notes: None,
                        // A continued look quotes nothing: the source row carries
                        // the quote, and duplicating it here would let the two
                        // drift apart.
                        source_quote: String::new(),
                        origin: DraftOutfitOrigin::ContinuedFromScene,
                        provenance: Some(DraftOutfitProvenance {
                            source_draft_ref: Some(source.source_draft_ref),
                            source_scene_number: source.source_scene_number,
                            confidence,
                        }),
                        pieces: Vec::new(),
                    },
                ));
                report.continued += 1;
            }
            ContinuityOutcome::Infer { confidence } => {
                if let Some(name) = context_look_name(scene) {
                    tracing::info!(
                        scene_index = gap.scene_index,
                        character = %gap.character_name,
                        confidence,
                        "ai outfit-continuity: inferred a context look"
                    );
                    attached.push((
                        position,
                        DraftOutfit {
                            character_name: gap.character_name.clone(),
                            character_ref: None,
                            name: name.clone(),
                            notes: None,
                            source_quote: String::new(),
                            origin: DraftOutfitOrigin::InferredFromContext,
                            provenance: Some(DraftOutfitProvenance {
                                // An inferred look has no source row of its own:
                                // the scene it belongs to IS the source.
                                source_draft_ref: None,
                                source_scene_number: None,
                                confidence,
                            }),
                            pieces: Vec::new(),
                        },
                    ));
                    // The reviewer must see that wardrobe was INFERRED rather
                    // than extracted, and can replace or drop it.
                    paid[position] = Some(PaidGapOutcome::Notice(gap_uncertainty(
                        gap,
                        vec![DraftOutfitCandidate {
                            origin: DraftOutfitOrigin::InferredFromContext,
                            name,
                            source_draft_ref: draft_row_ref(scene, gap.scene_index),
                            source_scene_number: gap.scene_number,
                            confidence,
                            character_identity: Some(gap.character_identity.clone()),
                        }],
                        format!(
                            "outfit of {} was inferred from the scene context (confidence {confidence:.2}); review it",
                            gap.character_name
                        ),
                    )));
                    report.inferred += 1;
                } else {
                    paid[position] = Some(PaidGapOutcome::Rebuild {
                        note: format!(
                            "no outfit for {} and the scene gives no location to derive one from",
                            gap.character_name
                        ),
                        confidence: None,
                    });
                    report.gaps_reported += 1;
                }
            }
            ContinuityOutcome::Gap { confidence } => {
                // The candidates are derived from the final preview below; keep
                // the probability the model just reported, so the reviewer sees
                // the actual confidence of the choice they are offered.
                paid[position] = Some(PaidGapOutcome::Rebuild {
                    note: format!(
                        "no certain wardrobe state for {} (confidence {confidence:.2}); pick a look or leave the scene empty",
                        gap.character_name
                    ),
                    confidence: Some(confidence),
                });
                report.gaps_reported += 1;
            }
        }
    }

    for (position, outfit) in attached {
        let gap = &gaps[position];
        let scene = &mut preview.scenes[gap.scene_index];
        // Never a second look for one figure in one scene — the pass would
        // otherwise contradict its own eligibility gate.
        if scene
            .outfits
            .iter()
            .any(|existing| character_identity(&existing.character_name) == gap.character_identity)
        {
            continue;
        }
        scene.outfits.push(outfit);
    }
    // Rebuild every stored offer against the FINAL preview: the apply validates
    // a selection with `undressed_cast_gaps` and `continuity_candidates` on
    // exactly this state, so an offer derived before the attachments landed
    // could name a candidate kind the apply rejects (issue #1108 review).
    let final_gaps: HashMap<(usize, String), OutfitContinuityGap> = undressed_cast_gaps(preview)
        .into_iter()
        .map(|gap| ((gap.scene_index, gap.character_identity.clone()), gap))
        .collect();
    let mut uncertainties: Vec<Uncertainty> = Vec::with_capacity(gaps.len());
    for (position, gap) in gaps.iter().enumerate() {
        match paid[position].take() {
            Some(PaidGapOutcome::Notice(uncertainty)) => {
                uncertainties.push(uncertainty);
            }
            Some(PaidGapOutcome::Rebuild { note, confidence }) => {
                let Some(final_gap) =
                    final_gaps.get(&(gap.scene_index, gap.character_identity.clone()))
                else {
                    continue;
                };
                let candidates = final_gap_candidates(preview, final_gap, confidence);
                uncertainties.push(gap_uncertainty(final_gap, candidates, note));
            }
            None => {
                let Some(final_gap) =
                    final_gaps.get(&(gap.scene_index, gap.character_identity.clone()))
                else {
                    // A confident continuation or inference dressed the gap and
                    // needs no selectable offer.
                    continue;
                };
                let actionless = !has_plausible_action(&preview.scenes[final_gap.scene_index]);
                let candidates = final_gap_candidates(preview, final_gap, None);
                let note = deterministic_gap_note(final_gap, &candidates, actionless);
                uncertainties.push(gap_uncertainty(final_gap, candidates, note));
                report.gaps_reported += 1;
            }
        }
    }
    preview.uncertainties.extend(uncertainties);
    if report.gaps > 0 {
        tracing::info!(
            gaps = report.gaps,
            continued = report.continued,
            inferred = report.inferred,
            reported = report.gaps_reported,
            undecided = report.undecided,
            "ai outfit-continuity: Pass 2 finished"
        );
    }
    Ok(report)
}

/// The script-grounded candidates for one gap in the FINAL preview, stamped
/// with the paid decision's confidence when the paid pass left the gap open.
fn final_gap_candidates(
    preview: &ScriptContext,
    gap: &OutfitContinuityGap,
    confidence: Option<f32>,
) -> Vec<DraftOutfitCandidate> {
    let prior = prior_outfit(preview, gap.scene_index, &gap.character_identity);
    let mut candidates = continuity_candidates(gap, prior, &preview.scenes[gap.scene_index]);
    if let Some(confidence) = confidence {
        for candidate in &mut candidates {
            candidate.confidence = confidence;
        }
    }
    candidates
}

/// The note of a deterministic gap offer (no paid answer exists), naming the
/// unresolvable case when the script supports no candidate at all.
fn deterministic_gap_note(
    gap: &OutfitContinuityGap,
    candidates: &[DraftOutfitCandidate],
    actionless: bool,
) -> String {
    if candidates.is_empty() {
        format!(
            "no outfit for {} and the scene gives no location to derive one from",
            gap.character_name
        )
    } else if actionless {
        format!(
            "no outfit for {} in a scene without actionable text; pick a look or leave the scene empty",
            gap.character_name
        )
    } else {
        format!(
            "no certain wardrobe state for {}; pick a look or leave the scene empty",
            gap.character_name
        )
    }
}

/// One gap uncertainty — always non-blocking: a gap is information, not a
/// blocker, so the preview stays appliable and the reviewer may simply leave the
/// scene without an outfit.
fn gap_uncertainty(
    gap: &OutfitContinuityGap,
    candidates: Vec<DraftOutfitCandidate>,
    note: String,
) -> Uncertainty {
    Uncertainty {
        scene_index: gap.scene_index,
        field: CONTINUITY_FIELD.to_owned(),
        note,
        suggested_value: candidates.first().map(|candidate| candidate.name.clone()),
        kind: UncertaintyKind::DroppedRow,
        candidates,
    }
}

#[cfg(test)]
#[path = "outfit_continuity_tests.rs"]
mod outfit_continuity_tests;
