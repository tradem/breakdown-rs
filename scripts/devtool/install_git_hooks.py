# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool install-git-hooks`` — link repo hooks into the git hooks dir.

Python replacement for ``scripts/install-git-hooks.sh``. The monorepo keeps
its hooks in ``backend/git-hooks/``; a file dropped into that directory does
nothing until it is linked into the hooks directory git actually reads.
Idempotent: re-running refreshes existing links.

Usage:
  devtool install-git-hooks            link / refresh all hooks
  devtool install-git-hooks --dry-run  show what would change
"""

from __future__ import annotations

import datetime
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path
from typing import Sequence

USAGE = """Usage: devtool install-git-hooks [--dry-run] [--help]

Link every hook in backend/git-hooks/ into the directory git actually reads.

  --dry-run    show what would change without writing
  -h, --help   show this help

If core.hooksPath already points at backend/git-hooks, the hooks run directly
and nothing is linked (exit 0). Existing files at a target that are not our
symlinks are moved aside to <name>.bak.<timestamp> instead of being deleted.
Exit codes: 0 ok; 64 usage; 66 missing hooks dir; 69 not a git worktree /
hooksPath conflict; 73 cannot create hooks directory.
"""


class InstallGitHooksRunner:
    def __init__(self, repo_root: Path) -> None:
        self.fallback_root = repo_root.resolve()
        self.env = dict(os.environ)
        self.dry_run = False

    # -- helpers -----------------------------------------------------------
    def _git(self, args: Sequence[str], *, cwd: str | None = None) -> tuple[int, str]:
        try:
            result = subprocess.run(
                ["git", *args],
                cwd=cwd,
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                check=False,
            )
        except (FileNotFoundError, OSError):
            return 127, ""
        return result.returncode, result.stdout

    def _root(self) -> str:
        status, out = self._git(["rev-parse", "--show-toplevel"], cwd=os.getcwd())
        if status == 0 and out.strip():
            return out.strip()
        return str(self.fallback_root)

    @staticmethod
    def _physical_dir(path: str) -> str:
        if not os.path.isdir(path):
            return ""
        try:
            return os.path.realpath(path)
        except OSError:
            return ""

    @staticmethod
    def _relative_link(target_dir: str, source: str) -> str:
        try:
            return os.path.relpath(source, start=target_dir)
        except (ValueError, OSError):
            return source

    def _parse(self, args: Sequence[str]) -> int | None:
        for arg in args:
            if arg == "--dry-run":
                self.dry_run = True
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            else:
                print(
                    f"install-git-hooks: unknown argument: {arg}",
                    file=sys.stderr,
                )
                return 64
        return None

    # -- main -------------------------------------------------------------
    def _run(self, args: Sequence[str]) -> int:
        parsed = self._parse(args)
        if parsed is not None:
            return parsed

        root = self._root()
        hooks_src = str(Path(root) / "backend" / "git-hooks")

        status, _ = self._git(["-C", root, "rev-parse", "--git-dir"])
        if status != 0:
            print(
                f"install-git-hooks: {root} is not a git worktree",
                file=sys.stderr,
            )
            return 69

        if not os.path.isdir(hooks_src):
            print(
                f"install-git-hooks: hooks directory not found: {hooks_src}",
                file=sys.stderr,
            )
            return 66

        status, out = self._git(["-C", root, "config", "--get", "core.hooksPath"])
        hooks_path = out.strip() if status == 0 else ""
        if hooks_path:
            resolved = (
                hooks_path
                if hooks_path.startswith("/")
                else root + "/" + hooks_path
            )
            if self._physical_dir(resolved) == self._physical_dir(hooks_src):
                print(
                    "git hooks are already active via core.hooksPath = "
                    f"{hooks_path}"
                )
                print("(files in that directory run directly — nothing to link)")
                try:
                    names = sorted(
                        name
                        for name in os.listdir(hooks_src)
                        if not name.startswith(".")
                    )
                except OSError:
                    names = []
                for name in names:
                    print(f"  {name}")
                return 0
            print(
                f"install-git-hooks: core.hooksPath is set to '{hooks_path}'.",
                file=sys.stderr,
            )
            print(
                "Git ignores the default hooks directory in that case — put "
                f"the hooks in '{resolved}' instead.",
                file=sys.stderr,
            )
            return 69

        status, out = self._git(["-C", root, "rev-parse", "--git-path", "hooks"])
        hooks_dst = out.strip() if status == 0 else ""
        if not hooks_dst.startswith("/"):
            hooks_dst = root + "/" + hooks_dst

        if not self.dry_run:
            try:
                os.makedirs(hooks_dst, exist_ok=True)
            except OSError:
                print(
                    "install-git-hooks: cannot create hooks directory: "
                    f"{hooks_dst}",
                    file=sys.stderr,
                )
                return 73

        installed = 0
        try:
            entries = sorted(os.listdir(hooks_src))
        except OSError:
            entries = []
        for name in entries:
            if name.startswith("."):
                continue
            source = os.path.join(hooks_src, name)
            if not os.path.isfile(source):
                continue
            if name.endswith(".md") or name.endswith(".txt") or name.startswith("README"):
                continue
            target = os.path.join(hooks_dst, name)
            link = self._relative_link(hooks_dst, source)

            if os.path.islink(target) and os.readlink(target) == link:
                print(f"  ok      {name}")
                continue

            backup = ""
            if os.path.lexists(target):
                if self.dry_run:
                    print(
                        f"  backup  {name} -> {name}.bak.<timestamp> (existing "
                        "file is not our link)"
                    )
                    print(f"  link    {name} -> {link}")
                    installed += 1
                    continue
                stamp = datetime.datetime.now().strftime("%Y%m%d%H%M%S")
                backup = f"{target}.bak.{stamp}"
                try:
                    os.replace(target, backup)
                except OSError:
                    print(
                        "install-git-hooks: cannot move "
                        f"'{target}' aside — skipping {name}",
                        file=sys.stderr,
                    )
                    continue
                print(f"  backup  {name} -> {os.path.basename(backup)}")

            if self.dry_run:
                print(f"  link    {name} -> {link}")
                installed += 1
                continue

            try:
                os.symlink(link, target)
            except OSError:
                print(
                    f"install-git-hooks: cannot link '{target}'",
                    file=sys.stderr,
                )
                if backup:
                    try:
                        os.replace(backup, target)
                    except OSError:
                        pass
                continue
            try:
                mode = os.stat(source).st_mode
                os.chmod(source, mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
            except OSError:
                pass
            print(f"  linked  {name} -> {link}")
            installed += 1

        if self.dry_run:
            print(
                f"dry-run: {installed} hook(s) would be linked (nothing written)."
            )
        else:
            print(f"done: {installed} hook(s) linked into {hooks_dst}.")
        return 0

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return InstallGitHooksRunner(repo_root).run(args)
