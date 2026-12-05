// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Unit tests of the pure-Rust PDF adapter (issue #1024).
//!
//! Only what is deterministic without a real document lives here: the
//! fingerprint and ceilings, the item → line → cell → block segmentation and the
//! coordinate conversion. A real PDF is exercised by the corpus harness
//! (`crates/infra/tests/ai_document_eval_corpus.rs`) — the engine's own
//! behaviour is not something a hand-built fixture could honestly pin.
// The `#[allow]`s cover test code only (AGENTS.md §3 allows that with a
// justification): `unwrap`/`expect`/`panic` are the assertion mechanism here.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test module: unwrap/expect/panic are the assertion mechanism (AGENTS.md §3)"
)]

use super::*;

/// A4, the page box of the observed corpus documents.
const PAGE_W: f32 = 595.32;
const PAGE_H: f32 = 841.92;

/// A synthetic text run in the sheet frame (`y` up, lower-left origin), with
/// every field the assembly ignores left at its neutral value.
fn run(text: &str, x: f32, y: f32, width: f32, height: f32) -> pdf_inspector::TextItem {
    pdf_inspector::TextItem {
        text: text.to_owned(),
        x,
        y,
        width,
        height,
        rotation: 0.0,
        advance_known: true,
        font: "ABCDEF+Arial".to_owned(),
        font_tag: "F1".to_owned(),
        legacy_symbol_rewrite: false,
        font_size: height,
        page: 1,
        is_bold: false,
        is_italic: false,
        font_weight: None,
        bold_source: None,
        fixed_pitch: None,
        fill_color: None,
        stroke_color: None,
        render_mode: None,
        is_underline: false,
        is_strikeout: false,
        layout_strikeout: false,
        item_type: pdf_inspector::types::ItemType::Text,
        mcid: None,
        baseline_shift: 0.0,
    }
}

/// The assembled blocks of one page, as `(text, bbox)` pairs.
fn blocks(items: &[pdf_inspector::TextItem]) -> Vec<(String, NormalizedBBox)> {
    let borrowed: Vec<&pdf_inspector::TextItem> = items.iter().collect();
    assemble_blocks(&borrowed, PAGE_W, PAGE_H, DEFAULT_BASELINE_TOLERANCE_PT)
        .into_iter()
        .map(|block| (block.text(), block.bbox(PAGE_W, PAGE_H)))
        .collect()
}

/// A cell in the sheet frame (`y` up), for the block-merge rules.
fn cell(text: &str, x: f32, y: f32, width: f32, height: f32) -> Cell {
    Cell {
        x0: x,
        x1: x + width,
        y_baseline: y,
        y_top: y + height,
        height,
        text: text.to_owned(),
    }
}

/// The line texts the assembly produces before the cell/block step.
fn lines(items: &[pdf_inspector::TextItem]) -> Vec<String> {
    let borrowed: Vec<&pdf_inspector::TextItem> = items.iter().collect();
    group_lines(&borrowed, DEFAULT_BASELINE_TOLERANCE_PT)
        .iter()
        .map(RawLine::text)
        .collect()
}

#[test]
fn the_fingerprint_names_the_pure_rust_algorithm() {
    let extractor = PdfInspectorExtractor::default();
    assert_eq!(extractor.parser_fingerprint(), "pdf-inspector-v1");
    assert_eq!(
        extractor.parser_fingerprint(),
        PDF_INSPECTOR_PARSER_FINGERPRINT
    );
}

#[test]
fn the_defaults_match_the_documented_ceilings() {
    let extractor = PdfInspectorExtractor::default();
    assert_eq!(extractor.max_items, DEFAULT_MAX_ITEMS);
    assert_eq!(extractor.max_pages, DEFAULT_MAX_PAGES);
    assert!((extractor.baseline_tolerance_pt - DEFAULT_BASELINE_TOLERANCE_PT).abs() < f32::EPSILON);
    // A render ceiling below one A4 page at the default DPI would reject every
    // real document, so the constant has to stay far above it (1240×1753 px at
    // 150 dpi ⇒ 2.2 Mpix).
    const {
        assert!(MAX_RENDER_PIXELS >= 4 * 1_240 * 1_753);
    }
    // The gap thresholds are the measured ones: below 1 em a word gap, above
    // 1.5 em a column.
    assert!((DEFAULT_CELL_GAP_EM - 1.5).abs() < f32::EPSILON);
    const {
        assert!(DEFAULT_LINE_MERGE_EM < 1.0);
    }
}

#[test]
fn runs_on_one_baseline_become_one_line() {
    // The corpus shape: the number and its heading are 1.3 pt apart, the day
    // column follows 12 pt below.
    let items = vec![
        run("1", 37.0, 738.7, 6.7, 12.0),
        run("I/T - KLINIKUM / OP / WASCHRAUM", 73.0, 737.4, 217.2, 12.0),
        run("Tag1", 73.0, 725.4, 28.2, 12.0),
    ];
    assert_eq!(
        lines(&items),
        vec![
            "1 I/T - KLINIKUM / OP / WASCHRAUM".to_owned(),
            "Tag1".to_owned(),
        ]
    );
}

#[test]
fn lines_are_ordered_from_the_top_of_the_page_down() {
    // Deliberately out of order in the stream: the sheet frame counts `y` UP, so
    // a higher `y` is printed earlier.
    let items = vec![
        run("second", 73.0, 700.0, 40.0, 12.0),
        run("first", 73.0, 760.0, 40.0, 12.0),
        run("third", 73.0, 640.0, 40.0, 12.0),
    ];
    assert_eq!(
        lines(&items),
        vec!["first".to_owned(), "second".to_owned(), "third".to_owned()]
    );
    let ordered: Vec<String> = blocks(&items).into_iter().map(|(text, _)| text).collect();
    assert_eq!(
        ordered,
        vec!["first".to_owned(), "second".to_owned(), "third".to_owned()]
    );
}

#[test]
fn exact_repeats_are_dropped() {
    // `Ep.: 292/1` is painted twice on page 11 of the corpus document.
    let items = vec![
        run("Ep.: 292/1", 461.8, 797.9, 44.1, 8.0),
        run("Ep.: 292/1", 461.8, 797.9, 44.1, 8.0),
    ];
    assert_eq!(lines(&items), vec!["Ep.: 292/1".to_owned()]);
}

#[test]
fn nested_painter_order_runs_are_dropped() {
    // The running header paints `Blo`, then `Block 098` over it, then `ck 098`.
    // Keeping all three would produce `Blo Block 098ck 098` on every page.
    let items = vec![
        run("       Blo", 445.8, 808.9, 32.8, 8.0),
        run("       Block 098", 445.8, 808.9, 60.0, 8.0),
        run("ck 098", 478.8, 808.9, 27.0, 8.0),
    ];
    assert_eq!(lines(&items), vec!["Block 098".to_owned()]);
}

#[test]
fn an_engine_carried_space_survives_a_zero_gap() {
    // `pdf-inspector` keeps a separating space in the run's TEXT and leaves the
    // box alone, so the run's advance covers it and the next run starts at a
    // zero gap. Trimming the text must not trim the word boundary with it.
    let items = vec![
        run("Leyla ", 60.0, 700.0, 36.0, 12.0),
        run("Sherbaz", 96.0, 700.0, 51.0, 12.0),
    ];
    assert_eq!(lines(&items), vec!["Leyla Sherbaz".to_owned()]);
    assert_eq!(
        blocks(&items)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        vec!["Leyla Sherbaz".to_owned()]
    );

    // …and the mirror shape, a space the engine put in front of the next run —
    // asserted through the block assembly as well, so neither witness is pinned
    // at the line level only.
    let items = vec![
        run("Leyla", 60.0, 700.0, 36.0, 12.0),
        run(" Sherbaz", 96.0, 700.0, 51.0, 12.0),
    ];
    assert_eq!(lines(&items), vec!["Leyla Sherbaz".to_owned()]);
    assert_eq!(
        blocks(&items)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        vec!["Leyla Sherbaz".to_owned()]
    );
}

#[test]
fn a_narrow_gap_does_not_become_a_space() {
    // Two runs the engine split inside one word must not be torn apart.
    let items = vec![
        run("Mund", 73.0, 700.0, 28.0, 12.0),
        run("schutz", 101.2, 700.0, 36.0, 12.0),
    ];
    assert_eq!(lines(&items), vec!["Mundschutz".to_owned()]);
    assert_eq!(
        blocks(&items)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        vec!["Mundschutz".to_owned()]
    );
}

#[test]
fn a_wide_gap_separates_words() {
    let items = vec![
        run("LEYLA", 199.0, 739.3, 40.0, 12.0),
        run("SHERBAZ", 255.0, 739.3, 51.2, 12.0),
    ];
    assert_eq!(lines(&items), vec!["LEYLA SHERBAZ".to_owned()]);
}

#[test]
fn blank_runs_are_dropped() {
    let items = vec![
        run("   ", 452.9, 797.9, 2.8, 8.0),
        run("Ep.: 292/1", 461.8, 797.9, 44.1, 8.0),
    ];
    assert_eq!(lines(&items), vec!["Ep.: 292/1".to_owned()]);
    assert!(lines(&[]).is_empty());
    assert!(blocks(&[]).is_empty());
}

#[test]
fn a_turned_page_box_follows_the_engine_frame() {
    // `PositionFrame::Sheet` reports an upright page in page coordinates …
    assert_eq!(turned_page_box(PAGE_W, PAGE_H, None), (PAGE_W, PAGE_H));
    assert_eq!(
        turned_page_box(PAGE_W, PAGE_H, Some(pdf_inspector::PageRotation::Upright)),
        (PAGE_W, PAGE_H)
    );
    // … and turns a predominantly rotated one so its text reads left-to-right,
    // which swaps the extents. Both turns swap; the direction only changes the
    // sign of the coordinates, and the box normalisation is extent-based.
    assert_eq!(
        turned_page_box(PAGE_W, PAGE_H, Some(pdf_inspector::PageRotation::Ccw)),
        (PAGE_H, PAGE_W)
    );
    assert_eq!(
        turned_page_box(PAGE_W, PAGE_H, Some(pdf_inspector::PageRotation::Cw)),
        (PAGE_H, PAGE_W)
    );
}

#[test]
fn many_disjoint_runs_on_one_baseline_are_kept_in_one_pass() {
    // The painter's-order pass must stay linear: 20 000 runs on ONE baseline is
    // far below `DEFAULT_MAX_ITEMS`, and a containment search over every kept run
    // would make it ~2·10⁸ comparisons. Each run here is disjoint, so every one
    // survives and each repeat is dropped.
    let mut items: Vec<pdf_inspector::TextItem> = (0..20_000_u16)
        .map(|index| {
            let x = f32::from(index) * 20.0;
            run(&format!("w{index}"), x, 700.0, 10.0, 8.0)
        })
        .collect();
    items.extend((0..20_000_u16).step_by(1_000).map(|index| {
        let x = f32::from(index) * 20.0;
        run(&format!("w{index}"), x, 700.0, 10.0, 8.0)
    }));
    let kept = lines(&items);
    assert_eq!(kept.len(), 1);
    let line = &kept[0];
    assert_eq!(line.split(' ').count(), 20_000);
    assert!(line.starts_with("w0 w1 w2"));
}

#[test]
fn an_expired_engine_deadline_answers_without_the_task() {
    // The work blocks until this test releases it, so the deadline is the only
    // thing that can answer — no wall-clock budget is asserted, and the release
    // proves the point: the caller was freed while the parse was still running
    // (the documented cost; the thread cannot be cancelled).
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime.block_on(async {
        let result = run_blocking(
            Arc::<[u8]>::from(vec![0_u8; 4]),
            Duration::from_millis(20),
            move |bytes| {
                // Returns only once the caller has already timed out.
                let _released = blocked.recv();
                Ok(bytes.len())
            },
        )
        .await;
        drop(release);
        result.unwrap_err()
    });
    assert!(
        format!("{error:?}").contains("did not finish within"),
        "unexpected error: {error:?}"
    );
}

#[test]
fn the_default_deadline_is_the_import_bound_default() {
    // One timeout, not two: the adapter default and the configured bound must not
    // drift apart (the docling HTTP client gets `request_timeout_secs` as well).
    assert_eq!(
        DEFAULT_ENGINE_TIMEOUT_SECS,
        breakdown_core::ai::AiImportBounds::default().request_timeout_secs
    );
    assert_eq!(
        PdfInspectorExtractor::default().request_timeout,
        Duration::from_secs(DEFAULT_ENGINE_TIMEOUT_SECS)
    );
}

#[test]
fn a_column_gap_splits_the_line_into_cells() {
    // The schedule's grid row: reference, `I/T`, duration and location are four
    // columns on ONE baseline (gaps of 17–35 pt at an 8.9 pt font). One block per
    // visual line would fuse them, and the column-aware readers in `core` could
    // not find the reference.
    let items = vec![
        run("299.9", 47.5, 82.5, 22.5, 8.4),
        run("I/T", 87.4, 82.5, 10.5, 8.4),
        run("1:20", 132.85, 82.5, 17.5, 8.4),
        run("KLINIKUM / EINGANG", 178.8, 82.5, 100.0, 8.4),
        run("9, 12, 15, 18", 401.0, 82.5, 50.0, 8.4),
    ];
    assert_eq!(
        lines(&items),
        vec!["299.9 I/T 1:20 KLINIKUM / EINGANG 9, 12, 15, 18".to_owned()]
    );
    let cells: Vec<String> = blocks(&items).into_iter().map(|(text, _)| text).collect();
    assert_eq!(
        cells,
        vec![
            "299.9".to_owned(),
            "I/T".to_owned(),
            "1:20".to_owned(),
            "KLINIKUM / EINGANG".to_owned(),
            "9, 12, 15, 18".to_owned(),
        ]
    );
}

#[test]
fn a_continuation_cell_merges_into_the_block_above_it() {
    // The schedule's description cell (`1`) sits 12.6 pt below the reference
    // cell, inside the same column. The column reader takes the block's FIRST
    // line as the scene reference, so the two must be one block.
    let items = vec![
        run("299.9", 47.5, 759.4, 22.5, 8.4),
        run("1", 47.5, 746.8, 5.0, 8.4),
        run("KLINIKUM / EINGANG", 178.8, 759.4, 100.0, 8.4),
        run("Die Ärzte freuen sich", 178.8, 746.8, 120.0, 8.4),
    ];
    let page_blocks = blocks(&items);
    let texts: Vec<&str> = page_blocks.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["299.9\n1", "KLINIKUM / EINGANG\nDie Ärzte freuen sich"]
    );
}

#[test]
fn two_table_rows_stay_two_blocks() {
    // A full line height of vertical gap separates rows; merging them would make
    // the reference column unreadable (poppler's XY-cut merged only the tight
    // continuation, and so must this adapter).
    let items = vec![
        run("299.9", 47.5, 759.4, 22.5, 8.4),
        run("300.13", 47.5, 726.4, 27.5, 8.4),
    ];
    let texts: Vec<String> = blocks(&items).into_iter().map(|(text, _)| text).collect();
    assert_eq!(texts, vec!["299.9".to_owned(), "300.13".to_owned()]);
}

#[test]
fn a_running_header_never_merges_into_body_prose() {
    // The band, not the gap, is what keeps page furniture out of prose: on a
    // short page the first body line sits TIGHT under the running header, so only
    // the band comparison can refuse the merge. Without it the header line would
    // end up inside the scene's text (and could no longer be stripped).
    const SHORT_PAGE: f32 = 200.0;
    let header = cell("Block 098", 73.0, 185.0, 60.0, 8.0);
    let body = cell("Der leere Waschraum.", 73.0, 179.0, 120.0, 8.0);
    assert_eq!(header.band(595.0, SHORT_PAGE), BlockKind::PageHeader);
    assert_eq!(body.band(595.0, SHORT_PAGE), BlockKind::Paragraph);
    let block = CellBlock::new(header);
    // Everything but the band agrees: same column, and the body line touches the
    // header's baseline.
    assert!(!block.continues(&body, 595.0, SHORT_PAGE));

    // The same two cells INSIDE one band do merge, which proves the refusal above
    // came from the band and not from a mismatched column.
    let first = cell("Der leere Waschraum.", 73.0, 179.0, 120.0, 8.0);
    let next = cell("Mikko schlittert herein.", 73.0, 176.0, 120.0, 8.0);
    assert!(CellBlock::new(first).continues(&next, 595.0, SHORT_PAGE));
}

#[test]
fn the_box_is_flipped_into_the_top_left_downward_frame() {
    // A4 at 150 dpi; the header run sits at y = 808.9 (measured from the BOTTOM)
    // and is 8 pt tall, so it occupies ~0.03..0.04 from the top — a header.
    let header = run("Block 098", 445.8, 808.9, 60.0, 8.0);
    let block = &blocks(&[header])[0];
    assert!(block.1.is_header_band(), "{:?}", block.1);
    assert!(
        block.1.y0 < 0.05,
        "the header starts in the top band: {:?}",
        block.1
    );

    // The first body line of page 11 sits at y = 764.8 (12 pt em): it must NOT
    // fall into the header band.
    let number = run("1", 46.0, 764.8, 6.7, 12.0);
    let heading = run("I/T - KLINIKUM / OP / WASCHRAUM", 73.0, 763.3, 217.2, 12.0);
    for (text, bbox) in &blocks(&[number, heading]) {
        assert!(!bbox.is_header_band(), "{text:?} {bbox:?}");
        assert!(!bbox.is_footer_band(), "{text:?} {bbox:?}");
    }

    // ... and the footer band is the mirror image.
    let footer = run("94", 300.0, 20.0, 20.0, 12.0);
    assert!(blocks(&[footer])[0].1.is_footer_band());
}

#[test]
fn a_page_furniture_kind_follows_the_band() {
    let header = NormalizedBBox::new(0.1, 0.02, 0.4, 0.04);
    let body = NormalizedBBox::new(0.1, 0.4, 0.4, 0.44);
    let footer = NormalizedBBox::new(0.4, 0.95, 0.5, 0.97);
    assert_eq!(page_furniture_kind(header), BlockKind::PageHeader);
    assert_eq!(page_furniture_kind(body), BlockKind::Paragraph);
    assert_eq!(page_furniture_kind(footer), BlockKind::PageFooter);
}

#[test]
fn a_nested_run_never_swallows_a_legitimate_column() {
    // The containment drop must not eat a run that merely sits NEAR another one:
    // a number well to the right of a heading is not contained in its box.
    let items = vec![
        run("I/T - KLINIKUM / OP / WASCHRAUM", 73.0, 737.4, 217.2, 12.0),
        run("12", 330.0, 737.4, 13.3, 12.0),
    ];
    assert_eq!(
        blocks(&items)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        vec![
            "I/T - KLINIKUM / OP / WASCHRAUM".to_owned(),
            "12".to_owned()
        ]
    );
}
