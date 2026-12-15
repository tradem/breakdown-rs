// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use utoipa::ToSchema;
use uuid::Uuid;

use super::document::{
    BlockAnchor, BlockKind, CastDirectory, CastDirectoryEntry, DocumentZones, NormalizedBBox,
    PageZone, StructuralPlan, StructuredDocument, StructuredPage, ZonedLine,
    classify_document_zones, is_scene_index_banner, parse_cast_directory,
    parse_cast_directory_from_text, zoned_lines,
};
use super::views::{AiImportJobId, DocumentKind, JobStatus};
use crate::character::category::CharacterCategory;
use crate::error::DomainError;
use crate::scene::commands::{CreateScene, UpdateSceneDetails};
use crate::scene::events::{SceneDetails, SceneSource};
use crate::scene::views::SceneView;
use crate::shared::{AggregateVersion, BlockId, CostumeCategoryId, EpisodeId, ProjectId};
/// A bounded section of extracted script text beginning at an INT./EXT.
/// The chunker's own version (issue #871, D-B7).
///
/// Part of the extraction fingerprint, because a stored chunk set is only
/// resumable across attempts that would chunk the document **identically**. Bump
/// this whenever [`extract_scenes`] changes what a chunk *is* (boundaries,
/// heading retention, merge rules) — otherwise a resume would continue with
/// boundaries the new chunker never produced, and the preview would mix two
/// chunkings.
///
/// History:
/// - `1` — the flat `pdftotext -layout` line scanner.
/// - `2` (issue #959) — zone-aware segmentation: chunks come only from
///   `ScriptBody` prose, running headers/footers and page-turn `CONTINUED:`
///   banners never enter a chunk, and combined `A+I` / `I+A` / `A/I` headings
///   split as scenes. Every one of those changes what a chunk *is*, so a chunk
///   set written by `1` must not be resumed by `2`.
pub const CHUNKER_VERSION: u32 = 2;

/// heading. The chunker retains the heading and body so the LLM receives
/// enough local context without requiring infrastructure dependencies.
// `PartialEq` only: `shooting_day` carries the `f32` day score (issue #722).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SceneChunk {
    pub index: usize,
    pub heading: String,
    pub scene_number: Option<u32>,
    /// The episode in effect at this chunk's heading, from the deterministic
    /// `Ep.:` marker scan (issue #581). `None` for a script without markers —
    /// the row then applies to the explicitly picked target episode.
    pub episode: Option<DraftEpisode>,
    /// The shooting day in effect at this chunk's heading, from the
    /// deterministic day-marker scan (issue #706). `None` for a script
    /// without markers — the row then stays unscheduled unless the model's
    /// grounded `script_day` normalizes into a day group.
    #[serde(default)]
    pub shooting_day: Option<DraftShootingDay>,
    /// The canonical set-shorthand mood (`I/T`, `A/N`, `I/D`, `I/M`, `I/AB`,
    /// `A/*`, combined `I/A/T`) parsed deterministically out of the heading's
    /// interior/exterior + time-of-day tokens (issue #721). `None` when the
    /// heading carries no parsable time token — the row then keeps the
    /// model's `mood` (grounded fallback), never an invented value.
    /// Additive on the wire: previews stored before this field existed still
    /// deserialize.
    #[serde(default)]
    pub mood: Option<String>,
    pub text: String,
}

impl SceneChunk {
    pub fn extract_scenes(document: &str) -> Vec<Self> {
        extract_scenes(document)
    }
}

/// A character already present in the target season's read model (issue #961).
///
/// Loaded ONCE by the worker at the read boundary and passed as a borrowed
/// slice into the pure resolver — never fetched inside an adapter, saga or
/// aggregate (CQRS boundary, `AGENTS.md` §1). Plain value data, no `Arc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingSeasonCharacter {
    pub name: String,
    pub category: CharacterCategory,
}

/// Compact transition metadata for one adjacent scene (issue #961).
///
/// Derived from the ordered `ScriptBody` chunks; Pass 1 puts a bracket in the
/// `<document-context>` block and Pass 2 puts the same facts in its decision
/// state, so neither pass invents continuity out of thin air.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighborSceneBrief {
    pub scene_number: Option<u32>,
    pub location: Option<String>,
    pub mood: Option<String>,
    pub script_day: Option<String>,
    /// `true` when this neighbour carries the SAME script day as the scene it
    /// brackets (a location change inside one day is weaker continuity than a
    /// day change).
    pub same_script_day: bool,
}

/// The previous/next bracket of one scene, aligned with `SceneChunk` order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneNeighbors {
    pub previous_scene: Option<NeighborSceneBrief>,
    pub next_scene: Option<NeighborSceneBrief>,
}

fn day_label(scene: &SceneChunk) -> Option<String> {
    scene
        .shooting_day
        .as_ref()
        .and_then(DraftShootingDay::display_label)
}

/// The location part of a scene heading (`"3 I/T - WOHNUNG ZOE"` →
/// `"WOHNUNG ZOE"`). Used for the compact neighbour bracket and, when the
/// extraction omitted the field, as the server-truth backfill of the preview
/// row (issue #1113); the model's non-blank `location` stays authoritative.
fn chunk_location(scene: &SceneChunk) -> Option<String> {
    parse_location_from_heading(&scene.heading)
}

fn neighbor_brief(scene: &SceneChunk, current_day_key: Option<&str>) -> NeighborSceneBrief {
    let neighbor_day = day_label(scene);
    let neighbor_day_key = scene
        .shooting_day
        .as_ref()
        .and_then(DraftShootingDay::group_key);
    // The group key is the day identity; the display label can differ for the
    // same numbered day after another day intervened in the marker scan.
    let same_script_day = match (neighbor_day_key.as_deref(), current_day_key) {
        (Some(neighbor), Some(current)) => neighbor == current,
        _ => false,
    };
    NeighborSceneBrief {
        scene_number: scene.scene_number,
        location: chunk_location(scene),
        mood: scene.mood.clone(),
        script_day: neighbor_day,
        same_script_day,
    }
}

/// Build one neighbour bracket per chunk from the ordered `ScriptBody` chunks.
#[must_use]
pub fn neighbor_brackets(chunks: &[SceneChunk]) -> Vec<SceneNeighbors> {
    chunks
        .iter()
        .enumerate()
        .map(|(index, chunk)| {
            let current_day_key = chunk
                .shooting_day
                .as_ref()
                .and_then(DraftShootingDay::group_key);
            SceneNeighbors {
                previous_scene: index
                    .checked_sub(1)
                    .and_then(|previous| chunks.get(previous))
                    .map(|scene| neighbor_brief(scene, current_day_key.as_deref())),
                next_scene: chunks
                    .get(index + 1)
                    .map(|scene| neighbor_brief(scene, current_day_key.as_deref())),
            }
        })
        .collect()
}

/// How many cast names the compact Pass-1 context may carry. Real front matter
/// has 20–60 names; the cap keeps an extraordinary cast sheet from crowding the
/// scene text out of the prompt window.
const MAX_DOCUMENT_CONTEXT_NAMES: usize = 80;

fn brief_json(brief: Option<&NeighborSceneBrief>) -> serde_json::Value {
    brief.map_or(serde_json::Value::Null, |brief| {
        serde_json::json!({
            "scene_number": brief.scene_number,
            "location": brief.location,
            "mood": brief.mood,
            "script_day": brief.script_day,
            "same_script_day": brief.same_script_day,
        })
    })
}

/// The JSON view Pass 2 embeds in its `DecisionQuestion::Choice` state.
#[must_use]
pub fn neighbor_state(
    neighbors: Option<&SceneNeighbors>,
) -> (serde_json::Value, serde_json::Value) {
    match neighbors {
        Some(neighbors) => (
            brief_json(neighbors.previous_scene.as_ref()),
            brief_json(neighbors.next_scene.as_ref()),
        ),
        None => (serde_json::Value::Null, serde_json::Value::Null),
    }
}

/// The compact `<document-context>` prefix of a Pass-1 request (issue #961).
///
/// It states the declared cast categories and the adjacent-scene bracket; the
/// resolver below applies the same cast data deterministically AFTER the model
/// answers, so the prompt is context, never the authority.
#[must_use]
pub fn render_document_context(
    directory: &CastDirectory,
    neighbors: Option<&SceneNeighbors>,
) -> String {
    let mut out = String::from("<document-context>\n");
    if !directory.is_empty() {
        out.push_str("<cast-directory>Cast-sheet sections are authoritative, including an (OT) marker inside a listed name.\n");
        for entry in directory.entries.iter().take(MAX_DOCUMENT_CONTEXT_NAMES) {
            let _ = writeln!(
                out,
                "- {} [{}]",
                entry.canonical_name,
                entry.declared_category.as_str()
            );
        }
        out.push_str("</cast-directory>\n");
    }
    if let Some(neighbors) = neighbors {
        let _ = write!(
            out,
            "<previous_scene>{}</previous_scene>\n<next_scene>{}</next_scene>\n",
            brief_json(neighbors.previous_scene.as_ref()),
            brief_json(neighbors.next_scene.as_ref())
        );
    }
    out.push_str("</document-context>");
    out
}

/// One episode of the source script, as the deterministic marker scan (and,
/// as a fallback, the LLM) read it out of the document. Production scripts
/// mark episodes as `Ep.: 3 (Titel)` — on the first page and repeated in the
/// page headers (issue #581). Metadata only: it groups preview rows for the
/// reviewer and names the episode an apply may create; it never resolves an
/// aggregate id (that is the reviewer's per-group decision).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftEpisode {
    /// The number after `Ep.:`, when the marker carried one.
    pub number: Option<i32>,
    /// The title in the trailing parentheses, when the marker carried one.
    pub title: Option<String>,
}

impl DraftEpisode {
    /// The preview-wide key that groups rows of the same episode. Number and
    /// title are alternative identities: a script that only titles its
    /// episodes still groups, a script that only numbers them too. Rows whose
    /// marker carried neither cannot be grouped — they apply to the default
    /// target episode.
    #[must_use]
    pub fn group_key(&self) -> Option<String> {
        if let Some(number) = self.number {
            return Some(format!("ep:{number}"));
        }
        match self.title.as_deref() {
            Some(title) if !title.trim().is_empty() => Some(format!("ep-t:{}", title.trim())),
            _ => None,
        }
    }

    /// The compact progress label surfaced in `AiImportProgress::
    /// episodes_seen` (issue #664): `"Ep. {number}"` when the marker carried
    /// a number, else the trimmed title when present, else `None` — an
    /// episode with neither cannot be surfaced. Deliberately *not* the raw
    /// marker text: the label is content-free metadata safe to persist.
    #[must_use]
    pub fn display_label(&self) -> Option<String> {
        if let Some(number) = self.number {
            return Some(format!("Ep. {number}"));
        }
        match self.title.as_deref() {
            Some(title) if !title.trim().is_empty() => Some(title.trim().to_owned()),
            _ => None,
        }
    }
}

/// One shooting day of the source script, as the deterministic marker scan
/// (and, as a fallback, the LLM's grounded `script_day`) read it out of the
/// document (issue #706). Production scripts repeat day columns in the scene
/// index (`Tag 1`, `1. Spieltag` — the 294.pdf SCRIPT-REPORT format). Metadata
/// only: it groups preview rows for the reviewer and names the day an apply
/// may create; it never resolves an aggregate id (that is the reviewer's
/// per-group decision). `PartialEq` only: the `score` field (issue #722) is
/// an `f32` and cannot derive `Eq`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftShootingDay {
    /// The day number the marker carried, e.g. `1` for `Tag 1` — the
    /// normalized identity that groups scenes filmed on the same day
    /// regardless of the marker's spelling.
    pub number: Option<i32>,
    /// The marker's verbatim text (or, for the LLM fallback, the model's
    /// `script_day` as written) — display-only. First occurrence wins.
    pub label: Option<String>,
    /// Hybrid quality score of the day group's day assignment (issue #722),
    /// set by the extraction worker's best-effort decision pass and shared
    /// by every row of the group. `None` without a decision model / failed
    /// pass. Additive on the wire.
    #[serde(default)]
    pub score: Option<f32>,
}

impl DraftShootingDay {
    /// The preview-wide key that groups rows of the same shooting day. The
    /// number is the identity a marker carries; a day the model reported
    /// without a parseable number groups by its verbatim label. A day with
    /// neither cannot be grouped — its rows apply unscheduled.
    #[must_use]
    pub fn group_key(&self) -> Option<String> {
        if let Some(number) = self.number {
            return Some(format!("day:{number}"));
        }
        match self.label.as_deref() {
            Some(label) if !label.trim().is_empty() => Some(format!("day-l:{}", label.trim())),
            _ => None,
        }
    }

    /// The compact reviewer-facing label: the verbatim marker text when one
    /// was captured, else the synthesized `"Tag {number}"` — a day with
    /// neither cannot be surfaced.
    #[must_use]
    pub fn display_label(&self) -> Option<String> {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
        {
            return Some(label.to_owned());
        }
        self.number.map(|number| format!("Tag {number}"))
    }
}

/// Normalize a model-reported `script_day` into a [`DraftShootingDay`]
/// (issue #706 post-extraction guard).
///
/// The deterministic scan is authoritative; this fallback only runs when a
/// chunk carried no marker. A label the marker parser reads a number out of
/// (`"Tag 1"`) normalizes onto the same group key the scan would have
/// produced — the two sources cannot disagree about identity. An unparseable
/// label (`"Drehwoche 2"`) still groups by its verbatim text, exactly like
/// character names group verbatim; `None` (blank) stays unscheduled — never
/// invented.
#[must_use]
pub fn parse_script_day(label: &str) -> Option<DraftShootingDay> {
    if let Some(day) = day_marker(label) {
        return Some(day);
    }
    let label = label.trim();
    if label.is_empty() {
        return None;
    }
    Some(DraftShootingDay {
        number: None,
        label: Some(label.to_owned()),
        score: None,
    })
}

/// Whether `chars[start..]` begins with `kw`, ASCII-case-insensitively.
fn keyword_at(chars: &[char], start: usize, kw: &[char]) -> bool {
    start + kw.len() <= chars.len()
        && chars[start..start + kw.len()]
            .iter()
            .zip(kw.iter())
            .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
}

/// Whether `line` consists of the day marker and nothing else — a page
/// header or a bare scene-index day column, not prose that merely mentions
/// a day (CodeRabbit review, issue #706).
///
/// Compares the whitespace-normalized line against the label `day_marker`
/// built for the match, ASCII-case-insensitively: an uppercase page header
/// (`TAG 1`) matches the reconstructed `"Tag 1"`, while dialogue ("Tag 3
/// war schlimm.") carries trailing words and never matches.
fn is_standalone_day_marker(line: &str, day: &DraftShootingDay) -> bool {
    let collapsed = normalize_for_heading_detection(line)
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    // The marker's display label is the SPACED form (`Tag 2`), so a glued column
    // (`Tag2`) must compare equal too — while prose that merely starts with a day word
    // (`Tag 2 war schlimm.`) still fails, because then the whole line is not the marker
    // (issue #1023 review).
    let glue = |text: &str| text.replace(' ', "").to_lowercase();
    day.label.as_deref().is_some_and(|label| {
        label.eq_ignore_ascii_case(&collapsed)
            || glue(label).eq_ignore_ascii_case(&glue(&collapsed))
    })
}

/// Read one shooting-day marker out of a line (issue #706).
///
/// Detected forms: `Tag 1` / `Day 1` (a day word followed by 1-3 digits),
/// `Spieltag 1` / `Drehtag 1` (a compound day word followed by digits), and
/// `1. Spieltag` (digits, an optional dot, then the compound word). Detection
/// runs on the same normalized copy as the scene-heading detector (invisible
/// Word→PDF look-alikes folded to ASCII) and is ASCII-case-insensitive so
/// uppercase page headers (`TAG 1`) read the same as scene-index columns
/// (`Tag 1`).
///
/// The day word must be a whole token: the character before it must not be
/// alphanumeric, so a weekday (`Montag 12`, `Freitag`) or any other word
/// ending in `-tag` never parses as shooting day 12. `Spieltag`/`Drehtag`
/// are tried BEFORE the bare `Tag` word for the same reason — their trailing
/// `tag` is token-internal. A bare `TAG` as the German time-of-day in a
/// heading carries no digits and therefore never matches.
fn day_marker(line: &str) -> Option<DraftShootingDay> {
    let normalized = normalize_for_heading_detection(line);
    let chars: Vec<char> = normalized.chars().collect();
    // The compound words first: their `tag` suffix must not be re-matched by
    // the bare-day scan below.
    for (compound, display) in [("spieltag", "Spieltag"), ("drehtag", "Drehtag")] {
        let kw_len = compound.chars().count();
        let mut start = 0usize;
        while let Some(found) = find_keyword(&chars, start, compound) {
            start = found + 1;
            // Whole-token check on the left edge.
            if found > 0 && chars[found - 1].is_alphanumeric() {
                continue;
            }
            // `N. Spieltag` — digits, an optional dot and spaces before the word.
            if let Some(day) = digits_before(&chars, found) {
                return Some(DraftShootingDay {
                    number: Some(day),
                    label: Some(format!("{day}. {display}")),
                    score: None,
                });
            }
            // `Spieltag 1` — digits after the word.
            if let Some(day) = digits_after(&chars, found + kw_len) {
                return Some(DraftShootingDay {
                    number: Some(day),
                    label: Some(format!("{display} {day}")),
                    score: None,
                });
            }
        }
    }
    // Bare day word: `Tag 1` / `Day 1`.
    for bare in ["tag", "day"] {
        let kw_len = bare.chars().count();
        let mut start = 0usize;
        while let Some(found) = find_keyword(&chars, start, bare) {
            start = found + 1;
            if found > 0 && chars[found - 1].is_alphanumeric() {
                continue;
            }
            if let Some(day) = digits_after(&chars, found + kw_len) {
                return Some(DraftShootingDay {
                    number: Some(day),
                    score: None,
                    label: Some(if bare == "day" {
                        format!("Day {day}")
                    } else {
                        format!("Tag {day}")
                    }),
                });
            }
        }
    }
    None
}

/// Next char index at which `keyword` occurs in `chars`, searching from `from`.
fn find_keyword(chars: &[char], from: usize, keyword: &str) -> Option<usize> {
    // Collected ONCE per call: `find_keyword` runs at every char index of
    // every document line, so a per-position allocation would dominate the
    // extraction of a large document (CodeRabbit review, issue #706).
    let kw: Vec<char> = keyword.chars().collect();
    (from..chars.len()).find(|&i| keyword_at(chars, i, &kw))
}

/// Read 1-3 digits (and the spaces before them) walking BACKWARD from a
/// compound day word, tolerating one trailing dot (`1. Spieltag`). Returns
/// the parsed day number, or `None` when no digit run sits directly before
/// the word.
fn digits_before(chars: &[char], word_start: usize) -> Option<i32> {
    let mut i = word_start;
    // Tolerate one dot directly attached to the digits (`1. Spieltag`) —
    // but a dot followed by more letters is prose (`Nr. 2 Spieltag` is
    // still fine; only the dot-digit gap matters).
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    if i > 0 && chars[i - 1] == '.' {
        i -= 1;
    }
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    let digit_end = i;
    while i > 0 && chars[i - 1].is_ascii_digit() {
        i -= 1;
    }
    let digits: String = chars[i..digit_end].iter().collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let number = digits.parse::<i32>().ok()?;
    // The digit run's own left edge must be a token start too: `12.1.
    // Spieltag`'s trailing `1` is part of an ordinal, not a day number.
    if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '.') {
        return None;
    }
    Some(number)
}

/// Read 1-3 digits after `from`, skipping spaces. Returns the parsed day
/// number, or `None`.
fn digits_after(chars: &[char], from: usize) -> Option<i32> {
    let mut i = from;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let digit_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let digits: String = chars[digit_start..i].iter().collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    digits.parse::<i32>().ok()
}

/// Read one `Ep.: 3 (Titel)` / `Ep: 3 (Titel)` marker out of a line.
///
/// Detection runs on the same normalized copy as the scene-heading detector
/// (invisible Word→PDF look-alikes folded to ASCII). The marker may sit
/// anywhere in the line — page headers carry it next to the `Block:` field —
/// but the `Ep` token is matched case-sensitively so a lowercase prose mention
/// (`"ep 3 war besser"`) never flips the episode in effect. Every `Ep`
/// occurrence on the line is tried; the FIRST one that yields a number or a
/// title wins. Normalization replaces every character one-for-one, so
/// character indices align with the original line — the returned title keeps
/// the document's verbatim bytes.
fn episode_marker(line: &str) -> Option<DraftEpisode> {
    let normalized = normalize_for_heading_detection(line);
    // `Ep` + a run of separator characters (`.` / `:` / spaces — `Ep. : 2`
    // after NBSP folding) + 1-4 digits. The digit cap keeps a page number
    // glued to a stray `Ep` from parsing as a huge episode number.
    //
    // EVERY `Ep` occurrence is tried, not only the first: `Ep` also occurs
    // inside capitalized words (`Epilog – Ep.: 5 (Titel)`), and stopping at
    // the first occurrence would parse the wrong one. A candidate preceded by
    // an alphanumeric character is not a token start (`DEp`), and a candidate
    // whose number/title does not sit CLOSE to the token is prose
    // (`Episode 12`, `Epilog (Fortsetzung)`) — the scan moves on to the next
    // occurrence.
    let chars: Vec<char> = normalized.chars().collect();
    let ep_char = "Ep".chars().count();
    normalized
        .match_indices("Ep")
        .map(|(byte_offset, _)| marker_char_index(&normalized, byte_offset))
        .filter(|&start| start == 0 || !chars[start - 1].is_alphanumeric())
        .find_map(|start| parse_marker_at(line, &chars, start + ep_char))
}

/// Try to read a `DraftEpisode` from `chars[from..]` — the characters after
/// one `Ep` token. `None` means this occurrence is not a marker; the caller
/// continues with the next.
fn parse_marker_at(line: &str, chars: &[char], from: usize) -> Option<DraftEpisode> {
    // The title's `(` must sit within this many characters of the token (or
    // of the number) — the observed format is `Ep.: 5 (Titel)`; a far-away
    // parenthesis belongs to different text, not to this marker.
    const TITLE_WINDOW: usize = 3;
    let mut i = from;
    while i < chars.len() && matches!(chars[i], '.' | ':' | ' ') {
        i += 1;
    }
    let digit_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let digits: String = chars[digit_start..i].iter().collect();
    if !digits.is_empty() && digits.len() <= 4 {
        // Numbers parse losslessly into i32 (≤ 4 digits).
        let number = digits.parse::<i32>().ok()?;
        let title = title_in_parentheses_bounded(line, chars, i, TITLE_WINDOW);
        return Some(DraftEpisode {
            number: Some(number),
            title,
        });
    }
    // No usable number: only a closely-following `(Titel)` form is
    // recognizable — otherwise this `Ep` is a word, not a marker.
    let title = title_in_parentheses_bounded(line, chars, i, TITLE_WINDOW)?;
    Some(DraftEpisode {
        number: None,
        title: Some(title),
    })
}

/// Character index of a byte offset found in `text`.
fn marker_char_index(text: &str, byte_offset: usize) -> usize {
    text[..byte_offset].chars().count()
}

/// The first `(…)` group of `text` whose `(` opens within `window` characters
/// after character index `from`, when one is present and non-blank. Scans the
/// ORIGINAL line: character indices align with the normalized copy, but the
/// bytes must stay verbatim.
fn title_in_parentheses_bounded(
    text: &str,
    chars: &[char],
    from: usize,
    window: usize,
) -> Option<String> {
    let mut open = None;
    for (offset, character) in chars.iter().skip(from).take(window).enumerate() {
        if *character == '(' {
            open = Some(from + offset);
            break;
        }
    }
    let open = open?;
    let mut title = String::new();
    for character in text.chars().skip(open + 1) {
        if character == ')' {
            break;
        }
        title.push(character);
    }
    // No closing parenthesis means the group never closed — not a title.
    if !text
        .chars()
        .skip(open + 1)
        .any(|character| character == ')')
    {
        return None;
    }
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    Some(title.to_owned())
}

/// Read a production block number out of a page-header field (issue #827).
///
/// Observed shapes: `Block: 2`, `Block 2` and the glued page header
/// `Block: 098/Ep.: 294` — the digits directly after the field name ARE the
/// block number, and everything after them (`/Ep.: 294`) is a different
/// field, never part of the number. Detection runs on the same normalized
/// copy as the scene-heading detector (invisible Word→PDF look-alikes folded
/// to ASCII).
///
/// The token is matched ASCII-case-insensitively, like [`day_marker`]'s day
/// words and unlike [`episode_marker`]'s `Ep`, because page headers also
/// arrive in capitals (`BLOCK: 2   EP.: 3`). Case alone therefore guards
/// nothing — `Block` is a German noun and capitalizes in prose too — so the
/// FIELD SHAPE carries the decision. A page-header field ends where the next
/// field or the line ends; prose and scene headings continue differently:
///
/// - 1-3 digits only, so a page or scene number glued to a stray `Block`
///   cannot parse as a huge block (`Block: 1000` is no marker);
/// - the character directly after the digits must not be alphanumeric at all,
///   in either case: `Block 2a` and `Block 2A` are scene or set labels, not a
///   block number followed by something else (CodeRabbit review);
/// - the next word must be a KNOWN header field label (see
///   [`BLOCK_HEADER_FIELD_LABELS`]) or a `/`/`|`/`·` separator must follow, so
///   `Block: 2   Ep.: 3 (Der Unfall)` reads and `Block: 2   Tag 1` does too.
///   A capitalized German word is NOT a field label, so
///   `Wir drehen Block 2 Anfang Mai.` and `Block 2 wurde am Montag gedreht.`
///   stay prose, as does a scene heading (`1. I/T - Block 2 - WOHNUNG`, whose
///   label is followed by a hyphen).
fn block_marker(line: &str) -> Option<i32> {
    const KEYWORD: &str = "Block";
    let normalized = normalize_for_heading_detection(line);
    let chars: Vec<char> = normalized.chars().collect();
    let keyword_len = KEYWORD.chars().count();
    let mut start = 0usize;
    while let Some(found) = find_keyword(&chars, start, KEYWORD) {
        start = found + 1;
        // Whole-token check on the left edge: `Datenblock 2` is a different
        // word, not this field.
        if found > 0 && chars[found - 1].is_alphanumeric() {
            continue;
        }
        if let Some(block) = block_number_at(&chars, found + keyword_len) {
            return Some(block);
        }
    }
    None
}

/// Read the 1-3 digits of a block field from `chars[from..]` — the characters
/// after one `Block` token — and require a field boundary behind them.
/// `None` means this occurrence is prose; the caller continues with the next.
fn block_number_at(chars: &[char], from: usize) -> Option<i32> {
    let mut i = from;
    while i < chars.len() && matches!(chars[i], '.' | ':' | ' ') {
        i += 1;
    }
    let digit_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let digits: String = chars[digit_start..i].iter().collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    // A letter GLUED to the digits is a label, not a separator: `Block 2a` and
    // `Block 2A` are a scene/set reference (CodeRabbit review — an adjacent
    // uppercase letter used to count as a field boundary).
    if chars.get(i).is_some_and(|next| next.is_alphanumeric()) {
        return None;
    }
    let mut after = i;
    while after < chars.len() && chars[after] == ' ' {
        after += 1;
    }
    let field_ends_here = match chars.get(after) {
        // End of line: the field is the whole line.
        None => true,
        // A separator between two header fields (`Block: 098/Ep.: 294`).
        Some('/' | '|' | '\u{00B7}') => true,
        // The next field must NAME itself: an arbitrary capitalized word is
        // prose, not a header field (`Block 2 Anfang Mai.`).
        Some(_) => starts_with_header_field_label(&chars[after..]),
    };
    if !field_ends_here {
        return None;
    }
    digits.parse::<i32>().ok()
}

/// The header fields that may FOLLOW a block number on the same page-header
/// line. An explicit list, not a "looks like a label" heuristic: page headers
/// are a small, observed vocabulary, while German prose capitalizes every noun
/// and would satisfy any shape rule (`Block 2 Anfang Mai.`).
///
/// Matched as a whole word, ASCII-case-insensitively (`Ep`, `ep`, `EP`).
const BLOCK_HEADER_FIELD_LABELS: [&str; 8] = [
    "Ep", "Episode", "Folge", "Tag", "Drehtag", "Spieltag", "Seite", "Page",
];

/// Whether `chars` starts with one of [`BLOCK_HEADER_FIELD_LABELS`] as a whole
/// word.
fn starts_with_header_field_label(chars: &[char]) -> bool {
    BLOCK_HEADER_FIELD_LABELS.iter().any(|label| {
        let mut label_chars = label.chars();
        chars
            .iter()
            .zip(label_chars.by_ref())
            .all(|(actual, expected)| actual.eq_ignore_ascii_case(&expected))
            && label_chars.next().is_none()
            // A whole word: the label must not continue into a longer word
            // (`Episode` must not be read out of `Episodenliste`).
            && chars
                .get(label.chars().count())
                .is_none_or(|next| !next.is_alphanumeric())
    })
}

/// The production block number this document states in its page headers
/// (issue #827), or `None` when it states none.
///
/// Page headers repeat the marker on every page, so the FIRST occurrence wins
/// and later ones are ignored — a document that names two different blocks
/// publishes the one it opens with, never a per-line flip-flop. `None` is
/// honest absence: the caller then publishes nothing and a client renders the
/// import target as the associated block instead of an empty field.
#[must_use]
pub fn extract_block_number(document: &str) -> Option<i32> {
    document.lines().find_map(|line| block_marker(line.trim()))
}

/// The distinct episode group references of a preview, in first-seen order.
///
/// The apply endpoint validates the request's per-group targets against this
/// list: a group the preview does not carry is a client bug, not a domain
/// refusal.
#[must_use]
pub fn episode_group_refs(preview: &ScriptContext) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    for episode in preview
        .scenes
        .iter()
        .filter_map(|scene| scene.episode.as_ref())
    {
        if let Some(key) = episode.group_key()
            && !refs.contains(&key)
        {
            refs.push(key);
        }
    }
    refs
}

/// The distinct shooting-day group references of a preview, in first-seen
/// order (issue #706). Mirrors [`episode_group_refs`]: the apply endpoint
/// validates the request's per-day decisions against this list — a group the
/// preview does not carry is a client bug, not a domain refusal.
#[must_use]
pub fn shooting_day_group_refs(preview: &ScriptContext) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    for day in preview
        .scenes
        .iter()
        .filter_map(|scene| scene.shooting_day.as_ref())
    {
        if let Some(key) = day.group_key()
            && !refs.contains(&key)
        {
            refs.push(key);
        }
    }
    refs
}

/// Static LLM target for script extraction. Optional fields express the
/// null-on-doubt rule: uncertain values must not be asserted by the model.
///
/// The three `scenes_*` counters are **server-derived reconciliation data**
/// (issue #758), not model output: the extraction worker overwrites them at the
/// storing boundary from what the deterministic scan and the model actually
/// produced. They exist because the pipeline had no way to notice that a
/// 57-heading script had turned into a 4-row preview — every consumer saw only
/// `scenes.len()`. All three are additive with `serde(default)`, so previews
/// stored before this field existed still load (they simply carry `0`, which a
/// client renders as "not recorded").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ScriptContext {
    pub title: Option<String>,
    /// The production block number the document states in its page headers
    /// (issue #827) — the deterministic [`extract_block_number`] scan's
    /// answer, or the model's `block_number` when the scan found no marker.
    ///
    /// Deliberately separate from the job's import TARGET
    /// ([`crate::ai::AiImportTarget::block_number`]): the two are different
    /// facts, and keeping them apart is what lets a reviewer compare them.
    /// Additive with `serde(default)`, so previews stored before this field
    /// existed still load (as `None` — honest absence, never a fabricated
    /// number).
    #[serde(default)]
    pub block_number: Option<i32>,
    pub scenes: Vec<DraftScene>,
    pub uncertainties: Vec<Uncertainty>,
    /// Scene headings the deterministic scan detected — the chunk count after
    /// [`merge_duplicate_scene_numbers`] (issue #758). This is the number the
    /// document states, not the number the model produced.
    #[serde(default)]
    pub scenes_detected: u32,
    /// Preview rows the model itself returned, summed over all chunks (issue
    /// #758). Deliberately **excludes** rows rebuilt from document metadata, so
    /// `scenes_extracted < scenes_detected` is the visible shortfall.
    #[serde(default)]
    pub scenes_extracted: u32,
    /// Preview rows rebuilt from the deterministic heading because their chunk
    /// returned no rows at all (issue #758). `scenes.len()` is
    /// `scenes_extracted + scenes_synthesized`; a nonzero value is the
    /// code-keyed degradation signal, mirrored per row by a `DroppedRow`
    /// uncertainty with `field = "extraction"`.
    #[serde(default)]
    pub scenes_synthesized: u32,
}

/// One constituent garment of a [`DraftOutfit`].
///
/// Screenplays rarely enumerate the garments of a standard look: they state
/// `DR. KOCH (in OP)` or `PATIENT (in KHK)`. The pieces are therefore
/// **context-derived** from the outfit — grounded through the outfit's quote,
/// never individually against the chunk text (design D1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftPiece {
    /// Garment name as the wardrobe department would file it (`OP-Kasack`,
    /// `KHK-Hose`, `Gummistiefel`).
    pub name: String,
    /// Category the piece belongs to, when the model could name one from the
    /// canonical vocabulary (`Oberteil`, `Unterteil`, `Schuhe`, `Jacke`,
    /// `Accessoires`). Resolved against the season's categories at the API
    /// edge; an unknown hint leaves the piece uncategorized (never an error).
    #[serde(default)]
    pub category_hint: Option<String>,
    /// Free-form detail from the script (condition, colour, material).
    #[serde(default)]
    pub description: Option<String>,
}

/// How a [`DraftOutfit`] came into existence.
///
/// The distinction is what the grounding check turns on: an explicitly quoted
/// outfit is verified verbatim against the chunk, a derived one is a look the
/// model composed from a shorthand the block named. Both are grounded at the
/// outfit level; neither carries a per-piece quote.
///
/// Pass 2 (OpenSpec change `ai-import-decision-outfit-continuity`) adds the two
/// cross-scene origins. Two deliberate properties:
///
/// - The quote stays on [`DraftOutfit::source_quote`]; a quote-carrying variant
///   would duplicate it and could drift from the fragment the grounding check
///   verified.
/// - The enum stays **fieldless**, so the wire value is always a plain string. A
///   mixed enum (unit variants plus struct variants) lowers to a `oneOf` whose
///   two single-value string branches become two identical `string` alternatives
///   in the generated client, which then cannot decode `"explicit_quote"` at all
///   (`more than one match found`). The provenance payload therefore travels in
///   the separate [`DraftOutfit::provenance`] field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftOutfitOrigin {
    /// The block names the look (parenthetical, `Kostümbild` note, shorthand
    /// such as `OP` or `KHK`) and the outfit quotes that fragment.
    #[default]
    ExplicitQuote,
    /// The model derived the look from the block's prose; the pieces are
    /// context-derived.
    Derived,
    /// Pass 2 Option A: the character keeps wearing the look of an earlier
    /// scene. The source row travels in [`DraftOutfitProvenance`], so the apply
    /// can bind this scene's beat to the SAME `Outfit` aggregate instead of
    /// creating a second look (design D3).
    ContinuedFromScene,
    /// Pass 2 Option B: the scene's own context (location, day, mood) implies a
    /// different look. The name is derived deterministically from that context —
    /// the script states no garment, so the look carries no pieces.
    InferredFromContext,
}

impl DraftOutfitOrigin {
    /// Whether this look continues an earlier scene's outfit (design D3).
    #[must_use]
    pub fn is_continuation(self) -> bool {
        matches!(self, Self::ContinuedFromScene)
    }

    /// Whether Pass 2 produced this look (both cross-scene origins).
    #[must_use]
    pub fn is_pass_two(self) -> bool {
        matches!(self, Self::ContinuedFromScene | Self::InferredFromContext)
    }

    /// Stable wire slug — the value the client branches on (provenance badge).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitQuote => "explicit_quote",
            Self::Derived => "derived",
            Self::ContinuedFromScene => "continued_from_scene",
            Self::InferredFromContext => "inferred_from_context",
        }
    }
}

/// The Pass-2 provenance of a look (design D2/D3): how sure the Decision Model
/// was, and — for a continuation — which row the look was read from.
///
/// Deliberately a separate field instead of arm data on [`DraftOutfitOrigin`]:
/// the origin must stay a plain wire string so the generated client can decode
/// it (see the enum's docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftOutfitProvenance {
    /// `draft_ref` of the source preview row ([`DraftScene::draft_ref`]);
    /// `Some` only for a continuation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_draft_ref: Option<String>,
    /// The source row's document scene number, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scene_number: Option<u32>,
    /// The Decision Model's calibrated probability, `0.0..=1.0`.
    pub confidence: f32,
}

impl DraftOutfitProvenance {
    /// The `(source_draft_ref, source_scene_number)` of a continued look.
    #[must_use]
    pub fn continuation_source(&self) -> Option<(&str, Option<u32>)> {
        self.source_draft_ref
            .as_deref()
            .map(|source| (source, self.source_scene_number))
    }
}

/// One look the script actually supports for a wardrobe gap (design D4).
///
/// Surfaced on a gap [`Uncertainty`] so the reviewer can pick a candidate — or
/// leave the scene without an outfit. Deliberately limited to what the preview
/// itself can derive: a continuation of the figure's most recent outfit, or a
/// context look naming the scene's own location. Never an invented option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftOutfitCandidate {
    /// Where the candidate comes from (the badge the reviewer sees).
    pub origin: DraftOutfitOrigin,
    /// Display name of the candidate look.
    pub name: String,
    /// The preview row the candidate was derived from.
    pub source_draft_ref: String,
    /// That row's document scene number, when it carries one.
    #[serde(default)]
    pub source_scene_number: Option<u32>,
    /// Confidence of the underlying decision, `0.0..=1.0`. The pure derivation
    /// reports [`super::continuity::CONTINUITY_MIN_CONFIDENCE`] as the floor; the
    /// Pass-2 runner stamps the probability the model actually reported.
    pub confidence: f32,
    /// The preview-wide identity key of the gap figure this candidate belongs
    /// to (issue #1108). `None` for a preview stored before the field existed;
    /// the client then pairs an inferred-only list the way it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_identity: Option<String>,
}

/// One outfit extracted for a character of a draft scene.
///
/// Flat by design: the LLM has no domain ids, and the write side must not
/// resolve ids from a read-model projection (CQRS boundary). `character_name`
/// is matched against the same draft scene's `characters`; `source_quote` is the
/// fragment the extraction claims to be based on, which the server verifies
/// against the supplied chunk text before the row may reach the reviewer. The
/// outfit's `pieces` ride along with it: a grounded outfit may carry garment
/// names the script never wrote (design D1).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftOutfit {
    /// Character the outfit belongs to, as written in the script.
    pub character_name: String,
    /// 0-based position of that figure in the SAME row's `characters` list
    /// (issue #1089, lever 1).
    ///
    /// The answer references its own cast list instead of repeating a name that a
    /// separately extracted list has to contain, so the two spellings cannot
    /// disagree. Optional and additive: an answer — or a stored preview — without
    /// it keeps the free-text `character_name` contract unchanged. A value that
    /// resolves WINS over `character_name` and is then folded into it, so every
    /// consumer still reads one canonical name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_ref: Option<u32>,
    /// Display name of the look (`OP-Kleidung`, `Mechaniker-Overall`).
    pub name: String,
    /// Free-form notes in the script's own wording — the full description the
    /// wardrobe department needs beyond the name.
    #[serde(default)]
    pub notes: Option<String>,
    /// Quoted fragment of the chunk this outfit was extracted from.
    pub source_quote: String,
    /// Whether the block named the look explicitly (see [`DraftOutfitOrigin`]).
    #[serde(default)]
    pub origin: DraftOutfitOrigin,
    /// Pass-2 provenance — `Some` for `continued_from_scene` and
    /// `inferred_from_context` rows, `None` for a Pass-1 look (no decision stands
    /// behind it). Additive on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<DraftOutfitProvenance>,
    /// The constituent garments, `0..n`. Empty is a valid answer: the outfit is
    /// then applied as a look without pieces.
    #[serde(default)]
    pub pieces: Vec<DraftPiece>,
}

/// One figure a draft row names, with its extracted role type (issue #677).
///
/// The category is **grounded**: `MainCast` only when the document truly does
/// not say otherwise (the prompt classifies from the cast-section headings —
/// "Darsteller" / "Gastrollen" / "Statisten" / "Komparseren" — and inline
/// notes). A classification the model is unsure about surfaces as an
/// `Uncertainty` instead of silently shipping a wrong category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftCharacter {
    /// The name **verbatim** from the script (the same contract as the
    /// pre-#677 plain string entries).
    ///
    /// It must be able to identify a figure (issue #1080): the pipeline drops a
    /// value that names no figure and reports it as a dropped row instead of
    /// creating a `Character` from it, so punctuation debris (`:`), the answer's
    /// own JSON syntax (`}]}],`) and the extraction's field vocabulary
    /// (`draft_ref`) never reach the cast list. A prompt change may not relax
    /// that: the guard (`names_a_figure`) is enforced in the pipeline, where it
    /// is testable.
    pub name: String,
    /// `serde(default)` so a preview (or a model response) without the field
    /// keeps the grounded default — old stored previews load unchanged.
    #[serde(default)]
    pub category: CharacterCategory,
}

impl From<&str> for DraftCharacter {
    /// The wire-compatibility construction: a plain name string becomes a
    /// figure with the grounded default category (exactly what the
    /// untagged deserializer does for pre-#677 stored previews).
    fn from(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            category: CharacterCategory::default(),
        }
    }
}

/// Backward-compatible shape for the draft row's `characters` list: plain
/// name strings (pre-#677 stored previews and model responses) and the typed
/// [`DraftCharacter`] objects both deserialize.
#[derive(Deserialize)]
#[serde(untagged)]
enum DraftCharacterRepr {
    Named(String),
    Typed(DraftCharacter),
}

/// `serde(deserialize_with)` for [`DraftScene::characters`] (issue #677).
fn deserialize_draft_characters<'de, D>(deserializer: D) -> Result<Vec<DraftCharacter>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let reprs = Vec::<DraftCharacterRepr>::deserialize(deserializer)?;
    Ok(reprs
        .into_iter()
        .map(|repr| match repr {
            DraftCharacterRepr::Named(name) => DraftCharacter {
                name,
                category: CharacterCategory::default(),
            },
            DraftCharacterRepr::Typed(character) => character,
        })
        .collect())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftScene {
    pub draft_ref: String,
    pub scene_number: Option<u32>,
    pub location: Option<String>,
    pub mood: Option<String>,
    pub summary: Option<String>,
    pub script_day: Option<String>,
    /// The figures this row names, each with its extracted role type (issue
    /// #677). Backward compatible on the wire: a preview stored before the
    /// category existed carries plain name strings, which deserialize to the
    /// grounded `MainCast` default via [`deserialize_draft_characters`].
    #[serde(default, deserialize_with = "deserialize_draft_characters")]
    pub characters: Vec<DraftCharacter>,
    /// Outfits worn by this scene's characters (OpenSpec change
    /// `ai-import-outfit-and-pieces`). Additive on the wire with a default so
    /// previews stored before this field existed still load; a preview written
    /// by this version loses the field when read by an older binary (breaking,
    /// see the change proposal). The former `costumes` field is gone: its flat
    /// `description` cannot express the outfit/piece split.
    #[serde(default)]
    pub outfits: Vec<DraftOutfit>,
    /// The episode this row belongs to (issue #581). Additive on the wire with
    /// a default so previews stored before this field existed still load;
    /// `None` applies the row to the explicitly picked target episode.
    #[serde(default)]
    pub episode: Option<DraftEpisode>,
    /// The shooting day this row was extracted for (issue #706). Additive on
    /// the wire with a default so previews stored before this field existed
    /// still load; `None` leaves the row unscheduled. The deterministic day
    /// scan is authoritative; the model's verbatim `script_day` normalizes
    /// into this field only when the scan found no marker for the chunk.
    #[serde(default)]
    pub shooting_day: Option<DraftShootingDay>,
    /// Hybrid quality score of the extracted scene (issue #722),
    /// `0.0..=1.0` — calibrated Decision Model probabilities blended with
    /// deterministic grounding signals. `None` when no decision model is
    /// configured or the best-effort scoring pass failed (honest
    /// degradation, never a fabricated value). Additive on the wire.
    #[serde(default)]
    pub scene_score: Option<f32>,
    /// Hybrid quality score of the TL;DR `summary` (issue #722). `Some(0.0)`
    /// when `sanitize_meta_summary` had to rewrite the summary; `None` when
    /// the row has no summary (outline-only block) or no scoring pass ran.
    #[serde(default)]
    pub synopsis_score: Option<f32>,
    /// Structured rubric sub-scores (issue #722) — the reward-signal
    /// foundation for the `0.5.x` automatic prompt optimization loop.
    #[serde(default)]
    pub scoring: Option<super::decision::DecisionRubric>,
}

/// A dropped outfit and why it was dropped, surfaced as an `Uncertainty` so
/// the reviewer sees a missing entry instead of silently missing data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedOutfit {
    pub reason: RejectedOutfitReason,
    pub character_name: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectedOutfitReason {
    /// `source_quote` does not occur in the chunk the model was given.
    UngroundedQuote,
    /// The outfit names a character the same scene does not list.
    UnlistedCharacter,
}

impl RejectedOutfitReason {
    /// Stable slug. `Display` is what the apply/preview narratives are built
    /// from, so a reviewer-facing note must not change shape when the variant is
    /// renamed — and a client can branch on it without parsing prose.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UngroundedQuote => "ungrounded_quote",
            Self::UnlistedCharacter => "unlisted_character",
        }
    }
}

impl std::fmt::Display for RejectedOutfitReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Fold a quoted fragment for the grounding check: case-insensitively, and with
/// every run of whitespace collapsed to a single space.
///
/// Whitespace must be folded because a screenplay wraps dialogue and action over
/// lines and a model quoting across the wrap emits one space where the document
/// has a newline. Without this a genuinely quoted fragment fails the check purely
/// because of the line break — a false rejection, and the more typeset the
/// script, the more often it fires. Word content is still compared verbatim: no
/// stemming and no Unicode folding of `ss`/`ß` or `ae`/`ä`, because past this
/// point the check stops proving the text actually said it.
fn grounded_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Normalise a character name into the identity key that binds an outfit to its
/// figure and deduplicates one figure across the scenes of a single preview.
///
/// Only case and whitespace are folded away. Models write the same figure as
/// `BEN`, `Ben` and ` ben ` inside one run (observed live), and a trailing space
/// must not turn a figure's outfit into an orphan. Nothing else is normalised:
/// `Anna Maria` and `Ann Maria` stay distinct on purpose, because folding more
/// would be the fuzzy matching the apply spec forbids.
pub fn character_identity(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_space = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Name tokens of a scene cue or cast entry, with trailing parentheticals and
/// punctuation removed (`"Dr. Leyla Sherbaz (8, OT)"` → `["dr", "leyla",
/// "sherbaz"]`). Deliberately conservative: every token must be at least two
/// characters, so a bare initial can never identify a figure.
fn name_without_parenthetical(name: &str) -> &str {
    name.rfind('(')
        .filter(|_| name.trim_end().ends_with(')'))
        .map_or(name, |open| name[..open].trim_end())
}

fn identity_tokens(name: &str) -> Vec<String> {
    let base = name_without_parenthetical(name);
    base.split_whitespace()
        .map(|token| {
            token
                .trim_matches(|character: char| !character.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|token| token.chars().count() >= 2)
        .collect()
}

/// The alphanumeric runs of `name`, with case preserved (issue #1080).
///
/// Deliberately NOT [`identity_tokens`]: that helper folds case away and drops
/// one-letter tokens, because it feeds the FUZZY cast-directory lookup
/// ([`cast_directory_matches`]) and [`is_generic_role`], where a one-letter token
/// would match half the cast. The question [`names_a_figure`] asks is weaker —
/// can this value name anybody at all — so a one-letter role (`M`, `K`) IS an
/// identity, and the case is evidence in its own right
/// ([`is_extraction_vocabulary`]).
fn alphanumeric_runs(name: &str) -> Vec<&str> {
    let mut runs = Vec::new();
    let mut start = None;
    for (index, character) in name.char_indices() {
        match (character.is_alphanumeric(), start) {
            (true, None) => start = Some(index),
            (false, Some(begin)) => {
                runs.push(&name[begin..index]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(begin) = start {
        runs.push(&name[begin..]);
    }
    runs
}

/// The answer's own structural delimiters, which a document never prints around
/// a figure's name (issue #1080).
///
/// A screenplay names a figure with letters, digits and at most the punctuation
/// of a printed name (`Dr.`, `Anna-Katharina`, `O'Brien`, `Müller, Hans`,
/// `ANNA:`), so a brace, a bracket or an angle bracket in the value means the
/// model wrote a fragment of its own answer rather than a name — measured live on
/// `292.pdf`: `}]}],`, `:{`, ` }` and `>LEYLA SHERBAZ`. Three characters are
/// deliberately NOT in this set: the comma and the colon, because a cast list
/// prints `Müller, Hans` and a cue prints `ANNA:`, and the quote, because a model
/// echoing a value can wrap a REAL name in one (`"LEYLA"`) — and losing that
/// figure is worse than keeping its quotes, since a quoted fragment still fails
/// on a brace or on its missing identity token.
const JSON_DEBRIS: &[char] = &['{', '}', '[', ']', '<', '>'];

/// The extraction's own vocabulary — the field names of the answer schema the
/// extraction prompt asks for, and the placeholder-shaped words it describes
/// them with (issue #1080).
///
/// A lowercase word from this list is never a figure's name: it is the server's
/// own field vocabulary arriving in the `name` slot of an answer (`draft_ref`,
/// `category_name` were measured live on the same document, one run apart). The
/// list is matched CASE-SENSITIVELY on purpose — see
/// [`is_extraction_vocabulary`] for why `kind` is vocabulary while the German
/// child role `KIND` is a figure.
const EXTRACTION_VOCABULARY: &[&str] = &[
    "category",
    "character",
    "characters",
    "description",
    "draft",
    "episode",
    "field",
    "json",
    "kind",
    "location",
    "mood",
    "name",
    "note",
    "notes",
    "null",
    "number",
    "origin",
    "outfit",
    "outfits",
    "piece",
    "pieces",
    "provenance",
    "quote",
    "ref",
    "scene",
    "score",
    "script",
    "shooting",
    "summary",
    "title",
    "uncertainties",
    "uncertainty",
    "value",
];

/// Whether `word` is one of the extraction's own field names rather than a word
/// of a printed name (issue #1080).
fn is_extraction_vocabulary(word: &str) -> bool {
    // A figure's name carries a capital letter: a cast list prints a role as
    // `LEYLA`, `Ben` or `KIND 1`, while the answer's own field names are
    // lowercase (`kind`, `draft`, `ref`). That capital is the whole difference,
    // and it is what keeps the German child role `KIND` — a real figure — out of
    // the rejection while the schema's `kind` stays in it. Getting this wrong is
    // a silent loss of a cast member, the direction the predicate must never
    // err in (CodeRabbit finding r4888650348).
    word.chars().all(|character| !character.is_uppercase()) && EXTRACTION_VOCABULARY.contains(&word)
}

/// Whether `name` can identify a figure at all (issue #1080).
///
/// [`DraftCharacter::name`] is documented as the script's verbatim wording, but
/// a malformed model answer writes its own debris into the field: punctuation
/// that identifies nobody (`.`), a truncated JSON fragment (`}]}],`), or the
/// extraction's field vocabulary (`draft_ref`). A live run of `292.pdf` put nine
/// such values into the season's cast list, where each took part in the
/// completeness verdict like a real figure.
///
/// The predicate is three-fold and deliberately conservative — a false negative
/// is one junk cast row, a false positive silently loses a real figure:
///
/// 1. no [`JSON_DEBRIS`] character (a printed name never carries one);
/// 2. no underscore (a printed name never carries one, so every snake_case value
///    is a field of the answer schema — `draft_ref`, `category_name` — or a
///    placeholder the prompt used, `name_placeholder`, both measured live);
/// 3. at least one alphanumeric run of ANY length that is not the answer's own
///    lowercase vocabulary. Any length, because `M` and `K` are roles a script
///    prints and the weaker question here — does this name anybody — must not
///    inherit the two-character rule of [`identity_tokens`], which keeps the
///    fuzzy cast-directory lookup conservative and has nothing to say about
///    validity (CodeRabbit finding r4888650356).
///
/// `>LEYLA SHERBAZ` fails (1) on the JSON delimiter it carries; `LEYLA SHERBAZ`
/// answers `true`, so dropping the fragment never takes the real name with it.
/// `:` and `.` carry no run at all and fail (3).
#[must_use]
pub fn names_a_figure(name: &str) -> bool {
    if name.contains('_') {
        return false;
    }
    if name
        .chars()
        .any(|character| JSON_DEBRIS.contains(&character))
    {
        return false;
    }
    alphanumeric_runs(name)
        .into_iter()
        .any(|run| !is_extraction_vocabulary(run))
}

/// Keep only the draft characters of `scene` that can identify a figure and
/// return the dropped values so the caller can report them (issue #1080).
///
/// Server-side on purpose, exactly like [`verify_draft_outfits`]: the prompt asks
/// the model for a verbatim name, but a prompt is an instruction, not a
/// guarantee. The drop is per CHARACTER, never per row — a scene that names
/// `LEYLA SHERBAZ` and `:` keeps the figure, its category and its looks and
/// loses only the fragment. An outfit of a dropped value is dropped by
/// [`verify_draft_outfits`] afterwards, because its figure is no longer listed.
pub fn verify_draft_characters(scene: &mut DraftScene) -> Vec<String> {
    let mut dropped = Vec::new();
    scene.characters.retain(|character| {
        if names_a_figure(&character.name) {
            return true;
        }
        dropped.push(character.name.clone());
        false
    });
    dropped
}

/// The figure name a script line states as a cast entry or a dialogue cue, when
/// the WHOLE line is that name — never a prose line that merely mentions one or
/// a dialogue line such as `Heiko?!`, and never wrapped dialogue after a cue
/// (CodeRabbit review, PR #1109). Returns the name and whether the line is an
/// explicit speaker cue (`ANNA:` / `ANNA: Bleib hier.`).
fn cast_line_candidate(line: &str) -> Option<(&str, bool)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A speaker cue may carry dialogue on the same line: `ANNA: Bleib hier.`
    let speaker_cue = trimmed.contains(':');
    let cue = trimmed
        .split_once(':')
        .map_or(trimmed, |(cue, _)| cue)
        .trim();
    // A numbered cast entry (`12 MATTEO MOREAU (NUR STIMME)`) drops its ordinal.
    let cue = cue
        .split_once(char::is_whitespace)
        .map_or(cue, |(first, rest)| {
            let digits = first.trim_end_matches(['.', ')']);
            if !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit()) {
                rest.trim_start()
            } else {
                cue
            }
        });
    let candidate = name_without_parenthetical(cue).trim();
    let is_dialogue = candidate.chars().any(|character| {
        matches!(
            character,
            '?' | '!' | ';' | '"' | '\u{201e}' | '\u{201c}' | '\u{201d}' | '\u{2026}'
        )
    }) || candidate.ends_with('.');
    candidate
        .chars()
        .any(char::is_alphabetic)
        .then_some((candidate, speaker_cue))
        .filter(|(candidate, _)| !is_dialogue && !candidate.is_empty())
}

/// Whether a standalone (non-cue) line states the complete declared name, not a
/// fragment that the unique-token lookup would fuzzy-match (`Heiko`). Honorific
/// prefixes are ignored so `MATTEO MOREAU` still matches `Dr. Matteo Moreau`.
fn same_declared_name(candidate: &str, entry: &CastDirectoryEntry) -> bool {
    fn name_tokens(name: &str) -> Vec<String> {
        identity_tokens(name)
            .into_iter()
            .filter(|token| !matches!(token.as_str(), "dr" | "prof" | "med" | "dipl" | "ing"))
            .collect()
    }
    let candidate_tokens = name_tokens(candidate);
    let entry_tokens = name_tokens(&entry.canonical_name);
    !candidate_tokens.is_empty()
        && candidate_tokens.len() == entry_tokens.len()
        && candidate_tokens
            .iter()
            .all(|token| entry_tokens.contains(token))
}

/// Recover a figure the cast sheet declares and the scene block NAMES, when the
/// extraction omitted it from the row's `characters` (issue #1107).
///
/// The cast directory is authoritative for a declared figure (issue #961), but
/// it was only consulted for the figures the model remembered to return: a
/// `KOMPARSEN` name that appeared solely on a scene's cast-list line was lost
/// whenever the model left it out of the JSON, so the season read model never
/// received it (measured on `293.pdf` / `Drehbuch_1.pdf`). The guard restores
/// only names the block actually states on its own line (a cast entry or cue),
/// so it never invents a figure from prose or promotes an unlisted word; the
/// regular category ladder then classifies the recovered entry.
///
/// Idempotent: a figure already in the row (under any spelling the directory
/// matches) is not added twice. Returns the canonical names added.
pub fn recover_declared_cast(
    scene: &mut DraftScene,
    scene_text: &str,
    directory: &CastDirectory,
) -> Vec<String> {
    if directory.is_empty() {
        return Vec::new();
    }
    let mut mentioned: Vec<&CastDirectoryEntry> = Vec::new();
    // After an explicit cue ending in `:`, lines indented deeper belong to its
    // wrapped dialogue block and are never candidates (e.g. `ANNA:` followed by
    // an indented `Heiko`).
    let mut dialogue_cue_indent: Option<usize> = None;
    for line in scene_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            dialogue_cue_indent = None;
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if dialogue_cue_indent.is_some_and(|cue_indent| indent > cue_indent) {
            continue;
        }
        dialogue_cue_indent = None;
        let Some((candidate, speaker_cue)) = cast_line_candidate(line) else {
            continue;
        };
        if speaker_cue && trimmed.ends_with(':') {
            dialogue_cue_indent = Some(indent);
        }
        for entry in cast_directory_matches(candidate, directory) {
            if !speaker_cue && !same_declared_name(candidate, entry) {
                continue;
            }
            if !mentioned
                .iter()
                .any(|known| known.normalized_identity == entry.normalized_identity)
            {
                mentioned.push(entry);
            }
        }
    }
    let mut added = Vec::new();
    for entry in mentioned {
        // Bind an outfit that names a recovered figure under the script's cue
        // spelling (`HEIKO NEUBERT (OT)`) to the canonical recovered identity,
        // before the outfit verifier compares plain character identities. An
        // unmatched outfit keeps its name and is rejected as before.
        for outfit in &mut scene.outfits {
            let matches = cast_directory_matches(&outfit.character_name, directory);
            if !matches.is_empty()
                && matches
                    .iter()
                    .all(|matched| matched.normalized_identity == entry.normalized_identity)
            {
                outfit.character_name.clone_from(&entry.canonical_name);
            }
        }
        let already_present = scene.characters.iter().any(|character| {
            names_a_figure(&character.name)
                && cast_directory_matches(&character.name, directory)
                    .iter()
                    .any(|matched| matched.normalized_identity == entry.normalized_identity)
        });
        if already_present {
            continue;
        }
        scene.characters.push(DraftCharacter {
            name: entry.canonical_name.clone(),
            category: entry.declared_category,
        });
        added.push(entry.canonical_name.clone());
    }
    added
}

/// Honorifics and function words that never identify a figure on their own.
/// Used only by [`recover_unplaced_declared_cast`]'s prose fallback, where the
/// distinctive words of a declared cast name must ALL occur in one scene's
/// text before that scene can claim the figure.
const DECLARED_NAME_HONORIFICS: &[&str] = &["dr", "prof", "med", "dipl", "ing", "van", "von", "de"];
const DECLARED_NAME_FUNCTION_WORDS: &[&str] = &[
    "mit", "und", "der", "die", "das", "dem", "den", "des", "ein", "eine", "einer", "einem",
    "einen", "am", "an", "im", "in", "zu", "zur", "zum", "auf", "für", "bei", "aus", "vor",
];

/// Lower-case alphanumeric words of a name or of a scene's text.
fn cast_name_words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The words of a declared cast name that actually distinguish it: honorifics,
/// articles and prepositions are dropped so `Mutter mit Kind` reduces to
/// `["mutter", "kind"]` and `Dr. Kai Hoffmann` to `["kai", "hoffmann"]`.
fn distinctive_declared_name_words(name: &str) -> Vec<String> {
    cast_name_words(name_without_parenthetical(name))
        .into_iter()
        .filter(|word| word.chars().count() >= 2)
        .filter(|word| {
            !DECLARED_NAME_HONORIFICS.contains(&word.as_str())
                && !DECLARED_NAME_FUNCTION_WORDS.contains(&word.as_str())
        })
        .collect()
}

/// Recover a declared cast-directory figure that NO preview row carries, when
/// EXACTLY ONE scene's own text names every distinctive word of it (issue #1107
/// follow-up, corpus run 49402933236).
///
/// [`recover_declared_cast`] restores a figure the block prints on a cast/cue
/// line of its own. A `KOMPARSEN` role that the script only describes in an
/// action line — `292.pdf` declares `Mutter mit Kind` on page 2 and its scene 28
/// passes "eine junge Mutter mit einem kleinen, fröhlichen Mädchen" — never has
/// such a line, so when the model omits it the read model loses a figure the
/// document declares. This document-level fallback considers ONLY a directory
/// entry that is absent from EVERY row, requires at least two distinctive words
/// (so one-word generic roles like `Schwester` never match prose noise), and
/// attaches it only when exactly one scene contains ALL of those words; an
/// ambiguous or unmatched figure is left alone rather than guessed.
///
/// Returns each restored figure's row, canonical name and category conflict
/// uncertainty. Idempotent: an entry any row already resolves to is skipped.
pub fn recover_unplaced_declared_cast(
    scenes: &mut [DraftScene],
    scene_texts: &[&str],
    directory: &CastDirectory,
) -> Vec<RecoveredDeclaredCast> {
    if directory.is_empty() || scenes.is_empty() || scene_texts.len() != scenes.len() {
        return Vec::new();
    }
    let mut present: Vec<String> = Vec::new();
    for scene in scenes.iter() {
        for character in &scene.characters {
            if !names_a_figure(&character.name) {
                continue;
            }
            for entry in cast_directory_matches(&character.name, directory) {
                if !present.contains(&entry.normalized_identity) {
                    present.push(entry.normalized_identity.clone());
                }
            }
        }
    }
    let scene_words: Vec<Vec<String>> = scene_texts
        .iter()
        .map(|text| cast_name_words(text))
        .collect();
    let mut added = Vec::new();
    for entry in &directory.entries {
        if !names_a_figure(&entry.canonical_name) || present.contains(&entry.normalized_identity) {
            continue;
        }
        let words = distinctive_declared_name_words(&entry.canonical_name);
        if words.len() < 2 {
            continue;
        }
        let mut matching_scenes: Vec<usize> = Vec::new();
        for (index, words_in_scene) in scene_words.iter().enumerate() {
            if words.iter().all(|word| words_in_scene.contains(word)) {
                matching_scenes.push(index);
            }
        }
        let [index] = matching_scenes.as_slice() else {
            continue;
        };
        let (category, uncertainty) =
            resolve_character_category(&entry.canonical_name, *index, directory, &[], &[]);
        let Some(scene) = scenes.get_mut(*index) else {
            continue;
        };
        scene.characters.push(DraftCharacter {
            name: entry.canonical_name.clone(),
            category,
        });
        present.push(entry.normalized_identity.clone());
        added.push(RecoveredDeclaredCast {
            scene_index: *index,
            name: entry.canonical_name.clone(),
            uncertainty,
        });
    }
    added
}

/// One figure restored by [`recover_unplaced_declared_cast`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredDeclaredCast {
    /// Row index the figure was attached to.
    pub scene_index: usize,
    /// Canonical declared name added to that row.
    pub name: String,
    /// Category-conflict uncertainty from [`resolve_character_category`], if
    /// the directory declares the same figure under conflicting categories.
    pub uncertainty: Option<Uncertainty>,
}

fn has_background_marker(name: &str) -> bool {
    let folded = name.to_uppercase().replace(['.', '(', ')'], " ");
    folded.split_whitespace().any(|token| {
        matches!(
            token,
            "OT" | "OFF-TEXT" | "STATIST" | "STATISTIN" | "KOMPARSE" | "KOMPARSEN"
        )
    })
}

/// Deterministic cast-directory lookup (issue #961): exact normalized identity
/// first, then a unique given-name/surname token match. A token shared by two
/// entries is ambiguous and deliberately does NOT match.
pub fn cast_directory_matches<'a>(
    name: &str,
    directory: &'a CastDirectory,
) -> Vec<&'a CastDirectoryEntry> {
    // A cue's trailing `(OT)` / `(8, OT)` is not part of the figure's name —
    // the same fold the season-cast lookup below uses.
    let identity = character_identity(name_without_parenthetical(name));
    let exact: Vec<&CastDirectoryEntry> = directory
        .entries
        .iter()
        .filter(|entry| entry.normalized_identity == identity)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let tokens = identity_tokens(name);
    if tokens.is_empty() {
        return Vec::new();
    }
    directory
        .entries
        .iter()
        .filter(|entry| {
            let entry_tokens = identity_tokens(&entry.canonical_name);
            tokens.iter().all(|token| entry_tokens.contains(token))
                && tokens.iter().any(|token| {
                    directory
                        .entries
                        .iter()
                        .filter(|other| identity_tokens(&other.canonical_name).contains(token))
                        .count()
                        == 1
                })
        })
        .collect()
}

const GENERIC_ROLE_WORDS: &[&str] = &[
    "PASSANT",
    "PASSANTIN",
    "PFLEGER",
    "PFLEGERIN",
    "KOMPARSE",
    "KOMPARSEN",
    "STATIST",
    "STATISTIN",
    "EXTRA",
];

fn is_generic_role(name: &str) -> bool {
    identity_tokens(name).iter().any(|token| {
        GENERIC_ROLE_WORDS.iter().any(|role| {
            token.eq_ignore_ascii_case(role) || token.to_ascii_uppercase().starts_with(role)
        })
    })
}

/// Generic background roles with NO indented dialogue anywhere in the script
/// (ladder step 4 of issue #961). A cue followed by an indented lowercase line
/// is evidence of dialogue; an outline stub or a cast-only mention is not.
#[must_use]
pub fn zero_dialogue_generic_roles(chunks: &[SceneChunk]) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut speaking: Vec<String> = Vec::new();
    for chunk in chunks {
        let mut pending_cue: Option<String> = None;
        for line in chunk.text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            // `ANNA (30): Hallo.` is a cue with dialogue on the same line:
            // split at the FIRST colon, not at a trailing one. The length cap
            // below belongs to the cue, not to the dialogue that follows.
            let cue = trimmed
                .split_once(':')
                .map_or(trimmed, |(cue, _)| cue)
                .trim();
            let letters = cue
                .chars()
                .filter(|character| character.is_alphabetic())
                .count();
            let looks_like_cue = cue.chars().count() <= 40
                && letters >= 2
                && cue
                    .chars()
                    .filter(|character| character.is_alphabetic())
                    .all(char::is_uppercase);
            if looks_like_cue {
                let identity = character_identity(cue);
                if is_generic_role(cue) && !candidates.contains(&identity) {
                    candidates.push(identity.clone());
                }
                // `PFLEGER 2: Hallo.` speaks on the cue line itself; without
                // this the role falls through to the `Extra` default.
                let inline_dialogue = trimmed
                    .split_once(':')
                    .map_or("", |(_, dialogue)| dialogue)
                    .trim();
                if !inline_dialogue.is_empty() && !speaking.contains(&identity) {
                    speaking.push(identity.clone());
                }
                pending_cue = Some(identity);
                continue;
            }
            if (line.starts_with(' ') || line.starts_with('\t'))
                && trimmed.chars().count() > 2
                && trimmed.chars().any(char::is_lowercase)
                && let Some(identity) = pending_cue.as_ref()
                && !speaking.contains(identity)
            {
                speaking.push(identity.clone());
            }
        }
    }
    candidates
        .into_iter()
        .filter(|identity| !speaking.contains(identity))
        .collect()
}

/// The deterministic role-precedence ladder of issue #961 (ADR-041 `D5`).
///
/// 1. an explicit `CastDirectory` match wins unconditionally — even when the
///    cast line carried `(OT)`: a silent episodic lead is `guest`, a named
///    `KOMPARSE` is `extra` without any inline marker;
/// 2. an existing season `Character` read-model entry;
/// 3. an inline background marker (`(OT)`, `(O.T.)`, `Off-Text`, `Statist`,
///    `Komparse`) — strictly `extra`, never a promotion to `guest`;
/// 4. a numbered/generic role with zero dialogue across the whole script;
/// 5. the grounded `main_cast` default.
///
/// Only a genuine conflict between two `CastDirectory` categories produces an
/// uncertainty, and exactly one — zero LLM hedging, zero `(OT)` false positives.
#[must_use]
pub fn resolve_character_category(
    name: &str,
    scene_index: usize,
    directory: &CastDirectory,
    existing_season_cast: &[ExistingSeasonCharacter],
    zero_dialogue_roles: &[String],
) -> (CharacterCategory, Option<Uncertainty>) {
    let matches = cast_directory_matches(name, directory);
    if let Some(first) = matches.first() {
        let conflicting = matches
            .iter()
            .any(|entry| entry.declared_category != first.declared_category);
        let uncertainty = conflicting.then(|| Uncertainty {
            scene_index,
            field: UNCERTAINTY_FIELD_CHARACTERS.to_owned(),
            note: format!(
                "{}: the cast directory declares conflicting categories {}",
                character_identity(name),
                matches
                    .iter()
                    .map(|entry| entry.declared_category.as_str())
                    .collect::<Vec<_>>()
                    .join(" vs ")
            ),
            suggested_value: Some(first.declared_category.as_str().to_owned()),
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
        return (first.declared_category, uncertainty);
    }

    // An inline `(OT)` attached to a scene cue is not part of the figure's
    // identity when matching the season read model (issue #961).
    let identity = character_identity(name_without_parenthetical(name));
    if let Some(known) = existing_season_cast.iter().find(|character| {
        character_identity(name_without_parenthetical(&character.name)) == identity
    }) {
        return (known.category, None);
    }
    if has_background_marker(name) {
        return (CharacterCategory::Extra, None);
    }
    if zero_dialogue_roles.contains(&identity) {
        return (CharacterCategory::Extra, None);
    }
    (CharacterCategory::MainCast, None)
}

/// Prefix of the mapping `draft_ref` that holds a figure shared by several draft
/// rows.
///
/// A `Character` is a **season** concept, not a scene concept: one script names
/// the same figures in dozens of scenes (measured live: 268 character mentions
/// over 131 scenes). Keying the idempotency row by the scene row that mentioned
/// the name would therefore create one aggregate per mention and destroy exactly
/// the continuity this application exists to manage, so the figure's row is keyed
/// by its normalised name under this prefix instead.
///
/// The prefix keeps the two key spaces disjoint by construction: a scene
/// reference produced by [`stable_draft_ref`] always begins with the scene
/// ordinal, never with `@`.
pub const CHARACTER_REF_PREFIX: &str = "@character/";

/// The mapping reference for the figure identified by `identity`.
pub fn character_mapping_ref(identity: &str) -> String {
    format!("{CHARACTER_REF_PREFIX}{identity}")
}

/// Bind every outfit to the cast entry its [`DraftOutfit::character_ref`] names
/// (issue #1089, lever 1), returning how many outfits were bound.
///
/// This is the join the lever exists for: the extraction no longer has to spell a
/// name that a SEPARATELY extracted cast list must contain, it points at its own
/// entry, and the server resolves the pointer. A resolving ref wins over a
/// disagreeing `character_name` — a self-reference is the stronger statement, and
/// letting the name override it would preserve exactly the defect lever (1)
/// removes.
///
/// An out-of-range ref is IGNORED, never a rejection: an answer may number a list
/// it then does not fully emit, and the free-text name is still the grounded
/// fallback the existing checks apply. Nothing is invented either way — a ref that
/// does not resolve leaves the outfit exactly as the model wrote it.
///
/// Idempotent: a bound outfit's ref is cleared, so a second call is a no-op. That
/// is what lets the worker call this BEFORE the #1080 cast guard (the indices are
/// the model's own list, and that guard drops entries, so resolving afterwards
/// would bind to the WRONG figure) while [`verify_draft_outfits_against`] calls it
/// again for callers that never did — the probe, for instance.
pub fn resolve_outfit_character_refs(scene: &mut DraftScene) -> u32 {
    if scene
        .outfits
        .iter()
        .all(|outfit| outfit.character_ref.is_none())
    {
        return 0;
    }
    // Borrow the names once: the loop below holds `outfits` mutably.
    let names: Vec<String> = scene
        .characters
        .iter()
        .map(|character| character.name.clone())
        .collect();
    let mut bound = 0u32;
    for outfit in &mut scene.outfits {
        let Some(index) = outfit.character_ref.take() else {
            continue;
        };
        let Some(name) = usize::try_from(index)
            .ok()
            .and_then(|index| names.get(index))
        else {
            continue;
        };
        outfit.character_name.clone_from(name);
        bound = bound.saturating_add(1);
    }
    bound
}

/// Keep only outfits that are (a) traceable to the supplied chunk text and
/// (b) attributable to a character of this scene; return the rejects so the
/// caller can record them as uncertainties.
///
/// Both checks are server-side on purpose: the prompt forbids invention, but a
/// prompt is an instruction, not a guarantee. Grounding runs at the **outfit**
/// level (design D1): screenplays name a look by shorthand (`"in OP"`) and never
/// enumerate its garments, so grounding each individual piece would reject every
/// genuinely derived garment. A rejected outfit takes its pieces with it — they
/// exist only as part of that look.
pub fn verify_draft_outfits(scene: &mut DraftScene, chunk_text: &str) -> Vec<RejectedOutfit> {
    verify_draft_outfits_against(scene, &[chunk_text])
}

/// Kerning-aware variant (issue #961): a model that saw the normalized prompt
/// view may quote `"Mik k o"` as `"Mikko"` (or the other way round), so a
/// verbatim `source_quote` is accepted against EITHER view. The check stays
/// grounded — a quote absent from both is still rejected.
#[must_use]
pub fn verify_draft_outfits_with_normalized(
    scene: &mut DraftScene,
    raw_text: &str,
    normalized_text: &str,
) -> Vec<RejectedOutfit> {
    if raw_text == normalized_text {
        verify_draft_outfits(scene, raw_text)
    } else {
        verify_draft_outfits_against(scene, &[raw_text, normalized_text])
    }
}

fn verify_draft_outfits_against(scene: &mut DraftScene, texts: &[&str]) -> Vec<RejectedOutfit> {
    // Issue #1089 (lever 1): a self-referencing answer is bound to the cast entry
    // it names BEFORE the free-text identity below is matched, so what the check
    // sees is the canonical figure and not the model's spelling. A no-op when no
    // outfit carries a ref, which is every answer written before the field
    // existed.
    resolve_outfit_character_refs(scene);
    let mut rejected = Vec::new();
    let characters: Vec<String> = scene
        .characters
        .iter()
        .map(|c| character_identity(&c.name))
        .collect();
    let haystacks: Vec<String> = texts.iter().map(|text| grounded_text(text)).collect();

    let mut kept: Vec<DraftOutfit> = Vec::with_capacity(scene.outfits.len());
    for outfit in std::mem::take(&mut scene.outfits) {
        let quote = grounded_text(&outfit.source_quote);
        if quote.is_empty() || !haystacks.iter().any(|haystack| haystack.contains(&quote)) {
            rejected.push(RejectedOutfit {
                reason: RejectedOutfitReason::UngroundedQuote,
                character_name: outfit.character_name,
                name: outfit.name,
            });
            continue;
        }
        let name = character_identity(&outfit.character_name);
        if !characters.iter().any(|known| known == &name) {
            rejected.push(RejectedOutfit {
                reason: RejectedOutfitReason::UnlistedCharacter,
                character_name: outfit.character_name,
                name: outfit.name,
            });
            continue;
        }
        kept.push(outfit);
    }
    scene.outfits = kept;
    rejected
}

/// Conservative markers of a META-summary (issue #668): prose that describes
/// a block's *shape or emptiness* instead of its content. Matched
/// case-insensitively against the whitespace-folded summary.
const META_SUMMARY_MARKERS: &[&str] = &[
    // The six textual variants observed live (issue #668 test session,
    // mistral-large-3 via eurouter, 45 of 95 scenes) all descend from this
    // shape: "Outline-style block with heading and day marker only. No
    // characters, costumes, or props described."
    "outline-style block",
    "outline style block",
    "outline-style-block",
    "heading and day marker only",
    "no characters, costumes, or props",
    "no characters, costumes or props",
    "nothing happens in this",
    "this block contains no",
    // German variants of the same meta-sentence (the extraction prompt's
    // other language) — conservative, content-describing phrasings only.
    "keine charaktere, kostüme",
    "keine figuren, kostüme",
    "nichts passiert in dieser szene",
    "nichts passiert in diesem block",
    "kein inhalt",
    "keine handlung",
    "nur eine überschrift",
    "nur eine zwischenüberschrift",
];

/// Whether `summary` is a meta-description of the block's shape/emptiness
/// rather than scene content (issue #668).
///
/// Deliberately conservative: only the closed marker list above matches —
/// a leading-phrase heuristic ("This block …") was evaluated and rejected:
/// "This block party turns chaotic…" is a legitimate summary a false
/// positive would destroy. The cost of a missed meta-sentence is one ugly
/// list row; the cost of a false positive is a destroyed scene summary.
#[must_use]
pub fn is_meta_summary(summary: &str) -> bool {
    let folded = grounded_text(summary).to_lowercase();
    !folded.is_empty()
        && META_SUMMARY_MARKERS
            .iter()
            .any(|marker| contains_marker_word(&folded, marker))
}

/// Boundary-aware marker match (CodeRabbit review, issue #668): a marker
/// must end at a non-alphabetic boundary so a SUBSTRING of real content
/// can never trigger it — "keine handlung" must not match inside
/// "keine Handlungsmöglichkeit und flieht", which describes what the
/// scene's figure does, not the block's emptiness.
fn contains_marker_word(haystack: &str, marker: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = haystack[from..].find(marker) {
        let end = from + rel + marker.len();
        let boundary = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphabetic());
        if boundary {
            return true;
        }
        from = end;
    }
    false
}

/// Deterministic post-extraction guard (issue #668): the hardened prompt
/// (issue #607) bans meta-summaries, but a prompt is an instruction, not a
/// guarantee — the test session's model ignored the ban in 45 of 95 scenes
/// and the garbage flowed through preview → apply → projection → app.
///
/// This is the #607 intent enforced mechanically, independent of model
/// compliance: a summary that describes the block's shape/emptiness instead
/// of scene content is set to `null` before the preview is stored. Returns
/// whether a rewrite happened so the caller can log/count it (prompt/model
/// regression observability).
pub fn sanitize_meta_summary(scene: &mut DraftScene) -> bool {
    match scene.summary.as_deref() {
        Some(summary) if is_meta_summary(summary) => {
            scene.summary = None;
            true
        }
        _ => false,
    }
}

/// The `Uncertainty.field` a missing TL;DR is reported under (issue #1081).
///
/// The reviewer reads this string verbatim and the acknowledgement is keyed on
/// `(scene_index, field)`, so it must match the name the extraction already uses
/// for the concept elsewhere — [`CompletenessField::Synopsis`] is the post-apply
/// half of the same fact (`"summary"` is the extraction-side name of it).
pub const UNCERTAINTY_FIELD_SUMMARY: &str = "summary";

/// The action-word count at which a chunk is expected to yield a TL;DR
/// (issue #1081).
///
/// Measured on the Golden Corpus (5 scripts, 209 scene chunks, 2026-12), with the
/// cast and cut-reference lines excluded (see [`block_body_states_prose`]): the
/// documents' cross-cut stubs — a block whose entire body is the day marker, the
/// cast list and a `Wechselschnitt mit Bild <n>` reference — state at most **13**
/// alphabetic words, and the SHORTEST block with real action prose states **40**.
/// Nothing in the corpus falls in between. This threshold sits inside that
/// measured gap, so it never expects a summary from a stub and never excuses one
/// from a prose block. Re-measure before moving it; the number is a corpus
/// measurement, not a judgement.
pub const SUMMARY_PROSE_MIN_WORDS: usize = 24;

/// Whether a chunk body states prose a TL;DR can summarise (issue #1081).
///
/// Counts alphabetic whitespace-split tokens, but **skips the lines a cross-cut
/// stub is made of**: a numbered cast-list entry (`1. JULIA BERGER`, short by
/// construction) and a cut reference (`Im Wechselschnitt mit Szene 34`, a bare
/// `Bild 15`). A long cast list is not action — a block naming thirty figures and
/// stating no prose at all would otherwise pass the threshold, buy a repair it can
/// never satisfy and then report a gap that is not one.
///
/// Everything else counts, day markers and dialogue markers included, because
/// that is the count [`SUMMARY_PROSE_MIN_WORDS`] was calibrated against.
#[must_use]
pub fn block_body_states_prose(body: &str) -> bool {
    let mut words = 0usize;
    for line in body.lines() {
        if is_cast_or_reference_line(line) {
            continue;
        }
        words = words.saturating_add(
            line.split_whitespace()
                .filter(|word| word.chars().any(char::is_alphabetic))
                .count(),
        );
    }
    words >= SUMMARY_PROSE_MIN_WORDS
}

/// The words a bare cut or picture reference is made of.
const REFERENCE_WORDS: &[&str] = &["im", "wechselschnitt", "mit", "szene", "bild", "foto"];

/// Whether one line of a script chunk is a marker, a cast-list entry or a cut
/// reference — never action.
///
/// The three shapes come from the corpus' stubs, which sit in their own block
/// between two scenes (`Tag 1` / `1. JULIA BERGER` … / `Im Wechselschnitt mit
/// Szene 3` / `***`):
///
/// - a day marker (`Tag 1`);
/// - a cut or picture reference: EVERY alphabetic word belongs to
///   [`REFERENCE_WORDS`] and the line states a number (`Im Wechselschnitt mit
///   Szene 34`, `Bild 15`). Matching the whole form, never the word, is what keeps
///   an action sentence countable when it merely mentions a cut or a photo — a body
///   opening with `Foto und Brief liegen auf dem Tisch, als Julia …` is action
///   (review round 5);
/// - a numbered cast entry — at most five words (`12 MATTEO MOREAU (NUR STIMME)`)
///   and no colon, because a colon marks a speaker cue: `1. JULIA: Bleib bitte
///   hier.` is short numbered DIALOGUE and keeps counting.
fn is_cast_or_reference_line(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some(first) = words.first() else {
        // A blank line states nothing either way.
        return false;
    };
    let alphabetic: Vec<String> = words
        .iter()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphabetic())
                .to_lowercase()
        })
        .filter(|word| !word.is_empty())
        .collect();
    let has_digit = line.chars().any(|c| c.is_ascii_digit());
    if alphabetic == ["tag"] && has_digit {
        return true;
    }
    if !alphabetic.is_empty()
        && has_digit
        && alphabetic
            .iter()
            .all(|word| REFERENCE_WORDS.contains(&word.as_str()))
    {
        return true;
    }
    let ordinal = first.trim_end_matches(['.', ')']);
    // The ordinal's own period is part of the number, not a sentence terminator.
    let rest = line.trim_start().strip_prefix(first).unwrap_or_default();
    !ordinal.is_empty()
        && ordinal.chars().all(|c| c.is_ascii_digit())
        && words.len() <= 5
        // A cast entry is a NAME, so it carries neither a speaker cue nor a
        // sentence: `2 Männer betreten den Raum.` is short and numeric-first but
        // states a whole action sentence (review round 7).
        && !rest.contains(':')
        && !rest.chars().any(|c| matches!(c, '.' | '!' | '?'))
}

/// Whether a script block states ACTION at all — the gate for REPORTING a missing
/// TL;DR (issue #1081, review round 5).
///
/// Deliberately weaker than [`block_body_states_prose`], which decides whether a
/// paid re-request is worth it: a short action scene (`Ben prüft die Kostüme.`) sits
/// far below that threshold, yet its blank synopsis is a model gap the reviewer must
/// see. So the two questions have two gates — the money is spent on
/// [`SUMMARY_PROSE_MIN_WORDS`], the note is written for a single action sentence.
///
/// A cast list and a cross-cut stub answer `false` because they state no sentence:
/// no `.`/`!`/`?`, no mixed case, and only names between the markers. Measured on
/// the Golden Corpus (209 script chunks): exactly the 23 cross-cut stubs state no
/// action line, and no chunk with an action sentence falls below the prose
/// threshold — the two gates agree on every measured document.
#[must_use]
pub fn block_body_states_action(body: &str) -> bool {
    // Sentence evidence is read ACROSS lines (review round 7): a PDF column wraps
    // `Ben prüft die` / `Kostüme.`, and the full stop that makes it a sentence
    // arrives one line later. Case is deliberate evidence in neither direction — an
    // uppercase `JULIA RENNT LOS.` is a sentence too — so the only discriminator
    // left is the sentence terminator, which names, markers and references never
    // carry.
    let mut words_since_terminator = 0usize;
    for line in body.lines() {
        if is_cast_or_reference_line(line) {
            continue;
        }
        words_since_terminator = words_since_terminator.saturating_add(
            line.split_whitespace()
                .filter(|word| word.chars().any(char::is_alphabetic))
                .count(),
        );
        if line.chars().any(|c| matches!(c, '.' | '!' | '?')) && words_since_terminator >= 2 {
            return true;
        }
        if line.chars().any(|c| matches!(c, '.' | '!' | '?')) {
            words_since_terminator = 0;
        }
    }
    false
}

/// Whether a free-text field carries content a reviewer can read.
///
/// Whitespace-only is blank: the extraction writes `" "` for a synopsis it could
/// not ground, so a bare `Some` check would treat an empty card as written. This
/// is the ONE definition of "the field carries text" — [`has_summary`] and the
/// apply's `CompletenessField::Synopsis` verdict both read it instead of each
/// re-deriving it (issue #1081).
#[must_use]
pub fn carries_text(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

/// Whether `scene` carries a TL;DR a reviewer can read (issue #1081).
///
/// [`carries_text`] over [`DraftScene::summary`]: the extraction writes `" "` for a
/// synopsis it could not ground, so a `Some` check alone would treat a blank card
/// as summarised.
#[must_use]
pub fn has_summary(scene: &DraftScene) -> bool {
    carries_text(scene.summary.as_deref())
}

impl DraftScene {
    pub fn scene_details(&self) -> SceneDetails {
        SceneDetails {
            scene_number: self.scene_number,
            location: self.location.clone(),
            mood: self.mood.clone(),
            is_schedule_set: false,
            summary: self.summary.clone(),
            script_day: self.script_day.clone(),
            // The Decision-Model scores ride the same apply payload (issue
            // #834): the projector persists them on `SceneCreated`, so the
            // scene detail screen can show them without re-reading the
            // preview. `None` when no scoring pass ran or it failed.
            scene_score: self.scene_score,
            synopsis_score: self.synopsis_score,
        }
    }
}

/// Why the reviewer is shown an uncertainty.
///
/// The distinction is what the apply gate turns on. It did not exist before the
/// costume work: the gate blocked a whole preview on *any* uncertainty, which is
/// right for a field the model could not read, but would have made a single
/// rejected costume row unappliable for an entire 85-chunk import — with a paid
/// re-import as the only remedy, since a stored preview is immutable and a
/// reviewer has no way to dismiss an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UncertaintyKind {
    /// The extraction could not decide a field with certainty. Blocking: the
    /// value the row would take is genuinely unknown.
    #[default]
    FieldAmbiguity,
    /// A row the server removed — a costume whose quote is not in the supplied
    /// text, or that named a figure the scene does not list. Recorded so the
    /// reviewer sees a *missing entry* instead of concluding the script had no
    /// costuming (design D5), but the data that survived is not uncertain, so it
    /// does not gate the apply.
    DroppedRow,
}

impl UncertaintyKind {
    /// Whether an entry of this kind blocks an apply.
    #[must_use]
    pub fn blocks_apply(self) -> bool {
        matches!(self, Self::FieldAmbiguity)
    }
}

/// Not `Eq`: a gap's [`DraftOutfitCandidate`] list carries `f32` confidences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Uncertainty {
    pub scene_index: usize,
    pub field: String,
    pub note: String,
    pub suggested_value: Option<String>,
    /// `serde(default)` so a preview stored before this field existed keeps
    /// blocking exactly as it did: an absent kind is a `FieldAmbiguity`.
    #[serde(default)]
    pub kind: UncertaintyKind,
    /// Looks the script supports for this gap, in derivation order (OpenSpec
    /// change `ai-import-decision-outfit-continuity`, design D4). Empty for
    /// every uncertainty that is not a wardrobe gap, and for a gap the script
    /// offers no candidate for — an invented option is never presented.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<DraftOutfitCandidate>,
}

/// The reviewer's acknowledgement of ONE blocking uncertainty (issue #663).
///
/// Request-carried by design: a stored preview is an immutable payload blob
/// (content-addressed handle, no update path), so the resolution lives in the
/// apply request next to the other reviewer decisions (`mappings`,
/// `episode_groups`) instead of mutating the preview. Acknowledge semantics:
/// the reviewer confirms the ambiguous (or absent) value is acceptable and the
/// row applies as extracted — `Uncertainty.suggested_value` is display-only;
/// correcting a *wrong* value happens post-apply via normal scene editing.
/// Identifying pair is `(scene_index, field)` — exactly the fields the
/// extraction prompt reports an uncertainty with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UncertaintyAcknowledgement {
    /// The scene the uncertainty is attached to (`Uncertainty.scene_index`).
    pub scene_index: usize,
    /// The field the uncertainty names (`Uncertainty.field`).
    pub field: String,
}

/// Role modifier declared on a shooting-schedule `"ROLLEN"` legend entry
/// (ADR-041 `D5`/`D6`, issue #960).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleRoleModifier {
    #[default]
    None,
    Dummy,
    VoiceOnly,
    ExtraOt,
}

impl ScheduleRoleModifier {
    /// Parse a raw modifier tag from model or legend output.
    #[must_use]
    pub fn parse_tag(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dummy" => Self::Dummy,
            "voice_only" | "voiceonly" | "voice only" | "nur stimme" | "stimme" | "off" => {
                Self::VoiceOnly
            }
            "extra_ot" | "extraot" | "ot" | "o.t." | "o. t." | "off-text" | "komparse"
            | "statist" => Self::ExtraOt,
            _ => Self::None,
        }
    }
}

/// One entry from a shooting schedule's `"ROLLEN"` number legend (e.g.
/// `2 = Ben Ahlbeck`, `150 = Zoe (Dummy)` — ADR-041 `D5`/`D6`, issue #960).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScheduleLegendEntry {
    pub code: String,
    pub character_name: String,
    #[serde(default)]
    pub modifier: ScheduleRoleModifier,
}

/// One resolved cast member on a [`ShootingScheduleRow`], validated against
/// [`ShootingSchedule::cast_legend`] (ADR-041 `D6`, issue #960).
///
/// Strictly additive read-only preview metadata: schedule apply never creates,
/// renames, or reclassifies `Character` aggregates from these entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScheduleCastMember {
    pub code: String,
    pub character_name: String,
    #[serde(default)]
    pub modifier: ScheduleRoleModifier,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ShootingSchedule {
    pub block_id: Option<BlockId>,
    pub rows: Vec<ShootingScheduleRow>,
    /// Optional numeric cast legend (`"ROLLEN"`) keyed by cast code
    /// (`"2"`, `"150"`, `"1040"`). Additive on the wire (`#[serde(default)]`)
    /// so pre-`[P4]` S3 schedule previews deserialize cleanly (issue #960).
    #[serde(default)]
    pub cast_legend: std::collections::BTreeMap<String, ScheduleLegendEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ShootingScheduleRow {
    pub row_ref: String,
    pub scene_number: Option<u32>,
    /// The episode half of a dot-separated `<Episode>.<Scene>` schedule
    /// reference (`"294.10"` → `Some(294)`, plain `"10"` → `None`) — issue
    /// #721. Additive on the wire: previews stored before this field existed
    /// still deserialize.
    #[serde(default)]
    pub episode_number: Option<i32>,
    /// Trailing alphabetic shot suffix on a pick-up/insert reference
    /// (`"300.37N"` → `Some("N")`, `"294.10"` → `None` — issue #960).
    #[serde(default)]
    pub shot_suffix: Option<String>,
    pub shooting_day_label: Option<String>,
    pub date: Option<Date>,
    pub location: Option<String>,
    pub order: Option<u32>,
    /// Hybrid quality score of this row's day assignment (issue #722),
    /// aggregated per `DraftShootingDay` group on the script path. `None`
    /// without a decision model / failed pass. Additive on the wire.
    #[serde(default)]
    pub shooting_day_score: Option<f32>,
    /// Cast references on this row that matched an entry in
    /// [`ShootingSchedule::cast_legend`] (ADR-041 `D6`, issue #960). Unknown
    /// codes are dropped rather than guessed.
    #[serde(default)]
    pub cast_refs: Vec<ScheduleCastMember>,
}

/// The lossless `(episode_number, scene_number, shot_suffix)` split of one
/// schedule scene reference (issues #721, #960).
///
/// Production shooting schedules write scene references as `<Episode>.<Scene>`
/// (`"294.01"`, `"294.10"`, `"03.05"`) or `<Episode>.<Scene><Suffix>` for
/// pick-up/insert shots (`"300.37N"` → `(Some(300), Some(37), Some("N"))`).
/// The split runs on the DOT as integer components — never a float coercion,
/// which read `294.10` as decimal `294.1` and silently turned scene 10 into
/// scene 1. A plain number (`"10"`, `"12A"`) carries no episode. Non-episode
/// production unit codes (`"SB7.2"`, `"T3"`) and unparseable references yield
/// `(None, None, None)` so the row stays honestly in
/// `unmatched_schedule_rows`.
#[must_use]
pub fn parse_schedule_scene_ref(raw: &str) -> (Option<i32>, Option<u32>, Option<String>) {
    let raw = raw.trim();
    if raw.is_empty() {
        return (None, None, None);
    }
    if let Some((episode, scene_part)) = raw.split_once('.') {
        if episode.is_empty()
            || scene_part.is_empty()
            || !episode.bytes().all(|b| b.is_ascii_digit())
        {
            return (None, None, None);
        }
        let digit_len = scene_part.bytes().take_while(u8::is_ascii_digit).count();
        if digit_len == 0 {
            return (None, None, None);
        }
        let (scene_digits, suffix) = scene_part.split_at(digit_len);
        if !suffix.is_empty() && !suffix.bytes().all(|b| b.is_ascii_alphabetic()) {
            return (None, None, None);
        }
        return match (
            episode.parse::<i32>().ok(),
            scene_digits.parse::<u32>().ok(),
        ) {
            (Some(episode), Some(scene)) => {
                let shot_suffix = (!suffix.is_empty()).then(|| suffix.to_owned());
                (Some(episode), Some(scene), shot_suffix)
            }
            // An overflowing component would half-match a wrong scene —
            // the whole reference degrades to unmatched instead.
            _ => (None, None, None),
        };
    }
    let digit_len = raw.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len == 0 {
        return (None, None, None);
    }
    let (scene_digits, suffix) = raw.split_at(digit_len);
    if !suffix.is_empty() && !suffix.bytes().all(|b| b.is_ascii_alphabetic()) {
        return (None, None, None);
    }
    let Some(scene) = scene_digits.parse::<u32>().ok() else {
        return (None, None, None);
    };
    let shot_suffix = (!suffix.is_empty()).then(|| suffix.to_owned());
    (None, Some(scene), shot_suffix)
}

/// Carry-over state maintained across sequential schedule pages
/// (ADR-041 `D5`, issue #960).
///
/// Owned on the worker stack and passed by shared borrow `&ScheduleCarryOver`
/// when formatting per-page context; `cast_legend` moves directly into
/// [`ShootingSchedule::cast_legend`] at the end of the page loop with zero
/// `Arc` or map cloning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleCarryOver {
    pub active_shooting_day_label: Option<String>,
    pub active_date: Option<Date>,
    #[serde(default)]
    pub cast_legend: std::collections::BTreeMap<String, ScheduleLegendEntry>,
    /// Per-row raw cast codes recorded by [`ScheduleCarryOver::apply_page`]
    /// (row index into the cumulative `out_rows` vec → raw codes), resolved
    /// against the COMPLETE document legend by
    /// [`ScheduleCarryOver::finalize_cast_refs`] (CodeRabbit review, PR #967):
    /// a legend defined on a LATER page must still resolve rows from earlier
    /// pages, so codes are never dropped at page time. Transient extraction
    /// state — never serialized.
    #[serde(skip, default)]
    pending_cast_codes: Vec<(usize, Vec<String>)>,
}

/// One row extracted from a single schedule page before carry-over and
/// cast-legend resolution (ADR-041 `D5`, issue #960).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulePageRow {
    pub row_ref: String,
    #[serde(default)]
    pub scene_ref: Option<String>,
    #[serde(default)]
    pub shooting_day_label: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub order: Option<u32>,
    #[serde(default)]
    pub cast_codes: Vec<String>,
}

/// Structured output of one multimodal schedule-page call
/// ([`LlmClient::chat_vision_constrained`](super::ports::LlmClient::chat_vision_constrained)).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulePageExtraction {
    #[serde(default)]
    pub legend_entries: Vec<ScheduleLegendEntry>,
    #[serde(default)]
    pub rows: Vec<SchedulePageRow>,
    /// Optional trailing shooting-day banner at the bottom of the page (after
    /// the last row on this page) so the next page's leading rows inherit it.
    #[serde(default)]
    pub end_of_page_shooting_day_label: Option<String>,
    #[serde(default)]
    pub end_of_page_date: Option<String>,
}

/// Whether `text` is a `"Drehfrei"` rest-day banner (ADR-041 `D5`, issue #960).
///
/// Rest days must never emit schedule rows or create shooting days, and must
/// never overwrite [`ScheduleCarryOver::active_shooting_day_label`].
#[must_use]
pub fn is_drehfrei_banner(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.to_ascii_lowercase().contains("drehfrei")
}

/// Whether `text` is a shooting-day header banner (e.g.
/// `"1. Drehtag: Mo. 18.10.2021 - Vorstopp: 9:15"`).
///
/// A bare numbered German day banner (`"2. Drehtag"`, no colon) counts too
/// (CodeRabbit's PR #967 follow-up): a page that reports it as a standalone
/// row reference would otherwise emit an unmatched banner row and keep the
/// previous day — with its date — active for the following scenes. Ordinary
/// scene references (`"300.33"`, `"2"`, `"T3"`) never match: a banner needs
/// the word `Drehtag` (or `shooting day`) after the day number.
#[must_use]
pub fn is_shooting_day_banner(text: &str) -> bool {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("drehtag:") || lower.contains("shooting day") {
        return true;
    }
    // Bare numbered German banner: `<digits>. Drehtag` (colon optional, but
    // the PERIOD after the day number is REQUIRED — CodeRabbit's PR #967
    // round-4 follow-up: `"2 Drehtag"` must not match as a BANNER. The day
    // identity in `shooting_day_identity` accepts BOTH written shapes
    // (`2. Drehtag` / `2 Drehtag:`) as one numbered day, so the period-less
    // colon form cannot flip-flop the identity or clear a same-day date).
    let head = lower.split(':').next().unwrap_or("").trim();
    let digits: String = head.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return false;
    }
    let Some(rest) = head[digits.len()..].trim_start().strip_prefix('.') else {
        return false;
    };
    rest.trim_start().starts_with("drehtag")
}

/// Identity of a shooting day, as the banners of one document encode it
/// (CodeRabbit review, PR #967): numbered days (`"1. Drehtag"`,
/// `"7. Drehtag: Mo. 25.10.2021"`) are identified by their DAY NUMBER — the
/// same day may appear once with its date and later as a bare `"2. Drehtag"`
/// continuation row — while unnumbered days fall back to the trimmed label.
/// Comparing identities instead of raw label text keeps a continuation banner
/// from clearing the date it did not restate.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ShootingDayIdentity {
    Numbered(u32),
    Labelled(String),
}

#[must_use]
fn shooting_day_identity(normalized_label: &str) -> ShootingDayIdentity {
    // Lowercased head: the day-number detection compares against the keyword
    // case-insensitively ("Drehtag" / "drehtag").
    let head = normalized_label
        .trim()
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let digits: String = head
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if let Ok(number) = digits.parse::<u32>() {
        // A leading number only counts when it is a DAY number — the word
        // `Drehtag` follows, with the period OPTIONAL (CodeRabbit's PR #967
        // round-5 follow-up): documents write both `2. Drehtag` and
        // `2 Drehtag:`, and the two shapes must resolve to the SAME identity
        // so a period-less continuation cannot flip-flop the day and clear
        // its date. A label like "3 Sat Studio" is not a numbered day.
        let rest = head.trim()[digits.len()..]
            .trim_start()
            .strip_prefix('.')
            .unwrap_or_else(|| head.trim()[digits.len()..].trim_start())
            .trim_start();
        if rest.starts_with("drehtag") {
            return ShootingDayIdentity::Numbered(number);
        }
    }
    ShootingDayIdentity::Labelled(normalized_label.trim().to_owned())
}

/// Normalize a raw shooting-day banner by stripping trailing operational notes
/// (`" - Vorstopp: ..."` / `"Komparsen: ..."`).
#[must_use]
pub fn normalize_day_banner_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_drehfrei_banner(trimmed) {
        return None;
    }
    let without_vorstopp = trimmed
        .split(" - Vorstopp")
        .next()
        .unwrap_or(trimmed)
        .split("Komparsen:")
        .next()
        .unwrap_or(trimmed)
        .trim();
    (!without_vorstopp.is_empty()).then(|| without_vorstopp.to_owned())
}

/// Parse an ISO (`YYYY-MM-DD`) or German (`D.M.YYYY` / `DD.MM.YYYY`) schedule
/// date string into a [`jiff::civil::Date`].
#[must_use]
pub fn parse_schedule_date(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(date) = trimmed.parse::<Date>() {
        return Some(date);
    }
    parse_german_dot_date(trimmed)
}

fn parse_german_dot_date(token: &str) -> Option<Date> {
    let cleaned = token.trim_matches(|c: char| !c.is_ascii_digit());
    let mut parts = cleaned.split('.');
    let day: i8 = parts.next()?.parse().ok()?;
    let month: i8 = parts.next()?.parse().ok()?;
    let year: i16 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1900..=2200).contains(&year) {
        return None;
    }
    Date::new(year, month, day).ok()
}

/// Extract a calendar date from a shooting-day banner such as
/// `"1. Drehtag: Mo. 18.10.2021 - Vorstopp: 9:15"`.
#[must_use]
pub fn parse_date_from_day_banner(banner: &str) -> Option<Date> {
    banner.split_whitespace().find_map(parse_schedule_date)
}

/// Normalize a raw `"ROLLEN"` legend entry, extracting trailing role modifiers
/// (`(Dummy)`, `(Nur Stimme)`, `(Ot)` — including right-column-truncated
/// parentheticals such as `"(Dummy"`, `"(Nur Stimme"`, `"(Ot"`) and stripping
/// actor-name suffixes (`"Ben Ahlbeck - Philipp Danne"` → `"Ben Ahlbeck"`).
#[must_use]
pub fn normalize_schedule_legend_entry(entry: &ScheduleLegendEntry) -> Option<ScheduleLegendEntry> {
    let code = entry.code.trim().to_owned();
    if code.is_empty() {
        return None;
    }
    let (character_name, parsed_modifier) =
        parse_legend_name_and_modifier(&entry.character_name, entry.modifier);
    if character_name.is_empty() {
        return None;
    }
    Some(ScheduleLegendEntry {
        code,
        character_name,
        modifier: parsed_modifier,
    })
}

fn parse_legend_name_and_modifier(
    raw_name: &str,
    declared: ScheduleRoleModifier,
) -> (String, ScheduleRoleModifier) {
    let mut working = raw_name.trim();
    let mut modifier = declared;
    if let Some((before, inside)) = working.rsplit_once('(') {
        let tag = inside.trim_end_matches(')').trim();
        let detected = ScheduleRoleModifier::parse_tag(tag);
        if detected != ScheduleRoleModifier::None {
            if modifier == ScheduleRoleModifier::None {
                modifier = detected;
            }
            working = before.trim();
        }
    }
    if let Some((character_only, _actor)) = working.split_once(" - ") {
        let candidate = character_only.trim();
        if !candidate.is_empty() {
            working = candidate;
        }
    }
    (working.trim().to_owned(), modifier)
}

/// Resolve per-row cast code strings against `cast_legend` (ADR-041 `D6`).
///
/// Only codes present in `cast_legend` are emitted; unknown codes are dropped
/// silently so OCR/table noise never invents characters or blocks merging.
#[must_use]
pub fn resolve_schedule_cast_refs(
    raw_codes: &[String],
    cast_legend: &std::collections::BTreeMap<String, ScheduleLegendEntry>,
) -> Vec<ScheduleCastMember> {
    let mut resolved = Vec::new();
    for raw in raw_codes {
        for token in raw.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
            let code = token.trim();
            if code.is_empty() {
                continue;
            }
            let Some(entry) = cast_legend.get(code) else {
                continue;
            };
            if resolved
                .iter()
                .any(|existing: &ScheduleCastMember| existing.code == entry.code)
            {
                continue;
            }
            resolved.push(ScheduleCastMember {
                code: entry.code.clone(),
                character_name: entry.character_name.clone(),
                modifier: entry.modifier,
            });
        }
    }
    resolved
}

impl ScheduleCarryOver {
    /// Merge one page's [`SchedulePageExtraction`] into `self` and append the
    /// resolved [`ShootingScheduleRow`]s to `out_rows`.
    ///
    /// - `"ROLLEN"` legend entries normalize and insert into `self.cast_legend`.
    /// - `"Drehfrei"` rest-day banners are skipped without emitting rows or
    ///   mutating `active_shooting_day_label` / `active_date`.
    /// - Leading rows on a page without a new day banner inherit
    ///   `self.active_shooting_day_label` and `self.active_date`.
    /// - Trailing day banners at the bottom of a page update `self` after the
    ///   page's rows are processed so the next page's first rows inherit them.
    pub fn apply_page(
        &mut self,
        page: SchedulePageExtraction,
        out_rows: &mut Vec<ShootingScheduleRow>,
    ) {
        for entry in page.legend_entries {
            if let Some(normalized) = normalize_schedule_legend_entry(&entry) {
                self.cast_legend.insert(normalized.code.clone(), normalized);
            }
        }

        for raw_row in page.rows {
            let raw_ref_trimmed = raw_row.row_ref.trim();
            let raw_scene_trimmed = raw_row.scene_ref.as_deref().map_or("", str::trim);
            if is_drehfrei_banner(raw_ref_trimmed)
                || is_drehfrei_banner(raw_scene_trimmed)
                || (raw_scene_trimmed.is_empty()
                    && raw_row
                        .shooting_day_label
                        .as_deref()
                        .is_some_and(is_drehfrei_banner))
                || (raw_scene_trimmed.is_empty()
                    && raw_ref_trimmed.is_empty()
                    && raw_row.location.as_deref().is_some_and(is_drehfrei_banner))
            {
                continue;
            }

            // If the model emitted a standalone shooting-day banner row with no
            // scene reference and no location, advance the active day state
            // without emitting a phantom scene row.
            if raw_scene_trimmed.is_empty()
                && raw_row.location.as_deref().map_or("", str::trim).is_empty()
                && (is_shooting_day_banner(raw_ref_trimmed)
                    || raw_row
                        .shooting_day_label
                        .as_deref()
                        .is_some_and(is_shooting_day_banner))
            {
                let banner_source = raw_row
                    .shooting_day_label
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(raw_ref_trimmed);
                if let Some(normalized_label) = normalize_day_banner_label(banner_source) {
                    let parsed_date = raw_row
                        .date
                        .as_deref()
                        .and_then(parse_schedule_date)
                        .or_else(|| parse_date_from_day_banner(&normalized_label));
                    self.advance_shooting_day(normalized_label, parsed_date);
                }
                continue;
            }

            if let Some(label) = raw_row
                .shooting_day_label
                .as_deref()
                .and_then(normalize_day_banner_label)
            {
                let parsed_date = raw_row
                    .date
                    .as_deref()
                    .and_then(parse_schedule_date)
                    .or_else(|| parse_date_from_day_banner(&label));
                self.advance_shooting_day(label, parsed_date);
            } else if let Some(parsed_date) = raw_row.date.as_deref().and_then(parse_schedule_date)
            {
                self.active_date = Some(parsed_date);
            }

            let effective_scene_token = if raw_scene_trimmed.is_empty() {
                raw_ref_trimmed
            } else {
                raw_scene_trimmed
            };
            let (episode_number, scene_number, shot_suffix) =
                parse_schedule_scene_ref(effective_scene_token);
            let row_ref = if !raw_ref_trimmed.is_empty() {
                raw_ref_trimmed.to_owned()
            } else if !raw_scene_trimmed.is_empty() {
                raw_scene_trimmed.to_owned()
            } else {
                format!("row-{}", out_rows.len())
            };
            let date = raw_row
                .date
                .as_deref()
                .and_then(parse_schedule_date)
                .or(self.active_date);
            let location = raw_row
                .location
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            // Record the raw codes for `finalize_cast_refs`: the legend may only
            // be complete after later pages, so resolution also happens at the
            // end of the document (the page-time resolution below stays as the
            // best-effort value a caller sees before finalizing).
            self.pending_cast_codes
                .push((out_rows.len(), raw_row.cast_codes.clone()));
            let cast_refs = resolve_schedule_cast_refs(&raw_row.cast_codes, &self.cast_legend);

            out_rows.push(ShootingScheduleRow {
                row_ref,
                scene_number,
                episode_number,
                shot_suffix,
                shooting_day_label: self.active_shooting_day_label.clone(),
                date,
                location,
                order: raw_row.order,
                shooting_day_score: None,
                cast_refs,
            });
        }

        if let Some(end_label) = page
            .end_of_page_shooting_day_label
            .as_deref()
            .and_then(normalize_day_banner_label)
        {
            let parsed_date = page
                .end_of_page_date
                .as_deref()
                .and_then(parse_schedule_date)
                .or_else(|| parse_date_from_day_banner(&end_label));
            self.advance_shooting_day(end_label, parsed_date);
        }
    }

    /// The ONE shooting-day transition rule shared by all three banner paths
    /// (standalone banner row, day-labelled row, end-of-page banner — CodeRabbit
    /// review, PR #967):
    ///
    /// - a parsed date always updates `active_date`;
    /// - the SAME day continuing without a date keeps the carried date (a bare
    ///   `"1. Drehtag"` continuation row must not erase its day's date);
    /// - a DIFFERENT day starting without a date clears `active_date` — the
    ///   previous day's date must never leak into the next day's rows.
    fn advance_shooting_day(&mut self, normalized_label: String, parsed_date: Option<Date>) {
        let same_day = self
            .active_shooting_day_label
            .as_deref()
            .is_some_and(|active| {
                shooting_day_identity(active) == shooting_day_identity(&normalized_label)
            });
        match parsed_date {
            Some(date) => self.active_date = Some(date),
            None if !same_day => self.active_date = None,
            // Same day, no restated date: retain the known date.
            None => {}
        }
        self.active_shooting_day_label = Some(normalized_label);
    }

    /// Resolve every row's raw cast codes against the COMPLETE document legend
    /// (CodeRabbit review, PR #967). Must run ONCE after the last page has been
    /// applied, on the same `out_rows` vec every [`ScheduleCarryOver::apply_page`]
    /// appended to: a legend defined on a later page then also resolves the rows
    /// of earlier pages. Codes that remain unknown at that point are dropped
    /// (same rule as page-time resolution).
    pub fn finalize_cast_refs(&self, out_rows: &mut [ShootingScheduleRow]) {
        for (row_index, raw_codes) in &self.pending_cast_codes {
            let Some(row) = out_rows.get_mut(*row_index) else {
                continue;
            };
            row.cast_refs = resolve_schedule_cast_refs(raw_codes, &self.cast_legend);
        }
    }
}

/// Format compact carry-over context for one multimodal schedule-page request.
#[must_use]
pub fn render_schedule_carry_over_context(
    carry_over: &ScheduleCarryOver,
    page_number: u32,
    page_count: u32,
) -> String {
    let active_day = carry_over
        .active_shooting_day_label
        .as_deref()
        .unwrap_or("none");
    let active_date = carry_over
        .active_date
        .map_or_else(|| "none".to_owned(), |d| d.to_string());
    format!(
        "<carry-over page=\"{page_number}\" total_pages=\"{page_count}\">\n\
         active_shooting_day_label: {active_day}\n\
         active_date: {active_date}\n\
         known_cast_codes: {}\n\
         </carry-over>",
        carry_over.cast_legend.len()
    )
}

/// Deterministically extract a [`SchedulePageExtraction`] from a single
/// [`StructuredPage`]'s spatial blocks (ADR-041 `D5`/`D6`, issue #960).
///
/// Used both to populate the structured `spatial_text_hint` for multimodal VLM
/// calls and to evaluate out-of-tree Golden Corpus schedule PDFs (`Drehplan_1.pdf`)
/// deterministically.
#[must_use]
pub fn extract_schedule_page_from_structured(page: &StructuredPage) -> SchedulePageExtraction {
    // Schedule grids put REAL rows into the bottom band (an iText export's
    // page number lives in the TOP band, unlike a screenplay's running footer),
    // so only the header band is stripped here — a footer-band filter would
    // silently drop the last rows of every page (found on the `Drehplan_1.pdf`
    // corpus fixture: day-6/11 banners and scene `300.16` sit below `y=0.91`).
    let content_blocks: Vec<&super::document::DocumentBlock> = page
        .blocks
        .iter()
        .filter(|block| {
            !block.is_blank() && block.kind != BlockKind::PageHeader && !block.bbox.is_header_band()
        })
        .collect();

    let legend_entries = extract_spatial_legend_entries(&content_blocks);
    let (rows, end_of_page_shooting_day_label, end_of_page_date) =
        extract_spatial_schedule_rows(&content_blocks);

    SchedulePageExtraction {
        legend_entries,
        rows,
        end_of_page_shooting_day_label,
        end_of_page_date,
    }
}

/// Deterministically extract a complete [`ShootingSchedule`] from a
/// [`StructuredDocument`] by streaming its pages through [`ScheduleCarryOver`].
#[must_use]
pub fn extract_schedule_from_structured(document: &StructuredDocument) -> ShootingSchedule {
    let mut carry_over = ScheduleCarryOver::default();
    let mut rows = Vec::new();
    for page in &document.pages {
        let extraction = extract_schedule_page_from_structured(page);
        carry_over.apply_page(extraction, &mut rows);
    }
    // The legend is complete after the last page: resolve every row's raw cast
    // codes against the final legend (CodeRabbit review, PR #967).
    carry_over.finalize_cast_refs(&mut rows);
    ShootingSchedule {
        block_id: None,
        rows,
        cast_legend: carry_over.cast_legend,
    }
}

/// Render a reading-order spatial text hint for one [`StructuredPage`] to send
/// alongside the page PNG in [`LlmVisionPageInput::spatial_text_hint`](super::ports::LlmVisionPageInput::spatial_text_hint).
#[must_use]
pub fn render_schedule_page_spatial_hint(page: &StructuredPage) -> Option<String> {
    let mut ordered: Vec<&super::document::DocumentBlock> = page
        .blocks
        .iter()
        .filter(|block| {
            !block.is_blank() && block.kind != BlockKind::PageHeader && !block.bbox.is_header_band()
        })
        .collect();
    if ordered.is_empty() {
        return None;
    }
    ordered.sort_by_key(|block| {
        (
            (block.bbox.y0 * 1000.0).round() as i32,
            (block.bbox.x0 * 1000.0).round() as i32,
        )
    });
    let mut lines = Vec::with_capacity(ordered.len());
    for block in ordered {
        let collapsed = block
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        if !collapsed.is_empty() {
            lines.push(format!(
                "[x={:.2} y={:.2}] {collapsed}",
                block.bbox.x0, block.bbox.y0
            ));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn extract_spatial_legend_entries(
    blocks: &[&super::document::DocumentBlock],
) -> Vec<ScheduleLegendEntry> {
    let Some(rollen_block) = blocks.iter().find(|block| {
        block
            .text
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case("ROLLEN"))
    }) else {
        return Vec::new();
    };
    let rollen_y = rollen_block.bbox.y0;
    let below: Vec<&&super::document::DocumentBlock> = blocks
        .iter()
        .filter(|block| block.bbox.y0 > rollen_y)
        .collect();

    let mut entries = Vec::new();
    // 1. Pair vertical numeric-code column blocks with the adjacent character-name
    //    column block to their right (iText two-column `"ROLLEN"` layout).
    let code_blocks: Vec<&&super::document::DocumentBlock> = below
        .iter()
        .copied()
        .filter(|block| {
            let mut has_line = false;
            block.text.lines().all(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return true;
                }
                has_line = true;
                trimmed.bytes().all(|b| b.is_ascii_digit())
            }) && has_line
        })
        .collect();

    // Code and NAME blocks consumed by the pairing are excluded from the
    // inline scan (CodeRabbit's PR #967 round-7 follow-up): a name block like
    // "2 Polizisten" (character named "2 Polizisten" for code 150) would
    // otherwise re-parse as a phantom legend entry `2 = Polizisten` — a cast
    // code the legend never defined.
    let mut paired_block_ids: std::collections::HashSet<super::document::BlockAnchor> =
        std::collections::HashSet::new();
    // The NAME LINES the pairing actually consumed, keyed by their block
    // (CodeRabbit review, PR #967 round 8): a parser may merge an inline entry
    // into a name block (`Ben\n3 = Alice` beside code 150) — `zip` consumes
    // only `Ben`, so only THAT line is paired; the remaining lines still
    // belong to the inline scan. Whole-block exclusion would drop the explicit
    // `3 = Alice` entry; whole-block inclusion would re-parse a consumed name
    // like `2 Polizisten` into a phantom `2 = Polizisten` entry.
    let mut consumed_name_lines: std::collections::HashMap<
        super::document::BlockAnchor,
        std::collections::HashSet<usize>,
    > = std::collections::HashMap::new();

    for code_block in &code_blocks {
        paired_block_ids.insert(code_block.id);
        let companion = below
            .iter()
            .copied()
            .filter(|candidate| {
                candidate.bbox.x0 > code_block.bbox.x0
                    && (candidate.bbox.y0 - code_block.bbox.y0).abs() <= 0.03
                    && !code_blocks.iter().any(|cb| cb.id == candidate.id)
            })
            .min_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
        if let Some(name_block) = companion {
            let codes: Vec<&str> = code_block
                .text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect();
            let names: Vec<(usize, &str)> = name_block
                .text
                .lines()
                .enumerate()
                .filter(|(_, line)| !line.trim().is_empty())
                .map(|(index, line)| (index, line.trim()))
                .collect();
            let consumed = consumed_name_lines.entry(name_block.id).or_default();
            // Pair against the ORIGINAL line indices (CodeRabbit's PR #967
            // round-9 follow-up): a value-based lookup would mark only the
            // FIRST matching line, so repeated names (`2 Polizisten` twice)
            // would leave the second unconsumed for the inline scan.
            for (code, (line_index, raw_name)) in codes.into_iter().zip(names) {
                consumed.insert(line_index);
                if let Some(normalized) = normalize_schedule_legend_entry(&ScheduleLegendEntry {
                    code: code.to_owned(),
                    character_name: raw_name.to_owned(),
                    modifier: ScheduleRoleModifier::None,
                }) {
                    entries.push(normalized);
                }
            }
        }
    }

    // 2. Inline scan — ALWAYS, over the heading block AND the blocks below
    //    (CodeRabbit's PR #967 follow-ups): a parser may merge `ROLLEN\n2 = Ben`
    //    into ONE block (the y-position filter excludes it from `below`), and a
    //    separate inline block below (`3 = Alice`) must be found even when the
    //    two-column pairing already produced entries. The pure digit / name
    //    column blocks of a two-column layout yield NO inline entries
    //    (`parse_inline_legend_line` requires a numeric code, and a bare name
    //    is not one), and codes the pairing already recorded are skipped, so
    //    no duplicate entries arise.
    for block in std::iter::once(rollen_block).chain(below.iter().copied()) {
        if paired_block_ids.contains(&block.id) {
            continue;
        }
        let consumed = consumed_name_lines.get(&block.id);
        for (line_index, line) in block.text.lines().enumerate() {
            if consumed.is_some_and(|lines| lines.contains(&line_index)) {
                continue;
            }
            let Some(entry) = parse_inline_legend_line(line) else {
                continue;
            };
            if entries
                .iter()
                .any(|existing: &ScheduleLegendEntry| existing.code == entry.code)
            {
                continue;
            }
            entries.push(entry);
        }
    }
    entries
}

fn parse_inline_legend_line(line: &str) -> Option<ScheduleLegendEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((left, right)) = trimmed.split_once('=') {
        let code = left.trim();
        if !code.is_empty() && code.bytes().all(|b| b.is_ascii_digit()) {
            return normalize_schedule_legend_entry(&ScheduleLegendEntry {
                code: code.to_owned(),
                character_name: right.trim().to_owned(),
                modifier: ScheduleRoleModifier::None,
            });
        }
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let code = parts.next()?.trim();
    let rest = parts.next()?.trim();
    if !code.is_empty() && code.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty() {
        return normalize_schedule_legend_entry(&ScheduleLegendEntry {
            code: code.to_owned(),
            character_name: rest.to_owned(),
            modifier: ScheduleRoleModifier::None,
        });
    }
    None
}

fn extract_spatial_schedule_rows(
    blocks: &[&super::document::DocumentBlock],
) -> (Vec<SchedulePageRow>, Option<String>, Option<String>) {
    // A page can mix REAL scene rows (top) with the ROLLEN legend (bottom):
    // exclude the legend REGION (the ROLLEN heading block and everything below
    // it) instead of dropping the whole page (CodeRabbit review, PR #967). A
    // legend-only page still returns no scene rows — nothing parseable
    // remains — and the numeric legend code column can no longer masquerade as
    // scene references.
    let legend_blocks: Vec<&super::document::DocumentBlock> = blocks
        .iter()
        .copied()
        .filter(|block| {
            block
                .text
                .lines()
                .any(|line| line.trim().eq_ignore_ascii_case("ROLLEN"))
        })
        .collect();
    let blocks: Vec<&super::document::DocumentBlock> = match legend_blocks
        .iter()
        .min_by(|a, b| a.bbox.y0.total_cmp(&b.bbox.y0))
    {
        Some(rollen_block) => blocks
            .iter()
            .copied()
            .filter(|block| block.bbox.y0 < rollen_block.bbox.y0)
            .collect(),
        None => blocks.to_vec(),
    };

    // Collect shooting-day banners (excluding `"Drehfrei"` rest-day banners).
    let mut day_banners: Vec<(f32, String, Option<String>)> = Vec::new();
    for block in &blocks {
        for line in block.text.lines() {
            let trimmed = line.trim();
            if is_drehfrei_banner(trimmed) {
                continue;
            }
            if is_shooting_day_banner(trimmed)
                && let Some(label) = normalize_day_banner_label(trimmed)
            {
                let date = parse_date_from_day_banner(&label).map(|d| d.to_string());
                day_banners.push((block.bbox.y0, label, date));
            }
        }
    }
    day_banners.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Left-column scene-reference blocks (`x0` in `0.03..=0.14`).
    let mut ref_blocks: Vec<&super::document::DocumentBlock> = blocks
        .iter()
        .copied()
        .filter(|block| {
            (0.03..=0.14).contains(&block.bbox.x0)
                && !block.text.lines().any(is_shooting_day_banner)
                && !block.text.lines().any(is_drehfrei_banner)
                && block
                    .text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().next())
                    .is_some_and(looks_like_schedule_row_ref)
        })
        .collect();
    ref_blocks.sort_by(|a, b| a.bbox.y0.total_cmp(&b.bbox.y0));

    if ref_blocks.is_empty() {
        let trailing = day_banners.last().cloned();
        return (
            Vec::new(),
            trailing.as_ref().map(|(_, label, _)| label.clone()),
            trailing.and_then(|(_, _, date)| date),
        );
    }

    // Resolve center-column locations for each row (handling both 1-row blocks
    // and Poppler-merged multi-row center blocks).
    let locations = resolve_spatial_row_locations(&blocks, &ref_blocks);

    // Cast cells (right column): collected ONCE, then each cell is assigned to
    // its NEAREST eligible scene row (CodeRabbit review, PR #967). The old
    // per-row ±0.015 filter could admit one cell for TWO rows whose y
    // positions are less than 0.015 apart, duplicating both cast members onto
    // both scenes; nearest-row assignment gives every cell exactly one row.
    let cast_cells: Vec<(f32, Vec<String>)> = blocks
        .iter()
        .filter(|block| {
            (0.60..=0.82).contains(&block.bbox.x0)
                && !block.text.to_ascii_lowercase().contains("komparsen")
        })
        .map(|block| {
            let codes = block
                .text
                .split(|c: char| c == ',' || c.is_ascii_whitespace())
                .map(str::trim)
                .filter(|token| !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            (block.bbox.y0, codes)
        })
        .filter(|(_, codes)| !codes.is_empty())
        .collect();

    let mut rows = Vec::with_capacity(ref_blocks.len());
    let mut row_ys = Vec::with_capacity(ref_blocks.len());
    for (idx, ref_block) in ref_blocks.iter().enumerate() {
        let Some(first_line) = ref_block.text.lines().find(|l| !l.trim().is_empty()) else {
            continue;
        };
        let Some(scene_token) = first_line.split_whitespace().next() else {
            continue;
        };
        let row_y = ref_block.bbox.y0;
        let active_banner = day_banners
            .iter()
            .rfind(|(banner_y, _, _)| *banner_y <= row_y + 0.005);

        rows.push(SchedulePageRow {
            row_ref: scene_token.to_owned(),
            scene_ref: Some(scene_token.to_owned()),
            shooting_day_label: active_banner.map(|(_, label, _)| label.clone()),
            date: active_banner.and_then(|(_, _, date)| date.clone()),
            location: locations.get(idx).cloned().flatten(),
            order: u32::try_from(idx + 1).ok(),
            cast_codes: Vec::new(),
        });
        row_ys.push(row_y);
    }

    // Assign each cast cell to its nearest scene row within the ±0.015
    // alignment window; an isolated cell aligned to one row resolves exactly
    // as before.
    for (cell_y, codes) in cast_cells {
        if let Some((best_row, _)) = row_ys
            .iter()
            .enumerate()
            .map(|(idx, row_y)| (idx, (cell_y - *row_y).abs()))
            .filter(|(_, distance)| *distance <= 0.015)
            .min_by(|a, b| a.1.total_cmp(&b.1))
        {
            rows[best_row].cast_codes.extend(codes);
        }
    }

    let last_row_y = ref_blocks.last().map_or(0.0, |block| block.bbox.y0);
    let trailing_banner = day_banners
        .iter()
        .rfind(|(banner_y, _, _)| *banner_y > last_row_y + 0.005);

    (
        rows,
        trailing_banner.map(|(_, label, _)| label.clone()),
        trailing_banner.and_then(|(_, _, date)| date.clone()),
    )
}

fn looks_like_schedule_row_ref(token: &str) -> bool {
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Block") {
        return false;
    }
    trimmed.bytes().any(|b| b.is_ascii_digit())
}

fn resolve_spatial_row_locations(
    blocks: &[&super::document::DocumentBlock],
    ref_blocks: &[&super::document::DocumentBlock],
) -> Vec<Option<String>> {
    let mut locations = vec![None; ref_blocks.len()];
    let center_blocks: Vec<&super::document::DocumentBlock> = blocks
        .iter()
        .copied()
        .filter(|block| {
            (0.25..=0.45).contains(&block.bbox.x0)
                && !block.text.lines().any(is_shooting_day_banner)
                && !block.text.lines().any(is_drehfrei_banner)
        })
        .collect();

    for center in center_blocks {
        let covered_indices: Vec<usize> = ref_blocks
            .iter()
            .enumerate()
            .filter_map(|(idx, rb)| {
                (rb.bbox.y0 >= center.bbox.y0 - 0.015 && rb.bbox.y0 <= center.bbox.y1 + 0.015)
                    .then_some(idx)
            })
            .collect();
        let lines: Vec<&str> = center
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if covered_indices.len() == 1 {
            locations[covered_indices[0]] = extract_cell_location(&lines);
        } else if covered_indices.len() > 1 {
            let groups = split_merged_center_lines(&lines, covered_indices.len());
            for (idx, group) in covered_indices.into_iter().zip(groups) {
                locations[idx] = extract_cell_location(&group);
            }
        }
    }
    locations
}

fn is_all_caps_location_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let has_upper = trimmed.chars().any(char::is_uppercase);
    let has_lower = trimmed.chars().any(char::is_lowercase);
    has_upper && !has_lower
}

fn extract_cell_location(lines: &[&str]) -> Option<String> {
    let first = lines.first()?.trim();
    if first.is_empty() {
        return None;
    }
    if lines.len() >= 3
        && let Some(second) = lines.get(1).copied()
        && is_all_caps_location_line(second)
    {
        return Some(join_wrapped_location_lines(first, second));
    }
    Some(first.to_owned())
}

fn join_wrapped_location_lines(first: &str, second: &str) -> String {
    let first = first.trim();
    let second = second.trim();
    if let Some(stem) = first.strip_suffix('-')
        && !stem.ends_with(' ')
    {
        format!("{stem}{second}")
    } else {
        format!("{first} {second}")
    }
}

fn split_merged_center_lines<'a>(lines: &[&'a str], expected_groups: usize) -> Vec<Vec<&'a str>> {
    let mut groups: Vec<Vec<&'a str>> = Vec::with_capacity(expected_groups);
    let mut current: Vec<&'a str> = Vec::new();
    let mut saw_synopsis_in_current = false;

    for &line in lines {
        let is_caps = is_all_caps_location_line(line);
        if is_caps && saw_synopsis_in_current && groups.len() + 1 < expected_groups {
            groups.push(std::mem::take(&mut current));
            saw_synopsis_in_current = false;
        }
        if !is_caps {
            saw_synopsis_in_current = true;
        }
        current.push(line);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct MergedScene {
    pub scene: SceneView,
    pub schedule_rows: Vec<ShootingScheduleRow>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, ToSchema)]
pub struct MergedPreview {
    pub scenes: Vec<MergedScene>,
    pub unmatched_schedule_rows: Vec<ShootingScheduleRow>,
    pub unmatched_script_scenes: Vec<SceneView>,
}

/// Typed preview payload served by `GET /v1/ai-import/jobs/{id}/preview`
/// (issue #337).
///
/// Workers persist one of three shapes depending on the job's document kind
/// and stage: `Script` (`ScriptContext`, script jobs), `Schedule`
/// (`ShootingSchedule`, schedule jobs before the merge worker runs), or
/// `Merged` (`MergedPreview`, schedule jobs after the merge). The
/// externally-tagged representation lets generated clients consume preview
/// rows structurally instead of through a runtime-validated row adapter.
/// `MergeInput` is deliberately excluded: it is worker-internal scaffolding,
/// never a renderable preview.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AiPreviewPayload {
    Script(ScriptContext),
    Schedule(ShootingSchedule),
    Merged(MergedPreview),
}

/// Typed envelope for the preview endpoint: job identity plus the parsed
/// payload. Parsing happens server-side so a corrupt blob surfaces as
/// `422 domain.validation` instead of an untyped blob the client must
/// validate at runtime.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct AiImportPreviewResponse {
    pub job_id: Uuid,
    pub document_kind: DocumentKind,
    pub status: JobStatus,
    pub preview: AiPreviewPayload,
}

/// Immutable scene context for deterministic schedule merging.
///
/// Prepared at the API/query boundary (authorized read) and passed into the
/// merge worker so the write-side never queries a read-model projection
/// (CQRS boundary, AGENTS.md §1). The worker only performs a deterministic
/// join of schedule rows onto these pre-loaded scenes.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct MergeInput {
    /// The shooting schedule to merge.
    pub schedule: ShootingSchedule,
    /// Applied scenes for the target block, pre-loaded at the API boundary.
    pub scenes: Vec<SceneView>,
    /// Episode numbers of the applied scenes, keyed by episode id (issue
    /// #721): lets a schedule row carrying `<Episode>.<Scene>` match the
    /// RIGHT episode's scene when a block spans several episodes that each
    /// number their scenes from 1. Prepared at the API boundary (authorized
    /// read) like the scenes themselves — the merge stays a pure join.
    /// Serde default so blobs stored before this field existed still load
    /// (episode context then counts as unavailable, see
    /// [`merge_schedule_to_scenes`]).
    #[serde(default)]
    pub episode_numbers: std::collections::HashMap<EpisodeId, i32>,
}

/// User decision for one draft row. A create decision leaves the aggregate id
/// absent; an update decision carries the existing id and optimistic version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApplyMapping {
    pub draft_ref: String,
    pub decision: ApplyMappingDecision,
    /// Per-outfit-row decisions of this draft row. Absent ordinals default to
    /// accepted, so a request written before this field existed (or one where
    /// the reviewer touched nothing) still applies everything that was extracted.
    ///
    /// `costume_decisions` is accepted as an alias (OpenSpec change
    /// `ai-import-outfit-and-pieces`): the pre-rename client sends the same
    /// `{ordinal, accepted}` items under the old name, and silently dropping
    /// them would turn a reviewer's rejection into an applied outfit — a
    /// fail-open on the one decision surface that must never be ignored.
    #[serde(default, alias = "costume_decisions")]
    pub outfit_decisions: Vec<OutfitDecision>,
}

/// Reviewer decision for one outfit row of a draft row. An outfit is accepted
/// or rejected *independently of its scene* (spec `ai-import`: the preview
/// exposes each outfit row for its own decision). Rejecting an outfit rejects
/// its pieces with it — they belong to that look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OutfitDecision {
    /// Index into the draft row's `outfits` list.
    pub ordinal: usize,
    /// `false` rejects the outfit: no `Piece` and no `Outfit` is created and the
    /// scene row is unaffected.
    pub accepted: bool,
}

impl ApplyMapping {
    /// Whether the reviewer accepted outfit row `ordinal` of this draft row.
    #[must_use]
    pub fn outfit_accepted(&self, ordinal: usize) -> bool {
        self.outfit_decisions
            .iter()
            .find(|decision| decision.ordinal == ordinal)
            .is_none_or(|decision| decision.accepted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum ApplyMappingDecision {
    Create,
    Update {
        aggregate_id: Uuid,
        version: AggregateVersion,
    },
}

/// Existing command payloads planned by the deterministic apply planner. The
/// API/worker dispatches these through the normal command ports; this module
/// never talks to read projections or event stores.
#[derive(Debug, Clone)]
pub enum SceneApplyCommand {
    Create(CreateScene),
    Update(UpdateSceneDetails),
}

/// The reviewer's decision for ONE episode group of a preview (issue #581):
/// apply the group's rows to an existing episode, or create a new one. The
/// number comes from the document's `Ep.:` marker; the API edge pre-checks it
/// against the project's existing episodes (409 `episode.number-already-exists`,
/// #404 doctrine).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EpisodeTarget {
    Existing { episode_id: EpisodeId },
    Create { number: i32, name: Option<String> },
}

/// One episode group's target, keyed by the group reference
/// ([`DraftEpisode::group_key`]) the preview carries per row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EpisodeGroupPlan {
    pub episode_ref: String,
    pub target: EpisodeTarget,
}

/// The reviewer's decision for ONE shooting-day group of a preview
/// (issue #706): create the day and schedule the group's rows onto it
/// (`accepted`), or leave every row of the group unscheduled. The day is
/// created episode-scoped on each row's resolved episode; its id is derived
/// deterministically from the group ref, so a re-apply converges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ShootingDayPlan {
    /// The group ref the preview carries on each row (`day:<n>` /
    /// `day-l:<label>`, [`DraftShootingDay::group_key`]).
    pub day_ref: String,
    pub accepted: bool,
}

/// The shooting-day assignment one planned row carries, resolved by the
/// planner. `Group` is dispatched by the apply worker against the accepted
/// day group's mapping row; `None` covers rows without day metadata, groups
/// the reviewer rejected, and ungroupable labels — those rows apply
/// unscheduled (never invented). `label` is the group's display label
/// ([`DraftShootingDay::display_label`]) — the verbatim first occurrence —
/// carried so the worker never re-derives it from the preview.
// `PartialEq` only: `Group.score` is an `f32` (issue #722).
#[derive(Debug, Clone, PartialEq)]
pub enum PlannedShootingDay {
    None,
    Group {
        day_ref: String,
        label: Option<String>,
        /// The accepted group's hybrid day score (issue #722); threaded into
        /// `ShootingDaySource::AiExtracted.confidence` on apply. `None` stays
        /// honest `None` on the aggregate.
        score: Option<f32>,
    },
}

/// The episode one planned row applies to, resolved by the planner.
///
/// `Existing` covers both the explicit default target and a group mapped to
/// an existing episode — dispatch is identical. `New` carries the group's
/// create payload; the apply worker creates the episode (idempotently, via
/// the `episode` mapping row) before the row's scene dispatches. The wrapped
/// `CreateScene` of a `New` row still carries the request's default episode
/// id as a placeholder — dispatch resolves the real id from the created
/// aggregate and never reads the placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedEpisode {
    Existing(EpisodeId),
    New {
        episode_ref: String,
        number: i32,
        name: Option<String>,
    },
}

/// One figure a draft row names, planned for creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterApplyPlan {
    /// Position of the name inside the draft row's own `characters` list; used
    /// for reporting only — the idempotency row is keyed by [`Self::identity`].
    pub ordinal: usize,
    /// Name **verbatim** from the draft. The aggregate stores the script's own
    /// wording untouched: a figure extracted as `BEN` stays `BEN`, one extracted
    /// as `Ben` stays `Ben`. Normalisation happens in [`character_identity`],
    /// which is a *matching* key and never what gets written.
    pub name: String,
    /// [`character_identity`] of `name` — the preview-wide key of this figure.
    pub identity: String,
    /// The extracted role type (issue #677): the classification the extraction
    /// read from the document's cast sections. `MainCast` when the document
    /// does not say otherwise — the grounded default, never an invented guess.
    pub category: CharacterCategory,
}

/// One constituent garment of an [`OutfitApplyPlan`], planned as `CreatePiece`
/// plus optional `SetPieceCategory` / `UpdatePieceNotes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceApplyPlan {
    /// Row-flat position across the row's outfit piece lists. With the row's
    /// `draft_ref` this is the idempotency key
    /// `(preview_id, draft_ref, 'piece', ordinal)`: row-flat on purpose, because
    /// two figures may legitimately wear the same garment (`OP-Schuhe`) and a
    /// per-outfit ordinal would collapse them onto one aggregate.
    pub ordinal: usize,
    /// Position inside the owning outfit's `pieces` list (reporting only).
    pub outfit_ordinal: usize,
    /// Garment name, as the model derived it.
    pub name: String,
    /// The category the hint resolved to, when the season has a matching active
    /// category. Resolved at the API edge (CQRS boundary) and carried in here.
    pub category_id: Option<CostumeCategoryId>,
    /// The hint as extracted — kept for reporting and for the "unknown hint"
    /// case, where the piece is created uncategorized instead of failing.
    pub category_hint: Option<String>,
    /// Extracted detail, written as the piece's notes.
    pub notes: Option<String>,
}

/// One outfit of a draft row: its constituent pieces plus the look itself.
///
/// Dispatch order is pieces → outfit → beat: the outfit references the piece
/// ids, so the pieces must exist first, and the beat references the outfit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutfitApplyPlan {
    /// Position inside the row's `outfits` list. With the row's `draft_ref`
    /// this is the idempotency key `(preview_id, draft_ref, 'outfit', ordinal)`
    /// so two outfits of one figure in one scene stay distinct (design D4).
    pub ordinal: usize,
    /// The figure this outfit belongs to, by preview-wide identity.
    pub character_identity: String,
    /// The figure's name as the draft wrote it (reporting only).
    pub character_name: String,
    /// Display name of the look.
    pub name: String,
    /// Notes in the script's own wording.
    pub notes: Option<String>,
    /// Quoted fragment the extraction was based on. Empty for a look Pass 2
    /// derived from the scene context — there is no chunk to quote.
    pub source_quote: String,
    /// The constituent garments, in plan order. Always empty for a continued
    /// look: its garments belong to the source outfit (design D3).
    pub pieces: Vec<PieceApplyPlan>,
    /// Set when this row continues an earlier scene's look: the apply worker
    /// then resolves the SOURCE outfit's id from the mapping and dispatches
    /// only the beat, instead of creating a second `Outfit` (design D3).
    pub continuation: Option<ContinuationPlan>,
    /// The figure's beat position across the WHOLE preview, computed from the
    /// immutable draft rows (see [`plan_scene_apply`]). This is the per-figure
    /// position the `scene_outfit_beat` mapping row is addressed by, and it must
    /// never be derived from the plan: the plan omits rejected and unattributable
    /// outfits, so a plan-derived position shifts as soon as the reviewer changes
    /// a decision — and the shifted row then finds another row's confirmed
    /// mapping row and silently gets no beat.
    pub beat_ordinal: usize,
    /// Whether this row was synthesised from a reviewer's continuity selection
    /// rather than read from a draft row. Its mapping address is keyed by the row
    /// plus the figure's position in the draft's character list, because a
    /// request-carried selection has no immutable preview index to key on.
    pub from_continuity_selection: bool,
}

/// Where a continued outfit's aggregate comes from (design D3).
///
/// Resolved at plan time from the immutable preview, so the worker never has to
/// re-derive it: the source row's `draft_ref` plus the outfit's position in that
/// row is exactly the key its `outfit` mapping row was written under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuationPlan {
    /// `draft_ref` of the source preview row.
    pub source_draft_ref: String,
    /// Position of the source outfit inside that row's `outfits` list.
    pub source_outfit_ordinal: usize,
    /// The figure's preview-wide identity (the source outfit belongs to it, and
    /// a continuation may never cross figures).
    pub character_identity: String,
}

/// Everything one accepted draft row applies: its scene, the figures it names,
/// and the outfits of those figures.
///
/// Deliberately without `PartialEq`: the wrapped scene commands carry freshly
/// generated aggregate ids, so a structural comparison of two plans could never
/// hold. Tests compare [`Self::characters`] and [`Self::outfits`] and `matches!`
/// on the scene command.
#[derive(Debug, Clone)]
pub struct SceneApplyPlan {
    pub draft_ref: String,
    /// The episode this row applies to, resolved from the request's group
    /// targets (issue #581). Rows without draft episode metadata — and groups
    /// the reviewer mapped to an existing episode — resolve to `Existing`.
    pub episode: PlannedEpisode,
    /// The shooting-day assignment resolved from the request's day decisions
    /// (issue #706). `None` rows apply unscheduled.
    pub shooting_day: PlannedShootingDay,
    /// The row's hybrid scene score (issue #722), threaded into
    /// `SceneSource::AiExtracted.confidence` on a `Create` dispatch.
    pub confidence: Option<f32>,
    pub scene: SceneApplyCommand,
    pub characters: Vec<CharacterApplyPlan>,
    pub outfits: Vec<OutfitApplyPlan>,
}

/// The full apply plan of one reviewed preview.
#[derive(Debug, Clone, Default)]
pub struct ScriptApplyPlan {
    /// One row per preview row, in preview order — the invariant the
    /// completeness report relies on when it matches a row to its offered gaps by
    /// position (`SceneApplyPlan` carries no index of its own). No row is skipped
    /// or expanded: a row whose figures or outfits are all unplannable still
    /// yields its scene command and its gaps.
    pub scenes: Vec<SceneApplyPlan>,
    /// Outfit rows the plan dropped because no figure of the same row carries
    /// them. Reported, never silent (design D5).
    pub unapplied_outfits: Vec<UnappliedOutfit>,
    /// The preview's continuity gaps, each with the candidate kinds it offered
    /// and whether the request resolved it (issue #1045).
    ///
    /// Recorded on the plan because `plan_scene_apply` is the only place that
    /// holds both the immutable preview and the request's selections: the
    /// completeness report in [`super::completeness`] needs the pair to tell
    /// "the reviewer left an offer unselected" (actionable) from "the server had
    /// nothing script-grounded to offer" (an extraction defect). Deriving it
    /// again later would duplicate the offer logic and could advertise a
    /// candidate the apply refuses.
    pub offered_gaps: Vec<OfferedContinuityGap>,
}

/// One continuity gap the preview offered for review, as the plan recorded it
/// (issue #1045).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedContinuityGap {
    /// The preview row's position (0-based). This — not the `draft_ref` — is the
    /// row's unique identity: `draft_row_ref` returns the model's own heading, and
    /// a document may repeat one (`2. INT. WOHNUNG` twice, a pick-up scene).
    /// Two rows of the same figure then share both the reference AND the figure
    /// identity, so a report matching on those finds the FIRST row's gap for both
    /// and can hide a candidate the other row was offered (CodeRabbit review).
    /// [`ScriptApplyPlan::scenes`] holds one row per preview row in preview order,
    /// so its index is this value.
    pub scene_index: usize,
    /// The row's stable mapping reference ([`draft_row_ref`]).
    pub draft_ref: String,
    /// The document's own scene number, when the row carries one.
    pub scene_number: Option<u32>,
    /// The figure's preview-wide identity key ([`character_identity`]).
    pub character_identity: String,
    /// The figure's name as the document wrote it (display only).
    pub character_name: String,
    /// The candidate kinds the preview offered, in offer order. Empty means the
    /// script supported no candidate for this figure — the reviewer could not
    /// have resolved the gap, so the report must not blame them for it.
    pub candidates: Vec<OutfitContinuityCandidate>,
    /// Whether the reviewer's request selected one of the candidates.
    pub resolved: bool,
}

/// Why an outfit row did not become an `Outfit`. Shown to the reviewer as
/// *missing with a reason* instead of as a successful apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UnappliedOutfit {
    pub draft_ref: String,
    pub ordinal: usize,
    pub character_name: String,
    pub name: String,
    pub reason: UnappliedOutfitReason,
    /// Short diagnostic (e.g. the rejection the aggregate returned). The UI
    /// branches on [`Self::reason`], never on this text.
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnappliedOutfitReason {
    /// No figure of the same draft row carries this outfit, so it has nothing
    /// to belong to. Creating it would produce an ownerless look.
    CharacterNotPlanned,
    /// `CreateCharacter` was rejected, so the figure the outfit belongs to does
    /// not exist.
    CharacterUnavailable,
    /// One of the outfit's pieces could not be created, so the look cannot be
    /// assembled from what the script described.
    PieceRejected,
    /// The outfit itself was rejected by the aggregate, so the look does not
    /// exist at all.
    CreateRejected,
    /// The outfit exists but its extracted notes could not be written to it.
    NotesRejected,
    /// The outfit exists but its figure could not be assigned to the scene
    /// (archived target season, unresolvable season): it stays uncast.
    BindingRejected,
    /// The outfit exists and belongs to its figure, but `AddOutfitBeat` was
    /// refused by the scene (issue #546 §5.8) — e.g. a concurrent manual edit
    /// removed the figure from the scene between the assign and the beat. The
    /// scene relation is missing while the outfit itself is fine: this must
    /// never look like the plan-time drop ([`Self::CharacterNotPlanned`]),
    /// where the outfit never came into existence at all.
    BeatRejected,
    /// A continued or reviewer-selected look could not be resolved: the source
    /// row/outfit is gone from the plan, the source outfit was rejected, or the
    /// context label the selection referred to is no longer derivable. Reported
    /// separately so a continuation never looks like a failed create — no
    /// `Outfit` was attempted at all.
    ContinuityUnresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApplyGateError {
    #[error("script preview has {0} unresolved uncertainties")]
    OpenUncertainties(usize),
    #[error("schedule preview has {0} unmatched schedule rows")]
    UnmatchedScheduleRows(usize),
    #[error("schedule preview has {0} unmatched applied scenes")]
    UnmatchedScriptScenes(usize),
    #[error("no mapping decision for draft row {0}")]
    MissingMapping(String),
    /// The request mapped a group the preview does not carry (issue #581).
    /// A client bug surfaced as its own refusal so the grouped apply screen
    /// can point at the stale group instead of failing the whole apply.
    #[error("no episode group {0} in the preview")]
    MissingEpisodeGroup(String),
    /// The request carried no day decision for a day group the preview
    /// references (issue #706). Same client-bug class as
    /// [`ApplyGateError::MissingEpisodeGroup`]: the reviewer never sees a
    /// default invented behind their back.
    #[error("no shooting day group {0} in the preview")]
    MissingShootingDayGroup(String),
    /// The request selected a continuity candidate the preview does not offer
    /// (OpenSpec `ai-import-decision-outfit-continuity`). Same client-bug class
    /// as [`ApplyGateError::MissingMapping`]: the selection names a gap scene
    /// the preview never derived, a candidate kind the script cannot support,
    /// or the same gap twice.
    #[error("draft row {0} has a continuity selection the preview does not offer")]
    UnknownContinuityCandidate(String),
}

pub fn ensure_script_applyable(
    preview: &ScriptContext,
    acknowledged: &[UncertaintyAcknowledgement],
) -> Result<(), ApplyGateError> {
    let blocking = preview
        .uncertainties
        .iter()
        .filter(|uncertainty| uncertainty.kind.blocks_apply())
        // An acknowledged uncertainty is resolved: the reviewer confirmed the
        // ambiguous (or absent) value is acceptable (issue #663).
        .filter(|uncertainty| {
            !acknowledged.iter().any(|ack| {
                ack.scene_index == uncertainty.scene_index && ack.field == uncertainty.field
            })
        })
        .count();
    if blocking == 0 {
        Ok(())
    } else {
        Err(ApplyGateError::OpenUncertainties(blocking))
    }
}

pub fn ensure_merge_applyable(preview: &MergedPreview) -> Result<(), ApplyGateError> {
    if !preview.unmatched_schedule_rows.is_empty() {
        return Err(ApplyGateError::UnmatchedScheduleRows(
            preview.unmatched_schedule_rows.len(),
        ));
    }
    if !preview.unmatched_script_scenes.is_empty() {
        return Err(ApplyGateError::UnmatchedScriptScenes(
            preview.unmatched_script_scenes.len(),
        ));
    }
    Ok(())
}

/// The canonical `Uncertainty::field` value for the cast-classification
/// concept (issue #826). One string for the whole concept: the script prompt
/// requires the model to use it, and the #695 conflict scan below emits it, so
/// the review panel never shows `category`, `characters.category`,
/// `character_category` and `role_type` as if they were four different
/// questions. The acknowledgement keys on `(scene_index, field)`, so this is
/// also what keeps one doubt from being acknowledged twice.
pub const UNCERTAINTY_FIELD_CHARACTERS: &str = "characters";

/// Per-identity category signals collected across one preview (issue #695).
struct CategorySignals {
    /// Scene index where the identity first appeared — the `scene_index` the
    /// conflict uncertainty is attached to, so the #663 acknowledgement flow
    /// can match it by `(scene_index, field)`.
    first_scene: usize,
    /// Distinct non-default category slugs in first-seen order. The default
    /// (`main_cast`) is deliberately absent: a non-default classification
    /// already *corrects* the default (see `plan_scene_apply`), so only two
    /// differing non-default signals are a genuine conflict.
    slugs: Vec<&'static str>,
}

/// Surface document-global character-category conflicts as blocking
/// `Uncertainty`s (issue #695).
///
/// The extraction classifies per scene block; a conflict — the same figure
/// named under two cast sections with differing non-default categories — is
/// only visible by comparing rows, and the apply plan's reconciliation rule
/// (first non-default wins) would silently hide it. This pure scan collects
/// the per-identity signals across the **whole** document and emits one
/// `Uncertainty` (kind `field_ambiguity`, field
/// [`UNCERTAINTY_FIELD_CHARACTERS`]) per conflicting identity, so the reviewer
/// decides before the apply — with the one-tap acknowledgement of issue #663 as
/// the resolution path.
///
/// `suggested_value` mirrors what the apply plan would pick (the first
/// non-default signal); it is display-only, exactly like every other
/// uncertainty's suggestion.
#[must_use]
pub fn category_conflict_uncertainties(preview: &ScriptContext) -> Vec<Uncertainty> {
    // Insertion-ordered per identity: `Vec` for the order, map for the lookup.
    let mut identities: Vec<String> = Vec::new();
    let mut signals: std::collections::HashMap<String, CategorySignals> =
        std::collections::HashMap::new();
    for (scene_index, scene) in preview.scenes.iter().enumerate() {
        for character in &scene.characters {
            let identity = character_identity(&character.name);
            if identity.is_empty() {
                continue;
            }
            let entry = signals.entry(identity.clone()).or_insert_with(|| {
                identities.push(identity.clone());
                CategorySignals {
                    first_scene: scene_index,
                    slugs: Vec::new(),
                }
            });
            if character.category != CharacterCategory::default() {
                let slug = character.category.as_str();
                if !entry.slugs.contains(&slug) {
                    entry.slugs.push(slug);
                }
            }
        }
    }
    identities
        .iter()
        .filter_map(|identity| {
            let signal = signals.get(identity)?;
            let (first, second) = match (signal.slugs.first(), signal.slugs.get(1)) {
                (Some(first), Some(second)) => (*first, *second),
                // Fewer than two non-default signals: no genuine conflict.
                _ => return None,
            };
            Some(Uncertainty {
                scene_index: signal.first_scene,
                // The canonical field name for the cast-classification concept
                // (issue #826) — the SAME string the script prompt requires the
                // model to use, so a conflict this scan surfaces and a doubt the
                // model raised for the same figure land under one key in the
                // review panel and in the `(scene_index, field)` acknowledgement.
                field: UNCERTAINTY_FIELD_CHARACTERS.to_owned(),
                note: format!(
                    "{identity}: conflicting category signals across rows: {first} vs {second}"
                ),
                suggested_value: Some((*first).to_owned()),
                kind: UncertaintyKind::FieldAmbiguity,
                // Category conflicts carry no wardrobe candidates: the choice
                // the reviewer makes is a cast classification (issue #695).
                candidates: Vec::new(),
            })
        })
        .collect()
}

/// Resolve the OUTLET a continued look really creates its aggregate from.
///
/// Pass 2 can chain continuations (scene 5 continues scene 4, which continues
/// scene 3), but only the row that introduced the look ever creates an
/// `Outfit`. Following the chain to that row keeps the apply a single create plus
/// N beats instead of N-1 empty `Outfit` aggregates (design D3). The walk is
/// bounded by the scene count: a row may only continue an EARLIER row, so a
/// cycle is impossible, and the bound keeps a corrupt preview from looping.
fn resolve_continuation(
    preview: &ScriptContext,
    source_draft_ref: &str,
    identity: &str,
) -> Option<ContinuationPlan> {
    let mut current_ref = source_draft_ref.to_owned();
    for _ in 0..preview.scenes.len() {
        let (_, scene) = preview
            .scenes
            .iter()
            .enumerate()
            .find(|(index, scene)| draft_row_ref(scene, *index) == current_ref)?;
        let ordinal = scene
            .outfits
            .iter()
            .position(|outfit| character_identity(&outfit.character_name) == identity)?;
        // Follow the chain through the PROVENANCE: the origin itself is only a
        // wire slug now.
        match scene.outfits[ordinal]
            .provenance
            .as_ref()
            .and_then(DraftOutfitProvenance::continuation_source)
        {
            Some((source_draft_ref, _)) => source_draft_ref.clone_into(&mut current_ref),
            None => {
                return Some(ContinuationPlan {
                    source_draft_ref: current_ref,
                    source_outfit_ordinal: ordinal,
                    character_identity: identity.to_owned(),
                });
            }
        }
    }
    None
}

/// The mapping reference of one draft row, falling back to its position for a
/// row the model left without a reference.
///
/// Shared by the planner and the apply worker: they must resolve a row to the
/// same reference the mapping is keyed by, or a retry would look one row up or
/// down and silently re-dispatch the wrong aggregate.
#[must_use]
pub fn draft_row_ref(draft: &DraftScene, index: usize) -> String {
    if draft.draft_ref.is_empty() {
        format!("scene-{index}")
    } else {
        draft.draft_ref.clone()
    }
}

/// The separator a repeated mapping reference is numbered with (`<ref>#2`).
const DRAFT_REF_REPEAT_SEPARATOR: char = '#';

/// Guarantee that no two preview rows share a mapping reference (issue #1097).
///
/// `draft_ref` is a **label** to the preview and a **key** to the apply: the
/// apply refuses a second decision for one reference
/// (`ai-import.apply-duplicate-mapping`), and a client can only send one
/// decision per visible row. A preview whose rows repeat the value is therefore
/// unapplyable *by construction* — deciding every row trips the refusal, and the
/// documented remedy (reload the preview) reproduces the same rows. Measured on
/// `293.pdf`: two rows carried one reference, so the whole document was a dead
/// end for the corpus sweep.
///
/// [`stable_draft_ref`] is built to keep the references apart, and the producer
/// has to be right about its ordinal; this pass makes the 1:1 relation between
/// rows and sendable decisions **independent of that**. The first row of a
/// reference keeps it verbatim (that is the value a reviewer may already have
/// seen) and every later row is suffixed `#2`, `#3`, … until it is unused, so a
/// genuinely duplicated *decision* stays a client bug while a duplicated row set
/// never becomes unapplyable.
///
/// Returns how many rows were renamed. A nonzero count is a producer regression —
/// the caller logs it, it is never a normal state. Idempotent: a second pass over
/// its own output renames nothing.
pub fn ensure_unique_draft_refs(rows: &mut [DraftScene]) -> usize {
    let mut seen: HashSet<String> = HashSet::with_capacity(rows.len());
    let mut renamed = 0usize;
    for (index, row) in rows.iter_mut().enumerate() {
        let current = draft_row_ref(row, index);
        let mut candidate = current.clone();
        let mut ordinal = 1usize;
        while !seen.insert(candidate.clone()) {
            ordinal += 1;
            candidate = format!("{current}{DRAFT_REF_REPEAT_SEPARATOR}{ordinal}");
        }
        if candidate != current {
            renamed += 1;
            row.draft_ref = candidate;
        }
    }
    renamed
}

/// The reviewer's request-side plan inputs — bundled so `plan_scene_apply`
/// stays under the `too_many_arguments` lint (an `#[allow]` would violate
/// AGENTS.md §3, cf. `ReservedSceneDraft`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ReviewerDecisions<'a> {
    /// Per-episode-group targets (issue #581).
    pub episode_groups: &'a [EpisodeGroupPlan],
    /// Per-shooting-day-group decisions (issue #706).
    pub shooting_days: &'a [ShootingDayPlan],
    /// Acknowledged blocking uncertainties (issue #663).
    pub acknowledged_uncertainties: &'a [UncertaintyAcknowledgement],
    /// The target season's category vocabulary, resolved at the API edge
    /// (`CostumeCategoryView`), used to turn a piece's `category_hint` into a
    /// category id (CQRS boundary: the write side never reads that projection).
    pub categories: &'a [CategoryVocabularyEntry],
    /// Per-gap continuity resolutions (OpenSpec
    /// `ai-import-decision-outfit-continuity`): the reviewer picked one of the
    /// candidates the preview offered for a wardrobe gap. An unselected gap
    /// stays without an outfit — never with an invented one.
    pub continuity_selections: &'a [OutfitContinuitySelection],
}

/// The reviewer's resolution of ONE wardrobe gap: which of the offered
/// candidates the scene's figure should wear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OutfitContinuitySelection {
    /// Index of the gap scene in [`ScriptContext::scenes`] — the same index the
    /// gap [`Uncertainty`] carries.
    pub scene_index: usize,
    /// The figure's preview-wide identity, as the gap reported it.
    pub character_identity: String,
    /// The candidate the reviewer picked.
    pub candidate: OutfitContinuityCandidate,
}

/// The candidate kinds a gap can offer — at most one of each per gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutfitContinuityCandidate {
    /// Continue the figure's most recent earlier look (Option A).
    Continued,
    /// A look derived from the scene's own location (Option B).
    Inferred,
}

/// Validate the request's continuity selections against the preview's own
/// derivation, and return them grouped by gap scene.
///
/// The preview is immutable, so its candidate list is the only authority: a
/// selection it does not offer is a client bug (stale screen, hand-built
/// request), never a value the server invents a fallback for.
///
/// A request may legitimately select EVERY gap, so the pass is indexed rather
/// than scanned: one map over the gaps, one order-preserving sweep over the
/// preview for the figures' most recent earlier dressed rows, and one set for
/// duplicate detection. Per-selection scans over the preview made a valid
/// maximum-size request quadratic (review finding).
fn validate_continuity_selections<'a>(
    preview: &'a ScriptContext,
    selections: &'a [OutfitContinuitySelection],
) -> Result<HashMap<usize, Vec<&'a OutfitContinuitySelection>>, ApplyGateError> {
    if selections.is_empty() {
        return Ok(HashMap::new());
    }
    let gaps = super::continuity::undressed_cast_gaps(preview);
    // Cheap rejection before any indexing: more selections than gaps can only be
    // a stale or hand-built request, and the excess names no gap at all.
    if let Some(unknown) = selections.get(gaps.len()) {
        let draft_ref = preview.scenes.get(unknown.scene_index).map_or_else(
            || unknown.scene_index.to_string(),
            |scene| draft_row_ref(scene, unknown.scene_index),
        );
        return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
    }
    let mut by_gap: HashMap<(usize, &str), usize> = HashMap::with_capacity(gaps.len());
    for (position, gap) in gaps.iter().enumerate() {
        by_gap.insert((gap.scene_index, gap.character_identity.as_str()), position);
    }
    // Sweep in scene order so each figure's most recent EARLIER dressed row is
    // known in O(1) when its selection comes up.
    let mut ordered: Vec<&OutfitContinuitySelection> = selections.iter().collect();
    ordered.sort_by_key(|selection| selection.scene_index);
    let mut dressed: HashMap<String, (usize, usize)> = HashMap::new();
    let mut scene_cursor = 0usize;
    let mut seen: HashSet<(usize, &str)> = HashSet::with_capacity(ordered.len());
    let mut validated: HashMap<usize, Vec<&OutfitContinuitySelection>> = HashMap::new();
    for selection in ordered {
        let Some(&gap_position) =
            by_gap.get(&(selection.scene_index, selection.character_identity.as_str()))
        else {
            let draft_ref = preview.scenes.get(selection.scene_index).map_or_else(
                || selection.scene_index.to_string(),
                |scene| draft_row_ref(scene, selection.scene_index),
            );
            return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
        };
        let gap = &gaps[gap_position];
        let draft_ref = draft_row_ref(&preview.scenes[gap.scene_index], gap.scene_index);
        // Two selections for one gap would plan two looks for one figure in one
        // scene: refused instead of silently keeping the last.
        if !seen.insert((selection.scene_index, gap.character_identity.as_str())) {
            return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
        }
        while scene_cursor < gap.scene_index {
            for (outfit_index, outfit) in preview.scenes[scene_cursor].outfits.iter().enumerate() {
                dressed.insert(
                    character_identity(&outfit.character_name),
                    (scene_cursor, outfit_index),
                );
            }
            scene_cursor += 1;
        }
        let prior = dressed
            .get(&gap.character_identity)
            .map(
                |(scene_index, outfit_index)| super::continuity::PriorOutfit {
                    scene_index: *scene_index,
                    scene: &preview.scenes[*scene_index],
                    outfit: &preview.scenes[*scene_index].outfits[*outfit_index],
                },
            );
        let offered =
            super::continuity::continuity_candidates(gap, prior, &preview.scenes[gap.scene_index])
                .iter()
                .any(|candidate| {
                    candidate.origin.is_continuation()
                        == matches!(selection.candidate, OutfitContinuityCandidate::Continued)
                });
        if !offered {
            return Err(ApplyGateError::UnknownContinuityCandidate(draft_ref));
        }
        validated
            .entry(gap.scene_index)
            .or_default()
            .push(selection);
    }
    Ok(validated)
}

/// One entry of the target season's category vocabulary, as the API edge
/// loaded it for the planner. Deliberately a plain `(name, id)` pair: the
/// planner is pure and must not depend on the read-model view type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CategoryVocabularyEntry {
    pub name: String,
    pub id: CostumeCategoryId,
}

/// Resolve a piece's extracted `category_hint` against the season vocabulary.
///
/// Matching is case-insensitive and whitespace-trimmed: the model writes
/// `Oberteil`, `oberteil` and ` Oberteil ` for the same category, and the
/// vocabulary is authored by humans. Folding uses Unicode lowercase (as
/// [`character_identity`] does), not `eq_ignore_ascii_case`: the vocabulary is
/// German, so `Hüte`/`hüte` and `Überwurf`/`überwurf` must match too — an
/// ASCII-only comparison silently left exactly those pieces uncategorized. A
/// hint that matches nothing yields `None` — an unknown hint is not an error,
/// the piece is simply created without a category (spec
/// `ai-costume-extraction`).
#[must_use]
fn resolve_category(
    categories: &[CategoryVocabularyEntry],
    hint: Option<&str>,
) -> Option<CostumeCategoryId> {
    let hint = hint?.trim().to_lowercase();
    if hint.is_empty() {
        return None;
    }
    categories
        .iter()
        .find(|entry| entry.name.trim().to_lowercase() == hint)
        .map(|entry| entry.id)
}

/// Plan the apply of one reviewed script preview.
///
/// A row yields its **scene** command, the **figures** it names and the
/// **outfits** of those figures, in that dispatch order: an outfit belongs to a
/// figure the same row planned (spec `ai-costume-extraction`), so the
/// prerequisite is planned first and the worker never has to look one up. Each
/// outfit carries its own constituent pieces, which the worker creates before
/// the outfit itself.
pub fn plan_scene_apply(
    preview: &ScriptContext,
    mappings: &[ApplyMapping],
    episode_id: EpisodeId,
    project_id: Option<ProjectId>,
    preview_id: AiImportJobId,
    decisions: &ReviewerDecisions<'_>,
) -> Result<ScriptApplyPlan, ApplyGateError> {
    let ReviewerDecisions {
        episode_groups,
        shooting_days,
        acknowledged_uncertainties: acknowledged,
        categories,
        continuity_selections,
    } = *decisions;
    ensure_script_applyable(preview, acknowledged)?;
    // A continuity selection the preview does not offer refuses the whole plan
    // (client bug), so the validated list is what the row loop reads.
    let continuations = validate_continuity_selections(preview, continuity_selections)?;
    // Issue #1045: record what was OFFERED, not just what was chosen. An
    // unselected gap leaves no outfit and therefore no `UnappliedOutfit` row, so
    // without this list a figure the extraction never dressed is indistinguish-
    // able from a figure the reviewer deliberately left undressed.
    let offered_gaps = offered_continuity_gaps(preview, &continuations);
    // Preview-derived beat positions (design D3, review finding): a beat's
    // mapping address is the figure's position in the IMMUTABLE preview — every
    // earlier outfit of that figure counts, whatever its review decision or
    // attribution. Deriving it from the plan would shift the position as soon as
    // the reviewer accepts an outfit they rejected before, and the shifted row
    // would then find the OTHER row's confirmed mapping row and silently get no
    // beat. Same doctrine as the piece offsets below.
    let mut beat_ordinals: HashMap<(usize, usize), usize> = HashMap::new();
    {
        let mut figure_cursor: HashMap<String, usize> = HashMap::new();
        for (row_index, draft) in preview.scenes.iter().enumerate() {
            for (outfit_index, outfit) in draft.outfits.iter().enumerate() {
                let next = figure_cursor
                    .entry(character_identity(&outfit.character_name))
                    .or_insert(0);
                beat_ordinals.insert((row_index, outfit_index), *next);
                *next += 1;
            }
        }
    }
    let mut plan = ScriptApplyPlan {
        offered_gaps,
        ..ScriptApplyPlan::default()
    };

    for (index, draft) in preview.scenes.iter().enumerate() {
        let draft_ref = draft_row_ref(draft, index);
        let mapping = mappings
            .iter()
            .find(|mapping| mapping.draft_ref == draft_ref)
            .ok_or_else(|| ApplyGateError::MissingMapping(draft_ref.clone()))?;
        // A row with episode metadata is resolved against the request's group
        // targets; a group the request forgot is a client bug, not a default.
        // Everything else — no metadata, ungroupable metadata, and every
        // `Update` decision — applies to the explicitly picked target episode.
        //
        // The `Update` exclusion is not cosmetic (CodeRabbit review): updating a
        // scene changes its details only, so the scene keeps the episode it is
        // already in. Planning the row against the group's episode would make
        // the applied-episode summary name an episode the scene does not live
        // in.
        let group_ref = match mapping.decision {
            ApplyMappingDecision::Update { .. } => None,
            ApplyMappingDecision::Create => {
                draft.episode.as_ref().and_then(DraftEpisode::group_key)
            }
        };
        let episode = group_ref
            .map(|group_ref| {
                let group = episode_groups
                    .iter()
                    .find(|group| group.episode_ref == group_ref)
                    .ok_or_else(|| ApplyGateError::MissingEpisodeGroup(group_ref.clone()))?;
                match &group.target {
                    EpisodeTarget::Existing { episode_id } => {
                        Ok(PlannedEpisode::Existing(*episode_id))
                    }
                    EpisodeTarget::Create { number, name } => Ok(PlannedEpisode::New {
                        episode_ref: group_ref,
                        number: *number,
                        name: name.clone(),
                    }),
                }
            })
            .transpose()?
            .unwrap_or(PlannedEpisode::Existing(episode_id));
        // A row with day metadata is resolved against the request's day
        // decisions; a group the request forgot is a client bug, not a
        // default (mirrors the episode-group rule above). Everything else —
        // no metadata, ungroupable metadata, and every rejected group —
        // applies unscheduled (issue #706).
        let shooting_day = draft
            .shooting_day
            .as_ref()
            .and_then(DraftShootingDay::group_key)
            .map(|day_ref| {
                let plan = shooting_days
                    .iter()
                    .find(|plan| plan.day_ref == day_ref)
                    .ok_or_else(|| ApplyGateError::MissingShootingDayGroup(day_ref.clone()))?;
                if plan.accepted {
                    Ok(PlannedShootingDay::Group {
                        day_ref,
                        label: draft
                            .shooting_day
                            .as_ref()
                            .and_then(DraftShootingDay::display_label),
                        score: draft.shooting_day.as_ref().and_then(|day| day.score),
                    })
                } else {
                    Ok(PlannedShootingDay::None)
                }
            })
            .transpose()?
            .unwrap_or(PlannedShootingDay::None);
        let details = draft.scene_details();
        let scene = match mapping.decision {
            ApplyMappingDecision::Create => SceneApplyCommand::Create(CreateScene {
                id: Uuid::now_v7(),
                // Placeholder for `PlannedEpisode::New` rows — dispatch
                // resolves the created episode's id and ignores this field.
                episode_id: match &episode {
                    PlannedEpisode::Existing(episode_id) => *episode_id,
                    PlannedEpisode::New { .. } => episode_id,
                },
                project_id,
                details,
                // Planned by the AI apply, so the provenance is AI-extracted;
                // the document id is the import job id, the draft ref the
                // external_ref (mirrors `ApplyWorker::create_scene_reserved`).
                source: SceneSource::AiExtracted {
                    document_id: preview_id.as_uuid(),
                    external_ref: Some(draft_ref.clone()),
                    confidence: None,
                },
            }),
            ApplyMappingDecision::Update {
                aggregate_id,
                version,
            } => SceneApplyCommand::Update(UpdateSceneDetails {
                id: aggregate_id,
                details,
                project_id,
                version,
            }),
        };

        // A row that names no figure plans none (the "Block 100 / Tag 1" outline
        // case), and a name written twice inside one row is still one figure.
        let mut characters: Vec<CharacterApplyPlan> = Vec::with_capacity(draft.characters.len());
        for (ordinal, character) in draft.characters.iter().enumerate() {
            let name = &character.name;
            // A value that cannot identify a figure plans no figure (issue
            // #1080). The preview boundary already dropped it and reported it as
            // a `DroppedRow` uncertainty, so this is the backstop for a preview
            // STORED before that guard existed: a stored preview is immutable
            // and re-appliable, and the debris must not become a `Character`
            // either way.
            if !names_a_figure(name) {
                continue;
            }
            let identity = character_identity(name);
            // The same figure is often named by several rows. A later
            // non-default classification corrects an earlier grounded
            // default: the cast section is document-global evidence the
            // first row simply lacked (CodeRabbit #692 — first-wins alone
            // would freeze a default the document later refines). Among
            // differing non-default signals the first one wins,
            // deterministic; the reviewer corrects it in the Cast screen
            // (#678).
            if let Some(known) = characters
                .iter_mut()
                .find(|known| known.identity == identity)
            {
                if known.category == CharacterCategory::default()
                    && character.category != CharacterCategory::default()
                {
                    known.category = character.category;
                }
                continue;
            }
            characters.push(CharacterApplyPlan {
                ordinal,
                name: name.clone(),
                identity,
                category: character.category,
            });
        }

        // An outfit belongs to a figure of THIS row. Extraction already rejects
        // an unattributable outfit, so an unmatched name here means a preview
        // that never went through `verify_draft_outfits`: report it instead of
        // creating a look that has nothing to belong to.
        //
        // Pieces are numbered row-flat across every outfit of the row: two
        // figures may legitimately wear the same garment (`OP-Schuhe`), and a
        // per-outfit ordinal would collapse them onto one `piece` mapping row.
        //
        // The per-outfit start offset is computed from the IMMUTABLE preview,
        // before any decision or attribution filter. The ordinal IS the
        // idempotency key (`(preview_id, draft_ref, 'piece', ordinal)`), and
        // `derive_id` hashes it — so numbering only accepted, attributable
        // outfits would renumber every later outfit whenever the reviewer
        // accepts (or a retry re-derives) a different set: a re-apply that
        // accepts a previously rejected outfit would find the next outfit's
        // confirmed mapping row and bind THAT piece to this look, duplicating
        // the other one. The preview is immutable, so its own numbering is the
        // only stable key.
        let piece_offsets: Vec<usize> = draft
            .outfits
            .iter()
            .scan(0usize, |next, outfit| {
                let start = *next;
                *next += outfit
                    .pieces
                    .iter()
                    .filter(|piece| !piece.name.trim().is_empty())
                    .count();
                Some(start)
            })
            .collect();
        let mut outfits: Vec<OutfitApplyPlan> = Vec::with_capacity(draft.outfits.len());
        for (ordinal, outfit) in draft.outfits.iter().enumerate() {
            if !mapping.outfit_accepted(ordinal) {
                continue;
            }
            let identity = character_identity(&outfit.character_name);
            let Some(character) = characters.iter().find(|known| known.identity == identity) else {
                plan.unapplied_outfits.push(UnappliedOutfit {
                    draft_ref: draft_ref.clone(),
                    ordinal,
                    character_name: outfit.character_name.clone(),
                    name: outfit.name.clone(),
                    reason: UnappliedOutfitReason::CharacterNotPlanned,
                    detail: None,
                });
                continue;
            };
            // Pass 2 continuation (design D3): this row creates NOTHING — the
            // look already exists in the source row and the apply only adds the
            // beat. The source is resolved here, from the immutable preview, so
            // the worker dispatches against a mapping key it never re-derives.
            let continuation = if outfit.origin.is_continuation() {
                // A continuation's source lives in its provenance; a missing one
                // is reported, never guessed.
                let source = outfit
                    .provenance
                    .as_ref()
                    .and_then(DraftOutfitProvenance::continuation_source);
                if let Some(continuation) = source.and_then(|(source_draft_ref, _)| {
                    resolve_continuation(preview, source_draft_ref, &identity)
                }) {
                    Some(continuation)
                } else {
                    let source_draft_ref = source
                        .map_or_else(|| "<missing>".to_owned(), |(source, _)| source.to_owned());
                    plan.unapplied_outfits.push(UnappliedOutfit {
                        draft_ref: draft_ref.clone(),
                        ordinal,
                        character_name: outfit.character_name.clone(),
                        name: outfit.name.clone(),
                        reason: UnappliedOutfitReason::ContinuityUnresolved,
                        detail: Some(format!(
                            "source row {source_draft_ref} carries no outfit for this figure"
                        )),
                    });
                    continue;
                }
            } else {
                None
            };
            let mut next_piece_ordinal = piece_offsets[ordinal];
            let pieces = if continuation.is_some() {
                // A continued look owns no garments of its own.
                Vec::new()
            } else {
                outfit
                    .pieces
                    .iter()
                    .filter(|piece| !piece.name.trim().is_empty())
                    .map(|piece| {
                        let piece_ordinal = next_piece_ordinal;
                        next_piece_ordinal += 1;
                        PieceApplyPlan {
                            ordinal: piece_ordinal,
                            outfit_ordinal: ordinal,
                            name: piece.name.trim().to_owned(),
                            category_id: resolve_category(
                                categories,
                                piece.category_hint.as_deref(),
                            ),
                            category_hint: piece.category_hint.clone(),
                            notes: piece
                                .description
                                .as_deref()
                                .map(str::trim)
                                .filter(|text| !text.is_empty())
                                .map(str::to_owned),
                        }
                    })
                    .collect()
            };
            outfits.push(OutfitApplyPlan {
                ordinal,
                character_identity: character.identity.clone(),
                character_name: character.name.clone(),
                name: outfit.name.trim().to_owned(),
                notes: outfit
                    .notes
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned),
                source_quote: outfit.source_quote.clone(),
                pieces,
                continuation,
                beat_ordinal: beat_ordinals
                    .get(&(index, ordinal))
                    .copied()
                    .unwrap_or_default(),
                from_continuity_selection: false,
            });
        }

        // ── Reviewer-resolved wardrobe gaps ──
        // A gap has no extracted outfit, so the reviewer's pick synthesizes the
        // row. Its address is NOT a rank among the selections — that shifts when
        // the reviewer adds or drops another selection of the same row. The
        // figure's position in the draft's own character list is immutable and
        // unique per figure within the row, and the synthetic rows carry their
        // own mapping kinds, so they can never collide with an extracted row.
        for selection in continuations.get(&index).into_iter().flatten().copied() {
            let identity = selection.character_identity.clone();
            let resolved: Option<(String, String, Option<ContinuationPlan>)> = match selection
                .candidate
            {
                OutfitContinuityCandidate::Continued => {
                    super::continuity::prior_outfit(preview, index, &identity).and_then(|prior| {
                        let source_ref = draft_row_ref(prior.scene, prior.scene_index);
                        resolve_continuation(preview, &source_ref, &identity).map(|plan| {
                            (
                                prior.outfit.name.trim().to_owned(),
                                prior.outfit.source_quote.clone(),
                                Some(plan),
                            )
                        })
                    })
                }
                OutfitContinuityCandidate::Inferred => super::continuity::context_look_name(draft)
                    .map(|name| (name, String::new(), None)),
            };
            // The figure's position in the draft's own character list — the
            // immutable address of a request-carried row.
            let draft_ordinal = characters
                .iter()
                .find(|known| known.identity == identity)
                .map_or_default(|known| known.ordinal);
            let Some((name, source_quote, continuation)) = resolved else {
                plan.unapplied_outfits.push(UnappliedOutfit {
                    draft_ref: draft_ref.clone(),
                    ordinal: draft_ordinal,
                    character_name: identity,
                    name: String::new(),
                    reason: UnappliedOutfitReason::ContinuityUnresolved,
                    detail: Some(
                        "the selected candidate is no longer derivable from the preview".to_owned(),
                    ),
                });
                continue;
            };
            let Some(character) = characters.iter().find(|known| known.identity == identity) else {
                plan.unapplied_outfits.push(UnappliedOutfit {
                    draft_ref: draft_ref.clone(),
                    ordinal: draft_ordinal,
                    character_name: identity,
                    name,
                    reason: UnappliedOutfitReason::CharacterNotPlanned,
                    detail: None,
                });
                continue;
            };
            outfits.push(OutfitApplyPlan {
                ordinal: draft_ordinal,
                character_identity: character.identity.clone(),
                character_name: character.name.clone(),
                name,
                notes: None,
                source_quote,
                pieces: Vec::new(),
                continuation,
                beat_ordinal: draft_ordinal,
                from_continuity_selection: true,
            });
        }

        plan.scenes.push(SceneApplyPlan {
            draft_ref,
            episode,
            shooting_day,
            // Issue #722: the row's hybrid scene score becomes the applied
            // scene's `SceneSource::AiExtracted.confidence` — `None` stays
            // honest `None` (no decision model / failed scoring pass).
            confidence: draft.scene_score,
            scene,
            characters,
            outfits,
        });
    }
    // Issue #677 (CodeRabbit #692): the same figure is often named by several
    // rows, and the cast section is document-global evidence. Reconcile the
    // per-row classifications preview-wide by identity: a later non-default
    // signal corrects an earlier grounded default; among differing
    // non-default signals the first one wins — deterministic, and the
    // reviewer corrects it in the Cast screen (#678). The dispatch reads the
    // plan, so the reconciled category is what every row's figure gets.
    let mut resolved_categories: std::collections::HashMap<String, CharacterCategory> =
        std::collections::HashMap::new();
    for scene in &plan.scenes {
        for character in &scene.characters {
            let entry = resolved_categories
                .entry(character.identity.clone())
                .or_insert(character.category);
            if *entry == CharacterCategory::default()
                && character.category != CharacterCategory::default()
            {
                *entry = character.category;
            }
        }
    }
    for scene in &mut plan.scenes {
        for character in &mut scene.characters {
            if let Some(category) = resolved_categories.get(&character.identity) {
                character.category = *category;
            }
        }
    }

    Ok(plan)
}

/// Record the preview's continuity gaps for the plan's completeness report
/// (issue #1045): the offered candidate kinds plus whether the request resolved
/// the gap.
///
/// The candidate list comes from [`super::continuity::continuity_candidates`] —
/// the same derivation `validate_continuity_selections` accepts a selection
/// against — so the report can never advertise a candidate the apply would
/// refuse. `resolved` is read off the validated selection map rather than the
/// raw request, so a selection the gate rejected can never be reported as a
/// resolution.
fn offered_continuity_gaps(
    preview: &ScriptContext,
    resolved: &HashMap<usize, Vec<&OutfitContinuitySelection>>,
) -> Vec<OfferedContinuityGap> {
    let gaps = super::continuity::undressed_cast_gaps(preview);
    let mut offered = Vec::with_capacity(gaps.len());
    // Sweep in scene order so each figure's most recent EARLIER dressed row is
    // known in O(1) — the same prior `validate_continuity_selections` computes,
    // kept as a sweep for the same reason (a per-gap scan is quadratic on the
    // corpus' ~150 gaps).
    let mut dressed: HashMap<String, (usize, usize)> = HashMap::new();
    let mut scene_cursor = 0usize;
    for gap in &gaps {
        while scene_cursor < gap.scene_index {
            for (outfit_index, outfit) in preview.scenes[scene_cursor].outfits.iter().enumerate() {
                dressed.insert(
                    character_identity(&outfit.character_name),
                    (scene_cursor, outfit_index),
                );
            }
            scene_cursor += 1;
        }
        let prior = dressed
            .get(&gap.character_identity)
            .map(
                |(scene_index, outfit_index)| super::continuity::PriorOutfit {
                    scene_index: *scene_index,
                    scene: &preview.scenes[*scene_index],
                    outfit: &preview.scenes[*scene_index].outfits[*outfit_index],
                },
            );
        let candidates =
            super::continuity::continuity_candidates(gap, prior, &preview.scenes[gap.scene_index])
                .into_iter()
                .map(|candidate| {
                    if candidate.origin.is_continuation() {
                        OutfitContinuityCandidate::Continued
                    } else {
                        OutfitContinuityCandidate::Inferred
                    }
                })
                .collect();
        offered.push(OfferedContinuityGap {
            scene_index: gap.scene_index,
            draft_ref: gap.draft_ref.clone(),
            scene_number: gap.scene_number,
            character_identity: gap.character_identity.clone(),
            character_name: gap.character_name.clone(),
            candidates,
            resolved: resolved.get(&gap.scene_index).is_some_and(|selections| {
                selections
                    .iter()
                    .any(|selection| selection.character_identity == gap.character_identity)
            }),
        });
    }
    offered
}

/// One outfit beat slot of a figure's lane: the outfit in plan order plus
/// its PER-FIGURE position, which is what the `scene_outfit_beat` mapping
/// rows are addressed by (issue #546 §5.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutfitBeatSlot<'a> {
    /// Position of this outfit among the figure's beats of the row,
    /// 0..n-1 in plan order — deliberately NOT the row-flat `ordinal`, which
    /// two figures would collide on.
    pub per_figure_order: usize,
    pub outfit: &'a OutfitApplyPlan,
}

/// One figure's lane of the scene-apply chain: the figure itself plus its
/// outfit beats, filtered from the row's flat outfit list (issue #546
/// §5.8). Pure re-grouping — no extraction behaviour, no LLM call.
#[derive(Debug, Clone)]
pub struct SceneBeatLane<'a> {
    pub character: &'a CharacterApplyPlan,
    /// The figure's outfits of this row, plan order kept, numbered per
    /// figure 0..n-1. An outfit whose identity matches no figure of the row
    /// never appears in any lane — [`ScriptApplyPlan::unapplied_outfits`]
    /// already reported it at plan time.
    pub beats: Vec<OutfitBeatSlot<'a>>,
}

/// Re-group a draft row's flat outfit list into per-figure beat lanes.
///
/// The extraction produces `outfits` flat across all figures with the
/// ordinal as a PER-SCENE position, while `AddOutfitBeat` orders per figure
/// (aggregate-computed `max + 1`) and the beat mapping rows need a
/// collision-free per-figure address. This function is the single place
/// that defines the mapping between the two: filter the row's outfits by
/// the lane figure's identity, keep the plan order, number 0..n-1 per
/// figure.
pub fn scene_beat_lanes(row: &SceneApplyPlan) -> Vec<SceneBeatLane<'_>> {
    row.characters
        .iter()
        .map(|character| {
            let mut per_figure_order = 0usize;
            let beats = row
                .outfits
                .iter()
                .filter(|outfit| outfit.character_identity == character.identity)
                .map(|outfit| {
                    let slot = OutfitBeatSlot {
                        per_figure_order,
                        outfit,
                    };
                    per_figure_order += 1;
                    slot
                })
                .collect();
            SceneBeatLane { character, beats }
        })
        .collect()
}

/// Deterministic, unique and document-traceable reference for a preview row.
///
/// The model's own `draft_ref` is deliberately **not** trusted. Observed live
/// on a 93-page German production script: 55 of 131 preview rows carried an
/// invented placeholder (`scene_1`, `scene_2`, …), and those placeholders are
/// reused across chunks. The apply step resolves a row against its mapping with
/// `mappings.find(|m| m.draft_ref == draft_ref)`, so a repeated reference makes
/// several preview rows resolve to the SAME decision — a silent correctness
/// bug, not a cosmetic one.
///
/// The reference is therefore built from facts the server already owns: the
/// chunk's real heading (which `extract_scenes` read out of the document) and a
/// globally unique scene ordinal. The first scene of a chunk carries the bare
/// heading; further scenes split out of the same chunk are numbered, so
/// multi-scene chunks stay distinguishable without inventing a syntax the
/// model has to guess.
pub fn stable_draft_ref(
    scene_ordinal: usize,
    chunk_heading: &str,
    index_in_chunk: usize,
) -> String {
    let base = format!("{scene_ordinal}. {}", chunk_heading.trim());
    if index_in_chunk == 0 {
        base
    } else {
        format!("{base} ({})", index_in_chunk + 1)
    }
}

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
struct ScanOutcome {
    chunks: Vec<SceneChunk>,
    block_number: Option<i32>,
    /// The block each chunk's heading came from, in chunk order (pre-merge: a
    /// merged duplicate keeps both anchors, because both blocks *were* chunk
    /// starts — the plan pins where cuts happen, not how many rows survive).
    anchors: Vec<BlockAnchor>,
    /// Per chunk: whether the day in effect was STATED for that scene (a marker on
    /// its heading line, a page/group header since the previous scene, or a
    /// trailing day column) rather than INHERITED from the scenes before it
    /// (issue #1023 review). The index alignment needs the distinction: it may
    /// re-date an inherited day, but never one the body states for the scene.
    day_stated: Vec<bool>,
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
fn scan_zoned_lines(lines: &[ZonedLine<'_>], index: &[SceneIndexEntry]) -> ScanOutcome {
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

/// One entry of a `SceneIndex` page: the scene the document itself lists,
/// together with the context its row states (issue #959).
///
/// The index is the document's own manifest — it names the scenes that must
/// follow and, in the `SCRIPT REPORT` layout, the shooting day and episode each
/// belongs to. Both facts stay PER ENTRY, so the body scan and the reconciliation
/// can use them without ever merging text across the zone boundary (ADR-041
/// `D3`).
#[derive(Debug, Clone, PartialEq)]
struct SceneIndexEntry {
    /// The full leading scene label (`"1"`, `"12A"`) — the same identity the
    /// duplicate merge and the reconciliation use.
    label: String,
    /// The heading the index prints for this scene, verbatim (issue #1023).
    /// The ordered alignment compares it against the body heading, which is the
    /// only way a body heading that carries no number of its own can be
    /// identified (`I/T - KLINIKUM / OP / WASCHRAUM` states no scene number).
    heading: String,
    /// The episode in effect on the entry's line
    /// ([`DraftEpisode::group_key`]). A genuinely unscoped index leaves this
    /// `None`, which then matches on the label alone.
    episode: Option<String>,
    /// The day column the index assigns to this scene (`"Tag 1"`), when it
    /// states one.
    day: Option<DraftShootingDay>,
}

impl SceneIndexEntry {
    /// Whether this entry describes the scene `label` in `episode`.
    ///
    /// The episode only has to agree when the index actually SCOPES the entry:
    /// an unscoped index (`None`) matches on the label alone, exactly like the
    /// duplicate merge's own key does.
    fn matches(&self, label: &str, episode: Option<&str>) -> bool {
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
struct SceneIndex {
    entries: Vec<SceneIndexEntry>,
    findings: Vec<String>,
    /// How many scenes the index DECLARES. Not `entries.len()` on a degraded
    /// read: a numeric column whose headings could not be read still states the
    /// document's scene count, and that count is what the reviewer's
    /// "detected vs produced" comparison needs.
    declared: usize,
}

impl SceneIndex {
    /// The uncertainties the read itself produced. A `FieldAmbiguity` is
    /// blocking, so a half-read index cannot reach an apply unnoticed.
    fn uncertainties(&self) -> Vec<Uncertainty> {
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
fn scene_index_entries(lines: &[ZonedLine<'_>]) -> SceneIndex {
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
fn index_page_numbers(lines: &[ZonedLine<'_>]) -> Vec<u32> {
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
struct IndexHeading {
    text: String,
    day: Option<DraftShootingDay>,
}

/// The two-block rows ONE index page printed (issue #1030).
///
/// The label column and the heading column stay separate PER PAGE, so a page whose
/// number column is a row short cannot shift the pairing of the pages after it.
struct IndexColumnsPage {
    page: u32,
    labels: Vec<(String, Option<String>)>,
    headings: Vec<IndexHeading>,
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
fn index_page_group(groups: &mut Vec<IndexColumnsPage>, page: u32) -> Option<usize> {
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
fn index_columns(lines: &[ZonedLine<'_>]) -> Vec<IndexColumnsPage> {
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
fn split_index_headings(line: &str) -> Vec<&str> {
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
const INDEX_HEADING_CANDIDATE_LIMIT: usize = 512;

/// Whether the detector's leading-label strip would CONSUME this character — the
/// `1.` / `12 -` / leader (`---…`, `……`) run, including the Word→PDF dash and space
/// look-alikes [`normalize_for_heading_detection`] folds.
fn is_strippable_prefix_char(ch: char) -> bool {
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
fn heading_start_offset(line: &str, offset: usize, run_end: usize) -> usize {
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
fn leader_start_offset(line: &str, from: usize, offset: usize) -> usize {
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
fn strippable_run_end(line: &str, from: usize) -> usize {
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
fn heading_window(line: &str, offset: usize, run_end: usize) -> &str {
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
fn trailing_day_marker(line: &str) -> Option<DraftShootingDay> {
    trailing_day_marker_words(line).map(|(day, _width)| day)
}

/// The trailing day column of `line` together with HOW MANY words it occupies (1 for the
/// glued `Tag2`, 2 for `Tag 2` / `Day 1` / `Drehtag 3`), or `None`.
///
/// A marker is complete only when its token(s) glue to the marker's own label, so
/// `Tag2abc`, `Tag 2 war schlimm.` and a heading word that merely precedes a marker
/// (`OP Tag2` → `Tag2` alone) resolve correctly (issue #1023 review).
fn trailing_day_marker_words(line: &str) -> Option<(DraftShootingDay, usize)> {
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
fn standalone_scene_label(line: &str) -> Option<String> {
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
fn inline_index_entries(lines: &[ZonedLine<'_>]) -> Vec<(u32, SceneIndexEntry)> {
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
fn index_day_for<'a>(
    index: &'a [SceneIndexEntry],
    label: &str,
    episode: Option<&str>,
) -> Option<&'a DraftShootingDay> {
    index
        .iter()
        .find(|entry| entry.matches(label, episode))
        .and_then(|entry| entry.day.as_ref())
}

/// The uncertainty field an index/body mismatch is reported under (issue #959).
///
/// The same string a model-raised scene-number doubt uses, so both land under
/// one key in the review panel and in the `(scene_index, field)` acknowledgement.
pub const UNCERTAINTY_FIELD_SCENE_NUMBER: &str = "scene_number";

/// Compare the `SceneIndex` manifest against the labels the body produced.
///
/// Exact set equality is the only accepted outcome: a scene the index lists but
/// the body does not contain (or the reverse) is a scene-count drift, which used
/// to reach the reviewer as an unexplained shortfall. Each mismatch becomes a
/// targeted `FieldAmbiguity` naming the label; no text is ever merged across the
/// zone boundary to make the numbers agree (ADR-041 `D3`).
///
/// The comparison is EPISODE-AWARE: two episodes can both list a scene `1`, and a
/// label-only comparison would call the pair reconciled as soon as one of them
/// exists (CodeRabbit review). An index that scopes no episode still matches on
/// the label alone.
///
/// When the body produced scenes but NO numbered heading, no label can be
/// compared at all. That case is reported once, as one document-level finding,
/// instead of passing silently (a listed scene would otherwise look "present") or
/// repeating the same sentence per index row.
///
/// The comparison is ONE-TO-ONE, not membership (issue #1032): one entry identifies
/// one body scene, one body scene is identified by one entry. Membership let a
/// single unscoped row answer for every chunk printing its label, so a preview with
/// a doubled scene looked reconciled.
fn scene_index_uncertainties(index: &[SceneIndexEntry], chunks: &[SceneChunk]) -> Vec<Uncertainty> {
    if index.is_empty() {
        return Vec::new();
    }
    let actual: Vec<BodyScene> = chunks
        .iter()
        .filter(|chunk| chunk.scene_number.is_some())
        .filter_map(|chunk| {
            leading_scene_label(&chunk.heading).map(|label| BodyScene {
                row: chunk.index,
                heading: chunk.heading.clone(),
                heading_key: scene_heading_key(&chunk.heading),
                label,
                episode: chunk.episode.as_ref().and_then(DraftEpisode::group_key),
            })
        })
        .collect();
    if actual.is_empty() {
        if chunks.is_empty() {
            return Vec::new();
        }
        return vec![Uncertainty {
            scene_index: 0,
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "the scene index lists {} scene(s) but no script-body heading states a scene \
                 number, so the scene list could not be reconciled",
                index.len()
            ),
            suggested_value: None,
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        }];
    }
    // Label-only view for placing a finding next to the row a reviewer looks at.
    let placed: Vec<(usize, String)> = actual
        .iter()
        .map(|scene| (scene.row, scene.label.clone()))
        .collect();
    let assignment = assign_one_to_one(index, &actual);
    let mut used = vec![false; index.len()];
    for entry_position in assignment.iter().flatten() {
        used[*entry_position] = true;
    }
    let mut uncertainties: Vec<Uncertainty> = Vec::new();
    for (entry_position, entry) in index.iter().enumerate() {
        if used[entry_position] {
            continue;
        }
        uncertainties.push(Uncertainty {
            // Attach the finding to the row the reviewer would look at for the
            // gap: the first body scene that sorts AFTER the missing one, so a
            // missing scene 18 is reported next to scene 19 rather than at row 0.
            scene_index: nearest_chunk_index(&entry.label, &placed),
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "scene {} is listed in the scene index but missing from the script body",
                entry.label
            ),
            suggested_value: Some(entry.label.clone()),
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
    }
    // A label match is not an identity match (issue #1033). The index and the body can
    // print ONE number over two DIFFERENT places, and on this path — a body that
    // numbers every heading never reaches the ordered alignment — the label was the
    // whole comparison, so the pair counted as reconciled and the preview shipped a
    // scene with a place the document never bound to that number. The heading key is
    // the layout-free comparison form, so a disagreement BOTH sides state is a
    // blocking finding naming both headings; a side that states no key (a bare `1`
    // row) agrees with nothing and reports nothing.
    for (position, scene) in actual.iter().enumerate() {
        let Some(entry) = assignment
            .get(position)
            .copied()
            .flatten()
            .and_then(|entry_position| index.get(entry_position))
        else {
            continue;
        };
        let entry_key = scene_heading_key(&entry.heading);
        if entry_key.is_empty()
            || scene.heading_key.is_empty()
            || heading_keys_agree(&entry_key, &scene.heading_key)
        {
            continue;
        }
        uncertainties.push(Uncertainty {
            scene_index: scene.row,
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "the script body heading {:?} and the scene index heading {:?} state different \
                 places for scene {}",
                scene.heading, entry.heading, scene.label
            ),
            suggested_value: Some(scene.label.clone()),
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
    }
    let mut labeled_but_consumed = false;
    for (position, scene) in actual.iter().enumerate() {
        if assignment[position].is_some() {
            continue;
        }
        // One entry identifies ONE body scene (issue #1032), so every unmatched body
        // scene is named PER ROW — including the one whose label the index DOES list,
        // because every row listing it already identifies another body scene. Leaving
        // that row to the count check below reported a drift only against the OTHER
        // side (`scene 2 is listed in the scene index but missing from the script
        // body`) and pointed the reviewer at the wrong scene (issue #1032 review). The
        // note is the same one `align_chunks_to_index` emits for the identical case on
        // the authoritative path, so both paths name the row the same way.
        if index
            .iter()
            .any(|entry| entry.matches(&scene.label, scene.episode.as_deref()))
        {
            labeled_but_consumed = true;
        }
        uncertainties.push(Uncertainty {
            scene_index: scene.row,
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "scene {} appears in the script body but not in the scene index",
                scene.label
            ),
            suggested_value: Some(scene.label.clone()),
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
    }
    // A chunk with NO scene number is invisible to both loops above — they compare
    // LABELS — so a mixed body (numbered chunks plus one unnumbered row) used to
    // reach the reviewer as a scene without an identity and without a doubt (issue
    // #1023 review). The all-unnumbered body is already covered once, by the
    // document-level finding above; here every remaining row is named.
    for chunk in chunks {
        if chunk.scene_number.is_some() {
            continue;
        }
        uncertainties.push(Uncertainty {
            scene_index: chunk.index,
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "scene {:?} carries no scene number: the scene index could not be aligned to it",
                chunk.heading
            ),
            suggested_value: None,
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
    }
    // Membership is not CARDINALITY (issue #1023 review): one unscoped index entry
    // answers `entry.matches` for EVERY body chunk that prints that label. The
    // assignment above names each unmatched row, but a per-row note cannot show the
    // SIZE of the drift, so the document-level count keeps its place when the totals
    // differ and the loops explained nothing — and it stays when an unmatched row's
    // label was consumed by another row (issue #1032 review): that IS a multiplicity
    // difference, and dropping the count there left the reviewer with the other side's
    // note only.
    if (uncertainties.is_empty() || labeled_but_consumed) && index.len() != chunks.len() {
        uncertainties.push(Uncertainty {
            scene_index: 0,
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "the scene index lists {} scene(s) but the script body produced {} scene(s)",
                index.len(),
                chunks.len()
            ),
            suggested_value: None,
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
    }
    uncertainties
}

/// One body scene the index reconciliation can compare (issue #1032): the row a
/// finding is placed at, the label the body prints, the episode the scene belongs
/// to, and the heading key that breaks a tie between two index rows of one label.
struct BodyScene {
    row: usize,
    label: String,
    episode: Option<String>,
    /// The heading as the body prints it, so a finding can NAME both sides
    /// (issue #1033).
    heading: String,
    heading_key: String,
}

/// The one-to-one assignment of body scenes to index entries (issue #1032).
///
/// Membership is not an assignment: [`SceneIndexEntry::matches`] answers "may this
/// entry describe a scene with this label", so ONE entry answered it for EVERY chunk
/// that printed that label — two chunks carrying scene `1` in two episodes both
/// looked reconciled against the single row the document lists. This returns, per
/// body scene, the ONE entry that identifies it; every entry is handed out at most
/// once, and `None` is a scene the index does not identify.
///
/// A pair is compatible when [`SceneIndexEntry::matches`] accepts it: the label is
/// the primary key and the episode scope must agree. The heading key only breaks a
/// tie between the rows printing the same label (closed decision of issue #1032) —
/// the strict heading comparison is issue #1033's subject.
///
/// The assignment is a MAXIMUM bipartite matching (augmenting paths), not a first
/// fit: a greedy pass would hand the UNSCOPED row of scene `1` to the episode-1 chunk
/// and then report a drift for the episode-2 chunk that the scoped row still fits —
/// and every unmatched pair here is a BLOCKING finding.
fn assign_one_to_one(index: &[SceneIndexEntry], scenes: &[BodyScene]) -> Vec<Option<usize>> {
    // Only the rows printing the scene's own label can identify it, so the candidate
    // lists stay as small as a real index (one row per label) instead of rescanning
    // the whole index per scene.
    let mut by_label: HashMap<&str, Vec<usize>> = HashMap::new();
    for (position, entry) in index.iter().enumerate() {
        by_label
            .entry(entry.label.as_str())
            .or_default()
            .push(position);
    }
    let entry_keys: Vec<String> = index
        .iter()
        .map(|entry| scene_heading_key(&entry.heading))
        .collect();
    let candidates: Vec<Vec<usize>> = scenes
        .iter()
        .map(|scene| {
            let mut compatible: Vec<usize> = by_label
                .get(scene.label.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|position| {
                    index
                        .get(*position)
                        .is_some_and(|entry| entry.matches(&scene.label, scene.episode.as_deref()))
                })
                .collect();
            // The heading key breaks the tie: the row the body repeats is tried first.
            compatible.sort_by_key(|position| {
                !entry_keys
                    .get(*position)
                    .is_some_and(|key| heading_keys_agree(key, &scene.heading_key))
            });
            compatible
        })
        .collect();
    let mut entry_of_scene: Vec<Option<usize>> = vec![None; scenes.len()];
    let mut scene_of_entry: Vec<Option<usize>> = vec![None; index.len()];
    for scene in 0..scenes.len() {
        let mut visited = vec![false; index.len()];
        augment_assignment(
            scene,
            &candidates,
            &mut entry_of_scene,
            &mut scene_of_entry,
            &mut visited,
        );
    }
    entry_of_scene
}

/// Give `scene` an entry, re-routing the scenes that already hold its candidates
/// along their own alternatives (augmenting path, issue #1032). Returns whether an
/// entry was found for `scene`.
fn augment_assignment(
    scene: usize,
    candidates: &[Vec<usize>],
    entry_of_scene: &mut [Option<usize>],
    scene_of_entry: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    let Some(entries) = candidates.get(scene) else {
        return false;
    };
    for entry in entries {
        if visited.get(*entry).copied().unwrap_or(true) {
            continue;
        }
        if let Some(slot) = visited.get_mut(*entry) {
            *slot = true;
        }
        let taken_by = scene_of_entry.get(*entry).copied().flatten();
        let assignable = match taken_by {
            None => true,
            Some(other) => {
                augment_assignment(other, candidates, entry_of_scene, scene_of_entry, visited)
            }
        };
        if !assignable {
            continue;
        }
        if let Some(slot) = entry_of_scene.get_mut(scene) {
            *slot = Some(*entry);
        }
        if let Some(slot) = scene_of_entry.get_mut(*entry) {
            *slot = Some(scene);
        }
        return true;
    }
    false
}

/// Whether an index row and a body heading state the SAME heading key (issue
/// #1032; compared in the folded form since issue #1033). A side that states no
/// key agrees with nothing.
fn heading_keys_agree(entry_key: &str, body_key: &str) -> bool {
    !entry_key.is_empty() && folded_heading_key(entry_key) == folded_heading_key(body_key)
}

/// The comparison form of a heading key (issue #1033).
///
/// [`scene_heading_key`] folds the layout that sits AROUND the words: the label,
/// the day column, the invisible Word→PDF look-alikes, and the whitespace runs.
/// The typography BETWEEN two words survives it, and the index and the body spell
/// that one differently — the index joins set fragments with `+` where the body
/// prints `/`, and a wrapped slug carries whitespace where the other side carries
/// a separator. None of those changes WHICH place a heading names, so the
/// comparison folds all three into one separator and drops the padding around it.
/// The words stay verbatim, so two genuinely different sets never compare equal.
fn folded_heading_key(key: &str) -> String {
    key.split(|c: char| c.is_whitespace() || c == '+' || c == '/')
        .filter(|fragment| !fragment.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// The index of the first scene chunk that sorts after `label`, else the last
/// chunk's index (a missing scene past the end belongs next to the last row).
fn nearest_chunk_index(label: &str, actual: &[(usize, String)]) -> usize {
    let wanted = scene_label_order(label);
    actual
        .iter()
        .find(|(_, found)| scene_label_order(found) > wanted)
        .map(|(index, _)| *index)
        .or_else(|| actual.last().map(|(index, _)| *index))
        .unwrap_or(0)
}

/// Total order of document scene labels: the numeric part first, then the letter
/// suffix, so `9 < 12 < 12A` (a plain string comparison would put `12` before `9`).
fn scene_label_order(label: &str) -> (u32, &str) {
    let digits: String = label.chars().take_while(char::is_ascii_digit).collect();
    let number = digits.parse::<u32>().unwrap_or(u32::MAX);
    (number, &label[digits.len()..])
}

/// The comparison key of a scene heading (issue #1023).
///
/// The index and the body print the SAME place in two different typographical
/// conventions — the index joins the slug fragments with `+` where the body uses
/// `/`, wraps a long slug onto a second line, and prints a day column next to the
/// heading — so identity cannot be a byte comparison. Folding is deliberately
/// limited to layout: the leading scene label goes (one side states it, the other
/// does not), the day column goes, invisible Word→PDF look-alikes fold, and every
/// whitespace run collapses. Word content stays verbatim, so two genuinely
/// different sets never compare equal.
#[must_use]
pub fn scene_heading_key(line: &str) -> String {
    let normalized = normalize_for_heading_detection(line);
    let stripped = strip_leading_scene_label(normalized.trim());
    let mut words: Vec<&str> = stripped.split_whitespace().collect();
    // The day column is stripped with the SAME parser the index uses, so every spelling
    // it accepts (`Tag 2`, `Tag2`, `Day 1`, `Drehtag 3`) leaves the key — a key that only
    // knew `Tag` left those index rows unreconcilable with the body (issue #1023 review).
    // A heading whose text merely contains a day word (`DAY SHIFT`) is untouched, because
    // only a COMPLETE trailing marker counts.
    loop {
        // Prefer the TWO-word reading (`Tag 2`), fall back to the glued one (`Tag2`); the
        // width tells how many words the column occupies.
        let width = if words.len() >= 2 {
            let candidate = format!(
                "{} {}",
                words[words.len().saturating_sub(2)],
                words[words.len().saturating_sub(1)]
            );
            trailing_day_marker_words(&candidate).map(|(_, width)| width)
        } else {
            None
        }
        .or_else(|| {
            words
                .last()
                .and_then(|word| trailing_day_marker_words(word))
                .map(|(_, width)| width)
        });
        let Some(width) = width else {
            break;
        };
        for _ in 0..width {
            words.pop();
        }
        if words.is_empty() {
            break;
        }
    }
    words.join(" ").to_ascii_uppercase()
}

/// Upper bound on the cells an LCS table may allocate (issue #1023). The index
/// and the body are both ≤ the chunk ceiling (128 by default), so a real script
/// stays far below it; a document with thousands of headings on both sides is
/// NOT aligned at all instead of allocating the quadratic table (the caller then
/// reports the drift, exactly as it does when no heading matches).
const INDEX_ALIGNMENT_CELL_BUDGET: usize = 250_000;

/// The ordered alignment of body chunks against the document's scene index
/// (issue #1023).
struct IndexAlignment {
    /// Whether this alignment is the authoritative reconciliation for the
    /// document — i.e. the body headings stated no labels of their own, so the
    /// index is the only source of scene identity.
    authoritative: bool,
    /// Findings the alignment itself produced: a chunk the index does not list,
    /// and an index entry the body does not contain.
    findings: Vec<Uncertainty>,
}

/// Align the body chunks against the document's scene index and hand every
/// aligned chunk the identity the DOCUMENT states (issue #1023).
///
/// Why this exists: the `SCRIPT REPORT` scripts print the scene number as its own
/// block in the left margin, so a body heading is `I/T - KLINIKUM / OP /
/// WASCHRAUM` — no number anywhere on the line. The chunker therefore produced
/// `scene_number == None` for EVERY scene, the model filled the gap by guessing
/// (or invented extra rows), and the document's own scene list was never
/// consulted. Here the index — not the geometry, not the model — decides.
///
/// The alignment is ORDERED: both lists are in document order, so the longest
/// common subsequence over the normalized heading is the anchor set, and the gaps
/// between two anchors are paired positionally when both sides agree on how many
/// scenes they contain. That is what keeps a heading whose typography drifted
/// (`+` vs `/`) from breaking the whole run.
///
/// The day column follows the existing doctrine: the index fills a day only where
/// the body states none, so body truth stays authoritative.
fn align_chunks_to_index(
    chunks: &mut [SceneChunk],
    index: &[SceneIndexEntry],
    day_stated: &[bool],
) -> IndexAlignment {
    let heading_labels: Vec<Option<String>> = chunks
        .iter()
        .map(|chunk| leading_scene_label(&chunk.heading))
        .collect();
    if chunks.is_empty() || index.is_empty() || heading_labels.iter().all(Option::is_some) {
        return IndexAlignment {
            authoritative: false,
            findings: Vec::new(),
        };
    }
    // No single heading the index lists matches the body's own text: the two
    // lists cannot be shown to describe the same document, so NOTHING is
    // assigned. A positional guess would stamp the index's numbers onto scenes
    // whose headings the document never equated, and the caller's document-level
    // "could not be reconciled" finding is the honest answer instead of forty
    // per-row guesses.
    // The heading keys are computed ONCE: the alignment needs them, and so does the
    // report of a pair that was made by POSITION rather than by heading (issue #1023
    // review).
    let chunk_keys: Vec<String> = chunks
        .iter()
        .map(|chunk| scene_heading_key(&chunk.heading))
        .collect();
    let entry_keys: Vec<String> = index
        .iter()
        .map(|entry| scene_heading_key(&entry.heading))
        .collect();
    let Some(assignment) = ordered_alignment(chunks, index, &chunk_keys, &entry_keys) else {
        return IndexAlignment {
            authoritative: false,
            findings: Vec::new(),
        };
    };
    // An entry the index SCOPES to an episode identifies only a chunk of that episode
    // (issue #1023 review): the rule [`SceneIndexEntry::matches`] applies to a label,
    // applied here to a HEADING assignment — and to the positional gap pairs as well
    // as to the LCS anchors, because a gap pair is an assignment too. Without it a
    // heading the index prints twice in two episodes let the first episode's number
    // identify the second episode's scene, with no finding at all.
    //
    // The accepted pairs are computed ONCE, up front, because the `listed` check below
    // has to know every entry the WHOLE alignment consumes (issue #1032), not only the
    // ones the loop has already passed.
    let accepted: Vec<Option<usize>> = assignment
        .iter()
        .enumerate()
        .map(|(chunk_position, slot)| {
            slot.filter(|position| {
                index
                    .get(*position)
                    .is_some_and(|entry| entry_scopes_chunk(entry, &chunks[chunk_position]))
            })
        })
        .collect();
    // One entry identifies ONE chunk (issue #1032): the entries this alignment consumes
    // are taken, so a chunk that merely prints their label cannot be called "listed" by
    // them a second time.
    let mut used = vec![false; index.len()];
    for position in accepted.iter().flatten() {
        used[*position] = true;
    }
    let mut findings: Vec<Uncertainty> = Vec::new();
    for (chunk_position, slot) in accepted.iter().enumerate() {
        let chunk_episode = chunks[chunk_position]
            .episode
            .as_ref()
            .and_then(DraftEpisode::group_key);
        let Some(entry_position) = *slot else {
            // A chunk the index does not list is a finding — and that includes a
            // chunk that STATES its own label (issue #1023 review): letting an
            // assignment to an unnumbered chunk switch the label cross-check off
            // made a body heading (`99/A`) sit on an index row (`1/A`) with no
            // doubt, because the document-level reconciliation does not run once
            // the alignment is authoritative.
            let label = heading_labels[chunk_position].clone();
            let listed = label.as_deref().is_some_and(|label| {
                index.iter().enumerate().any(|(position, entry)| {
                    !used[position] && entry.matches(label, chunk_episode.as_deref())
                })
            });
            if !listed {
                findings.push(Uncertainty {
                    scene_index: chunk_position,
                    field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
                    note: match label {
                        Some(label) => format!(
                            "scene {label} appears in the script body but not in the scene index"
                        ),
                        None => format!(
                            "scene {:?} appears in the script body but not in the scene index",
                            chunks[chunk_position].heading
                        ),
                    },
                    suggested_value: None,
                    kind: UncertaintyKind::FieldAmbiguity,
                    candidates: Vec::new(),
                });
            }
            continue;
        };
        let entry = &index[entry_position];
        // A positional pair (equal-sized gap between two anchors) is the documented
        // bridge for an index row whose typography the key cannot reconcile — the index
        // prints SEVERAL set fragments in one row (`… / STRASSE + KLINIKUM / EINGANG +
        // EMPFANG + FLUR`) where the body prints one. Reporting every such pair as a
        // doubt fails the Golden Corpus contract on `292.pdf` (scene 3) and `294.pdf`
        // (scene 33), i.e. it would block real imports, so the assignment stands and the
        // doubts stay with the label checks above (which name a genuine disagreement).
        let chunk = &mut chunks[chunk_position];
        // A body heading that states a DIFFERENT number than the index lists for
        // the row it aligned with is a documented disagreement, not a silent
        // overwrite (issue #1023 review): the document is the authority for
        // identity, so two authorities that disagree must reach the reviewer.
        if let Some(label) = &heading_labels[chunk_position]
            && !entry.matches(label, chunk_episode.as_deref())
        {
            findings.push(Uncertainty {
                scene_index: chunk_position,
                field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
                note: format!(
                    "the script body heading states scene {label} where the scene index lists scene {}",
                    entry.label
                ),
                suggested_value: Some(entry.label.clone()),
                kind: UncertaintyKind::FieldAmbiguity,
                candidates: Vec::new(),
            });
        }
        if chunk.scene_number.is_none() {
            chunk.scene_number = leading_scene_number(&entry.label);
        }
        // The index fills the day of the scene it lists — and it REPLACES a day
        // the chunk only INHERITED from the scenes before it, because the index
        // states that scene's own day (issue #1023 review: an inherited `Tag 1`
        // used to block the `Tag 2` the index lists for the scene). A day the body
        // STATES for this scene still wins.
        let stated = day_stated.get(chunk_position).copied().unwrap_or(false);
        if let Some(day) = entry.day.as_ref()
            && (!stated || chunk.shooting_day.is_none())
        {
            chunk.shooting_day = Some(day.clone());
        }
    }
    for (entry_position, entry) in index.iter().enumerate() {
        if used[entry_position] {
            continue;
        }
        findings.push(Uncertainty {
            scene_index: placement_for_missing_entry(entry_position, &assignment, chunks.len()),
            field: UNCERTAINTY_FIELD_SCENE_NUMBER.to_owned(),
            note: format!(
                "scene {} is listed in the scene index but missing from the script body",
                entry.label
            ),
            suggested_value: Some(entry.label.clone()),
            kind: UncertaintyKind::FieldAmbiguity,
            candidates: Vec::new(),
        });
    }
    IndexAlignment {
        authoritative: true,
        findings,
    }
}

/// Whether this index entry may identify this chunk at all (issue #1023 review).
///
/// An entry the index SCOPES to an episode identifies only a chunk of that episode; an
/// unscoped entry (`None`) identifies either — the same rule
/// [`SceneIndexEntry::matches`] applies to a label, applied to a heading.
fn entry_scopes_chunk(entry: &SceneIndexEntry, chunk: &SceneChunk) -> bool {
    let episode = chunk.episode.as_ref().and_then(DraftEpisode::group_key);
    entry
        .episode
        .as_deref()
        .is_none_or(|scoped| Some(scoped) == episode.as_deref())
}

/// The chunk row a missing index entry belongs next to: the first chunk aligned
/// with a LATER entry, else the last row (a scene missing past the end belongs
/// next to the last one).
fn placement_for_missing_entry(
    entry_position: usize,
    assignment: &[Option<usize>],
    chunk_count: usize,
) -> usize {
    assignment
        .iter()
        .position(|assigned| assigned.is_some_and(|position| position > entry_position))
        .unwrap_or_else(|| chunk_count.saturating_sub(1))
}

/// One entry position per chunk, monotone by construction (issue #1023).
///
/// `None` means the two lists cannot be aligned without a guess, so the caller
/// must not assign anything.
fn ordered_alignment(
    chunks: &[SceneChunk],
    index: &[SceneIndexEntry],
    chunk_keys: &[String],
    entry_keys: &[String],
) -> Option<Vec<Option<usize>>> {
    // An index large enough to size the table past the budget cannot be VERIFIED:
    // pairing chunk N with entry N stamps the index's numbers (and days) onto
    // scenes whose headings the document never equated, and it marks the result
    // authoritative, which also suppresses the drift findings (issue #1023
    // review). "No alignment" is the honest answer. The default
    // `AI_IMPORT_MAX_CHUNKS_PER_SCRIPT` (128) rejects such a document after
    // extraction anyway; only an operator raising it can reach this branch.
    if chunks.len().saturating_mul(index.len()) > INDEX_ALIGNMENT_CELL_BUDGET {
        return None;
    }
    let mut assignment: Vec<Option<usize>> = vec![None; chunks.len()];
    // An anchor is a pair that shares BOTH the heading and the episode scope (issue
    // #1023 review): chasing a heading into another episode's row put a scene number
    // on a chunk that the filter downstream then had to reject as a pair of
    // contradictions.
    let anchors = longest_common_subsequence(chunks, index, chunk_keys, entry_keys);
    if anchors.is_empty() {
        return None;
    }
    let mut previous_chunk = 0usize;
    let mut previous_entry = 0usize;
    for (chunk_position, entry_position) in anchors
        .into_iter()
        .chain(std::iter::once((chunks.len(), index.len())))
    {
        let chunk_gap = chunk_position.saturating_sub(previous_chunk);
        let entry_gap = entry_position.saturating_sub(previous_entry);
        if chunk_gap == entry_gap {
            for offset in 0..chunk_gap {
                if let Some(slot) = assignment.get_mut(previous_chunk + offset) {
                    *slot = Some(previous_entry + offset);
                }
            }
        }
        if chunk_position < chunks.len() {
            assignment[chunk_position] = Some(entry_position);
        }
        previous_chunk = chunk_position + 1;
        previous_entry = entry_position + 1;
    }
    Some(assignment)
}

/// The longest common subsequence of two key lists, as `(left, right)` position
/// pairs (issue #1023). Bounded by [`INDEX_ALIGNMENT_CELL_BUDGET`] at the caller.
fn longest_common_subsequence(
    chunks: &[SceneChunk],
    index: &[SceneIndexEntry],
    left: &[String],
    right: &[String],
) -> Vec<(usize, usize)> {
    // Two positions are EQUAL only when the headings agree AND the entry's episode
    // scope admits the chunk (issue #1023 review).
    let equal = |i: usize, j: usize| {
        left.get(i)
            .zip(right.get(j))
            .zip(chunks.get(i).zip(index.get(j)))
            .is_some_and(|((left, right), (chunk, entry))| {
                left == right && entry_scopes_chunk(entry, chunk)
            })
    };
    let width = right.len() + 1;
    let mut table = vec![0_usize; (left.len() + 1) * width];
    for i in (0..left.len()).rev() {
        for j in (0..right.len()).rev() {
            table[i * width + j] = if equal(i, j) {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut anchors: Vec<(usize, usize)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < left.len() && j < right.len() {
        if equal(i, j) {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    anchors
}

/// The parser identifier the flat-text seam stamps on its synthetic document.
///
/// Deliberately distinct from every real `DocumentStructureExtractor`
/// fingerprint (`pdf-inspector-v1`, `docling-http-v1`; the retired Poppler
/// adapters used `poppler-spatial-v1` / `legacy-pdftotext-v1`):
/// the flat seam has no parser, and its plan must never look like one an adapter
/// produced.
const FLAT_TEXT_PARSER_FINGERPRINT: &str = "flat-text";

/// Merge chunks that carry the SAME document scene number (SCRIPT REPORT
/// format, found via the 294.pdf user import): these documents open with a
/// scene INDEX (every scene listed as `1    A/T - ORT` + `Tag 1`) BEFORE the
/// scene bodies, so the deterministic splitter creates one stub per index
/// entry PLUS one real chunk per body heading — the preview doubled every
/// scene. With the number now parsed from both occurrences (`pdftotext
/// -layout` keeps the number column on the heading line), a repeated number
/// is the same scene: merge into the FIRST occurrence (index order = number
/// order). Scenes without a document number (headings like `INT. ROOM - DAY`)
/// are never merged.
///
/// The merge key is **(document scene label, episode group key)**:
///
/// - The LABEL is the full leading scene identity — digits plus any
///   alphanumeric suffix up to the first whitespace (`12`, `12A`). Scripts
///   commonly use letter suffixes for inserted scenes; `12 I/T - KÜCHE` and
///   `12A I/T - FLUR` are DISTINCT scenes even though both carry the numeric
///   part 12 (CodeRabbit review: before this, the suffix chunk was folded
///   into the plain-number chunk and lost its preview row). Unnumbered
///   chunks (headings like `INT. ROOM - DAY`) are never merged.
/// - The EPISODE part is [`DraftEpisode::group_key`] — two episodes can both
///   contain a scene `1`, and merging across episodes would fold two
///   distinct scenes into one (CodeRabbit review: the second scene would
///   lose its model request and preview row). The group key also keeps
///   title-only markers (`Ep (Der Unfall)`) distinct from each other AND
///   from episode-less chunks, matching the doc contract.
///
/// When merging, the LONGER occurrence's body wins, but lines that appear
/// ONLY in the shorter one are preserved (the index entry may carry
/// metadata — e.g. its `Tag 3` day column — that the body occurrence lacks;
/// the model reads the merged text and would otherwise never see it).
///
/// The per-chunk "day stated" flags of [`ScanOutcome`] travel WITH the chunks
/// (a merged pair states the day when either of its occurrences did), so the
/// index alignment can keep telling an inherited day from a stated one.
fn merge_duplicate_scene_numbers(
    chunks: Vec<SceneChunk>,
    day_stated: &[bool],
) -> (Vec<SceneChunk>, Vec<bool>) {
    let mut merged: Vec<SceneChunk> = Vec::with_capacity(chunks.len());
    let mut merged_stated: Vec<bool> = Vec::with_capacity(chunks.len());
    // Key → index into `merged` (CodeRabbit review: the chunk-count limit is
    // checked only AFTER this merge, and the extractor accepts up to 20 MiB
    // of text — a crafted document with many distinct numbered headings must
    // not make this pre-validation pass quadratic).
    let mut indices: std::collections::HashMap<(Option<String>, Option<String>), usize> =
        std::collections::HashMap::new();
    for (position, chunk) in chunks.into_iter().enumerate() {
        // Full document label ("12", "12A"): a suffix is a distinct scene.
        // `scene_number` (the numeric part) stays the display/backfill field.
        let stated = day_stated.get(position).copied().unwrap_or(false);
        let label = leading_scene_label(&chunk.heading);
        let key = (
            label,
            chunk.episode.as_ref().and_then(DraftEpisode::group_key),
        );
        let existing_index = match &key {
            // Overflowing digit runs never parsed as a scene number and never
            // merged — keep that contract (`scene_number` is the parse gate).
            (Some(_), _) if chunk.scene_number.is_some() => indices.get(&key).copied(),
            _ => None,
        };
        if let Some(existing_index) = existing_index {
            let Some(existing) = merged.get_mut(existing_index) else {
                continue;
            };
            let (longer, shorter) = if chunk.text.len() >= existing.text.len() {
                (chunk.text.clone(), existing.text.clone())
            } else {
                (existing.text.clone(), chunk.text.clone())
            };
            let longer_lines: std::collections::HashSet<&str> = longer.lines().collect();
            let mut union: Vec<&str> = longer.lines().collect();
            for line in shorter.lines() {
                if !longer_lines.contains(&line) {
                    union.push(line);
                }
            }
            existing.text = union.join("\n");
            if existing.episode.is_none() {
                existing.episode = chunk.episode;
            }
            // The day: the occurrence that STATES it for this scene owns it,
            // even when the other occurrence carried a day it only INHERITED
            // (issue #1023 review — `is_none()` kept the inherited day while
            // the flag below then claimed the row stated it, freezing a wrong
            // day against the index). Otherwise the first KNOWN day stays.
            let existing_stated = merged_stated.get(existing_index).copied().unwrap_or(false);
            if stated && !existing_stated {
                if chunk.shooting_day.is_some() {
                    existing.shooting_day = chunk.shooting_day;
                }
            } else if existing.shooting_day.is_none() {
                existing.shooting_day = chunk.shooting_day;
            }
            if stated && let Some(slot) = merged_stated.get_mut(existing_index) {
                *slot = true;
            }
        } else {
            // Only labeled chunks are indexed — unnumbered chunks never
            // merge, so they need no lookup entry.
            if key.0.is_some() {
                indices.insert(key, merged.len());
            }
            merged.push(chunk);
            merged_stated.push(stated);
        }
    }
    for (index, chunk) in merged.iter_mut().enumerate() {
        chunk.index = index;
    }
    (merged, merged_stated)
}

/// A title-page episode entry: `(` + 1-4 digits + `)` + a quoted title —
/// the ARD/telenovela title-page convention (`(294) "Freundschaft"`, also
/// German low-9 quotes). The 1-4 digit cap mirrors [`episode_marker`]'s
/// number bound; the quote pair is required so a prose parenthesis ("(vgl.
/// 294)") never becomes an episode title.
fn title_page_entry(line: &str) -> Option<(i32, String)> {
    let open = line.find('(')?;
    let after_open = &line[open + 1..];
    let digits: String = after_open
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    let rest = &after_open[digits.len()..];
    let rest = rest.strip_prefix(")")?;
    let rest = rest.trim_start();
    for (open_q, close_q) in [
        ('"', '"'),
        ('\u{201E}', '\u{201C}'), // „ … “
        ('\u{201C}', '\u{201D}'), // “ … ”
        ('\'', '\''),
    ] {
        if let Some(title) = rest
            .strip_prefix(open_q)
            .and_then(|t| t.find(close_q).map(|end| (t, end)))
        {
            let (title, end) = title;
            let title = title[..end].trim();
            if !title.is_empty() {
                return Some((digits.parse().ok()?, title.to_owned()));
            }
        }
    }
    None
}

/// Word→PDF text extraction substitutes invisible look-alikes for the plain
/// ASCII separators the heading grammar expects: non-breaking spaces
/// (U+00A0, U+202F, …) for spaces, en/em/figure dashes (U+2013, U+2014,
/// U+2212) and the non-breaking hyphen (U+2011) for `-`. A production script
/// exported from Word arrives with exactly these bytes, and the ASCII-strict
/// detector then rejected every heading — the whole import died with
/// "script did not contain an INT./EXT. scene heading" (issue #581 user
/// report: `1 I/T - KLINIKUM / OP / Waschraum` with NBSP + en dash).
///
/// Detection-only: case is preserved (the German space-form check needs the
/// original casing to tell `INNEN WOHNUNG` from prose), and the result is
/// never stored — only fed to [`is_scene_heading`] and
/// [`leading_scene_number`].
fn normalize_for_heading_detection(line: &str) -> String {
    line.chars()
        .map(|c| match c {
            '\t' | '\u{00A0}' | '\u{2007}' | '\u{2009}' | '\u{202F}' => ' ',
            '\u{2011}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            other => other,
        })
        .collect()
}

/// Scene-heading prefixes in the English / Hollywood convention.
const ENGLISH_HEADING_PREFIXES: [&str; 5] = ["INT.", "EXT.", "INT/EXT.", "INT./EXT.", "I/E."];

/// Scene-heading prefixes in the German (DFF / TV production) convention.
///
/// German production scripts do not use `INT.` / `EXT.`; they use the
/// short form `I`/`A` (innen/außen) plus a time token, or the spelled-out
/// `INNENAUFNAHME` / `AUSSENAUFNAHME`. Without these a perfectly valid German
/// screenplay extracts to zero scenes and the whole import dies with
/// "script did not contain an INT./EXT. scene heading" — a format gap, not a
/// document defect.
const GERMAN_HEADING_PREFIXES: [&str; 4] = ["INNENAUFNAHME", "AUSSENAUFNAHME", "INNEN.", "AUSSEN."];

/// The spelled-out form with the place name separated by a SPACE rather than a
/// period (`INNEN WOHNUNG - TAG`). These need one more piece of evidence, see
/// [`space_form_is_heading`]: `is_scene_heading` folds case before comparing, so
/// on the folded text alone the prose line "Innen brennt noch Licht." is
/// indistinguishable from a slug line — and a false split costs a scene
/// boundary in the wrong place, one extra paid LLM call, and shifts every later
/// `stable_draft_ref` ordinal.
const GERMAN_SPACE_HEADING_PREFIXES: [&str; 2] = ["INNEN ", "AUSSEN "];

/// Strip a leading scene label from a heading line — the digits/`.`/`-`/
/// space run the old detector consumed, PLUS an optional SHORT alphanumeric
/// suffix glued to the digits (`12A`, `12b`). Scripts use letter suffixes
/// for inserted scenes; without suffix handling `12A I/T - FLUR` was never
/// detected as a heading at all and its body glued onto scene `12`'s chunk
/// (CodeRabbit review). The suffix run is capped at 2 characters and must
/// be followed by a separator, so a prose first word ("3 Akte später …")
/// is never consumed and the line stays a non-heading.
fn strip_leading_scene_label(s: &str) -> &str {
    let after_suffix = scene_label_end(s).unwrap_or(0);
    let bytes = s.as_bytes();
    // The remaining mixed digit/`.`/`-`/space run (the old detector's
    // `trim_start_matches`, e.g. `1. INT.` or `12 - I/T`).
    let mut k = after_suffix;
    while k < bytes.len()
        && (bytes[k].is_ascii_digit() || bytes[k] == b'.' || bytes[k] == b'-' || bytes[k] == b' ')
    {
        k += 1;
    }
    &s[k..]
}

/// End byte of the leading scene label — the SINGLE source of truth for the
/// label boundary, shared by [`strip_leading_scene_label`] (heading
/// detection) and [`leading_scene_label`] (the merge key) so the two can
/// never disagree on where the number ends and the heading token begins
/// (CodeRabbit review).
///
/// The label is the leading digit run plus an OPTIONAL glued suffix of at
/// most 2 ASCII alphanumerics (`12A`, `12b`). The suffix counts only when a
/// separator follows — ` `/`.`/`-` or end of line. `/` is deliberately NOT
/// a suffix separator: the German short-form heading glues its interior /
/// exterior token to the number (`12I/T - KÜCHE`), and accepting `/` would
/// read the `I` as a scene suffix and mangle the line into "/T - KÜCHE",
/// which no longer matches the German heading rule (a regression against
/// the digits-only detector). A prose first word ("3 Akte später …") is
/// never consumed — without a separator after the ≤2-char run the suffix
/// is rejected and the label ends at the digits.
/// `None` when the line has no leading digit.
fn scene_label_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let digits_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits_end == 0 {
        return None;
    }
    let suffix_end = digits_end
        + bytes[digits_end..]
            .iter()
            .take(2)
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
    let separated = suffix_end == bytes.len() || matches!(bytes[suffix_end], b' ' | b'.' | b'-');
    Some(if suffix_end > digits_end && separated {
        suffix_end
    } else {
        digits_end
    })
}

/// The canonical scene-heading detector (exported since issue #1013).
///
/// A caller that decides zones OUTSIDE the slicer (the VLM structural pass, the
/// worker's trigger) must classify with the SAME detector the slicer uses —
/// otherwise the zone verdict and the chunk cuts disagree about what a heading
/// is, and a `ScriptBody` page could yield zero chunks.
pub fn is_scene_heading(line: &str) -> bool {
    // Word→PDF export artifacts are normalized INSIDE the detector so every
    // caller (chunk splitting and direct tests alike) gets the robust
    // behavior; the stored heading stays verbatim (see `extract_scenes`).
    let trimmed = strip_leading_scene_label(&normalize_for_heading_detection(line)).to_owned();
    let normalized = trimmed.to_ascii_uppercase();
    heading_verdict(&normalized, &trimmed)
}

/// The heading grammar over an already normalized, label-stripped candidate.
///
/// `trimmed` keeps the ORIGINAL case: the German space form is only a heading when
/// its place name is printed in caps.
fn heading_verdict(normalized: &str, trimmed: &str) -> bool {
    ENGLISH_HEADING_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
        || is_german_scene_heading(normalized, trimmed)
}

/// The spelled-out German prefix a candidate starts with, if any.
fn german_space_form_prefix(normalized: &str) -> Option<&'static str> {
    GERMAN_SPACE_HEADING_PREFIXES
        .iter()
        .copied()
        .find(|prefix| normalized.starts_with(*prefix))
}

/// `end`, moved DOWN to the nearest character boundary of `line` (issue #1023 review:
/// a window end computed by adding a byte budget can land inside a multi-byte
/// character, and slicing there yields no window at all — the candidate would be judged
/// on an empty slice instead of the line in front of it).
fn boundary_floor(line: &str, end: usize) -> usize {
    let mut end = end.min(line.len());
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// The byte offset of the line's LAST lowercase letter, or `None` when it has none.
///
/// One scan per line answers "does anything at or after offset `k` have lowercase
/// case?" for every `k` (`last >= k`), which is exactly what the German space-form
/// rule needs — without reading each candidate's remaining suffix again.
fn last_lowercase_offset(line: &str) -> Option<usize> {
    line.char_indices()
        .filter(|(_, ch)| ch.is_lowercase())
        .map(|(offset, _)| offset)
        .next_back()
}

/// The byte offset just past the first `chars` characters of `s` (bounded by
/// `s.len()` when it is shorter).
fn offset_after_chars(s: &str, chars: usize) -> usize {
    s.char_indices()
        .map(|(offset, _)| offset)
        .nth(chars)
        .unwrap_or(s.len())
}

/// The heading verdict for the candidate at `offset` inside `line` (issue #1023
/// review).
///
/// [`is_scene_heading`] normalizes and COPIES its argument, so testing every word
/// boundary of one extracted line against its full remaining suffix is quadratic
/// in the line length. The grammar itself only reads the first characters of a
/// candidate — with ONE exception: the German space-form rule requires the place
/// name to be printed in caps and therefore looks at the whole remainder. That one
/// rule is answered from `last_lowercase` (one scan per line), so the verdict is
/// identical to the full-suffix call and every candidate costs a bounded copy.
fn is_scene_heading_candidate(
    line: &str,
    offset: usize,
    run_end: usize,
    last_lowercase: Option<usize>,
) -> bool {
    let window = heading_window(line, offset, run_end);
    let normalized_window = normalize_for_heading_detection(window);
    let trimmed = strip_leading_scene_label(&normalized_window);
    let normalized = trimmed.to_ascii_uppercase();
    if ENGLISH_HEADING_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
        || GERMAN_HEADING_PREFIXES
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
    {
        return true;
    }
    let Some(prefix) = german_space_form_prefix(&normalized) else {
        // The short form reads the token (≤ 2 chars) and its terminator, both
        // inside the window.
        return short_form_is_heading(&normalized);
    };
    // Normalization is 1:1 per char, so the label width measured on the window is
    // the label width of `rest`; a label plus an ASCII prefix is a handful of
    // characters, so finding their end is bounded work.
    let label_chars = normalized_window
        .chars()
        .count()
        .saturating_sub(trimmed.chars().count());
    let after_prefix = offset.saturating_add(offset_after_chars(
        window,
        label_chars.saturating_add(prefix.len()),
    ));
    last_lowercase.is_none_or(|last| last < after_prefix)
}

/// The discriminator for the space-separated German forms: a production script
/// writes the place name in caps (`INNEN WOHNUNG - TAG`), prose does not
/// (`Innen brennt noch Licht.`). Checked against the ORIGINAL line because
/// `normalized` has already lost exactly that information.
///
/// Byte-slicing is safe here: `to_ascii_uppercase` neither changes byte length
/// nor touches non-ASCII bytes, so an ASCII prefix matched in `normalized` sits
/// at the same byte offsets in `original`.
fn space_form_is_heading(normalized: &str, original: &str) -> bool {
    german_space_form_prefix(normalized)
        .is_some_and(|prefix| original[prefix.len()..].chars().all(|c| !c.is_lowercase()))
}

/// German short form: `I`/`A`, a `/`, a time token (`T`, `N`, `AB`, `D`, …),
/// then a separator or end of line — plus the combined interior+exterior forms
/// (`A+I/T`, `I+A/T`, `A/I/T`, `I/A/N`, issue #959).
///
/// The separator requirement is what keeps this from matching prose: a
/// time-token length cap of two rejects words that merely start with the
/// letters (`I/TAXI`), and the required trailing delimiter rejects a word
/// glued to the token.
fn short_form_is_heading(normalized: &str) -> bool {
    let Some((_, _, token_end)) = short_form_prefix(normalized) else {
        return false;
    };
    // The terminator must be read from the byte AFTER the token: a `for` over a
    // char iterator would already have consumed the non-alphabetic character
    // when the token scan stopped ("I/T-WOHNUNG" would test 'W' and reject).
    match normalized[token_end..].chars().next() {
        None => true,
        Some(c) if c == ' ' || c == '-' || c == '.' || c == '/' => true,
        Some(_) => false,
    }
}

/// The German conventions as one predicate — the long prefixes, the spelled-out
/// space form and the short form (`is_scene_heading`'s second half).
fn is_german_scene_heading(normalized: &str, original: &str) -> bool {
    if GERMAN_HEADING_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        return true;
    }
    if space_form_is_heading(normalized, original) {
        return true;
    }
    short_form_is_heading(normalized)
}

/// Interior/exterior component of a German short-form heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortFormLocation {
    /// `I` — innen.
    Interior,
    /// `A` — außen.
    Exterior,
    /// A combined interior+exterior scene (`A+I`, `I+A`, `A/I`, `I/A`).
    Both,
}

impl ShortFormLocation {
    /// The canonical set-shorthand prefix: combined forms normalize to `I/A`
    /// regardless of their order and separator (issue #959).
    fn canonical_prefix(self) -> &'static str {
        match self {
            Self::Interior => "I",
            Self::Exterior => "A",
            Self::Both => "I/A",
        }
    }
}

/// Parse the German short form's location prefix and its time token out of an
/// already uppercased, scene-label-stripped line (issue #959).
///
/// ```text
/// short := LOC ( ('/' | '+') LOC '/' TOKEN )? '/' TOKEN
/// LOC   := 'I' | 'A'
/// TOKEN := 1..=2 ASCII alphabetic characters
/// ```
///
/// One grammar serves **both** heading detection and mood parsing, so the two can
/// never disagree about `"3 A+I/T - STRASSE"`: before this, the detector required
/// a `/` directly after `I`/`A` and silently rejected every `A+I/T` and `I+A/T`
/// heading, merging that scene into its predecessor.
///
/// Returns the location, the raw (un-normalized) time token and the byte offset
/// where the token ends, so a caller can insist on a following separator.
fn short_form_prefix(normalized: &str) -> Option<(ShortFormLocation, &str, usize)> {
    let bytes = normalized.as_bytes();
    let location_at = |index: usize| match bytes.get(index) {
        Some(b'I') => Some(ShortFormLocation::Interior),
        Some(b'A') => Some(ShortFormLocation::Exterior),
        _ => None,
    };
    let mut location = location_at(0)?;
    let mut index = 1_usize;
    // Set when `LOC '/' X` was ambiguous: `X` could have been the second location
    // of a combined form or the first letter of the time token (`I/AB`). The
    // token then has to be a REAL one — see the check below.
    let mut ambiguous = false;
    match bytes.get(index) {
        Some(b'/') => {
            if location_at(index + 1).is_some() {
                if bytes.get(index + 2) == Some(&b'/') {
                    // `I/A/T`: a second LOC, followed by the time separator.
                    location = ShortFormLocation::Both;
                    index += 3;
                } else {
                    // `I/AB` / `A/AB`: the ordinary form whose time token merely
                    // BEGINS with a location letter (`AB` = Abend). `A/I` alone
                    // states no time of day and stays rejected — that is what the
                    // ambiguity flag enforces below, since the generic token scan
                    // would happily read `I` as a token.
                    ambiguous = true;
                    index += 1;
                }
            } else {
                index += 1;
            }
        }
        Some(b'+') => {
            location_at(index + 1)?;
            if bytes.get(index + 2) != Some(&b'/') {
                return None;
            }
            location = ShortFormLocation::Both;
            index += 3;
        }
        _ => return None,
    }
    let token_start = index;
    let mut token_end = token_start;
    while token_end < bytes.len() && bytes[token_end].is_ascii_alphabetic() {
        token_end += 1;
        if token_end - token_start > 2 {
            return None;
        }
    }
    if token_end == token_start {
        return None;
    }
    // In the ambiguous `LOC '/' LOC-letter …` case the token has to be a real
    // time token: `I/AB` is a heading, `A/I` is not (it names two locations and
    // no time of day, and a bare `I`/`A` never normalizes to a time token).
    if ambiguous && time_shorthand(&normalized[token_start..token_end]).is_none() {
        return None;
    }
    Some((location, &normalized[token_start..token_end], token_end))
}

fn leading_scene_number(line: &str) -> Option<u32> {
    let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// One time-of-day token of a scene heading, in canonical set-shorthand form
/// (issue #721): the `T`/`N`/`D`/`M`/`AB` half of `I/T`, `A/N`, …. Matched
/// case-insensitively over German and English spellings; the comparison runs
/// on the Unicode lowercase of the token so `DÄMMERUNG` (its Ä survives the
/// ASCII-only uppercase of heading detection) still normalizes.
fn time_shorthand(token: &str) -> Option<&'static str> {
    match token.to_lowercase().as_str() {
        "t" | "tag" | "day" => Some("T"),
        "n" | "nacht" | "night" => Some("N"),
        "d" | "d\u{e4}mmerung" | "dusk" | "dawn" => Some("D"),
        "m" | "morgen" | "morning" => Some("M"),
        "ab" | "abend" | "evening" => Some("AB"),
        _ => None,
    }
}

/// The canonical set-shorthand mood (`I/T`, `A/N`, `I/D`, `I/M`, `I/AB`, the
/// `A/*` counterparts, combined `I/A/T`) carried by a scene heading (issue
/// #721). Screenplay headings already state interior/exterior and
/// time-of-day — German short form (`12 I/T - WERKSTATT`), German long form
/// (`INNEN WOHNUNG - NACHT`), English (`INT. KITCHEN - DAY`,
/// `EXT. STREET - NIGHT`, combined `INT/EXT. WORKSHOP - DAY`) — and the old
/// chunker discarded them, leaving `mood` null on nearly every imported
/// scene. Deterministic: the heading is server-truth, no LLM involved, and a
/// heading whose tokens do not normalize into the canonical set (no time
/// token, an unknown abbreviation) yields `None` — the model's grounded
/// `mood` then stands, an invented one is never papered over.
#[must_use]
pub fn parse_mood_from_heading(line: &str) -> Option<String> {
    let normalized_line = normalize_for_heading_detection(line);
    let stripped = strip_leading_scene_label(&normalized_line);
    let normalized = stripped.to_ascii_uppercase();

    // Long forms: an explicit interior/exterior prefix, the time-of-day
    // somewhere in the remainder (usually the last `-` segment).
    let (location, remainder): (&'static str, &str) = if let Some(rest) = normalized
        .strip_prefix("INT/EXT.")
        .or_else(|| normalized.strip_prefix("INT./EXT."))
        .or_else(|| normalized.strip_prefix("I/E."))
    {
        ("I/A", rest)
    } else if let Some(rest) = normalized.strip_prefix("INT.") {
        ("I", rest)
    } else if let Some(rest) = normalized.strip_prefix("EXT.") {
        ("A", rest)
    } else if let Some(rest) = normalized
        .strip_prefix("INNENAUFNAHME")
        .or_else(|| normalized.strip_prefix("INNEN."))
    {
        ("I", rest)
    } else if let Some(rest) = normalized
        .strip_prefix("AUSSENAUFNAHME")
        .or_else(|| normalized.strip_prefix("AUSSEN."))
    {
        ("A", rest)
    } else if let Some(rest) = normalized.strip_prefix("INNEN ") {
        ("I", rest)
    } else if let Some(rest) = normalized.strip_prefix("AUSSEN ") {
        ("A", rest)
    } else {
        // German short form (`I/T`, `A/N`, combined `A+I/T`, `I/A/T`): the same
        // grammar the heading detector uses, so a line the chunker splits always
        // has a parsable mood and vice versa (issue #959).
        let (location, token, _) = short_form_prefix(&normalized)?;
        let time = time_shorthand(token)?;
        return Some(format!("{}/{time}", location.canonical_prefix()));
    };

    // Long form: the LAST whitespace-separated word that normalizes into a
    // canonical time token wins ("INNEN WOHNUNG - NACHT" → N,
    // "EXT. STREET - NIGHT (FLASHBACK)" → N; a word that merely CONTAINS a
    // token — "ABENDBLATT" — never matches, whole tokens only).
    //
    // Shooting-day markers are NOT time of day: a heading column like
    // "INT. KITCHEN - TAG 1" (script-report day column, issue #706's
    // territory) carries the day NUMBER after the word — exactly "TAG"/"DAY"
    // followed by a digit is disqualified, every other recognized token
    // keeps its normal handling (CodeRabbit review, PR #725).
    let words: Vec<&str> = remainder.split_whitespace().collect();
    let mut time: Option<&'static str> = None;
    for (index, word) in words.iter().enumerate() {
        let token = word.trim_matches(['.', ',', ':']);
        let Some(shorthand) = time_shorthand(token) else {
            continue;
        };
        if matches!(token.to_lowercase().as_str(), "tag" | "day")
            && words
                .get(index + 1)
                .is_some_and(|next| next.starts_with(|c: char| c.is_ascii_digit()))
        {
            continue;
        }
        time = Some(shorthand);
    }
    let time = time?;
    Some(format!("{location}/{time}"))
}

/// The place part of a scene heading (issue #1113).
///
/// `"11 I/T - KLINIKUM / MAGISTRALE / TREPPE"` → `"KLINIKUM / MAGISTRALE /
/// TREPPE"`, `"I/T - NOTAUFNAHME / SCHOCKBOX 1"` → `"NOTAUFNAHME /
/// SCHOCKBOX 1"`, `"INT. KITCHEN - DAY"` → `"KITCHEN"`, `"INNEN WOHNUNG -
/// NACHT"` → `"WOHNUNG"`. Only the place a heading states yields one: the
/// long form's time-of-day tail is never read as a location, and a heading
/// without a recognised prefix or place yields `None`.
///
/// Deterministic server-side truth for the preview row's `location` when the
/// extraction omitted it — the same doctrine as the heading's `scene_number`
/// and `mood` (the script worker backfills only a blank model value).
#[must_use]
pub fn parse_location_from_heading(line: &str) -> Option<String> {
    let normalized = normalize_for_heading_detection(line);
    let stripped = strip_leading_scene_label(&normalized);
    let heading = stripped.trim();
    if heading.is_empty() {
        return None;
    }
    // ASCII uppercase preserves byte offsets, so the prefix offsets found in
    // the folded copy slice the verbatim heading.
    let folded = heading.to_ascii_uppercase();
    // Long forms first: `I/E. HOUSE - DAY` also starts with the short-form
    // shape `I/E`, and must not be split there (CodeRabbit review, PR #1114).
    let place = if let Some(prefix_len) = long_heading_prefix_len(&folded) {
        long_form_location(&heading[prefix_len..])?
    } else if let Some((_, _, token_end)) = short_form_prefix(&folded) {
        heading[token_end..]
            .trim_start()
            .trim_start_matches(['-', '.', '/'])
            .trim_start()
    } else {
        return None;
    };
    let place = place.trim();
    if place.is_empty() || place.chars().count() > 120 {
        return None;
    }
    Some(place.to_owned())
}

/// The place part of a long-form heading's remainder, after stripping a
/// recognised trailing time-of-day segment.
///
/// The separator spacing varies in exported scripts (`KITCHEN - DAY`,
/// `KITCHEN-DAY`, `KITCHEN–DAY` normalized to a hyphen, `KITCHEN -DAY`, …), and
/// a trailing parenthetical (`NIGHT (FLASHBACK)`) follows the time token. The
/// time token is matched as a whole word so a place whose own name contains a
/// hyphen (`WOHNUNG-HINTERHAUS`) or a time word (`TAG DER OFFENEN TÜR`) is
/// preserved; when removing the tail leaves no place (`INT. - DAY`), the heading
/// states none and `None` is returned.
fn long_form_location(rest: &str) -> Option<&str> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let mut tokens = Vec::new();
    let mut token_start = None;
    for (index, character) in rest.char_indices() {
        if character.is_alphabetic() {
            if token_start.is_none() {
                token_start = Some(index);
            }
        } else if let Some(start) = token_start.take() {
            tokens.push((start, index));
        }
    }
    if let Some(start) = token_start {
        tokens.push((start, rest.len()));
    }
    for (start, end) in tokens.into_iter().rev() {
        let token = &rest[start..end];
        if time_shorthand(token).is_none() {
            continue;
        }
        let suffix = rest[end..]
            .trim()
            .trim_matches(['.', ',', ';', ':', '!', '?']);
        let day_word = matches!(token.to_lowercase().as_str(), "tag" | "day");
        let tail_only = suffix.is_empty()
            || (suffix.starts_with('(') && suffix.ends_with(')'))
            || (day_word && suffix.chars().all(|c| c.is_ascii_digit() || c == ' '));
        if !tail_only {
            continue;
        }
        let before = rest[..start].trim_end();
        let place = before.strip_suffix('-').unwrap_or(before).trim_end();
        if place.is_empty() {
            return None;
        }
        return Some(place);
    }
    Some(rest)
}

/// Byte length of a long-form interior/exterior heading prefix at the start of
/// an uppercased, label-stripped heading.
fn long_heading_prefix_len(folded: &str) -> Option<usize> {
    const PREFIXES: [&str; 11] = [
        "INNENAUFNAHME",
        "AUSSENAUFNAHME",
        "INT./EXT.",
        "INT/EXT.",
        "I/E.",
        "INT.",
        "EXT.",
        "INNEN.",
        "AUSSEN.",
        "INNEN ",
        "AUSSEN ",
    ];
    PREFIXES
        .iter()
        .find(|prefix| folded.starts_with(**prefix))
        .map(|prefix| prefix.len())
}

/// The full leading scene label of a heading: the leading digits PLUS any
/// glued alphanumeric suffix accepted by [`scene_label_end`] — `12`, `12A`,
/// `12b`. A letter suffix marks an inserted scene, a scene of its own: the
/// merge key must not fold `12A` into `12` (CodeRabbit review). Detection
/// runs on the normalized copy (invisible Word→PDF look-alikes folded to
/// ASCII) and shares the exact boundary rule with the heading detector, so
/// the merge key can never disagree with chunk splitting. Returns `None`
/// for headings without a leading digit.
fn leading_scene_label(line: &str) -> Option<String> {
    let normalized = normalize_for_heading_detection(line);
    scene_label_end(&normalized).map(|end| normalized[..end].to_owned())
}

/// Join schedule rows with applied scenes by scene number. Both inputs are
/// copied into deterministic order; no fuzzy matching or LLM call is involved.
///
/// Episode-aware when context is available (issue #721): a row carrying an
/// `episode_number` matches `(episode_number, scene_number)` against the
/// `episode_numbers` map, so Scene 10 of Episode 295 never steals the row of
/// Scene 10 in Episode 294 — and a row whose pair matches NO scene stays
/// unmatched rather than falling back across the episode boundary.
/// Scene-number-only matching applies exactly when episode context is
/// unavailable: the row carries no episode, or the map is empty/absent.
pub fn merge_schedule_to_scenes(
    schedule: &ShootingSchedule,
    scenes: &[SceneView],
    episode_numbers: &std::collections::HashMap<EpisodeId, i32>,
) -> MergedPreview {
    let mut ordered_scenes = scenes.to_vec();
    ordered_scenes.sort_by_key(|scene| (scene.scene_number, scene.id));

    let mut rows = schedule.rows.clone();
    rows.sort_by_key(|row| (row.scene_number, row.row_ref.clone()));

    // Group scene indices by number so duplicate scene numbers (e.g. "12" and
    // "12A" both parsed as 12) all receive rows instead of the first scene
    // capturing every row and the duplicates landing in unmatched_script_scenes.
    let mut number_to_indices: std::collections::HashMap<Option<u32>, Vec<usize>> =
        std::collections::HashMap::new();
    // Scenes with a KNOWN episode number group additionally by the episode:
    // scenes whose episode is absent from the map are invisible to
    // episode-bearing rows (a pair match against an unknown episode would be
    // a guess, not a join).
    let mut pair_to_indices: std::collections::HashMap<(i32, u32), Vec<usize>> =
        std::collections::HashMap::new();
    for (index, scene) in ordered_scenes.iter().enumerate() {
        number_to_indices
            .entry(scene.scene_number)
            .or_default()
            .push(index);
        if let (Some(&episode), Some(number)) =
            (episode_numbers.get(&scene.episode_id), scene.scene_number)
        {
            pair_to_indices
                .entry((episode, number))
                .or_default()
                .push(index);
        }
    }
    let mut next_for_group: std::collections::HashMap<(Option<i32>, Option<u32>), usize> =
        std::collections::HashMap::new();

    let mut matched: Vec<Vec<ShootingScheduleRow>> = vec![Vec::new(); ordered_scenes.len()];
    let mut unmatched_schedule_rows = Vec::new();
    for row in rows {
        let group = match row.episode_number {
            Some(episode) if !episode_numbers.is_empty() => row
                .scene_number
                .and_then(|number| pair_to_indices.get(&(episode, number)))
                .filter(|indices| !indices.is_empty()),
            _ => row
                .scene_number
                .and_then(|number| number_to_indices.get(&Some(number)))
                .filter(|indices| !indices.is_empty()),
        };
        if let Some(indices) = group {
            let cursor = next_for_group
                .entry((row.episode_number, row.scene_number))
                .or_insert(0);
            // Round-robin over the group: deterministic and keeps every
            // duplicate-numbered scene populated.
            let index = indices[*cursor % indices.len()];
            *cursor += 1;
            matched[index].push(row);
        } else {
            unmatched_schedule_rows.push(row);
        }
    }

    let mut merged = Vec::new();
    let mut unmatched_script_scenes = Vec::new();
    for (index, scene) in ordered_scenes.into_iter().enumerate() {
        if matched[index].is_empty() {
            unmatched_script_scenes.push(scene.clone());
        }
        merged.push(MergedScene {
            scene,
            schedule_rows: matched[index].clone(),
        });
    }

    MergedPreview {
        scenes: merged,
        unmatched_schedule_rows,
        unmatched_script_scenes,
    }
}

/// Merge a `MergeInput` into a `MergedPreview`.
///
/// This is the CQRS-safe entry point: the caller prepares `MergeInput` at the
/// API boundary (authorized read), and the write-side worker calls this pure
/// function without touching any projection.
pub fn merge_from_input(input: &MergeInput) -> Result<MergedPreview, DomainError> {
    if input.scenes.is_empty() {
        return Err(DomainError::conflict(
            "merge pending: block has no applied scenes yet",
        ));
    }
    Ok(merge_schedule_to_scenes(
        &input.schedule,
        &input.scenes,
        &input.episode_numbers,
    ))
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod preview_tests;
