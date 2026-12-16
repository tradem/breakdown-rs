# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool install-git-hooks`` (issue #1116).

Uses isolated temporary git repositories with real git plumbing (no hooks are
executed and no global git config is touched).
"""

from __future__ import annotations

import os
import shutil
import stat
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo  # noqa: E402


class InstallGitHooksTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-hooks-")
        self.addCleanup(self.repo.close)
        self.hooks_src = self.repo.root / "backend" / "git-hooks"
        self.hooks_dst = self.repo.root / ".git" / "hooks"
        self._git("init", "-q")
        self._git("config", "user.email", "test@example.invalid")
        self._git("config", "user.name", "Test")
        if self.hooks_dst.exists():
            shutil.rmtree(self.hooks_dst)
        self.hooks_src.mkdir(parents=True)
        self._write_hook("hook-a", "#!/bin/sh\necho a\n")
        self._write_hook("hook-b", "#!/bin/sh\necho b\n")
        (self.hooks_src / "README.md").write_text("# hooks\n", encoding="utf-8")
        (self.hooks_src / "notes.txt").write_text("notes\n", encoding="utf-8")
        (self.hooks_src / ".hidden").write_text("hidden\n", encoding="utf-8")
        (self.hooks_src / "nested").mkdir()

    def _write_hook(self, name: str, content: str) -> Path:
        path = self.hooks_src / name
        path.write_text(content, encoding="utf-8")
        path.chmod(0o644)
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

    def _run(self, *args: str, cwd: Path | None = None):
        return self.repo.run_devtool(
            ["install-git-hooks", *args],
            extra_env={"PYTHONPATH": str(self.repo.scripts)},
            cwd=cwd or self.repo.root,
        )

    def _expected_link(self, name: str) -> str:
        return os.path.relpath(
            str(self.hooks_src / name), start=str(self.hooks_dst)
        )

    # -- install / idempotency --------------------------------------------
    def test_install_links_hooks_skips_docs_and_is_idempotent(self) -> None:
        first = self._run()
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertIn(
            f"  linked  hook-a -> {self._expected_link('hook-a')}",
            first.stdout,
        )
        self.assertIn(
            f"  linked  hook-b -> {self._expected_link('hook-b')}",
            first.stdout,
        )
        self.assertIn(
            f"done: 2 hook(s) linked into {self.hooks_dst}.", first.stdout
        )
        for name in ("hook-a", "hook-b"):
            target = self.hooks_dst / name
            self.assertTrue(target.is_symlink(), name)
            self.assertEqual(os.readlink(target), self._expected_link(name))
            source_mode = stat.S_IMODE(os.stat(self.hooks_src / name).st_mode)
            self.assertNotEqual(source_mode & 0o111, 0)
        for skipped in ("README.md", "notes.txt", ".hidden", "nested"):
            self.assertFalse(os.path.lexists(self.hooks_dst / skipped), skipped)

        second = self._run()
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("  ok      hook-a", second.stdout)
        self.assertIn("  ok      hook-b", second.stdout)
        self.assertIn(f"done: 0 hook(s) linked into {self.hooks_dst}.", second.stdout)
        self.assertEqual(second.stdout.count("  ok      "), 2)

    # -- dry-run -----------------------------------------------------------
    def test_dry_run_creates_nothing_and_does_not_require_hooks_dir(self) -> None:
        result = self._run("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            f"  link    hook-a -> {self._expected_link('hook-a')}",
            result.stdout,
        )
        self.assertIn(
            "dry-run: 2 hook(s) would be linked (nothing written).",
            result.stdout,
        )
        self.assertFalse(self.hooks_dst.exists())
        self.assertEqual(
            stat.S_IMODE(os.stat(self.hooks_src / "hook-a").st_mode) & 0o111, 0
        )

    def test_dry_run_reports_existing_file_backup_without_writing(self) -> None:
        self.hooks_dst.mkdir(parents=True)
        (self.hooks_dst / "hook-a").write_text("custom\n", encoding="utf-8")
        result = self._run("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "  backup  hook-a -> hook-a.bak.<timestamp> (existing file is not "
            "our link)",
            result.stdout,
        )
        self.assertIn(
            f"  link    hook-a -> {self._expected_link('hook-a')}",
            result.stdout,
        )
        self.assertIn(
            "dry-run: 2 hook(s) would be linked (nothing written).",
            result.stdout,
        )
        target = self.hooks_dst / "hook-a"
        self.assertFalse(target.is_symlink())
        self.assertEqual(target.read_text(encoding="utf-8"), "custom\n")
        self.assertEqual(list(self.hooks_dst.glob("hook-a.bak.*")), [])

    # -- contributor files / wrong symlinks -------------------------------
    def test_existing_contributor_file_is_backed_up_then_linked(self) -> None:
        self.hooks_dst.mkdir(parents=True)
        (self.hooks_dst / "hook-a").write_text("custom\n", encoding="utf-8")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        target = self.hooks_dst / "hook-a"
        self.assertTrue(target.is_symlink())
        self.assertEqual(os.readlink(target), self._expected_link("hook-a"))
        backups = list(self.hooks_dst.glob("hook-a.bak.*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_text(encoding="utf-8"), "custom\n")
        self.assertIn(f"  backup  hook-a -> {backups[0].name}", result.stdout)
        self.assertIn(
            f"done: 2 hook(s) linked into {self.hooks_dst}.", result.stdout
        )

    def test_wrong_existing_symlink_is_moved_aside(self) -> None:
        self.hooks_dst.mkdir(parents=True)
        os.symlink("/nonexistent/other-hook", self.hooks_dst / "hook-a")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        target = self.hooks_dst / "hook-a"
        self.assertEqual(os.readlink(target), self._expected_link("hook-a"))
        backups = list(self.hooks_dst.glob("hook-a.bak.*"))
        self.assertEqual(len(backups), 1)
        self.assertTrue(backups[0].is_symlink())
        self.assertEqual(os.readlink(backups[0]), "/nonexistent/other-hook")

    # -- core.hooksPath guards --------------------------------------------
    def test_active_core_hooks_path_reports_and_links_nothing(self) -> None:
        self._git("config", "core.hooksPath", "backend/git-hooks")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "git hooks are already active via core.hooksPath = "
            "backend/git-hooks",
            result.stdout,
        )
        self.assertIn(
            "(files in that directory run directly — nothing to link)",
            result.stdout,
        )
        self.assertIn("  hook-a", result.stdout)
        self.assertIn("  hook-b", result.stdout)
        self.assertIn("  README.md", result.stdout)
        self.assertFalse(self.hooks_dst.exists())

    def test_foreign_core_hooks_path_exits_69(self) -> None:
        self._git("config", "core.hooksPath", ".githooks")
        result = self._run()
        self.assertEqual(result.returncode, 69)
        resolved = f"{self.repo.root}/.githooks"
        self.assertIn(
            "install-git-hooks: core.hooksPath is set to '.githooks'.",
            result.stderr,
        )
        self.assertIn(
            "Git ignores the default hooks directory in that case — put the "
            f"hooks in '{resolved}' instead.",
            result.stderr,
        )

    # -- environment errors -----------------------------------------------
    def test_not_a_git_worktree_exits_69(self) -> None:
        shutil.rmtree(self.repo.root / ".git")
        result = self._run()
        self.assertEqual(result.returncode, 69)
        self.assertIn(
            f"install-git-hooks: {self.repo.root} is not a git worktree",
            result.stderr,
        )

    def test_missing_hooks_directory_exits_66(self) -> None:
        shutil.rmtree(self.hooks_src)
        result = self._run()
        self.assertEqual(result.returncode, 66)
        self.assertIn(
            f"install-git-hooks: hooks directory not found: {self.hooks_src}",
            result.stderr,
        )

    # -- usage / cwd -------------------------------------------------------
    def test_help_and_unknown_argument(self) -> None:
        help_result = self._run("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("Usage: devtool install-git-hooks", help_result.stdout)
        self.assertIn("--dry-run", help_result.stdout)
        unknown = self._run("--bogus")
        self.assertEqual(unknown.returncode, 64)
        self.assertIn(
            "install-git-hooks: unknown argument: --bogus", unknown.stderr
        )

    def test_invocation_is_cwd_independent_inside_repo(self) -> None:
        subdir = self.repo.root / "some" / "nested"
        subdir.mkdir(parents=True)
        result = self._run(cwd=subdir)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.hooks_dst / "hook-a").is_symlink())
        self.assertEqual(
            os.readlink(self.hooks_dst / "hook-a"),
            self._expected_link("hook-a"),
        )


if __name__ == "__main__":
    unittest.main()
