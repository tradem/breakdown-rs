<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Tasks — Task vs Please orchestration spike (issue #1010)

## Phase 1 — Baseline and design

- [x] 1.1 Read the monorepo, backend and frontend `AGENTS.md` files plus the
      workflow-hardening instructions.
- [x] 1.2 Create this OpenSpec change (`proposal.md`, `design.md`, `tasks.md`),
      focused on evaluation rather than production migration.
- [x] 1.3 Inventory the six scenarios (cwd, env, inputs, outputs, safety
      guards) in `design.md`.
- [x] 1.4 Produce the command/target naming proposal including future `web:*`.
- [x] 1.5 Define the shared behavioral fixtures and the scorecard before
      implementing either candidate.
- [x] 1.6 Record baseline complexity (21 workflows / 4,858 lines / 174 `run:`
      blocks; root 12/2,402; backend 24/7,114; Flutter 15/2,216).

## Phase 2 — Shared test fixtures

- [x] 2.1 Isolated temporary-directory fixtures (never real `.env` or artifact
      paths).
- [x] 2.2 Fake `cargo`, `flutter`, `docker` (and `reset-dev-data`) executables
      recording argv, cwd, selected env and exit codes.
- [x] 2.3 Cases: success, tool failure, missing required variables, invalid
      certificate, argument forwarding, output detection.
- [x] 2.4 Deterministic tests without wall-clock thresholds.
- [x] 2.5 No destructive operations, signing, publishing or credentials in the
      fixtures.

## Phase 3 — Task implementation

- [x] 3.1 Root `Taskfile.yml` and namespaced local includes under `tasks/`.
- [x] 3.2 Rust, Flutter, Docker and non-destructive dev scenarios.
- [x] 3.3 Reusable Flutter tasks with explicit variable contracts and
      preconditions (tool, defines, X.509/placeholder CA).
- [x] 3.4 `internal` helpers (`rust:require-cargo`, `flutter:check-dev-ca`)
      hidden from the public command surface.
- [x] 3.5 `.CLI_ARGS` demonstrated with `dev:reset -- plan --level business`
      and `--help`.
- [x] 3.6 Focused contract tests for task expansion and behaviour with fake
      tools (24 tests).
- [x] 3.7 Evaluate optional incremental declarations; omitted with a guard
      test because they would be unreliable/misleading.
- [x] 3.8 Document the consumer view and library maintainability separately in
      the report.

## Phase 4 — Please implementation

- [x] 4.1 Isolated Please bootstrap/configuration with pinned version
      (`.plzconfig`, Please 17.37.0).
- [x] 4.2 Local custom build definitions for Cargo invocation and Flutter
      analyze/test/APK (`spike/build-orchestration/please/build_defs/`).
- [x] 4.3 Current build-rule mechanisms only, no archived Pleasings dependency.
- [x] 4.4 Declare inputs and outputs for cache-sensitive targets (sources,
      manifests, configuration, generated client, certificate inputs).
- [x] 4.5 Demonstrate cache reuse, input-change invalidation and no stale
      failure success in the contract tests.
- [x] 4.6 Non-hermetic developer operations on the `plz run` path.
- [x] 4.7 Wrapper execs the original script in place (BASH_SOURCE root
      resolution preserved); native command construction elsewhere.
- [x] 4.8 Focused rule/contract tests using example targets and fake tools
      (19 tests).
- [x] 4.9 Document per-rule sandbox exceptions and host accesses
      (`sandbox = False` for APK/Docker, per-rule `pass_env`).

## Phase 5 — Real smoke runs and CI parity

- [x] 5.1 Real bounded Rust test (`cargo test -p breakdown_core`) for Task and
      `plz test //:rust_test_core`.
- [x] 5.2 Real Flutter analysis and a bounded Flutter test for both candidates.
- [x] 5.3 Real development APK build with the developer's gitignored local
      configuration (no invented or committed credentials).
- [x] 5.4 Local Docker image build without pushing (blocked in the local
      environment by Docker DNS to crates.io — recorded in the report).
- [x] 5.5 Only the non-destructive `plan`/`--help` dev-command examples.
- [x] 5.6 Isolated manual CI workflow comparing the representative commands.
- [x] 5.7 No full CI matrix, mutation testing, nightly AI suites or release
      pipelines.

## Phase 6 — Evaluation and decision artifacts

- [x] 6.1 Spike report (`spike/build-orchestration/report.md`) with setup,
      consumer examples, library examples, test evidence, cache behaviour,
      limitations and failure modes.
- [x] 6.2 LOC/configuration comparison with semantic explanation.
- [x] 6.3 Classify each shell-script responsibility (declarative rule, native
      tool, tested CLI, CI-only).
- [x] 6.4 Update this OpenSpec change with the actual findings and follow-up
      implementation scope.
- [x] 6.5 Recommendation (Task) with evidence.
- [x] 6.6 Proposed ADR (ADR-043, Status Proposed — human review pending).
- [x] 6.7 Dagger follow-up not proposed (Task is satisfactory).
- [x] 6.8 No production workflow migration and no existing script deleted.

## Phase 7 — Binding delivery rules and follow-up

- [x] 7.1 Record binding delivery rules in ADR-043 (§"Binding delivery rules")
      and the spike report: one command definition per Task target + `devtool`
      subcommand, CI workflow only setup/`env:`/`task -x`/`uses:`, no new
      developer shell scripts, Python stdlib-only `devtool`, declarative
      Taskfiles, one environment-precedence implementation, delete a script
      only after parity tests pass, no secrets, hardened release paths.
- [x] 7.2 Create follow-up implementation issue #1116 (ASD-STE100) with phases,
      parity tests, workflow migration, guard test and acceptance criteria.
