# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool install-pi-extensions`` — link repo pi extensions globally.

Python replacement for ``scripts/install-pi-extensions.sh``. Links the single
file extensions directly inside ``.pi/extensions/`` into the agent's GLOBAL
``$AGENT_DIR/extensions/`` (``PI_CODING_AGENT_DIR`` or ``~/.pi/agent``), then
applies the codebase-memory extension patch so the generated extension keeps
the optional ``project`` argument across codebase-memory-mcp updates.

Usage:
  devtool install-pi-extensions              link / refresh + patch cbmem
  devtool install-pi-extensions --dry-run    show what would change
  devtool install-pi-extensions --uninstall  remove OUR links only
"""

from __future__ import annotations

import datetime
import os
import subprocess
import sys
from typing import Sequence

USAGE = """Usage: devtool install-pi-extensions [--dry-run] [--uninstall] [--help]

Link the repo's pi extensions into the agent's GLOBAL extension directory so
they load in every session on this machine.

  --dry-run    show what would change without writing
  --uninstall  remove only symlinks pointing at this repo's extensions
  -h, --help   show this help

The agent directory is PI_CODING_AGENT_DIR when set, else ~/.pi/agent.
Symlinks, never copies; only *.ts/*.js files directly inside .pi/extensions/
are linked. A non-symlink file at a target is moved aside to
<name>.bak.<timestamp>. The install also applies the codebase-memory
extension patch (patch-cbmem-extension.sh) when $AGENT_DIR/extensions/cbmem.ts
exists.
"""


class InstallPiExtensionsRunner:
    def __init__(self, repo_root: Path) -> None:
        self.fallback_root = repo_root.resolve()
        self.env = dict(os.environ)
        self.dry_run = False
        self.uninstall = False
        self.changed = 0
        self.failed = 0
        self._now = datetime.datetime.now().strftime("%Y%m%d%H%M%S")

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

    def _agent_dir(self) -> str:
        explicit = self.env.get("PI_CODING_AGENT_DIR", "")
        if explicit:
            return explicit
        home = self.env.get("HOME", "")
        return home + "/.pi/agent"

    def _would(self, text: str) -> None:
        print(f"would: {text}")

    def _report(self, text: str) -> None:
        if not self.dry_run:
            print(text)

    def _parse(self, args: Sequence[str]) -> int | None:
        for arg in args:
            if arg == "--dry-run":
                self.dry_run = True
            elif arg == "--uninstall":
                self.uninstall = True
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            else:
                print(
                    "install-pi-extensions: unknown argument: "
                    f"{arg}",
                    file=sys.stderr,
                )
                return 2
        return None

    def _extensions(self, src: str) -> list[str]:
        try:
            names = os.listdir(src)
        except OSError:
            return []
        directories = []
        for name in names:
            if name.startswith("."):
                continue
            full = os.path.join(src, name)
            if not os.path.exists(full):
                continue
            if name.endswith(".ts") or name.endswith(".js"):
                directories.append(name)
        ts = sorted(name for name in directories if name.endswith(".ts"))
        js = sorted(name for name in directories if name.endswith(".js"))
        return [os.path.join(src, name) for name in ts + js]

    # -- extension links ---------------------------------------------------
    def _uninstall_target(self, name: str, target: str, source: str) -> None:
        if os.path.islink(target) and os.readlink(target) == source:
            if self.dry_run:
                self._would(f"rm -f {target}")
                self.changed += 1
                return
            try:
                os.unlink(target)
            except OSError:
                print(
                    f"FAILED   {name} (cannot remove {target})",
                    file=sys.stderr,
                )
                self.failed += 1
                return
            self._report(f"removed  {name}")
            self.changed += 1
        elif os.path.lexists(target):
            print(f"kept     {name} (not our symlink)")

    def _install_target(
        self, name: str, target: str, source: str, dst: str
    ) -> None:
        if os.path.islink(target) and os.readlink(target) == source:
            print(f"ok       {name}")
            return
        if os.path.islink(target):
            if self.dry_run:
                self._would(f"rm -f {target}")
            else:
                try:
                    os.unlink(target)
                except OSError:
                    print(
                        f"FAILED   {name} (cannot replace {target})",
                        file=sys.stderr,
                    )
                    self.failed += 1
                    return
        elif os.path.exists(target):
            backup = f"{target}.bak.{self._now}"
            if self.dry_run:
                self._would(f"mv {target} {backup}")
            else:
                try:
                    os.replace(target, backup)
                except OSError:
                    print(
                        f"FAILED   {name} (cannot move {target} aside)",
                        file=sys.stderr,
                    )
                    self.failed += 1
                    return
                self._report(f"moved    {name} → {os.path.basename(backup)}")
        if self.dry_run:
            self._would(f"mkdir -p {dst}")
        else:
            try:
                os.makedirs(dst, exist_ok=True)
            except OSError:
                print(
                    f"FAILED   {name} (cannot create {dst})",
                    file=sys.stderr,
                )
                self.failed += 1
                return
        if self.dry_run:
            self._would(f"ln -s {source} {target}")
        else:
            try:
                os.symlink(source, target)
            except OSError:
                print(
                    f"FAILED   {name} (cannot link into {dst})",
                    file=sys.stderr,
                )
                self.failed += 1
                return
            self._report(f"linked   {name} → {source}")
            self.changed += 1
            return
        self.changed += 1

    # -- codebase-memory extension patch ----------------------------------
    def _patch_cbmem(self, root: str, dst: str) -> None:
        cbmem = os.path.join(dst, "cbmem.ts")
        if not os.path.isfile(cbmem):
            print(
                "skip     cbmem.ts patch (no generated extension — "
                "codebase-memory-mcp not installed for pi)"
            )
            return
        patch_cmd = [os.path.join(root, "scripts", "patch-cbmem-extension.sh")]
        if self.dry_run:
            patch_cmd.append("--dry-run")
        try:
            result = subprocess.run(
                patch_cmd,
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                check=False,
            )
            patch_out = result.stdout.decode("utf-8", errors="replace")
            patch_rc = int(result.returncode)
        except FileNotFoundError:
            patch_out = f"{patch_cmd[0]}: not found"
            patch_rc = 127
        except OSError as exc:
            patch_out = str(exc)
            patch_rc = 126
        patch_out = patch_out.rstrip("\n")
        if patch_out:
            print(patch_out)
        if "already patched" in patch_out:
            pass
        elif patch_out.startswith("patched") or patch_out.startswith("would patch"):
            self.changed += 1
        if patch_rc != 0:
            print(
                "FAILED   cbmem.ts patch (see the message above)",
                file=sys.stderr,
            )
            self.failed += 1

    # -- main -------------------------------------------------------------
    def _run(self, args: Sequence[str]) -> int:
        parsed = self._parse(args)
        if parsed is not None:
            return parsed

        root = self._root()
        src = os.path.join(root, ".pi", "extensions")
        agent_dir = self._agent_dir()
        dst = os.path.join(agent_dir, "extensions")

        if not os.path.isdir(src):
            print(
                f"install-pi-extensions: no extension directory at {src}",
                file=sys.stderr,
            )
            return 1

        print(f"repo:  {src}")
        print(f"agent: {dst}")
        if self.dry_run:
            print("(dry run — nothing is changed)")

        for source in self._extensions(src):
            name = os.path.basename(source)
            target = os.path.join(dst, name)
            if self.uninstall:
                self._uninstall_target(name, target, source)
            else:
                self._install_target(name, target, source, dst)

        if not self.uninstall:
            self._patch_cbmem(root, dst)

        if self.failed != 0:
            print(
                f"failed: {self.failed} error(s) — see the FAILED lines above.",
                file=sys.stderr,
            )
            return 1
        if self.changed == 0:
            print("nothing to do.")
        elif self.dry_run:
            print(f"dry run: {self.changed} change(s) would be made.")
        else:
            print(f"done ({self.changed} change(s)).")
            print(
                "Reload a RUNNING pi session with /reload; new sessions pick it "
                "up automatically."
            )
        return 0

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return InstallPiExtensionsRunner(repo_root).run(args)
