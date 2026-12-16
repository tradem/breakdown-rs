# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool bootstrap-dev-credential-role``."""

from __future__ import annotations

import json
import re
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_CURL = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "curl", "args": args}) + "\n")

if "-w" in args:
    codes = os.environ.get("FAKE_STATUS_CODES", "200").split(",")
    count_file = Path(os.environ["FAKE_STATUS_COUNT"])
    count = int(count_file.read_text()) if count_file.exists() else 0
    index = min(count, len(codes) - 1)
    count_file.write_text(str(count + 1))
    sys.stdout.write(codes[index] + "\n")
    sys.exit(int(os.environ.get("FAKE_STATUS_EXIT", "0")))
if any("/v1/seasons" in arg for arg in args):
    sys.stdout.write(os.environ.get("FAKE_SEASON_JSON", '{"id":"season-1","version":1}') + "\n")
    sys.exit(int(os.environ.get("FAKE_SEASON_EXIT", "0")))
if any("/v1/blocks" in arg for arg in args):
    sys.stdout.write(os.environ.get("FAKE_BLOCK_JSON", '{"id":"block-1","version":1}') + "\n")
    sys.exit(int(os.environ.get("FAKE_BLOCK_EXIT", "0")))
sys.exit(0)
'''

FAKE_SLEEP = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "sleep", "args": sys.argv[1:]}) + "\n")
sys.exit(0)
'''


class BootstrapCredentialRoleTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-credential-")
        self.addCleanup(self.repo.close)
        write_executable(self.repo.bin_dir / "curl", FAKE_CURL)
        write_executable(self.repo.bin_dir / "sleep", FAKE_SLEEP)
        self.count_file = self.repo.root / "status-count"

    def _run(self, *args: str, **env: str):
        extra = {
            "PYTHONPATH": str(self.repo.scripts),
            "FAKE_STATUS_COUNT": str(self.count_file),
            "DEV_AUTH_SUB": "dev-user",
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["bootstrap-dev-credential-role", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def test_already_active_exits_zero_without_posts(self) -> None:
        result = self._run(FAKE_STATUS_CODES="200")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "    credential role already active — nothing to do", result.stdout
        )
        calls = self._calls("curl")
        self.assertEqual(len(calls), 1)
        self.assertEqual(
            calls[0]["args"],
            [
                "-s",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "http://127.0.0.1:3000/v1/ai-import/config?limit=1",
            ],
        )
        self.assertEqual(self._calls("sleep"), [])

    def test_unexpected_initial_status_fails(self) -> None:
        result = self._run(FAKE_STATUS_CODES="500")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: unexpected status 500 from GET "
            "http://127.0.0.1:3000/v1/ai-import/config",
            result.stderr,
        )
        self.assertIn(
            "       (expected 403 = no credential role, or 200 = already present).",
            result.stderr,
        )

    def test_success_sequence_posts_uuidv7_and_polls(self) -> None:
        before_ms = int(time.time() * 1000)
        result = self._run(
            FAKE_STATUS_CODES="403,403,403,200",
            API_URL="http://127.0.0.1:9999",
        )
        after_ms = int(time.time() * 1000)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("==> Creating season (project ", result.stdout)
        self.assertIn("    season=season-1 block=block-1", result.stdout)
        self.assertIn(
            "Credential role active for dev-user (CostumeAssistant via "
            "BootstrapOwner).",
            result.stdout,
        )
        curls = self._calls("curl")
        self.assertEqual(len(curls), 6)
        season_call = curls[1]["args"]
        self.assertEqual(
            season_call[:5],
            [
                "-fsS",
                "-X",
                "POST",
                "http://127.0.0.1:9999/v1/seasons",
                "-H",
            ],
        )
        self.assertEqual(season_call[5], "Content-Type: application/json")
        self.assertEqual(season_call[6], "-d")
        season_body = json.loads(season_call[7])
        self.assertEqual(season_body["number"], 1)
        self.assertEqual(season_body["title"], "Dev AI import")
        project_id = season_body["project_id"]
        self.assertRegex(
            project_id,
            r"^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$",
        )
        uuid_ms = int(project_id.replace("-", "")[:12], 16)
        self.assertTrue(
            before_ms - 5 <= uuid_ms <= after_ms + 5, (before_ms, uuid_ms, after_ms)
        )
        block_call = curls[2]["args"]
        self.assertEqual(block_call[3], "http://127.0.0.1:9999/v1/blocks")
        block_body = json.loads(block_call[7])
        self.assertEqual(block_body, {"season_id": "season-1", "project_id": project_id, "number": 1})
        polls = [c["args"] for c in curls[3:]]
        for args in polls:
            self.assertEqual(args[-1], "http://127.0.0.1:9999/v1/ai-import/config?limit=1")
        sleeps = self._calls("sleep")
        self.assertEqual(len(sleeps), 2)
        self.assertTrue(all(s["args"] == ["1"] for s in sleeps))

    def test_missing_dev_auth_sub_fails(self) -> None:
        result = self._run(DEV_AUTH_SUB="")
        self.assertEqual(result.returncode, 1)
        self.assertIn("DEV_AUTH_SUB is required", result.stderr)
        self.assertEqual(self._calls("curl"), [])

    def test_unparseable_season_and_block_ids_fail(self) -> None:
        season = self._run(FAKE_STATUS_CODES="403", FAKE_SEASON_JSON='{"x":1}')
        self.assertEqual(season.returncode, 1)
        self.assertIn(
            'ERROR: could not parse season id from: {"x":1}', season.stderr
        )
        self.count_file.unlink()
        block = self._run(FAKE_STATUS_CODES="403", FAKE_BLOCK_JSON='{"x":1}')
        self.assertEqual(block.returncode, 1)
        self.assertIn(
            'ERROR: could not parse block id from: {"x":1}', block.stderr
        )

    def test_polling_timeout_exits_one_after_thirty_attempts(self) -> None:
        result = self._run(FAKE_STATUS_CODES="403")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: credential role not active after creating the block "
            "(last status 403).",
            result.stderr,
        )
        status_calls = [
            c for c in self._calls("curl") if "-w" in c["args"]
        ]
        self.assertEqual(len(status_calls), 31)
        sleeps = self._calls("sleep")
        self.assertEqual(len(sleeps), 30)

    def test_help(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool bootstrap-dev-credential-role", result.stdout)


if __name__ == "__main__":
    unittest.main()
