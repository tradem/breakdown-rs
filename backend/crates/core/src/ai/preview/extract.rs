// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::document::{
    BlockAnchor, BlockKind, CastDirectory, DocumentZones, NormalizedBBox, PageZone, StructuralPlan,
    StructuredDocument, StructuredPage, ZonedLine, classify_document_zones, parse_cast_directory,
    parse_cast_directory_from_text, zoned_lines,
};
use crate::ai::preview::chunk_context::SceneChunk;
use crate::ai::preview::heading::{
    is_scene_heading, leading_scene_label, leading_scene_number, normalize_for_heading_detection,
    parse_mood_from_heading, title_page_entry,
};
use crate::ai::preview::markers::{
    DraftEpisode, DraftShootingDay, block_marker, day_marker, episode_marker,
    is_standalone_day_marker,
};
use crate::ai::preview::scene_align::{
    FLAT_TEXT_PARSER_FINGERPRINT, align_chunks_to_index, merge_duplicate_scene_numbers,
    scene_index_uncertainties,
};
use crate::ai::preview::scene_index::{SceneIndexEntry, index_day_for, scene_index_entries};
use crate::ai::preview::schedule::{Uncertainty, UncertaintyKind};
use std::collections::HashMap;

/// Deterministically split a script at fuzzy INT./EXT. heading lines.
///
/// Heading *detection* runs on a normalized copy of each line (see
/// [`normalize_for_heading_detection`]); the stored heading stays the
/// document's verbatim bytes — it is the identity (`stable_draft_ref`) and
/// the grounding text the model receives, so silently rewriting it would
/// desynchronize `source_quote` verification.
///
/// This is the **flat-text seam** of the zone-aware segmentation (issue #959):
/// it wraps the string in a single-page [`StructuredDocument`] whose only page
/// is [`PageZone::ScriptBody`], so the string-level unit tests keep driving the
/// exact scanner they always drove. Production reads
/// [`extract_scenes_from_structured`] instead, which is the same scanner over
/// zone-classified pages.
pub fn extract_scenes(document: &str) -> Vec<SceneChunk> {
    SegmentedScript::from_flat_text(document).chunks
}

/// What one segmentation pass produced: the chunks plus everything Pass 0
/// decided (ADR-041 `D3`/`D7`, issue #959).
///
/// The chunks are the only thing the extraction loop consumes; the plan is what
/// the `#871` chunk-set fingerprint digests, and the uncertainties are structural
/// findings the reviewer must see. All three are plain owned values — no `Arc`,
/// no shared state (ADR-041 appendix A).
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentedScript {
    /// The scene chunks in document order. Their text holds `ScriptBody` prose
    /// only: no running header, no footer, no continuation banner and no
    /// front-matter line.
    pub chunks: Vec<SceneChunk>,
    /// The production block number the document states in its headers
    /// (`Block: 098`, issue #827), harvested from the header band — including
    /// the headers of pages that carry no scene prose.
    pub block_number: Option<i32>,
    /// The accepted structural anchor plan: per-page zone labels plus the block
    /// anchors the chunker cut at. Two different plans mean two incompatible
    /// chunkings, which is why the digest of this value participates in the
    /// chunk-set fingerprint.
    pub plan: StructuralPlan,
    /// `SceneIndex`-vs-`ScriptBody` reconciliation findings (issue #959).
    pub uncertainties: Vec<Uncertainty>,
    /// The front-matter cast sheet parsed from `CastList` pages (issue #961).
    /// Plain owned data, built once per extraction and borrowed by every
    /// chunk; never an `Arc` and never re-read from the document per chunk.
    pub cast_directory: CastDirectory,
    /// How many scenes the DOCUMENT says it has — the `SceneIndex` entry count
    /// (issue #1023). `None` for a document that prints no index.
    ///
    /// This is the number the progress row reports as `scenes_detected`: the
    /// chunker's cut count is only a fallback, because "40 cuts" is not the same
    /// statement as "the document declares 40 scenes" — and before this field
    /// existed the two were indistinguishable, which is how `40 detected / 71
    /// produced` stayed invisible.
    pub declared_scene_count: Option<usize>,
}

impl SegmentedScript {
    /// Segment flat text: the pre-#959 entry point, kept as the single-zone seam
    /// (one `ScriptBody` page).
    ///
    /// The plan of this seam is deliberately **anchorless** — a flat string has
    /// no blocks, so inventing block anchors from line numbers would make the
    /// plan claim a structure the document does not have. Its canonical form is
    /// therefore constant, which is exactly the honest statement: the flat seam
    /// cannot re-zone.
    #[must_use]
    pub fn from_flat_text(document: &str) -> Self {
        let mut page = StructuredPage::new(1, 0.0, 0.0);
        page.push_block(BlockKind::Paragraph, NormalizedBBox::FULL_PAGE, document);
        let flat = StructuredDocument::new(FLAT_TEXT_PARSER_FINGERPRINT, vec![page]);
        let zones = DocumentZones::uniform(1, PageZone::ScriptBody);
        let lines = zoned_lines(&flat, &zones, is_scene_heading);
        // A flat string has no zone: no page can be a `SceneIndex`, so the
        // index manifest is empty and the scanner behaves exactly as before.
        let outcome = scan_zoned_lines(&lines, &[]);
        // A flat string states no day column and has no index to align against,
        // so the per-chunk "day stated" flags have no consumer here.
        let (flat_chunks, _day_stated) =
            merge_duplicate_scene_numbers(outcome.chunks, &outcome.day_stated);
        Self {
            chunks: flat_chunks,
            block_number: outcome.block_number,
            plan: StructuralPlan::from_zones(&zones),
            uncertainties: Vec::new(),
            cast_directory: parse_cast_directory_from_text(document, is_scene_heading),
            // A flat string has no zone, so no page can be a `SceneIndex`.
            declared_scene_count: None,
        }
    }

    /// The canonical rendering of the accepted plan — the digest input of the
    /// `#871` chunk-set fingerprint (ADR-041 `D7`).
    #[must_use]
    pub fn plan_canonical_form(&self) -> String {
        self.plan.canonical_form()
    }
}

/// Segment a [`StructuredDocument`] into scene chunks, **only** from
/// `ScriptBody` prose (ADR-041 `D3`, issue #959).
///
/// Three steps, all deterministic and token-free:
///
/// 1. **Pass 0** — classify every page ([`classify_document_zones`]).
///    When that recognises no script page at all, every page is widened to
///    `ScriptBody` ([`DocumentZones::widen_to_script_body`]): an unfamiliar
///    template must still produce scenes, degraded, instead of an empty preview.
/// 2. **Slice** — the line scanner runs over the classified lines, so front
///    matter, headers, footers and continuation banners are excluded from chunk
///    text **verbatim**: the block text is sliced as-is, never re-transcribed
///    (a model re-typing prose would invalidate every `source_quote`
///    `verify_draft_outfits` checks).
/// 3. **Reconcile** — the `SceneIndex` entries are compared against the labels
///    the body actually produced, and a mismatch becomes a targeted uncertainty
///    instead of a silent scene-count drift.
#[must_use]
pub fn extract_scenes_from_structured(document: &StructuredDocument) -> SegmentedScript {
    let mut zones = classify_document_zones(document, is_scene_heading);
    if !zones.has_script_body() {
        zones.widen_to_script_body();
    }
    extract_scenes_with_zones(document, &zones)
}

/// Slice a document into scene chunks under an **already decided** zone plan
/// (issue #1013).
///
/// This is the seam the VLM structural pass needed: the zoning decision stays
/// OUTSIDE the pure slicer, so a model's zone answer and the deterministic Pass 0
/// are two producers of the same value, not two slicers. Everything below the
/// zone verdict — verbatim block slicing, header/footer/continuation exclusion,
/// `SceneIndex` reconciliation, the cast directory — is byte-identical on both
/// paths, which is what keeps `verify_draft_outfits` and the `#871` fingerprint
/// semantics intact.
///
/// A verdict that reports [`DocumentZones::fell_back_to_script_body`] records one
/// NON-BLOCKING uncertainty: the widening is a real degradation of the scene
/// list, and until #1013 it was completely silent.
#[must_use]
pub fn extract_scenes_with_zones(
    document: &StructuredDocument,
    zones: &DocumentZones,
) -> SegmentedScript {
    let lines = zoned_lines(document, zones, is_scene_heading);
    let index = scene_index_entries(&lines);
    let outcome = scan_zoned_lines(&lines, &index.entries);
    let (mut chunks, day_stated) =
        merge_duplicate_scene_numbers(outcome.chunks, &outcome.day_stated);
    // Issue #1023: the document's own scene list is the CONTRACT for the scene
    // set. The body headings of the real broadcast scripts carry no number (the
    // number is a block of its own in the left column), so identity comes from
    // the ordered alignment against the index, never from a guess.
    let alignment = align_chunks_to_index(&mut chunks, &index.entries, &day_stated);
    let mut plan = StructuralPlan::from_zones(zones);
    for anchor in outcome.anchors {
        plan.record_anchor(anchor);
    }
    let mut uncertainties = index.uncertainties();
    // The alignment IS the reconciliation once it applied: reporting the same
    // drift twice would tell the reviewer two different things about one row.
    if !alignment.authoritative {
        uncertainties.extend(scene_index_uncertainties(&index.entries, &chunks));
    }
    uncertainties.extend(alignment.findings);
    if zones.fell_back_to_script_body() {
        // Issue #1013: the deterministic pass recognised no script page, so
        // every page was treated as prose. That is the pre-#959 contamination
        // mode (synopsis/index prose gluing itself onto the last scene) and it
        // must be visible in the preview instead of shipping silently. Not
        // blocking: the import is degraded, not unapplyable.
        uncertainties.push(Uncertainty {
            scene_index: 0,
            field: ZONE_DETECTION_FIELD.to_owned(),
            note: format!(
                "no script page was recognised ({} pages treated as script prose);                  the scene list may include synopsis or index text",
                zones.pages().len()
            ),
            suggested_value: None,
            kind: UncertaintyKind::DroppedRow,
            candidates: Vec::new(),
        });
    }
    SegmentedScript {
        chunks,
        block_number: outcome.block_number,
        plan,
        uncertainties,
        cast_directory: parse_cast_directory(&lines),
        declared_scene_count: (index.declared > 0).then_some(index.declared),
    }
}

/// The uncertainty field name the zone fallback is published under (issue
/// #1013): the preview says "Zonenerkennung unsicher — Fallback auf
/// Gesamttext" from it, and a diagnostic query can count it.
pub const ZONE_DETECTION_FIELD: &str = "zone_detection";

/// What the line scan produced, before the duplicate merge reconciles it.
pub(super) struct ScanOutcome {
    pub(super) chunks: Vec<SceneChunk>,
    pub(super) block_number: Option<i32>,
    /// The block each chunk's heading came from, in chunk order (pre-merge: a
    /// merged duplicate keeps both anchors, because both blocks *were* chunk
    /// starts — the plan pins where cuts happen, not how many rows survive).
    pub(super) anchors: Vec<BlockAnchor>,
    /// Per chunk: whether the day in effect was STATED for that scene (a marker on
    /// its heading line, a page/group header since the previous scene, or a
    /// trailing day column) rather than INHERITED from the scenes before it
    /// (issue #1023 review). The index alignment needs the distinction: it may
    /// re-date an inherited day, but never one the body states for the scene.
    pub(super) day_stated: Vec<bool>,
}

/// The one line scanner both seams share (`extract_scenes_from_structured` and
/// `SegmentedScript::from_flat_text`).
///
/// Marker harvesting (block, episode, day) reads **every** line, because a page
/// header states the episode in effect even on a page that carries no scene; only
/// [`ZonedLine::is_scene_prose`] lines become headings or chunk text.
///
/// A `SceneIndex` day column is deliberately NOT harvested into the day in
/// effect: it belongs to the one scene it sits on, and [`scene_index_entries`]
/// reads it per entry. Harvesting it would hand the LAST index day to every body
/// scene that states none of its own (CodeRabbit review).
pub(super) fn scan_zoned_lines(lines: &[ZonedLine<'_>], index: &[SceneIndexEntry]) -> ScanOutcome {
    let mut chunks: Vec<SceneChunk> = Vec::new();
    let mut anchors: Vec<BlockAnchor> = Vec::new();
    // Parallel to `chunks`: whether the day each chunk carries was stated for THAT
    // scene instead of inherited (issue #1023 review).
    let mut day_stated: Vec<bool> = Vec::new();
    // The episode in effect at the current line: the last `Ep.:` marker seen
    // so far (page headers repeat it, which is harmless — same value). A chunk
    // stamps the episode that was in effect at its heading line (issue #581).
    let mut current_episode: Option<DraftEpisode> = None;
    // The shooting day in effect at the current line: the last day marker
    // seen so far (issue #706). Day columns repeat across a day's pages,
    // which is harmless — same group. The FIRST occurrence's label wins, so
    // a repeated `Tag 1` never rewrites the reviewer-facing label.
    let mut current_day: Option<DraftShootingDay> = None;
    // The chunk whose heading was the last content line seen. A day column that
    // follows it directly belongs to that scene (the observed `Drehbuch` layout
    // prints `Tag 1` under its slug — see the trailing-column rule below).
    let mut freshly_opened: Option<usize> = None;
    // Whether the day in effect was STATED for the scene the next chunk opens (a
    // marker on its heading line, or a page/group header since the last chunk)
    // rather than inherited from the scenes before it. An inherited day must not
    // beat the day the scene index lists for that scene.
    let mut own_day_pending = false;
    // The block the document states (`Block: 098`, issue #827): the FIRST
    // occurrence wins, exactly like the old whole-document scan.
    let mut block_number: Option<i32> = None;
    // Episode titles from the title page (`(294) "Freundschaft"`): the `Ep.:`
    // page-header markers carry a bare number, but the reviewer expects the
    // episode HEADING to flow into the created episode. Collected in a FIRST
    // pass over the whole document — the title page can sit AFTER the first
    // `Ep.:` marker (the page header on page 1 precedes the title block), so
    // an inline single-pass scan would miss it.
    let mut episode_titles: HashMap<i32, String> = HashMap::new();
    for line in lines {
        if let Some((number, title)) = title_page_entry(line.text.trim()) {
            episode_titles.entry(number).or_insert(title);
        }
    }
    for line in lines {
        let trimmed = line.text.trim();
        if block_number.is_none() {
            block_number = block_marker(trimmed);
        }
        if let Some(episode) = episode_marker(trimmed) {
            let mut episode = episode;
            if episode.title.is_none() {
                episode.title = episode.number.and_then(|n| episode_titles.get(&n).cloned());
            }
            current_episode = Some(episode);
        }
        // Day columns live in scene-index pages and in the script body; a
        // `SYNOPSIS` page's prose must never seed the day group of the first
        // scenes (that contamination is precisely what zoning removes).
        let mut trailing_day = false;
        if line.zone.is_script_body()
            && let Some(day) = day_marker(trimmed)
            && (is_scene_heading(trimmed) || is_standalone_day_marker(trimmed, &day))
        {
            // Day markers live in scene-index columns (heading lines) and in
            // page headers (a line that IS the marker). A non-heading line
            // only updates `current_day` when the whole whitespace-
            // normalized line matches the marker's label — short dialogue
            // like "Tag 3 war schlimm." must not re-group every following
            // scene (CodeRabbit review, issue #706). First occurrence's
            // label wins: a repeated `Tag 1` (page headers) never rewrites
            // the reviewer-facing label.
            if current_day.as_ref().and_then(DraftShootingDay::group_key) != day.group_key() {
                current_day = Some(day);
            }
            // A day column on its own line that directly follows a heading is a
            // TRAILING column: it dates the scene ABOVE it. A marker on the
            // heading line, or one standing on its own where no heading precedes
            // it (page header / group header), states the day of the scene it
            // OPENS.
            //
            // `line.is_scene_prose()` is required for the retrospective half: a
            // page-opening running header (`Tag 2` in the header band) must not
            // re-date the last scene of the PREVIOUS page, which is still the
            // "freshly opened" chunk when the new page starts.
            trailing_day =
                !is_scene_heading(trimmed) && freshly_opened.is_some() && line.is_scene_prose();
            if !trailing_day {
                own_day_pending = true;
            }
        }
        // The trailing-column rule (observed `Drehbuch` layout: the slug, then
        // its `Tag 1` column): reading the column as "the day of the FOLLOWING
        // scenes" dated the first scene of the script not at all and every
        // scene after a day change one day late.
        if trailing_day && let Some(index) = freshly_opened {
            chunks[index].shooting_day.clone_from(&current_day);
            // A trailing column DATES this scene, so it is a stated day.
            if let Some(stated) = day_stated.get_mut(index) {
                *stated = true;
            }
        }
        if !line.is_scene_prose() {
            freshly_opened = None;
            continue;
        }
        if is_scene_heading(trimmed) {
            let scene_number = leading_scene_number(&normalize_for_heading_detection(trimmed));
            let label = leading_scene_label(trimmed);
            let episode_key = current_episode.as_ref().and_then(DraftEpisode::group_key);
            // A body scene that states no day of its own inherits the day the
            // INDEX lists for it — per scene, not "the last day the index
            // mentioned" (which is what the shared `current_day` used to hand
            // every following scene).
            let indexed_day = label
                .as_deref()
                .and_then(|label| index_day_for(index, label, episode_key.as_deref()).cloned());
            // Precedence: a day the BODY states for this scene wins; then the day
            // the scene INDEX lists for it; then the day inherited from the
            // preceding scenes. An inherited `Tag 1` must not date scene 2 when
            // the index lists `Tag 2` for it (CodeRabbit review).
            let shooting_day = if own_day_pending {
                current_day.clone().or(indexed_day)
            } else {
                indexed_day.or_else(|| current_day.clone())
            };
            chunks.push(SceneChunk {
                index: chunks.len(),
                heading: trimmed.to_owned(),
                scene_number,
                episode: current_episode.clone(),
                shooting_day,
                mood: parse_mood_from_heading(trimmed),
                text: String::new(),
            });
            day_stated.push(own_day_pending);
            anchors.push(line.anchor);
            freshly_opened = Some(chunks.len() - 1);
            own_day_pending = false;
        } else {
            if let Some(current) = chunks.last_mut() {
                if !current.text.is_empty() {
                    current.text.push('\n');
                }
                current.text.push_str(line.text.trim_end());
            }
            // A BLANK line is layout whitespace, not the end of the "column
            // directly below the heading" window; a line with content ends it.
            if !trimmed.is_empty() {
                freshly_opened = None;
            }
        }
    }
    for chunk in &mut chunks {
        chunk.text = chunk.text.trim().to_owned();
    }
    ScanOutcome {
        chunks,
        block_number,
        anchors,
        day_stated,
    }
}
