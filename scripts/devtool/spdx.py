# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool spdx`` — add, or verify, SPDX license headers (issue #814).

Python replacement for ``scripts/add-spdx-headers.sh`` (issues #345/#814).
The header rule itself is normative in ``AGENTS.md`` §2 ("License") /
``backend/AGENTS.md`` §7 / ``frontend-flutter/AGENTS.md`` §10. The skip list
below is descriptive: it names the trees that tooling reproduces byte-for-byte
or that are frozen history, where an injected header would be stripped by the
next regeneration (or rewrite history) instead of helping.

Modes:
  devtool spdx [--apply] [path ...]   add headers (default; idempotent)
  devtool spdx --check [path ...]     verify only, exit 1 on offenders
  devtool spdx --dry-run [path ...]   list what would change, exit 0

A ``path`` may be a directory (recursed) or a single file (evaluated directly);
it defaults to ``.`` when no path is given, so CI's check is just
``task dev:spdx-check``.
"""

from __future__ import annotations

import datetime
import os
import shutil
import sys
import tempfile
from typing import Iterable, Sequence

LICENSE = "AGPL-3.0"
YEAR = str(datetime.date.today().year)
COPYRIGHT = (
    f"Copyright (C) 2024-{YEAR} Breakdown RS Contributors"
    if YEAR != "2024"
    else "Copyright (C) 2024 Breakdown RS Contributors"
)

HEADER_EXTENSIONS = (
    ".rs",
    ".typ",
    ".sh",
    ".dart",
    ".feature",
    ".yaml",
    ".yml",
    ".md",
)

USAGE = """Usage:
  devtool spdx [--apply] [path ...]   add headers (default; idempotent)
  devtool spdx --check [path ...]     verify only, exit 1 on offenders
  devtool spdx --dry-run [path ...]   list what would change, exit 0

A path may be a directory (recursed) or a single file (evaluated directly).
Defaults to `.` when no path is given.

Header rule: AGENTS.md §2 ("License") / backend/AGENTS.md §7 /
frontend-flutter/AGENTS.md §10. The skip list lives in scripts/devtool/spdx.py
(issue #814): regenerated/frozen artifacts (frontend-flutter/vendor/**,
frontend-flutter/lib/l10n/generated/**, backend/rules-tests/__snapshots__/**,
openspec/changes/archive/**, backend/openapi.yaml, *.g.dart / *.freezed.dart /
*.mocks.dart, any first line matching GENERATED) are left untouched.

Exit codes: 0 ok; 1 offenders found in --check; 2 usage/caller error.
"""


def _split_lines(data: bytes) -> list[bytes]:
    """Split on LF only, keeping line endings (head/tail semantics)."""
    if not data:
        return []
    parts = data.split(b"\n")
    lines = [part + b"\n" for part in parts[:-1]]
    if parts[-1]:
        lines.append(parts[-1])
    return lines


def _strip_lf(line: bytes) -> bytes:
    return line[:-1] if line.endswith(b"\n") else line


def display_path(path: str) -> str:
    return path[2:] if path.startswith("./") else path


def _matches_component(rel: str, prefix: str) -> bool:
    return rel.startswith(prefix + "/") or ("/" + prefix + "/") in rel


def skip_reason(path: str) -> str | None:
    """Return the skip reason for a path, or None when it must be checked."""
    rel = path[2:] if path.startswith("./") else path
    checks = (
        ("git metadata", (".git",)),
        ("node_modules", ("node_modules",)),
        ("build_runner output", (".dart_tool",)),
        ("build output", ("build",)),
        ("cargo target dir", ("target",)),
        ("generated OpenAPI client", ("frontend-flutter/vendor",)),
        ("gen-l10n output", ("frontend-flutter/lib/l10n/generated",)),
        ("ast-grep snapshot", ("backend/rules-tests/__snapshots__",)),
        ("frozen governance history", ("openspec/changes/archive",)),
    )
    for reason, prefixes in checks:
        if any(_matches_component(rel, prefix) for prefix in prefixes):
            return reason
    if rel == "backend/openapi.yaml" or rel.endswith("/backend/openapi.yaml"):
        return "utoipa-generated contract"
    if rel.endswith((".g.dart", ".freezed.dart", ".mocks.dart")):
        return "build_runner output"
    return None


def header_block(file_path: str) -> str | None:
    if file_path.endswith((".rs", ".typ", ".dart")):
        return f"// SPDX-License-Identifier: {LICENSE}\n// {COPYRIGHT}"
    if file_path.endswith((".sh", ".feature", ".yaml", ".yml")):
        return f"# SPDX-License-Identifier: {LICENSE}\n# {COPYRIGHT}"
    if file_path.endswith(".md"):
        return (
            f"<!-- SPDX-License-Identifier: {LICENSE} -->\n"
            f"<!-- {COPYRIGHT} -->"
        )
    return None


def has_header(file_path: str) -> bool:
    try:
        data = open(file_path, "rb").read()
    except OSError:
        return False
    return b"SPDX-License-Identifier" in data


def collect_files(search_paths: Sequence[str]) -> Iterable[str]:
    for p in search_paths:
        if os.path.isdir(p):
            for root, dirs, files in os.walk(p):
                # `find` excluded .git and node_modules subtrees.
                dirs[:] = sorted(
                    d for d in dirs if d not in (".git", "node_modules")
                )
                for name in sorted(files):
                    if not name.endswith(HEADER_EXTENSIONS):
                        continue
                    full = os.path.join(root, name)
                    if os.path.islink(full) or not os.path.isfile(full):
                        continue
                    yield full
        elif os.path.isfile(p):
            if p.endswith(HEADER_EXTENSIONS):
                yield p
        else:
            print(f"⚠️  Not a file or directory: {p}", file=sys.stderr)


def apply_header(file_path: str, header: str) -> None:
    """Write ``header`` above the file, preserving shebang/frontmatter."""
    with open(file_path, "rb") as handle:
        data = handle.read()
    lines = _split_lines(data)
    insert_at = 0
    separator = b""
    skip_blank = 0

    if lines and _strip_lf(lines[0]).startswith(b"#!"):
        insert_at = 1

    if insert_at == 0 and file_path.endswith(".md"):
        if lines and _strip_lf(lines[0]) == b"---":
            frontmatter_end = 0
            for index in range(1, len(lines)):
                if _strip_lf(lines[index]) == b"---":
                    frontmatter_end = index + 1
                    break
            insert_at = frontmatter_end
            separator = b"\n"
            if insert_at > 0:
                next_line = (
                    _strip_lf(lines[insert_at])
                    if insert_at < len(lines)
                    else b""
                )
                if next_line == b"":
                    skip_blank = 1

    output = bytearray()
    if insert_at > 0:
        for line in lines[:insert_at]:
            output += line
        output += separator
    output += header.encode("utf-8") + b"\n\n"
    if insert_at > 0:
        for line in lines[insert_at + skip_blank:]:
            output += line
    else:
        output += data

    directory = os.path.dirname(os.path.abspath(file_path))
    fd, temp_path = tempfile.mkstemp(dir=directory)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(bytes(output))
        try:
            shutil.copymode(file_path, temp_path)
        except OSError:
            pass
        os.replace(temp_path, file_path)
    except BaseException:
        try:
            os.unlink(temp_path)
        except OSError:
            pass
        raise


class SpdxRunner:
    def __init__(self, args: Sequence[str]) -> None:
        self.args = list(args)
        self.mode = "apply"
        self.search_paths: list[str] = []
        self.failures: list[str] = []
        self.added = 0

    def _parse_args(self) -> int | None:
        for arg in self.args:
            if arg == "--check":
                self.mode = "check"
            elif arg == "--dry-run":
                self.mode = "dry-run"
            elif arg == "--apply":
                self.mode = "apply"
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            elif arg.startswith("-"):
                print(f"❌ Unknown option: {arg}", file=sys.stderr)
                return 2
            else:
                self.search_paths.append(arg)
        if not self.search_paths:
            self.search_paths = ["."]
        for path in self.search_paths:
            if not os.path.exists(path):
                print(
                    f"❌ No such file or directory: {path} "
                    "(run from the path's root)",
                    file=sys.stderr,
                )
                return 2
        return None

    def _process_file(self, file_path: str) -> None:
        display = display_path(file_path)
        reason = skip_reason(file_path)
        if reason is not None:
            if self.mode == "apply":
                print(f"⏭️  Skipping ({reason}): {display}")
            return

        try:
            with open(file_path, "rb") as handle:
                first_line = handle.readline()
        except OSError:
            first_line = b""
        if b"GENERATED" in first_line:
            if self.mode == "apply":
                print(f"⏭️  Skipping (generated file): {display}")
            return

        if has_header(file_path):
            if self.mode == "apply":
                print(f"⏭️  Skipping (already has header): {display}")
            return

        header = header_block(file_path)
        if header is None:
            print(f"⚠️  Unsupported file type: {display}", file=sys.stderr)
            return

        if self.mode == "check":
            self.failures.append(display)
        elif self.mode == "dry-run":
            self.failures.append(display)
            print(f"➕ Would add header to: {display}")
        else:
            apply_header(file_path, header)
            self.added += 1
            print(f"✅ Added header to: {display}")

    def _summary(self) -> int:
        print("")
        if self.mode == "check":
            if self.failures:
                print(
                    f"❌ {len(self.failures)} file(s) missing an SPDX header:",
                    file=sys.stderr,
                )
                for offender in self.failures:
                    print(f"   {offender}", file=sys.stderr)
                print("", file=sys.stderr)
                print(
                    "Fix with: task dev:spdx -- "
                    + " ".join(self.search_paths),
                    file=sys.stderr,
                )
                print(
                    "Or, if the file is a regenerated/frozen artifact, add it "
                    "to the",
                    file=sys.stderr,
                )
                print(
                    "skip list in scripts/devtool/spdx.py (issue #814).",
                    file=sys.stderr,
                )
                return 1
            print("✅ All checked files carry an SPDX header.")
            return 0
        if self.mode == "dry-run":
            if self.failures:
                print(
                    f"ℹ️  {len(self.failures)} file(s) would gain a header "
                    "(nothing was written)."
                )
            else:
                print(
                    "✅ Nothing to do — every checked file already carries a "
                    "header."
                )
            return 0
        print(f"✅ Done! Added SPDX headers to {self.added} file(s).")
        print(f"📋 License: {LICENSE}")
        print(f"📋 Copyright: {COPYRIGHT}")
        return 0

    def run(self) -> int:
        parse_result = self._parse_args()
        if parse_result is not None:
            return parse_result
        for file_path in collect_files(self.search_paths):
            if not file_path:
                continue
            self._process_file(file_path)
        return self._summary()


def run(args: Sequence[str]) -> int:
    try:
        return SpdxRunner(args).run()
    except OSError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
