// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Issue #1023 — folding model rows that merely restate their chunk's heading.
//!
//! The deterministic chunker cuts exactly one block per scene the document's own
//! `SCRIPT REPORT` index declares, so a model row beyond the first that says
//! nothing but the chunk heading again is a layout artefact of the block being
//! read as a second scene. Measured on `292.pdf` before the fix: 40 declared
//! scenes, 71 preview rows, eleven of them repeating a 275-character summary.
//!
//! These are predicate-level tests: the fold itself lives inside the per-chunk
//! merge loop of the script worker, where the counter (`scenes_folded`) is what
//! makes a fold observable in the job log.

use breakdown_core::ai::DraftScene;

use super::workers::restates_chunk_heading;

/// A model row carrying `heading` as its `draft_ref` — the field the prompt tells
/// the model to fill with the block's heading verbatim.
fn row(heading: &str) -> DraftScene {
    DraftScene {
        draft_ref: heading.to_owned(),
        ..Default::default()
    }
}

#[test]
fn a_row_that_repeats_the_chunk_heading_is_folded() {
    assert!(restates_chunk_heading(
        &row("I/T - KLINIKUM / PATIENTENZIMMER EDDI"),
        "I/T - KLINIKUM / PATIENTENZIMMER EDDI"
    ));
    // Label, day column, look-alike dashes and whitespace are layout: the same
    // scene must fold no matter which of them the model echoed.
    assert!(restates_chunk_heading(
        &row("65 I/T - KLINIKUM / PATIENTENZIMMER EDDI Tag 1"),
        "I/T\u{00A0}- KLINIKUM / PATIENTENZIMMER EDDI"
    ));
}

#[test]
fn a_row_carrying_the_observed_numbering_suffix_is_folded() {
    // The measured over-production shape: one chunk, eleven rows, the first one
    // the real scene and the rest the same heading with `(2)` … `(11)` appended.
    let chunk = "I/T - KLINIKUM / PATIENTENZIMMER EDDI";
    for suffix in 2..=11 {
        assert!(
            restates_chunk_heading(
                &row(&format!(
                    "65. I/T - KLINIKUM / PATIENTENZIMMER EDDI ({suffix})"
                )),
                chunk
            ),
            "suffix ({suffix}) must fold"
        );
    }
}

#[test]
fn a_genuinely_different_scene_is_never_folded() {
    let chunk = "I/T - KLINIKUM / PATIENTENZIMMER EDDI";
    assert!(!restates_chunk_heading(
        &row("I/T - KLINIKUM / OP / WASCHRAUM"),
        chunk
    ));
    // A trailing `(2)` is only a numbering artefact when the heading in front of
    // it IS the chunk heading.
    assert!(!restates_chunk_heading(
        &row("I/T - KLINIKUM / LABOR (2)"),
        chunk
    ));
    // A set name that merely continues the same words is a different set.
    assert!(!restates_chunk_heading(
        &row("I/T - KLINIKUM / PATIENTENZIMMER EDDI / FLUR"),
        chunk
    ));
    // An empty heading pair never matches (nothing to fold towards).
    assert!(!restates_chunk_heading(&row(""), ""));
}
