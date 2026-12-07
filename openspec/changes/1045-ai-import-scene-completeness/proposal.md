<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3 (neuralwatt) -->

# Proposal — scene completeness for a fully accepted AI-import apply (issue #1045, ASD-ST100)

Intervention on the AI script import (ADR-041). The measured defect: an apply that ends in
`done` with `unapplied_outfits: []` can still leave every third cast link without a look, one
scene in five without a synopsis and — in the reported cases — scenes without a shooting day.
Nothing in the terminal result names those gaps, so "no unapplied outfits" reads as "complete".

## Discovery evidence

- Index: project `breakdown-rs`, `scripts/check-graph-freshness.sh` → FRESH (`1e90a88`,
  2026-12-07T06:16:18Z), generation `2026-12-07T06:16:15Z`.
- Graph (meaning): `search_graph` for `.*ApplyPlan.*` / `.*[Cc]ontinuity.*` locates the two
  structures this change reads — `ScriptApplyPlan` (`core/src/ai/preview.rs`, `scenes` +
  `unapplied_outfits`) and `OutfitContinuityGap` (`core/src/ai/continuity.rs`). `ApplyImportSummary`
  (`core/src/ai/views.rs`) is built in exactly one production place per document kind
  (`api/src/apply_runner.rs::run_script` / `run_schedule`), so a new field has one writer.
- Text (occurrence): `rg 'unapplied_outfits'` → 7 production files, all covered by the graph rows
  above; `rg 'unresolved_continuity|scene_completeness|CompletenessGap'` → **0 hits**, i.e. no
  completeness accounting exists today.
- Coverage: `check_index_coverage` on all seven evidence paths → `no_recorded_issue` /
  `metadata_match` (the corpus manifest is not indexed — it is data, read directly).
- Not the graph (and why): `backend/config/ai_eval_corpus.tsv` is a TSV manifest, not code.

## The gap in the current contract

`plan_scene_apply` already holds everything a completeness verdict needs — per accepted row the
`SceneDetails` (with `summary`), the figures, the planned outfits per figure identity, and the
`PlannedShootingDay`. What it does **not** do is compare those three lists against each other:

1. a figure of the row with no outfit produces no `UnappliedOutfit` (that list only records
   outfits that *existed* and failed), so it vanishes silently;
2. an offered continuity gap the reviewer left unselected is indistinguishable, in the result,
   from a figure the preview never offered a candidate for;
3. a blank `summary` and an unassigned day are not reported at all.

## Decision — the server semantics for an incomplete apply

**Report, never silently succeed; do not hard-reject.** The terminal `ApplyRunOutcome::Succeeded`
summary gains `unresolved_completeness`: one structured entry per gap, each naming the draft row,
the document scene number, the field and — for a missing look — the figure and the candidates the
preview offered. A non-empty list is the machine-readable "succeeded with N unresolved items"; it
never appears as an HTTP failure, because a blank synopsis or an unscheduled scene can be a
legitimate reviewer decision, and turning that into a 4xx would block flows the domain permits.

Rejected alternative: a new blocking `ApplyGateError` variant. It would fail the *whole* apply for
one incomplete row, discard the 40 complete ones, and force the reviewer to re-run a paid model
import — the opposite of what the issue asks for. The gate stays where it is (`ensure_script_applyable`
for unresolved *uncertainties*, which are pre-review blockers); completeness is a post-apply
verdict and belongs in the verdict.

## PR stack

The issue's acceptance criteria span three separable subsystems, so it lands as a stack. Each PR is
independently reviewable and green on its own.

| # | PR | Delivers | Criteria |
|---|---|---|---|
| 1 | `feature/1045-1-scene-completeness-contract` | Pure core contract: offered-gap capture in `plan_scene_apply`, `completeness::scene_completeness`, unit + mutation tests. No wiring, no wire change. | foundation for 3/4/5 |
| 2 | `feature/1045-2-completeness-on-the-wire` | `ScriptApplyResult` → `ApplyImportSummary.unresolved_completeness`, `apply_runner` mapping, OpenAPI regen, API/contract tests, docs. | 4, 5, part of 6 |
| 3 | `feature/1045-3-api-round-trip-harness` | `cucumber` Gherkin suite over the public HTTP API with a deterministic fixture provider, corpus manifest as mandatory input, mutation fixtures proving each assertion bites. | 7, 9 |
| 4 | `feature/1045-4-live-corpus-nightly` | Live/nightly job: GDrive corpus materialisation + real provider, five script examples + `Drehplan_1.pdf` schedule round trip, idempotent re-apply, per-document failure report. | 1, 2, 6, 8, 10 |
| 5 | measured extraction/review fixes | Whatever PR 4's report shows for blank synopsis / missing cast / offered-gap resolution. Deliberately not guessed in advance. | 3 |

## Non-goals

- No fabrication of wardrobe to make a corpus assertion green (`continuity.rs` already refuses to
  invent garments; this change does not weaken that).
- No new provider, no new model call, no change to the extraction prompts in PR 1–4.
- Confidential PDFs stay out of Git; only the manifest expectations are committed.
