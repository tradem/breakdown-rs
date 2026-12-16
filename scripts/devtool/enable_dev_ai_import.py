# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool enable-dev-ai-import`` — one-command dev AI-import stack enable.

Python replacement for ``backend/scripts/enable-dev-ai-import.sh``
(issues #428/#468): creates Vault state, boots dev compose with the AI+Vault
overlays, runs vault-bootstrap + enable-dev-vault finalize, waits for Garage,
provisions the layout/buckets/key, verifies host reachability, writes
``.env.dev-ai.local`` (chmod 600), and optionally starts the API + bootstraps
the dev credential role (``--run``).
"""

from __future__ import annotations

import base64
import hashlib
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Sequence

from .envfile import apply_env_values, parse_env_file

COMPOSE_ARGS = [
    "-f",
    "docker-compose.dev.yml",
    "-f",
    "docker-compose.dev.ai.yml",
    "-f",
    "docker-compose.dev.vault.yml",
]
ENV_FILE = ".env.dev-ai.local"
VAULT_DIR = ".vault-dev"


class EnableDevAiImportRunner:
    def __init__(self, repo_root: Path) -> None:
        self.repo_root = repo_root.resolve()
        self.backend_dir = self.repo_root / "backend"
        self.env = dict(os.environ)
        self.admin_token = self.env.get("GARAGE_ADMIN_TOKEN") or "garage_admin_dev"
        self.access_key = "GK" + hashlib.sha256(
            b"breakdown-dev-only-s3-key-id"
        ).hexdigest()[:24]
        self.secret_key = hashlib.sha256(
            b"breakdown-dev-only-s3-secret"
        ).hexdigest()

    def _run(
        self,
        argv: Sequence[str],
        *,
        cwd: Path | None = None,
        capture: bool = False,
        stdout_devnull: bool = False,
        stderr_devnull: bool = False,
        env: dict[str, str] | None = None,
    ) -> tuple[int, str]:
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                cwd=str(cwd or self.backend_dir),
                env=env or self.env,
                stdout=(
                    subprocess.PIPE
                    if capture
                    else (subprocess.DEVNULL if stdout_devnull else None)
                ),
                stderr=subprocess.DEVNULL if stderr_devnull else None,
                text=capture,
                check=False,
            )
        except FileNotFoundError:
            return 127, ""
        except OSError:
            return 126, ""
        return int(result.returncode), (result.stdout or "") if capture else ""

    def _compose(self, args: Sequence[str]) -> int:
        status, _ = self._run(["docker", "compose", *COMPOSE_ARGS, *args])
        return status

    def _gcli(
        self,
        args: Sequence[str],
        *,
        capture: bool = False,
        stderr_devnull: bool = False,
        suppress_stdout: bool = False,
    ) -> tuple[int, str]:
        return self._run(
            [
                "docker",
                "compose",
                *COMPOSE_ARGS,
                "exec",
                "-T",
                "garage",
                "/garage",
                "-c",
                "/etc/garage/config.toml",
                "--admin-token",
                self.admin_token,
                *args,
            ],
            capture=capture,
            stdout_devnull=suppress_stdout,
            stderr_devnull=stderr_devnull,
        )

    def _sleep(self, seconds: int) -> None:
        try:
            subprocess.run(
                ["sleep", str(seconds)],
                env=self.env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except (FileNotFoundError, OSError):
            time.sleep(seconds)

    def _env_token_creation(self) -> int:
        print("==> Ensuring dev Vault state + bootstrap token (.vault-dev/)")
        for path in (
            self.backend_dir / VAULT_DIR,
            self.backend_dir / VAULT_DIR / "unseal",
            self.backend_dir / VAULT_DIR / "app-token",
        ):
            try:
                path.mkdir(parents=True, exist_ok=True)
            except OSError:
                return 1
        token = self.backend_dir / VAULT_DIR / "bootstrap.token"
        if not token.is_file() or token.stat().st_size == 0:
            content = base64.b64encode(os.urandom(32)).decode("ascii") + "\n"
            fd = os.open(token, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(content)
        try:
            os.chmod(token, 0o600)
        except OSError:
            pass
        return 0

    def _bootstrap_vault(self) -> int:
        print(
            "==> Booting dev runtime with AI + Vault overlay (Garage ports "
            "published to host)"
        )
        status = self._compose(
            [
                "up",
                "-d",
                "postgres",
                "sierradb",
                "garage-config",
                "garage",
                "vault",
            ]
        )
        if status != 0:
            return status
        print(
            "==> Running Vault bootstrap (init/unseal/engines/policy/app-token)"
        )
        status = self._compose(["run", "--rm", "vault-bootstrap"])
        if status != 0:
            return status

        from . import enable_dev_vault

        finalize_status = enable_dev_vault.run(["--finalize"], self.repo_root)
        if finalize_status != 0:
            return finalize_status

        status = self._compose(
            ["up", "-d", "--force-recreate", "garage-config", "garage"]
        )
        return status

    def _wait_healthy(self) -> None:
        print("==> Waiting for Garage to become healthy")
        for _ in range(30):
            container_status, container = self._run(
                ["docker", "compose", *COMPOSE_ARGS, "ps", "-q", "garage"],
                capture=True,
                stderr_devnull=True,
            )
            container = container.strip() if container_status == 0 else ""
            health = ""
            if container:
                inspect_status, health = self._run(
                    [
                        "docker",
                        "inspect",
                        "--format={{.State.Health.Status}}",
                        container,
                    ],
                    capture=True,
                    stderr_devnull=True,
                )
                if inspect_status != 0:
                    health = ""
            if health.strip() == "healthy":
                break
            self._sleep(2)

    def _ensure_layout(self) -> int:
        print("==> Ensuring Garage cluster layout (single-node, dev)")
        _, status_out = self._gcli(
            ["status"], capture=True, stderr_devnull=True
        )
        if "NO ROLE ASSIGNED" in status_out:
            _, node_out = self._gcli(
                ["status"], capture=True, stderr_devnull=True
            )
            node_id = ""
            header = False
            for line in node_out.splitlines():
                if "==== HEALTHY NODES ====" in line:
                    header = True
                    continue
                if header:
                    fields = line.split()
                    if fields and re.fullmatch(r"[0-9a-f]{16,64}", fields[0]):
                        node_id = fields[0]
                        break
            if not node_id:
                print(
                    "ERROR: could not parse Garage node id from 'garage status'",
                    file=sys.stderr,
                )
                _, full_status = self._gcli(
                    ["status"], capture=True, stderr_devnull=True
                )
                if full_status:
                    sys.stderr.write(full_status)
                return 1
            status, _ = self._gcli(
                ["layout", "assign", "-z", "dc1", "-c", "1G", node_id]
            )
            if status != 0:
                return status
            _, layout_out = self._gcli(
                ["layout", "show"], capture=True, stderr_devnull=True
            )
            current = ""
            for line in layout_out.splitlines():
                prefix = "Current cluster layout version: "
                if line.startswith(prefix):
                    current = line[len(prefix):]
                    break
            if not re.fullmatch(r"[0-9]+", current):
                print(
                    "ERROR: could not parse Garage layout version from "
                    "'garage layout show'",
                    file=sys.stderr,
                )
                return 1
            status, _ = self._gcli(
                ["layout", "apply", "--version", str(int(current) + 1)]
            )
            if status != 0:
                return status
        else:
            print("    Cluster layout already assigned — skipping")
        return 0

    def _provision(self) -> int:
        print("==> Provisioning buckets + S3 key (dev)")
        for bucket in ("costume-photos", "ai-import-payloads"):
            self._gcli(["bucket", "create", bucket], stderr_devnull=True)
        self._gcli(
            [
                "key",
                "import",
                self.access_key,
                self.secret_key,
                "-n",
                "breakdown-api",
                "--yes",
            ],
            stderr_devnull=True,
        )
        for bucket in ("costume-photos", "ai-import-payloads"):
            status, _ = self._gcli(
                [
                    "bucket",
                    "allow",
                    "--read",
                    "--write",
                    "--owner",
                    bucket,
                    "--key",
                    self.access_key,
                ],
                suppress_stdout=True,
            )
            if status != 0:
                return status
        return 0

    def _verify_hosts(self) -> int:
        print("==> Verifying host reachability")
        status, _ = self._run(
            [
                "curl",
                "-sf",
                "http://localhost:3902/v1/status",
                "-H",
                f"Authorization: Bearer {self.admin_token}",
            ],
            stdout_devnull=True,
        )
        if status != 0:
            print(
                "Garage admin API not reachable on localhost:3902",
                file=sys.stderr,
            )
            return 1
        status, _ = self._run(
            ["curl", "-s", "-o", "/dev/null", "http://localhost:3900/"]
        )
        if status != 0:
            print(
                "Garage S3 API not reachable on localhost:3900",
                file=sys.stderr,
            )
            return 1
        print("    S3 (localhost:3900) and admin API (localhost:3902) reachable")
        return 0

    @staticmethod
    def _modify_env_value(path: Path, key: str) -> str:
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except OSError:
            return ""
        prefix = key + "="
        matches = [line[len(prefix):] for line in lines if line.startswith(prefix)]
        return "\n".join(matches)

    def _write_env_file(self, vault_env_path: Path) -> int:
        print(f"==> Writing {ENV_FILE}")
        env_path = self.backend_dir / ENV_FILE
        content = (
            "# Generated by scripts/enable-dev-ai-import.sh (issue #428). Git-ignored.\n"
            "# AI import with durable Garage payload storage for the host-run dev API.\n"
            "AI_IMPORT_ENABLED=1\n"
            "AI_PAYLOAD_S3_ENDPOINT=http://localhost:3900\n"
            f"AI_PAYLOAD_S3_ACCESS_KEY={self.access_key}\n"
            f"AI_PAYLOAD_S3_SECRET_KEY={self.secret_key}\n"
            "AI_PAYLOAD_S3_BUCKET=ai-import-payloads\n"
            "DATABASE_URL=postgres://postgres:postgres@localhost:5432/breakdown\n"
            "SIERRADB_URL=redis://127.0.0.1:9090/?protocol=resp3\n"
            "# Dev Vault (issue #468) — merged from task dev:enable-dev-vault.\n"
            f"VAULT_ADDR={self._modify_env_value(vault_env_path, 'VAULT_ADDR')}\n"
            f"VAULT_APP_TOKEN_FILE={self._modify_env_value(vault_env_path, 'VAULT_APP_TOKEN_FILE')}\n"
            "# Photo storage (Garage / S3, ADR-019) — same single-node dev Garage and key\n"
            "# as the AI payloads; the costume-photos bucket is provisioned above. The SSE-C\n"
            "# key for photo bytes comes from Vault transit/keys/photo-sse-c (issue #468).\n"
            "S3_ENDPOINT=http://localhost:3900\n"
            f"S3_ACCESS_KEY={self.access_key}\n"
            f"S3_SECRET_KEY={self.secret_key}\n"
            "S3_BUCKET=costume-photos\n"
        )
        try:
            fd = os.open(env_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(content)
            os.chmod(env_path, 0o600)
        except OSError as exc:
            print(f"enable-dev-ai-import: cannot write {ENV_FILE}: {exc}", file=sys.stderr)
            return 1
        return 0

    def _run_api(self) -> int:
        env_path = self.backend_dir / ENV_FILE
        for name in (".env.local", ENV_FILE):
            candidate = self.backend_dir / name
            if candidate.is_file():
                values = parse_env_file(candidate, allow_export=True)
                apply_env_values(self.env, values, override=True)
        if not self.env.get("DEV_AUTH_SUB"):
            print(
                "DEV_AUTH_SUB is required for the host-run dev API (set it in "
                ".env.local or the environment)",
                file=sys.stderr,
            )
            return 1
        api_url = self.env.get("API_URL") or "http://127.0.0.1:3000"

        print("==> Starting the API (AI import + Vault enabled, dev auth)")
        print(
            "==> Starting the API in the background, then bootstrapping the dev "
            "credential role"
        )
        try:
            api_proc = subprocess.Popen(
                ["cargo", "run", "--bin", "api"],
                cwd=str(self.backend_dir),
                env=self.env,
                stdin=subprocess.DEVNULL,
            )
        except (FileNotFoundError, OSError) as exc:
            print(f"ERROR: could not start API: {exc}", file=sys.stderr)
            return 1
        try:
            up = False
            for _ in range(180):
                status, _ = self._run(
                    [
                        "curl",
                        "-fsS",
                        f"{api_url}/swagger-ui/api-docs/openapi.json",
                        "-o",
                        "/dev/null",
                    ],
                    stdout_devnull=True,
                    stderr_devnull=True,
                    env=self.env,
                )
                if status == 0:
                    up = True
                    break
                if api_proc.poll() is not None:
                    print(
                        "ERROR: the API process exited before becoming ready",
                        file=sys.stderr,
                    )
                    return 1
                self._sleep(1)
            if not up:
                print(
                    f"ERROR: API did not become ready on {api_url} within 180s",
                    file=sys.stderr,
                )
                return 1

            print(
                "==> Bootstrapping the dev credential role (block → "
                "CostumeAssistant)"
            )
            scripts_dir = str(Path(__file__).resolve().parents[1])
            bootstrap_env = dict(self.env)
            bootstrap_env["DEV_AUTH_SUB"] = self.env["DEV_AUTH_SUB"]
            bootstrap_env["API_URL"] = api_url
            existing = bootstrap_env.get("PYTHONPATH", "")
            bootstrap_env["PYTHONPATH"] = scripts_dir + (
                os.pathsep + existing if existing else ""
            )
            status, _ = self._run(
                [
                    sys.executable,
                    "-m",
                    "devtool",
                    "bootstrap-dev-credential-role",
                ],
                env=bootstrap_env,
            )
            if status != 0:
                print(
                    "ERROR: credential-role bootstrap failed — the AUTHZ-GATED "
                    "AI-import/settings endpoints stay unavailable.",
                    file=sys.stderr,
                )
                print(
                    "       Re-run task dev:bootstrap-dev-credential-role "
                    "against the running API, or restart with --run.",
                    file=sys.stderr,
                )
                return 1

            while True:
                try:
                    code = api_proc.wait()
                    break
                except KeyboardInterrupt:
                    pass
            if code not in (0, 130):
                return code
            return 0
        finally:
            if api_proc.poll() is None:
                try:
                    api_proc.terminate()
                except OSError:
                    pass

    def _command(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            print("Usage: devtool enable-dev-ai-import [--run]")
            print(
                "Boot/provision Garage + Vault and write .env.dev-ai.local; "
                "--run starts the API and bootstraps the credential role."
            )
            return 0

        if self._env_token_creation() != 0:
            return 1
        status = self._bootstrap_vault()
        if status != 0:
            return status
        self._wait_healthy()
        status = self._ensure_layout()
        if status != 0:
            return status
        status = self._provision()
        if status != 0:
            return status
        status = self._verify_hosts()
        if status != 0:
            return status
        status = self._write_env_file(self.backend_dir / ".env.dev-vault.local")
        if status != 0:
            return status

        env_path = self.backend_dir / ENV_FILE
        try:
            lines = env_path.read_text(encoding="utf-8").splitlines()
        except OSError:
            lines = []
        configured = any(
            line.startswith("VAULT_APP_TOKEN_FILE=") for line in lines
        )
        if configured:
            vault_addr = ""
            for line in lines:
                if line.startswith("VAULT_ADDR="):
                    vault_addr = line.split("=", 1)[1]
                    break
            vault_status = f"Vault: {vault_addr}"
        else:
            vault_status = "Vault: NOT configured"

        print("")
        print(
            "AI import is enabled for the host-run dev API "
            f"({vault_status})."
        )
        print(
            "Photo upload (costume-photos bucket) uses the same dev Garage "
            "(S3_*)."
        )
        print("")
        print("Start the API with:")
        print(f"  set -a; . ./{ENV_FILE}; set +a; cargo run --bin api")
        print(
            "(or re-run this script with --run to start the API and bootstrap "
            "the"
        )
        print(" dev credential role for DEV_AUTH_SUB automatically)")

        if args and args[0] == "--run":
            return self._run_api()
        return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    return EnableDevAiImportRunner(repo_root)._command(args)
