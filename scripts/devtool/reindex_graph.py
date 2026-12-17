# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool reindex-graph`` — refresh the local codebase-memory graph.

Python replacement for ``scripts/reindex-graph.sh``. The graph index lives in
the gitignored, machine-local ``.codebase-memory/`` and is never rebuilt by
CI; this command is the canonical local refresh used by the git hooks and the
agent conventions in AGENTS.md.

Usage:
  devtool reindex-graph                         reindex now (mode: full)
  devtool reindex-graph --if-stale              only when HEAD moved / dirty
  devtool reindex-graph --mode moderate         full|moderate|fast
  devtool reindex-graph --if-stale --background hooks: fire & forget

Environment:
  CODEBASE_MEMORY_BIN      binary to call (default: codebase-memory-mcp)
  CODEBASE_MEMORY_PROJECT  project name override (default: derived by the tool)
  CODEBASE_MEMORY_SKIP_AUTOINDEX=1  make the background hook path a no-op
"""

from __future__ import annotations

import datetime
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Sequence

from . import graph_freshness

USAGE = """Usage: devtool reindex-graph [--if-stale] [--mode full|moderate|fast]
                         [--lock-wait SECONDS] [--no-persistence]
                         [--background] [--help]

Refresh the local codebase-memory knowledge graph for this monorepo.
State (lock + log) lives under <git-common-dir>/codebase-memory/; the lock is
per worktree and the log records every run.

  --if-stale       only run when the graph index is stale (exit 0 when fresh)
  --mode MODE      index mode: full (default), moderate or fast
  --lock-wait N    seconds to wait for this worktree's lock (default 120)
  --no-persistence pass --persistence false to the indexer
  --background     spawn a detached refresh and return immediately (hooks)

Environment:
  CODEBASE_MEMORY_BIN      binary to call (default: codebase-memory-mcp)
  CODEBASE_MEMORY_PROJECT  project name override
  CODEBASE_MEMORY_SKIP_AUTOINDEX=1  make --background a no-op
"""

# POSIX cksum CRC-32 table (same value as the shell wrapper's cksum|tr key).
def _cksum_table() -> list[int]:
    polynomial = 0x04C11DB7
    table: list[int] = []
    for index in range(256):
        crc = index << 24
        for _ in range(8):
            if crc & 0x80000000:
                crc = ((crc << 1) ^ polynomial) & 0xFFFFFFFF
            else:
                crc = (crc << 1) & 0xFFFFFFFF
        table.append(crc)
    return table


_CKSUM_TABLE = _cksum_table()


def posix_cksum(data: bytes) -> int:
    """Compute the POSIX cksum CRC value (no final complement difference)."""
    crc = 0
    for byte in data:
        crc = (
            (crc << 8)
            ^ _CKSUM_TABLE[((crc >> 24) ^ byte) & 0xFF]
        ) & 0xFFFFFFFF
    length = len(data)
    while length:
        crc = (
            (crc << 8)
            ^ _CKSUM_TABLE[((crc >> 24) ^ (length & 0xFF)) & 0xFF]
        ) & 0xFFFFFFFF
        length >>= 8
    return (~crc) & 0xFFFFFFFF


def worktree_key(root: str) -> str:
    data = root.encode("utf-8")
    return f"{posix_cksum(data)}-{len(data)}"


class ReindexGraphRunner:
    def __init__(self, repo_root: Path) -> None:
        self.fallback_root = repo_root.resolve()
        self.env = dict(os.environ)
        self.mode = "full"
        self.if_stale = False
        self.background = False
        self.persistence = "true"
        self.lock_wait_raw = "120"

    # -- helpers -----------------------------------------------------------
    def _git(self, args: Sequence[str], *, cwd: str | None = None) -> tuple[int, str]:
        try:
            result = subprocess.run(
                ["git", *args],
                cwd=cwd,
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                check=False,
            )
        except (FileNotFoundError, OSError):
            return 127, ""
        return result.returncode, result.stdout

    def _root(self) -> str:
        status, out = self._git(["rev-parse", "--show-toplevel"], cwd=os.getcwd())
        if status == 0 and out.strip():
            return out.strip()
        return str(self.fallback_root)

    def _bin(self) -> str:
        return self.env.get("CODEBASE_MEMORY_BIN") or "codebase-memory-mcp"

    def _find_bin(self) -> str | None:
        binary = self._bin()
        if os.path.sep in binary or (os.path.altsep and os.path.altsep in binary):
            if os.path.isfile(binary) and os.access(binary, os.X_OK):
                return binary
            return None
        return shutil.which(binary, path=self.env.get("PATH", ""))

    def _common_dir(self, root: str) -> str:
        status, out = self._git(
            ["-C", root, "rev-parse", "--git-common-dir"]
        )
        common = out.strip() if status == 0 else ".git"
        if not common:
            common = ".git"
        if common.startswith("/"):
            return common
        return str(Path(root) / common)

    @staticmethod
    def _timestamp() -> str:
        return datetime.datetime.now().astimezone().isoformat(timespec="seconds")

    def _log_append(self, log: str, message: str) -> None:
        try:
            with open(log, "a", encoding="utf-8") as handle:
                handle.write(message)
        except OSError:
            pass

    def _log_line(self, log: str, message: str) -> None:
        self._log_append(log, f"[{self._timestamp()}] {message}\n")

    @staticmethod
    def _tail_lines(path: str, count: int) -> str:
        try:
            data = Path(path).read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""
        lines = data.splitlines()
        return "\n".join(lines[-count:]) + ("\n" if lines else "")

    def _run_index(self, root: str, log: str) -> int:
        argv = [
            self._bin(),
            "cli",
            "--quiet",
            "index_repository",
            "--repo-path",
            root,
            "--mode",
            self.mode,
            "--persistence",
            self.persistence,
        ]
        project = self.env.get("CODEBASE_MEMORY_PROJECT", "")
        if project:
            argv.extend(["--name", project])
        try:
            with open(log, "ab") as handle:
                result = subprocess.run(
                    argv,
                    env=self.env,
                    stdout=handle,
                    stderr=subprocess.STDOUT,
                    check=False,
                )
        except FileNotFoundError:
            return 127
        except OSError:
            return 126
        return int(result.returncode)

    # -- argument parsing --------------------------------------------------
    def _parse(self, args: Sequence[str]) -> int | None:
        index = 0
        while index < len(args):
            arg = args[index]
            if arg == "--if-stale":
                self.if_stale = True
            elif arg == "--background":
                self.background = True
            elif arg == "--lock-wait":
                index += 1
                if index >= len(args):
                    print(
                        "reindex-graph: --lock-wait needs a value",
                        file=sys.stderr,
                    )
                    return 64
                self.lock_wait_raw = args[index]
            elif arg.startswith("--lock-wait="):
                self.lock_wait_raw = arg.split("=", 1)[1]
            elif arg == "--mode":
                index += 1
                if index >= len(args):
                    print("reindex-graph: --mode needs a value", file=sys.stderr)
                    return 64
                self.mode = args[index]
            elif arg.startswith("--mode="):
                self.mode = arg.split("=", 1)[1]
            elif arg == "--no-persistence":
                self.persistence = "false"
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            else:
                print(f"reindex-graph: unknown argument: {arg}", file=sys.stderr)
                print("Try --help.", file=sys.stderr)
                return 64
            index += 1

        if self.mode not in ("full", "moderate", "fast"):
            print(
                f"reindex-graph: invalid --mode '{self.mode}' "
                "(want full|moderate|fast)",
                file=sys.stderr,
            )
            return 64
        if not self.lock_wait_raw or any(
            char not in "0123456789" for char in self.lock_wait_raw
        ):
            print(
                "reindex-graph: --lock-wait must be a whole number of seconds",
                file=sys.stderr,
            )
            return 64
        return None

    # -- background / lock ------------------------------------------------
    def _start_background(self, root: str, log: str) -> int:
        if self.env.get("CODEBASE_MEMORY_SKIP_AUTOINDEX", "0") == "1":
            return 0
        if self._find_bin() is None:
            return 0
        child_args = [
            sys.executable,
            "-m",
            "devtool",
            "reindex-graph",
            "--mode",
            self.mode,
        ]
        if self.if_stale:
            child_args.append("--if-stale")
        child_env = dict(self.env)
        scripts_dir = str(Path(__file__).resolve().parents[1])
        existing = child_env.get("PYTHONPATH", "")
        child_env["PYTHONPATH"] = (
            scripts_dir + (os.pathsep + existing if existing else "")
        )
        try:
            with open(log, "ab") as handle:
                subprocess.Popen(
                    child_args,
                    env=child_env,
                    stdin=subprocess.DEVNULL,
                    stdout=handle,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                    close_fds=True,
                )
        except OSError as exc:
            print(f"reindex-graph: could not start background refresh: {exc}", file=sys.stderr)
            return 1
        print(f"graph reindex started in the background (log: {log})")
        return 0

    def _acquire_lock(self, lock_path: str, log: str) -> tuple[int, int | None, bool]:
        """Return (status, fd, locked).

        status non-zero means exit early (busy lock is status 0 with locked
        False and a marker handled by caller; see _lock wrapper).
        """
        try:
            os.makedirs(os.path.dirname(lock_path), exist_ok=True)
        except OSError:
            return 73, None, False
        try:
            fd = os.open(lock_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666)
        except OSError:
            return 73, None, False
        if shutil.which("flock", path=self.env.get("PATH", "")) is None:
            print(
                "reindex-graph: 'flock' not found — running without a lock "
                "(concurrent runs may race).",
                file=sys.stderr,
            )
            self._log_line(log, "reindex-graph: flock missing, running unlocked")
            return 0, fd, False
        import fcntl

        deadline = time.monotonic() + int(self.lock_wait_raw)
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                return 0, fd, True
            except BlockingIOError:
                remaining = deadline - time.monotonic()
                if int(self.lock_wait_raw) == 0 or remaining <= 0:
                    print(
                        "another reindex for this worktree still holds the "
                        f"lock after {self.lock_wait_raw}s — skipping.",
                        file=sys.stderr,
                    )
                    self._log_line(
                        log,
                        f"reindex-graph: lock busy after {self.lock_wait_raw}s, "
                        "skipped",
                    )
                    return 0, fd, False
                time.sleep(min(0.1, remaining))

    # -- main -------------------------------------------------------------
    def _run(self, args: Sequence[str]) -> int:
        parsed = self._parse(args)
        if parsed is not None:
            return parsed

        root = self._root()
        common = self._common_dir(root)
        state_dir = str(Path(common) / "codebase-memory")
        lock_path = str(Path(state_dir) / "locks" / f"{worktree_key(root)}.lock")
        log = str(Path(state_dir) / "reindex.log")

        try:
            os.makedirs(os.path.dirname(lock_path), exist_ok=True)
        except OSError:
            return 73

        if self.background:
            return self._start_background(root, log)

        self._log_line(log, f"reindex-graph: start (mode={self.mode} root={root})")

        if self._find_bin() is None:
            print(
                f"reindex-graph: '{self._bin()}' not found on PATH.",
                file=sys.stderr,
            )
            print(
                "Install codebase-memory-mcp or set CODEBASE_MEMORY_BIN.",
                file=sys.stderr,
            )
            return 69

        if self.if_stale:
            fresh_status = graph_freshness.run(["--quiet"], Path(root))
            if fresh_status == 0:
                self._log_line(
                    log, "reindex-graph: index already fresh, nothing to do"
                )
                print("graph index is fresh at HEAD — nothing to do.")
                return 0

        status, lock_fd, locked = self._acquire_lock(lock_path, log)
        if status != 0:
            return status
        if not locked and lock_fd is not None:
            # Busy-lock path already reported; missing-flock path continues.
            if shutil.which("flock", path=self.env.get("PATH", "")) is not None:
                try:
                    os.close(lock_fd)
                except OSError:
                    pass
                return 0

        print(
            f"reindexing knowledge graph ({self.mode}) — this can take a few "
            "minutes…",
            flush=True,
        )
        rc = self._run_index(root, log)

        if rc != 0:
            self._log_line(log, f"reindex-graph: FAILED (rc={rc}, see {log})")
            print(
                f"reindex failed (rc={rc}). Last log lines ({log}):",
                file=sys.stderr,
            )
            sys.stderr.write(self._tail_lines(log, 20))
            if lock_fd is not None:
                try:
                    os.close(lock_fd)
                except OSError:
                    pass
            return rc

        self._log_line(log, "reindex-graph: done")
        graph_freshness.run([], Path(root))
        if lock_fd is not None:
            try:
                os.close(lock_fd)
            except OSError:
                pass
        return 0

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return ReindexGraphRunner(repo_root).run(args)
