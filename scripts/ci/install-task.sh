#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
#
# Install the pinned Task binary for CI workflows. Update TASK_VERSION and
# TASK_SHA256 together in this one place.
set -euo pipefail

TASK_VERSION="${TASK_VERSION:-3.55.0}"
TASK_SHA256="${TASK_SHA256:-82ed42072d958476ee5da1619366bcc6bff06cc567eb1403e83be3b03a21dd03}"

tmp_dir="$(mktemp -d)"
trap 'rm -rf "${tmp_dir}"' EXIT

curl -fsSL \
  "https://github.com/go-task/task/releases/download/v${TASK_VERSION}/task_linux_amd64.tar.gz" \
  -o "${tmp_dir}/task.tar.gz"
printf '%s  %s\n' "${TASK_SHA256}" "${tmp_dir}/task.tar.gz" | sha256sum -c -
tar -xzf "${tmp_dir}/task.tar.gz" -C "${tmp_dir}" task
sudo install -m 0755 "${tmp_dir}/task" /usr/local/bin/task
task --version
