// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Measured extraction-quality band per `(provider, model)` pair (issue #1089,
//! ASD-ST100, lever 5).
//!
//! The band itself — its metrics, its floors and the measurement behind each
//! number — lives in `docs/ai/model-parity-band.md` and in the probe that
//! writes `config/ai_model_parity.tsv`. That file is the scoreboard; this module
//! is the *catalogue* reading of it, i.e. the one place where "may this pair
//! serve as an extraction model?" becomes a decision the save edge can enforce.
//!
//! Why a verdict and not a boolean: the honest answer for most curated models is
//! "never measured", which is neither "in the band" nor "incapable". A bool
//! would have to collapse that state into one of the two, and both collapses lie
//! — `true` asserts a capability nobody verified (the exact sin
//! `ModelInfo::supports_vision` avoids by staying `false`), `false` refuses a
//! model no measurement ever faulted.

use super::ports::LlmProvider;

/// The measured extraction-band verdict of one `(provider, model)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractionBandVerdict {
    /// Measured on the corpus, and every band metric held (a gap that a repeat
    /// run closed and did not repeat is not a violation — the band's own rule
    /// is a floor with tolerance over `n >= 2`).
    InBand,
    /// Measured on the corpus, and at least one band metric was violated in
    /// EVERY measured run of the pair. This is the only verdict that refuses a
    /// config save.
    OutOfBand,
    /// Never measured at this effort on this document. Neither asserted nor
    /// refused — the operator's own catalogue is the only evidence there is.
    Unmeasured,
}

/// Pairs whose extraction quality has been measured against the band, with the
/// verdict the measurement supports.
///
/// **Source of truth for every entry: `config/ai_model_parity.tsv`** (the probe
/// writes it, nobody types it) together with the per-lever tables in
/// `docs/ai/model-parity-band.md`. The comment on each row names the runs so a
/// reviewer can re-derive the verdict instead of trusting it.
///
/// Only a pair that appears here can be refused. A new programme model needs a
/// measurement, not an entry in this list — the same discipline the band doc
/// states for its own metrics.
const MEASURED_PAIRS: &[(LlmProvider, &str, ExtractionBandVerdict)] = &[
    // Two runs at `low` on `292.pdf` (49001211068, 49002853059): 0 band gaps in
    // the baseline runs (48618473618, 48822388215) and inside the band in the
    // second lever-(1) run; the one gap of the first lever run
    // (`scenes_with_content == scenes_returned`, a single identity-less row) was
    // closed by its repeat run and never repeated.
    (
        LlmProvider::Neuralwatt,
        "glm-5.3",
        ExtractionBandVerdict::InBand,
    ),
    // Same runs, same shape: inside in the baseline pair and in the repeat; the
    // one empty row of its first lever-(1) run did not repeat.
    (
        LlmProvider::Neuralwatt,
        "glm-5.3-flash",
        ExtractionBandVerdict::InBand,
    ),
    // The one pair outside the band, in both post-lever runs (3 gaps, then 2).
    // `outfits_unlisted_character` is violated in BOTH: 6 of 21 (29 %) and 7 of
    // 26 (27 %) against the 15 % ceiling — the metric lever (1) targets, which
    // moved it from its own baseline (7 of 23 = 30 %, 9 of 25 = 36 %) and still
    // left it outside. `character_grounding`
    // straddles the 90 % floor (93 / 89). Verdict: measured, and incapable of
    // the band *as measured* — which is what lever (5) refuses.
    (
        LlmProvider::Neuralwatt,
        "deepseek-v4.1-flash",
        ExtractionBandVerdict::OutOfBand,
    ),
];

/// The measured band verdict of `(provider, model)`.
///
/// Exact match on the model ID, like [`super::vision::is_curated_vision_model`]:
/// provider model IDs are case-sensitive, and a case-insensitive comparison
/// would attribute one model's measurement to another.
#[must_use]
pub fn extraction_band_verdict(provider: LlmProvider, model: &str) -> ExtractionBandVerdict {
    MEASURED_PAIRS
        .iter()
        .find(|(pair_provider, pair_model, _)| *pair_provider == provider && *pair_model == model)
        .map_or(ExtractionBandVerdict::Unmeasured, |(_, _, verdict)| {
            *verdict
        })
}

/// The capability flag the model catalogue publishes
/// ([`super::ports::ModelInfo::supports_script_extraction`]).
///
/// `true` **only** for a pair measured inside the band: an unverified capability
/// is never asserted, so an unmeasured pair reports `false` exactly like the
/// vision flag does. The flag is a *hint* — the picker must not hide an
/// unmeasured model, because [`extraction_model_acceptable`] accepts it.
#[must_use]
pub fn supports_script_extraction(provider: LlmProvider, model: &str) -> bool {
    extraction_band_verdict(provider, model) == ExtractionBandVerdict::InBand
}

/// Whether a configuration may SAVE `(provider, model)` as its extraction
/// (assistant) model — the guard behind issue #1089's acceptance criterion 5.
///
/// Refused: a pair measured OUTSIDE the band, i.e. one whose own measurement
/// says the levers did not bring it in. Accepted: every other pair, including
/// the unmeasured ones — the refusal is a measured statement, never a
/// precaution, and the catalogue itself is untouched (no model is ever removed;
/// #1079 AC5 and this issue's own non-goals).
#[must_use]
pub fn extraction_model_acceptable(provider: LlmProvider, model: &str) -> bool {
    extraction_band_verdict(provider, model) != ExtractionBandVerdict::OutOfBand
}

#[cfg(test)]
#[path = "extraction_band_tests.rs"]
mod extraction_band_tests;
