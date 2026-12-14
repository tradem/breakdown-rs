<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — a preview row's mapping reference is unique, so every decidable preview is applyable (issue #1097)

Intervention on the AI script import's **preview boundary** (`crates/infra`
extraction worker + `crates/core::ai::preview`). No new subsystem, no new
dependency, no schema change, **no wire change** (`openapi.yaml` untouched).

Tracking issue: **ASD-ST100**. This slice is the row IDENTITY of the import
contract; the row COUNT was #1023 and the read-model counters of the same gate
are #1089/#1090.

## Problem (measured, not hypothesised)

`293.pdf` round-tripped the extraction and then failed the FIRST apply with
`409 ai-import.apply-duplicate-mapping`: **two preview rows carried one
`draft_ref`**. The value is a *label* to the preview (`draft_row_ref` returns the
extracted heading) but a *key* to the apply (the mapping list is keyed by it and a
repeat has no defined winner, ADR-031 code `AI_IMPORT_APPLY_DUPLICATE_MAPPING`).
A client can only send one decision per visible row — the Flutter client and the
corpus harness both do exactly that — so a preview with a repeated reference is
**unapplyable by construction**: deciding every row trips the refusal, and its
stated remedy (reload the preview) reproduces the same rows.

## Root cause

`stable_draft_ref(scene_ordinal, chunk_heading, index_in_chunk)` builds the
reference from the chunk's **heading**, and the `scene_ordinal` "globally unique
scene counter" was advanced in exactly ONE place: the branch that rebuilds a row
for a chunk the model answered with NO rows (#758). Every normally extracted row
of every chunk therefore carried ordinal `0` — so two chunks whose heading is the
same (a pick-up at one location; the norm in a broadcast script whose slug lines
carry no scene number) produced the same reference. Reproduced in the new
regression test on the pre-fix code: both rows are `0. I/T - KLINIKUM / OP`, and
the apply creates **one** scene instead of two.

## Decision — option 1 of the issue (unique at the preview boundary)

Two changes, both at the owning layer:

1. **The ordinal is derived, not counted.** `chunk_ordinal = chunk_first_scene + 1`
   (the chunk's own 1-based position in the preview). Two rows of ONE chunk stay
   apart through `index_in_chunk`, as before. A counter that must be advanced by
   hand for every row is exactly what drifted here.
2. **The boundary guarantees the 1:1 relation.** New
   `core::ai::preview::ensure_unique_draft_refs(&mut [DraftScene]) -> usize`: the
   first row of a reference keeps it verbatim (that is the value a reviewer may
   already have seen), each repeat is suffixed `#2`, `#3`, … until unused. It runs
   once, after the chunk loop and **before** the Pass-2 continuity scan (which
   stamps provenance with the references it reads — a later rename would leave
   those pointing at a row that no longer carries that value). Returns the rename
   count: a nonzero value is a producer regression the worker logs
   (`tracing::warn!`), never a normal state. Idempotent.

Rejected: option 2 (key the apply by row identity). It moves `openapi.yaml` and
the Flutter client for a defect option 1 removes, and it would turn a preview
defect into a permanent wire change. Also rejected: weakening the `409` — the
refusal is correct for its case (two decisions for one row is a client bug).

## Discovery evidence

- **Index:** project `breakdown-rs`; `scripts/check-graph-freshness.sh` → **FRESH**
  at `ae6ee33` (2026-12-13), i.e. the queries below ran **before** this branch's
  edits. `check_index_coverage` on the six touched paths reports
  `no_recorded_issue` / `metadata_changed` (the branch edits) for five and
  `metadata_match` for `backend/crates/api/src/handlers/mod.rs`; the source reads
  are the authority for the post-change tree.
- **Graph (symbol / meaning):**
  - `trace_path(stable_draft_ref, inbound)` → **5** callers: exactly **one**
    production (`ScriptImportWorker::process_segmented_with_cast`, hits at
    1354/1808/2255) plus four `preview_tests` cases. So the reference has a single
    producer — the ordinal bug is not duplicated anywhere, and the fix is complete
    at that one site.
  - `trace_path(draft_row_ref, inbound)` → **174** callers (paged, `has_more`),
    spanning `plan_scene_apply`, `resolve_continuation`,
    `validate_continuity_selections`, the continuity candidate/gap builders and the
    `infra` apply worker. The value is the addressing primitive of the whole
    plan/apply path, which is why "make the row set match the sendable decisions"
    belongs at the producer and not at each consumer.
  - `search_code(stable_draft_ref)` → 25 raw matches over 20 symbols; the two
    directories are `backend/` (19) and `openspec/` (1, prose). No Dart call site:
    the Flutter client treats `draft_ref` as an opaque key
    (`preview_screen.dart`, `continuity_gap.dart` — which reimplements the same
    `scene-$index` fallback), so no client change is owed.
- **Text (occurrence only):** `grep -rn "draft_ref\": \""` → 7 hand-built fixtures
  (`handler_ai_import_ports.rs`, `ai_import_fixture_test.rs`,
  `preview_tests.rs`); none asserts a *generated* reference, so no fixture had to
  move. The `409` test `apply_rejects_a_duplicate_mapping_with_its_own_code`
  passes unchanged.
- **Not the graph (and why):** nothing here — no macro-generated dispatch and no
  Dart construction sites involved.

## Tasks

- [x] `core`: `ensure_unique_draft_refs` + `DRAFT_REF_REPEAT_SEPARATOR`, exported
      from `core::ai`.
- [x] `infra`: derive the ordinal from the preview's row count; run the pass before
      Pass 2 and warn on a nonzero rename count.
- [x] `core` tests: the `293.pdf` shape (two rows, one ref, one figure each), a
      three-way repeat with idempotence, and the healthy zero-rename case.
- [x] `infra` tests: the same shape through the production extraction worker
      (references stay apart) and through the apply worker (two CREATE COMMANDS,
      not one row carrying the union, not a `409`). Both fail on the pre-fix code.
- [x] `integration-tests` tier-4: the same shape through the real
      `SceneCommandsImpl` + scene projector, asserting BOTH `projection_scene`
      rows through the read adapter — the only layer that can establish "reaches
      the read model".
- [x] CI wiring: `--test ai_script_apply_scene_scores` added to the SierraDB
      round-trip step, which decides by exclusive `--test` list — a file no list
      names never runs (the workflow says so itself). The sibling
      `ai_script_apply_shooting_days` was in the same gap since it landed and is
      added with it; both were run locally before wiring.
- [x] `CHANGELOG.md` `[Unreleased]`, version bumps `core` 0.88.0 → 0.89.0 (new
      public function), `infra` 0.98.3 → 0.98.4; `api` only re-pins both.

## Version bumps

| Crate | Previous | New | Bump type | Reason |
|---|---|---|---|---|
| `core` | 0.88.0 | 0.89.0 | MINOR | New public `ensure_unique_draft_refs` (additive API) |
| `infra` | 0.98.3 | 0.98.4 | PATCH | Producer fix inside the extraction worker; no public API change |
| `api` | 0.76.5 | 0.76.5 | none | Consumes no new API; re-pins `core`/`infra` only |

## Acceptance criteria mapping

| AC | Evidence |
|---|---|
| A preview with two rows on one `draft_ref` applies, and **both** rows reach the read model | two layers, because one cannot prove both: `script_apply_dispatches_two_create_commands_for_two_rows_of_one_heading` (`infra`, fake ports — two create commands, distinct aggregate ids, was one command before the fix) and `script_apply_keeps_two_rows_of_one_heading_apart` (tier-4, real command adapter + projector — both `projection_scene` rows found through `SceneRepositoryImpl`) |
| Regression test at the fix's layer, 293.pdf shape, not a synthetic duplicate decision | `script_worker_keeps_two_rows_of_one_heading_apart` (`infra`): two chunks with one heading through the production extraction worker, one decision per row |
| `apply-duplicate-mapping` still fires; `apply_rejects_a_duplicate_mapping_with_its_own_code` keeps passing | handler untouched; the API test passes |
| The full-corpus sweep gets past `293.pdf` | **not locally verifiable** — needs the out-of-tree PDF corpus plus a paid model run (`AI_EVAL_CORPUS_LIMIT=2`); the acceptance is the nightly/`workflow_dispatch` round trip |

**Note on test scope.** The `infra` apply test injects `FakeSceneCommands`, which
records dispatched commands and performs no persistence or projection; it is named
`…dispatches_two_create_commands…` for exactly that reason. Claiming read-model
reach from it was a CodeRabbit finding on PR #1100 and is what the tier-4 test was
added for.

## Out of scope

- The read-model classes the same sweep reports on `292.pdf`
  (`scenes_without_synopsis`, `scenes_undressed`) — #1089's band half, #1090's
  non-goal.
- Which model the sweep runs (#1090, PR #1096) and the curated catalogue (#1079
  AC5).
- The fold's multi-row behaviour itself (`fold_chunk_rows`) — keeping a second row
  is intended; only its reference is reconciled here.
