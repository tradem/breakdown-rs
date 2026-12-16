# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool garage-config`` — render the Garage TOML config (ADR-019/#156)."""

from __future__ import annotations

import hashlib
import os
import stat
import sys
from pathlib import Path
from typing import Sequence


def render_config(env: dict[str, str]) -> str:
    rpc_secret = env.get("GARAGE_RPC_SECRET", "")
    if not rpc_secret:
        rpc_secret = hashlib.sha256(b"breakdown-dev-only-rpc-secret").hexdigest()
    admin_token = env.get("GARAGE_ADMIN_TOKEN", "")
    metrics_token = env.get("GARAGE_METRICS_TOKEN", "")
    return (
        'metadata_dir = "/var/lib/garage/meta"\n'
        'data_dir = "/var/lib/garage/data"\n'
        'db_engine = "lmdb"\n'
        "block_size = 1048576\n"
        "replication_factor = 1\n"
        'rpc_bind_addr = "0.0.0.0:3901"\n'
        'rpc_public_addr = "garage:3901"\n'
        f'rpc_secret = "{rpc_secret}"\n'
        "[s3_api]\n"
        's3_region = "garage"\n'
        'api_bind_addr = "0.0.0.0:3900"\n'
        'root_domain = ".s3.garage.localhost"\n'
        "[admin]\n"
        'api_bind_addr = "0.0.0.0:3902"\n'
        f'admin_token = "{admin_token}"\n'
        f'metrics_token = "{metrics_token}"\n'
    )


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool garage-config [--output PATH]")
        return 0
    output = os.environ.get("GARAGE_CONFIG_PATH", "/config/config.toml")
    i = 0
    while i < len(args):
        arg = args[i]
        if arg in ("--output", "--out"):
            if i + 1 >= len(args):
                print(f"garage-config: {arg} needs a path", file=sys.stderr)
                return 2
            output = args[i + 1]
            i += 2
        elif arg.startswith("--output=") or arg.startswith("--out="):
            output = arg.split("=", 1)[1]
            i += 1
        else:
            print(f"garage-config: unknown argument: {arg}", file=sys.stderr)
            return 2
    path = Path(output)
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        content = render_config(dict(os.environ))
        path.write_text(content, encoding="utf-8")
        os.chmod(path, stat.S_IRUSR | stat.S_IWUSR | stat.S_IRGRP | stat.S_IROTH)
    except OSError as exc:
        print(f"garage-config: cannot write {path}: {exc}", file=sys.stderr)
        return 1
    if "admin_token" not in content:
        print("garage-config: rendered config is missing admin_token", file=sys.stderr)
        return 1
    return 0
