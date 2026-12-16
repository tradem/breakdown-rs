# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool vault-bootstrap`` — idempotent Vault first-boot/repair bootstrap."""

from __future__ import annotations

import json
import os
import re
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Sequence

POLICY = """\
path "transit/keys/settings-*" {
  capabilities = ["create", "read", "update", "delete"]
}
path "transit/datakey/plaintext/settings-*" {
  capabilities = ["update"]
}
path "transit/encrypt/settings-*" {
  capabilities = ["update"]
}
path "transit/decrypt/settings-*" {
  capabilities = ["update"]
}
path "transit/rewrap/settings-*" {
  capabilities = ["update"]
}
path "transit/keys/settings-*/config" {
  capabilities = ["update"]
}
path "kv/data/settings-secrets/*" {
  capabilities = ["create", "read", "update", "delete"]
}
path "kv/metadata/settings-secrets/*" {
  capabilities = ["read", "delete"]
}
path "transit/keys/photo-sse-c" {
  # `update` alongside `create` is required by the Transit key-creation
  # endpoint: the app's `ensure_key` POST creates the bucket key on first use.
  capabilities = ["create", "read", "update"]
}
path "transit/datakey/plaintext/photo-sse-c" {
  capabilities = ["update"]
}
path "transit/decrypt/photo-sse-c" {
  capabilities = ["update"]
}
path "kv/data/photo-sse-c" {
  capabilities = ["create", "read", "update"]
}
path "kv/data/photo-sse-c-rotation/*" {
  capabilities = ["create", "read", "update"]
}
# Rotation metadata deletion is intentionally excluded from the app token.
# An operator creates a short-lived, per-rotation cleanup token for the exact
# candidate and rollback metadata paths after the rollback window.
"""


def _parse_json(text: str) -> dict:
    try:
        value = json.loads(text)
        return value if isinstance(value, dict) else {}
    except (ValueError, TypeError):
        # Fall back to simple quoted-key extraction for mocked one-line output.
        out: dict[str, str] = {}
        for key in ("nonce", "otp", "encoded_root_token", "root_token", "accessor"):
            match = re.search(rf'"{key}"\s*:\s*"([^"]*)"', text)
            if match:
                out[key] = match.group(1)
        if "unseal_keys_b64" in text:
            match = re.search(
                r'"unseal_keys_b64"\s*:\s*\[\s*"([^"]*)"', text
            )
            if match:
                out["unseal_keys_b64"] = [match.group(1)]
        return out


class VaultBootstrap:
    def __init__(self, repo_root: Path | None = None) -> None:
        self.repo_root = repo_root
        self.env = dict(os.environ)
        self.root = Path(self.env.get("VAULT_BOOTSTRAP_ROOT", "/vault"))
        self.bootstrap_dir = self.root / "unseal" / "bootstrap"
        self.unseal_file = self.bootstrap_dir / "unseal.key"
        self.token_file = self.root / "app-token" / "app.token"
        self.accessor_dir = self.bootstrap_dir / ".generated-root-accessors"
        self.wget_ca_prepared = False
        self.admin_token_generated = False
        self.generate_root_pending = False
        self.root_token = ""
        self.accessor = ""
        self.initialized_now = False
        self.bootstrap_token = ""
        self._finished = False

    def _sleep(self, seconds: float) -> None:
        try:
            subprocess.run(
                ["sleep", str(seconds)],
                env=os.environ,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except OSError:
            time.sleep(seconds)

    def _cmd(
        self,
        argv: Sequence[str],
        *,
        input_text: str | None = None,
        capture: bool = False,
        stdout_devnull: bool = False,
        stderr_devnull: bool = False,
        env: dict[str, str] | None = None,
    ) -> tuple[int, str]:
        try:
            result = subprocess.run(
                [str(a) for a in argv],
                input=input_text,
                text=True,
                env=env if env is not None else self.env,
                stdout=(
                    subprocess.PIPE
                    if capture
                    else (subprocess.DEVNULL if stdout_devnull else None)
                ),
                stderr=subprocess.DEVNULL if stderr_devnull else None,
                check=False,
            )
        except (FileNotFoundError, OSError):
            return 127, ""
        return int(result.returncode), (result.stdout or "") if capture else ""

    def _vault(
        self,
        args: Sequence[str],
        *,
        env: dict[str, str] | None = None,
        input_text: str | None = None,
        capture: bool = False,
        stdout_devnull: bool = False,
        stderr_devnull: bool = False,
    ) -> tuple[int, str]:
        return self._cmd(
            ["vault", *args],
            env=env if env is not None else self.env,
            input_text=input_text,
            capture=capture,
            stdout_devnull=stdout_devnull,
            stderr_devnull=stderr_devnull,
        )

    def _root_env(self) -> dict[str, str]:
        env = dict(self.env)
        env["VAULT_TOKEN"] = self.root_token
        return env

    def _chown(self, path: Path) -> None:
        try:
            os.chown(path, 1000, 1000)
        except OSError:
            # Local non-root parity runs cannot chown; container runs can.
            pass

    def prepare_wget_ca(self) -> None:
        if self.wget_ca_prepared:
            return
        cacert = self.env.get("VAULT_CACERT", "")
        bundle = Path("/etc/ssl/certs/ca-certificates.crt")
        if cacert and bundle.is_file():
            try:
                with bundle.open("ab") as out, Path(cacert).open("rb") as src:
                    out.write(src.read())
            except OSError:
                pass
        self.wget_ca_prepared = True

    def drop_admin_accessor(self) -> None:
        if not self.accessor:
            return
        try:
            (self.accessor_dir / self.accessor).unlink()
        except OSError:
            pass

    def revoke_generated_admin_token(self) -> None:
        if not self.admin_token_generated:
            return
        self.admin_token_generated = False
        if not self.root_token:
            return
        status, _ = self._vault(
            ["token", "revoke", "-self"],
            env=self._root_env(),
            stdout_devnull=True,
            stderr_devnull=True,
        )
        if status == 0:
            self.drop_admin_accessor()
        else:
            print(
                "Vault bootstrap warning: could not revoke the minted "
                "administrative token; revoke it manually",
                file=sys.stderr,
            )

    def cancel_generate_root(self) -> bool:
        if not self.generate_root_pending:
            return True
        for _ in range(3):
            status, _ = self._vault(
                ["operator", "generate-root", "-cancel"],
                stdout_devnull=True,
                stderr_devnull=True,
            )
            if status == 0:
                self.generate_root_pending = False
                return True
            self._sleep(1)
        return False

    def cancel_pending_generate_root(self) -> None:
        if not self.cancel_generate_root():
            print(
                "Vault bootstrap warning: could not cancel the in-flight "
                "generate-root attempt; clear it with 'vault operator "
                "generate-root -cancel'",
                file=sys.stderr,
            )

    def _cleanup(self) -> None:
        if self._finished:
            return
        self._finished = True
        self.cancel_pending_generate_root()
        self.revoke_generated_admin_token()

    def _record_admin_accessor(self) -> None:
        if not self.admin_token_generated:
            return
        _, out = self._vault(
            ["token", "lookup", "-format=json"],
            env=self._root_env(),
            capture=True,
            stderr_devnull=True,
        )
        data = _parse_json(out)
        accessor = data.get("accessor", "")
        if not accessor or not re.fullmatch(r"[A-Za-z0-9._-]+", accessor):
            return
        self.accessor = accessor
        try:
            self.accessor_dir.mkdir(parents=True, exist_ok=True)
            record = self.accessor_dir / accessor
            fd = os.open(record, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(accessor + "\n")
        except OSError:
            return

    def _has_pending_admin_accessor(self) -> bool:
        if not self.accessor_dir.is_dir():
            return False
        return any(p.is_file() for p in self.accessor_dir.iterdir())

    def _revoke_stale_admin_token(self) -> None:
        if not self.accessor_dir.is_dir():
            return
        for record in sorted(self.accessor_dir.iterdir()):
            if not record.is_file():
                continue
            try:
                stale_accessor = record.read_text(encoding="utf-8").strip()
            except OSError:
                continue
            if not stale_accessor or stale_accessor == self.accessor:
                continue
            status, _ = self._vault(
                ["token", "revoke", f"-accessor={stale_accessor}"],
                env=self._root_env(),
                stdout_devnull=True,
                stderr_devnull=True,
            )
            if status == 0:
                try:
                    record.unlink()
                except OSError:
                    pass

    def _generate_root_token(self) -> bool:
        try:
            if self.unseal_file.stat().st_size <= 0:
                return False
        except OSError:
            return False
        status, init_json = self._vault(
            ["operator", "generate-root", "-init", "-format=json"],
            capture=True,
        )
        if status != 0:
            return False
        self.generate_root_pending = True
        data = _parse_json(init_json)
        nonce = data.get("nonce", "")
        otp = data.get("otp", "")
        if not nonce or not otp:
            self.cancel_generate_root()
            return False
        self.prepare_wget_ca()
        pid = os.getpid()
        payload = self.bootstrap_dir / f".generate-root-request.{pid}"
        response = self.bootstrap_dir / f".generate-root-response.{pid}"
        try:
            unseal_key = self.unseal_file.read_text(encoding="utf-8").strip()
            fd = os.open(payload, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(json.dumps({"key": unseal_key, "nonce": nonce}) + "\n")
        except OSError:
            self.cancel_generate_root()
            return False
        status, _ = self._cmd(
            [
                "wget",
                "--quiet",
                "--header=Content-Type: application/json",
                f"--post-file={payload}",
                "-O",
                str(response),
                self.env.get("VAULT_ADDR", "https://vault:8200")
                + "/v1/sys/generate-root/update",
            ]
        )
        if status != 0:
            for path in (payload, response):
                try:
                    path.unlink()
                except OSError:
                    pass
            self.cancel_generate_root()
            return False
        try:
            payload.unlink()
        except OSError:
            pass
        try:
            response_text = response.read_text(encoding="utf-8")
        except OSError:
            response_text = ""
        try:
            response.unlink()
        except OSError:
            pass
        rdata = _parse_json(response_text)
        encoded = rdata.get("encoded_root_token", "")
        if not encoded:
            print(
                "Vault bootstrap warning: generate-root completed without a "
                "decodable token; a root token may be live",
                file=sys.stderr,
            )
            self.cancel_generate_root()
            return False
        status, decoded = self._vault(
            [
                "operator",
                "generate-root",
                f"-decode={encoded}",
                f"-otp={otp}",
            ],
            capture=True,
        )
        if status != 0:
            self.root_token = ""
            self.cancel_generate_root()
            return False
        self.root_token = decoded.strip()
        if not self.root_token:
            self.root_token = ""
            self.cancel_generate_root()
            return False
        self.generate_root_pending = False
        self.admin_token_generated = True
        return True

    def _resolve_admin_token(self) -> bool:
        self.admin_token_generated = False
        if self.root_token:
            status, _ = self._vault(
                ["token", "lookup"],
                env=self._root_env(),
                stdout_devnull=True,
                stderr_devnull=True,
            )
            if status == 0:
                return True
        self.root_token = ""
        return self._generate_root_token()

    def _setup_paths(self, token_file_env: str) -> int:
        self.bootstrap_dir.mkdir(parents=True, exist_ok=True)
        self.token_file.parent.mkdir(parents=True, exist_ok=True)
        try:
            os.chmod(self.bootstrap_dir, 0o700)
            self._chown(self.bootstrap_dir)
            self._chown(self.token_file.parent)
            os.chmod(self.token_file.parent, 0o700)
            if self.unseal_file.is_file():
                self._chown(self.unseal_file)
        except OSError:
            pass
        return 0

    def execute(self) -> int:
        old_handlers: dict[int, object] = {}

        def _signal_handler(code: int):
            def handler(_signum, _frame):
                raise SystemExit(code)

            return handler

        for sig, code in ((signal.SIGINT, 130), (signal.SIGTERM, 143), (signal.SIGHUP, 129)):
            try:
                old_handlers[sig] = signal.getsignal(sig)
                signal.signal(sig, _signal_handler(code))
            except (ValueError, OSError):
                pass
        try:
            return self._execute()
        except SystemExit as exc:
            return int(exc.code or 0)
        finally:
            self._cleanup()
            for sig, old in old_handlers.items():
                try:
                    signal.signal(sig, old)
                except (ValueError, OSError, TypeError):
                    pass

    def _execute(self) -> int:
        self.env.setdefault("VAULT_ADDR", "https://vault:8200")
        if not self.env.get("VAULT_CACERT") and Path("/tls/root_ca.crt").is_file():
            self.env["VAULT_CACERT"] = "/tls/root_ca.crt"
        elif not self.env.get("VAULT_CACERT"):
            self.env.pop("VAULT_CACERT", None)
        token_file_env = self.env.get(
            "VAULT_BOOTSTRAP_TOKEN_FILE", "/run/secrets/vault_bootstrap_token"
        )
        try:
            token_text = Path(token_file_env).read_text(encoding="utf-8")
        except OSError:
            print(
                "Vault bootstrap failed: bootstrap secret file is not readable",
                file=sys.stderr,
            )
            return 1
        self.bootstrap_token = token_text
        if not self.bootstrap_token:
            print("VAULT_BOOTSTRAP_TOKEN is required", file=sys.stderr)
            return 1
        self._setup_paths(token_file_env)

        status = 255
        for _ in range(60):
            status, _ = self._vault(
                ["status"],
                stdout_devnull=True,
                stderr_devnull=True,
            )
            if status in (0, 1, 2):
                break
            self._sleep(2)
        self.initialized_now = False
        self.root_token = self.bootstrap_token
        if status == 2:
            _, report = self._vault(["status"], capture=True, stderr_devnull=True)
            if any(
                re.match(r"^Initialized\s*false", line) for line in report.splitlines()
            ):
                status_init, init_json = self._vault(
                    [
                        "operator",
                        "init",
                        "-key-shares=1",
                        "-key-threshold=1",
                        "-format=json",
                    ],
                    capture=True,
                )
                if status_init != 0:
                    return status_init or 1
                data = _parse_json(init_json)
                keys = data.get("unseal_keys_b64", [])
                unseal_key = keys[0] if isinstance(keys, list) and keys else ""
                generated_root = data.get("root_token", "")
                if not unseal_key or not generated_root:
                    print(
                        "Vault bootstrap failed: init returned incomplete key "
                        "material",
                        file=sys.stderr,
                    )
                    return 1
                fd = os.open(
                    self.unseal_file,
                    os.O_WRONLY | os.O_CREAT | os.O_TRUNC,
                    0o600,
                )
                with os.fdopen(fd, "w", encoding="utf-8") as handle:
                    handle.write(unseal_key + "\n")
                self._chown(self.unseal_file)
                self.root_token = generated_root
                self.initialized_now = True

        status_now, _ = self._vault(
            ["status"], stdout_devnull=True, stderr_devnull=True
        )
        if status_now != 0:
            try:
                if self.unseal_file.stat().st_size <= 0:
                    raise OSError
                unseal_key = self.unseal_file.read_text(encoding="utf-8").strip()
            except OSError:
                print(
                    "Vault bootstrap failed: sealed Vault has no persisted "
                    "unseal key",
                    file=sys.stderr,
                )
                return 1
            self.prepare_wget_ca()
            unseal_payload = self.bootstrap_dir / f".unseal-request.{os.getpid()}"
            try:
                fd = os.open(
                    unseal_payload,
                    os.O_WRONLY | os.O_CREAT | os.O_TRUNC,
                    0o600,
                )
                with os.fdopen(fd, "w", encoding="utf-8") as handle:
                    handle.write(json.dumps({"key": unseal_key}) + "\n")
            except OSError:
                return 1
            status_wget, _ = self._cmd(
                [
                    "wget",
                    "--quiet",
                    "--header=Content-Type: application/json",
                    f"--post-file={unseal_payload}",
                    "-O",
                    "/dev/null",
                    self.env["VAULT_ADDR"] + "/v1/sys/unseal",
                ]
            )
            if status_wget != 0:
                try:
                    unseal_payload.unlink()
                except OSError:
                    pass
                print(
                    "Vault bootstrap failed: unseal request failed",
                    file=sys.stderr,
                )
                return 1
            try:
                unseal_payload.unlink()
            except OSError:
                pass

        token_ok = False
        try:
            if self.token_file.is_file() and self.token_file.stat().st_size > 0:
                token_ok = True
        except OSError:
            token_ok = False
        if (
            not self.initialized_now
            and token_ok
            and not self._has_pending_admin_accessor()
        ):
            app_token = self.token_file.read_text(encoding="utf-8").strip()
            env = dict(self.env)
            env["VAULT_TOKEN"] = app_token
            status_lookup, _ = self._vault(
                ["token", "lookup"],
                env=env,
                stdout_devnull=True,
                stderr_devnull=True,
            )
            if status_lookup == 0:
                self._vault(
                    ["token", "renew"],
                    env=env,
                    stdout_devnull=True,
                    stderr_devnull=True,
                )
                print("Vault already bootstrapped; app token renewed")
                return 0

        if not self._resolve_admin_token():
            print(
                "Vault bootstrap failed: no usable administrative token "
                "(bootstrap seed is not a valid token and generate-root failed)",
                file=sys.stderr,
            )
            return 1
        self.env["VAULT_TOKEN"] = self.root_token
        status_lookup, _ = self._vault(
            ["token", "lookup"],
            stdout_devnull=True,
            stderr_devnull=True,
        )
        if status_lookup != 0:
            print(
                "Vault bootstrap failed: no usable administrative token",
                file=sys.stderr,
            )
            return 1
        self._revoke_stale_admin_token()
        self._record_admin_accessor()

        status_secrets, secrets_out = self._vault(["secrets", "list"], capture=True)
        if not any(line.startswith("transit/") for line in secrets_out.splitlines()):
            status_enable, _ = self._vault(
                ["secrets", "enable", "-path=transit", "transit"],
                stdout_devnull=True,
            )
            if status_enable != 0:
                return status_enable
        status_secrets, secrets_out = self._vault(["secrets", "list"], capture=True)
        if not any(line.startswith("kv/") for line in secrets_out.splitlines()):
            status_enable, _ = self._vault(
                ["secrets", "enable", "-path=kv", "-version=2", "kv"],
                stdout_devnull=True,
            )
            if status_enable != 0:
                return status_enable

        status_policy, _ = self._vault(
            ["policy", "write", "breakdown-app", "-"],
            input_text=POLICY,
            stdout_devnull=True,
        )
        if status_policy != 0:
            return status_policy

        status_create, token_json = self._vault(
            [
                "token",
                "create",
                "-orphan",
                "-policy=breakdown-app",
                "-period=24h",
                "-format=json",
            ],
            capture=True,
        )
        if status_create != 0:
            return status_create
        app_token = _parse_json(token_json).get("client_token", "")
        if not app_token:
            print(
                "Vault bootstrap failed: app token was not created",
                file=sys.stderr,
            )
            return 1
        tmp_token = Path(str(self.token_file) + ".tmp")
        fd = os.open(tmp_token, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(app_token + "\n")
        self._chown(tmp_token)
        os.chmod(tmp_token, 0o600)
        os.replace(tmp_token, self.token_file)

        if self.admin_token_generated:
            status_revoke, _ = self._vault(
                ["token", "revoke", "-self"],
                env=self._root_env(),
                stdout_devnull=True,
                stderr_devnull=True,
            )
            if status_revoke != 0:
                print(
                    "Vault bootstrap failed: could not revoke the minted "
                    "administrative token",
                    file=sys.stderr,
                )
                return 1
            self.drop_admin_accessor()
            self.admin_token_generated = False
        else:
            self._vault(
                ["token", "revoke", "-self"],
                env=self._root_env(),
                stdout_devnull=True,
                stderr_devnull=True,
            )
        self.root_token = ""
        print(
            "Vault bootstrap complete (Transit, KV-v2, and app policy ready)"
        )
        return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool vault-bootstrap")
        return 0
    if args:
        print(f"vault-bootstrap: unknown argument: {args[0]}", file=sys.stderr)
        return 2
    return VaultBootstrap(repo_root).execute()
