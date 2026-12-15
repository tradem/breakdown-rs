// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! When has the read model caught up with what an apply WROTE?
//!
//! Split out of the round-trip harness so the predicate is a pure function with
//! tests, because "the scene rows are readable" is not the same statement: an
//! apply dispatches its work as SEPARATE events and commands, and each relation
//! is projected by a different handler.
//!
//! | Written by the apply | Read back as | Why the scene row is not evidence |
//! |---|---|---|
//! | `CreateScene` | the scene row | — |
//! | `AssignCharacter` per figure | `SceneView.assigned_characters` | `SceneCreated` carries an EMPTY cast; the assignment is a further command |
//! | `AddOutfitBeat` per look | `SceneView.outfit_beats` | a figure must be assigned first, and the beat is a further command |
//! | scene→day link | `SceneView.shooting_day_ids` | a further command |
//!
//! The apply's own counters say how many of those links it made; this module
//! answers whether the read model reflects them. Two stable reads are NOT the
//! answer: they can both be the incomplete state on a runner where a projector
//! lags by seconds (CodeRabbit review, PR #1072).
//!
//! Deliberately NOT used: the preview's counts. The apply (and the grounding
//! guard) may legitimately refuse a look, so a preview-derived floor would wait
//! for a row that is never going to arrive.

/// What the apply says it wrote, cumulative over the applies a round trip ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectionFloor {
    /// Scene→figure links (`AssignCharacter`) the applies made.
    pub cast_links: u64,
    /// Outfit beats (`AddOutfitBeat`) the applies appended.
    pub beats: u64,
    /// Figures (`Character`) the applies created.
    pub figures: u64,
}

impl ProjectionFloor {
    /// Add one apply's counters to the floor.
    ///
    /// Links and beats are SUMMED — every apply adds rows, and a settled repeat
    /// adds none. Figures take the MAX: a figure is created once, so a later
    /// apply reports `0` and summing would wait for characters that never come.
    #[must_use]
    pub fn extended(self, summary: &serde_json::Value) -> Self {
        let counter = |field: &str| summary.get(field).and_then(serde_json::Value::as_u64);
        Self {
            cast_links: self
                .cast_links
                .saturating_add(counter("planned_character_assignments").unwrap_or(0)),
            beats: self
                .beats
                .saturating_add(counter("created_outfit_beats").unwrap_or(0)),
            figures: self.figures.max(counter("created_characters").unwrap_or(0)),
        }
    }
}

/// The read model's counters, taken from the public read routes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectedRows {
    /// Sum of `assigned_characters` over the read-back scenes.
    pub cast_links: u64,
    /// Sum of `outfit_beats` over the read-back scenes.
    pub beats: u64,
    /// The season's character list length.
    pub figures: u64,
}

impl ProjectedRows {
    /// Sum the relations of the read-back scenes plus the season's figures.
    #[must_use]
    pub fn of(scenes: &[serde_json::Value], figures: usize) -> Self {
        let count = |scene: &serde_json::Value, field: &str| -> u64 {
            scene
                .get(field)
                .and_then(serde_json::Value::as_array)
                .map_or(0, |rows| rows.len() as u64)
        };
        Self {
            cast_links: scenes
                .iter()
                .map(|scene| count(scene, "assigned_characters"))
                .sum(),
            beats: scenes
                .iter()
                .map(|scene| count(scene, "outfit_beats"))
                .sum(),
            figures: figures as u64,
        }
    }
}

impl ProjectedRows {
    /// Whether every link the apply claims to have made is readable.
    ///
    /// `>=` rather than `==`: rows an earlier apply (or a human) wrote stay in the
    /// read model, so the count only grows.
    #[must_use]
    pub fn reached(self, floor: ProjectionFloor) -> bool {
        self.cast_links >= floor.cast_links
            && self.beats >= floor.beats
            && self.figures >= floor.figures
    }
}

/// Whether every readable outfit beat carries its joined `projection_outfit`
/// row.
///
/// The scene projector writes the assignment while the outfit projector writes
/// `projection_outfit`; the scene query `LEFT JOIN`s the latter, so a beat can
/// be readable with `outfit_name: null` before that projector runs. The beat
/// COUNT alone therefore settles a read whose outfit names the replay can no
/// longer reproduce (issue #1113 CI: a first apply read settled with a null
/// name, the re-apply read carried the name, and the fingerprint comparison
/// called the idempotent replay a change).
#[must_use]
pub fn beats_have_outfit_names(scenes: &[serde_json::Value]) -> bool {
    scenes.iter().all(|scene| {
        scene
            .get("outfit_beats")
            .and_then(serde_json::Value::as_array)
            .is_none_or(|beats| {
                beats
                    .iter()
                    .all(|beat| beat.get("outfit_name").is_some_and(|name| !name.is_null()))
            })
    })
}

#[cfg(test)]
mod tests {
    // No `use super::…` here on purpose: this module is ALSO pulled into the two
    // `harness = false` cucumber targets via `#[path]`, where rustc's unused-import
    // analysis disagrees about whether the `#[cfg(test)]` block is live. Fully
    // qualified paths keep the fast harness testable and the cucumber builds clean.

    #[test]
    fn a_scene_row_without_its_assignments_has_not_caught_up() {
        // The exact case the finding named: `CreateScene` emits an EMPTY cast, so a
        // readable scene row proves nothing about its `AssignCharacter` events. The
        // apply says it made two links; the read model shows none.
        let floor = super::ProjectionFloor {
            cast_links: 2,
            ..super::ProjectionFloor::default()
        };
        let scenes = vec![serde_json::json!({
            "scene_number": 1,
            "assigned_characters": [],
            "outfit_beats": [],
            "shooting_day_ids": [],
        })];
        assert!(
            !super::ProjectedRows::of(&scenes, 2).reached(floor),
            "an assignment that has not projected must keep the read-back polling"
        );
    }

    #[test]
    fn an_unscheduled_scene_still_needs_its_cast_links() {
        // A document that schedules nothing has no day link to wait for, so the day
        // relation cannot stand in for the cast relation: the floor is the only
        // signal left.
        let floor = super::ProjectionFloor {
            cast_links: 1,
            beats: 0,
            figures: 1,
        };
        let unscheduled = vec![serde_json::json!({
            "assigned_characters": [],
            "outfit_beats": [],
            "shooting_day_ids": [],
        })];
        assert!(!super::ProjectedRows::of(&unscheduled, 1).reached(floor));
        let with_links = vec![serde_json::json!({
            "assigned_characters": ["figure-1"],
            "outfit_beats": [],
            "shooting_day_ids": [],
        })];
        assert!(super::ProjectedRows::of(&with_links, 1).reached(floor));
    }

    #[test]
    fn every_counter_accumulates_the_way_the_apply_reports_it() {
        let first = serde_json::json!({
            "planned_character_assignments": 2,
            "created_outfit_beats": 3,
            "created_characters": 4,
        });
        let second = serde_json::json!({
            "planned_character_assignments": 1,
            "created_outfit_beats": 0,
            "created_characters": 0,
        });
        let floor = super::ProjectionFloor::default()
            .extended(&first)
            .extended(&second);
        assert_eq!(
            floor,
            super::ProjectionFloor {
                cast_links: 3,
                beats: 3,
                figures: 4,
            },
            "links and beats sum (every apply adds rows), figures peak (created once)"
        );
    }

    #[test]
    fn a_legacy_summary_without_the_counters_keeps_the_read_back_moving() {
        // A summary persisted before the counters existed deserializes without
        // them; treating absence as "0 to wait for" is the only honest reading.
        let floor = super::ProjectionFloor::default().extended(&serde_json::json!({}));
        assert_eq!(floor, super::ProjectionFloor::default());
        assert!(super::ProjectedRows::default().reached(floor));
    }

    #[test]
    fn rows_written_by_an_earlier_apply_still_satisfy_a_later_floor() {
        let floor = super::ProjectionFloor {
            cast_links: 2,
            beats: 1,
            figures: 2,
        };
        let rows = super::ProjectedRows {
            cast_links: 9,
            beats: 9,
            figures: 9,
        };
        assert!(rows.reached(floor), "the read model only grows");
    }

    #[test]
    fn a_beat_without_its_joined_outfit_name_has_not_caught_up() {
        let unprojected = vec![serde_json::json!({
            "outfit_beats": [
                { "outfit_id": "o-1", "outfit_name": null },
            ],
        })];
        assert!(
            !super::beats_have_outfit_names(&unprojected),
            "the beat COUNT is already met while projection_outfit still lags"
        );
        let projected = vec![serde_json::json!({
            "outfit_beats": [
                { "outfit_id": "o-1", "outfit_name": "Standard-Look" },
            ],
        })];
        assert!(super::beats_have_outfit_names(&projected));
        assert!(
            super::beats_have_outfit_names(&[serde_json::json!({ "outfit_beats": [] })]),
            "a scene without beats has nothing left to project"
        );
    }
}
