// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::document::{PageZone, ZonedLine, is_scene_index_banner};
use crate::ai::preview::heading::{
    boundary_floor, is_scene_heading, is_scene_heading_candidate, last_lowercase_offset,
    leading_scene_label, leading_scene_number, normalize_for_heading_detection, offset_after_chars,
    scene_label_end, strip_leading_scene_label,
};
use crate::ai::preview::markers::{
    DraftEpisode, DraftShootingDay, day_marker, episode_marker, is_standalone_day_marker,
};
use crate::ai::preview::scene_align::{UNCERTAINTY_FIELD_SCENE_NUMBER, scene_label_order};
use crate::ai::preview::schedule::{Uncertainty, UncertaintyKind};

/// One entry of a `SceneIndex` page: the scene the document itself lists,
/// together with the context its row states (issue #959).
///
/// The index is the document's own manifest — it names the scenes that must
/// follow and, in the `SCRIPT REPORT` layout, the shooting day and episode each
/// belongs to. Both facts stay PER ENTRY, so the body scan and the reconciliation
/// can use them without ever merging text across the zone boundary (ADR-041
/// `D3`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SceneIndexEntry {
    /// The full leading scene label (`"1"`, `"12A"`) — the same identity the
    /// duplicate merge and the reconciliation use.
    pub(super) label: String,
    /// The heading the index prints for this scene, verbatim (issue #1023).
    /// The ordered alignment compares it against the body heading, which is the
    /// only way a body heading that carries no number of its own can be
    /// identified (`I/T - KLINIKUM / OP / WASCHRAUM` states no scene number).
    pub(super) heading: String,
    /// The episode in effect on the entry's line
    /// ([`DraftEpisode::group_key`]). A genuinely unscoped index leaves this
    /// `None`, which then matches on the label alone.
    pub(super) episode: Option<String>,
    /// The day column the index assigns to this scene (`"Tag 1"`), when it
    /// states one.
    pub(super) day: Option<DraftShootingDay>,
}

impl SceneIndexEntry {
    /// Whether this entry describes the scene `label` in `episode`.
    ///
    /// The episode only has to agree when the index actually SCOPES the entry:
    /// an unscoped index (`None`) matches on the label alone, exactly like the
    /// duplicate merge's own key does.
    pub(super) fn matches(&self, label: &str, episode: Option<&str>) -> bool {
        self.label == label
            && self
                .episode
                .as_deref()
                .is_none_or(|scoped| Some(scoped) == episode)
    }
}

/// What the `SceneIndex` pages state (issues #959 / #1023): the document's own
/// scene list, plus whatever the read itself could not pair.
///
/// The findings are what keeps a half-readable index from looking like "no
/// index": an index page that yields numbers but no headings (or the reverse)
/// used to return an empty list, and the reconciliation that exists for exactly
/// this drift then reported nothing at all.
pub(super) struct SceneIndex {
    pub(super) entries: Vec<SceneIndexEntry>,
    pub(super) findings: Vec<String>,
    /// How many scenes the index DECLARES. Not `entries.len()` on a degraded
    /// read: a numeric column whose headings could not be read still states the
    /// document's scene count, and that count is what the reviewer's
    /// "detected vs produced" comparison needs.
    pub(super) declared: usize,
}

impl SceneIndex {
    /// The uncertainties the read itself produced. A `FieldAmbiguity` is
    /// blocking, so a half-read index cannot reach an apply unnoticed.
    pub(super) fn uncertainties(&self) -> Vec<Uncertainty> {
        self.findings
            .iter()
            .map(|finding| Uncertainty {
                scene_index: 0,
                field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
                note: finding.clone(),
                suggested_value: None,
                kind: UncertaintyKind::FieldAmbiguity,
                candidates: Vec::new(),
            })
            .collect()
    }
}

/// Read the `SceneIndex` pages: every listed scene with the episode and the
/// shooting day its row states (issue #959).
///
/// Two shapes reach this reader:
///
/// 1. **One-line rows** (`1  A/T - ORT  Tag 1`): the number sits on the heading
///    line, so each row can be read on its own. This is the pre-#1023 shape and
///    every earlier document keeps flowing through it unchanged.
/// 2. **Two blocks** (the real `SCRIPT REPORT` layout, issue #1023): the number
///    column is its own narrow block per row and the headings sit in ONE wide
///    block. The number and its heading are therefore never on the same line —
///    and the number column is emitted BEFORE the wide block, so no single
///    ordered pass can pair them. The columns are read separately and zipped.
///
/// The shape is decided PER PAGE (issue #1030), never for the whole document: a
/// document may print one-line rows on one index page and two blocks on another,
/// and a document-wide verdict dropped every row of the shape it did not pick —
/// those scenes then reached the preview with `scene_number = None` and no finding
/// was raised for them.
pub(super) fn scene_index_entries(lines: &[ZonedLine<'_>]) -> SceneIndex {
    let pages = index_page_numbers(lines);
    // No `SceneIndex` page at all: an absent index is not a broken one, so nothing
    // here may turn into a finding.
    if pages.is_empty() {
        return SceneIndex {
            entries: Vec::new(),
            findings: Vec::new(),
            declared: 0,
        };
    }
    let inline = inline_index_entries(lines);
    let columns = index_columns(lines);
    let mut index = SceneIndex {
        entries: Vec::new(),
        findings: Vec::new(),
        declared: 0,
    };
    // Both reads and the page list are in document order, so every page takes its
    // rows with one forward cursor per read.
    let mut inline_rows = inline.into_iter().peekable();
    let mut column_pages = columns.into_iter().peekable();
    for page in pages {
        let mut page_inline: Vec<SceneIndexEntry> = Vec::new();
        while inline_rows.peek().map(|(row_page, _)| *row_page) == Some(page) {
            if let Some((_, entry)) = inline_rows.next() {
                page_inline.push(entry);
            }
        }
        let column_page = match column_pages.peek() {
            Some(grouped) if grouped.page == page => column_pages.next(),
            _ => None,
        };
        let (labels, headings) = column_page.map_or_else(
            || (Vec::new(), Vec::new()),
            |grouped| (grouped.labels, grouped.headings),
        );
        // Which shape THIS page is, decided from the ROWS rather than from one stray
        // number (issue #1023 review): the printed page number of an index page is
        // itself a standalone number, so a single label must not discard a complete
        // one-line index — the observed case (`3` plus two inline scenes) declared
        // ONE scene and then reported every other row as a reconciliation failure. A
        // real number column either lists several scenes, or pairs its single label
        // with the only heading the page carries.
        let column_shape = labels.len() >= 2 || (page_inline.is_empty() && !headings.is_empty());
        if !column_shape {
            if page_inline.is_empty() && !labels.is_empty() {
                // A scene label whose heading did not read: one row, nothing to pair it
                // with. Reporting it keeps the document from looking index-less (issue
                // #1023 review).
                index.declared += labels.len();
                index.findings.push(format!(
                    "the scene index lists {} scene number(s) but no scene heading could be read from it",
                    labels.len()
                ));
            } else {
                index.declared += page_inline.len();
                index.entries.extend(page_inline);
            }
            continue;
        }
        // The label count is the declared count; a half-read number column still
        // states at least the headings the page printed (issue #1023 review: a page
        // whose numbers could not be read used to declare nothing at all, so the
        // reviewer's "detected vs produced" comparison lost its reference and no
        // blocking finding was raised for the unreadable numbers).
        let declared = labels.len().max(headings.len());
        index.declared += declared;
        if headings.is_empty() {
            index.findings.push(format!(
                "the scene index lists {declared} scene number(s) but no scene heading could be read from it"
            ));
            continue;
        }
        if labels.len() != headings.len() {
            index.findings.push(format!(
                "the scene index lists {} scene number(s) but {} scene heading(s), so its rows \
                 could not be paired",
                labels.len(),
                headings.len()
            ));
        }
        index.entries.extend(labels.into_iter().zip(headings).map(
            |((label, episode), heading)| SceneIndexEntry {
                label,
                heading: heading.text,
                episode,
                day: heading.day,
            },
        ));
    }
    if index.entries.is_empty() && index.declared == 0 && index.findings.is_empty() {
        // A `SCRIPT REPORT` page was recognised and NOT ONE row could be read ANYWHERE:
        // the document declares a scene list the import cannot see, so staying silent
        // would send unnumbered scenes to the reviewer with no explanation (issue #1023
        // review). Document-level and not per page, because a page without a row of its
        // own is usually a continuation — the absence of the WHOLE list is what the
        // reviewer cannot see.
        index.findings.push(
            "a scene index page was recognised but no scene row could be read from it".to_owned(),
        );
    }
    index
}

/// The page numbers that carry a `SceneIndex` zone, in document order (issue
/// #1030): the unit the layout verdict is taken for.
pub(super) fn index_page_numbers(lines: &[ZonedLine<'_>]) -> Vec<u32> {
    let mut pages: Vec<u32> = Vec::new();
    for line in lines {
        if line.zone != PageZone::SceneIndex || pages.contains(&line.page_number) {
            continue;
        }
        pages.push(line.page_number);
    }
    pages
}

/// One heading row of the index's wide block (issue #1023).
pub(super) struct IndexHeading {
    pub(super) text: String,
    pub(super) day: Option<DraftShootingDay>,
}

/// The two-block rows ONE index page printed (issue #1030).
///
/// The label column and the heading column stay separate PER PAGE, so a page whose
/// number column is a row short cannot shift the pairing of the pages after it.
pub(super) struct IndexColumnsPage {
    pub(super) page: u32,
    pub(super) labels: Vec<(String, Option<String>)>,
    pub(super) headings: Vec<IndexHeading>,
}

/// The POSITION of the [`IndexColumnsPage`] of `page` in `groups`, created by the
/// first row the page prints (issue #1030).
///
/// The position rather than the group is handed back because the heading a trailing
/// day column (or a wrapped continuation) belongs to is tracked SEPARATELY from the
/// page cursor: page N+1's number column opens that page's group before its wide
/// column is read, so "the last group's last heading" is an EMPTY list exactly when
/// a page break split a row — the heading on page N, its day column on page N+1
/// (issue #1030 review).
pub(super) fn index_page_group(groups: &mut Vec<IndexColumnsPage>, page: u32) -> Option<usize> {
    if groups.last().map(|group| group.page) != Some(page) {
        groups.push(IndexColumnsPage {
            page,
            labels: Vec::new(),
            headings: Vec::new(),
        });
    }
    groups.len().checked_sub(1)
}

/// Read the two-block `SCRIPT REPORT` index shape: the numeric label column and
/// the wide heading/day column, each in document order and grouped by page (issue
/// #1023, grouped since #1030).
///
/// The numeric column is filtered by **sequence**, not by geometry: the printed
/// page number (`2` on the second index page) sits in exactly the same header
/// band as that page's first scene number, so the band cannot separate the two.
/// What does separate them is the document's own contract — the index lists
/// ASCENDING scene numbers — so a number that does not continue the run is page
/// furniture and is dropped. The heading column needs no such rule: page
/// furniture there is the banner (dropped by name) and the footer.
pub(super) fn index_columns(lines: &[ZonedLine<'_>]) -> Vec<IndexColumnsPage> {
    let mut groups: Vec<IndexColumnsPage> = Vec::new();
    // Where the last heading the wide column printed lives — tracked INDEPENDENTLY of
    // the page cursor (issue #1030 review). A day column labels the row ABOVE it and a
    // wrapped line continues the row above it, whichever page their line carries: on a
    // page break that splits a row the heading sits on page N while its day column sits
    // on page N+1, whose number column already opened an EMPTY group.
    let mut latest_heading: Option<(usize, usize)> = None;
    let mut current_episode: Option<DraftEpisode> = None;
    let mut run_episode: Option<String> = None;
    let mut last_label: Option<String> = None;
    for line in lines {
        let trimmed = line.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(episode) = episode_marker(trimmed) {
            current_episode = Some(episode);
        }
        if line.zone != PageZone::SceneIndex {
            continue;
        }
        if is_scene_index_banner(trimmed) {
            continue;
        }
        let episode = current_episode.as_ref().and_then(DraftEpisode::group_key);
        if let Some(label) = standalone_scene_label(trimmed) {
            // A label whose numeric part does not fit a scene number is not an
            // identity (issue #1023 review): accepting it marked the entry used while
            // its chunk stayed unnumbered, and neither side raised a doubt.
            if leading_scene_number(&label).is_none() {
                continue;
            }
            if run_episode != episode {
                run_episode.clone_from(&episode);
                last_label = None;
            }
            // The run is compared on the FULL label, not on its numeric part
            // (issue #1023 review): `12, 12A, 13` IS ascending, but on the number
            // alone `12A` looked like a repeat of `12` and was dropped — which
            // then zipped `13` onto the heading printed for `12A` and declared one
            // scene fewer than the document lists. A repeated or lower label is
            // still page furniture and is still rejected.
            if last_label
                .as_deref()
                .is_none_or(|last| scene_label_order(last) < scene_label_order(&label))
            {
                if let Some(group) = index_page_group(&mut groups, line.page_number)
                    .and_then(|position| groups.get_mut(position))
                {
                    group.labels.push((label.clone(), episode));
                }
                last_label = Some(label);
            }
            continue;
        }
        if !line.role.is_body() {
            continue;
        }
        if let Some(day) = day_marker(trimmed).filter(|day| is_standalone_day_marker(trimmed, day))
        {
            // A day column labels the row ABOVE it (`… / WASCHRAUM`, then
            // `Tag1`), exactly like the one-line shape's trailing column, and it
            // OVERRIDES whatever day that row inherited from the column before it.
            let heading = latest_heading
                .and_then(|(group, heading)| groups.get_mut(group)?.headings.get_mut(heading));
            if let Some(heading) = heading {
                heading.day = Some(day);
            }
            continue;
        }
        let pieces = split_index_headings(trimmed);
        if pieces.is_empty() {
            // A wrapped heading continues the row above it (`… / FLUR`, then
            // `VOR OP`). A line without a single letter is not prose — it is the
            // leader/dot furniture of the column and continues nothing (issue #1023
            // review).
            let continued = latest_heading
                .and_then(|(group, heading)| groups.get_mut(group)?.headings.get_mut(heading));
            if let Some(heading) = continued
                && trimmed.chars().any(char::is_alphabetic)
            {
                heading.text.push(' ');
                heading.text.push_str(trimmed);
            }
        } else if let Some(position) = index_page_group(&mut groups, line.page_number)
            && let Some(group) = groups.get_mut(position)
        {
            for piece in pieces {
                group.headings.push(IndexHeading {
                    text: piece.to_owned(),
                    // The wide column may print the day ON the heading line
                    // (`I/T - OP Tag 2`); a day row below still overrides it (issue
                    // #1023 review).
                    day: trailing_day_marker(piece),
                });
                latest_heading = Some((position, group.headings.len().saturating_sub(1)));
            }
        }
    }
    groups
}

/// Split one index line into the scene headings it carries (issue #1023).
///
/// The wide index column usually prints one heading per line, but `pdftotext`
/// merges vertically overlapping lines into ONE `<line>` element: the observed
/// `SCRIPT REPORT` pages carry four siblings in a single line
/// (`A/T - VOR KLINIKUM / PARK I/N - KLINIKUM / FLUR VOR CT …`), which is why a
/// one-heading-per-line assumption read 38 entries where the document lists 42.
///
/// The split runs over the SAME heading grammar the chunker uses (only word
/// boundaries are tried), so it cannot disagree with it about what a heading is.
/// A line with no heading at all yields an empty vector — the caller then treats
/// it as a wrapped continuation.
///
/// Two boundary rules keep the piece list equal to the document's ROW list, which
/// the index reader pairs with its number column BY POSITION (issue #1031):
///
/// - **One boundary per heading prefix.** A candidate whose label strip stops at a
///   word start is the layout in front of that word, not an entry of its own: the
///   heading it reaches is printed as its own candidate, and that one owns the
///   boundary. This is what keeps the room number inside the heading it belongs to
///   (`I/T - RAUM 7 I/N - FLUR` is TWO rows, not three).
/// - **A run's verdict is reused only for the label parse it was judged with.** The
///   strip normally consumes a whole strippable run, but a label with a suffix stops
///   EARLIER inside it: from `---- 12A-` the run's own start strips `---- 12` (to
///   `A-EXT.`), while the label strips `12A-` (to `EXT.`). Different parses, so
///   different verdicts.
pub(super) fn split_index_headings(line: &str) -> Vec<&str> {
    // One boundary with the offset where the piece BEFORE it ends — the two differ when
    // the boundary sits INSIDE a strippable run: the LEADER in front of the entry's
    // label is layout and belongs to neither piece (issue #1031: `INT. HOF ----
    // 12A-EXT. STREET` ends its first piece at `HOF`). Only the leader is cut, never
    // the text before it: a run can START with a number of the heading
    // (`RAUM 7 ---- 12A-…`), and that number stays with its heading (review round 1).
    let mut starts: Vec<(usize, usize)> = Vec::new();
    // Where the line's LAST lowercase letter sits (issue #1023 review): the German
    // space-form rule asks "is anything after the prefix lowercase?", which is a
    // SUFFIX property — one scan answers it for every candidate, so the check costs
    // O(1) per candidate instead of rescanning each remaining suffix.
    let last_lowercase = last_lowercase_offset(line);
    let mut run_end = 0usize;
    let mut run_start = 0usize;
    // The heading start and verdict this run was judged with (issue #1023 review kept
    // one verdict per run; issue #1031 makes the reuse conditional on the label
    // parse, because one run can hold more than one of them).
    let mut run_verdict: Option<(usize, bool)> = None;
    for (offset, _) in line.char_indices() {
        if offset >= run_end {
            run_end = strippable_run_end(line, offset);
            run_start = offset;
            run_verdict = None;
        }
        let at_word_start = offset == 0 || line[..offset].ends_with(char::is_whitespace);
        if !at_word_start {
            continue;
        }
        let heading_start = heading_start_offset(line, offset, run_end);
        // One boundary per heading prefix (issue #1031): when the strip stops at a WORD
        // START, the text it leaves behind is a candidate of its own — a later, deeper
        // offset that reads the very same heading. That one owns the boundary; this
        // offset is the label/layout in front of it (the `7` of `I/T - RAUM 7`).
        if heading_start > offset && line[..heading_start].ends_with(char::is_whitespace) {
            continue;
        }
        // The detector NORMALIZES AND COPIES the string it is handed, so judging
        // every word boundary on its full remaining suffix is quadratic in the line
        // length (issue #1023 review: a one-megabyte extracted line meant tens of
        // gigabytes of copying). The window of [`heading_window`] bounds the copy
        // without changing the verdict.
        let accepted = match run_verdict {
            Some((judged_start, verdict)) if judged_start == heading_start => verdict,
            _ => {
                let accepted = is_scene_heading_candidate(line, offset, run_end, last_lowercase);
                run_verdict = Some((heading_start, accepted));
                accepted
            }
        };
        if accepted {
            starts.push((offset, leader_start_offset(line, run_start, offset)));
        }
    }
    let mut pieces = Vec::with_capacity(starts.len());
    for (position, (start, _)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map_or(line.len(), |(_, cut)| *cut)
            .clamp(*start, line.len());
        let piece = line[*start..end].trim();
        // A heading states a SLUG after its label, so a piece the label strip consumes
        // entirely is layout — the LEADER in front of the next heading (`……`, `----`),
        // the number column, or a bare label (`12A`). Such a piece is never an entry of
        // its own: its heading key would be empty and match any other empty one
        // (issue #1023 review).
        let normalized_piece = normalize_for_heading_detection(piece);
        let slug = strip_leading_scene_label(&normalized_piece);
        if slug.chars().any(|ch| !is_strippable_prefix_char(ch)) {
            pieces.push(piece);
        }
    }
    pieces
}

/// The longest index-heading candidate [`split_index_headings`] hands to
/// [`is_scene_heading`]. Comfortably longer than any real scene heading and short
/// enough to keep the split linear in the line length (issue #1023 review).
pub(super) const INDEX_HEADING_CANDIDATE_LIMIT: usize = 512;

/// Whether the detector's leading-label strip would CONSUME this character — the
/// `1.` / `12 -` / leader (`---…`, `……`) run, including the Word→PDF dash and space
/// look-alikes [`normalize_for_heading_detection`] folds.
pub(super) fn is_strippable_prefix_char(ch: char) -> bool {
    ch.is_ascii_digit()
        || ch == '.'
        || ch == '-'
        || matches!(ch, '\u{2011}' | '\u{2013}' | '\u{2014}' | '\u{2212}')
        || ch.is_whitespace()
}

/// The line offset at which the candidate at `offset` starts being HEADING text —
/// the offset [`strip_leading_scene_label`] leaves behind (issue #1031).
///
/// A candidate that does not begin with a digit is stripped to exactly the end of its
/// strippable run: the label-boundary suffix rule (`12A`, `12b`) is the only way the
/// strip reaches past a run, and it needs a leading digit. That fast path keeps a
/// line of words at zero extra cost; only a digit-led candidate pays for the bounded
/// window, which [`heading_window`] already grows until it holds the strip's answer.
pub(super) fn heading_start_offset(line: &str, offset: usize, run_end: usize) -> usize {
    if !line.as_bytes().get(offset).is_some_and(u8::is_ascii_digit) {
        return run_end;
    }
    let window = heading_window(line, offset, run_end);
    let normalized_window = normalize_for_heading_detection(window);
    let after_strip = strip_leading_scene_label(&normalized_window);
    // Normalization is a 1:1 character map, so the consumed character count maps back
    // onto the line exactly.
    let consumed = normalized_window
        .chars()
        .count()
        .saturating_sub(after_strip.chars().count());
    offset.saturating_add(offset_after_chars(window, consumed))
}

/// Where the LAYOUT in front of the boundary at `offset` begins (issue #1031): scan
/// back inside `[from, offset)` over the leader characters (`-`, `.`, whitespace and
/// the Word→PDF look-alikes [`normalize_for_heading_detection`] folds) and stop at the
/// first DIGIT — a number is text, not layout.
///
/// `from` is the start of the strippable run the boundary sits in, and a run can begin
/// with such a number (`RAUM 7 ---- 12A-…`), which is why the cut is the leader's own
/// start and not the run's: cutting at the run would drop `7` from its heading
/// (review round 1).
pub(super) fn leader_start_offset(line: &str, from: usize, offset: usize) -> usize {
    let mut start = offset;
    for (index, ch) in line.get(from..offset).unwrap_or("").char_indices().rev() {
        if ch.is_ascii_digit() {
            break;
        }
        start = from.saturating_add(index);
    }
    start
}

/// The first byte offset at or after `from` that the leading strip would NOT
/// consume (the end of the maximal strippable run from `from`).
pub(super) fn strippable_run_end(line: &str, from: usize) -> usize {
    line.get(from..).map_or(line.len(), |rest| {
        rest.char_indices()
            .find(|(_, ch)| !is_strippable_prefix_char(*ch))
            .map_or(line.len(), |(offset, _)| from.saturating_add(offset))
    })
}

/// The window of `line` a candidate may be judged on (issue #1023 review).
///
/// It starts at the candidate, ALWAYS covers the strippable run the candidate
/// begins in — a leader of any length must not hide the heading printed behind it
/// (`"-".repeat(512) + "INT. ROOM"` is a heading) — and then grows until it holds a
/// letter, skipping further strippable runs. Every letter of the line therefore sits
/// inside a bounded slice, so the normalization copy is bounded while the verdict
/// stays the full-line verdict.
pub(super) fn heading_window(line: &str, offset: usize, run_end: usize) -> &str {
    let mut end = boundary_floor(
        line,
        line.len().min(
            run_end
                .max(offset)
                .saturating_add(INDEX_HEADING_CANDIDATE_LIMIT),
        ),
    );
    loop {
        let window = line.get(offset..end).unwrap_or("");
        // Grow while the strip would consume EVERYTHING the window holds — a leader
        // (with or without a label in front of it) is printed in front of the heading,
        // not instead of it. The moment a real character is inside the window (`INT.`,
        // `I/N`, a prose word) the verdict is decided.
        let normalized_window = normalize_for_heading_detection(window);
        let after_strip = strip_leading_scene_label(&normalized_window);
        if end >= line.len() || !after_strip.chars().all(is_strippable_prefix_char) {
            return window;
        }
        // Skip the next strippable run and look again. Each step consumes at least one
        // character, so this terminates.
        let next_end = strippable_run_end(line, end);
        if next_end <= end {
            return window;
        }
        end = boundary_floor(
            line,
            line.len()
                .min(next_end.saturating_add(INDEX_HEADING_CANDIDATE_LIMIT)),
        );
    }
}

/// The day column printed at the END of a heading (`I/T - OP Tag 2`), when the
/// heading carries one (issue #1023 review).
///
/// Only a COMPLETE marker counts — the last token (`Tag2`) or the last two (`Tag 2`)
/// — so a heading whose text merely starts with a day word is not re-dated.
pub(super) fn trailing_day_marker(line: &str) -> Option<DraftShootingDay> {
    trailing_day_marker_words(line).map(|(day, _width)| day)
}

/// The trailing day column of `line` together with HOW MANY words it occupies (1 for the
/// glued `Tag2`, 2 for `Tag 2` / `Day 1` / `Drehtag 3`), or `None`.
///
/// A marker is complete only when its token(s) glue to the marker's own label, so
/// `Tag2abc`, `Tag 2 war schlimm.` and a heading word that merely precedes a marker
/// (`OP Tag2` → `Tag2` alone) resolve correctly (issue #1023 review).
pub(super) fn trailing_day_marker_words(line: &str) -> Option<(DraftShootingDay, usize)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() >= 2 {
        let candidate = format!(
            "{} {}",
            tokens[tokens.len().saturating_sub(2)],
            tokens[tokens.len().saturating_sub(1)]
        );
        if let Some(day) = day_marker(&candidate)
            && is_standalone_day_marker(&candidate, &day)
        {
            return Some((day, 2));
        }
    }
    let last = tokens.last()?;
    let day = day_marker(last)?;
    is_standalone_day_marker(last, &day).then_some((day, 1))
}

/// The scene label of a line that carries NOTHING but the label (`"28"`,
/// `"12A"`) — the narrow number column of the `SCRIPT REPORT` index (issue
/// #1023). A row that also prints its heading is not a standalone label.
pub(super) fn standalone_scene_label(line: &str) -> Option<String> {
    let normalized = normalize_for_heading_detection(line);
    let trimmed = normalized.trim();
    let end = scene_label_end(trimmed)?;
    (end == trimmed.len() && end > 0).then(|| trimmed.to_owned())
}

/// Read the pre-#1023 index shape: one row per scene, the number on the heading
/// line.
///
/// Episode and day markers are tracked on EVERY line — a page header states both
/// and sits on pages that carry no scene — but only `SceneIndex` lines produce
/// entries. A day column is either printed on the heading line (`"1  A/T - ORT
/// Tag 1"`) or on the line right below it (the observed broadcast layout: heading,
/// then `Tag 1`); the trailing form is attached to the entry above it, so the day
/// a scene really belongs to never depends on reading order luck.
///
/// Every entry carries the page it was read on: the layout verdict is taken per
/// page (issue #1030), so the caller has to know which rows belong to which page.
pub(super) fn inline_index_entries(lines: &[ZonedLine<'_>]) -> Vec<(u32, SceneIndexEntry)> {
    let mut entries: Vec<(u32, SceneIndexEntry)> = Vec::new();
    let mut current_episode: Option<DraftEpisode> = None;
    let mut current_day: Option<DraftShootingDay> = None;
    // The entry a trailing day column belongs to (the row directly above it).
    let mut open_entry: Option<usize> = None;
    for line in lines {
        let trimmed = line.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(episode) = episode_marker(trimmed) {
            current_episode = Some(episode);
        }
        if line.zone != PageZone::SceneIndex {
            open_entry = None;
            continue;
        }
        let heading = is_scene_heading(trimmed);
        let stated_day =
            day_marker(trimmed).filter(|day| heading || is_standalone_day_marker(trimmed, day));
        let has_stated_day = stated_day.is_some();
        if let Some(day) = stated_day
            && current_day.as_ref().and_then(DraftShootingDay::group_key) != day.group_key()
        {
            current_day = Some(day);
        }
        if heading {
            let Some(label) = leading_scene_label(trimmed) else {
                open_entry = None;
                continue;
            };
            // The same guard as the number column (issue #1023 review): a label whose
            // numeric part does not fit a scene number is not an identity a chunk can
            // be given.
            if leading_scene_number(&label).is_none() {
                open_entry = None;
                continue;
            }
            let episode = current_episode.as_ref().and_then(DraftEpisode::group_key);
            if entries
                .iter()
                .any(|(_, entry)| entry.matches(&label, episode.as_deref()))
            {
                open_entry = None;
                continue;
            }
            entries.push((
                line.page_number,
                SceneIndexEntry {
                    label,
                    heading: trimmed.to_owned(),
                    episode,
                    day: current_day.clone(),
                },
            ));
            open_entry = Some(entries.len() - 1);
        } else if has_stated_day {
            // A day column on its own line labels the row ABOVE it. It OVERRIDES
            // whatever that row inherited from the previous column: in the
            // observed layout every row prints its own column, so inheriting
            // would leave row 2 on row 1's day.
            if let Some(index) = open_entry {
                entries[index].1.day.clone_from(&current_day);
            }
            open_entry = None;
        } else {
            open_entry = None;
        }
    }
    entries
}

/// The day the scene index assigns to `label` in `episode`, when it lists one.
pub(super) fn index_day_for<'a>(
    index: &'a [SceneIndexEntry],
    label: &str,
    episode: Option<&str>,
) -> Option<&'a DraftShootingDay> {
    index
        .iter()
        .find(|entry| entry.matches(label, episode))
        .and_then(|entry| entry.day.as_ref())
}
