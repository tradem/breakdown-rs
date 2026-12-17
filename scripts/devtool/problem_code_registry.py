# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-problem-code-registry`` — shared ast-grep guardrail.

Python replacement for ``backend/scripts/check-problem-code-registry.sh``
(issue #232). Every ``pub const <NAME>: ProblemCode`` must be declared through
the ``problem_codes!`` macro in ``crates/core/src/error_registry.rs``; this
syntax-aware scanner is the single implementation used by the
``problem-code-registry`` CI job and the pre-commit hook, and fails closed.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Sequence

RULE = "rules/problem-code-registry.yml"
SUPPRESSION_RE = re.compile(rb"ast-grep-ignore:[ \t]*problem-code-registry")

USAGE = """Usage: devtool check-problem-code-registry [TARGET...]
       devtool check-problem-code-registry --self-test

Scan Rust targets (default: crates/) for standalone ProblemCode constants
outside the problem_codes! registry macro. Non-suppressible; fails closed on a
missing scanner/rule, scanner crash or unparseable output.

  --self-test   run the ast-grep rule tests + suppression regression
"""


class ProblemCodeRegistryRunner:
    def __init__(self, repo_root: Path) -> None:
        self.root = (repo_root / "backend").resolve()
        self.env = dict(os.environ)

    def _run(self, argv: Sequence[str], *, capture: bool = False,
             capture_stderr: bool = False) -> tuple[int, bytes, bytes]:
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                cwd=str(self.root),
                env=self.env,
                stdout=subprocess.PIPE if capture or capture_stderr else None,
                stderr=subprocess.PIPE if capture_stderr else None,
                check=False,
            )
        except FileNotFoundError:
            return 127, b"", b""
        except OSError:
            return 126, b"", b""
        return (
            int(result.returncode),
            result.stdout or b"",
            result.stderr or b"",
        )

    def _find_suppressions(self, targets: Sequence[str]) -> bool:
        found = False

        def scan_file(path: str, display: str) -> None:
            nonlocal found
            try:
                with open(path, "rb") as handle:
                    data = handle.read()
            except OSError:
                return
            for lineno, line in enumerate(data.splitlines(), 1):
                if SUPPRESSION_RE.search(line):
                    print(f"{display}:{lineno}:{line.decode('utf-8', errors='replace')}")
                    found = True

        for target in targets:
            absolute = os.path.isabs(target)
            full_target = target if absolute else os.path.join(str(self.root), target)
            if os.path.isdir(full_target):
                for root, dirs, names in os.walk(full_target):
                    dirs.sort()
                    for name in sorted(names):
                        full = os.path.join(root, name)
                        display = (
                            full
                            if absolute
                            else os.path.relpath(full, str(self.root))
                        )
                        scan_file(full, display)
            elif os.path.isfile(full_target):
                display = full_target if absolute else target
                scan_file(full_target, display)
        if found:
            print(
                "ERROR: suppression directives are not permitted for "
                "problem-code-registry (issue #232)",
                file=sys.stderr,
            )
        return found

    def _self_test(self) -> int:
        if shutil.which("ast-grep", path=self.env.get("PATH", "")) is None:
            print(
                "ERROR: ast-grep is required for the problem-code-registry "
                "self-test",
                file=sys.stderr,
            )
            return 1
        if not os.path.isfile(str(self.root / "sgconfig.yml")):
            print(
                "ERROR: sgconfig.yml not found — run from backend/",
                file=sys.stderr,
            )
            return 1
        status, _, _ = self._run(
            ["ast-grep", "test", "-c", "sgconfig.yml", "-t", "rules-tests"]
        )
        if status != 0:
            return status
        with tempfile.TemporaryDirectory(prefix="problem-code-") as tmp:
            suppressed = Path(tmp) / "suppressed.rs"
            suppressed.write_text(
                "// ast-grep-ignore: problem-code-registry\n"
                "pub const SUPPRESSED_CODE: ProblemCode = ProblemCode {\n"
                '    code: "suppressed.code",\n'
                "    status: 400,\n"
                '    title: "Suppressed",\n'
                "    extensions: &[],\n"
                "};\n",
                encoding="utf-8",
            )
            scripts_dir = str(Path(__file__).resolve().parents[1])
            env = dict(self.env)
            existing = env.get("PYTHONPATH", "")
            env["PYTHONPATH"] = scripts_dir + (
                os.pathsep + existing if existing else ""
            )
            child = subprocess.run(
                [
                    sys.executable,
                    "-m",
                    "devtool",
                    "check-problem-code-registry",
                    tmp,
                ],
                cwd=str(self.root),
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            if child.returncode == 0:
                print(
                    "FAIL: suppression directive for problem-code-registry was "
                    "accepted",
                    file=sys.stderr,
                )
                return 1
        print("OK: suppression directives for problem-code-registry are rejected")
        return 0

    def _scan(self, targets: Sequence[str]) -> int:
        if shutil.which("ast-grep", path=self.env.get("PATH", "")) is None:
            print(
                "ERROR: ast-grep is required for the problem-code-registry check",
                file=sys.stderr,
            )
            return 1
        if shutil.which("python3", path=self.env.get("PATH", "")) is None:
            print(
                "ERROR: python3 is required to parse the ast-grep output",
                file=sys.stderr,
            )
            return 1
        rule_path = self.root / RULE
        if not rule_path.is_file():
            print(f"ERROR: rule file not found: {RULE}", file=sys.stderr)
            return 1
        if self._find_suppressions(targets):
            return 1

        status, out, err = self._run(
            ["ast-grep", "scan", "-r", RULE, "--json", *targets],
            capture=True,
            capture_stderr=True,
        )
        if status not in (0, 1):
            print(
                f"ERROR: ast-grep scanner failed (exit {status}) — failing closed",
                file=sys.stderr,
            )
            if err:
                sys.stderr.write(err.decode("utf-8", errors="replace"))
            return 1
        if status == 0:
            print("OK: every ProblemCode constant is declared through the registry macro")
            return 0

        text = out.decode("utf-8", errors="replace")
        try:
            matches = json.loads(text)
        except json.JSONDecodeError as exc:
            print(
                f"ERROR: cannot parse ast-grep JSON output ({exc}) — failing "
                "closed",
                file=sys.stderr,
            )
            return 2
        for match in matches:
            name = (
                (match.get("metaVariables") or {})
                .get("single", {})
                .get("NAME", {})
                .get("text", "?")
            )
            line = (match.get("range") or {}).get("start", {}).get("line", 0) + 1
            print(
                f"{match.get('file', '?')}:{line}: standalone `pub const {name}: "
                "ProblemCode` outside the problem_codes! macro — declare it in "
                "crates/core/src/error_registry.rs (issue #232)"
            )
        return 1

    def run(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            sys.stdout.write(USAGE)
            return 0
        if args and args[0] == "--self-test":
            return self._self_test()
        targets = list(args) if args else ["crates/"]
        return self._scan(targets)


def run(args: Sequence[str], repo_root: Path) -> int:
    return ProblemCodeRegistryRunner(repo_root).run(args)
