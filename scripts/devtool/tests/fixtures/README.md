<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Deterministic devtool test fixtures

`bin/` contains the fake `cargo`, `docker`, `flutter` and `reset-dev-data`
executables used by `test_task_contracts.py`. They record argv, cwd and selected
environment variables as JSON lines to `DEVTOOL_FAKE_LOG`, never compile, never
contact a Docker daemon and never mutate real developer state.

These fixtures were moved from the issue #1010 spike during the Phase 4 cleanup
(ADR-043, issue #1116). They use only the Python standard library.
