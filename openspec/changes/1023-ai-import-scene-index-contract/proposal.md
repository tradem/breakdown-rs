<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — the document's `SCRIPT REPORT` scene index is the contract for the scene set (issue #1023)

Intervention on the AI script import (ADR-041 `D3`/`D4`/`D7`). No new subsystem, no
new dependency, no wire change. The fix makes the **document's own scene list** the
source of scene identity, so the number and the shooting day are derived instead of
guessed, and a mismatch becomes visible instead of silent.

## Discovery evidence

- Index: project `breakdown-rs`; `scripts/check-graph-freshness.sh` → FRESH
  (`b9b8ae4`, 2026-12-01T11:35:29Z), generation `2026-12-01T11:35:26Z`.
- Graph (meaning): `trace_path(scene_index_entries, inbound)` → **21 callers**, of
  which exactly **one** is a production path (`extract_scenes_with_zones`, reached
  from `extract_scenes_from_structured`); the other 20 are `preview_tests` /
  `spatial_pdf_tests` / a `workers.rs` file edge. The reader is therefore private to
  one slicer seam — no second consumer has to be updated with it.
- Graph (meaning): `search_code("scene_index|SceneIndexEntry|leading_scene_number",
  regex=true)` → `SceneIndexEntry.matches`, `extract_scenes_with_zones`,
  `scan_zoned_lines`, `merge_duplicate_scene_numbers`, `page_banner`,
  `normalize_for_heading_detection`, `strip_leading_scene_label` — i.e. the whole
  index read/reconcile path lives in `core::ai::preview` and nothing outside it
  consumes `SceneIndexEntry`.
- Text (occurrence): `233` further grep-level hits are Markdown/prose and
  `openspec/**` (the ADR-041 change docs, `HANDOFF-551-coderabbit.md`,
  `ISSUE-backend-ai-import-vision-slot.md`) plus the Dart tree, none of them code
  that reads the index.
- Coverage: `check_index_coverage(paths=[preview.rs, preview_tests.rs, document.rs,
  ai/mod.rs (core), workers.rs, spatial_pdf.rs, ai/mod.rs (infra),
  infra/tests/ai_document_eval_corpus.rs, config/ai_eval_corpus.tsv,
  config/default_ai_prompts.toml, infra/src/ai/scene_identity_tests.rs])` →
  `no_recorded_issue` on all 11; `metadata_changed` on the 8 files this change edits
  (they are the work, not a gap), `not_tracked` on the TSV and the new test module.
- Not the graph (and why): the **real** layout was measured out of tree, because the
  corpus PDFs are confidential third-party IP. `pdftotext -q -bbox-layout` on
  `~/Downloads/drive-download/{292,293,294,Drehbuch_1,Drehbuch_2}.pdf` shows the
  index page as 27–28 narrow one-number `<block>`s plus ONE wide block whose `<line>`s
  are the headings and their `Tag n` column — and the printed page number (`2`) in
  the SAME header band as that page's first scene number. That measurement is what
  the implementation is built on; a graph query cannot answer it.

## The defect (measured, reproducible)

| document | declared scenes (index) | chunks | chunks with `scene_number` before | preview rows before |
|---|---|---|---|---|
| 292.pdf | 40 | 40 | 0 | 71 |
| 293.pdf | 42 | 42 | 0 | 64 |
| 294.pdf | 43 | 43 | 0 | 67 |
| Drehbuch_1.pdf | 42 | 42 | 0 | 93 |
| Drehbuch_2.pdf | 42 | 42 | 0 | 71 |

Three silent links chained: the scene number is its own text block, so
`leading_scene_number` returns `None` for every body heading; `scene_index_entries`
requires a leading label **on the index line**, so it returned **zero** entries and
the reconciliation early-returned; and `merge_duplicate_scene_numbers` is gated on
`scene_number.is_some()`, so it could no longer merge. The model filled the gap by
omitting, inventing (`4`, `25`, `40`) or splitting one chunk into eleven rows, and
`scenes_detected = chunk_count` never compared against what the document declares.

## Plan

1. **core / `document.rs`** — `is_scene_index_banner(line)`, the one exported
   spelling of the `"SCRIPT REPORT"` / `"SZENENÜBERSICHT"` vocabulary. The running
   header ends at 0.095 of the page height, i.e. just outside
   `HEADER_BAND_MAX_Y1`, so `block_role` never excluded it.
2. **core / `preview.rs`** — read both index shapes. One-line rows keep the
   pre-#1023 path (`inline_index_entries`); the two-block shape reads the numeric
   column (`index_columns`, filtered by the document's ascending numbering — compared
   on the FULL label, so `12, 12A, 13` is one ascending run) and the heading column
   (siblings merged into one `<line>` are split at the heading grammar, against a
   bounded candidate window so a long line stays linear) and zips them. `SceneIndex`
   carries the entries **and** the findings, so numbers-without-headings, a count
   mismatch **or headings-without-numbers** becomes a blocking
   `UNCERTAINTY_FIELD_SCENE_NUMBER` `FieldAmbiguity` instead of an empty list. Which
   shape a page is, is decided from its ROWS, not from `labels.is_empty()`: the
   printed page number is a standalone number too, and one stray label used to
   discard a complete one-line index.
3. **core / `preview.rs`** — `scene_heading_key` (label, day column, look-alike
   dashes and whitespace folded; word content verbatim) and the ordered alignment
   `align_chunks_to_index`: a bounded LCS over those keys anchors the two lists, the
   gaps between anchors are paired positionally when the counts agree, and **zero
   anchors — or an index past `INDEX_ALIGNMENT_CELL_BUDGET` — means no alignment**
   (the document-level finding stands instead of a positional guess). Every
   assignment, anchor or gap, additionally honours the index entry's EPISODE scope
   (an entry scoped to `Ep. 1` never identifies a chunk of `Ep. 2`). Aligned chunks
   take `scene_number` and the index day; a body label that disagrees with the
   aligned entry is a blocking finding (the document is the identity authority), and
   an index day replaces a day the body only INHERITED, never one it states for the
   scene.
4. **core / `preview.rs`** — `SegmentedScript::declared_scene_count`
   (`Option<usize>`), the index entry count.
5. **infra / `workers.rs`** — `scenes_detected` reports the declared count (chunk
   count is the fallback); a model row beyond the first that merely restates its
   chunk heading (`restates_chunk_heading`, including the observed `(2)` … `(11)`
   suffix — and only a COMPLETE `(digits)` remainder, never `(2) / FLUR`) is folded
   back and counted in `scenes_folded`, so `scenes_extracted` stays an honest
   model-row figure and the fold stays visible in the job log.
   The fold runs BEFORE the per-row pipeline (`fold_chunk_rows`): it merges what the
   folded row extracted into the retained row (figures and outfits deduplicated by
   name, empty scalars filled, a conflicting value named in a `DroppedRow` note),
   remaps every uncertainty's `scene_index` through its original→retained mapping,
   and — when the document declares its scene list AND the chunker cut exactly that
   many blocks — folds a second, differently worded row as well, reporting it as a
   blocking `scene_number` finding instead of accepting an identity the document
   never states. A document without an index keeps the pre-#1023 multi-row
   behaviour, because there the chunker's cut is not a scene contract.
6. **config** — the `<scenes>` prompt rule inverted: exactly one scene per block,
   multi-row only when the block's own index says so.
7. **Golden Corpus** — the harness asserts identity, not only the count: every chunk
   carries a `scene_number`, the index declares the manifest's count, and the ordered
   label sequence matches the manifest's new `labels=` column
   (`292: 1..40`, `293: 1..42`, `294: 1..43`, `Drehbuch_1/2: 1..42`).

## Acceptance (measured after the change)

`AI_EVAL_CORPUS_DIR=~/Downloads/drive-download cargo test -p infra --test
ai_document_eval_corpus` → 6/6 documents `ok`, every script `declared == chunks ==
manifest` with `labels = [1..N]` and no `SceneIndex` finding; the same run with the
manifest mutated to `labels=2..41` **fails** on `292.pdf`, so the gate bites.

`CHUNKER_VERSION` stays `2`: chunks are cut exactly as before, only the scene
*identity* changes, so no `#871` chunk-set invalidation applies.

## Out of scope (unchanged from the issue)

Replacing Poppler; VLM-primary script extraction (vision stays the documented
fallback, ADR-041 `D3`/`D4`/`D6`); re-importing the five existing jobs (an
operational follow-up, the scenes are already applied as events).
