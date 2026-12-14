// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Tests for [`super::extraction_band`] (issue #1089, lever 5).

use super::{
    ExtractionBandVerdict, MEASURED_PAIRS, extraction_band_verdict, extraction_model_acceptable,
    supports_script_extraction,
};
use crate::ai::ports::LlmProvider;

/// The three measured pairs carry the verdict their own runs support.
#[test]
fn the_measured_pairs_carry_their_measured_verdict() {
    assert_eq!(
        extraction_band_verdict(LlmProvider::Neuralwatt, "glm-5.3"),
        ExtractionBandVerdict::InBand
    );
    assert_eq!(
        extraction_band_verdict(LlmProvider::Neuralwatt, "glm-5.3-flash"),
        ExtractionBandVerdict::InBand
    );
    assert_eq!(
        extraction_band_verdict(LlmProvider::Neuralwatt, "deepseek-v4.1-flash"),
        ExtractionBandVerdict::OutOfBand
    );
}

/// A pair nobody measured is `Unmeasured` — never `InBand` (a capability nobody
/// verified) and never `OutOfBand` (a refusal nobody measured).
#[test]
fn an_unmeasured_pair_is_neither_asserted_nor_refused() {
    for (provider, model) in [
        (LlmProvider::Neuralwatt, "kimi-k3.1-pro"),
        (LlmProvider::OpenAI, "gpt-6-luna"),
        (LlmProvider::Ollama, "qwen3:8b"),
    ] {
        assert_eq!(
            extraction_band_verdict(provider, model),
            ExtractionBandVerdict::Unmeasured,
            "{provider:?}/{model}"
        );
        assert!(!supports_script_extraction(provider, model));
        assert!(
            extraction_model_acceptable(provider, model),
            "an unmeasured pair must stay saveable"
        );
    }
}

/// The comparison is an exact model-ID match: a case variant is a DIFFERENT id
/// on the provider, so a different case must not inherit a verdict.
#[test]
fn the_verdict_is_an_exact_model_id_match() {
    assert_eq!(
        extraction_band_verdict(LlmProvider::Neuralwatt, "DeepSeek-V4.1-Flash"),
        ExtractionBandVerdict::Unmeasured
    );
    assert!(extraction_model_acceptable(
        LlmProvider::Neuralwatt,
        "DeepSeek-V4.1-Flash"
    ));
}

/// The verdict is per PAIR, not per model name: the same model ID on another
/// provider has its own (here: absent) measurement. That is the honest reading
/// of a per-pair band and it means a second provider is never refused on the
/// first one's evidence.
#[test]
fn the_verdict_is_scoped_to_the_pair() {
    assert_eq!(
        extraction_band_verdict(LlmProvider::OpenCodeGo, "deepseek-v4.1-flash"),
        ExtractionBandVerdict::Unmeasured
    );
    assert!(extraction_model_acceptable(
        LlmProvider::OpenCodeGo,
        "deepseek-v4.1-flash"
    ));
}

/// Only the out-of-band pair is refused; the two in-band pairs stay saveable and
/// are the only ones that advertise the capability.
#[test]
fn only_a_measured_out_of_band_pair_is_refused() {
    assert!(!extraction_model_acceptable(
        LlmProvider::Neuralwatt,
        "deepseek-v4.1-flash"
    ));
    assert!(!supports_script_extraction(
        LlmProvider::Neuralwatt,
        "deepseek-v4.1-flash"
    ));

    for model in ["glm-5.3", "glm-5.3-flash"] {
        assert!(extraction_model_acceptable(LlmProvider::Neuralwatt, model));
        assert!(supports_script_extraction(LlmProvider::Neuralwatt, model));
    }
}

/// The capability flag must never be `true` for a pair the save edge refuses —
/// a client that trusts the flag would otherwise offer exactly the model the
/// server answers with a 422.
#[test]
fn the_capability_flag_never_contradicts_the_save_edge() {
    for (provider, model, verdict) in MEASURED_PAIRS {
        if *verdict == ExtractionBandVerdict::OutOfBand {
            assert!(
                !supports_script_extraction(*provider, model),
                "{provider:?}/{model} is refused, so it must not advertise the capability"
            );
            assert!(!extraction_model_acceptable(*provider, model));
        }
    }
}

/// One row per pair: a duplicate would make the table's verdict order-dependent.
#[test]
fn the_table_declares_every_pair_once() {
    let mut seen = Vec::new();
    for (provider, model, _) in MEASURED_PAIRS {
        assert!(
            !seen.contains(&(*provider, *model)),
            "{provider:?}/{model} appears twice"
        );
        seen.push((*provider, *model));
    }
}
