# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool enable-dev-ai-import``."""

from __future__ import annotations

import hashlib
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

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "docker", "args": args, "cwd": os.getcwd()}) + "\n")
if args[:1] == ["inspect"]:
    print(os.environ.get("FAKE_HEALTH", "healthy"))
    sys.exit(0)
if "compose" in args:
    if "ps" in args and "-q" in args:
        print("garage-container")
        sys.exit(0)
    if "/garage" in args:
        token_index = args.index("--admin-token")
        sub = args[token_index + 2:]
        if sub[:1] == ["status"]:
            print(os.environ.get("FAKE_GARAGE_STATUS_OUTPUT", os.environ.get("FAKE_GARAGE_STATUS", "Layout OK")))
        elif sub[:2] == ["layout", "show"]:
            print(os.environ.get("FAKE_LAYOUT_SHOW", "Current cluster layout version: 7"))
        sys.exit(0)
    if "up" in args and "vault-bootstrap" not in args:
        sys.exit(int(os.environ.get("FAKE_COMPOSE_UP_EXIT", "0")))
    sys.exit(0)
sys.exit(0)
'''

FAKE_CURL = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
url = next((arg for arg in args if arg.startswith("http")), "")
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "curl", "args": args}) + "\n")
if "/v1/sys/health" in url:
    sys.stdout.write('{"sealed":false}')
    sys.exit(0)
if "3902/v1/status" in url:
    sys.exit(int(os.environ.get("FAKE_ADMIN_CURL_EXIT", "0")))
if "3900" in url:
    sys.exit(int(os.environ.get("FAKE_S3_CURL_EXIT", "0")))
if "swagger-ui/api-docs/openapi.json" in url:
    sys.exit(int(os.environ.get("FAKE_API_READY_EXIT", "0")))
if "/v1/ai-import/config" in url and "-w" in args:
    sys.stdout.write(os.environ.get("FAKE_BOOTSTRAP_STATUS", "200") + "\n")
    sys.exit(0)
sys.exit(0)
'''

FAKE_CARGO = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "cargo", "args": args, "cwd": os.getcwd()}) + "\n")
if args[:2] == ["run", "--bin"]:
    print("fake api startup")
    sys.exit(int(os.environ.get("FAKE_API_EXIT", "0")))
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


class EnableDevAiImportTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-ai-import-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        self.backend.mkdir()
        write_executable(self.repo.bin_dir / "docker", FAKE_DOCKER)
        write_executable(self.repo.bin_dir / "curl", FAKE_CURL)
        write_executable(self.repo.bin_dir / "cargo", FAKE_CARGO)
        write_executable(self.repo.bin_dir / "sleep", FAKE_SLEEP)
        token = self.backend / ".vault-dev" / "app-token" / "app.token"
        token.parent.mkdir(parents=True)
        token.write_text("token\n", encoding="utf-8")
        self.env_file = self.backend / ".env.dev-ai.local"
        self.vault_env = self.backend / ".env.dev-vault.local"

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["enable-dev-ai-import", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def test_success_writes_env_file_and_calls_compose_pipeline(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        docker_calls = self._calls("docker")
        compose_calls = [
            c["args"] for c in docker_calls if c["args"][:1] == ["compose"]
        ]
        self.assertEqual(
            compose_calls[0],
            [
                "compose",
                "-f", "docker-compose.dev.yml",
                "-f", "docker-compose.dev.ai.yml",
                "-f", "docker-compose.dev.vault.yml",
                "up", "-d", "postgres", "garage-config", "garage", "vault",
            ],
        )
        self.assertIn(
            [
                "compose",
                "-f", "docker-compose.dev.yml",
                "-f", "docker-compose.dev.ai.yml",
                "-f", "docker-compose.dev.vault.yml",
                "run", "--rm", "vault-bootstrap",
            ],
            compose_calls,
        )
        self.assertIn(
            [
                "compose",
                "-f", "docker-compose.dev.yml",
                "-f", "docker-compose.dev.ai.yml",
                "-f", "docker-compose.dev.vault.yml",
                "up", "-d", "--force-recreate", "garage-config", "garage",
            ],
            compose_calls,
        )
        self.assertIn("    Cluster layout already assigned — skipping", result.stdout)
        self.assertIn(
            "    S3 (localhost:3900) and admin API (localhost:3902) reachable",
            result.stdout,
        )
        self.assertIn(
            "AI import is enabled for the host-run dev API (Vault: "
            "http://127.0.0.1:8200).",
            result.stdout,
        )
        access_key = "GK" + hashlib.sha256(
            b"breakdown-dev-only-s3-key-id"
        ).hexdigest()[:24]
        secret_key = hashlib.sha256(b"breakdown-dev-only-s3-secret").hexdigest()
        content = self.env_file.read_text(encoding="utf-8")
        self.assertIn("AI_IMPORT_ENABLED=1", content)
        self.assertIn(f"AI_PAYLOAD_S3_ACCESS_KEY={access_key}", content)
        self.assertIn(f"AI_PAYLOAD_S3_SECRET_KEY={secret_key}", content)
        self.assertIn("VAULT_ADDR=http://127.0.0.1:8200", content)
        self.assertIn(
            "VAULT_APP_TOKEN_FILE=" + str(self.backend / ".vault-dev/app-token/app.token"),
            content,
        )
        self.assertIn("S3_BUCKET=costume-photos", content)
        self.assertNotIn("SIERRADB_URL", content)
        self.assertEqual(stat.S_IMODE(self.env_file.stat().st_mode), 0o600)
        gcli_calls = [
            c["args"] for c in docker_calls
            if "exec" in c["args"] and "/garage" in c["args"]
        ]
        self.assertTrue(
            any(
                "key" in call and "import" in call
                and access_key in call and secret_key in call
                for call in gcli_calls
            )
        )

    def test_layout_assign_parses_node_and_applies_next_version(self) -> None:
        node_output = (
            "NO ROLE ASSIGNED\n"
            "==== HEALTHY NODES ====\n"
            "ID                Hostname  Zone\n"
            "1234567890abcdef  host      dc1\n"
        )
        result = self._run(
            FAKE_LAYOUT_SHOW="Current cluster layout version: 41",
            FAKE_GARAGE_STATUS_OUTPUT=node_output,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        gcli_calls = [
            c["args"] for c in self._calls("docker")
            if "exec" in c["args"] and "/garage" in c["args"]
        ]
        self.assertTrue(any(
            call[-6:] == ["assign", "-z", "dc1", "-c", "1G", "1234567890abcdef"][:6]
            for call in gcli_calls
        ) or any(
            "1234567890abcdef" in call and "assign" in call for call in gcli_calls
        ))
        self.assertTrue(any(
            "apply" in call and call[-2:] == ["--version", "42"] for call in gcli_calls
        ))

    def test_layout_parse_errors(self) -> None:
        result = self._run(
            FAKE_GARAGE_STATUS="NO ROLE ASSIGNED",
            FAKE_LAYOUT_SHOW="Current cluster layout version: nope",
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "ERROR: could not parse Garage node id", result.stderr
        )

    def test_admin_and_s3_reachability_failures(self) -> None:
        admin = self._run(FAKE_ADMIN_CURL_EXIT="7")
        self.assertEqual(admin.returncode, 1)
        self.assertIn(
            "Garage admin API not reachable on localhost:3902", admin.stderr
        )
        self.env_file.unlink(missing_ok=True)
        s3 = self._run(FAKE_S3_CURL_EXIT="7")
        self.assertEqual(s3.returncode, 1)
        self.assertIn("Garage S3 API not reachable on localhost:3900", s3.stderr)

    def test_compose_failure_propagates(self) -> None:
        result = self._run(FAKE_COMPOSE_UP_EXIT="5")
        self.assertEqual(result.returncode, 5)
        self.assertFalse(self.env_file.exists())

    def test_run_requires_dev_auth_sub(self) -> None:
        result = self._run("--run")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "DEV_AUTH_SUB is required for the host-run dev API", result.stderr
        )
        self.assertEqual(
            [c for c in self._calls("cargo") if c["args"][:2] == ["run", "--bin"]],
            [],
        )

    def test_run_starts_api_and_bootstraps_role(self) -> None:
        (self.backend / ".env.local").write_text(
            "DEV_AUTH_SUB=dev-user\n", encoding="utf-8"
        )
        result = self._run("--run", API_URL="http://127.0.0.1:9999")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "==> Starting the API (AI import + Vault enabled, dev auth)",
            result.stdout,
        )
        self.assertIn(
            "==> Bootstrapping the dev credential role (block → CostumeAssistant)",
            result.stdout,
        )
        cargo_calls = self._calls("cargo")
        self.assertEqual(cargo_calls[0]["args"], ["run", "--bin", "api"])
        curl_urls = [
            next((a for a in c["args"] if a.startswith("http")), "")
            for c in self._calls("curl")
        ]
        self.assertIn(
            "http://127.0.0.1:9999/swagger-ui/api-docs/openapi.json",
            curl_urls,
        )

    def test_help(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool enable-dev-ai-import", result.stdout)
        self.assertEqual(self._calls("docker"), [])


if __name__ == "__main__":
    unittest.main()
