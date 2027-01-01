// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::schedule::{
    ScheduleLegendEntry, SchedulePageRow, ScheduleRoleModifier, is_drehfrei_banner,
    is_shooting_day_banner, normalize_day_banner_label, normalize_schedule_legend_entry,
    parse_date_from_day_banner,
};

pub(super) fn extract_spatial_legend_entries(
    blocks: &[&crate::ai::document::DocumentBlock],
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
    let below: Vec<&&crate::ai::document::DocumentBlock> = blocks
        .iter()
        .filter(|block| block.bbox.y0 > rollen_y)
        .collect();

    let mut entries = Vec::new();
    // 1. Pair vertical numeric-code column blocks with the adjacent character-name
    //    column block to their right (iText two-column `"ROLLEN"` layout).
    let code_blocks: Vec<&&crate::ai::document::DocumentBlock> = below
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
    let mut paired_block_ids: std::collections::HashSet<crate::ai::document::BlockAnchor> =
        std::collections::HashSet::new();
    // The NAME LINES the pairing actually consumed, keyed by their block
    // (CodeRabbit review, PR #967 round 8): a parser may merge an inline entry
    // into a name block (`Ben\n3 = Alice` beside code 150) — `zip` consumes
    // only `Ben`, so only THAT line is paired; the remaining lines still
    // belong to the inline scan. Whole-block exclusion would drop the explicit
    // `3 = Alice` entry; whole-block inclusion would re-parse a consumed name
    // like `2 Polizisten` into a phantom `2 = Polizisten` entry.
    let mut consumed_name_lines: std::collections::HashMap<
        crate::ai::document::BlockAnchor,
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

pub(super) fn parse_inline_legend_line(line: &str) -> Option<ScheduleLegendEntry> {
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

pub(super) fn extract_spatial_schedule_rows(
    blocks: &[&crate::ai::document::DocumentBlock],
) -> (Vec<SchedulePageRow>, Option<String>, Option<String>) {
    // A page can mix REAL scene rows (top) with the ROLLEN legend (bottom):
    // exclude the legend REGION (the ROLLEN heading block and everything below
    // it) instead of dropping the whole page (CodeRabbit review, PR #967). A
    // legend-only page still returns no scene rows — nothing parseable
    // remains — and the numeric legend code column can no longer masquerade as
    // scene references.
    let legend_blocks: Vec<&crate::ai::document::DocumentBlock> = blocks
        .iter()
        .copied()
        .filter(|block| {
            block
                .text
                .lines()
                .any(|line| line.trim().eq_ignore_ascii_case("ROLLEN"))
        })
        .collect();
    let blocks: Vec<&crate::ai::document::DocumentBlock> = match legend_blocks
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
    let mut ref_blocks: Vec<&crate::ai::document::DocumentBlock> = blocks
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

pub(super) fn looks_like_schedule_row_ref(token: &str) -> bool {
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Block") {
        return false;
    }
    trimmed.bytes().any(|b| b.is_ascii_digit())
}

pub(super) fn resolve_spatial_row_locations(
    blocks: &[&crate::ai::document::DocumentBlock],
    ref_blocks: &[&crate::ai::document::DocumentBlock],
) -> Vec<Option<String>> {
    let mut locations = vec![None; ref_blocks.len()];
    let center_blocks: Vec<&crate::ai::document::DocumentBlock> = blocks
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

pub(super) fn is_all_caps_location_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let has_upper = trimmed.chars().any(char::is_uppercase);
    let has_lower = trimmed.chars().any(char::is_lowercase);
    has_upper && !has_lower
}

pub(super) fn extract_cell_location(lines: &[&str]) -> Option<String> {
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

pub(super) fn join_wrapped_location_lines(first: &str, second: &str) -> String {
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

pub(super) fn split_merged_center_lines<'a>(
    lines: &[&'a str],
    expected_groups: usize,
) -> Vec<Vec<&'a str>> {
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
