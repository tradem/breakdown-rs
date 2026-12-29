// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::document::CastDirectory;
use crate::ai::preview::extract::extract_scenes;
use crate::ai::preview::heading::parse_location_from_heading;
use crate::ai::preview::markers::{DraftEpisode, DraftShootingDay};
use crate::character::category::CharacterCategory;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use utoipa::ToSchema;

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

pub(super) fn day_label(scene: &SceneChunk) -> Option<String> {
    scene
        .shooting_day
        .as_ref()
        .and_then(DraftShootingDay::display_label)
}

/// The location part of a scene heading (`"3 I/T - WOHNUNG ZOE"` →
/// `"WOHNUNG ZOE"`). Used for the compact neighbour bracket and, when the
/// extraction omitted the field, as the server-truth backfill of the preview
/// row (issue #1113); the model's non-blank `location` stays authoritative.
pub(super) fn chunk_location(scene: &SceneChunk) -> Option<String> {
    parse_location_from_heading(&scene.heading)
}

pub(super) fn neighbor_brief(
    scene: &SceneChunk,
    current_day_key: Option<&str>,
) -> NeighborSceneBrief {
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
pub(super) const MAX_DOCUMENT_CONTEXT_NAMES: usize = 80;

pub(super) fn brief_json(brief: Option<&NeighborSceneBrief>) -> serde_json::Value {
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
