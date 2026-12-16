# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool enable-dev-vault``."""

from __future__ import annotations

import json
import os
import stat
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_DOCKER = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "docker", "args": sys.argv[1:]}) + "\n")
match = os.environ.get("FAKE_DOCKER_FAIL", "")
if match and match in " ".join(sys.argv[1:]):
    sys.exit(3)
sys.exit(0)
'''

FAKE_CURL = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "curl", "args": sys.argv[1:]}) + "\n")
if os.environ.get("FAKE_CURL_FAIL", "0") == "1":
    sys.exit(7)
sys.stdout.write(os.environ.get("FAKE_CURL_BODY", '{"sealed":false}'))
sys.exit(0)
'''


class EnableDevVaultTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-dev-vault-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        self.backend.mkdir()
        write_executable(self.repo.bin_dir / "docker", FAKE_DOCKER)
        write_executable(self.repo.bin_dir / "curl", FAKE_CURL)
        self.vault_dir = self.backend / ".vault-dev"
        self.token = self.vault_dir / "app-token" / "app.token"
        self.env_file = self.backend / ".env.dev-vault.local"

    def _create_token(self) -> None:
        self.token.parent.mkdir(parents=True, exist_ok=True)
        self.token.write_text("token\n", encoding="utf-8")

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["enable-dev-vault", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def test_finalize_skips_docker_and_writes_env_file(self) -> None:
        self._create_token()
        result = self._run("--finalize")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "==> Vault finalize mode (boot/provision done by the caller)",
            result.stdout,
        )
        self.assertEqual(self._calls("docker"), [])
        self.assertIn(
            "Vault reachable and unsealed on localhost:8200; app token ready",
            result.stdout,
        )
        self.assertIn("Vault is enabled for the host-run dev API.", result.stdout)
        content = self.env_file.read_text(encoding="utf-8")
        self.assertIn("VAULT_ADDR=http://127.0.0.1:8200", content)
        self.assertIn(
            f"VAULT_APP_TOKEN_FILE={self.token}", content
        )
        self.assertEqual(stat.S_IMODE(self.env_file.stat().st_mode), 0o600)
        bootstrap = self.vault_dir / "bootstrap.token"
        self.assertGreater(bootstrap.stat().st_size, 0)
        self.assertEqual(stat.S_IMODE(bootstrap.stat().st_mode), 0o600)
        self.assertEqual(
            self._calls("curl")[0]["args"],
            [
                "-fsS",
                "http://127.0.0.1:8200/v1/sys/health?standbyok=true",
            ],
        )

    def test_normal_boot_runs_compose_and_bootstrap(self) -> None:
        self._create_token()
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            [c["args"] for c in self._calls("docker")],
            [
                ["compose", "-f", "docker-compose.dev.vault.yml", "up", "-d", "vault"],
                ["compose", "-f", "docker-compose.dev.vault.yml", "run", "--rm", "vault-bootstrap"],
            ],
        )
        self.assertIn(
            "==> Booting Vault overlay (HTTP API on 127.0.0.1:8200, "
            "dev-only plaintext)",
            result.stdout,
        )

    def test_unsealed_health_failure_exits_one_without_writing_env(self) -> None:
        self._create_token()
        result = self._run("--finalize", FAKE_CURL_BODY='{"sealed":true}')
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: Vault not initialized/unsealed and reachable on "
            "localhost:8200",
            result.stderr,
        )
        self.assertNotIn("app token not readable", result.stderr)
        self.assertFalse(self.env_file.exists())

    def test_missing_app_token_fails_after_health(self) -> None:
        result = self._run("--finalize")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: Vault app token is not readable at "
            ".vault-dev/app-token/app.token — run as the host user",
            result.stderr,
        )
        self.assertFalse(self.env_file.exists())

    def test_docker_failure_propagates(self) -> None:
        self._create_token()
        result = self._run(FAKE_DOCKER_FAIL="run")
        self.assertEqual(result.returncode, 3)
        self.assertEqual(self._calls("curl"), [])
        self.assertFalse(self.env_file.exists())

    def test_existing_bootstrap_token_is_preserved(self) -> None:
        self._create_token()
        bootstrap = self.vault_dir / "bootstrap.token"
        bootstrap.write_text("existing-seed\n", encoding="utf-8")
        result = self._run("--finalize")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(bootstrap.read_text(encoding="utf-8"), "existing-seed\n")

    def test_help(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool enable-dev-vault", result.stdout)


if __name__ == "__main__":
    unittest.main()
