# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-authz-gates`` — Flutter AUTHZ-GATE review aid."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Sequence

GATED_PATTERNS = ("continuity-photos", "/photos", "/bytes")
SCAN_SUBDIRS = ("features", "domain", "auth")


def _has_gate(text: str) -> bool:
    return "AUTHZ-GATE" in text and (
        "currentMembershipProvider" in text
        or "seriesMembershipForCostumeProvider" in text
    )


def _calls_gated(text: str, pattern: str) -> bool:
    for line in text.splitlines():
        if re.match(r"^\s*///", line):
            continue
        if re.match(r"^\s*//", line):
            continue
        if re.match(r"^\s*(import|export) ", line):
            continue
        if pattern in line:
            return True
    return False


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool check-authz-gates")
        return 0
    if args:
        print(f"check-authz-gates: unknown argument: {args[0]}", file=__import__("sys").stderr)
        return 2
    lib_dir = repo_root / "frontend-flutter" / "lib"
    violations = 0
    for sub in SCAN_SUBDIRS:
        directory = lib_dir / sub
        if not directory.is_dir():
            continue
        files = sorted(str(p.resolve()) for p in directory.rglob("*.dart"))
        for pattern in GATED_PATTERNS:
            for filename in files:
                try:
                    text = Path(filename).read_text(encoding="utf-8")
                except OSError:
                    continue
                if pattern not in text:
                    continue
                if _calls_gated(text, pattern) and not _has_gate(text):
                    print(
                        f"MISSING AUTHZ-GATE: {filename} (calls gated "
                        f"endpoint '{pattern}')"
                    )
                    violations += 1
    if violations > 0:
        print("")
        print(f"{violations} file(s) call gated endpoints without a client-side")
        print("AUTHZ-GATE (a '// AUTHZ-GATE:' comment plus a currentMembershipProvider")
        print("check before the network call). See AGENTS.md §5 (Decision D6).")
        return 1
    print("AUTHZ-GATE check passed.")
    return 0
