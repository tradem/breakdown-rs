#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
#
# Run the issue #1010 spike contract tests for both candidates against
# isolated temporary repositories with fake tools.
#
# Requirements: python3, openssl, task >= 3.55 and please 17.37.0 on PATH
# (or TASK_BIN / PLZ_BIN pointing at them). No network, no Docker daemon, no
# database, no production artifact writes.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

export TASK_BIN="${TASK_BIN:-$(command -v task || true)}"
export PLZ_BIN="${PLZ_BIN:-$(command -v please || true)}"

if [[ -z "${TASK_BIN}" || -z "${PLZ_BIN}" ]]; then
  printf 'error: task and please must be on PATH (or set TASK_BIN / PLZ_BIN)\n' >&2
  exit 1
fi

python3 -m unittest discover -s "${SCRIPT_DIR}" -p 'test_task_contracts.py' -v
python3 -m unittest discover -s "${SCRIPT_DIR}" -p 'test_please_contracts.py' -v
