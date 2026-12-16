# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit tests for the shared environment-file parser (ADR-043, issue #1116)."""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))

from devtool.envfile import parse_env_file  # noqa: E402


class EnvFileTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="breakdown-envfile-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)

    def _write(self, name: str, content: str) -> Path:
        path = self.root / name
        path.write_text(content, encoding="utf-8")
        return path

    def test_reset_mode_decodes_single_and_double_quoted_literals(self) -> None:
        path = self._write(
            ".env.local",
            "export DATABASE_URL='postgres://postgres@127.0.0.1:5432/breakdown'\n"
            'SIERRADB_URL="redis://127.0.0.1:9090/0"\n'
            "LITERAL='$(echo not-evaluated)'\n",
        )
        values = parse_env_file(
            path, allow_export=True, allow_single_quotes=True
        )
        self.assertEqual(
            values["DATABASE_URL"],
            "postgres://postgres@127.0.0.1:5432/breakdown",
        )
        self.assertEqual(values["SIERRADB_URL"], "redis://127.0.0.1:9090/0")
        self.assertEqual(values["LITERAL"], "$(echo not-evaluated)")

    def test_default_apk_grammar_keeps_single_quotes_and_strips_double(self) -> None:
        path = self._write(
            ".env.build-test",
            "SINGLE='literal'\nDOUBLE=\"quoted\"\n",
        )
        values = parse_env_file(path)
        self.assertEqual(values["SINGLE"], "'literal'")
        self.assertEqual(values["DOUBLE"], "quoted")

    def test_duplicate_keys_use_last_by_default_and_first_when_requested(self) -> None:
        path = self._write("dupes.env", "KEY=first\nKEY=second\n")
        self.assertEqual(parse_env_file(path)["KEY"], "second")
        self.assertEqual(
            parse_env_file(path, first_assignment_wins=True)["KEY"], "first"
        )

    def test_missing_file_is_empty_even_when_strict(self) -> None:
        path = self.root / "missing.env"
        self.assertEqual(parse_env_file(path, strict_read=True), {})

    @unittest.skipIf(
        hasattr(os, "geteuid") and os.geteuid() == 0,
        "root can read mode-000 files",
    )
    def test_strict_read_propagates_permission_error(self) -> None:
        path = self._write("unreadable.env", "KEY=value\n")
        path.chmod(0)
        self.addCleanup(path.chmod, 0o644)
        self.assertEqual(parse_env_file(path), {})
        with self.assertRaises(OSError):
            parse_env_file(path, strict_read=True)


if __name__ == "__main__":
    unittest.main()
