# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
# Co-authored-by: glm-5.3-flash-flex (neuralwatt)

"""``devtool postgres-init-roles`` — dev Postgres role/schema bootstrap."""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Sequence

def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool postgres-init-roles")
        return 0
    env = dict(os.environ)
    # Single source of SQL: the same file docker-entrypoint-initdb.d mounts
    # (docker-compose.dev.yml). No second copy of the statements to keep in sync.
    sql_path = repo_root / "backend" / "scripts" / "postgres-init-roles.sql"
    try:
        sql = sql_path.read_text(encoding="utf-8")
    except OSError as exc:
        print(f"postgres-init-roles: cannot read {sql_path}: {exc}", file=sys.stderr)
        return 1
    argv = [
        "psql",
        "-v",
        "ON_ERROR_STOP=1",
        "--username",
        env.get("POSTGRES_USER", ""),
        "--dbname",
        env.get("POSTGRES_DB", ""),
    ]
    try:
        result = subprocess.run(
            argv,
            input=sql,
            text=True,
            env=env,
            check=False,
        )
    except (FileNotFoundError, OSError) as exc:
        print(f"postgres-init-roles: cannot run psql: {exc}")
        return 1
    return int(result.returncode)
