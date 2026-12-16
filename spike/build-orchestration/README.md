<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Build / developer-task orchestration spike (issue #1010)

Evaluation of **Task** (go-task 3.55.0) and **Please** (please.build 17.37.0) as
the unified build and developer-task orchestration layer for this monorepo.

**Status:** spike only — nothing here is wired into required CI, release
pipelines, or the application. Full evidence, scorecard and recommendation:
[`report.md`](report.md).

## Layout

| Path | Candidate | Purpose |
|---|---|---|
| `../../Taskfile.yml` | Task | Root consumer Taskfile |
| `../../tasks/*.yml` | Task | Namespaced reusable task libraries (rust, flutter, docker, dev) |
| `../../.plzconfig` | Please | Pinned bootstrap config (`PreloadBuildDefs`) |
| `../../BUILD` | Please | Small consumer targets (`//:flutter_analyze`, `//:rust_test_core`, ...) |
| `please/build_defs/defs.build_defs` | Please | Local custom rule library (Cargo, Flutter, Docker, dev command) |
| `fixtures/bin/*` | shared | Deterministic fake `cargo`/`flutter`/`docker`/`reset-dev-data` |
| `tests/harness.py` | shared | Isolated temp-repo + fake-tool harness |
| `tests/test_task_contracts.py` | Task | Task contract tests |
| `tests/test_please_contracts.py` | Please | Please contract tests |
| `tests/run.sh` | shared | Runs both suites |
| `../../.github/workflows/spike-build-orchestration.yml` | shared | Manual, isolated draft CI workflow |
| `../../../openspec/changes/evaluate-build-task-orchestration/` | shared | OpenSpec proposal, design, tasks |
| `../../../backend/docs/architecture/adrs/ADR-043-task-for-build-and-developer-task-orchestration.md` | shared | Proposed ADR with binding delivery rules (human review pending) |
| [#1116](https://github.com/tradem/breakdown-rs/issues/1116) | shared | Follow-up implementation issue: Task targets + Python stdlib-only `devtool` replace developer shell scripts (ASD-STE100) |

## Run the contract tests

```bash
# both binaries on PATH (task 3.55.0, please 17.37.0), or set TASK_BIN/PLZ_BIN
bash spike/build-orchestration/tests/run.sh
```

## Run the candidate targets locally (optional smoke)

```bash
# Task
task --list-all
task rust:test
task flutter:analyze
task flutter:test ARGS="test/unit/uuid_test.dart"
task flutter:apk                 # needs gitignored frontend-flutter/.env.build-test
task docker:api                  # local build only, never pushes
task dev:reset -- --help

# Please
please test //:rust_test_core
please build //:flutter_analyze
please test //:flutter_test_unit_uuid
please build //:flutter_apk_dev  # needs DEV_AUTH_SUB/DEFAULT_PROJECT_ID in env
please build //:docker_api_image
please run //:dev_reset -- --help
```

Please resets `HOME` inside build/test rules; export the host caches for the
native tools (`PUB_CACHE`, `XDG_CACHE_HOME`, `RUSTUP_HOME`, `CARGO_HOME`).
