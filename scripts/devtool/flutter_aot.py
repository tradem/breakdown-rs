# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-flutter-aot-regression`` — Dart AOT regression probe gate."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Sequence

LOWEST_MEANINGFUL = "3.14.0"


def _version_key(value: str) -> tuple[int, ...]:
    parts = [int(p) for p in re.findall(r"\d+", value)]
    return tuple(parts)


def _run_dart(dart_bin: str, args: Sequence[str]) -> tuple[int, str]:
    try:
        result = subprocess.run(
            [dart_bin, *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            env=dict(os.environ),
            check=False,
        )
    except (FileNotFoundError, OSError) as exc:
        return 127, str(exc)
    return int(result.returncode), result.stdout or ""


def _publish(state: str, dart_version: str) -> None:
    github_output = os.environ.get("GITHUB_OUTPUT", "")
    if not github_output:
        return
    try:
        with open(github_output, "a", encoding="utf-8") as handle:
            handle.write(f"state={state}\n")
            handle.write(f"dart_version={dart_version}\n")
    except OSError:
        pass


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool check-flutter-aot-regression")
        return 0
    flutter = repo_root / "frontend-flutter"
    probe = Path(
        os.environ.get("PROBE")
        or flutter / "tool" / "aot-regressions" / "deferred_final_switch_closure.dart"
    )
    dart_bin = os.environ.get("DART_BIN", "dart")
    state = "unknown"
    dart_version = "unknown"

    def finish(code: int) -> int:
        _publish(state, dart_version)
        return code

    if not probe.is_file():
        print(f"::error::AOT regression probe missing: {probe}")
        return finish(1)
    rc_version, version_line = _run_dart(dart_bin, ["--version"])
    version_line = version_line.rstrip("\n")
    if rc_version != 0:
        print(
            f"::error::Cannot determine the Dart SDK version via "
            f"'{dart_bin} --version': {version_line}"
        )
        return finish(1)
    match = re.search(r"version: ([^ ]+)", version_line)
    if match:
        dart_version = match.group(1)
    if not dart_version or dart_version == "unknown":
        print(f"::error::Unparseable Dart version line: {version_line}")
        return finish(1)
    if _version_key(dart_version) < _version_key(LOWEST_MEANINGFUL):
        state = "prereq"
        print(
            f"::notice::Dart {dart_version} predates the dart-lang/sdk#64917 "
            f"regression (first affected: {LOWEST_MEANINGFUL}) — probe not "
            "meaningful, this SDK cannot judge the shape. Use a Flutter/Dart "
            f">= {LOWEST_MEANINGFUL}."
        )
        return finish(1)
    work = Path(
        tempfile.mkdtemp(
            prefix="flutter-aot-regression.", dir=os.environ.get("TMPDIR") or "/tmp"
        )
    )
    try:
        print(
            f"Compiling the dart-lang/sdk#64917 probe with Dart "
            f"{dart_version} …"
        )
        rc, compile_log = _run_dart(
            dart_bin,
            ["compile", "aot-snapshot", str(probe), "-o", str(work / "probe.aot")],
        )
        if rc == 0:
            state = "fixed"
            print(
                "::notice::AOT regression probe compiles on Dart "
                f"{dart_version} — the release AOT snapshotter handles the "
                "dart-lang/sdk#64917 shape, so this SDK is safe to pin in "
                ".github/workflows/flutter-ci.yml AND flutter-release.yml."
            )
            return finish(0)
        if compile_log:
            sys.stderr.write(compile_log)
            if not compile_log.endswith("\n"):
                sys.stderr.write("\n")
        if "linearscan.cc" in compile_log:
            state = "broken"
            print(
                f"::notice::AOT regression still present on Dart "
                f"{dart_version} (linearscan.cc UNREACHABLE, exit {rc}) — do "
                "not pin or ship this SDK. Tracked upstream: "
                "https://github.com/dart-lang/sdk/issues/64917"
            )
            return finish(3)
        print(
            f"::error::The probe failed to AOT-compile on Dart "
            f"{dart_version} for a DIFFERENT reason (exit {rc}) — that is "
            "neither the known regression nor a fix. Read the log above "
            "before touching the pin."
        )
        return finish(1)
    finally:
        shutil.rmtree(work, ignore_errors=True)
