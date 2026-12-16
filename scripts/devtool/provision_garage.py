# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool provision-garage`` — provision Garage S3 buckets/keys.

Python replacement for ``backend/scripts/provision-garage.sh``. Waits for
Garage health, configures a single-node layout, creates/read the
``breakdown-api`` key, creates the ``costume-photos`` and
``ai-import-payloads`` buckets with read/write/owner access, and prints the
non-secret settings.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import time
from typing import Sequence


class ProvisionGarageRunner:
    def __init__(self) -> None:
        self.env = dict(os.environ)
        self.endpoint = self.env.get("GARAGE_ENDPOINT") or "http://garage:3900"
        self.admin_token = self.env.get("GARAGE_ADMIN_TOKEN", "")
        self.bucket = self.env.get("GARAGE_BUCKET") or "costume-photos"

    def _garage(self, args: Sequence[str]) -> tuple[int, str]:
        try:
            result = subprocess.run(
                [
                    "garage",
                    "-h",
                    self.endpoint,
                    "-t",
                    self.admin_token,
                    *args,
                ],
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                check=False,
            )
        except FileNotFoundError:
            return 127, ""
        except OSError:
            return 126, ""
        return int(result.returncode), (result.stdout or b"").decode(
            "utf-8", errors="replace"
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

    def _garage_stream(
        self, args: Sequence[str], *, suppress_stderr: bool = False
    ) -> int:
        try:
            result = subprocess.run(
                [
                    "garage",
                    "-h",
                    self.endpoint,
                    "-t",
                    self.admin_token,
                    *args,
                ],
                env=self.env,
                stdout=None,
                stderr=subprocess.DEVNULL if suppress_stderr else None,
                check=False,
            )
        except FileNotFoundError:
            return 127
        except OSError:
            return 126
        return int(result.returncode)

    @staticmethod
    def _hostname() -> str:
        try:
            result = subprocess.run(
                ["hostname"],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                check=False,
            )
        except (FileNotFoundError, OSError):
            return ""
        return result.stdout.strip() if result.returncode == 0 else ""

    @staticmethod
    def _field(text: str, label: str) -> str:
        match = re.search(re.escape(label) + r":\s+(\S+)", text)
        return match.group(1) if match else ""

    def run(self, args: Sequence[str]) -> int:
        if not self.admin_token:
            print(
                "GARAGE_ADMIN_TOKEN: GARAGE_ADMIN_TOKEN is required",
                file=sys.stderr,
            )
            return 1

        print("Waiting for Garage to be ready...")
        while True:
            status, _ = self._garage(["status"])
            if status == 0:
                break
            print("  ... still waiting for Garage")
            self._sleep(2)
        print("Garage is ready.")

        print("Configuring Garage layout...")
        self._garage_stream(
            ["layout", "assign", "-z", "dc1", "-c", "1G", self._hostname()],
            suppress_stderr=True,
        )
        self._garage_stream(["layout", "show"], suppress_stderr=True)
        self._garage_stream(
            ["layout", "apply", "--version", "1"], suppress_stderr=True
        )
        print("Layout configured.")

        print("Creating access key...")
        _, key_output = self._garage(["key", "new", "--name", "breakdown-api"])
        print(key_output.rstrip("\n"))
        access_key = self._field(key_output, "Key ID")
        secret_key = self._field(key_output, "Secret key")
        if not access_key or not secret_key:
            print("Warning: Could not parse new key output. Trying existing key...")
            _, key_output = self._garage(["key", "info", "breakdown-api"])
            access_key = self._field(key_output, "Key ID")
            secret_key = self._field(key_output, "Secret key")

        print(f"Creating bucket '{self.bucket}'...")
        self._garage_stream(["bucket", "create", self.bucket], suppress_stderr=True)
        print("Allowing key to access bucket...")
        self._garage_stream(
            [
                "bucket",
                "allow",
                "--read",
                "--write",
                "--owner",
                self.bucket,
                "--key",
                access_key,
            ],
            suppress_stderr=True,
        )

        print("Creating AI payload storage bucket...")
        payload_bucket = "ai-import-payloads"
        self._garage_stream(
            ["bucket", "create", payload_bucket], suppress_stderr=True
        )
        print("Allowing key to access AI payload bucket...")
        self._garage_stream(
            [
                "bucket",
                "allow",
                "--read",
                "--write",
                "--owner",
                payload_bucket,
                "--key",
                access_key,
            ],
            suppress_stderr=True,
        )

        print("")
        print("==============================================")
        print("Garage provisioning complete.")
        print("")
        print("Non-secret settings:")
        print(f"  export S3_ENDPOINT={self.endpoint}")
        print(f"  export S3_ACCESS_KEY={access_key}")
        print(f"  export S3_BUCKET={self.bucket}")
        print(f"  export AI_PAYLOAD_S3_ENDPOINT={self.endpoint}")
        print(f"  export AI_PAYLOAD_S3_ACCESS_KEY={access_key}")
        print(f"  export AI_PAYLOAD_S3_BUCKET={payload_bucket}")
        print("")
        print("Secret keys (set manually, never echo in CI):")
        print("  export S3_SECRET_KEY=<from key info above>")
        print("  export AI_PAYLOAD_S3_SECRET_KEY=<same key>")
        print("==============================================")
        return 0


def run(args: Sequence[str], repo_root: object = None) -> int:
    return ProvisionGarageRunner().run(args)
