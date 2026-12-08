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

## PR 3c — containers + the test-double transport seam (4a)

- [x] The four ephemeral container fixtures (Postgres, SierraDB, Garage, Vault) moved from
      `crates/integration-tests/tests/fixtures.rs` into `test_support::containers` behind a
      `containers` feature — the harness must live in `crates/api/tests/`, and
      `integration-tests` may not depend on `api` (AGENTS.md §4). `fixtures.rs` re-exports them, so
      no existing integration test changed.
- [x] URL-only spawners added (`spawn_postgres_url`, `spawn_sierradb_url`) plus
      `VaultFixture::token_file_path`, for a consumer that composes its own pools and reads its
      configuration from the environment.
- [x] `crates/api/tests/composition.rs` boots against its own containers: no dev stack, no
      `.env.local`, asserting `postgres`, `sierradb` and `vault` healthy and the teardown returning.
- [x] `.github/workflows/integration-tests.yml`: the case now runs in the "Testcontainers
      integration tests" job (`BREAKDOWN_FULL_STACK_TESTS=1`, all three images pre-pulled there),
      so the seam is enforced in CI instead of only on a dev machine with a running stack.
- [x] `#[cfg(feature = "test-support")]` transport seam in `infra::ai::transport`:
      `AI_IMPORT_TEST_PROVIDER_BASE_URL` repoints every hosted provider base URL
      (`hosted_provider_base_url`) and hands back an unpinned client, because the issue-#170
      address guard and the HTTPS-only redirect policy reject any local double by design.
      Compiled out of release builds; the curated registry stays a table of static literals.
- [x] Unit tests: the override mapping per provider, the value contract (blank = off, trailing
      slash trimmed), a loopback `http://` double reachable through the seam, and the control that
      the same loopback host is still refused without the override.

## PR 3b — API round-trip harness (deterministic)

- [x] `cucumber` dev-dependency in `crates/api` (NOT `crates/integration-tests`: that crate may not
      depend on `api`, AGENTS.md §4, so a real HTTP suite cannot live there — the 4a fixtures were
      moved to `test_support` for exactly this). It is its own test target with
      `harness = false` — cucumber's `run_and_exit` is what turns a failed scenario into a failing
      build, and it needs its own `main`; it also must not share a binary with other cases, because
      `build_app` is configured through the process environment. Feature file:
      `crates/api/tests/features/ai_import_corpus_round_trip.feature`, runner
      `crates/api/tests/ai_import_round_trip/main.rs`, harness `…/harness.rs`.
- [x] Step definitions: hierarchy + membership through public endpoints, upload, bounded polling,
      the client-identical accept payload, read back via `GET /v1/scenes?episode_id=…`,
      `GET /v1/scenes/{id}` (cast, outfit beats, day links) and `GET /v1/episodes/{id}/shooting-days`.
      Nothing reads SQL, a projection repository or the event store.
- [x] Deterministic fixture provider (no live model) so the suite runs on every PR: a local
      OpenAI-compatible `/chat/completions` double reached through the 4a transport override, which
      answers per chunk from the chunk text the pipeline already cut.
- [x] Mutation modes: blank synopsis / undressed cast member / missing day each produce their own
      `unresolved_completeness` entry (`synopsis` / `cast_look` + figure / `shooting_day`), asserted
      per scenario; the run prints a per-document report (job id, scene, field, figure) on failure.
- [x] Idempotence: applying the same review twice leaves the read model unchanged.
- [ ] Corpus manifest as mandatory input for the LIVE mode (nightly): the deterministic gate cannot
      ship the confidential PDFs, so it imports a synthetic three-scene document with the same
      shape; the manifest-driven live run is PR 4 below.

## PR 4 — live corpus nightly

- [ ] Nightly workflow job: GDrive materialisation + real provider credentials; missing corpus or
      provider config fails loudly in that job only.
- [ ] All six manifest entries mandatory; five script round trips with exact scene counts and
      ordered labels; `Drehplan_1.pdf` schedule round trip preserving the script data.
- [ ] Second apply of the same review is idempotent (counts unchanged).
- [ ] Per-document report: job id, scene label, character, missing field for every failure.

## PR 5 — measured extraction/review fixes

- [ ] Driven by PR 4's report only: blank synopsis / cast grounding / offered-gap resolution.
