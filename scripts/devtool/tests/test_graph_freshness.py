# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool check-graph-freshness`` (issue #1116).

Builds isolated temporary git repositories and artifact.json fixtures to
exercise every staleness outcome without touching the real graph index.
"""

from __future__ import annotations

import datetime
import json
import os
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo  # noqa: E402


class GraphFreshnessTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-freshness-")
        self.addCleanup(self.repo.close)
        self._write("src/main.py", "print('initial')\n")
        self._write("README.md", "# fixture\n")
        self._git("init", "-q")
        self._git("config", "user.email", "test@example.invalid")
        self._git("config", "user.name", "Test")
        self._git("add", "-A")
        self._git("commit", "-q", "-m", "initial")
        self.head = self._git("rev-parse", "HEAD").strip()
        self.artifact_dir = self.repo.root / ".codebase-memory"

    def _write(self, relative: str, content: str) -> Path:
        path = self.repo.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def _git(self, *args: str) -> str:
        result = subprocess.run(
            ["git", *args],
            cwd=str(self.repo.root),
            env=self.repo.base_env(),
            text=True,
            capture_output=True,
            check=True,
        )
        return result.stdout

    def _artifact(
        self,
        *,
        commit: str | None = None,
        indexed_at: str | None = None,
        content: str | None = None,
        path: Path | None = None,
    ) -> Path:
        target = path or (self.artifact_dir / "artifact.json")
        target.parent.mkdir(parents=True, exist_ok=True)
        if content is not None:
            target.write_text(content, encoding="utf-8")
        else:
            payload = {
                "schema_version": 2,
                "commit": self.head if commit is None else commit,
                "indexed_at": (
                    "2026-12-16T06:39:57Z"
                    if indexed_at is None
                    else indexed_at
                ),
                "project": "breakdown-rs",
            }
            target.write_text(json.dumps(payload, indent=4), encoding="utf-8")
        return target

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["check-graph-freshness", *args], extra_env=extra
        )

    @staticmethod
    def _timestamp(epoch: int) -> str:
        return datetime.datetime.fromtimestamp(
            epoch, tz=datetime.timezone.utc
        ).strftime("%Y-%m-%dT%H:%M:%SZ")

    # -- missing / unreadable artifact -------------------------------------
    def test_missing_artifact_report_quiet_and_assert(self) -> None:
        report = self._run()
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertIn("graph index: none", report.stdout)
        self.assertIn("missing)", report.stdout)
        self.assertIn("NO INDEX — run scripts/reindex-graph.sh", report.stdout)

        quiet = self._run("--quiet")
        self.assertEqual(quiet.returncode, 2)
        self.assertEqual(quiet.stdout, "")
        self.assertEqual(quiet.stderr, "")

        asserted = self._run("--assert")
        self.assertEqual(asserted.returncode, 0)
        self.assertIn("NO INDEX", asserted.stdout)

    def test_unreadable_artifact(self) -> None:
        self._artifact(content="{not json}\n")
        report = self._run()
        self.assertEqual(report.returncode, 0)
        self.assertIn("unreadable artifact", report.stdout)
        self.assertIn("UNKNOWN — run scripts/reindex-graph.sh", report.stdout)
        quiet = self._run("--quiet")
        self.assertEqual(quiet.returncode, 2)
        self.assertEqual(quiet.stdout, "")

    def test_custom_artifact_path_env(self) -> None:
        custom = self.repo.root / "custom-artifact.json"
        self._artifact(path=custom)
        result = self._run(CODEBASE_MEMORY_ARTIFACT=str(custom))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("status:      FRESH", result.stdout)

    # -- fresh / unknown ---------------------------------------------------
    def test_same_commit_clean_worktree_is_fresh(self) -> None:
        self._artifact()
        report = self._run()
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertIn(f"graph index: commit {self.head[:7]}", report.stdout)
        self.assertIn(f"HEAD:        {self.head[:7]}", report.stdout)
        self.assertIn("status:      FRESH", report.stdout)
        quiet = self._run("--quiet")
        self.assertEqual(quiet.returncode, 0)
        self.assertEqual(quiet.stdout, "")
        asserted = self._run("--assert")
        self.assertEqual(asserted.returncode, 0)

    def test_not_a_git_checkout_is_unknown(self) -> None:
        # Remove the git metadata so the isolated repo is not a checkout.
        import shutil

        shutil.rmtree(self.repo.root / ".git")
        self._artifact()
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("status:      UNKNOWN (not a git checkout) — cannot compare", result.stdout)

    # -- dirty worktree ----------------------------------------------------
    def test_dirty_code_newer_than_index_is_stale(self) -> None:
        indexed_epoch = 1_700_000_000
        self._artifact(indexed_at=self._timestamp(indexed_epoch))
        path = self.repo.root / "src" / "main.py"
        path.write_text("print('changed')\n", encoding="utf-8")
        os.utime(path, (indexed_epoch + 120, indexed_epoch + 120))
        self._write("notes.md", "not code\n")
        os.utime(
            self.repo.root / "notes.md",
            (indexed_epoch + 500, indexed_epoch + 500),
        )

        report = self._run()
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertIn(
            "worktree:    1 uncommitted code file(s) newer than the index",
            report.stdout,
        )
        self.assertIn("  src/main.py", report.stdout)
        self.assertIn("STALE — the index predates an uncommitted change;", report.stdout)
        asserted = self._run("--assert")
        self.assertEqual(asserted.returncode, 1)
        quiet = self._run("--quiet")
        self.assertEqual(quiet.returncode, 1)
        self.assertEqual(quiet.stdout, "")

    def test_dirty_code_older_than_index_is_fresh(self) -> None:
        indexed_epoch = 1_700_000_500
        self._artifact(indexed_at=self._timestamp(indexed_epoch))
        path = self.repo.root / "src" / "main.py"
        path.write_text("print('older edit')\n", encoding="utf-8")
        os.utime(path, (indexed_epoch - 10, indexed_epoch - 10))
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("status:      FRESH", result.stdout)

    def test_unparseable_indexed_at_treats_dirty_as_stale(self) -> None:
        self._artifact(indexed_at="not-a-timestamp")
        path = self.repo.root / "src" / "main.py"
        path.write_text("print('dirty')\n", encoding="utf-8")
        os.utime(path, (500, 500))
        result = self._run("--assert")
        self.assertEqual(result.returncode, 1)
        self.assertIn("STALE — the index predates an uncommitted change", result.stdout)

    def test_many_dirty_files_are_truncated_with_ellipsis(self) -> None:
        indexed_epoch = 1_700_000_000
        self._artifact(indexed_at=self._timestamp(indexed_epoch))
        for index in range(10):
            path = self._write(f"src/new_{index}.py", f"x = {index}\n")
            os.utime(path, (indexed_epoch + 60, indexed_epoch + 60))
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("… and 2 more", result.stdout)
        self.assertEqual(result.stdout.count("  src/new_"), 8)

    def test_custom_code_extensions_env(self) -> None:
        indexed_epoch = 1_700_000_000
        self._artifact(indexed_at=self._timestamp(indexed_epoch))
        foo = self._write("src/module.foo", "body\n")
        os.utime(foo, (indexed_epoch + 60, indexed_epoch + 60))
        # Default extensions ignore .foo; custom list includes it.
        default_result = self._run()
        self.assertIn("status:      FRESH", default_result.stdout)
        custom_result = self._run(GRAPH_FRESHNESS_CODE_EXTS="foo")
        self.assertIn("STALE — the index predates an uncommitted change", custom_result.stdout)
        self.assertIn("  src/module.foo", custom_result.stdout)

    # -- behind HEAD / unreachable ----------------------------------------
    def test_behind_head_reports_changed_code_and_stale(self) -> None:
        old_head = self.head
        self._write("src/main.py", "print('second')\n")
        self._write("src/second.py", "x = 2\n")
        self._write("docs/readme.md", "# docs\n")
        self._git("add", "-A")
        self._git("commit", "-q", "-m", "second")
        new_head = self._git("rev-parse", "HEAD").strip()
        self._artifact(commit=old_head)

        report = self._run()
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertIn(f"HEAD:        {new_head[:7]}", report.stdout)
        self.assertIn("behind:      1 commit(s); 3 file(s) changed, 2 of them code", report.stdout)
        self.assertIn("  src/main.py", report.stdout)
        self.assertIn("  src/second.py", report.stdout)
        self.assertNotIn("  docs/readme.md", report.stdout)
        self.assertIn("STALE — symbols from those files may be missing", report.stdout)
        self.assertEqual(self._run("--assert").returncode, 1)
        quiet = self._run("--quiet")
        self.assertEqual(quiet.returncode, 1)
        self.assertEqual(quiet.stdout, "")

    def test_many_changed_code_files_are_truncated(self) -> None:
        old_head = self.head
        for index in range(10):
            self._write(f"src/change_{index}.py", f"x = {index}\n")
        self._git("add", "-A")
        self._git("commit", "-q", "-m", "many")
        self._artifact(commit=old_head)
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("10 file(s) changed, 10 of them code", result.stdout)
        self.assertIn("… and 2 more", result.stdout)
        self.assertEqual(result.stdout.count("  src/change_"), 8)

    def test_unreachable_indexed_commit_is_stale(self) -> None:
        self._artifact(commit="deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")
        report = self._run()
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertIn(
            "STALE — indexed commit is unreachable (rebase/GC); run "
            "scripts/reindex-graph.sh",
            report.stdout,
        )
        self.assertEqual(self._run("--assert").returncode, 1)

    # -- usage -------------------------------------------------------------
    def test_help_prints_usage_and_exits_zero(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool check-graph-freshness", result.stdout)
        self.assertIn("--assert", result.stdout)
        self.assertIn("CODEBASE_MEMORY_ARTIFACT", result.stdout)

    def test_unknown_argument_exits_64(self) -> None:
        result = self._run("--bogus")
        self.assertEqual(result.returncode, 64)
        self.assertIn(
            "check-graph-freshness: unknown argument: --bogus", result.stderr
        )
        self.assertIn("Try --help.", result.stderr)


if __name__ == "__main__":
    unittest.main()
