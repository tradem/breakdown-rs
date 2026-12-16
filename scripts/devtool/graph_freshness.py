# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-graph-freshness`` — report how far the local graph lags.

Python replacement for ``scripts/check-graph-freshness.sh``. Two independent
staleness signals, because the indexer reads the working tree (not a commit):

  1. the commit recorded in artifact.json vs HEAD
  2. uncommitted/untracked code files with an mtime newer than ``indexed_at``

Modes:
  devtool check-graph-freshness              human-readable report (exit 0)
  devtool check-graph-freshness --quiet      exit code only
  devtool check-graph-freshness --assert     exit 1 when stale

Exit codes (all modes except the default report, which is informational):
  0  index is at HEAD (or no index exists — nothing to be stale)
  1  index is behind HEAD / dirty worktree newer than the index
  2  no index present (or unreadable artifact)
"""

from __future__ import annotations

import datetime
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Sequence

DEFAULT_CODE_EXTS = "dart rs sql py kt hcl sh"

USAGE = """Usage: devtool check-graph-freshness [--quiet] [--assert] [--help]

Report how far the local codebase-memory graph index lags behind the working
tree.

  (default)   human-readable report; always exits 0
  --quiet     exit code only
  --assert    exit 1 when the index is stale

Exit codes: 0 index is at HEAD (or no index exists), 1 index stale,
2 no index present / unreadable artifact.

Overridable via env:
  CODEBASE_MEMORY_ARTIFACT  path to artifact.json (default: <repo>/.codebase-memory/artifact.json)
  GRAPH_FRESHNESS_CODE_EXTS extensions counted as code (default: dart rs sql py kt hcl sh)
"""


class GraphFreshnessRunner:
    def __init__(self, repo_root: Path) -> None:
        self.fallback_root = repo_root.resolve()
        self.env = dict(os.environ)
        self.mode = "report"

    # -- helpers -----------------------------------------------------------
    def _emit(self, message: str) -> None:
        if self.mode != "quiet":
            print(message)

    def _git(
        self,
        args: Sequence[str],
        *,
        cwd: str | None = None,
    ) -> tuple[int, str, str]:
        try:
            result = subprocess.run(
                ["git", *args],
                cwd=cwd,
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                check=False,
            )
        except (FileNotFoundError, OSError):
            return 127, "", ""
        return result.returncode, result.stdout, result.stderr

    def _root(self) -> str:
        status, out, _ = self._git(
            ["rev-parse", "--show-toplevel"], cwd=os.getcwd()
        )
        if status == 0 and out.strip():
            return out.strip()
        return str(self.fallback_root)

    def _artifact_field(self, text: str, key: str) -> str:
        pattern = re.compile(
            r'.*"' + re.escape(key) + r'"[ \t]*:[ \t]*"([^"]*)".*'
        )
        for line in text.splitlines():
            match = pattern.match(line)
            if match:
                return match.group(1)
        return ""

    def _code_regex(self) -> re.Pattern[str]:
        code_exts = self.env.get("GRAPH_FRESHNESS_CODE_EXTS") or DEFAULT_CODE_EXTS
        return re.compile(r"\.(" + code_exts.replace(" ", "|") + r")$")

    @staticmethod
    def _epoch(indexed_at: str) -> int | None:
        if not indexed_at:
            return None
        try:
            parsed = datetime.datetime.fromisoformat(
                indexed_at.replace("Z", "+00:00")
            )
        except ValueError:
            return None
        if parsed.tzinfo is None:
            parsed = parsed.replace(tzinfo=datetime.timezone.utc)
        return int(parsed.timestamp())

    @staticmethod
    def _newest_mtime(paths: Sequence[str], root: str) -> int:
        newest = 0
        for path in paths:
            full = Path(path)
            if not full.is_absolute():
                full = Path(root) / full
            try:
                mtime = int(os.stat(full).st_mtime)
            except OSError:
                continue
            if mtime > newest:
                newest = mtime
        return newest

    def _working_tree_code(self, root: str, code_regex: re.Pattern[str]) -> list[str]:
        status, out, _ = self._git(
            [
                "-C",
                root,
                "status",
                "--porcelain",
                "--untracked-files=all",
            ]
        )
        if status != 0:
            return []
        result: list[str] = []
        for raw in out.splitlines():
            line = raw[3:] if len(raw) >= 3 else ""
            if " -> " in line:
                line = line.rsplit(" -> ", 1)[1]
            if line.startswith('"'):
                line = line[1:]
            if line.endswith('"'):
                line = line[:-1]
            if code_regex.search(line):
                result.append(line)
        return result

    def _print_list(self, entries: Sequence[str], total: int) -> None:
        for entry in entries[:8]:
            print(f"  {entry}")
        if total > 8:
            print(f"  … and {total - 8} more")

    # -- main --------------------------------------------------------------
    def _run(self, args: Sequence[str]) -> int:
        for arg in args:
            if arg == "--quiet":
                self.mode = "quiet"
            elif arg == "--assert":
                self.mode = "assert"
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            else:
                print(
                    f"check-graph-freshness: unknown argument: {arg}",
                    file=sys.stderr,
                )
                print("Try --help.", file=sys.stderr)
                return 64

        root = self._root()
        artifact = self.env.get("CODEBASE_MEMORY_ARTIFACT") or str(
            Path(root) / ".codebase-memory" / "artifact.json"
        )
        code_regex = self._code_regex()

        if not Path(artifact).is_file():
            self._emit(f"graph index: none ({artifact} missing)")
            self._emit("status:      NO INDEX — run scripts/reindex-graph.sh")
            return 0 if self.mode != "quiet" else 2

        try:
            artifact_text = Path(artifact).read_text(encoding="utf-8")
        except OSError:
            artifact_text = ""
        indexed_commit = self._artifact_field(artifact_text, "commit")
        indexed_at = self._artifact_field(artifact_text, "indexed_at")

        if not indexed_commit:
            self._emit(f"graph index: unreadable artifact ({artifact})")
            self._emit("status:      UNKNOWN — run scripts/reindex-graph.sh")
            return 0 if self.mode != "quiet" else 2

        status, out, _ = self._git(["-C", root, "rev-parse", "HEAD"])
        head_commit = out.strip() if status == 0 else ""

        if not head_commit:
            self._emit(
                f"graph index: commit {indexed_commit[:7]} ({indexed_at})"
            )
            self._emit("status:      UNKNOWN (not a git checkout) — cannot compare")
            return 0

        indexed_epoch = self._epoch(indexed_at)
        dirty_lines = self._working_tree_code(root, code_regex)
        dirty_count = len(dirty_lines)
        newest_dirty = (
            self._newest_mtime(dirty_lines, root) if dirty_count > 0 else 0
        )
        dirty_stale = False
        if dirty_count > 0:
            if indexed_epoch is None or newest_dirty > indexed_epoch:
                dirty_stale = True

        if indexed_commit == head_commit:
            self._emit(
                f"graph index: commit {indexed_commit[:7]} ({indexed_at})"
            )
            self._emit(f"HEAD:        {head_commit[:7]}")
            if dirty_stale:
                self._emit(
                    "worktree:    "
                    f"{dirty_count} uncommitted code file(s) newer than the index"
                )
                if self.mode != "quiet":
                    self._print_list(dirty_lines, dirty_count)
                self._emit(
                    "status:      STALE — the index predates an uncommitted "
                    "change;"
                )
                self._emit(
                    "             run scripts/reindex-graph.sh (or "
                    "'index_repository' from a session)"
                )
                return 0 if self.mode == "report" else 1
            self._emit("status:      FRESH")
            return 0

        status, _, _ = self._git(
            ["-C", root, "cat-file", "-e", f"{indexed_commit}^{{commit}}"]
        )
        if status != 0:
            self._emit(
                f"graph index: commit {indexed_commit[:7]} ({indexed_at})"
            )
            self._emit(f"HEAD:        {head_commit[:7]}")
            self._emit(
                "status:      STALE — indexed commit is unreachable "
                "(rebase/GC); run scripts/reindex-graph.sh"
            )
            return 0 if self.mode == "report" else 1

        status, out, _ = self._git(
            [
                "-C",
                root,
                "rev-list",
                "--count",
                f"{indexed_commit}..{head_commit}",
            ]
        )
        behind = out.strip() if status == 0 and out.strip() else "?"
        status, diff_out, _ = self._git(
            [
                "-C",
                root,
                "diff",
                "--name-only",
                f"{indexed_commit}..{head_commit}",
            ]
        )
        changed_lines = diff_out.splitlines() if status == 0 else []
        changed_total = len(changed_lines)
        changed_code_lines = [
            line for line in changed_lines if code_regex.search(line)
        ]
        changed_code = len(changed_code_lines)

        self._emit(
            f"graph index: commit {indexed_commit[:7]} ({indexed_at})"
        )
        self._emit(f"HEAD:        {head_commit[:7]}")
        self._emit(
            f"behind:      {behind} commit(s); {changed_total} file(s) "
            f"changed, {changed_code} of them code"
        )
        if self.mode != "quiet" and changed_code > 0:
            self._print_list(changed_code_lines, changed_code)

        self._emit(
            "status:      STALE — symbols from those files may be missing "
            "from the graph;"
        )
        self._emit(
            "             run scripts/reindex-graph.sh (or "
            "'index_repository' from a session)"
        )
        return 0 if self.mode == "report" else 1

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return GraphFreshnessRunner(repo_root).run(args)
