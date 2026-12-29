# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-ignore-justification`` — guardrail hygiene (issue #1185).

Every ``// ast-grep-ignore: <rule-id>`` suppression must carry a reviewable
justification, otherwise the escape hatch silently becomes a waiver list.

Why a text checker and not an ast-grep rule
-------------------------------------------
ast-grep suppression is line-based (the directive counts for a finding on its
own line or the line below), but ast-grep's relational rules (``follows`` /
``precedes``) only reach *sibling nodes*. For the trailing form that dominates
this tree — ``.list_by_preview(id) // ast-grep-ignore: cqrs-boundary`` — the
previous sibling is a code token, never the previous source *line*, and a
comment's parent kind cannot distinguish a standalone from a trailing directive
(measured: an ``inside: {kind: block, stopBy: neighbor}`` selector matched both).
The issue therefore allows "an equivalent devtool checker if ast-grep cannot
express comment adjacency cleanly" — that is this module.

Accepted shapes
---------------
1. A justification comment directly above::

       // Lazy-resolved handle shared across cheap clones of this storage.
       cached: Arc<RwLock<Option<CachedVaultStorage>>>, // ast-grep-ignore: arc-non-di-container

2. A *trailing* directive whose enclosing statement is introduced by a
   justification comment block (the dominant style in ``crates/infra/src/ai``)::

       // Non-audit idempotency read (`project_id` comes from the API edge).
       let stored = self
           .mappings
           .find(preview_id, &key, kind, PRIMARY_ORDINAL) // ast-grep-ignore: cqrs-boundary
           .await?;

A justification comment is a ``//`` comment line with real text that is not
itself a suppression directive. A standalone directive (comment-only line, e.g.
inside an argument list) has no enclosing statement to borrow from, so it needs
shape 1. Rejected: a bare directive, a blank ``//`` above, a justification
separated from the directive by a block/blank boundary.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path
from typing import Iterator, Sequence

DIRECTIVE_RE = re.compile(r"ast-grep-ignore:\s*([A-Za-z0-9_-]+)")
#: How far a trailing directive may walk up to its statement's comment block.
MAX_STATEMENT_LOOKAHEAD = 40
#: Lines that close a scope, not a statement: the walk must not cross them.
SCOPE_DELIMITERS = frozenset(
    {"}", "};", "},", ")", ");", "],", "];", "}),", "})"}
)

USAGE = """Usage: devtool check-ignore-justification [TARGET...]

Scan Rust sources (default: crates/) for `// ast-grep-ignore: <rule-id>`
suppressions that carry no justification comment. Directory targets are
walked production-only (test modules excluded); explicit file targets are
always scanned. Prints the suppression count per rule so a growing waiver
list stays visible in the CI log.
"""

#: Suffixes/filenames that are test code, not production source (mirrors the
#: scan scope of the ast-grep CI jobs and the pre-commit hook).
_TEST_SUFFIXES = ("_tests.rs", "_test.rs")
_TEST_FILENAMES = frozenset({"tests.rs", "test_helpers.rs"})
_TEST_DIRS = frozenset({"tests", "test_helpers"})


def select_production_files(root: Path) -> Iterator[Path]:
    """Yield the production ``*.rs`` files under ``root`` (test code excluded)."""
    for path in sorted(root.rglob("*.rs")):
        if not path.is_file():
            continue
        if path.name.endswith(_TEST_SUFFIXES) or path.name in _TEST_FILENAMES:
            continue
        if any(part in _TEST_DIRS for part in path.parts):
            continue
        yield path


def _comment_text(line: str) -> str | None:
    """Return the comment body of a full-line ``//`` comment, else ``None``."""
    stripped = line.strip()
    if not stripped.startswith("//"):
        return None
    return stripped.lstrip("/").strip()


def _is_justification(line: str) -> bool:
    """True for a ``//`` comment that carries reviewable justification text."""
    text = _comment_text(line)
    return bool(text) and "ast-grep-ignore" not in text


def directive_rule(line: str) -> str | None:
    """Return the suppressed rule id when ``line`` carries a directive comment."""
    index = line.find("//")
    if index < 0:
        return None
    match = DIRECTIVE_RE.search(line[index:])
    return match.group(1) if match else None


def _is_standalone(line: str) -> bool:
    """A comment-only line (the directive has no statement of its own)."""
    return _comment_text(line) is not None


def _block_has_justification(lines: Sequence[str], last: int) -> bool:
    """True when the contiguous comment block ending at ``last`` justifies."""
    stop = max(last - MAX_STATEMENT_LOOKAHEAD, 0)
    for candidate in range(last, stop - 1, -1):
        if _comment_text(lines[candidate]) is None:
            return False
        if _is_justification(lines[candidate]):
            return True
    return False


def _justified_above_statement(lines: Sequence[str], index: int) -> bool:
    """Walk up over the enclosing statement to its leading comment block.

    The walk stops at anything that ends the statement: a blank line, a scope
    delimiter, a block opener, or a `;`-terminated line (a *previous* statement).
    A justification therefore can never be borrowed from an unrelated part of
    the file.
    """
    stop = max(index - MAX_STATEMENT_LOOKAHEAD, 0)
    for candidate in range(index - 1, stop - 1, -1):
        stripped = lines[candidate].strip()
        if not stripped:
            return False
        if stripped in SCOPE_DELIMITERS or stripped.endswith("{"):
            return False
        if stripped.startswith("//"):
            return _block_has_justification(lines, candidate)
        if stripped.endswith(";"):
            return False
        # A code line of the same statement: keep walking towards its start.
    return False


def scan_lines(lines: Sequence[str]) -> tuple[list[int], dict[str, int]]:
    """Return ``(violating line numbers, suppression count per rule)``.

    Line numbers are 1-based, matching editor and CI output.
    """
    violations: list[int] = []
    counts: dict[str, int] = {}
    for index, line in enumerate(lines):
        rule = directive_rule(line)
        if rule is None:
            continue
        counts[rule] = counts.get(rule, 0) + 1
        if index > 0 and _is_justification(lines[index - 1]):
            continue
        if _is_standalone(line):
            violations.append(index + 1)
            continue
        if not _justified_above_statement(lines, index):
            violations.append(index + 1)
    return violations, counts


def scan_text(text: str) -> tuple[list[int], dict[str, int]]:
    """Scan in-memory source text (used by the tests and the CI helper)."""
    return scan_lines(text.splitlines())


def check_files(backend: Path, files: Sequence[Path]) -> int:
    """Scan ``files`` and print the verdict; returns a process exit code."""
    total_violations = 0
    totals: dict[str, int] = {}
    for path in files:
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError as error:  # pragma: no cover - unreadable file
            print(f"ERROR: cannot read {path}: {error}", file=sys.stderr)
            return 1
        violations, counts = scan_text(text)
        for rule, count in counts.items():
            totals[rule] = totals.get(rule, 0) + count
        try:
            display = path.relative_to(backend).as_posix()
        except ValueError:
            display = str(path)
        lines = text.splitlines()
        for lineno in violations:
            total_violations += 1
            print(f"{display}:{lineno}:{lines[lineno - 1].strip()}")
    if total_violations:
        print("", file=sys.stderr)
        print(
            f"ERROR: {total_violations} `ast-grep-ignore:` suppression(s) carry no "
            "justification comment (issue #1185).",
            file=sys.stderr,
        )
        print(
            "Add a `// <why this exception is legitimate>` comment directly above "
            "the directive (or above the statement the trailing directive sits on), "
            "or remove the suppression.",
            file=sys.stderr,
        )
        return 1
    summary = ", ".join(f"{rule}={count}" for rule, count in sorted(totals.items()))
    print(
        "OK: every `ast-grep-ignore:` directive carries a justification comment"
        + (f" ({summary})" if summary else " (none present)")
    )
    return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        sys.stdout.write(USAGE)
        return 0
    backend = (repo_root / "backend").resolve()
    targets = list(args) if args else ["crates"]
    files: list[Path] = []
    for target in targets:
        candidate = Path(target)
        full = candidate if candidate.is_absolute() else backend / candidate
        if full.is_dir():
            files.extend(select_production_files(full))
        elif full.is_file():
            files.append(full)
        else:
            print(f"ERROR: no such path: {target}", file=sys.stderr)
            return 2
    return check_files(backend, files)
