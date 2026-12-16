# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool reclaim-disk`` (AGENTS.md §8 / issue #631)."""

from __future__ import annotations

import json
import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_CARGO = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
log = os.environ.get("DEVTOOL_FAKE_LOG")
if log:
    with Path(log).open("a", encoding="utf-8") as handle:
        handle.write(json.dumps({
            "tool": "cargo",
            "args": args,
            "cwd": os.getcwd(),
            "target_dir": os.environ.get("CARGO_TARGET_DIR", ""),
        }) + "\n")
mode = os.environ.get("FAKE_CARGO_MODE", "missing")
if args[:2] == ["sweep", "--version"]:
    if mode in ("ok", "fail", "capture"):
        print("cargo-sweep-sweep 0.8.0")
        sys.exit(0)
    print("error: no such command: sweep", file=sys.stderr)
    sys.exit(1)
if args[:1] == ["sweep"]:
    if mode == "capture":
        print(
            "CAPTURED CARGO_TARGET_DIR="
            + os.environ.get("CARGO_TARGET_DIR", "<unset>")
        )
        sys.exit(0)
    if mode == "fail":
        print("cargo sweep: simulated failure", file=sys.stderr)
        sys.exit(3)
    sys.exit(0)
sys.exit(1)
'''

FAKE_DOCKER = r'''#!/usr/bin/python3
import sys

args = sys.argv[1:]
if args[:1] == ["info"]:
    sys.exit(0)
if args[:1] == ["system"]:
    print("cannot connect to the daemon", file=sys.stderr)
    sys.exit(1)
if args[:1] == ["ps"]:
    if "--size" in args:
        print("aaa\tpython:3.12-slim\tUp 2 hours\t601GB (virtual 601GB)")
        print("bbb\tpython:3.12-slim\tUp 1 hour\t20.5GB (virtual 20.5GB)")
        print("ccc\tpostgres:16\tUp 1 hour\t1.2TB")
        print("ddd\tpostgres:16\tUp 1 hour\t500MB")
    sys.exit(0)
sys.exit(0)
'''


class ReclaimDiskTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-reclaim-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        self.target = self.backend / "target"
        self.cache = self.target / "debug" / "incremental" / "fake-cache" / "blob"
        self.dep = self.target / "debug" / "deps" / "fake-rlib"
        for path, content in (
            (self.cache, "x"),
            (self.dep, "x"),
            (self.backend / "Cargo.toml", '[package]\nname = "fixture"\n'),
            (self.backend / "src" / "lib.rs", "// fixture\n"),
        ):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")
        write_executable(self.repo.bin_dir / "cargo", FAKE_CARGO)
        write_executable(self.repo.bin_dir / "docker", FAKE_DOCKER)

    def _run(self, *args: str, cwd: Path | None = None, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["reclaim-disk", *args],
            extra_env=extra,
            cwd=cwd or self.backend,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def _artifact_count(self) -> int:
        return sum(
            1
            for root, _, names in os.walk(self.target)
            for name in names
            if os.path.isfile(os.path.join(root, name))
        )

    def test_help_names_dry_run_default_and_install_command(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("report only", result.stdout)
        self.assertIn("cargo install cargo-sweep", result.stdout)
        self.assertEqual(self._calls("cargo"), [])

    def test_argument_validation(self) -> None:
        self.assertNotEqual(self._run("--nonsense").returncode, 0)
        self.assertNotEqual(self._run("--days", "not-a-number").returncode, 0)

    def test_default_dry_run_deletes_nothing_and_reports_cache(self) -> None:
        before = self._artifact_count()
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._artifact_count(), before)
        self.assertIn("dry run — nothing is deleted", result.stdout)
        self.assertIn("incremental", result.stdout)
        self.assertIn("target/ (", result.stdout)

    def test_apply_without_cargo_sweep_fails_and_keeps_artifacts(self) -> None:
        before = self._artifact_count()
        result = self._run("--apply", FAKE_CARGO_MODE="missing")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cargo install cargo-sweep", result.stdout)
        self.assertIn("no build artifacts were deleted", result.stdout)
        self.assertEqual(self._artifact_count(), before)

    def test_failing_sweep_is_not_reported_as_success(self) -> None:
        result = self._run("--apply", FAKE_CARGO_MODE="fail")
        self.assertEqual(result.returncode, 3)
        self.assertIn("the sweep did not complete", result.stderr)

    def test_sweep_command_and_dry_run_and_maxsize_forwarding(self) -> None:
        dry = self._run(FAKE_CARGO_MODE="ok")
        self.assertEqual(dry.returncode, 0, dry.stderr)
        sweep_call = [
            c for c in self._calls("cargo") if c["args"][:3] == ["sweep", "--time", "30"]
        ][0]
        self.assertEqual(sweep_call["args"][-2:], ["--dry-run", str(self.backend)])
        self.assertEqual(sweep_call["target_dir"], str(self.target))
        self.assertEqual(sweep_call["cwd"], str(self.backend))
        self.assertIn("(cargo-sweep 0.8.0)", dry.stdout)

        max_result = self._run(
            "--apply", "--maxsize", "200GB", FAKE_CARGO_MODE="ok"
        )
        self.assertEqual(max_result.returncode, 0, max_result.stderr)
        max_call = [
            c for c in self._calls("cargo") if "--maxsize" in c["args"]
        ][-1]
        self.assertEqual(
            max_call["args"][:3], ["sweep", "--maxsize", "200GB"]
        )
        self.assertNotIn("--dry-run", max_call["args"])
        self.assertIn("re-measure with: task dev:reclaim-disk", max_result.stdout)

    def test_docker_failure_does_not_abort_and_units_warn(self) -> None:
        result = self._run(
            "--with-docker", FAKE_CARGO_MODE="missing"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("target/ (", result.stdout)
        self.assertIn("WARNING: container aaa", result.stdout)
        self.assertIn("WARNING: container bbb", result.stdout)
        self.assertIn("WARNING: container ccc", result.stdout)
        self.assertNotIn("WARNING: container ddd", result.stdout)

    def test_with_docker_apply_missing_sweep_mentions_pruned_containers(self) -> None:
        result = self._run(
            "--apply", "--with-docker", FAKE_CARGO_MODE="missing"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stopped containers were pruned above", result.stdout)
        self.assertIn(
            "note: docker volumes are NOT pruned here", result.stdout
        )

    def test_relative_cargo_target_dir_resolves_against_caller(self) -> None:
        result = self._run(
            CARGO_TARGET_DIR="backend/target",
            FAKE_CARGO_MODE="capture",
            cwd=self.repo.root,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            f"target/ ({self.repo.root}/backend/target)", result.stdout
        )
        self.assertIn(
            f"CAPTURED CARGO_TARGET_DIR={self.repo.root}/backend/target",
            result.stdout,
        )


if __name__ == "__main__":
    unittest.main()
