# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool provision-garage``."""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_GARAGE = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "garage", "args": args}) + "\n")

# Find the actual subcommand after -h endpoint -t token.
sub = args[4:] if len(args) >= 4 else []
if sub[:1] == ["status"]:
    count_file = Path(os.environ["FAKE_STATUS_COUNT"])
    count = int(count_file.read_text()) if count_file.exists() else 0
    count += 1
    count_file.write_text(str(count))
    fail_first = int(os.environ.get("FAKE_STATUS_FAIL_FIRST", "0"))
    if fail_first < 0 or count <= fail_first:
        sys.exit(1)
    sys.exit(0)
if sub[:2] == ["key", "new"]:
    sys.stdout.write(os.environ.get("FAKE_KEY_NEW", "Key ID: GK123\nSecret key: SECRET\n"))
    sys.exit(0)
if sub[:2] == ["key", "info"]:
    sys.stdout.write(os.environ.get("FAKE_KEY_INFO", ""))
    sys.exit(0)
if sub[:1] == ["layout"] and "show" in sub:
    print("layout shown")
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


class ProvisionGarageTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-garage-")
        self.addCleanup(self.repo.close)
        write_executable(self.repo.bin_dir / "garage", FAKE_GARAGE)
        write_executable(self.repo.bin_dir / "sleep", FAKE_SLEEP)
        self.count_file = self.repo.root / "status-count"

    def _run(self, *args: str, **env: str):
        extra = {
            "PYTHONPATH": str(self.repo.scripts),
            "FAKE_STATUS_COUNT": str(self.count_file),
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["provision-garage", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def test_successful_provisioning_constructs_garage_commands(self) -> None:
        result = self._run(
            GARAGE_ADMIN_TOKEN="tok",
            GARAGE_ENDPOINT="http://garage-host:3900",
            GARAGE_BUCKET="custom-photos",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Waiting for Garage to be ready...", result.stdout)
        self.assertIn("Garage is ready.", result.stdout)
        self.assertIn("Layout configured.", result.stdout)
        self.assertIn("Key ID: GK123", result.stdout)
        self.assertIn("Secret key: SECRET", result.stdout)
        self.assertIn("export S3_ENDPOINT=http://garage-host:3900", result.stdout)
        self.assertIn("export S3_ACCESS_KEY=GK123", result.stdout)
        self.assertIn("export S3_BUCKET=custom-photos", result.stdout)
        self.assertIn("export AI_PAYLOAD_S3_BUCKET=ai-import-payloads", result.stdout)
        self.assertNotIn("S3_SECRET_KEY=SECRET", result.stdout)
        calls = self._calls("garage")
        prefixes = [call["args"][:4] for call in calls]
        for prefix in prefixes:
            self.assertEqual(prefix, ["-h", "http://garage-host:3900", "-t", "tok"])
        suffixes = [call["args"][4:] for call in calls]
        self.assertEqual(suffixes[0], ["status"])
        self.assertEqual(suffixes[1][:5], ["layout", "assign", "-z", "dc1", "-c"])
        self.assertEqual(suffixes[1][5], "1G")
        self.assertEqual(suffixes[2], ["layout", "show"])
        self.assertEqual(suffixes[3], ["layout", "apply", "--version", "1"])
        self.assertEqual(suffixes[4], ["key", "new", "--name", "breakdown-api"])
        self.assertEqual(suffixes[5], ["bucket", "create", "custom-photos"])
        self.assertEqual(
            suffixes[6],
            ["bucket", "allow", "--read", "--write", "--owner", "custom-photos", "--key", "GK123"],
        )
        self.assertEqual(suffixes[7], ["bucket", "create", "ai-import-payloads"])
        self.assertEqual(
            suffixes[8],
            ["bucket", "allow", "--read", "--write", "--owner", "ai-import-payloads", "--key", "GK123"],
        )

    def test_missing_admin_token_fails_before_garage(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn("GARAGE_ADMIN_TOKEN", result.stderr)
        self.assertEqual(self._calls("garage"), [])

    def test_status_retry_before_ready(self) -> None:
        result = self._run(GARAGE_ADMIN_TOKEN="tok", FAKE_STATUS_FAIL_FIRST="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("  ... still waiting for Garage", result.stdout)
        status_calls = [c for c in self._calls("garage") if c["args"][4:] == ["status"]]
        self.assertEqual(len(status_calls), 2)
        sleeps = self._calls("sleep")
        self.assertEqual(len(sleeps), 1)
        self.assertEqual(sleeps[0]["args"], ["2"])

    def test_key_parse_fallback_to_key_info(self) -> None:
        result = self._run(
            GARAGE_ADMIN_TOKEN="tok",
            FAKE_KEY_NEW="no parseable fields\n",
            FAKE_KEY_INFO="Key ID: OLDKEY\nSecret key: OLD\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "Warning: Could not parse new key output. Trying existing key...",
            result.stdout,
        )
        self.assertIn("export S3_ACCESS_KEY=OLDKEY", result.stdout)
        suffixes = [call["args"][4:] for call in self._calls("garage")]
        self.assertIn(["key", "info", "breakdown-api"], suffixes)
        self.assertEqual(
            [s for s in suffixes if s[:2] == ["bucket", "allow"]][0][-2:],
            ["--key", "OLDKEY"],
        )

    def test_defaults(self) -> None:
        result = self._run(GARAGE_ADMIN_TOKEN="t")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("export S3_ENDPOINT=http://garage:3900", result.stdout)
        self.assertIn("export S3_BUCKET=costume-photos", result.stdout)


if __name__ == "__main__":
    unittest.main()
