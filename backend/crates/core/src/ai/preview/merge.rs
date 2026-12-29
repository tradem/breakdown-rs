// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::apply_plan::{MergeInput, MergedPreview, MergedScene};
use crate::ai::preview::schedule::{ShootingSchedule, ShootingScheduleRow};
use crate::error::DomainError;
use crate::scene::views::SceneView;
use crate::shared::EpisodeId;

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
