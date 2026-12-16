# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool bootstrap-dev-credential-role`` — dev user credential role.

Python replacement for ``backend/scripts/bootstrap-dev-credential-role.sh``
(issue #468): POST a fresh project → season → block sequence against a running
dev-auth API so BootstrapOwner grants the dev user CostumeAssistant, then wait
for the credential-gated endpoint to answer 200.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import time
from typing import Sequence


class BootstrapCredentialRoleRunner:
    def __init__(self) -> None:
        self.env = dict(os.environ)
        self.api_url = self.env.get("API_URL") or "http://127.0.0.1:3000"
        self.dev_auth_sub = self.env.get("DEV_AUTH_SUB", "")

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

    @staticmethod
    def _uuidv7() -> str:
        ms = int(time.time() * 1000)
        ms_hex = f"{ms:012x}"
        rand = os.urandom(10).hex()
        r0 = rand[0:3]
        rv = rand[3:4]
        if rv not in ("8", "9", "a", "b"):
            rv = "8"
        rb = rand[4:19]
        return (
            f"{ms_hex[0:8]}-{ms_hex[8:12]}-7{r0}-"
            f"{rv}{rb[0:3]}-{rb[3:15]}"
        )

    @staticmethod
    def _json_id(text: str) -> str:
        match = re.search(r'"id"\s*:\s*"([^"]*)"', text)
        return match.group(1) if match else ""

    def _curl(
        self,
        args: Sequence[str],
        *,
        capture_stdout: bool = True,
    ) -> tuple[int, str]:
        try:
            result = subprocess.run(
                ["curl", *args],
                env=self.env,
                stdout=subprocess.PIPE if capture_stdout else None,
                stderr=None,
                check=False,
            )
        except FileNotFoundError:
            return 127, ""
        except OSError:
            return 126, ""
        out = (result.stdout or b"").decode("utf-8", errors="replace")
        return int(result.returncode), out.rstrip("\n")

    def _status(self, url: str) -> tuple[int, str]:
        rc, out = self._curl(
            ["-s", "-o", "/dev/null", "-w", "%{http_code}", url]
        )
        if rc != 0:
            return rc, out.strip()
        return 0, out.strip()

    def _run(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            print("Usage: devtool bootstrap-dev-credential-role")
            print(
                "Bootstrap an active credential role for DEV_AUTH_SUB via "
                "project → season → block."
            )
            return 0
        if not self.dev_auth_sub:
            print(
                "DEV_AUTH_SUB is required (the dev-auth dummy user sub; set on "
                "the API boot + here)",
                file=sys.stderr,
            )
            return 1

        print(
            f"==> Checking whether {self.dev_auth_sub} already holds an active "
            "credential role"
        )
        rc, code = self._status(f"{self.api_url}/v1/ai-import/config?limit=1")
        if rc != 0:
            return rc
        if code == "200":
            print("    credential role already active — nothing to do")
            return 0
        if code != "403":
            print(
                f"ERROR: unexpected status {code} from GET "
                f"{self.api_url}/v1/ai-import/config",
                file=sys.stderr,
            )
            print(
                "       (expected 403 = no credential role, or 200 = already "
                "present).",
                file=sys.stderr,
            )
            print(
                "       Is the API up and running in dev auth mode (DEV_AUTH_SUB)? "
                "See local-dev-runtime docs.",
                file=sys.stderr,
            )
            return 1

        project_id = self._uuidv7()
        print(
            f"==> Creating season (project {project_id}) and block to bootstrap "
            "membership"
        )
        rc, season_json = self._curl(
            [
                "-fsS",
                "-X",
                "POST",
                f"{self.api_url}/v1/seasons",
                "-H",
                "Content-Type: application/json",
                "-d",
                '{"project_id":"' + project_id + '","number":1,'
                '"title":"Dev AI import"}',
            ]
        )
        if rc != 0:
            return rc
        season_id = self._json_id(season_json)
        if not season_id:
            print(
                "ERROR: could not parse season id from: "
                + season_json[:200],
                file=sys.stderr,
            )
            return 1

        rc, block_json = self._curl(
            [
                "-fsS",
                "-X",
                "POST",
                f"{self.api_url}/v1/blocks",
                "-H",
                "Content-Type: application/json",
                "-d",
                '{"season_id":"' + season_id + '","project_id":"'
                + project_id + '","number":1}',
            ]
        )
        if rc != 0:
            return rc
        block_id = self._json_id(block_json)
        if not block_id:
            print(
                "ERROR: could not parse block id from: " + block_json[:200],
                file=sys.stderr,
            )
            return 1
        print(f"    season={season_id} block={block_id}")

        print(
            "==> Waiting for the membership projector "
            "(OwnerBootstrapped → CostumeAssistant)"
        )
        ok = False
        last_code = ""
        for _ in range(30):
            rc, last_code = self._status(
                f"{self.api_url}/v1/ai-import/config?limit=1"
            )
            if rc != 0:
                return rc
            if last_code == "200":
                ok = True
                break
            self._sleep(1)
        if not ok:
            print(
                "ERROR: credential role not active after creating the block "
                f"(last status {last_code}).",
                file=sys.stderr,
            )
            print(
                "       Check the API log for a failed BootstrapOwner / "
                "projector error.",
                file=sys.stderr,
            )
            return 1

        print("")
        print(
            "Credential role active for "
            f"{self.dev_auth_sub} (CostumeAssistant via BootstrapOwner)."
        )
        print(
            "The AI-import config + settings credential endpoints are now "
            "reachable:"
        )
        print(f"  curl {self.api_url}/v1/ai-import/config?limit=1")
        return 0

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: object = None) -> int:
    return BootstrapCredentialRoleRunner().run(args)
