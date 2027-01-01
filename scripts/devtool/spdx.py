# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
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

The copyright line is a range from the project year to the **current** year
(``COPYRIGHT``, ``2026-2027`` today): an existing header whose line differs (a
year rolled over, or an old wrong start year) is rewritten in place by an
apply run and reported by ``--check``, so the yearly roll is one command
(``task dev:spdx``) and CI fails on a stale year instead of on a date.
"""

from __future__ import annotations

import datetime
import os
import re
import shutil
import sys
import tempfile
from typing import Iterable, Sequence

LICENSE = "AGPL-3.0"
# The project year: ADR-001 is dated 2026-06-16 and the OpenSpec archive starts
# at 2026-06-18. The range in the copyright line starts here.
START_YEAR = "2026"
YEAR = str(datetime.date.today().year)
COPYRIGHT = (
    f"Copyright (C) {START_YEAR}-{YEAR} Breakdown RS Contributors"
    if YEAR != START_YEAR
    else f"Copyright (C) {START_YEAR} Breakdown RS Contributors"
)

# The copyright line of a header block. The line carries the current year, so a
# stale one is rewritten in place.
_COPYRIGHT_TEXT = re.compile(
    rb"Copyright \(C\) \d{4}(?:-\d{4})? Breakdown RS Contributors"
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
  devtool spdx [--apply] [path ...]   add headers, roll a stale year (default; idempotent)
  devtool spdx --check [path ...]     verify only, exit 1 on offenders
  devtool spdx --dry-run [path ...]   list what would change, exit 0

A path may be a directory (recursed) or a single file (evaluated directly).
Defaults to `.` when no path is given.

The copyright line is a range from the project year to the current year
(`2026-2027` today; task dev:spdx rolls an outdated one forward and fixes an
old start year, task dev:spdx-check fails on it).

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
        with open(file_path, "rb") as handle:
            data = handle.read(65536)
    except OSError:
        return False
    return b"SPDX-License-Identifier" in data


def header_copyright_indices(lines: Sequence[bytes]) -> list[int]:
    """Index of every copyright line that belongs to an SPDX header block.

    A header block is an `SPDX-License-Identifier` line plus the copyright line
    below it. The line is normally directly below, but a few files carry
    `Co-authored-by:` lines between the two (issue #1181 merge leftovers), so the
    probe walks the contiguous co-author run and stops at the first line that is
    neither. Every block in the file counts, not only the first: a merged module
    can hold more than one header block, a document can quote the header in an
    example with the SPDX line on the same line (`backend/AGENTS.md` §7), and
    both must show the current year.
    """
    indices: list[int] = []
    for index, line in enumerate(lines):
        if b"SPDX-License-Identifier" not in line:
            continue
        if _COPYRIGHT_TEXT.search(line):
            indices.append(index)
            continue
        for probe in range(index + 1, min(len(lines), index + 33)):
            candidate = lines[probe]
            if b"Co-authored-by:" in candidate:
                continue
            if b"Copyright (C)" in candidate:
                indices.append(probe)
            break
    return indices


def stale_copyright_lines(file_path: str) -> list[tuple[int, bytes]]:
    """Return ``(line index, replacement line)`` for every outdated block."""
    try:
        with open(file_path, "rb") as handle:
            data = handle.read()
    except OSError:
        return []
    lines = _split_lines(data)
    stale: list[tuple[int, bytes]] = []
    for index in header_copyright_indices(lines):
        current = lines[index]
        updated = _COPYRIGHT_TEXT.sub(COPYRIGHT.encode("utf-8"), current, count=1)
        if updated != current:
            stale.append((index, updated))
    return stale


def apply_copyright_lines(
    file_path: str, updates: Sequence[tuple[int, bytes]]
) -> None:
    """Rewrite the given lines, leaving every other byte untouched."""
    with open(file_path, "rb") as handle:
        data = handle.read()
    lines = _split_lines(data)
    for index, line in updates:
        lines[index] = line
    atomic_write(file_path, b"".join(lines))


def collect_files(search_paths: Sequence[str]) -> Iterable[str]:
    """Yield the candidate files under ``search_paths``.

    Every file is a candidate because the year roll applies to any file that
    already carries a header (a ``.sql`` migration, a ``.toml``, a ``.py``),
    not only to the extensions that gain one. Skipped trees are pruned before
    they are walked (``backend/target``, ``frontend-flutter/vendor``,
    ``openspec/changes/archive``, ...), so the wider net costs nothing.
    """
    for p in search_paths:
        if os.path.isdir(p):
            for root, dirs, files in os.walk(p):
                dirs[:] = sorted(
                    d
                    for d in dirs
                    if d not in (".git", "node_modules")
                    and skip_reason(os.path.join(root, d, "file")) is None
                )
                for name in sorted(files):
                    full = os.path.join(root, name)
                    if os.path.islink(full) or not os.path.isfile(full):
                        continue
                    yield full
        elif os.path.isfile(p):
            yield p
        else:
            print(f"⚠️  Not a file or directory: {p}", file=sys.stderr)


def atomic_write(file_path: str, data: bytes) -> None:
    directory = os.path.dirname(os.path.abspath(file_path))
    fd, temp_path = tempfile.mkstemp(dir=directory)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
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

    atomic_write(file_path, bytes(output))


class SpdxRunner:
    def __init__(self, args: Sequence[str]) -> None:
        self.args = list(args)
        self.mode = "apply"
        self.search_paths: list[str] = []
        self.failures: list[str] = []
        self.stale: list[str] = []
        self.added = 0
        self.updated = 0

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

    def _roll_year(self, file_path: str, display: str) -> str:
        """Handle an outdated copyright line.

        Returns ``"rolled"`` (the year is outdated and was rewritten, would be
        rewritten, or was reported), ``"current"`` (a header with the current
        year) or ``"none"`` (no header).
        """
        stale = stale_copyright_lines(file_path)
        if stale:
            if self.mode == "check":
                self.stale.append(display)
            elif self.mode == "dry-run":
                self.stale.append(display)
                print(f"🔄 Would update copyright line in: {display}")
            else:
                apply_copyright_lines(file_path, stale)
                self.updated += 1
                print(f"🔄 Updated copyright line in: {display}")
            return "rolled"
        return "current" if has_header(file_path) else "none"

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

        state = self._roll_year(file_path, display)
        if state != "none":
            if state == "current" and self.mode == "apply":
                print(f"⏭️  Skipping (already has header): {display}")
            return

        header = header_block(file_path)
        if header is None:
            # Not a header-bearing extension: presence is not enforced here.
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
            if self.failures or self.stale:
                if self.failures:
                    print(
                        f"❌ {len(self.failures)} file(s) missing an SPDX "
                        "header:",
                        file=sys.stderr,
                    )
                    for offender in self.failures:
                        print(f"   {offender}", file=sys.stderr)
                if self.stale:
                    print(
                        f"❌ {len(self.stale)} file(s) carry an outdated "
                        f"copyright line (expected: {COPYRIGHT}):",
                        file=sys.stderr,
                    )
                    for offender in self.stale:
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
            print(f"✅ All checked headers carry the current line: {COPYRIGHT}")
            return 0
        if self.mode == "dry-run":
            if self.failures or self.stale:
                if self.failures:
                    print(
                        f"ℹ️  {len(self.failures)} file(s) would gain a header "
                        "(nothing was written)."
                    )
                if self.stale:
                    print(
                        f"ℹ️  {len(self.stale)} file(s) would get the current "
                        "copyright line (nothing was written)."
                    )
            else:
                print(
                    "✅ Nothing to do — every checked file already carries a "
                    "header."
                )
            return 0
        print(f"✅ Done! Added SPDX headers to {self.added} file(s).")
        print(f"🔄 Updated the copyright line in {self.updated} file(s).")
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
