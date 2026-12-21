# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Tests for container/runtime devtool commands migrated from backend scripts."""

from __future__ import annotations

import hashlib
import os
import shutil
import stat
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_PSQL = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

data = sys.stdin.read()
Path(os.environ["PSQL_CAPTURE"]).write_text(json.dumps({
    "args": sys.argv[1:], "stdin": data, "env": {
        "POSTGRES_USER": os.environ.get("POSTGRES_USER"),
        "POSTGRES_DB": os.environ.get("POSTGRES_DB"),
    }
}))
sys.exit(int(os.environ.get("FAKE_PSQL_EXIT", "0")))
'''

FAKE_VAULT = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["VAULT_LOG"]).open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({"args": args, "token": os.environ.get("VAULT_TOKEN")}) + "\n")
if args[:2] == ["status"]:
    print(os.environ.get("FAKE_VAULT_STATUS_OUT", ""), end="")
    sys.exit(int(os.environ.get("FAKE_VAULT_STATUS_RC", "0")))
if args[:2] == ["token", "lookup"]:
    # When FAKE_VAULT_EXPECT_TOKEN is set the lookup only succeeds for that
    # exact token — this pins that the bootstrap strips the trailing newline
    # from the token file before using it as VAULT_TOKEN.
    expected = os.environ.get("FAKE_VAULT_EXPECT_TOKEN")
    if expected is not None and os.environ.get("VAULT_TOKEN") != expected:
        sys.exit(1)
    sys.exit(int(os.environ.get("FAKE_VAULT_LOOKUP_RC", "0")))
if args[:2] == ["token", "renew"]:
    sys.exit(0)
sys.exit(0)
'''


class BackendContainerDevtoolTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-backend-container-")
        self.addCleanup(self.repo.close)
        # The three wrapper commands delegate to the canonical backend scripts;
        # mirror them into the isolated root at the same repo-relative location.
        backend_scripts = self.repo.root / "backend" / "scripts"
        backend_scripts.mkdir(parents=True)
        for src in sorted((Path(__file__).resolve().parents[3] / "backend" / "scripts").iterdir()):
            if src.suffix in (".sh", ".sql"):
                shutil.copy2(src, backend_scripts / src.name)

    def _devtool(self, *args: str, env: dict[str, str] | None = None):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        if env:
            extra.update(env)
        return self.repo.run_devtool(
            list(args), extra_env=extra, cwd=self.repo.root
        )

    def test_garage_config_rendering_and_output(self) -> None:
        out = self.repo.root / "config" / "config.toml"
        result = self._devtool(
            "garage-config",
            "--output",
            str(out),
            env={
                "GARAGE_ADMIN_TOKEN": "admin-x",
                "GARAGE_METRICS_TOKEN": "metrics-y",
                "GARAGE_RPC_SECRET": "",
            },
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        content = out.read_text(encoding="utf-8")
        expected_rpc = hashlib.sha256(
            b"breakdown-dev-only-rpc-secret"
        ).hexdigest()
        self.assertIn(f'rpc_secret = "{expected_rpc}"', content)
        self.assertIn('admin_token = "admin-x"', content)
        self.assertIn('metrics_token = "metrics-y"', content)
        self.assertEqual(stat.S_IMODE(out.stat().st_mode), 0o644)

    def test_postgres_init_roles_passes_psql_args_and_sql(self) -> None:
        write_executable(self.repo.bin_dir / "psql", FAKE_PSQL)
        capture = self.repo.root / "psql.json"
        result = self._devtool(
            "postgres-init-roles",
            env={
                "PATH": str(self.repo.bin_dir) + os.pathsep + os.environ["PATH"],
                "POSTGRES_USER": "postgres",
                "POSTGRES_DB": "breakdown",
                "PSQL_CAPTURE": str(capture),
            },
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        import json

        data = json.loads(capture.read_text())
        self.assertEqual(
            data["args"],
            ["-v", "ON_ERROR_STOP=1", "--username", "postgres", "--dbname", "breakdown"],
        )
        self.assertIn("CREATE ROLE breakdown_migrator", data["stdin"])
        self.assertIn("GRANT USAGE ON SCHEMA public TO breakdown_app;", data["stdin"])

    def test_mem_watch_report_and_argument_errors(self) -> None:
        run_dir = self.repo.root / "api-mem-run"
        run_dir.mkdir()
        (run_dir / "mem.csv").write_text(
            "ts,elapsed_s,current,peak,anon,file,kernel,slab,sock,swap,psi_some10,psi_full10,ev_high,ev_max,ev_oom\n"
            "2026-01-01T00:00:00,0,100000000,100000000,50000000,40000000,1000,200,0,0,0,0,0,0,0\n"
            "2026-01-01T00:05:00,300,400000000,400000000,300000000,90000000,1000,200,0,1000000,1,55,1,1,0\n",
            encoding="utf-8",
        )
        result = self._devtool("mem-watch", "--report", str(run_dir))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("=== memory profile:", result.stdout)
        self.assertIn("peak anon+swap", result.stdout)
        self.assertIn("OOM-killed", result.stdout)
        self.assertIn("PSI full peaked at 55%", result.stdout)
        self.assertIn("steepest jumps", result.stdout)
        result = self._devtool("mem-watch", "--interval", "0")
        self.assertEqual(result.returncode, 1)
        self.assertIn("--interval must be a positive integer", result.stderr)
        result = self._devtool("mem-watch", "--report", str(self.repo.root / "missing"))
        self.assertEqual(result.returncode, 1)
        self.assertIn("no mem.csv", result.stderr)

    def test_vault_bootstrap_fast_path_renews_existing_token(self) -> None:
        write_executable(self.repo.bin_dir / "vault", FAKE_VAULT)
        root = self.repo.root / "vault-data"
        token_file = root / "app-token" / "app.token"
        token_file.parent.mkdir(parents=True)
        token_file.write_text("app-token-value\n", encoding="utf-8")
        token_secret = self.repo.root / "bootstrap.token"
        token_secret.write_text("bootstrap-seed\n", encoding="utf-8")
        log = self.repo.root / "vault.log"
        result = self._devtool(
            "vault-bootstrap",
            env={
                "PATH": str(self.repo.bin_dir) + os.pathsep + os.environ["PATH"],
                "VAULT_BOOTSTRAP_ROOT": str(root),
                "VAULT_BOOTSTRAP_TOKEN_FILE": str(token_secret),
                "VAULT_ADDR": "http://vault:8200",
                "VAULT_LOG": str(log),
                # The token file above ends in a newline; the lookup must see
                # the stripped value, not "app-token-value\n".
                "FAKE_VAULT_EXPECT_TOKEN": "app-token-value",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Vault already bootstrapped; app token renewed", result.stdout)
        import json

        entries = [json.loads(line) for line in log.read_text().splitlines()]
        self.assertTrue(any(e["args"][:2] == ["token", "renew"] for e in entries))
        self.assertFalse(
            any(e["args"][:2] == ["token", "revoke"] for e in entries)
        )

    def test_compose_has_no_legacy_sierradb_or_stunnel_services(self) -> None:
        """SierraDB and the stunnel sidecar were removed in ADR-044 Wave 5.1."""
        backend = Path(__file__).resolve().parents[3] / "backend"
        for name in ("docker-compose.dev.yml", "docker-compose.prod.yml"):
            with self.subTest(compose=name):
                text = (backend / name).read_text(encoding="utf-8").lower()
                self.assertNotIn("sierradb", text)
                self.assertNotIn("stunnel", text)
                self.assertNotIn("/dev/tcp/127.0.0.1/9090", text)


if __name__ == "__main__":
    unittest.main()
