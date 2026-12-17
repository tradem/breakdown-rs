# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: glm-5.3-flash-flex (neuralwatt)

"""``devtool vault-bootstrap`` — host-side wrapper for the canonical script.

The single Vault bootstrap implementation is ``backend/scripts/vault-bootstrap.sh``:
both Compose one-shots (prod + dev overlay) run it as their entrypoint, and
this command runs the same file on the host — e.g. against the dev overlay's
``.vault-dev/`` state via ``VAULT_BOOTSTRAP_ROOT``. There is deliberately no
second implementation to keep in sync.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path
from typing import Sequence

def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print(
            "Usage: devtool vault-bootstrap\n"
            "\n"
            "Runs backend/scripts/vault-bootstrap.sh — the same script the\n"
            "Compose one-shots execute as their entrypoint. Key env vars:\n"
            "VAULT_ADDR, VAULT_CACERT, VAULT_BOOTSTRAP_TOKEN_FILE and\n"
            "VAULT_BOOTSTRAP_ROOT (container default: /vault; point it at the\n"
            "dev overlay's .vault-dev/ for a host-side repair)."
        )
        return 0
    script = repo_root / "backend" / "scripts" / "vault-bootstrap.sh"
    if not script.is_file():
        print(f"vault-bootstrap: script not found: {script}", file=sys.stderr)
        return 1
    try:
        result = subprocess.run(["sh", str(script), *args], check=False)
    except (FileNotFoundError, OSError) as exc:
        print(f"vault-bootstrap: cannot run {script}: {exc}", file=sys.stderr)
        return 1
    return int(result.returncode)
