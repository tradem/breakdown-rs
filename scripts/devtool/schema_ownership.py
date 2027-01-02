# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-schema-ownership`` — per-schema table ownership (issue #1195).

The ast-grep rule ``backend/rules/schema-ownership.yml`` flags SQL text that
names an ``ai_import``, ``event_store`` or ``report_ops`` table. The rule's
``metadata.owner_paths`` map is the *one* definition of which directory owns
which schema (ADR-044 §4) — this checker applies it to ast-grep's
``--json --include-metadata`` output.

Why a checker and not plain ast-grep
------------------------------------
ast-grep's ``ignores``/``files`` globs are file-scoped for a single rule, so one
rule with id ``schema-ownership`` cannot express "``ai_import.*`` is allowed in
``crates/infra/src/ai/`` but ``event_store.*`` is not". Reading the owner map
from the rule's own metadata keeps the table in the rule file (no second copy)
while still failing a cross-schema access inside an owner directory.

Shared read/wipe paths (``crates/infra/src/queries/`` and
``crates/infra/src/dev_reset/``) and the documented per-file exceptions are
path-allowlisted directly in the rule's ``ignores``; ast-grep suppresses them
before the JSON reaches this checker.
"""

from __future__ import annotations

import fnmatch
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Sequence

from .ci_common import run_cmd
from .ignore_justification import select_production_files

USAGE = """Usage: devtool check-schema-ownership [TARGET...]

Scan production Rust sources (default: crates/) for SQL that names an
`ai_import`, `event_store` or `report_ops` table outside the owner modules
declared in `backend/rules/schema-ownership.yml` (`metadata.owner_paths`).
Explicit file targets are always scanned.
"""

#: One `schema.table` mention in a matched string literal.
_SCHEMA_REF = re.compile(r"\b(ai_import|event_store|report_ops)\.[A-Za-z_][A-Za-z0-9_]*")
#: ast-grep scans with error-severity matches and returns 1 when any are found.
_SCAN_OK_CODES = (0, 1)


def _allowed(file: str, globs: Sequence[str]) -> bool:
    return any(fnmatch.fnmatchcase(file, pattern) for pattern in globs)


def check_files(backend: Path, files: Sequence[str]) -> int:
    """Run the rule over ``files`` (backend-relative) and enforce ``metadata``."""
    if not files:
        print("OK: no cross-owner schema SQL access found (no files scanned)")
        return 0
    result = run_cmd(
        [
            "ast-grep", "scan",
            "-r", "rules/schema-ownership.yml",
            "--json=compact",
            "--include-metadata",
            *files,
        ],
        cwd=backend,
        capture=True,
        stderr=subprocess.PIPE,
    )
    if result.returncode not in _SCAN_OK_CODES:
        if result.stderr:
            sys.stderr.write(result.stderr if isinstance(result.stderr, str) else "")
        return result.returncode if result.returncode else 1
    stdout = result.stdout or ""
    if not stdout.strip():
        print("OK: no cross-owner schema SQL access found")
        return 0
    try:
        matches = json.loads(stdout)
    except json.JSONDecodeError as error:
        print(f"ERROR: cannot parse ast-grep JSON output: {error}", file=sys.stderr)
        return 1

    violations: list[str] = []
    seen: set[tuple[str, int, str]] = set()
    for match in matches:
        text = match.get("text", "")
        file = str(match.get("file", ""))
        start = match.get("range", {}).get("start", {})
        lineno = int(start.get("line", 0)) + 1
        column = int(start.get("column", 0)) + 1
        owner_paths = (match.get("metadata") or {}).get("owner_paths") or {}
        for schema in sorted(set(_SCHEMA_REF.findall(text))):
            globs = [str(pattern) for pattern in owner_paths.get(schema, [])]
            if _allowed(file, globs):
                continue
            key = (file, lineno, schema)
            if key in seen:
                continue
            seen.add(key)
            owners = ", ".join(globs) if globs else "(no owner paths declared)"
            lines = match.get("lines", "")
            violations.append(
                f"{file}:{lineno}:{column}: names `{schema}.*` outside its owner "
                f"modules ({owners})"
                + (f"\n    {lines.strip()}" if lines else "")
            )
    if violations:
        for violation in violations:
            print(violation)
        print("", file=sys.stderr)
        print(
            f"ERROR: {len(violations)} cross-owner schema SQL access(es) found "
            "(issue #1195, ADR-044 §4).",
            file=sys.stderr,
        )
        print(
            "Route reads through a query adapter in `crates/infra/src/queries/` "
            "or move the write into the schema's owner module.",
            file=sys.stderr,
        )
        return 1
    print("OK: no cross-owner schema SQL access found")
    return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        sys.stdout.write(USAGE)
        return 0
    backend = (repo_root / "backend").resolve()
    targets = list(args) if args else ["crates"]
    files: list[str] = []
    for target in targets:
        candidate = Path(target)
        full = candidate if candidate.is_absolute() else backend / candidate
        if full.is_dir():
            files.extend(
                path.relative_to(backend).as_posix()
                for path in select_production_files(full)
            )
        elif full.is_file():
            try:
                files.append(full.resolve().relative_to(backend).as_posix())
            except ValueError:
                files.append(str(full))
        else:
            print(f"ERROR: no such path: {target}", file=sys.stderr)
            return 2
    return check_files(backend, files)
