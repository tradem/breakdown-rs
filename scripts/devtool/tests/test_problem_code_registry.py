# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool check-problem-code-registry``."""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_AST_GREP = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "ast-grep", "args": args, "cwd": os.getcwd()}) + "\n")
if args[:1] == ["test"]:
    print("rule test output")
    sys.exit(int(os.environ.get("FAKE_AST_TEST_EXIT", "0")))
mode = os.environ.get("FAKE_AST_SCAN_MODE", "ok")
if mode == "crash":
    print("scanner boom", file=sys.stderr)
    sys.exit(3)
if mode == "badjson":
    print("not-json")
    sys.exit(1)
if mode == "violations":
    print(json.dumps([
        {
            "metaVariables": {"single": {"NAME": {"text": "BAD"}}},
            "range": {"start": {"line": 41}},
            "file": "crates/x.rs",
        }
    ]))
    sys.exit(1)
print("[]")
sys.exit(0)
'''


class ProblemCodeRegistryTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-problem-code-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        (self.backend / "rules").mkdir(parents=True)
        (self.backend / "rules" / "problem-code-registry.yml").write_text(
            "id: problem-code-registry\n", encoding="utf-8"
        )
        (self.backend / "sgconfig.yml").write_text(
            "ruleDirs: [rules]\n", encoding="utf-8"
        )
        (self.backend / "crates").mkdir(parents=True)
        write_executable(self.repo.bin_dir / "ast-grep", FAKE_AST_GREP)

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["check-problem-code-registry", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _calls(self) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == "ast-grep"
        ]

    def test_clean_scan_forwards_targets_and_reports_ok(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "OK: every ProblemCode constant is declared through the registry macro",
            result.stdout,
        )
        self.assertEqual(
            self._calls()[0]["args"],
            ["scan", "-r", "rules/problem-code-registry.yml", "--json", "crates/"],
        )
        self.assertEqual(self._calls()[0]["cwd"], str(self.backend))

    def test_explicit_targets_are_forwarded(self) -> None:
        result = self._run("crates/core/src", "crates/api/src")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._calls()[0]["args"][-2:], ["crates/core/src", "crates/api/src"]
        )

    def test_violation_json_is_reported_with_line_and_name(self) -> None:
        result = self._run(FAKE_AST_SCAN_MODE="violations")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "crates/x.rs:42: standalone `pub const BAD: ProblemCode` outside the "
            "problem_codes! macro — declare it in "
            "crates/core/src/error_registry.rs (issue #232)",
            result.stdout,
        )

    def test_scanner_crash_fails_closed(self) -> None:
        result = self._run(FAKE_AST_SCAN_MODE="crash")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: ast-grep scanner failed (exit 3) — failing closed",
            result.stderr,
        )
        self.assertIn("scanner boom", result.stderr)
        self.assertNotIn("OK:", result.stdout)

    def test_unparseable_scanner_output_exits_two(self) -> None:
        result = self._run(FAKE_AST_SCAN_MODE="badjson")
        self.assertEqual(result.returncode, 2)
        self.assertIn(
            "ERROR: cannot parse ast-grep JSON output", result.stderr
        )

    def test_suppression_directive_is_rejected_before_scanning(self) -> None:
        target = self.backend / "crates" / "bad.rs"
        target.write_text(
            "// ast-grep-ignore: problem-code-registry\n"
            "pub const X: ProblemCode = todo!();\n",
            encoding="utf-8",
        )
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "crates/bad.rs:1:// ast-grep-ignore: problem-code-registry",
            result.stdout,
        )
        self.assertIn(
            "ERROR: suppression directives are not permitted for "
            "problem-code-registry (issue #232)",
            result.stderr,
        )
        self.assertEqual(self._calls(), [])

    def test_missing_rule_fails_closed(self) -> None:
        (self.backend / "rules" / "problem-code-registry.yml").unlink()
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: rule file not found: rules/problem-code-registry.yml",
            result.stderr,
        )

    def test_missing_ast_grep_fails(self) -> None:
        result = self._run(PATH=str(self.repo.root))
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: ast-grep is required for the problem-code-registry check",
            result.stderr,
        )

    def test_self_test_runs_rule_tests_and_rejects_suppression(self) -> None:
        result = self._run("--self-test")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("rule test output", result.stdout)
        self.assertIn(
            "OK: suppression directives for problem-code-registry are rejected",
            result.stdout,
        )
        calls = self._calls()
        self.assertEqual(len(calls), 1)
        self.assertEqual(
            calls[0]["args"], ["test", "-c", "sgconfig.yml", "-t", "rules-tests"]
        )
        self.assertEqual(calls[0]["cwd"], str(self.backend))

    def test_self_test_missing_sgconfig(self) -> None:
        (self.backend / "sgconfig.yml").unlink()
        result = self._run("--self-test")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: sgconfig.yml not found — run from backend/", result.stderr
        )

    def test_help(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool check-problem-code-registry", result.stdout)
        self.assertEqual(self._calls(), [])


if __name__ == "__main__":
    unittest.main()
