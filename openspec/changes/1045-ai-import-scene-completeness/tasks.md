<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3 (neuralwatt) -->

# Tasks — issue #1045 scene completeness (stack)

## PR 1 — core contract (`feature/1045-1-scene-completeness-contract`)

- [x] `core/src/ai/completeness.rs`: `CompletenessField`, `CompletenessGap`, `CompletenessCharacter`,
      `scene_completeness(&ScriptApplyPlan)`, `ScriptApplyPlan::unresolved_completeness()` helper.
- [x] `ScriptApplyPlan.offered_gaps: Vec<OfferedContinuityGap>` — the preview's continuity gaps for
      this plan, with the candidates each offered and whether the reviewer resolved it.
      Populated in `plan_scene_apply` (the only place holding preview + decisions).
- [x] Unit tests: blank synopsis, cast member without a look (offered gap unresolved vs. never
      offered), scene without a day, a fully complete plan yields none, ordering is stable.
- [x] Mutation-style tests: flipping each single input to its defective value fails exactly the
      matching assertion with the exact diagnostic (the "gate bites" proof the issue asks for).
- [x] `mod.rs` re-exports; `cargo test -p breakdown_core`, `cargo clippy -p breakdown_core`, `cargo fmt --check`.

## PR 2 — on the wire

- [x] `ScriptApplyResult.unresolved_completeness`, mapped in `api/src/apply_runner.rs::run_script`.
- [x] `ApplyImportSummary.unresolved_completeness` with `#[serde(default)]` (ADR-021 additive).
- [x] `UPDATE_OPENAPI=1 cargo test -p api --test contract openapi_drift`.
- [x] API/contract tests: the field is present on `GET /ai-import/jobs/{id}`, empty for a complete
      fixture apply, populated for a defective one.
- [x] Docs: `backend/.github/instructions/ai-import.instructions.md` + `backend/CHANGELOG.md`.

## PR 3a — composition root as a library seam (issue #1045)

- [x] `api::composition::{build_app, BootedApp, AiShutdown}` — the `main` body moved
      verbatim; the 18 supervisors are owned by `BootedApp` instead of `main`'s scope.
- [x] `main` is tracing init → `build_app` → bind → `serve`.
- [x] Full-stack case `crates/api/tests/composition.rs` (gated on
      `BREAKDOWN_FULL_STACK_TESTS=1`): composes against the dev stack, asserts
      `GET /v1/health` names postgres/sierradb/vault with postgres+sierradb `Healthy`, and
      that the teardown returns. Verified green locally against the running dev stack.
- [x] Doc references to `main.rs` as the composition root updated (`AGENTS.md` §1,
      `local-dev-runtime`, `ai-import`, `idiomatic-rust`).

## PR 3b — API round-trip harness (deterministic)

- [ ] `cucumber` dev-dependency in `crates/integration-tests`; `features/ai_import_corpus_round_trip.feature`.
- [ ] Step definitions: hierarchy + membership through public endpoints, upload, bounded polling,
      accept/decision payload identical to the client, read back via `GET /v1/episodes`,
      `/v1/scenes?episode_id=…`, `/v1/scenes/{id}`, outfit relations, shooting days.
- [ ] Deterministic fixture provider (no live model) so the suite runs on every PR.
- [ ] Corpus manifest as mandatory input: an absent file fails the scenario, never skips it.
- [ ] Mutation fixtures: blank synopsis / one undressed cast member / one missing day each fail
      with the exact diagnostic naming document, scene, character and field.

## PR 4 — live corpus nightly

- [ ] Nightly workflow job: GDrive materialisation + real provider credentials; missing corpus or
      provider config fails loudly in that job only.
- [ ] All six manifest entries mandatory; five script round trips with exact scene counts and
      ordered labels; `Drehplan_1.pdf` schedule round trip preserving the script data.
- [ ] Second apply of the same review is idempotent (counts unchanged).
- [ ] Per-document report: job id, scene label, character, missing field for every failure.

## PR 5 — measured extraction/review fixes

- [ ] Driven by PR 4's report only: blank synopsis / cast grounding / offered-gap resolution.
