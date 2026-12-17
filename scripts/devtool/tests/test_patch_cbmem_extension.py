# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool patch-cbmem-extension`` (issue #1116).

Ports the three promises of the deleted ``scripts/test-patch-cbmem-extension.sh``
guard: the patch applies and parses, it is idempotent, ``delete_project`` keeps
its required schema AND stays out of the default allowlist, and an unknown
generated format is refused with exit 2 instead of being silently half-patched.
"""

from __future__ import annotations

import hashlib
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo  # noqa: E402

FIXTURE = """import { spawn } from 'node:child_process';
import { Type } from 'typebox';

async function call(tool, args, signal) {
  return new Promise((resolve) => {
    resolve({ ok: true });
  });
}

export default function (pi) {
  pi.registerTool({
    name: 'search_graph',
    label: 'search_graph',
    parameters: Type.Object({
      project: Type.String(),
      query: Type.Optional(Type.String())
    }),
    execute: async (toolCallId, params, signal, _onUpdate, ctx) => {
      return await call('search_graph', params, signal);
    },
  });
  pi.registerTool({
    name: 'delete_project',
    label: 'delete_project',
    parameters: Type.Object({
      project: Type.String()
    }),
    execute: async (toolCallId, params, signal, _onUpdate, ctx) => {
      return await call('delete_project', params, signal);
    },
  });
  pi.registerTool({
    name: 'compare_graphs',
    label: 'compare_graphs',
    parameters: Type.Object({
      base_project: Type.String(),
      target_project: Type.String()
    }),
    execute: async (toolCallId, params, signal, _onUpdate, ctx) => {
      return await call('compare_graphs', params, signal);
    },
  });
}
"""


class PatchCbmemExtensionTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-patch-")
        self.addCleanup(self.repo.close)
        self.agent = self.repo.root / "agent"
        self.target = self.agent / "extensions" / "cbmem.ts"
        self.target.parent.mkdir(parents=True)
        self.target.write_text(FIXTURE, encoding="utf-8")

    def _run(self, *args: str, agent: Path | None = None, **env: str):
        extra = {
            "PYTHONPATH": str(self.repo.scripts),
            "PI_CODING_AGENT_DIR": str(agent or self.agent),
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["patch-cbmem-extension", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    @staticmethod
    def _digest(path: Path) -> str:
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def test_check_reports_unpatched_file(self) -> None:
        result = self._run("--check")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"not patched: {self.target}", result.stdout)

    def test_dry_run_changes_nothing(self) -> None:
        before = self._digest(self.target)
        result = self._run("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._digest(self.target), before)
        self.assertIn(f"would patch {self.target}:", result.stdout)
        self.assertIn("untouched (still required): delete_project", result.stdout)

    def test_patch_applies_rewrites_schemas_and_keeps_destructive_tool(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        patched = self.target.read_text(encoding="utf-8")
        self.assertIn("project: projectArg()", patched)
        search_block = patched.split("name: 'search_graph'", 1)[1].split("execute", 1)[0]
        self.assertNotIn("project: Type.String()", search_block)
        self.assertIn("base_project: Type.String()", patched)
        self.assertIn("target_project: Type.String()", patched)
        delete_block = patched.split("name: 'delete_project'", 1)[1].split("execute", 1)[0]
        self.assertIn("project: Type.String()", delete_block)
        allowlist = patched.split("const PROJECT_TOOLS", 1)[1].split("]);", 1)[0]
        self.assertNotIn("'delete_project'", allowlist)
        self.assertIn("'search_graph'", allowlist)

        node_version = subprocess.run(
            ["node", "-p", "process.versions.node.split('.')[0]"],
            capture_output=True,
            text=True,
            check=False,
        )
        if node_version.returncode == 0:
            major = int(node_version.stdout.strip() or "0")
        else:
            major = 0
        if major >= 22:
            syntax = subprocess.run(
                ["node", "--check", str(self.target)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(syntax.returncode, 0, syntax.stderr)
        else:
            print("SKIP: patched-file parse check needs node >= 22", file=sys.stderr)

    def test_second_run_is_idempotent(self) -> None:
        self.assertEqual(self._run().returncode, 0)
        before = self._digest(self.target)
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._digest(self.target), before)
        self.assertEqual(result.stdout.strip(), f"already patched: {self.target}")

    def test_check_on_patched_file_is_zero_already_patched(self) -> None:
        self.assertEqual(self._run().returncode, 0)
        result = self._run("--check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"already patched: {self.target}")

    def test_unknown_generated_format_is_refused(self) -> None:
        weird = self.repo.root / "weird" / "agent"
        target = weird / "extensions" / "cbmem.ts"
        target.parent.mkdir(parents=True)
        target.write_text(
            'export default function (pi) { pi.registerTool({ name: "x" }); }\n',
            encoding="utf-8",
        )
        before = self._digest(target)
        result = self._run(agent=weird)
        self.assertEqual(result.returncode, 2)
        self.assertEqual(self._digest(target), before)
        self.assertIn("unsupported: anchor", result.stderr)

    def test_missing_generated_file_is_reported(self) -> None:
        empty = self.repo.root / "empty"
        empty.mkdir()
        result = self._run(agent=empty)
        self.assertEqual(result.returncode, 2)
        self.assertIn("no generated extension", result.stderr)

    def test_help_and_unknown_argument(self) -> None:
        help_result = self._run("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("Usage: devtool patch-cbmem-extension", help_result.stdout)
        self.assertIn("--check", help_result.stdout)
        unknown = self._run("--bogus")
        self.assertEqual(unknown.returncode, 64)
        self.assertIn(
            "patch-cbmem-extension: unknown argument: --bogus", unknown.stderr
        )
        self.assertIn("Try --help.", unknown.stderr)


if __name__ == "__main__":
    unittest.main()
