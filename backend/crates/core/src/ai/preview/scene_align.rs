// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::chunk_context::SceneChunk;
use crate::ai::preview::heading::{
    leading_scene_label, leading_scene_number, normalize_for_heading_detection,
    strip_leading_scene_label,
};
use crate::ai::preview::markers::DraftEpisode;
use crate::ai::preview::scene_index::{SceneIndexEntry, trailing_day_marker_words};
use crate::ai::preview::schedule::{Uncertainty, UncertaintyKind};
use std::collections::HashMap;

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
pub(super) fn scene_index_uncertainties(
    index: &[SceneIndexEntry],
    chunks: &[SceneChunk],
) -> Vec<Uncertainty> {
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
pub(super) struct BodyScene {
    pub(super) row: usize,
    pub(super) label: String,
    pub(super) episode: Option<String>,
    /// The heading as the body prints it, so a finding can NAME both sides
    /// (issue #1033).
    pub(super) heading: String,
    pub(super) heading_key: String,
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
pub(super) fn assign_one_to_one(
    index: &[SceneIndexEntry],
    scenes: &[BodyScene],
) -> Vec<Option<usize>> {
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
pub(super) fn augment_assignment(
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
pub(super) fn heading_keys_agree(entry_key: &str, body_key: &str) -> bool {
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
pub(super) fn folded_heading_key(key: &str) -> String {
    key.split(|c: char| c.is_whitespace() || c == '+' || c == '/')
        .filter(|fragment| !fragment.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// The index of the first scene chunk that sorts after `label`, else the last
/// chunk's index (a missing scene past the end belongs next to the last row).
pub(super) fn nearest_chunk_index(label: &str, actual: &[(usize, String)]) -> usize {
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
pub(super) fn scene_label_order(label: &str) -> (u32, &str) {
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
pub(super) const INDEX_ALIGNMENT_CELL_BUDGET: usize = 250_000;

/// The ordered alignment of body chunks against the document's scene index
/// (issue #1023).
pub(super) struct IndexAlignment {
    /// Whether this alignment is the authoritative reconciliation for the
    /// document — i.e. the body headings stated no labels of their own, so the
    /// index is the only source of scene identity.
    pub(super) authoritative: bool,
    /// Findings the alignment itself produced: a chunk the index does not list,
    /// and an index entry the body does not contain.
    pub(super) findings: Vec<Uncertainty>,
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
pub(super) fn align_chunks_to_index(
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
pub(super) fn entry_scopes_chunk(entry: &SceneIndexEntry, chunk: &SceneChunk) -> bool {
    let episode = chunk.episode.as_ref().and_then(DraftEpisode::group_key);
    entry
        .episode
        .as_deref()
        .is_none_or(|scoped| Some(scoped) == episode.as_deref())
}

/// The chunk row a missing index entry belongs next to: the first chunk aligned
/// with a LATER entry, else the last row (a scene missing past the end belongs
/// next to the last one).
pub(super) fn placement_for_missing_entry(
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
pub(super) fn ordered_alignment(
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
pub(super) fn longest_common_subsequence(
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
pub(super) const FLAT_TEXT_PARSER_FINGERPRINT: &str = "flat-text";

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
pub(super) fn merge_duplicate_scene_numbers(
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
