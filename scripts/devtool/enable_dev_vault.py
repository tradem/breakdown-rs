# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool enable-dev-vault`` — enable the dev Vault overlay (issue #468).

Python replacement for ``backend/scripts/enable-dev-vault.sh``: creates the
git-ignored ``.vault-dev/`` state, optionally boots the overlay and runs the
``vault-bootstrap`` one-shot, re-aligns ownership, verifies host reachability,
and writes ``.env.dev-vault.local`` (chmod 600).
"""

from __future__ import annotations

import base64
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Sequence

VAULT_DIR = ".vault-dev"
APP_TOKEN = VAULT_DIR + "/app-token/app.token"
BOOTSTRAP_TOKEN_FILE = VAULT_DIR + "/bootstrap.token"
ENV_FILE = ".env.dev-vault.local"
COMPOSE = ["docker", "compose", "-f", "docker-compose.dev.vault.yml"]


class EnableDevVaultRunner:
    def __init__(self, repo_root: Path) -> None:
        self.backend_dir = (repo_root / "backend").resolve()
        self.env = dict(os.environ)
        self.finalize = False

    @staticmethod
    def _shell_escape(path: str) -> str:
        safe = re.compile(r"[A-Za-z0-9_./:+-]")
        return "".join(ch if safe.match(ch) else "\\" + ch for ch in path)

    def _run(self, argv: Sequence[str], *, cwd: Path | None = None,
             capture: bool = False) -> tuple[int, str]:
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                cwd=str(cwd or self.backend_dir),
                env=self.env,
                stdout=subprocess.PIPE if capture else None,
                stderr=subprocess.DEVNULL if capture else None,
                text=capture,
                check=False,
            )
        except FileNotFoundError:
            return 127, ""
        except OSError:
            return 126, ""
        return int(result.returncode), (result.stdout or "") if capture else ""

    def _docker(self, args: Sequence[str]) -> int:
        status, _ = self._run([*COMPOSE, *args])
        return status

    def _ensure_bootstrap_token(self) -> None:
        path = self.backend_dir / BOOTSTRAP_TOKEN_FILE
        if not path.is_file() or path.stat().st_size == 0:
            token = base64.b64encode(os.urandom(32)).decode("ascii") + "\n"
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as handle:
                    handle.write(token)
            except OSError:
                pass
        try:
            os.chmod(path, 0o600)
        except OSError:
            print(
                f"WARN: cannot chmod {BOOTSTRAP_TOKEN_FILE} — run 'sudo chown -R "
                f"{os.getuid()}:{os.getgid()} {VAULT_DIR}' if it stays unwritable",
                file=sys.stderr,
            )

    def _ownership(self) -> None:
        vault_dir = self.backend_dir / VAULT_DIR
        if not os.path.isdir(vault_dir):
            return
        uid = os.getuid()
        gid = os.getgid()
        status, _ = self._run(
            ["chown", "-R", f"{uid}:{gid}", VAULT_DIR], capture=True
        )
        if status != 0:
            if self.finalize:
                print(
                    f"WARN: {VAULT_DIR} holds files owned by another user; "
                    "re-run without --finalize to repair ownership",
                    file=sys.stderr,
                )
            else:
                fallback = self._docker(
                    [
                        "run",
                        "--rm",
                        "--no-deps",
                        "-T",
                        "--entrypoint",
                        "sh",
                        "vault-bootstrap",
                        "-c",
                        f"chown -R {uid}:{gid} /vault/unseal /vault/app-token",
                    ]
                )
                if fallback != 0:
                    print(
                        f"WARN: could not re-align ownership of {VAULT_DIR}",
                        file=sys.stderr,
                    )
        foreign = False
        for root, _dirs, names in os.walk(vault_dir):
            for name in names:
                try:
                    if os.stat(os.path.join(root, name)).st_uid != uid:
                        foreign = True
                        break
                except OSError:
                    pass
            if foreign:
                break
        if foreign:
            print(
                f"WARN: {VAULT_DIR} still holds files not owned by uid {uid} "
                "(needs root to reset)",
                file=sys.stderr,
            )

    def _verify(self) -> bool:
        print("==> Verifying host reachability")
        status, out = self._run(
            [
                "curl",
                "-fsS",
                "http://127.0.0.1:8200/v1/sys/health?standbyok=true",
            ],
            capture=True,
        )
        if status != 0 or '"sealed":false' not in out:
            print(
                "ERROR: Vault not initialized/unsealed and reachable on "
                "localhost:8200",
                file=sys.stderr,
            )
            app_token = self.backend_dir / APP_TOKEN
            if not os.access(app_token, os.R_OK):
                print(
                    f"ERROR: app token not readable at {APP_TOKEN}",
                    file=sys.stderr,
                )
            return False
        app_token = self.backend_dir / APP_TOKEN
        if not os.access(app_token, os.R_OK):
            print(
                f"ERROR: Vault app token is not readable at {APP_TOKEN} — run "
                "as the host user",
                file=sys.stderr,
            )
            return False
        print("    Vault reachable and unsealed on localhost:8200; app token ready")
        return True

    def _write_env(self) -> bool:
        print(f"==> Writing {ENV_FILE}")
        token_abs = str(self.backend_dir / APP_TOKEN)
        content = (
            "# Generated by scripts/enable-dev-vault.sh (issue #468). Git-ignored.\n"
            "# Dev Vault (docker-compose.dev.vault.yml) for the host-run dev API.\n"
            "VAULT_ADDR=http://127.0.0.1:8200\n"
            "# Shell-escape the absolute path so sourcing stays valid for checkout "
            "paths\n"
            "# containing whitespace or shell metacharacters.\n"
            f"VAULT_APP_TOKEN_FILE={self._shell_escape(token_abs)}\n"
        )
        env_path = self.backend_dir / ENV_FILE
        try:
            fd = os.open(env_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(content)
            os.chmod(env_path, 0o600)
        except OSError as exc:
            print(f"enable-dev-vault: cannot write {ENV_FILE}: {exc}", file=sys.stderr)
            return False
        self.env["VAULT_ADDR"] = "http://127.0.0.1:8200"
        self.env["VAULT_APP_TOKEN_FILE"] = token_abs
        return True

    def _run_command(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            print("Usage: devtool enable-dev-vault [--finalize]")
            print("Boot/provision the dev Vault overlay and write .env.dev-vault.local.")
            return 0
        if args and args[0] == "--finalize":
            self.finalize = True

        for path in (
            self.backend_dir / VAULT_DIR,
            self.backend_dir / VAULT_DIR / "unseal",
            self.backend_dir / VAULT_DIR / "app-token",
        ):
            try:
                path.mkdir(parents=True, exist_ok=True)
            except OSError:
                return 1
        self._ensure_bootstrap_token()

        if self.finalize:
            print("==> Vault finalize mode (boot/provision done by the caller)")
        else:
            print(
                "==> Booting Vault overlay (HTTP API on 127.0.0.1:8200, "
                "dev-only plaintext)"
            )
            status = self._docker(["up", "-d", "vault"])
            if status != 0:
                return status
            print(
                "==> Running vault-bootstrap (init/unseal/engines/policy/"
                "app-token)"
            )
            status = self._docker(["run", "--rm", "vault-bootstrap"])
            if status != 0:
                return status

        self._ownership()
        if not self._verify():
            return 1
        if not self._write_env():
            return 1

        print("")
        print("Vault is enabled for the host-run dev API.")
        print("")
        print("Load the generated env (or let task dev:enable-dev-ai-import merge it):")
        print(f"  set -a; . ./{ENV_FILE}; set +a; cargo run --bin api")
        print("")
        print(
            "Reset with:  docker compose -f docker-compose.dev.vault.yml down -v "
            "&& rm -rf .vault-dev"
        )
        return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    return EnableDevVaultRunner(repo_root)._run_command(args)
