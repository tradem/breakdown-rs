#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (neuralwatt)
#
# Linker wrapper for local builds (issue #631).
#
# rustc invokes this in place of the system C compiler. We deliberately keep
# the C compiler as the link *driver* (rather than calling ld.lld directly)
# and only ask it to use a faster linker, so all of the driver's implicit
# flags — crt startup files, `-lgcc_s`, library search paths — keep working.
#
# Preference order: mold → lld → the driver's default linker. Machines with
# neither mold nor lld therefore build exactly as before. The lld branch
# requires the `ld.lld` executable specifically: `-fuse-ld=lld` makes the
# driver look up `ld.lld`, not `lld`, so selecting it when only `lld` exists
# would fail the link. Override the driver with `CC` (e.g. `CC=clang`) if needed.
#
# ADR-043 exception (issue #1116): this is the only permitted hand-maintained
# shell script under scripts/, backend/scripts/ and frontend-flutter/scripts/.
# Cargo's `linker` config invokes this executable from every rustc link step,
# so it stays a tiny shell shim (exec + PATH lookup) instead of paying a
# Python/Rust process start on each link invocation.

set -euo pipefail

cc="${CC:-cc}"

if command -v mold >/dev/null 2>&1; then
    exec "$cc" -fuse-ld=mold "$@"
fi

if command -v ld.lld >/dev/null 2>&1; then
    exec "$cc" -fuse-ld=lld "$@"
fi

exec "$cc" "$@"
