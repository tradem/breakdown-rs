<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — Evaluate Task and Please for unified build and developer-task orchestration (issue #1010)

## Why

Build and developer automation is spread across 21 GitHub Actions workflows
(4,858 YAML lines, 174 `run:` blocks at spike time), 12 repository-root scripts
(2,402 lines), 24 backend scripts (7,114 lines) and 15 Flutter scripts (2,216
lines). Local commands and CI commands drift apart, toolchain setup and command
construction are repeated, and there is no consistent consumer-facing command
vocabulary across the Rust backend, the Flutter client, Docker and a future
WebUI. The issue asks two primary candidates — **Task (go-task)** and **Please
(please.build)** — to be evaluated with equivalent vertical slices, not a
general build-system survey.

## What changes

A **spike-only contribution** (no production migration, no change to required
CI jobs, no release or signing path touched):

- a root `Taskfile.yml` plus a namespaced local task-library layout
  (`tasks/rust.yml`, `tasks/flutter.yml`, `tasks/docker.yml`, `tasks/dev.yml`)
  covering the six required scenarios;
- an isolated Please bootstrap (`.plzconfig` plus root `BUILD`) and a local
  `build_defs` library at
  `spike/build-orchestration/please/build_defs/defs.build_defs` with reusable
  `cargo_test`, `flutter_analyze`, `flutter_test`, `flutter_apk`, `docker_image`
  and `dev_command` rules;
- shared deterministic fixtures (fake `cargo`, `flutter`, `docker`,
  `reset-dev-data`) and contract tests under `spike/build-orchestration/tests/`
  that drive both candidates in isolated temporary repositories;
- a manual, isolated draft workflow `.github/workflows/spike-build-orchestration.yml`
  (`workflow_dispatch` only, SHA-pinned actions, no secrets/releases/pushes);
- the spike report `spike/build-orchestration/report.md` with the evidence,
  the weighted scorecard, the procedural-logic boundary classification and the
  recommendation;
- a proposed ADR (`ADR-043`, Status **Proposed**) with the binding delivery
  rules (Task target + Python stdlib-only `devtool`, no hand-maintained
  developer shell scripts, CI = setup/`env:`/`task -x <target>`); acceptance is
  left to human review;
- the follow-up implementation issue
  [#1116](https://github.com/tradem/breakdown-rs/issues/1116) (ASD-STE100) for
  the phased `devtool` migration.

## Discovery evidence

- **Index:** project `breakdown-rs`; `scripts/check-graph-freshness.sh` →
  **FRESH** (`55508ad`, 2026-12-15T18:44:06Z), generation
  `2026-12-15T18:44:03Z`, mode `full`.
- **Graph (symbol / meaning):**
  - `search_code("build-test-apk")` → the wrapper script
    `frontend-flutter/scripts/dev/build-test-apk.sh` (module + `usage`
    function) and its references in `frontend-flutter/docs/release-process.md`
    and `CHANGELOG.md`: the script is the single existing dev-APK definition.
  - `search_code("reset-dev-data.sh")` → 47 raw matches across 4 directories;
    production calls go through the maintenance binary
    (`infra::dev_reset::{business,plan,backup}`) and the script wrapper; the
    script's own `RESET_DEV_DATA_BIN` seam is the documented testability hook
    used by the fixtures.
- **Text (occurrence — deliberately `rg`/`python`):** workflow/script counts
  are plain-text facts over `.github/workflows/*.yml` and `*/scripts/**` (21
  workflows, 4,858 lines, 174 `run:` blocks; root 12/2,402; backend 24/7,114;
  Flutter 15/2,216). The Dart-define list, dotenv loader and CA precondition
  are shell text inside `build-test-apk.sh`; the `run:` invocations of
  `flutter analyze` / `flutter test` are workflow YAML text.
- **Coverage:** `check_index_coverage` over
  `backend/scripts/reset-dev-data.sh`, `frontend-flutter/scripts/dev/build-test-apk.sh`,
  `backend/Dockerfile`, `.github/workflows/{flutter-ci,ci}.yml` →
  `backend/scripts/reset-dev-data.sh` is `partial` (`parse_partial`, ranges
  195, 204–574 — the shell wrapper exceeded the parser's range), so its body
  was read directly from source; the other four paths report
  `no_recorded_issue` with `metadata_match` (best-effort, not proof of
  completeness) and were read directly where used.

## Non-goals

- No migration of production workflows, required checks, release pipelines or
  existing scripts.
- No durable `reset-dev-data.sh business` execution, no image push, no
  deployment, no signing or publishing.
- No committed `frontend-flutter/.env.build-test`, keystore, certificates or
  tokens; no archived Pleasings dependency; no remote execution/cache service.
- No Dagger, Bazel or other build-system implementation; Dagger stays a
  conditional follow-up only.
