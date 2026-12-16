# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool install-pi-extensions`` (issue #1116).

Runs against an isolated temporary repo with fake agent directory and fake
``patch-cbmem-extension.sh``; no real ~/.pi state or session reload is touched.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_PATCH = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(
        json.dumps(
            {"tool": "patch", "cwd": os.getcwd(), "args": sys.argv[1:]}
        )
        + "\n"
    )
out = os.environ.get("FAKE_PATCH_OUT", "")
if out:
    print(out)
sys.exit(int(os.environ.get("FAKE_PATCH_EXIT", "0")))
'''


class InstallPiExtensionsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-pi-ext-")
        self.addCleanup(self.repo.close)
        self.src = self.repo.root / ".pi" / "extensions"
        self.src.mkdir(parents=True)
        (self.src / "graph-first-nudge.ts").write_text("// nudge\n", encoding="utf-8")
        (self.src / "helper.js").write_text("// helper\n", encoding="utf-8")
        (self.src / "note.txt").write_text("notes\n", encoding="utf-8")
        (self.src / ".hidden.ts").write_text("// hidden\n", encoding="utf-8")
        nested = self.src / "nested"
        nested.mkdir()
        (nested / "thing.ts").write_text("// nested\n", encoding="utf-8")
        self.agent_dir = self.repo.root / "agent"
        self.dst = self.agent_dir / "extensions"
        self.patch_script = self.repo.root / "scripts" / "patch-cbmem-extension.sh"
        write_executable(self.patch_script, FAKE_PATCH)

    def _run(self, *args: str, **env: str):
        extra = {
            "PYTHONPATH": str(self.repo.scripts),
            "PI_CODING_AGENT_DIR": str(self.agent_dir),
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["install-pi-extensions", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def _patch_calls(self) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == "patch"
        ]

    def _source(self, name: str) -> Path:
        return self.src / name

    # -- install / idempotency --------------------------------------------
    def test_fresh_install_links_direct_ts_and_js_only(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"repo:  {self.src}", result.stdout)
        self.assertIn(f"agent: {self.dst}", result.stdout)
        self.assertIn(
            f"linked   graph-first-nudge.ts → {self._source('graph-first-nudge.ts')}",
            result.stdout,
        )
        self.assertIn(
            f"linked   helper.js → {self._source('helper.js')}",
            result.stdout,
        )
        self.assertIn(
            "skip     cbmem.ts patch (no generated extension — "
            "codebase-memory-mcp not installed for pi)",
            result.stdout,
        )
        self.assertIn("done (2 change(s)).", result.stdout)
        self.assertIn(
            "Reload a RUNNING pi session with /reload; new sessions pick it up "
            "automatically.",
            result.stdout,
        )
        for name in ("graph-first-nudge.ts", "helper.js"):
            target = self.dst / name
            self.assertTrue(target.is_symlink(), name)
            self.assertEqual(os.readlink(target), str(self._source(name)))
        for ignored in ("note.txt", ".hidden.ts", "nested"):
            self.assertFalse(os.path.lexists(self.dst / ignored), ignored)
        self.assertEqual(self._patch_calls(), [])

    def test_second_run_is_idempotent(self) -> None:
        self.assertEqual(self._run().returncode, 0)
        second = self._run()
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("ok       graph-first-nudge.ts", second.stdout)
        self.assertIn("ok       helper.js", second.stdout)
        self.assertIn("nothing to do.", second.stdout)
        self.assertNotIn("linked", second.stdout)

    def test_dry_run_prints_would_commands_and_creates_nothing(self) -> None:
        result = self._run("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("(dry run — nothing is changed)", result.stdout)
        self.assertIn(f"would: mkdir -p {self.dst}", result.stdout)
        self.assertIn(
            f"would: ln -s {self._source('graph-first-nudge.ts')} "
            f"{self.dst / 'graph-first-nudge.ts'}",
            result.stdout,
        )
        self.assertIn(
            f"would: ln -s {self._source('helper.js')} {self.dst / 'helper.js'}",
            result.stdout,
        )
        self.assertIn("dry run: 2 change(s) would be made.", result.stdout)
        self.assertNotIn("linked   ", result.stdout)
        self.assertFalse(self.agent_dir.exists())

    # -- backups / replacements -------------------------------------------
    def test_existing_regular_file_is_moved_aside_then_linked(self) -> None:
        self.dst.mkdir(parents=True)
        target = self.dst / "graph-first-nudge.ts"
        target.write_text("hand-written\n", encoding="utf-8")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        backups = list(self.dst.glob("graph-first-nudge.ts.bak.*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_text(encoding="utf-8"), "hand-written\n")
        self.assertIn(
            f"moved    graph-first-nudge.ts → {backups[0].name}", result.stdout
        )
        self.assertIn("linked   graph-first-nudge.ts", result.stdout)
        self.assertTrue(target.is_symlink())
        self.assertIn("done (2 change(s)).", result.stdout)

    def test_dry_run_existing_file_reports_backup_plan_without_changes(self) -> None:
        self.dst.mkdir(parents=True)
        target = self.dst / "graph-first-nudge.ts"
        target.write_text("hand-written\n", encoding="utf-8")
        result = self._run("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(
            result.stdout,
            re.escape(f"would: mv {target} {target}.bak.") + r"\d{14}",
        )
        self.assertIn("dry run: 2 change(s) would be made.", result.stdout)
        self.assertEqual(target.read_text(encoding="utf-8"), "hand-written\n")
        self.assertEqual(list(self.dst.glob("*.bak.*")), [])

    def test_existing_wrong_symlink_is_replaced_without_backup(self) -> None:
        self.dst.mkdir(parents=True)
        target = self.dst / "graph-first-nudge.ts"
        os.symlink("/nonexistent/other.ts", target)
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(os.readlink(target), str(self._source("graph-first-nudge.ts")))
        self.assertEqual(list(self.dst.glob("graph-first-nudge.ts.bak.*")), [])
        self.assertNotIn("moved    graph-first-nudge.ts", result.stdout)
        self.assertIn("linked   graph-first-nudge.ts", result.stdout)

    # -- uninstall ---------------------------------------------------------
    def test_uninstall_removes_only_our_symlinks(self) -> None:
        self.assertEqual(self._run().returncode, 0)
        helper_target = self.dst / "helper.js"
        helper_target.unlink()
        helper_target.write_text("hand-written replacement\n", encoding="utf-8")
        result = self._run("--uninstall")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("removed  graph-first-nudge.ts", result.stdout)
        self.assertIn("kept     helper.js (not our symlink)", result.stdout)
        self.assertNotIn("graph-first-nudge.ts", os.listdir(self.dst))
        self.assertEqual(
            helper_target.read_text(encoding="utf-8"),
            "hand-written replacement\n",
        )
        self.assertIn("done (1 change(s)).", result.stdout)

    def test_uninstall_dry_run_only_plans_removal(self) -> None:
        self.assertEqual(self._run().returncode, 0)
        result = self._run("--uninstall", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            f"would: rm -f {self.dst / 'graph-first-nudge.ts'}", result.stdout
        )
        self.assertIn("dry run: 2 change(s) would be made.", result.stdout)
        self.assertNotIn("removed  ", result.stdout)
        self.assertTrue((self.dst / "graph-first-nudge.ts").is_symlink())

    # -- cbmem.ts patch integration ---------------------------------------
    def _empty_src(self) -> None:
        for entry in self.src.iterdir():
            if entry.is_dir():
                shutil.rmtree(entry)
            else:
                entry.unlink()

    def test_patched_cbmem_counts_as_change(self) -> None:
        self._empty_src()
        self.dst.mkdir(parents=True)
        (self.dst / "cbmem.ts").write_text("// generated\n", encoding="utf-8")
        result = self._run(FAKE_PATCH_OUT="patched cbmem.ts")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("patched cbmem.ts", result.stdout)
        self.assertIn("done (1 change(s)).", result.stdout)
        calls = self._patch_calls()
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["args"], [])

    def test_dry_run_patches_cbmem_with_dry_run_flag(self) -> None:
        self._empty_src()
        self.dst.mkdir(parents=True)
        (self.dst / "cbmem.ts").write_text("// generated\n", encoding="utf-8")
        result = self._run("--dry-run", FAKE_PATCH_OUT="would patch cbmem.ts")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would patch cbmem.ts", result.stdout)
        self.assertIn("dry run: 1 change(s) would be made.", result.stdout)
        calls = self._patch_calls()
        self.assertEqual(calls[0]["args"], ["--dry-run"])

    def test_already_patched_does_not_count(self) -> None:
        self._empty_src()
        self.dst.mkdir(parents=True)
        (self.dst / "cbmem.ts").write_text("// generated\n", encoding="utf-8")
        result = self._run(FAKE_PATCH_OUT="already patched")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("already patched", result.stdout)
        self.assertIn("nothing to do.", result.stdout)

    def test_patch_failure_is_reported_and_exits_one(self) -> None:
        self._empty_src()
        self.dst.mkdir(parents=True)
        (self.dst / "cbmem.ts").write_text("// generated\n", encoding="utf-8")
        result = self._run(
            FAKE_PATCH_OUT="generated extension format changed",
            FAKE_PATCH_EXIT="2",
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("generated extension format changed", result.stdout)
        self.assertIn(
            "FAILED   cbmem.ts patch (see the message above)", result.stderr
        )
        self.assertIn(
            "failed: 1 error(s) — see the FAILED lines above.", result.stderr
        )

    def test_uninstall_skips_cbmem_patch(self) -> None:
        self._empty_src()
        self.dst.mkdir(parents=True)
        (self.dst / "cbmem.ts").write_text("// generated\n", encoding="utf-8")
        result = self._run("--uninstall")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._patch_calls(), [])
        self.assertNotIn("cbmem.ts", result.stdout)
        self.assertIn("nothing to do.", result.stdout)

    # -- defaults / errors / usage ----------------------------------------
    def test_default_agent_dir_uses_home(self) -> None:
        result = self._run(PI_CODING_AGENT_DIR="")
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = f"{self.repo.root}/home/.pi/agent/extensions"
        self.assertIn(f"agent: {expected}", result.stdout)

    def test_empty_extension_dir_still_reports_nothing_to_do(self) -> None:
        self._empty_src()
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("nothing to do.", result.stdout)

    def test_missing_extension_directory_exits_one(self) -> None:
        shutil.rmtree(self.src)
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            f"install-pi-extensions: no extension directory at {self.src}",
            result.stderr,
        )

    def test_link_failure_counts_and_exits_one(self) -> None:
        # Make $AGENT_DIR/extensions a file so mkdir -p cannot create it.
        self.agent_dir.mkdir(parents=True)
        self.dst.write_text("not a directory\n", encoding="utf-8")
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot create", result.stderr)
        self.assertIn(
            "failed: 2 error(s) — see the FAILED lines above.", result.stderr
        )

    def test_help_and_unknown_argument(self) -> None:
        help_result = self._run("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("Usage: devtool install-pi-extensions", help_result.stdout)
        self.assertIn("--uninstall", help_result.stdout)
        unknown = self._run("--bogus")
        self.assertEqual(unknown.returncode, 2)
        self.assertIn(
            "install-pi-extensions: unknown argument: --bogus", unknown.stderr
        )


if __name__ == "__main__":
    unittest.main()
