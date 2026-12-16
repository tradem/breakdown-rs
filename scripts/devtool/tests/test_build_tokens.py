# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool build-tokens`` (issue #1116).

Drives the real devtool package against an isolated temporary repository with
fake ``node``/``npm`` executables and a fake ``style-dictionary`` binary; no
real Node packages, network, Flutter SDK or committed artifact is touched.
"""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_NODE = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
entry = {
    "tool": "node",
    "cwd": os.getcwd(),
    "args": args,
    "design_tokens_out_dir": os.environ.get("DESIGN_TOKENS_OUT_DIR", ""),
}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

name = Path(args[0]).name if args else ""
fail_match = os.environ.get("FAKE_NODE_FAIL_MATCH", "")
if fail_match and fail_match in name:
    print(f"fake-node: failing {name}", file=sys.stderr)
    sys.exit(int(os.environ.get("FAKE_NODE_FAIL_EXIT", "1")))

if name == "dart-artifact.mjs":
    out_dir = os.environ.get("DESIGN_TOKENS_OUT_DIR") or (
        "frontend-flutter/lib/design/gen"
    )
    out = Path(out_dir)
    if not out.is_absolute():
        out = Path(os.getcwd()) / out
    out.mkdir(parents=True, exist_ok=True)
    (out / "design_tokens.g.dart").write_text("// generated tokens\n", encoding="utf-8")
sys.exit(int(os.environ.get("FAKE_NODE_EXIT", "0")))
'''

FAKE_NPM = r'''#!/usr/bin/python3
import json
import os
import shutil
import sys
from pathlib import Path

args = sys.argv[1:]
entry = {"tool": "npm", "cwd": os.getcwd(), "args": args}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

fail = os.environ.get("FAKE_NPM_FAIL", "")
if fail:
    print("fake-npm: failing ci", file=sys.stderr)
    sys.exit(int(fail))

if "ci" in args and "--prefix" in args:
    prefix = Path(args[args.index("--prefix") + 1])
    target = prefix / "node_modules" / ".bin" / "style-dictionary"
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(os.environ["FAKE_SD_TEMPLATE"], target)
    target.chmod(0o755)
sys.exit(int(os.environ.get("FAKE_NPM_EXIT", "0")))
'''

FAKE_STYLE_DICTIONARY = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
entry = {"tool": "style-dictionary", "cwd": os.getcwd(), "args": args}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

print("fake style-dictionary stdout")
print("fake style-dictionary stderr", file=sys.stderr)

fail = os.environ.get("FAKE_SD_FAIL", "")
if fail:
    sys.exit(int(fail))

if args[:1] == ["build"]:
    build = Path(os.getcwd()) / "design" / "build"
    build.mkdir(parents=True, exist_ok=True)
    (build / "design_tokens.flat.json").write_text("{}\n", encoding="utf-8")
sys.exit(0)
'''


class BuildTokensTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-tokens-")
        self.addCleanup(self.repo.close)
        self.design = self.repo.root / "design"
        (self.design / "tokens").mkdir(parents=True, exist_ok=True)
        (self.design / "style-dictionary.config.json").write_text(
            "{}\n", encoding="utf-8"
        )
        (self.design / "validate-tokens.mjs").write_text("// validate\n", encoding="utf-8")
        (self.design / "dart-artifact.mjs").write_text("// artifact\n", encoding="utf-8")
        (self.repo.root / "frontend-flutter" / "lib" / "design" / "gen").mkdir(
            parents=True
        )

        write_executable(self.repo.bin_dir / "node", FAKE_NODE)
        write_executable(self.repo.bin_dir / "npm", FAKE_NPM)
        self.sd_template = self.design / "sd-template"
        write_executable(self.sd_template, FAKE_STYLE_DICTIONARY)
        self.sd_bin = self.design / "node_modules" / ".bin" / "style-dictionary"
        self.sd_bin.parent.mkdir(parents=True, exist_ok=True)
        write_executable(self.sd_bin, FAKE_STYLE_DICTIONARY)

    def _run(self, *args: str, cwd: Path | None = None, **env: str):
        extra = {
            "FAKE_SD_TEMPLATE": str(self.sd_template),
            "PYTHONPATH": str(self.repo.scripts),
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["build-tokens", *args],
            extra_env=extra,
            cwd=cwd or self.repo.scripts,
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return self.repo.calls(tool)

    def test_success_pipeline_order_cwd_env_and_cleanup(self) -> None:
        out_dir = self.repo.root / "tmp-tokens-out"
        elsewhere = self.repo.root / "elsewhere"
        elsewhere.mkdir()
        result = self._run(
            cwd=elsewhere, DESIGN_TOKENS_OUT_DIR=str(out_dir)
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("pinned 5.5.3 via design/package-lock.json", result.stdout)
        self.assertIn("build-tokens: done.", result.stdout)
        self.assertNotIn("node_modules missing", result.stdout)
        self.assertNotIn("fake style-dictionary stderr", result.stderr)

        nodes = self._calls("node")
        self.assertEqual(len(nodes), 2)
        self.assertEqual(
            nodes[0]["args"],
            [str(self.design / "validate-tokens.mjs")],
        )
        self.assertEqual(
            nodes[1]["args"],
            [str(self.design / "dart-artifact.mjs")],
        )
        for call in nodes:
            self.assertEqual(call["cwd"], str(self.repo.root))
        self.assertEqual(nodes[1]["design_tokens_out_dir"], str(out_dir))
        self.assertTrue((out_dir / "design_tokens.g.dart").is_file())

        sd_calls = self._calls("style-dictionary")
        self.assertEqual(len(sd_calls), 1)
        self.assertEqual(
            sd_calls[0]["args"],
            ["build", "--config", str(self.design / "style-dictionary.config.json")],
        )
        self.assertEqual(sd_calls[0]["cwd"], str(self.repo.root))
        self.assertFalse((self.design / "build").exists())
        self.assertEqual([c["tool"] for c in self.repo.log_entries()],
                         ["node", "style-dictionary", "node"])

    def test_missing_node_modules_restores_with_npm_ci(self) -> None:
        self.sd_bin.unlink()
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("node_modules missing — restoring from committed lockfile", result.stdout)
        npm_calls = self._calls("npm")
        self.assertEqual(len(npm_calls), 1)
        self.assertEqual(
            npm_calls[0]["args"],
            [
                "--prefix",
                str(self.design),
                "ci",
                "--no-audit",
                "--no-fund",
                "--silent",
            ],
        )
        self.assertEqual(npm_calls[0]["cwd"], str(self.repo.root))
        self.assertEqual(
            [c["tool"] for c in self.repo.log_entries()],
            ["npm", "node", "style-dictionary", "node"],
        )
        self.assertTrue(self.sd_bin.is_file())

    def test_missing_npm_fails_before_any_tool(self) -> None:
        only_node = self.repo.root / "only-node"
        only_node.mkdir()
        os.symlink(self.repo.bin_dir / "node", only_node / "node")
        result = self.repo.run_devtool(
            ["build-tokens"],
            extra_env={
                "PATH": str(only_node),
                "FAKE_SD_TEMPLATE": str(self.sd_template),
            },
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("build-tokens: ERROR: npm not found on PATH", result.stderr)
        self.assertEqual(self.repo.log_entries(), [])

    def test_missing_node_fails_before_any_tool(self) -> None:
        only_npm = self.repo.root / "only-npm"
        only_npm.mkdir()
        os.symlink(self.repo.bin_dir / "npm", only_npm / "npm")
        result = self.repo.run_devtool(
            ["build-tokens"],
            extra_env={
                "PATH": str(only_npm),
                "FAKE_SD_TEMPLATE": str(self.sd_template),
            },
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("build-tokens: ERROR: node not found on PATH", result.stderr)
        self.assertEqual(self.repo.log_entries(), [])

    def test_missing_token_source_fails(self) -> None:
        import shutil

        shutil.rmtree(self.design / "tokens")
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            f"build-tokens: ERROR: token source not found: {self.design / 'tokens'}",
            result.stderr,
        )
        self.assertEqual(self.repo.log_entries(), [])

    def test_validation_failure_stops_pipeline(self) -> None:
        result = self._run(
            FAKE_NODE_FAIL_MATCH="validate-tokens",
            FAKE_NODE_FAIL_EXIT="2",
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(
            [c["tool"] for c in self.repo.log_entries()], ["node"]
        )

    def test_style_dictionary_failure_stops_before_dart_artifact(self) -> None:
        result = self._run(FAKE_SD_FAIL="4")
        self.assertEqual(result.returncode, 4)
        self.assertEqual(
            [c["tool"] for c in self.repo.log_entries()],
            ["node", "style-dictionary"],
        )

    def test_dart_artifact_failure_skips_cleanup(self) -> None:
        result = self._run(
            FAKE_NODE_FAIL_MATCH="dart-artifact",
            FAKE_NODE_FAIL_EXIT="5",
        )
        self.assertEqual(result.returncode, 5)
        self.assertTrue((self.design / "build" / "design_tokens.flat.json").is_file())

    def test_npm_ci_failure_returns_status_and_skips_node(self) -> None:
        self.sd_bin.unlink()
        result = self._run(FAKE_NPM_FAIL="7")
        self.assertEqual(result.returncode, 7)
        self.assertEqual([c["tool"] for c in self.repo.log_entries()], ["npm"])
        self.assertNotIn("pinned 5.5.3", result.stdout)

    def test_help_prints_usage_and_runs_no_tool(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool build-tokens", result.stdout)
        self.assertIn("DESIGN_TOKENS_OUT_DIR", result.stdout)
        self.assertEqual(self.repo.log_entries(), [])

    def test_default_output_dir_is_used_when_env_unset(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            # Prove the env value reaches dart-artifact and that an unset
            # variable is passed through as unset (node's own default applies).
            result = self._run(cwd=Path(tmp))
        self.assertEqual(result.returncode, 0, result.stderr)
        nodes = self._calls("node")
        self.assertEqual(nodes[1]["design_tokens_out_dir"], "")
        self.assertTrue(
            (
                self.repo.root
                / "frontend-flutter"
                / "lib"
                / "design"
                / "gen"
                / "design_tokens.g.dart"
            ).is_file()
        )


if __name__ == "__main__":
    unittest.main()
