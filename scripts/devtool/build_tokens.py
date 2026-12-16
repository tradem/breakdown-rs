# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool build-tokens`` — the design-token build (spec ``design-tokens``).

Python replacement for ``scripts/build-tokens.sh``. Pipeline:

  1. DTCG conformance check        ``design/validate-tokens.mjs``
  2. Style Dictionary build        ``design/style-dictionary.config.json``
                                   (``design/tokens/**/*.json`` →
                                    ``design/build/design_tokens.flat.json``;
                                    versions pinned by ``design/package-lock.json``)
  3. Dart artifact write           ``design/dart-artifact.mjs``
                                   (→ ``frontend-flutter/lib/design/gen/design_tokens.g.dart``
                                    or ``$DESIGN_TOKENS_OUT_DIR``)
  4. Temp-artifact cleanup         ``design/build/``

Output is byte-stable: no timestamps, tokens sorted by name, generator
versions pinned by the committed lockfile. A second run without source changes
produces no diff (the CI drift gate relies on this).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Sequence

SD_PACKAGE_VERSION = "5.5.3"

USAGE = """Usage: devtool build-tokens [--help]

Build the design token source under design/tokens/**/*.json into the frontend
design artifact.

  1. DTCG conformance check (design/validate-tokens.mjs)
  2. Style Dictionary build (design/style-dictionary.config.json; pinned by
     design/package-lock.json)
  3. Dart artifact write (design/dart-artifact.mjs)
  4. Temp-artifact cleanup (design/build/)

Set DESIGN_TOKENS_OUT_DIR=/tmp/gen to write the Dart artifact into a throwaway
directory (CI drift gate). Commit the regenerated output together with any
design/tokens/ JSON change.
"""


class BuildTokensError(Exception):
    def __init__(self, message: str) -> None:
        super().__init__(message)
        self.message = message


class BuildTokensRunner:
    def __init__(self, repo_root: Path) -> None:
        self.repo_root = repo_root.resolve()
        self.design_dir = self.repo_root / "design"
        self.tokens_dir = self.design_dir / "tokens"
        self.sd_config = self.design_dir / "style-dictionary.config.json"
        self.sd_build_dir = self.design_dir / "build"
        self.sd_bin = self.design_dir / "node_modules" / ".bin" / "style-dictionary"
        self.env = dict(os.environ)

    def fail(self, message: str) -> int:
        print(f"build-tokens: ERROR: {message}", file=sys.stderr)
        return 1

    def _run(self, argv: Sequence[str], *, stderr_null: bool = False) -> int:
        sys.stdout.flush()
        sys.stderr.flush()
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                cwd=str(self.repo_root),
                env=self.env,
                stderr=subprocess.DEVNULL if stderr_null else None,
                check=False,
            )
        except FileNotFoundError:
            return 127
        except OSError:
            return 126
        return result.returncode

    def _remove_build_dir(self) -> None:
        if not self.sd_build_dir.exists() and not self.sd_build_dir.is_symlink():
            return
        if self.sd_build_dir.is_symlink() or self.sd_build_dir.is_file():
            self.sd_build_dir.unlink()
        else:
            shutil.rmtree(self.sd_build_dir)

    def run(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            sys.stdout.write(USAGE)
            return 0
        if shutil.which("npm", path=self.env.get("PATH", "")) is None:
            return self.fail(
                "npm not found on PATH (Node toolchain required; see "
                "design/package.json)"
            )
        if shutil.which("node", path=self.env.get("PATH", "")) is None:
            return self.fail("node not found on PATH")
        if not self.tokens_dir.is_dir():
            return self.fail(f"token source not found: {self.tokens_dir}")

        sd_ready = self.sd_bin.is_file() and os.access(self.sd_bin, os.X_OK)
        if not sd_ready:
            print(
                "build-tokens: node_modules missing — restoring from committed "
                "lockfile (npm ci)"
            )
            status = self._run(
                [
                    "npm",
                    "--prefix",
                    str(self.design_dir),
                    "ci",
                    "--no-audit",
                    "--no-fund",
                    "--silent",
                ]
            )
            if status != 0:
                return status
        print(
            "build-tokens: using style-dictionary (pinned "
            f"{SD_PACKAGE_VERSION} via design/package-lock.json)"
        )

        status = self._run(["node", str(self.design_dir / "validate-tokens.mjs")])
        if status != 0:
            return status

        status = self._run(
            [str(self.sd_bin), "build", "--config", str(self.sd_config)],
            stderr_null=True,
        )
        if status != 0:
            return status

        status = self._run(["node", str(self.design_dir / "dart-artifact.mjs")])
        if status != 0:
            return status

        try:
            self._remove_build_dir()
        except OSError as exc:
            return self.fail(f"could not remove {self.sd_build_dir}: {exc}")

        print(
            "build-tokens: done. Commit the regenerated output together with any"
        )
        print(
            "              design/tokens/ JSON change (drift gate: regenerating "
            "must"
        )
        print(
            "              produce a byte-identical tree to the committed one)."
        )
        return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    try:
        return BuildTokensRunner(repo_root).run(args)
    except BuildTokensError as exc:
        print(f"build-tokens: ERROR: {exc.message}", file=sys.stderr)
        return 1
