# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: glm-5.3-flash-flex (neuralwatt)

"""``devtool garage-config`` — host-side wrapper for the canonical script.

The single Garage config renderer is ``backend/scripts/garage-config.sh``:
both Compose one-shots (prod + dev) run it as their entrypoint, and this
command runs the same file on the host. ``--output PATH`` maps to the
script's ``GARAGE_CONFIG_PATH`` (container default: /config/config.toml).
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Sequence

def run(args: Sequence[str], repo_root: Path) -> int:
    usage = "Usage: devtool garage-config [--output PATH]"
    env = dict(os.environ)
    i = 0
    while i < len(args):
        arg = args[i]
        if arg in ("-h", "--help"):
            print(usage)
            return 0
        if arg in ("--output", "--out"):
            if i + 1 >= len(args):
                print(f"garage-config: {arg} needs a path", file=sys.stderr)
                return 2
            env["GARAGE_CONFIG_PATH"] = args[i + 1]
            i += 2
        elif arg.startswith("--output=") or arg.startswith("--out="):
            env["GARAGE_CONFIG_PATH"] = arg.split("=", 1)[1]
            i += 1
        else:
            print(f"garage-config: unknown argument: {arg}", file=sys.stderr)
            return 2
    script = repo_root / "backend" / "scripts" / "garage-config.sh"
    if not script.is_file():
        print(f"garage-config: script not found: {script}", file=sys.stderr)
        return 1
    try:
        result = subprocess.run(["sh", str(script)], env=env, check=False)
    except (FileNotFoundError, OSError) as exc:
        print(f"garage-config: cannot run {script}: {exc}", file=sys.stderr)
        return 1
    return int(result.returncode)
