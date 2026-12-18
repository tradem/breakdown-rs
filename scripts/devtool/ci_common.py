# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Shared stdlib helpers for the Phase 3 CI workflow commands."""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Mapping, Sequence


def append_github_output(key: str, value: str) -> None:
    path = os.environ.get("GITHUB_OUTPUT")
    if not path:
        return
    with open(path, "a", encoding="utf-8") as handle:
        handle.write(f"{key}={value}\n")


def append_github_output_block(key: str, value: str) -> None:
    path = os.environ.get("GITHUB_OUTPUT")
    if not path:
        return
    with open(path, "a", encoding="utf-8") as handle:
        handle.write(f"{key}<<EOF\n{value}\nEOF\n")


def append_summary(text: str) -> None:
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if not path:
        return
    with open(path, "a", encoding="utf-8") as handle:
        handle.write(text)


def run_cmd(
    argv: Sequence[object],
    cwd: Path | str | None = None,
    env: Mapping[str, str] | None = None,
    *,
    capture: bool = False,
    text: bool = True,
    stderr: object = None,
    stdin: object = None,
) -> subprocess.CompletedProcess:
    """Run a child command, mapping a missing binary to shell's exit code 127."""
    cmd = [str(arg) for arg in argv]
    kwargs: dict[str, object] = {
        "cwd": str(cwd) if cwd is not None else None,
        "env": dict(env) if env is not None else dict(os.environ),
        "check": False,
        "text": text,
    }
    if capture:
        kwargs["stdout"] = subprocess.PIPE
    if stderr is not None:
        kwargs["stderr"] = stderr
    if stdin is not None:
        kwargs["input"] = stdin
    try:
        return subprocess.run(cmd, **kwargs)
    except (FileNotFoundError, OSError) as exc:
        print(f"error: cannot run {cmd[0]}: {exc}", file=sys.stderr)
        empty: object = "" if text else b""
        return subprocess.CompletedProcess(cmd, 127, empty, empty)


def run_tee(
    argv: Sequence[object],
    log_path: Path,
    cwd: Path | str,
    env: Mapping[str, str],
    *,
    append: bool = False,
) -> int:
    """Run a command with combined stdout/stderr streamed and logged."""
    cmd = [str(arg) for arg in argv]
    log_path.parent.mkdir(parents=True, exist_ok=True)
    mode = "a" if append else "w"
    try:
        process = subprocess.Popen(
            cmd,
            cwd=str(cwd),
            env=dict(env),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
        )
    except (FileNotFoundError, OSError) as exc:
        print(f"error: cannot run {cmd[0]}: {exc}", file=sys.stderr)
        return 127
    with open(log_path, mode, encoding="utf-8") as log:
        assert process.stdout is not None
        for line in process.stdout:
            sys.stdout.write(line)
            sys.stdout.flush()
            log.write(line)
            log.flush()
    return int(process.wait())
