# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit tests for ``devtool check-schema-ownership`` (issue #1195)."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import REPO_ROOT, SCRIPTS_DIR, IsolatedRepo  # noqa: E402

sys.path.insert(0, str(SCRIPTS_DIR))

from devtool import schema_ownership  # noqa: E402

FAKE_AST_GREP = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"args": sys.argv[1:]}) + "\n")
print(os.environ.get("FAKE_AST_MATCHES", "[]"))
sys.exit(int(os.environ.get("FAKE_AST_EXIT", "0")))
'''

RULE_METADATA = {
    "owner_paths": {
        "ai_import": ["crates/infra/src/ai/**"],
        "report_ops": ["crates/infra/src/reporting/**"],
        "event_store": ["crates/infra/src/pg_event_store/**"],
    }
}


def _match(file: str, text: str, line: int = 0) -> dict[str, object]:
    return {
        "text": text,
        "file": file,
        "lines": text,
        "range": {"start": {"line": line, "column": 0}},
        "metadata": RULE_METADATA,
    }


class SchemaOwnershipTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-schema-ownership-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        (self.backend / "rules").mkdir(parents=True)
        (self.backend / "crates").mkdir()
        fake = self.repo.bin_dir / "ast-grep"
        fake.write_text(FAKE_AST_GREP, encoding="utf-8")
        fake.chmod(0o755)

    def _check(self, matches: list[dict[str, object]], files=("crates/x.rs",)):
        env = {
            **os.environ,
            "PATH": f"{self.repo.bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
            "DEVTOOL_FAKE_LOG": str(self.repo.log),
            "FAKE_AST_MATCHES": json.dumps(matches),
            "FAKE_AST_EXIT": "1" if matches else "0",
        }
        with mock.patch.dict(os.environ, env, clear=True):
            return schema_ownership.check_files(self.backend, list(files))

    def test_invocation_requests_json_with_metadata(self) -> None:
        self.assertEqual(self._check([]), 0)
        calls = [json.loads(line) for line in self.repo.log.read_text().splitlines()]
        args = calls[0]["args"]
        self.assertEqual(args[:4], ["scan", "-r", "rules/schema-ownership.yml", "--json=compact"])
        self.assertIn("--include-metadata", args)

    def test_owner_module_may_name_its_own_schema(self) -> None:
        matches = [
            _match(
                "crates/infra/src/ai/queue.rs",
                '"SELECT id FROM ai_import.ai_import_job WHERE id = $1"',
            )
        ]
        self.assertEqual(self._check(matches, ["crates/infra/src/ai/queue.rs"]), 0)

    def test_cross_owner_schema_access_fails(self) -> None:
        matches = [
            _match(
                "crates/infra/src/ai/queue.rs",
                '"SELECT 1 FROM event_store.es_events"',
                line=41,
            )
        ]
        with mock.patch("sys.stdout") as stdout, mock.patch("sys.stderr"):
            rc = self._check(matches, ["crates/infra/src/ai/queue.rs"])
        self.assertEqual(rc, 1)
        printed = "".join(call.args[0] for call in stdout.write.call_args_list)
        self.assertIn("crates/infra/src/ai/queue.rs:42", printed)
        self.assertIn("event_store.*", printed)

    def test_one_string_naming_two_schemas_checks_both(self) -> None:
        matches = [
            _match(
                "crates/infra/src/reporting/jobs.rs",
                '"SELECT 1 FROM report_ops.report_job JOIN ai_import.ai_import_job ON true"',
            )
        ]
        with mock.patch("sys.stdout"), mock.patch("sys.stderr"):
            rc = self._check(matches, ["crates/infra/src/reporting/jobs.rs"])
        self.assertEqual(rc, 1)

    def test_rule_declares_owner_paths_for_all_three_schemas(self) -> None:
        rule = (REPO_ROOT / "backend" / "rules" / "schema-ownership.yml").read_text()
        self.assertIn("id: schema-ownership", rule)
        for schema in ("ai_import", "report_ops", "event_store"):
            self.assertIn(f"    {schema}:", rule)

    @unittest.skipUnless(shutil.which("ast-grep"), "ast-grep not installed")
    def test_repository_tree_is_clean(self) -> None:
        result = subprocess.run(
            [sys.executable, "-m", "devtool", "ci", "ast-grep-schema-ownership"],
            cwd=REPO_ROOT,
            env={**os.environ, "PYTHONPATH": str(SCRIPTS_DIR)},
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK: no cross-owner schema SQL access found", result.stdout)


if __name__ == "__main__":
    unittest.main()
