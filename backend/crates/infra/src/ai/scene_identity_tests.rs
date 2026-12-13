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

use breakdown_core::ai::{DraftCharacter, DraftOutfit, DraftScene, resolve_outfit_character_refs};

use super::workers::{
    fold_chunk_rows, restates_chunk_heading, retained_scene_number, retry_row_for,
};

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

// Review round 1 (PR #1025) — the fold must not lose, invent or hide data.
// ---------------------------------------------------------------------------

/// A row with a `draft_ref` AND a summary, for the content-merge assertions.
fn row_with(heading: &str, summary: &str) -> DraftScene {
    DraftScene {
        draft_ref: heading.to_owned(),
        summary: Some(summary.to_owned()),
        ..Default::default()
    }
}

#[test]
fn only_a_complete_numbering_suffix_is_an_artifact() {
    let chunk = "I/T - KLINIKUM / PATIENTENZIMMER EDDI";
    assert!(restates_chunk_heading(
        &row("I/T - KLINIKUM / PATIENTENZIMMER EDDI (2)"),
        chunk
    ));
    // A parenthesized integer with TRAILING heading text is a different set, not
    // the block's numbering residue (review round 1: the check accepted any
    // remainder starting with `(` and a digit).
    for different in [
        "I/T - KLINIKUM / PATIENTENZIMMER EDDI (2) / FLUR",
        "I/T - KLINIKUM / PATIENTENZIMMER EDDI (2",
        "I/T - KLINIKUM / PATIENTENZIMMER EDDI ()",
        "I/T - KLINIKUM / PATIENTENZIMMER EDDI (zwei)",
        "I/T - KLINIKUM / PATIENTENZIMMER EDDI 2",
    ] {
        assert!(
            !restates_chunk_heading(&row(different), chunk),
            "{different:?} is not a numbering artifact of the chunk"
        );
    }
}

#[test]
fn a_folded_row_keeps_its_content_and_its_uncertainty_target() {
    // Review round 1: `continue` discarded the folded row's content, and every
    // uncertainty kept naming the model row index, which no longer existed.
    let folded = fold_chunk_rows(
        vec![
            row_with("I/T - KLINIKUM / OP", "Leyla wartet."),
            row_with("I/T - KLINIKUM / OP (2)", "Leyla wartet."),
            row_with("I/T - KLINIKUM / LABOR", "Matteo kommt."),
        ],
        "I/T - KLINIKUM / OP",
        ("", ""),
        false,
    );
    assert_eq!(folded.rows.len(), 2, "the duplicate is folded");
    assert_eq!(folded.folded, 1);
    assert_eq!(
        folded.retained,
        vec![0, 0, 1],
        "the folded row maps to the row it was merged into"
    );
    assert!(
        folded.unreconciled.is_empty(),
        "a restated heading is the block's own residue, not a lost scene"
    );
}

#[test]
fn a_second_row_of_a_documented_scene_is_merged_and_reported() {
    // Review round 1: a chunk that declares ONE scene accepted a second,
    // differently worded row as a scene identity of its own.
    let chunk = "I/T - KLINIKUM / OP";
    let rows = vec![
        row_with(chunk, "Leyla wartet."),
        row_with("I/T - KLINIKUM / LABOR", "Matteo kommt."),
    ];
    let documented = fold_chunk_rows(rows.clone(), chunk, ("", ""), true);
    assert_eq!(documented.rows.len(), 1, "one document scene, one row");
    assert_eq!(documented.folded, 1);
    assert_eq!(
        documented.unreconciled,
        vec!["I/T - KLINIKUM / LABOR".to_owned()],
        "the reviewer is told which row was absorbed"
    );
    // A script that declares no identity keeps the pre-#1023 behaviour: the
    // chunker's cut is not a scene contract there.
    let undeclared = fold_chunk_rows(rows, chunk, ("", ""), false);
    assert_eq!(undeclared.rows.len(), 2);
    assert_eq!(undeclared.folded, 0);
}

#[test]
fn a_folded_row_contributes_its_figures_and_reports_a_conflicting_value() {
    let mut base = row_with("I/T - KLINIKUM / OP", "Leyla wartet.");
    base.characters = vec!["Leyla".into()];
    let mut extra = row_with("I/T - KLINIKUM / OP (2)", "Matteo kommt.");
    extra.characters = vec!["Leyla".into(), "Matteo".into()];
    let folded = fold_chunk_rows(vec![base, extra], "I/T - KLINIKUM / OP", ("", ""), true);
    let retained = folded
        .rows
        .first()
        .unwrap_or_else(|| panic!("the chunk's row must survive"));
    let names: Vec<&str> = retained
        .characters
        .iter()
        .map(|character| character.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["Leyla", "Matteo"],
        "identical names deduplicate"
    );
    assert_eq!(
        retained.summary.as_deref(),
        Some("Leyla wartet."),
        "the retained row keeps its own value"
    );
    assert_eq!(folded.conflicts.len(), 1, "{:?}", folded.conflicts);
    assert!(
        folded.conflicts[0].contains("Matteo kommt."),
        "the conflicting value is named: {:?}",
        folded.conflicts
    );
}

#[test]
fn the_document_scene_number_beats_a_disagreeing_model_number() {
    // Review round 1 (outside diff): the model's `8` survived the index's `7`,
    // so the preview row and `scene_details()` used an identity the document
    // never bound to that block.
    assert_eq!(retained_scene_number(Some(7), Some(8)), Some(7));
    assert_eq!(retained_scene_number(Some(7), None), Some(7));
    assert_eq!(
        retained_scene_number(None, Some(8)),
        Some(8),
        "a document without an index leaves the model's number alone"
    );
    assert_eq!(retained_scene_number(None, None), None);
}

#[test]
fn a_folded_outfit_unions_its_pieces_and_names_a_differing_quote() {
    // Review round 2: a same-name outfit was deduplicated WHOLE, so the second
    // extraction's garments and quote vanished without a trace.
    use breakdown_core::ai::{DraftOutfit, DraftPiece};

    let outfit = |quote: &str, piece: &str| DraftOutfit {
        character_ref: None,
        character_name: "Leyla".to_owned(),
        name: "OP-Kleidung".to_owned(),
        pieces: vec![DraftPiece {
            name: piece.to_owned(),
            ..DraftPiece::default()
        }],
        source_quote: quote.to_owned(),
        ..DraftOutfit::default()
    };
    let mut base = row_with("I/T - KLINIKUM / OP", "Leyla wartet.");
    base.outfits = vec![outfit("Leyla im OP-Kasack", "OP-Kasack")];
    let mut extra = row_with("I/T - KLINIKUM / OP (2)", "Leyla wartet.");
    extra.outfits = vec![outfit("Leyla im OP-Kasack und der Haube", "OP-Haube")];

    // The chunk states BOTH quotes, so the two extractions really disagree about
    // what supports the look — the ambiguous case, which must be reported.
    let chunk = (
        "Leyla im OP-Kasack\nLeyla im OP-Kasack und der Haube",
        "Leyla im OP-Kasack\nLeyla im OP-Kasack und der Haube",
    );
    let folded = fold_chunk_rows(vec![base, extra], "I/T - KLINIKUM / OP", chunk, true);
    let retained = folded
        .rows
        .first()
        .unwrap_or_else(|| panic!("the chunk's row must survive"));
    assert_eq!(retained.outfits.len(), 1, "one look, not two");
    let pieces: Vec<&str> = retained.outfits[0]
        .pieces
        .iter()
        .map(|piece| piece.name.as_str())
        .collect();
    assert_eq!(
        pieces,
        vec!["OP-Kasack", "OP-Haube"],
        "the garments of both extractions survive"
    );
    assert!(
        folded
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("OP-Kasack und der Haube")),
        "the differing quote is named: {:?}",
        folded.conflicts
    );
}

#[test]
fn a_folded_outfit_takes_the_quote_the_chunk_supports() {
    // Review round 3: merging before the grounding check let a folded row carry a
    // quote the chunk never states — and then take the look down with it, because
    // `verify_draft_outfits_with_normalized` drops an ungrounded outfit.
    use breakdown_core::ai::{DraftOutfit, DraftPiece};

    let outfit = |quote: &str| DraftOutfit {
        character_ref: None,
        character_name: "Leyla".to_owned(),
        name: "OP-Kleidung".to_owned(),
        pieces: vec![DraftPiece {
            name: "OP-Kasack".to_owned(),
            ..DraftPiece::default()
        }],
        source_quote: quote.to_owned(),
        ..DraftOutfit::default()
    };
    // The chunk states exactly one of the two quotes.
    let chunk = (
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
    );
    let heading = "I/T - KLINIKUM / OP";

    // Order 1: the retained quote is grounded, the folded one is not → the retained
    // quote stays and the other is NAMED.
    let mut base = row_with(heading, "Leyla wartet.");
    base.outfits = vec![outfit("Leyla im OP-Kasack")];
    let mut extra = row_with(heading, "Leyla wartet.");
    extra.outfits = vec![outfit("Leyla im OP-Kasack und der Haube")];
    let grounded_first = fold_chunk_rows(vec![base, extra], heading, chunk, true);
    let retained = grounded_first
        .rows
        .first()
        .and_then(|row| row.outfits.first())
        .unwrap_or_else(|| panic!("the outfit must survive"));
    assert_eq!(retained.source_quote, "Leyla im OP-Kasack");
    assert!(
        grounded_first
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("und der Haube")),
        "the dropped quote is named: {:?}",
        grounded_first.conflicts
    );

    // Order 2 (the mirror): the folded quote is the grounded one → the look keeps it
    // instead of being dropped for an hallucinated quote, and that swap is a repair,
    // not an ambiguity.
    let mut base = row_with(heading, "Leyla wartet.");
    base.outfits = vec![outfit("Leyla im OP-Kasack und der Haube")];
    let mut extra = row_with(heading, "Leyla wartet.");
    extra.outfits = vec![outfit("Leyla im OP-Kasack")];
    let repaired = fold_chunk_rows(vec![base, extra], heading, chunk, true);
    let retained = repaired
        .rows
        .first()
        .and_then(|row| row.outfits.first())
        .unwrap_or_else(|| panic!("the outfit must survive"));
    assert_eq!(
        retained.source_quote, "Leyla im OP-Kasack",
        "the chunk supports only this quote"
    );
    assert!(
        repaired.conflicts.is_empty(),
        "a repair is not an ambiguity: {:?}",
        repaired.conflicts
    );
}

#[test]
fn a_merged_look_passes_the_final_grounding_check_in_both_quote_orders() {
    // Review round 5: the pieces were unioned regardless of grounding, so the
    // unsupported extraction's garments rode along under the supported quote — and
    // the final `verify_draft_outfits_with_normalized` could not see it. The check
    // stays at the outfit level; the pieces of an unsupported extraction are named
    // instead of merged.
    use breakdown_core::ai::{DraftOutfit, DraftPiece, verify_draft_outfits_with_normalized};

    let outfit = |quote: &str, piece: &str| DraftOutfit {
        character_ref: None,
        character_name: "Leyla".to_owned(),
        name: "OP-Kleidung".to_owned(),
        pieces: vec![DraftPiece {
            name: piece.to_owned(),
            ..DraftPiece::default()
        }],
        source_quote: quote.to_owned(),
        ..DraftOutfit::default()
    };
    // The chunk states exactly one of the two quotes.
    let chunk = (
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
    );
    let heading = "I/T - KLINIKUM / OP";
    let row = |quote: &str, piece: &str| {
        let mut scene = row_with(heading, "Leyla wartet.");
        scene.characters = vec!["Leyla".into()];
        scene.outfits = vec![outfit(quote, piece)];
        scene
    };

    // Order 1: the RETAINED quote is the supported one.
    let folded = fold_chunk_rows(
        vec![
            row("Leyla im OP-Kasack", "OP-Kasack"),
            row("Leyla im OP-Kasack und der Haube", "OP-Haube"),
        ],
        heading,
        chunk,
        true,
    );
    let mut merged = folded
        .rows
        .first()
        .cloned()
        .unwrap_or_else(|| panic!("the chunk's row must survive"));
    assert!(
        verify_draft_outfits_with_normalized(&mut merged, chunk.0, chunk.1).is_empty(),
        "the look survives the final grounding check"
    );
    assert_eq!(
        pieces_of(&merged),
        vec!["OP-Kasack"],
        "the unsupported extraction's garment did not ride along"
    );
    assert!(
        folded
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("OP-Haube")),
        "and it is named: {:?}",
        folded.conflicts
    );

    // Order 2 (the repair): the FOLDED quote is the supported one.
    let folded = fold_chunk_rows(
        vec![
            row("Leyla im OP-Kasack und der Haube", "OP-Haube"),
            row("Leyla im OP-Kasack", "OP-Kasack"),
        ],
        heading,
        chunk,
        true,
    );
    let mut merged = folded
        .rows
        .first()
        .cloned()
        .unwrap_or_else(|| panic!("the chunk's row must survive"));
    assert!(
        verify_draft_outfits_with_normalized(&mut merged, chunk.0, chunk.1).is_empty(),
        "the repaired look survives too"
    );
    assert_eq!(
        pieces_of(&merged),
        vec!["OP-Kasack"],
        "the supported extraction's garment is the look"
    );
    assert!(
        folded
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("OP-Haube")),
        "the unsupported garment is named here as well: {:?}",
        folded.conflicts
    );
}

/// The garment names of the row's first outfit.
fn pieces_of(row: &DraftScene) -> Vec<&str> {
    row.outfits.first().map_or_default(|outfit| {
        outfit
            .pieces
            .iter()
            .map(|piece| piece.name.as_str())
            .collect()
    })
}

// Review round 6 — the fold must not let response ORDER or a degraded index decide
// an identity, and it must report what it changed.
// ---------------------------------------------------------------------------

#[test]
fn the_chunk_s_own_row_wins_over_response_order() {
    // A chunk headed `OP` answered `[LABOR, OP]`: keeping the FIRST row as the chunk's
    // own let the document stamp OP's number onto the LABOR row.
    let folded = fold_chunk_rows(
        vec![
            row_with("I/T - KLINIKUM / LABOR", "Matteo kommt."),
            row_with("I/T - KLINIKUM / OP", "Leyla wartet."),
        ],
        "I/T - KLINIKUM / OP",
        ("", ""),
        true,
    );
    assert_eq!(folded.rows.len(), 1);
    assert_eq!(
        folded.rows[0].draft_ref, "I/T - KLINIKUM / OP",
        "the heading-matching row is the chunk's own"
    );
    assert_eq!(
        folded.unreconciled,
        vec!["I/T - KLINIKUM / LABOR".to_owned()],
        "the absorbed identity is reported"
    );
    assert_eq!(
        folded.retained,
        vec![0, 0],
        "both model rows map onto the retained one"
    );
}

#[test]
fn a_folded_row_reports_a_conflicting_mood() {
    // The document backfill only fills a `None`, so a silent first-wins left the row
    // with one extraction's set shorthand and nothing else.
    let mut base = row_with("I/T - KLINIKUM / OP", "Leyla wartet.");
    base.mood = Some("I/T".to_owned());
    let mut extra = row_with("I/T - KLINIKUM / OP (2)", "Leyla wartet.");
    extra.mood = Some("I/N".to_owned());
    let folded = fold_chunk_rows(vec![base, extra], "I/T - KLINIKUM / OP", ("", ""), true);
    let retained = folded
        .rows
        .first()
        .unwrap_or_else(|| panic!("the chunk's row must survive"));
    assert_eq!(retained.mood.as_deref(), Some("I/T"));
    assert!(
        folded
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("I/N")),
        "the disagreement is named: {:?}",
        folded.conflicts
    );
}

#[test]
fn a_folded_meta_summary_never_beats_a_real_one() {
    // The retained row's meta-summary ("Der Block beschreibt …") won the merge and was
    // then nulled by the sanitizer, leaving the scene without a summary while the
    // folded row's real one was discarded.
    let mut base = row_with(
        "I/T - KLINIKUM / OP",
        "Outline-style block with heading and day marker only.",
    );
    base.summary = Some("Outline-style block with heading and day marker only.".to_owned());
    let extra = row_with(
        "I/T - KLINIKUM / OP (2)",
        "Leyla wartet vor der Tür und geht dann.",
    );
    let folded = fold_chunk_rows(vec![base, extra], "I/T - KLINIKUM / OP", ("", ""), true);
    let retained = folded
        .rows
        .first()
        .unwrap_or_else(|| panic!("the chunk's row must survive"));
    assert_eq!(
        retained.summary.as_deref(),
        Some("Leyla wartet vor der Tür und geht dann."),
        "the surviving summary is the real one"
    );
}

#[test]
fn a_folded_outfit_grounds_its_description_in_both_quote_orders() {
    // Review round 7: the pieces followed the grounding decision, the DESCRIPTIONS did
    // not — an unsupported extraction's notes survived under the other one's quote.
    use breakdown_core::ai::{DraftOutfit, DraftPiece};

    let outfit = |quote: &str, notes: &str| DraftOutfit {
        character_ref: None,
        character_name: "Leyla".to_owned(),
        name: "OP-Kleidung".to_owned(),
        pieces: vec![DraftPiece {
            name: "OP-Kasack".to_owned(),
            ..DraftPiece::default()
        }],
        notes: Some(notes.to_owned()),
        source_quote: quote.to_owned(),
        ..DraftOutfit::default()
    };
    let chunk = (
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
    );
    let heading = "I/T - KLINIKUM / OP";

    // Order 1: the retained quote is grounded → its description stays, the folded one is
    // named.
    let mut base = row_with(heading, "Leyla wartet.");
    base.outfits = vec![outfit("Leyla im OP-Kasack", "Kasack, frisch gebügelt")];
    let mut extra = row_with(heading, "Leyla wartet.");
    extra.outfits = vec![outfit(
        "Leyla im OP-Kasack und der Haube",
        "Kasack mit Haube",
    )];
    let kept = fold_chunk_rows(vec![base, extra], heading, chunk, true);
    let retained = kept
        .rows
        .first()
        .and_then(|row| row.outfits.first())
        .unwrap_or_else(|| panic!("the look must survive"));
    assert_eq!(retained.notes.as_deref(), Some("Kasack, frisch gebügelt"));
    assert!(
        kept.conflicts
            .iter()
            .any(|conflict| conflict.contains("Kasack mit Haube")),
        "the dropped description is named: {:?}",
        kept.conflicts
    );

    // Order 2: the FOLDED quote is the grounded one → its description wins, and the
    // retained one is named.
    let mut base = row_with(heading, "Leyla wartet.");
    base.outfits = vec![outfit(
        "Leyla im OP-Kasack und der Haube",
        "Kasack mit Haube",
    )];
    let mut extra = row_with(heading, "Leyla wartet.");
    extra.outfits = vec![outfit("Leyla im OP-Kasack", "Kasack, frisch gebügelt")];
    let repaired = fold_chunk_rows(vec![base, extra], heading, chunk, true);
    let retained = repaired
        .rows
        .first()
        .and_then(|row| row.outfits.first())
        .unwrap_or_else(|| panic!("the look must survive"));
    assert_eq!(
        retained.notes.as_deref(),
        Some("Kasack, frisch gebügelt"),
        "the supported extraction's description is the look"
    );
    assert!(
        repaired
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("Kasack mit Haube")),
        "the unsupported description is named: {:?}",
        repaired.conflicts
    );
}

#[test]
fn a_grounded_look_never_takes_an_ungrounded_description() {
    // Review round 8: the retained extraction IS grounded but has no notes, and the
    // ungrounded one's description filled the `None` — unsupported text reaching the
    // look in the one direction the round-7 check did not cover.
    use breakdown_core::ai::DraftOutfit;

    let outfit = |quote: &str, notes: Option<&str>| DraftOutfit {
        character_ref: None,
        character_name: "Leyla".to_owned(),
        name: "OP-Kleidung".to_owned(),
        notes: notes.map(str::to_owned),
        source_quote: quote.to_owned(),
        ..DraftOutfit::default()
    };
    let chunk = (
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
        "I/T - KLINIKUM / OP\nLeyla im OP-Kasack.",
    );
    let heading = "I/T - KLINIKUM / OP";
    let mut base = row_with(heading, "Leyla wartet.");
    base.outfits = vec![outfit("Leyla im OP-Kasack", None)];
    let mut extra = row_with(heading, "Leyla wartet.");
    extra.outfits = vec![outfit(
        "Leyla im OP-Kasack und der Haube",
        Some("Kasack mit Haube"),
    )];
    let folded = fold_chunk_rows(vec![base, extra], heading, chunk, true);
    let retained = folded
        .rows
        .first()
        .and_then(|row| row.outfits.first())
        .unwrap_or_else(|| panic!("the look must survive"));
    assert_eq!(
        retained.notes, None,
        "an ungrounded description cannot fill the look"
    );
    assert!(
        folded
            .conflicts
            .iter()
            .any(|conflict| conflict.contains("Kasack mit Haube")),
        "and it is named: {:?}",
        folded.conflicts
    );
}

#[test]
fn several_rows_without_the_chunk_heading_are_an_ambiguity() {
    // The document declares ONE scene for the block and the model answered two rows,
    // NEITHER of which restates the heading: which row carries the document's scene
    // number would be decided by answer order.
    let folded = fold_chunk_rows(
        vec![
            row_with("I/T - KLINIKUM / LABOR", "Matteo kommt."),
            row_with("I/T - KLINIKUM / KÜCHE", "Leyla wartet."),
        ],
        "I/T - KLINIKUM / OP",
        ("", ""),
        true,
    );
    assert!(
        folded.heading_unmatched,
        "neither row restates the chunk heading"
    );
    assert_eq!(folded.rows.len(), 1);
    // ONE row is not an ambiguity: the document's number lands on it whatever the model
    // called it.
    let single = fold_chunk_rows(
        vec![row_with("I/T - KLINIKUM / LABOR", "Matteo kommt.")],
        "I/T - KLINIKUM / OP",
        ("", ""),
        true,
    );
    assert!(!single.heading_unmatched);
}

#[test]
fn a_folded_meta_summary_rewrite_stays_visible() {
    // Review round 9: the fold sanitizes the candidates, so the later guard sees `None`
    // and reports `false` — which silently dropped the #722 rewrite signal (telemetry
    // counter and scoring guard flag) for exactly the case it exists for.
    let mut base = row_with(
        "I/T - KLINIKUM / OP",
        "Outline-style block with heading and day marker only.",
    );
    base.summary = Some("Outline-style block with heading and day marker only.".to_owned());
    // The echo carries NO summary at all, so the look ends without one.
    let extra = DraftScene {
        draft_ref: "I/T - KLINIKUM / OP (2)".to_owned(),
        ..DraftScene::default()
    };
    let folded = fold_chunk_rows(vec![base, extra], "I/T - KLINIKUM / OP", ("", ""), true);
    assert_eq!(
        folded.rows.first().and_then(|row| row.summary.as_deref()),
        None,
        "the meta-summary is gone"
    );
    assert!(
        folded.summary_rewritten,
        "and the rewrite is still reported"
    );
}

#[test]
fn a_meta_summary_rewrite_counts_but_only_a_lost_summary_is_penalised() {
    // Review round 9: carrying the fold's rewrite into the SCORING flag penalised a valid
    // summary with `0.0`. Telemetry and scoring are two facts.
    use super::workers::summary_signals;

    // A valid summary that replaced a meta-summary: counted, not penalised.
    assert_eq!(summary_signals(false, true, true), (true, false));
    // The fold left NO summary: counted and penalised.
    assert_eq!(summary_signals(false, true, false), (true, true));
    // The guard fired now (it nulls the value): counted and penalised.
    assert_eq!(summary_signals(true, false, false), (true, true));
    // Nothing rewritten: neither.
    assert_eq!(summary_signals(false, false, true), (false, false));
}

/// Issue #1081 (CodeRabbit review round 1): the summary a bounded re-request
/// supplies must land on the scene it was WRITTEN for, never on the row that
/// happens to share its position.
///
/// The two answers are independent model outputs, so the same block can be
/// answered as `[A, B, C]` and then as `[A, C, B]`. Copying by index would attach
/// C's TL;DR to B — silent and wrong, where a blank row is loud: the gap report
/// names it. So the match is made on the `scene_number` the document states, and
/// anything ambiguous is refused rather than guessed.
fn numbered(number: u32, summary: &str) -> DraftScene {
    DraftScene {
        scene_number: Some(number),
        summary: Some(summary.to_owned()),
        ..Default::default()
    }
}

#[test]
fn a_reordered_retry_answer_still_supplies_each_scene_its_own_summary() {
    let retained = vec![numbered(12, "unchanged"), numbered(13, "unchanged")];
    let repaired = vec![numbered(13, "summary of 13"), numbered(12, "summary of 12")];
    let matched = retry_row_for(&retained[0], &retained, &repaired, None, false, false)
        .expect("12 is stated once even in a multi-row answer");
    assert_eq!(
        matched.summary.as_deref(),
        Some("summary of 12"),
        "the match follows the identity, not the position"
    );
}

#[test]
fn a_scene_number_stated_twice_is_ambiguous_and_supplies_nothing() {
    let retained = vec![numbered(12, "unchanged")];
    let repaired = vec![numbered(12, "first"), numbered(12, "second")];
    assert!(
        retry_row_for(&retained[0], &retained, &repaired, None, false, false).is_none(),
        "a number the re-request states twice cannot identify a row"
    );
}

#[test]
fn an_unnumbered_row_is_matched_only_for_a_single_scene_chunk_with_one_row() {
    let unnumbered = DraftScene::default();
    let only = vec![DraftScene {
        summary: Some("the only row".to_owned()),
        ..Default::default()
    }];
    assert_eq!(
        retry_row_for(
            &unnumbered,
            std::slice::from_ref(&unnumbered),
            &only,
            Some(1),
            true,
            false
        )
        .and_then(|row| row.summary.as_deref()),
        Some("the only row"),
        "one scene, one row in, one row out: position IS the identity"
    );
    let two = vec![
        DraftScene {
            summary: Some("first".to_owned()),
            ..Default::default()
        },
        DraftScene {
            summary: Some("second".to_owned()),
            ..Default::default()
        },
    ];
    assert!(
        retry_row_for(
            &unnumbered,
            std::slice::from_ref(&unnumbered),
            &two,
            Some(1),
            true,
            false
        )
        .is_none(),
        "two unnumbered rows have no shared identity to match on"
    );
}

#[test]
fn a_row_whose_number_the_retry_does_not_state_is_left_alone() {
    let retained = vec![numbered(12, "unchanged")];
    let repaired = vec![numbered(13, "another scene")];
    assert!(
        retry_row_for(&retained[0], &retained, &repaired, None, false, false).is_none(),
        "a different scene's TL;DR is never copied over"
    );
}

/// Issue #1081 (CodeRabbit review round 2): the single-row fallback is only safe
/// when the CHUNK is a single row, not merely when the reply is.
///
/// A chunk that retains two unnumbered rows and gets a one-row reply used to hand
/// that one summary to BOTH rows — the same class of silent mis-attribution the
/// identity match exists to prevent. Both sides have to be single-row for position
/// to stand in for identity.
#[test]
fn two_unnumbered_retained_rows_do_not_share_a_single_reply_row() {
    let retained = vec![DraftScene::default(), DraftScene::default()];
    let repaired = vec![DraftScene {
        summary: Some("one summary for one of them".to_owned()),
        ..Default::default()
    }];
    assert!(
        retry_row_for(&retained[0], &retained, &repaired, None, false, false).is_none(),
        "with two retained rows a single unnumbered reply identifies NEITHER"
    );
    assert!(
        retry_row_for(&retained[1], &retained, &repaired, None, false, false).is_none(),
        "…and the second row must not receive it either"
    );
}

/// Issue #1081 (CodeRabbit review round 3): both answers being a single row is not
/// enough — the CHUNK has to be one document scene as well.
///
/// With `one_scene_per_block == false` the chunker's cut is not a scene contract,
/// so a single-row answer is already evidence that the model dropped or merged
/// rows; two single-row answers may then describe two DIFFERENT scenes, and a
/// positional copy would hand the second scene's TL;DR to the first.
#[test]
fn two_single_row_answers_do_not_match_when_the_chunk_may_hold_several_scenes() {
    let unnumbered = DraftScene::default();
    let repaired = vec![DraftScene {
        summary: Some("a summary of a possibly different scene".to_owned()),
        ..DraftScene::default()
    }];
    assert!(
        retry_row_for(
            &unnumbered,
            std::slice::from_ref(&unnumbered),
            &repaired,
            Some(1),
            false,
            false
        )
        .is_none(),
        "without a single-scene chunk, one row on each side proves nothing"
    );
}

/// Issue #1081 (CodeRabbit review round 5): the identity has to be unique among the
/// ORIGINAL rows as well.
///
/// Two retained rows can both claim the same number (a chunk whose blocks were not
/// reconciled keeps the model's split), and a reply naming that number once would
/// then fill BOTH blanks from one summary — which the gap report never sees.
#[test]
fn a_number_two_retained_rows_claim_identifies_neither() {
    let retained = vec![numbered(12, "unchanged"), numbered(12, "unchanged too")];
    let repaired = vec![numbered(12, "one summary for two claims")];
    assert!(
        retry_row_for(&retained[0], &retained, &repaired, None, false, false).is_none(),
        "a duplicated identity is not an identity"
    );
    // Two DISTINCT retained numbers still match a reordered reply.
    let distinct = vec![numbered(12, "unchanged"), numbered(13, "unchanged")];
    let reordered = vec![numbered(13, "thirteen"), numbered(12, "twelve")];
    assert_eq!(
        retry_row_for(&distinct[0], &distinct, &reordered, None, false, false)
            .and_then(|row| row.summary.as_deref()),
        Some("twelve"),
        "distinct identities keep matching through a reorder"
    );
}

/// Issue #1081 (CodeRabbit review round 5): even a safe positional match must not
/// contradict the DOCUMENT's scene number.
///
/// An unnumbered primary row over the document's scene 12 and a single reply row
/// numbered 13 describe different scenes; copying 13's TL;DR onto the row that is
/// then stamped as scene 12 would be exactly the silent mismatch this matcher
/// exists to prevent.
#[test]
fn a_positional_match_is_refused_when_the_reply_contradicts_the_documents_number() {
    let unnumbered = DraftScene::default();
    let repaired = vec![numbered(13, "scene thirteen")];
    assert!(
        retry_row_for(
            &unnumbered,
            std::slice::from_ref(&unnumbered),
            &repaired,
            Some(12),
            true,
            false
        )
        .is_none(),
        "the reply says 13, the document says 12"
    );
    // Neither side stating a number is fine: position is the only evidence there is.
    let unnumbered_reply = vec![DraftScene {
        summary: Some("unnumbered".to_owned()),
        ..DraftScene::default()
    }];
    assert!(
        retry_row_for(
            &unnumbered,
            std::slice::from_ref(&unnumbered),
            &unnumbered_reply,
            Some(12),
            true,
            false
        )
        .is_some(),
        "an unnumbered reply cannot contradict anything"
    );
}

/// Issue #1081 (CodeRabbit review round 7): a row that will be STAMPED with the
/// document's number must not keep a different one.
///
/// The preview overwrites the first row's `scene_number` with the document's, so a
/// row the model numbered 13 inside the document's scene 12 becomes scene 12 in the
/// preview. Matching a reply numbered 13 to it would move scene 13's TL;DR onto
/// scene 12 with no gap — hence the refusal when the row is stamped.
#[test]
fn a_stamped_row_refuses_a_reply_numbered_differently_from_the_document() {
    let retained = vec![numbered(13, "unchanged")];
    let repaired = vec![numbered(13, "scene thirteen's TL;DR")];
    assert!(
        retry_row_for(&retained[0], &retained, &repaired, Some(12), false, true).is_none(),
        "the preview will call this row scene 12, so scene 13's summary may not land on it"
    );
    // The same row when it is NOT stamped (a further row of a multi-scene chunk)
    // keeps its own identity and matches.
    assert!(
        retry_row_for(&retained[0], &retained, &repaired, Some(12), false, false).is_some(),
        "a non-stamped row keeps the number the model gave it"
    );
}

// Review round (PR #1099) — a `character_ref` indexes the row that EMITTED it.
// ---------------------------------------------------------------------------

/// A row whose cast is exactly `cast`, carrying one outfit that points at
/// `character_ref` (issue #1089, lever 1) with no name of its own — the shape the
/// prompt asks for, so the ref is the only statement about who wears it.
fn row_casting(heading: &str, cast: &[&str], character_ref: Option<u32>) -> DraftScene {
    DraftScene {
        draft_ref: heading.to_owned(),
        characters: cast
            .iter()
            .map(|name| DraftCharacter::from(*name))
            .collect(),
        outfits: vec![DraftOutfit {
            character_name: String::new(),
            character_ref,
            name: "OP-Kleidung".to_owned(),
            source_quote: "in OP".to_owned(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// The fold MERGES two answers' cast lists, so a reference resolved afterwards
/// reads the folded row's index against the retained row's list.
///
/// Measured shape: the retained row lists `[ANNA]`, the folded one lists `[BEN]`
/// and gives BEN's look `character_ref = 0`. The merged cast is `[ANNA, BEN]`, a
/// later resolution binds ANNA, and the grounding check accepts the outfit
/// because "in OP" is quoted and ANNA is listed — BEN's look on ANNA, silently.
/// Resolving per ORIGINAL row before the merge keeps the binding the model made.
#[test]
fn a_folded_rows_ref_binds_its_own_cast_and_not_the_retained_rows() {
    let heading = "I/T - KLINIKUM / OP";
    let mut folded = fold_chunk_rows(
        vec![
            // The retained row lists ANNA and has no look of its own, so the only
            // outfit in the merged row is the folded row's.
            DraftScene {
                draft_ref: heading.to_owned(),
                characters: vec![DraftCharacter::from("ANNA")],
                ..Default::default()
            },
            row_casting(&format!("{heading} (2)"), &["BEN"], Some(0)),
        ],
        heading,
        ("", ""),
        true,
    );
    assert_eq!(folded.folded, 1, "the second row is a folded restatement");
    let row = &mut folded.rows[0];
    assert_eq!(
        row.characters
            .iter()
            .map(|character| character.name.as_str())
            .collect::<Vec<_>>(),
        vec!["ANNA", "BEN"],
        "the fold appends the folded row's cast — which is why an index settled \
         after the merge points at the wrong figure"
    );
    assert_eq!(
        row.outfits.len(),
        1,
        "one look: the folded row's outfit is the only one"
    );
    assert_eq!(
        row.outfits[0].character_name, "BEN",
        "index 0 of the row that EMITTED the outfit is BEN, not the merged list's first entry"
    );
    assert!(
        row.outfits[0].character_ref.is_none(),
        "the fold consumes the reference, so no later pass can rebind it"
    );
    assert_eq!(
        resolve_outfit_character_refs(row),
        0,
        "the worker's (and the grounding check's) later call finds nothing left to bind"
    );
}

/// A ref that does NOT bind is consumed as well — otherwise the merged list it is
/// later compared against is exactly the wrong list to give it a meaning.
///
/// The fixture is built so that the traffic is visible: index 1 does not exist in
/// the folded row's own `["BEN"]`, but it DOES exist in the merged `["ANNA",
/// "BEN"]`. A ref that survived the fold would therefore bind BEN without the row
/// ever naming him — which is what makes "consumed even when it does not bind" a
/// property worth pinning rather than a detail.
#[test]
fn an_out_of_range_ref_leaves_the_fold_consumed() {
    let mut folded = fold_chunk_rows(
        vec![
            // The retained row carries NO look, so the folded row's outfit is the one
            // that survives the merge and its ref is the only thing to look at.
            DraftScene {
                draft_ref: "I/T - KLINIKUM / OP".to_owned(),
                characters: vec![DraftCharacter::from("ANNA")],
                ..Default::default()
            },
            row_casting("I/T - KLINIKUM / OP (2)", &["BEN"], Some(1)),
        ],
        "I/T - KLINIKUM / OP",
        ("", ""),
        true,
    );
    let row = &mut folded.rows[0];
    assert_eq!(
        row.characters
            .iter()
            .map(|character| character.name.as_str())
            .collect::<Vec<_>>(),
        vec!["ANNA", "BEN"],
        "index 1 becomes resolvable only AFTER the merge — the trap this test pins"
    );
    assert!(
        row.outfits[0].character_ref.is_none(),
        "an unresolvable index must not survive to be resolved against another list"
    );
    assert_eq!(
        row.outfits[0].character_name, "",
        "nothing is invented for a ref that named nobody"
    );
    assert_eq!(
        resolve_outfit_character_refs(row),
        0,
        "and the binding stays absent"
    );
}

/// The single-row path (no fold) still binds: the reference is resolved on the row
/// that emitted it, so the lever's documented behaviour is untouched.
#[test]
fn a_single_row_binds_its_ref_against_its_own_cast() {
    let folded = fold_chunk_rows(
        vec![row_casting(
            "I/T - KLINIKUM / OP",
            &["ANNA", "BEN"],
            Some(1),
        )],
        "I/T - KLINIKUM / OP",
        ("", ""),
        true,
    );
    assert_eq!(folded.folded, 0, "one row has nothing to fold into");
    assert_eq!(folded.rows[0].outfits[0].character_name, "BEN");
    assert!(folded.rows[0].outfits[0].character_ref.is_none());
}
