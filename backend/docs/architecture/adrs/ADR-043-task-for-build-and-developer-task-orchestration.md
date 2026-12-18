<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# ADR-043: Task as the Command Entrypoint, Native Tools as the Build System, a Tested CLI for Procedural Logic

**Status**: Proposed
**Date**: 2026-12-16
**Related**: ADR-016, ADR-020
**Source change**: `openspec/changes/archive/2026-12-16-evaluate-build-task-orchestration`
**Issue**: #1010
**Follow-up implementation**: #1116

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
(recorded in the archived issue #1010 spike change).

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
2. **Procedural logic moves to a Python standard-library-only developer CLI,
   `devtool`**, invoked by Task. `.env.build-test` precedence beyond simple
   KEY=VALUE dotenv loading, `DEV-<n>` marker selection, artifact
   stamping/naming, SHA-256 reporting and the stateful `reset-dev-data.sh`
   operations belong in that CLI, not in YAML or Starlark.

Targets are namespaced by area (`rust:*`, `flutter:*`, `docker:*`, `dev:*`;
future `web:*`) via local Taskfile includes. Existing developer shell scripts
under `scripts/`, `backend/scripts/` and `frontend-flutter/scripts/` are
replaced by `devtool` subcommands and deleted once their parity tests pass;
the target state is **no hand-maintained developer shell scripts**.

### Binding delivery rules

These rules are normative for the migration (#1116) and for all follow-up
work:

1. Define each shared developer or quality command in one place: a Task
   target, plus a `devtool` subcommand when the command has procedural logic.
   Never copy the command text into a workflow file.
2. A CI workflow may contain only toolchain setup, `env:` values,
   `task -x <target>`, and `uses:` steps for a shared command. All command
   construction lives in the Task target or in `devtool`.
3. Do not add a new shell script for developer logic. Write the logic in
   Python.
4. `devtool` uses only the Python standard library. Do not add third-party
   Python packages.
5. Keep Taskfiles declarative. Do not move branches, loops, parsing or recovery
   logic into a `sh:` block or a Taskfile variable.
6. Use `task -x <target>` in CI so the child exit code passes through. Without
   `-x`, Task returns its own exit code 201.
7. Keep environment precedence in one implementation: process environment
   first, then the checked file, then the default. A process variable with an
   empty value counts as set.
8. Delete a shell script only after its parity tests pass. Do not keep the
   shell script as a hidden fallback.
9. Do not commit secrets or developer files. Use environment variables in CI
   and the gitignored local files on developer machines.
10. Keep release signing, publishing, deployment and approval steps in their
    own hardened CI paths. Do not mix them with local developer targets.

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
justified now. Revisit only if YAML task libraries or the Python `devtool`
become unmaintainable, or containerized typed pipeline modules become a
requirement.

### Bazel, Buck2, just, mise, Earthly, Pants, Nx, Nix, Make/cargo-make/xtask

Out of scope for the spike per the issue's exclusion table; no implementation
attempted.

## Consequences

- One consumer vocabulary exists in Task for local and CI use; developer shell
  scripts are retired step by step once equivalent Task targets plus `devtool`
  subcommands are proven by parity tests. A replaced script is deleted only
  after its spike consumers (`harness.py` copy and the Please `dev_reset`
  target) are updated or removed, or it is retained until Phase 4 cleanup.
- The migration removes the duplicated command construction in workflow YAML:
  local and CI execute the same Task target and the same `devtool` code.
- Task's quirks become project conventions: CI calls `task -x` when the exact
  child exit code matters; `.env.build-test` is loaded at the root Taskfile
  with shell-side variable expansion for the dart defines; no
  `sources`/`generates`/`status` on shared Flutter tasks.
- `devtool` becomes the tested home for procedural logic (Python standard
  library only, unit tests and parity tests, readable by humans instead of
  long bash scripts).
- `backend/scripts/cc-linker.sh` is the only permitted shell exception (a
  tiny Cargo linker shim) unless a later change removes it too.
- The spike-only Please artifacts (`.plzconfig`, root `BUILD` and the local
  Please build definitions) and the spike fixtures are removed during the
  Phase 4 cleanup (issue #1116).
- The spike adds no production workflow migration, no release/signing change
  and no new third-party runtime dependency in the application.

## Verification

- Contract suite: `scripts/devtool/tests/test_task_contracts.py` (Task
  command surface, isolated temp repos with fake tools; run via `task dev:test`
  or `python3 -m unittest discover -s scripts/devtool/tests`).
- Real smoke evidence from the archived issue #1010 spike (bounded Rust test,
  Flutter analyze/test, dev APK, Docker command construction/attempt,
  non-destructive dev command): the archived change records the run status of
  each smoke item; its detailed report (`spike/build-orchestration/report.md`)
  was part of the spike tree removed by the Phase 4 cleanup (issue #1116) and
  remains reachable in Git history at commit `432e777b`.
- The follow-up implementation (#1116) must keep every existing job name,
  required check name and workflow behavior; it adds parity tests before each
  script deletion, and a guard test that fails when a migrated workflow
  contains a duplicate command definition.
