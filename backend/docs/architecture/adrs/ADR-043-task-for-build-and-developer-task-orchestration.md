<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# ADR-043: Task as the Command Entrypoint, Native Tools as the Build System, a Tested CLI for Procedural Logic

**Status**: Proposed
**Date**: 2026-12-16
**Related**: ADR-016, ADR-020
**Source change**: `openspec/changes/evaluate-build-task-orchestration`
**Issue**: #1010

## Context

Build and developer automation is spread across workflows, root/backend/Flutter
scripts and inline shell (at spike time: 21 workflows / 4,858 YAML lines / 174
`run:` blocks, plus 51 shell scripts and ~11,700 lines). Local commands and CI
commands can drift apart and there is no consistent consumer-facing command
vocabulary across the Rust backend, the Flutter client, Docker and a future
WebUI.

Issue #1010 evaluated **Task 3.55.0** and **Please 17.37.0** with equivalent
vertical slices (bounded Rust test, Flutter analyze/test, development APK,
local Docker image, non-destructive developer-system command, manual CI
workflow) and deterministic contract tests against fake tools
(`spike/build-orchestration/report.md`).

The evaluation showed:

- **Task** delivers the unified command vocabulary, argument/env/cwd handling,
  preconditions and CI parity with a ~230-line declarative surface, without
  interfering with the native toolchains. Its known quirks (default exit code
  201 unless `--exit-code`; dotenv template-variable shadowing; root-level only
  dotenv; `requires.vars` vs dotenv) are documentable and bounded.
- **Please** delivers a genuine build graph and cache invalidation, a clean
  consumer surface and `plz run` for non-hermetic commands, but its rule
  sandbox resets `HOME` and passes unset `pass_env` variables as empty strings.
  That breaks the default rustup/Dart-pub/Flutter cache resolution and required
  workarounds for Cargo, pub and the unionfs-based Flutter wrapper. Large
  Flutter inputs are copied per rule, Cargo's own incremental target cache is
  discarded on invalidation, and the Docker/Android host state still needs
  `sandbox = False`. Its ~450-line Starlark library still leaves the procedural
  behaviour to a developer CLI and adds a heavier toolchain/bootstrap surface.

Because Cargo, Flutter/Dart, Gradle and Docker remain the authoritative build
tools with their own caching, Please's build-graph benefit is largely
duplicated by the native tools for this repository.

## Decision

Adopt **Task** as the declarative command entrypoint for the monorepo, with two
deliberate boundaries:

1. **Native tools stay authoritative.** Task invokes `cargo`, `flutter`,
   `gradle` and `docker`; it does not model crates, Gradle modules, Docker
   layers or Android targets.
2. **Procedural logic moves to a tested Python/Rust developer CLI**
   (working name `devtool`), invoked by Task. `.env.build-test` precedence
   beyond simple KEY=VALUE dotenv loading, `DEV-<n>` marker selection, artifact
   stamping/naming, SHA-256 reporting and the stateful `reset-dev-data.sh`
   operations belong in that CLI, not in YAML.

Targets are namespaced by area (`rust:*`, `flutter:*`, `docker:*`, `dev:*`;
future `web:*`) via local Taskfile includes. Required CI jobs and workflows are
migrated incrementally to call the same Task targets, one workflow slice at a
time, after this ADR is accepted and the spike artifacts are reviewed.

## Alternatives considered

### Please (please.build)

Rejected as the primary orchestration layer. Its input/output cache is real
and demonstrated (`flutter_analyze` cache reuse, certificate-change
invalidation, failure non-caching), but the sandbox/host-toolchain friction
(empty `pass_env` values, `HOME` reset, per-rule cache exports, package
copying, `sandbox = False` for Docker/APK) and the maintenance weight of a
custom Starlark rule library outweigh the benefit while Cargo/Flutter/Gradle
keep their own caches. Revisit if repository-wide hermetic caching or remote
execution becomes an explicit goal.

### Dagger

Not proposed. Task is satisfactory for the stated goals; Dagger's container
engine/SDK costs and Flutter/Android/adb/keystore integration work are not
justified now. Revisit only if YAML task libraries or the Python/Rust CLI
become unmaintainable, or containerized typed pipeline modules become a
requirement.

### Bazel, Buck2, just, mise, Earthly, Pants, Nx, Nix, Make/cargo-make/xtask

Out of scope for the spike per the issue's exclusion table; no implementation
attempted.

## Consequences

- One consumer vocabulary exists in Task for local and CI use; ad-hoc shell
  wrappers can be retired gradually once equivalent Task targets plus CLI
  subcommands are proven.
- Task's quirks become project conventions: CI and scripts should call
  `task --exit-code` (or `-x`) when the exact child exit code matters;
  `.env.build-test` is loaded at the root Taskfile with shell-side variable
  expansion for the dart defines; no `sources`/`generates`/`status` on shared
  Flutter tasks.
- The developer CLI becomes the tested home for procedural logic (unit tests
  in the CLI's language, not shell-checked YAML/Starlark).
- Please artifacts (`.plzconfig`, root `BUILD`,
  `spike/build-orchestration/please/`) are removed after the ADR decision
  unless the reviewer chooses to keep them as a documented experiment.
- The spike adds no production workflow migration, no release/signing change
  and no new third-party runtime dependency in the application.

## Verification

- Contract suites: `bash spike/build-orchestration/tests/run.sh` (Task and
  Please, isolated temp repos with fake tools).
- Real smoke evidence in `spike/build-orchestration/report.md` (bounded Rust
  test, Flutter analyze/test, dev APK, Docker command construction/attempt,
  non-destructive dev command).
- Post-acceptance migration must keep every existing workflow's required
  check name and behavior; a workflow is migrated only when its Task target
  and the equivalent CLI/procedural path pass the existing CI gates.
