# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool reindex-graph`` (issue #1116).

Runs against isolated temporary git repositories with a fake
codebase-memory-mcp binary; no real indexer, network or graph mutation.
"""

from __future__ import annotations

import datetime
import fcntl
import json
import os
import subprocess
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_INDEXER = r'''#!/usr/bin/python3
import json
import os
import sys
import time
from pathlib import Path

entry = {"tool": "indexer", "cwd": os.getcwd(), "args": sys.argv[1:]}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

print("indexer stdout")
print("indexer stderr", file=sys.stderr)
sleep_for = float(os.environ.get("FAKE_INDEXER_SLEEP", "0"))
if sleep_for:
    time.sleep(sleep_for)
sys.exit(int(os.environ.get("FAKE_INDEXER_EXIT", "0")))
'''


class ReindexGraphTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-reindex-")
        self.addCleanup(self.repo.close)
        self._write("src/main.py", "print('initial')\n")
        self._git("init", "-q")
        self._git("config", "user.email", "test@example.invalid")
        self._git("config", "user.name", "Test")
        self._git("add", "-A")
        self._git("commit", "-q", "-m", "initial")
        self.head = self._git("rev-parse", "HEAD").strip()
        self.indexer = self.repo.bin_dir / "codebase-memory-mcp"
        write_executable(self.indexer, FAKE_INDEXER)
        self.state_dir = self.repo.root / ".git" / "codebase-memory"
        self.log_file = self.state_dir / "reindex.log"
        self.locks_dir = self.state_dir / "locks"

    def _write(self, relative: str, content: str) -> Path:
        path = self.repo.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def _git(self, *args: str) -> str:
        result = subprocess.run(
            ["git", *args],
            cwd=str(self.repo.root),
            env=self.repo.base_env(),
            text=True,
            capture_output=True,
            check=True,
        )
        return result.stdout

    def _run(self, *args: str, cwd: Path | None = None, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["reindex-graph", *args],
            extra_env=extra,
            cwd=cwd or self.repo.root,
        )

    def _calls(self) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == "indexer"
        ]

    def _write_artifact(self, *, commit: str | None = None,
                        indexed_at: str = "2026-12-16T06:39:57Z") -> None:
        artifact_dir = self.repo.root / ".codebase-memory"
        artifact_dir.mkdir(parents=True, exist_ok=True)
        (artifact_dir / "artifact.json").write_text(
            json.dumps(
                {
                    "schema_version": 2,
                    "commit": commit or self.head,
                    "indexed_at": indexed_at,
                },
                indent=4,
            ),
            encoding="utf-8",
        )

    def _lock_path(self) -> Path:
        result = subprocess.run(
            ["cksum"],
            input=str(self.repo.root).encode(),
            env=self.repo.base_env(),
            capture_output=True,
            check=True,
        )
        key = result.stdout.decode().strip().replace(" ", "-")
        return self.locks_dir / f"{key}.lock"

    def _wait_log_contains(self, needle: str, timeout: float = 10.0) -> str:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self.log_file.exists():
                text = self.log_file.read_text(encoding="utf-8")
                if needle in text:
                    return text
            time.sleep(0.05)
        self.fail(f"log did not contain {needle!r}: "
                  f"{self.log_file.read_text() if self.log_file.exists() else '<missing>'}")

    # -- non-background pipeline -------------------------------------------
    def test_reindex_full_mode_logs_and_reports_freshness(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "reindexing knowledge graph (full) — this can take a few minutes…",
            result.stdout,
        )
        self.assertIn("graph index: none", result.stdout)
        calls = self._calls()
        self.assertEqual(len(calls), 1)
        self.assertEqual(
            calls[0]["args"],
            [
                "cli",
                "--quiet",
                "index_repository",
                "--repo-path",
                str(self.repo.root),
                "--mode",
                "full",
                "--persistence",
                "true",
            ],
        )
        self.assertEqual(calls[0]["cwd"], str(self.repo.root))
        log_text = self.log_file.read_text(encoding="utf-8")
        self.assertIn("reindex-graph: start (mode=full root=", log_text)
        self.assertIn("indexer stdout", log_text)
        self.assertIn("indexer stderr", log_text)
        self.assertIn("reindex-graph: done", log_text)
        self.assertTrue(self._lock_path().is_file())

    def test_mode_project_and_no_persistence_forwarding(self) -> None:
        result = self._run(
            "--mode",
            "moderate",
            "--no-persistence",
            CODEBASE_MEMORY_PROJECT="demo-project",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self._calls()[0]["args"]
        self.assertEqual(args[args.index("--mode") + 1], "moderate")
        self.assertEqual(args[args.index("--name") + 1], "demo-project")
        self.assertEqual(args[-2:], ["--name", "demo-project"])
        self.assertEqual(args[args.index("--persistence") + 1], "false")
        self.assertEqual(args[args.index("--mode") + 1], "moderate")
        self.assertIn("reindexing knowledge graph (moderate)", result.stdout)

    def test_equals_forms_and_fast_mode(self) -> None:
        result = self._run("--mode=fast", "--lock-wait=0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._calls()[0]["args"][self._calls()[0]["args"].index("--mode") + 1], "fast")

    def test_missing_indexer_exits_69_with_start_log(self) -> None:
        result = self._run(CODEBASE_MEMORY_BIN="no-such-indexer")
        self.assertEqual(result.returncode, 69)
        self.assertIn("reindex-graph: 'no-such-indexer' not found on PATH.", result.stderr)
        self.assertIn("Install codebase-memory-mcp or set CODEBASE_MEMORY_BIN.", result.stderr)
        self.assertEqual(self._calls(), [])
        self.assertTrue(self.log_file.exists())
        self.assertIn("reindex-graph: start", self.log_file.read_text(encoding="utf-8"))

    # -- --if-stale --------------------------------------------------------
    def test_if_stale_skips_when_fresh(self) -> None:
        self._write_artifact()
        result = self._run("--if-stale")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("graph index is fresh at HEAD — nothing to do.", result.stdout)
        self.assertEqual(self._calls(), [])
        log_text = self.log_file.read_text(encoding="utf-8")
        self.assertIn("reindex-graph: index already fresh, nothing to do", log_text)
        self.assertFalse(self._lock_path().exists())

    def test_if_stale_runs_when_stale(self) -> None:
        self._write_artifact(commit="deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")
        result = self._run("--if-stale")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self._calls()), 1)
        self.assertIn("reindexing knowledge graph (full)", result.stdout)

    # -- failure -----------------------------------------------------------
    def test_indexer_failure_reports_tail_and_status(self) -> None:
        result = self._run(FAKE_INDEXER_EXIT="7")
        self.assertEqual(result.returncode, 7)
        self.assertIn(
            f"reindex failed (rc=7). Last log lines ({self.log_file}):",
            result.stderr,
        )
        self.assertIn("indexer stderr", result.stderr)
        log_text = self.log_file.read_text(encoding="utf-8")
        self.assertIn("reindex-graph: FAILED (rc=7, see ", log_text)
        self.assertNotIn("reindex-graph: done", log_text)
        self.assertNotIn("graph index:", result.stdout)

    # -- background --------------------------------------------------------
    def test_background_spawns_detached_and_writes_log(self) -> None:
        result = self._run("--background")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            f"graph reindex started in the background (log: {self.log_file})",
            result.stdout,
        )
        log_text = self._wait_log_contains("graph index:")
        self.assertIn("reindex-graph: start (mode=full root=", log_text)
        self.assertIn("reindex-graph: done", log_text)
        self.assertEqual(len(self._calls()), 1)

    def test_background_skips_when_autoindex_disabled(self) -> None:
        result = self._run("--background", CODEBASE_MEMORY_SKIP_AUTOINDEX="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(self._calls(), [])
        self.assertFalse(self.log_file.exists())

    def test_background_silent_when_indexer_missing(self) -> None:
        result = self._run("--background", CODEBASE_MEMORY_BIN="no-such-indexer")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertEqual(result.stderr, "")

    def test_autoindex_skip_does_not_affect_foreground(self) -> None:
        result = self._run(CODEBASE_MEMORY_SKIP_AUTOINDEX="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self._calls()), 1)

    # -- lock --------------------------------------------------------------
    def test_busy_lock_skips_without_running_indexer(self) -> None:
        lock_path = self._lock_path()
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        handle = open(lock_path, "w")
        self.addCleanup(handle.close)
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        result = self._run("--lock-wait", "0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "another reindex for this worktree still holds the lock after 0s "
            "— skipping.",
            result.stderr,
        )
        self.assertEqual(self._calls(), [])
        log_text = self.log_file.read_text(encoding="utf-8")
        self.assertIn("reindex-graph: lock busy after 0s, skipped", log_text)
        self.assertNotIn("reindexing knowledge graph", result.stdout)

    def test_missing_flock_warns_and_runs_unlocked(self) -> None:
        empty_bin = self.repo.root / "empty-bin"
        empty_bin.mkdir()
        result = self._run(
            CODEBASE_MEMORY_BIN=str(self.indexer),
            PATH=str(empty_bin),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "reindex-graph: 'flock' not found — running without a lock "
            "(concurrent runs may race).",
            result.stderr,
        )
        self.assertEqual(len(self._calls()), 1)
        log_text = self.log_file.read_text(encoding="utf-8")
        self.assertIn("reindex-graph: flock missing, running unlocked", log_text)

    # -- usage -------------------------------------------------------------
    def test_help_and_unknown_argument(self) -> None:
        help_result = self._run("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("Usage: devtool reindex-graph", help_result.stdout)
        self.assertIn("--if-stale", help_result.stdout)
        self.assertIn("CODEBASE_MEMORY_BIN", help_result.stdout)

        unknown = self._run("--bogus")
        self.assertEqual(unknown.returncode, 64)
        self.assertIn("reindex-graph: unknown argument: --bogus", unknown.stderr)
        self.assertIn("Try --help.", unknown.stderr)

    def test_invalid_mode_and_lock_wait_exit_64(self) -> None:
        bad_mode = self._run("--mode", "slow")
        self.assertEqual(bad_mode.returncode, 64)
        self.assertIn(
            "reindex-graph: invalid --mode 'slow' (want full|moderate|fast)",
            bad_mode.stderr,
        )
        missing_mode = self._run("--mode")
        self.assertEqual(missing_mode.returncode, 64)
        self.assertIn("reindex-graph: --mode needs a value", missing_mode.stderr)
        bad_wait = self._run("--lock-wait", "ten")
        self.assertEqual(bad_wait.returncode, 64)
        self.assertIn(
            "reindex-graph: --lock-wait must be a whole number of seconds",
            bad_wait.stderr,
        )
        missing_wait = self._run("--lock-wait")
        self.assertEqual(missing_wait.returncode, 64)
        self.assertIn(
            "reindex-graph: --lock-wait needs a value", missing_wait.stderr
        )


if __name__ == "__main__":
    unittest.main()
