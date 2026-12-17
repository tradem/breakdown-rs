# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool sierradb-healthcheck`` — raw RESP3 PING probe over TCP."""

from __future__ import annotations

import os
import socket
import sys
from pathlib import Path
from typing import Sequence


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool sierradb-healthcheck")
        return 0
    host = os.environ.get("SIERRADB_HEALTH_HOST", "127.0.0.1")
    try:
        port = int(os.environ.get("SIERRADB_HEALTH_PORT", "9090"))
    except ValueError:
        return 1
    try:
        with socket.create_connection((host, port), timeout=2.0) as sock:
            sock.sendall(b"*1\r\n$4\r\nPING\r\n")
            sock.settimeout(2.0)
            data = sock.recv(1024)
    except OSError:
        return 1
    return 0 if b"PONG" in data else 1
