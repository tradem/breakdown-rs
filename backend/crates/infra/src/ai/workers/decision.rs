// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use breakdown_core::ai::{
    AiModelPricingRepository, BilledCall, CostBreakdown, DecisionClient, DecisionOutcome,
    DecisionTelemetry, LlmCallUsage, LlmClient, LlmProvider, UsageAccumulator,
};
use std::sync::Arc;

/// Why a claimed job has — or has not — a Decision Model scoring pass
/// (issue #767).
///
/// The worker used to receive a bare `Option<Arc<DecisionPass>>`, which cannot
/// distinguish "the user configured no Decision Model" from "a Decision Model
/// was configured but its client could not be built". Both produced no stars
/// and no explanation, which is exactly the defect #767 reports. The worker
/// loop resolves the configuration and now hands the reason over, so the
/// completion write records the outcome class instead of silence.
#[derive(Clone)]
pub enum DecisionResolution {
    /// Configured and built: the pass runs, and each unit's own failure
    /// (after the bounded quick retry) is recorded per row.
    Available(Arc<DecisionPass>),
    /// Configured, but the credential fetch or the transport build failed.
    /// Best-effort by contract: the job still runs, without scoring.
    Unavailable {
        provider: breakdown_core::ai::LlmProvider,
        model: String,
    },
}

impl DecisionResolution {
    /// The built pass, when this resolution produced one. The only scoring
    /// entry point — callers cannot accidentally score with a resolution that
    /// failed to build.
    pub(in crate::ai::workers) fn pass(&self) -> Option<&Arc<DecisionPass>> {
        match self {
            Self::Available(pass) => Some(pass),
            Self::Unavailable { .. } => None,
        }
    }
}

/// The job-level Decision Model outcome recorded with the completion telemetry
/// (issue #767).
///
/// `native_csv` distinguishes the one legitimate "nothing to score" case: a
/// native CSV schedule's rows came from the production tool, so no model
/// produced them and there is no scoring pass to miss. It is therefore decided
/// **before** the resolution: a configured Decision Model must never make a
/// CSV parse report `ran`, because no request was issued for it.
pub(in crate::ai::workers) fn decision_telemetry(
    resolution: Option<&DecisionResolution>,
    native_csv: bool,
    scoring: crate::ai::decision_scoring::ScoringReport,
) -> DecisionTelemetry {
    if native_csv {
        return DecisionTelemetry {
            provider: None,
            model: None,
            outcome: DecisionOutcome::SkippedNotApplicable,
            failed_rows: 0,
        };
    }
    match resolution {
        Some(DecisionResolution::Available(pass)) => DecisionTelemetry {
            provider: Some(pass.provider),
            model: Some(pass.model.clone()),
            // `is_failure` — NOT `failed_rows > 0`: a pass whose requests never
            // answered is a failure even when no row had anything to score
            // (issue #767 review).
            outcome: if scoring.is_failure() {
                DecisionOutcome::ScoringFailed
            } else {
                DecisionOutcome::Ran
            },
            failed_rows: scoring.failed_rows,
        },
        Some(DecisionResolution::Unavailable { provider, model }) => DecisionTelemetry {
            provider: Some(*provider),
            model: Some(model.clone()),
            outcome: DecisionOutcome::ClientUnavailable,
            failed_rows: 0,
        },
        None => DecisionTelemetry {
            provider: None,
            model: None,
            outcome: DecisionOutcome::SkippedNoConfig,
            failed_rows: 0,
        },
    }
}

/// The resolved Decision Model configuration for one worker (issue #722,
/// design D3): client + `(provider, model)` pair the worker scores with.
pub struct DecisionPass {
    pub client: Arc<dyn DecisionClient>,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
}

/// The resolved PAGE-IMAGE pair of one schedule job (issue #1013).
///
/// Held as `Arc<dyn LlmClient>` rather than a second generic parameter on
/// [`super::schedule_worker::ScheduleImportWorker`]: the vision provider can have a different concrete
/// transport than the text one (`OllamaChatClient` for a local `ollama` vision
/// model, the OpenAI-compatible client for a hosted one), and a network-bound
/// dynamic dispatch does not justify threading a second type parameter through
/// every construction site and test harness. The flat-text path keeps using the
/// worker's own `client`.
#[derive(Clone)]
pub struct ScheduleVision {
    /// The transport that carries page images (its credential is already
    /// resolved into it).
    pub client: Arc<dyn LlmClient>,
    pub provider: breakdown_core::ai::LlmProvider,
    pub model: String,
    /// The attestation of the VISION provider ACCOUNT — a different account
    /// than the extraction one as soon as the providers differ (issue #968).
    pub zdr_attested: bool,
}

/// Whether ONE schedule job streams PAGE IMAGES through the multimodal vision
/// seam (issues #960/#1013).
///
/// **This is the single source of truth for the question, on purpose.** Two
/// places must agree on it: [`super::schedule_worker::ScheduleImportWorker::process`], which decides
/// which transport carries the pages, and the worker loop, which decides
/// whether a page transport has to be RESOLVED at all before the worker is
/// built. Two copies of the condition would drift, and the drift is not benign
/// in either direction: a job that streams but resolved no client would send its
/// pages to the assistant pair, and a job that does NOT stream but resolves one
/// fails before `process` on a credential it never uses (issue #1013 review).
///
/// A page image is only sent for a PDF: native CSV is parsed in-process and
/// plain text is one flat request. Since issue #1024 EVERY PDF adapter can
/// render pages (the pure-Rust engine renders in-process, and the `docling`
/// sidecar delegates to it), so the answer no longer depends on which parser
/// was selected — the former `legacy-pdftotext` exception is gone with that
/// adapter.
pub(crate) fn streams_page_images(source_format: breakdown_core::ai::SourceFormat) -> bool {
    source_format == breakdown_core::ai::SourceFormat::Pdf
}

/// The `(provider, model)` pair a schedule extraction is gated on (issues #1013,
/// #1190): the Vision slot when a PDF streams page images and the slot is
/// configured, else the assistant pair.
///
/// One source of truth for the pair the attempt's breaker stamp, the
/// worker-level hold check and the schedule page gate name. A job whose stamp
/// and gate disagree could never hold the `half_open` trial token of the pair it
/// actually calls.
pub(crate) fn schedule_extraction_pair<'a>(
    provider: breakdown_core::ai::LlmProvider,
    model: &'a str,
    vision: Option<(breakdown_core::ai::LlmProvider, &'a str)>,
    page_streaming: bool,
) -> (breakdown_core::ai::LlmProvider, &'a str) {
    match vision {
        Some((vision_provider, vision_model)) if page_streaming => (vision_provider, vision_model),
        _ => (provider, model),
    }
}

/// The resolved Decision Model of a job plus the usage it actually consumed,
/// as the cost snapshot needs it (issue #768).
///
/// `None` when the job ran no Decision-Model pass **or** the pass issued no
/// billable call (a configured pass on a preview with nothing to score spends
/// nothing). An absent component is not an unknown one: it means "this job has
/// no decision cost".
///
/// The accumulator carries the **per-call** ledger: the energy cap is applied
/// per provider request (issue #794), so the summed counters alone cannot be
/// priced honestly.
pub(in crate::ai::workers) type DecisionUsage =
    (breakdown_core::ai::LlmProvider, String, UsageAccumulator);

/// The cost snapshot's Decision-Model input, or `None` when no call happened.
///
/// **The call count decides, not the counters** (issue #768): a provider answer
/// may report no usage metadata at all, so an all-zero [`LlmCallUsage`] is a
/// recorded call with zero counters. Dropping it would hide the component — and
/// with it the honest `unknown`/`incomplete` verdict of an unpriced Decision
/// Model — from a job that did spend on one.
pub(in crate::ai::workers) fn decision_cost_input(
    decision: Option<&DecisionResolution>,
    accumulated: UsageAccumulator,
) -> Option<DecisionUsage> {
    if accumulated.calls == 0 {
        return None;
    }
    let pass = decision.and_then(DecisionResolution::pass)?;
    Some((pass.provider, pass.model.clone(), accumulated))
}

/// Look up one `(provider, model)` pricing row, degrading a read-model outage to
/// "unpriced" instead of failing a succeeded import (issue #675). `None` also
/// means "this component may not be priced", which the cost fold turns into an
/// honest `unknown`/`incomplete` rather than a fabricated number.
pub(in crate::ai::workers) async fn find_pricing_row(
    repo: Option<&dyn AiModelPricingRepository>,
    provider: breakdown_core::ai::LlmProvider,
    model: &str,
) -> Option<breakdown_core::ai::ModelPricing> {
    let repo = repo?;
    match repo.find_for_model(provider, model).await {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(
                provider = provider.as_str(),
                model,
                %error,
                "ai-extraction: pricing lookup failed; recording unknown cost"
            );
            None
        }
    }
}

/// Compute the immutable per-import cost snapshot (issue #675, design D3/D4;
/// per-component pricing since issue #768).
///
/// Prices the **extraction** usage with the extraction model's rate card and the
/// **Decision-Model** usage with the Decision Model's own rate card — two
/// separate lookups, because they are allowed to be different provider/model
/// pairs (split billing, #722/#723). Honest-degradation rule, applied per
/// component: a missing pricing row (e.g. Ollama, unpriced custom model) or an
/// unwired / failing repository yields `unknown` for **that** component — never
/// a fabricated zero price, never the other component's rate — while the raw
/// token/energy telemetry is still recorded.
///
/// Both components are priced over their **per-call** ledgers, so a provider
/// that caps energy per request is billed as the sum of those caps (issue
/// #794).
pub(in crate::ai::workers) async fn compute_cost_snapshot(
    pricing: Option<&dyn AiModelPricingRepository>,
    prior: &[BilledCall],
    // This attempt's paid requests, ALREADY attributed to the pair that billed
    // them. Attributed rather than assumed since issue #1013: one schedule
    // attempt can span two pairs (page images on the vision pair, flat text on
    // the assistant pair), and each group must be priced with its OWN rate card.
    attempt_calls: &[BilledCall],
    decision: Option<DecisionUsage>,
) -> CostBreakdown {
    let decision_component = match decision {
        Some((decision_provider, decision_model, usage)) => {
            let row = find_pricing_row(pricing, decision_provider, &decision_model).await;
            Some(breakdown_core::ai::cost::decision_cost_breakdown(
                decision_provider,
                &decision_model,
                usage.priced_calls(),
                row.as_ref(),
            ))
        }
        None => None,
    };

    // Issue #970 round 14: group the extraction requests by the pair that
    // billed them. The pair comes from configuration, so the ledger can span
    // several; every group is priced with its OWN rate card and keeps its own
    // per-request energy caps.
    let mut groups: Vec<(LlmProvider, String, Vec<LlmCallUsage>)> = Vec::new();
    for call in prior.iter().chain(attempt_calls.iter()) {
        match groups
            .iter_mut()
            .find(|(grouped_provider, grouped_model, _)| {
                *grouped_provider == call.provider && *grouped_model == call.model
            }) {
            Some((_, _, calls)) => calls.push(call.usage),
            None => groups.push((call.provider, call.model.clone(), vec![call.usage])),
        }
    }
    // Resolve each group's pricing row (one lookup per pair, as before).
    let mut rows: Vec<Option<breakdown_core::ai::ModelPricing>> = Vec::with_capacity(groups.len());
    for (group_provider, group_model, _) in &groups {
        let row = find_pricing_row(pricing, *group_provider, group_model).await;
        if row.is_none() {
            tracing::debug!(
                provider = group_provider.as_str(),
                model = group_model.as_str(),
                "ai-extraction: extraction pricing unavailable; recording unknown extraction cost"
            );
        }
        rows.push(row);
    }

    let priced: Vec<breakdown_core::ai::cost::ExtractionGroup<'_>> = groups
        .iter()
        .zip(rows.iter())
        .map(
            |((_, _, calls), row)| breakdown_core::ai::cost::ExtractionGroup {
                pricing: row.as_ref(),
                calls: calls.as_slice(),
            },
        )
        .collect();

    breakdown_core::ai::cost::cost_breakdown_grouped(&priced, decision_component.as_ref())
}

#[cfg(test)]
mod tests {
    use super::schedule_extraction_pair;
    use breakdown_core::ai::LlmProvider;

    #[test]
    fn the_schedule_extraction_pair_is_the_vision_slot_only_for_page_streaming_pdfs() {
        let assistant = (LlmProvider::Neuralwatt, "assistant-model");
        let vision = (LlmProvider::Ovhcloud, "vision-model");
        assert_eq!(
            schedule_extraction_pair(assistant.0, assistant.1, Some(vision), true),
            vision,
            "a streaming PDF schedule is gated on the Vision slot"
        );
        assert_eq!(
            schedule_extraction_pair(assistant.0, assistant.1, Some(vision), false),
            assistant,
            "a flat schedule is gated on the assistant pair"
        );
        assert_eq!(
            schedule_extraction_pair(assistant.0, assistant.1, None, true),
            assistant,
            "without a Vision slot the assistant pair serves the pages"
        );
    }
}
