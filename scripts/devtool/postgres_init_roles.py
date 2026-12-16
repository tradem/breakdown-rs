# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool postgres-init-roles`` — dev Postgres role/schema bootstrap."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path
from typing import Sequence

SQL = """\
    -- Create roles if they don't exist (idempotent via DO block)
    DO $$
    BEGIN
        IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'breakdown_migrator') THEN
            CREATE ROLE breakdown_migrator WITH LOGIN PASSWORD 'breakdown_migrator';
        END IF;
        IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'breakdown_app') THEN
            CREATE ROLE breakdown_app WITH LOGIN PASSWORD 'breakdown_app';
        END IF;
    END
    $$;

    -- Transfer schema ownership to the migrator role so it can run DDL.
    ALTER SCHEMA public OWNER TO breakdown_migrator;

    -- Grant schema USAGE to the app role (required for any object access).
    GRANT USAGE ON SCHEMA public TO breakdown_app;

    -- Default privileges: any table created by breakdown_migrator in the future
    -- automatically grants DML to breakdown_app. This keeps migrations clean:
    -- no per-table GRANT statements needed.
    ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA public
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO breakdown_app;

    -- Grant DML on all existing tables (the public schema may already have
    -- tables from previous boots with a persisted volume).
    GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO breakdown_app;

    -- Grant USAGE on all sequences (needed for any SERIAL/BIGSERIAL columns).
    GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO breakdown_app;
"""


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool postgres-init-roles")
        return 0
    env = dict(os.environ)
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
            input=SQL,
            text=True,
            env=env,
            check=False,
        )
    except (FileNotFoundError, OSError) as exc:
        print(f"postgres-init-roles: cannot run psql: {exc}")
        return 1
    return int(result.returncode)
