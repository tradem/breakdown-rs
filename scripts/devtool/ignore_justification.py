# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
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

What counts as a directive
--------------------------
Mirrors ast-grep's own parsing (measured against ast-grep 0.51.3):

* the comment text — after doc-comment markers (``///``, ``//!``, ``/** … */``)
  and block comment delimiters — must *start* with ``ast-grep-ignore``; a prose
  mention further in the line (``// see the ast-grep-ignore docs``) suppresses
  nothing;
* a following colon introduces a **comma-separated** rule-id list
  (``// ast-grep-ignore: discard-result, uuid-v7-only``); an empty list
  (``// ast-grep-ignore:``) suppresses nothing and is therefore no directive;
* everything else is the **bare form** (``// ast-grep-ignore``), which
  suppresses *every* rule — counted under :data:`ALL_RULES`.

Accepted justification shapes
-----------------------------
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

Lexing, not substring search
----------------------------
The scan lexes Rust before it looks at comments: ``//`` inside a string or
char literal is not a comment, a ``/* … */`` comment body is not code, and a
comment-shaped line inside a multi-line string or block comment is neither a
directive nor a justification. The delimiter balancing of the statement walk
runs on that same masked code, so a bracket inside a string cannot skew it.
"""

from __future__ import annotations

import re
import sys
from bisect import bisect_right
from pathlib import Path
from typing import Iterator, NamedTuple, Sequence

#: ast-grep's directive prefix — see the module docstring for the measured grammar.
DIRECTIVE_PREFIX = "ast-grep-ignore"
#: Count label for the bare "every rule" directive form.
ALL_RULES = "all"
_RULE_ID_RE = re.compile(r"[A-Za-z0-9_-]+")
#: A Rust char literal at ``'``; anything else (`'a`, `'static`) is a lifetime.
_CHAR_LITERAL_RE = re.compile(r"'(?:[^'\\]|\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.))'")
#: Raw string opener `r"`, `r#"`, `br##"`, `cr"`.
_RAW_STRING_RE = re.compile(r'(?:br|cr|r)(#*)"')

#: How far a trailing directive may walk up to its statement's comment block.
MAX_STATEMENT_LOOKAHEAD = 40
#: A line ending in one of these, at nesting depth 0, ends a statement/field.
_STATEMENT_END = ";,{}"
_OPENERS = "([{"
_CLOSERS = ")]}"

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


class _Lexed(NamedTuple):
    """Per-line lexing result of one Rust source file."""

    #: Per line: the code with comments and literal bodies blanked out.
    masked: tuple[str, ...]
    #: Per line: comment bodies (delimiters stripped) that *start* on the line.
    comments: tuple[tuple[str, ...], ...]
    #: Per line: the line's first non-space token begins a ``//`` comment.
    comment_only: tuple[bool, ...]


def _blank(buffer: list[str], start: int, end: int) -> None:
    """Blank ``buffer[start:end]``, keeping newlines (line numbers stay valid)."""
    for index in range(start, min(end, len(buffer))):
        if buffer[index] != "\n":
            buffer[index] = " "


def lex_rust(text: str) -> _Lexed:
    """Lex Rust source into per-line masked code and comment bodies.

    Handles line comments, (nested) block comments, doc comments, normal and
    raw string literals (``r#"…"#`` and the ``br``/``cr`` prefixes), and char
    literals — the constructs that decide whether a ``//`` is a comment at all.
    """
    lines = text.split("\n")
    starts: list[int] = []
    offset = 0
    for line in lines:
        starts.append(offset)
        offset += len(line) + 1
    buffer = list(text)
    bodies: list[list[str]] = [[] for _ in lines]
    comment_only = [False] * len(lines)
    size = len(text)
    index = 0

    def line_at(position: int) -> int:
        return min(bisect_right(starts, position) - 1, len(lines) - 1)

    def at_line_start(position: int) -> bool:
        return text[starts[line_at(position)]:position].strip() == ""

    while index < size:
        char = text[index]
        nxt = text[index + 1] if index + 1 < size else ""

        if char == "/" and nxt == "/":
            end = text.find("\n", index)
            end = size if end < 0 else end
            line = line_at(index)
            bodies[line].append(text[index + 2:end])
            if at_line_start(index):
                comment_only[line] = True
            _blank(buffer, index, end)
            index = end
            continue

        if char == "/" and nxt == "*":
            depth, cursor = 1, index + 2
            while cursor < size and depth:
                if text.startswith("/*", cursor):
                    depth += 1
                    cursor += 2
                elif text.startswith("*/", cursor):
                    depth -= 1
                    cursor += 2
                else:
                    cursor += 1
            body_end = cursor - 2 if depth == 0 else cursor
            bodies[line_at(index)].append(
                text[index + 2:max(index + 2, body_end)]
            )
            _blank(buffer, index, cursor)
            index = cursor
            continue

        if char == '"':
            cursor = index + 1
            while cursor < size:
                if text[cursor] == "\\":
                    cursor += 2
                    continue
                if text[cursor] == '"':
                    cursor += 1
                    break
                cursor += 1
            _blank(buffer, index, cursor)
            index = cursor
            continue

        if char in "brc" and (
            index == 0 or not (text[index - 1].isalnum() or text[index - 1] == "_")
        ):
            raw = _RAW_STRING_RE.match(text, index)
            if raw is not None:
                closing = '"' + raw.group(1)
                end = text.find(closing, raw.end())
                cursor = size if end < 0 else end + len(closing)
                _blank(buffer, index, cursor)
                index = cursor
                continue

        if char == "'":
            literal = _CHAR_LITERAL_RE.match(text, index)
            if literal is not None:
                _blank(buffer, index, literal.end())
                index = literal.end()
                continue

        index += 1

    masked = "".join(buffer).split("\n")
    return _Lexed(
        masked=tuple(masked),
        comments=tuple(tuple(line_bodies) for line_bodies in bodies),
        comment_only=tuple(comment_only),
    )


def directive_rules(body: str) -> tuple[str, ...] | None:
    """Return the rule labels ``body`` suppresses, or ``None`` if not a directive.

    See the module docstring: the bare form suppresses every rule and is
    labelled :data:`ALL_RULES`; ``ast-grep-ignore:`` with an empty id list is
    not a directive because ast-grep suppresses nothing for it.
    """
    text = body.strip().lstrip("/!*").strip()
    if not text.startswith(DIRECTIVE_PREFIX):
        return None
    rest = text[len(DIRECTIVE_PREFIX):]
    if not rest.startswith(":"):
        return (ALL_RULES,)
    ids = tuple(
        match.group(0)
        for part in rest[1:].split(",")
        for match in (_RULE_ID_RE.search(part),)
        if match is not None
    )
    return ids or None


def _is_justification_body(body: str) -> bool:
    """True for comment text that reads as a justification.

    Directive-*prefixed* text is never a reason — not even a malformed one
    (``// ast-grep-ignore:`` suppresses nothing, but reading it as a
    justification would let a waiver stack hide an unjustified suppression).
    Prose that merely mentions the prefix elsewhere still qualifies.
    """
    text = body.strip().lstrip("/!*").strip()
    return bool(text) and not text.startswith(DIRECTIVE_PREFIX)


def _is_justification_line(lexed: _Lexed, index: int) -> bool:
    """True when line ``index`` is a ``//`` comment carrying a justification."""
    if index < 0 or index >= len(lexed.masked):
        return False
    if not lexed.comment_only[index]:
        return False
    return any(_is_justification_body(body) for body in lexed.comments[index])


def select_production_files(root: Path) -> Iterator[Path]:
    """Yield the production ``*.rs`` files under ``root`` (test code excluded)."""
    for path in sorted(root.rglob("*.rs")):
        if not path.is_file():
            continue
        if path.name.endswith(_TEST_SUFFIXES) or path.name in _TEST_FILENAMES:
            continue
        # Relative to the scan root: a checkout that merely *lives* under a
        # directory named `tests` must not exclude every source file.
        if any(part in _TEST_DIRS for part in path.relative_to(root).parts):
            continue
        yield path


def _block_has_justification(lexed: _Lexed, last: int) -> bool:
    """True when the contiguous comment block ending at ``last`` justifies."""
    stop = max(last - MAX_STATEMENT_LOOKAHEAD, 0)
    for candidate in range(last, stop - 1, -1):
        if lexed.masked[candidate].strip() or not lexed.comments[candidate]:
            return False
        if _is_justification_line(lexed, candidate):
            return True
    return False


def _scan_reverse_brackets(code: str, need: int) -> tuple[int, str | None]:
    """Walk ``code`` right-to-left, pairing delimiters against ``need``.

    ``need`` counts closing delimiters already passed that still need their
    opener further up. Returns the updated count and — if an opener had no
    matching closer in the scanned text — that opener.
    """
    unmatched: str | None = None
    for character in reversed(code):
        if character in _CLOSERS:
            need += 1
        elif character in _OPENERS:
            if need:
                need -= 1
            elif unmatched is None:
                unmatched = character
    return need, unmatched


def _justified_above_statement(lexed: _Lexed, index: int) -> bool:
    """Walk up over the enclosing statement to its leading comment block.

    The walk is delimiter-aware, so a standalone ``)`` closing a multi-line
    call continues the statement instead of ending it. It stops at anything
    that really ends a statement, field or block: a blank line, a ``;``/``,``/
    ``{``/``}``-terminated line at nesting depth 0, or an opener with no
    matching closer below (`{` of an enclosing block).
    """
    need = 0
    stop = max(index - MAX_STATEMENT_LOOKAHEAD, 0)
    for candidate in range(index, stop - 1, -1):
        code = lexed.masked[candidate].strip()
        if candidate == index:
            need, unmatched = _scan_reverse_brackets(code, need)
            if unmatched == "{" or code.endswith("{"):
                # The directive sits on an opening line: no statement body to
                # walk over, and the enclosing item's comment is not ours.
                return False
            continue
        if not code:
            if not lexed.comments[candidate]:
                return False
            return _block_has_justification(lexed, candidate)
        if need == 0 and code[-1] in _STATEMENT_END:
            return False
        need, unmatched = _scan_reverse_brackets(code, need)
        if unmatched is not None:
            return False
    return False


def _scan_lexed(lexed: _Lexed) -> tuple[list[int], dict[str, int]]:
    violations: list[int] = []
    counts: dict[str, int] = {}
    for index in range(len(lexed.masked)):
        rules: tuple[str, ...] | None = None
        for body in lexed.comments[index]:
            rules = directive_rules(body)
            if rules is not None:
                break
        if rules is None:
            continue
        for rule in rules:
            counts[rule] = counts.get(rule, 0) + 1
        if _is_justification_line(lexed, index - 1):
            continue
        if not lexed.masked[index].strip():
            violations.append(index + 1)
            continue
        if not _justified_above_statement(lexed, index):
            violations.append(index + 1)
    return violations, counts


def scan_text(text: str) -> tuple[list[int], dict[str, int]]:
    """Scan in-memory source text (used by the tests and the CI helper)."""
    return _scan_lexed(lex_rust(text))


def scan_lines(lines: Sequence[str]) -> tuple[list[int], dict[str, int]]:
    """Scan already-split source lines; line numbers are 1-based."""
    return scan_text("\n".join(lines))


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
        lines = text.split("\n")
        for lineno in violations:
            total_violations += 1
            print(f"{display}:{lineno}:{lines[lineno - 1].strip()}")
    if total_violations:
        print("", file=sys.stderr)
        print(
            f"ERROR: {total_violations} `ast-grep-ignore` suppression(s) carry no "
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
        "OK: every `ast-grep-ignore` directive carries a justification comment"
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
