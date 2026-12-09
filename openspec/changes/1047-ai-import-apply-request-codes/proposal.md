<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — the apply REQUEST refusals answer registered, branchable problem codes (issue #1047)

Intervention on the AI script import's apply endpoint (`POST /v1/ai-import/jobs/{id}/apply`).
No new subsystem, no new dependency, no schema change. One wire-surface change: twelve
expected request refusals stop answering the single content-free `422 domain.validation`
and answer their own registered codes with the offending entry as a declared S0 extension.

Tracking issue: **ASD-ST100**. This slice covers acceptance criteria 6 and the test half of
9; criteria 1/2/10 need a running backend plus the PDF corpus and are recorded as
not-locally-verifiable (see "Out of scope").

## Discovery evidence

- **Index:** project `breakdown-rs`; `scripts/check-graph-freshness.sh` → **FRESH**
  (`fb1fc08`, 2026-12-09T07:04:40Z), generation `2026-12-09T07:04:37Z`, mode `full`.
  The queries below ran against that generation, i.e. **before** this branch's edits — a
  reindex is not part of this change (`check_index_coverage` reports
  `metadata_changed` on every touched path, so the verdicts are provisional for the
  post-change tree and the source reads below are the authority).
- **Graph (symbol / meaning):**
  - `trace_path(aiApplyErrorCopy, inbound)` → **2** callers, exactly **one** production
    (`_AiApplySectionState.build`) plus the widget test. So the apply card is the single
    render point for every apply refusal — extending the switch and adding one context
    line there is complete, no second surface has to be updated.
  - `trace_path(aiApplyErrorCopy, outbound)` → `otherBlockCopy` (+ one unrelated
    same-named Dart symbol), i.e. the existing extension-reading helpers are the shape the
    new context line follows.
  - `trace_path(apply_ai_import, inbound)` → **0** callers: the handler is reached through
    axum route registration, which the graph does not model as a call edge. Recorded
    honestly rather than treated as dead code; the router registration and the 183 tests in
    `handler_ai_import_ports` are the evidence that it is live.
- **Source read (the twelve sites are only provable by reading the body):** the refusals
  are twelve `ApiError::Validation(..)` literals inside `apply_ai_import`, in a fixed
  evaluation order (accept-as-is contradiction → mappings loop → mapping bound → outfit
  bound → episode-group bound → group loop → acknowledgement loop → gate → day-group
  bound → day loop). `rg "ApiError::Validation"` was the LOCATE step (a literal search);
  the branch order and the extension values had to come from the body.
- **Text search (correct tool, literal strings):** `grep domain.validation` across
  `backend/crates/api/tests/` found the three existing tests that asserted the old code —
  they are the regression surface and are updated, not deleted.
- **Not the graph (and why):** the Flutter ARB keys and the Fluent message ids are literal
  strings (`lib/l10n/*.arb`, `crates/api/locales/*/errors.ftl`); `bundle_coverage` and
  `problem_golden` are the completeness gates for those, not a graph traversal.

## The defect

`apply_ai_import` answered `ApiError::Validation(..)` for twelve request shapes that a
real review screen reaches — a stale preview, a double tapped group, an `accept_as_is`
submit with edits, a list longer than the preview. `ApiError::Validation` renders
`422 domain.validation` with **no extension fields at all**, so:

1. the client could not branch (`aiApplyErrorCopy` fell through to `aiApplyErrorGeneric`,
   rendering literally `domain.validation`);
2. `domain.validation` is also the code for every unrelated domain validation in the API,
   so even a log could not distinguish the cases;
3. the reviewer of a 40-row preview was told "something in your request is wrong" with no
   row, group, review question or number to look at.

Both harm the ASD-ST100 symptom directly: an episode exists, the apply never completed, and
the only artefact is an opaque code.

## Non-defects (checked, deliberately NOT changed)

The rest of the issue's enablement chain is already shipped and was re-verified rather than
rebuilt:

| Gate from the issue | State on `fb1fc08` |
|---|---|
| apply context / episode in the job's block | `AiApplyState.context` + `_EpisodePickerRequired` notice; `409 ai-import.target-missing` otherwise |
| every episode group resolved | `hasResolvedGroupTargets` + `_UnresolvedGroupsNotice` (creatable / incomplete / duplicate number, each named) |
| every blocking uncertainty acknowledged | acknowledge panel, one row per `(scene_index, field)` pair (#821); `409 ai-import.apply-blocked` with `blocking_uncertainties` |
| the separate review acknowledgement | `ai-apply-review-checkbox`, always rendered |
| resolved target block + no live apply run | `ai-import.target-missing` notice / `ai-import.apply-in-flight` notice with takeover (#805/#863) |
| blocked run is a durable, resumable run | `POST` answers `202` and persists the request on the run slot (#899); a pre-dispatch refusal therefore writes nothing at all |
| retry after an in-preview episode create adopts it | `adoptCreatedEpisode` (#665) with its own controller tests |

`canApply` has **no** silent false: every conjunct maps to a rendered affordance (and
`state.outcome != null` / `rows.isEmpty` are states where no button exists at all). That is
criterion 4, and it needed no code change — it needed the audit above.

## Plan

1. **core / `error_registry.rs`** — twelve new entries after
   `AI_IMPORT_APPLY_UNKNOWN_CONTINUITY_CANDIDATE`, each declaring its S0 extension
   whitelist. `PROBLEM_CODE_COUNT` 121 → 133. Status split follows the recovery:
   **422** where the request exceeds what the immutable preview carries
   (`apply-mapping-count-exceeded`, `apply-outfit-decision-count-exceeded`,
   `apply-episode-group-count-exceeded`, `apply-shooting-day-group-count-exceeded`) or
   contradicts itself (`apply-contradictory-outcome`); **409** where the screen is stale or
   the request is ambiguous (`apply-duplicate-mapping`, `apply-duplicate-episode-group`,
   `apply-unknown-episode-group`, `apply-duplicate-create-number`,
   `apply-unknown-acknowledgement`, `apply-duplicate-shooting-day-group`,
   `apply-unknown-shooting-day-group`).
   The `unknown-*` codes are deliberately **not** folded into the existing `apply-missing-*`
   pair: "the preview has something the request does not decide" and "the request names
   something the preview does not carry" are opposite staleness directions and the reviewer
   fixes them differently.
2. **api / `problems/mod.rs`** — ONE new `ApiError` variant,
   `AiImportApplyInvalidRequest { code: ProblemCode, extensions: Vec<(&'static str,
   serde_json::Value)> }`, and one render arm folding the pair into the existing builder.
   One variant, not twelve: the branches differ only in *which registered code* and *which
   declared fields* they emit, and the builder already refuses to put an undeclared field on
   the wire — so the registry stays the whitelist and the variant cannot be used to invent a
   code.
3. **api / `handlers/mod.rs`** — the twelve sites switched from
   `ApiError::Validation(..)` to the new variant, each carrying its extension. Evaluation
   order is unchanged (the same bounds fire before the same repository reads), so the
   `#404`/CWE-639 pre-checks keep their position. The request-field doc comments name the
   codes now that the OpenAPI artefact documents them.
4. **api / locales `en` + `de`** — one Fluent message per code, no interpolation (the
   context travels in the extensions, never in the localized prose).
5. **api / tests** — `problem_golden` (sample extension values, so every new code's
   document is snapshot-locked), `bundle_coverage` (bijection registry ↔ both bundles), and
   twelve branch tests in `handler_ai_import_ports` asserting code **and** extensions;
   three pre-existing tests updated from `domain.validation` to the code they actually
   exercise.
6. **Flutter / `apply_controller.dart`** — twelve `aiApplyErrorCopy` cases (plus the
   pre-registry `ai_import.*` snake_case spellings, so an older backend cannot dead-end),
   and one new `aiApplyErrorContext` helper that renders the refused entry from the same
   extensions. Both degrade honestly: an absent extension renders the narrative alone, never
   a placeholder.
7. **Flutter / `apply_screen.dart`** — one `ai-apply-error-context` line under the
   narrative. Absent when there is nothing to name (the four "count" refusals describe their
   own fix in the narrative; there is no single entry to point at).

## Acceptance

- `cargo test -p api -p breakdown_core` → **1479 passed, 0 failed** (36 suites).
- `cargo clippy -p api -p breakdown_core --all-targets` → clean; `cargo fmt --all --check`
  → clean.
- `cargo test -p api --test contract` → 30 passed, including `openapi_drift` (regenerated)
  and `problem_documents_match_golden_snapshots`.
- ast-grep guardrails on the changed files: `problem-code-registry`, `discard-result`,
  `s2-extension-ban`, `uuid-v7-only`, `no-stale-series-id`, `membership-gate`,
  `openapi-value-type-nullable`, `allow-panic-lint-justification` → all clean. (`ast-grep
  test` exits 4 on this machine **at the base commit too** — a local CLI version mismatch
  with the pinned 0.51.3, not a change.)
- `flutter analyze lib test` → the two pre-existing generated-localization `deprecated`
  infos only. `flutter test test/features/ai_import` → **860 passed**.
- `scripts/add-spdx-headers.sh --check` → no offender among the touched files.

## Out of scope (recorded, not ticketed)

- **Criteria 1/2/10 (corpus acceptance):** they need a running backend plus
  `292/293/294/Drehbuch_1/Drehbuch_2.pdf` and belong to the related #1045 harness. Nothing
  in this change could be validated against them locally, and claiming otherwise would be
  dishonest.
- **`invalid ScriptContext preview` / `invalid merged preview`:** still `422
  domain.validation`. They are *not* expected request refusals — the client cannot fix a
  stored payload its own write produced — so a registered code there would be a different
  decision (server-corruption signalling), not this one.
- **`409 domain.conflict` for a non-`succeeded` job:** pre-existing generic code on the same
  handler; converting it belongs with the job-state surface, not the request contract.
