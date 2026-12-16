# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool seed-logto-dev`` (issue #1116).

Uses fake curl/jq/sleep executables in an isolated temp repo; no network,
browser, Logto stack or 60s retry wait is involved.
"""

from __future__ import annotations

import json
import os
import sys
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
    handle.write(json.dumps({"tool": "curl", "args": args, "cwd": os.getcwd()}) + "\n")

count_file = Path(os.environ["FAKE_CURL_COUNT_FILE"])
count = int(count_file.read_text(encoding="utf-8")) if count_file.exists() else 0
count += 1
count_file.write_text(str(count), encoding="utf-8")
if os.environ.get("FAKE_CURL_ALWAYS_FAIL", "0") == "1":
    sys.exit(22)
if count <= int(os.environ.get("FAKE_CURL_FAIL_FIRST", "0")):
    sys.exit(22)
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

FAKE_JQ = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "jq", "args": sys.argv[1:]}) + "\n")
sys.exit(0)
'''


class SeedLogtoDevTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-seed-logto-")
        self.addCleanup(self.repo.close)
        self.count_file = self.repo.root / "curl-count"
        write_executable(self.repo.bin_dir / "curl", FAKE_CURL)
        write_executable(self.repo.bin_dir / "sleep", FAKE_SLEEP)
        write_executable(self.repo.bin_dir / "jq", FAKE_JQ)
        self.env_file = self.repo.root / ".env.idp"

    def _run(self, *args: str, **env: str):
        extra = {
            "PYTHONPATH": str(self.repo.scripts),
            "FAKE_CURL_COUNT_FILE": str(self.count_file),
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["seed-logto-dev", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def test_success_writes_env_idp_and_uses_insecure_without_ca(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "🔍 Checking Logto readiness at https://localhost:3301/api/status...",
            result.stdout,
        )
        self.assertIn("✅ Logto is ready!", result.stdout)
        self.assertIn(
            "✅ Wrote development values to "
            f"{self.repo.root}/.env.idp",
            result.stdout,
        )
        self.assertIn(
            "✅ Seed script complete (dev mode with placeholder values)",
            result.stdout,
        )
        content = self.env_file.read_text(encoding="utf-8")
        self.assertIn("OIDC_ISS=https://localhost:3301", content)
        self.assertIn("OIDC_AUDIENCE=https://api.breakdown.local", content)
        self.assertIn("OIDC_JWKS_URL=https://localhost:3301/.well-known/jwks", content)
        self.assertIn("# SPDX-License-Identifier: AGPL-3.0", content)
        self.assertEqual(
            self._calls("curl")[0]["args"],
            ["-fsSL", "--insecure", "https://localhost:3301/api/status"],
        )
        self.assertEqual(self._calls("sleep"), [])
        self.assertEqual(self._calls("jq"), [])

    def test_uses_dev_ca_when_present(self) -> None:
        ca = self.repo.root / "dev-certs" / "ca.pem"
        ca.parent.mkdir(parents=True)
        ca.write_text("fake ca\n", encoding="utf-8")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._calls("curl")[0]["args"],
            ["-fsSL", "--cacert", str(ca), "https://localhost:3301/api/status"],
        )

    def test_retries_until_ready(self) -> None:
        result = self._run(FAKE_CURL_FAIL_FIRST="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "   Waiting for Logto... (attempt 1/30, 2s retry)",
            result.stdout,
        )
        self.assertIn("✅ Logto is ready!", result.stdout)
        self.assertEqual(len(self._calls("curl")), 2)
        sleeps = self._calls("sleep")
        self.assertEqual(len(sleeps), 1)
        self.assertEqual(sleeps[0]["args"], ["2"])

    def test_bounded_retry_fails_after_thirty_attempts(self) -> None:
        result = self._run(FAKE_CURL_ALWAYS_FAIL="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "❌ Logto did not become ready within 60s (attempted 30 times)",
            result.stdout,
        )
        self.assertIn("   Make sure the IdP stack is running:", result.stdout)
        self.assertIn(
            "   docker compose -f docker-compose.dev.yml -f "
            "docker-compose.idp.yml up -d",
            result.stdout,
        )
        self.assertEqual(len(self._calls("curl")), 30)
        sleeps = self._calls("sleep")
        self.assertEqual(len(sleeps), 29)
        self.assertTrue(all(call["args"] == ["2"] for call in sleeps))
        self.assertFalse(self.env_file.exists())

    def test_missing_jq_fails_after_readiness_without_writing(self) -> None:
        only = self.repo.root / "only-curl-sleep"
        only.mkdir()
        os.symlink(self.repo.bin_dir / "curl", only / "curl")
        os.symlink(self.repo.bin_dir / "sleep", only / "sleep")
        result = self._run(PATH=str(only))
        self.assertEqual(result.returncode, 1)
        self.assertIn("✅ Logto is ready!", result.stdout)
        self.assertIn(
            "❌ Error: jq is required but not installed.", result.stdout
        )
        self.assertIn(
            "   Install it with: sudo apt-get install jq  (or your package manager)",
            result.stdout,
        )
        self.assertFalse(self.env_file.exists())

    def test_help_prints_usage_and_probes_nothing(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool seed-logto-dev", result.stdout)
        self.assertEqual(self._calls("curl"), [])
        self.assertFalse(self.env_file.exists())

    def test_existing_env_file_is_overwritten(self) -> None:
        self.env_file.write_text("stale\n", encoding="utf-8")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        content = self.env_file.read_text(encoding="utf-8")
        self.assertNotIn("stale", content)
        self.assertIn("OIDC_ISS=https://localhost:3301", content)

    def test_invocation_is_cwd_independent(self) -> None:
        elsewhere = self.repo.root / "sub" / "dir"
        elsewhere.mkdir(parents=True)
        result = self.repo.run_devtool(
            ["seed-logto-dev"],
            extra_env={
                "PYTHONPATH": str(self.repo.scripts),
                "FAKE_CURL_COUNT_FILE": str(self.count_file),
            },
            cwd=elsewhere,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.env_file.is_file())


if __name__ == "__main__":
    unittest.main()
