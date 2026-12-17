# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-design-tokens`` — reject hardcoded Color(...) in widgets."""

from __future__ import annotations

import re
import sys
from pathlib import Path
from typing import Sequence

SCAN_SUBDIRS = ("features", "auth")


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool check-design-tokens")
        return 0
    if args:
        print(f"check-design-tokens: unknown argument: {args[0]}", file=sys.stderr)
        return 2
    lib_dir = repo_root / "frontend-flutter" / "lib"
    exempt = str((lib_dir / "app.dart").resolve())
    violations = 0
    for sub in SCAN_SUBDIRS:
        directory = lib_dir / sub
        if not directory.is_dir():
            continue
        for path in sorted(directory.rglob("*.dart")):
            filename = str(path.resolve())
            if filename == exempt:
                continue
            try:
                text = path.read_text(encoding="utf-8")
            except OSError:
                continue
            if "Color(" not in text:
                continue
            non_comment = [
                line
                for line in text.splitlines()
                if not re.match(r"^\s*//", line)
            ]
            if any(re.search(r"\bColor\(", line) for line in non_comment):
                print(
                    f"HARDCODED COLOR: {filename} (use color-scheme roles or "
                    "lib/design)"
                )
                violations += 1
    if violations > 0:
        print("")
        print(
            f"{violations} file(s) with hardcoded Color(...) outside lib/design/."
        )
        print("See spec flutter-design-tokens and design.md §5 (D3).")
        return 1
    print("Design-token check passed.")
    return 0
