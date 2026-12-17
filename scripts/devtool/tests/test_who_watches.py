# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool who-watches`` (issue #1116).

Uses fake codebase-memory CLI and rg binaries plus a fixture Dart file to test
project resolution, graph lookups/inbound edges and the comment-aware match
filter without any index or network.
"""

from __future__ import annotations

import json
import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_CBMEM = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "cbmem", "args": args, "cwd": os.getcwd()}) + "\n")

if "list_projects" in args:
    print(os.environ.get("FAKE_LIST_PROJECTS", '{"projects":[]}'))
    sys.exit(int(os.environ.get("FAKE_LIST_EXIT", "0")))
if "search_graph" in args:
    payload = json.loads(args[-1])
    query = payload.get("query", "")
    failures = [name for name in os.environ.get("FAKE_SEARCH_FAIL", "").split(",") if name]
    if query in failures:
        sys.exit(int(os.environ.get("FAKE_SEARCH_FAIL_EXIT", "1")))
    responses = json.loads(os.environ.get("FAKE_SEARCH_RESPONSES", "{}"))
    print(json.dumps(responses.get(query, {})))
    sys.exit(0)
if "trace_path" in args:
    print(os.environ.get("FAKE_TRACE", "{}"))
    sys.exit(0)
sys.exit(0)
'''

FAKE_RG = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"tool": "rg", "args": args, "cwd": os.getcwd()}) + "\n")
pattern = args[-2] if len(args) >= 2 else ""
if "watch|listen" in pattern:
    sys.stdout.write(os.environ.get("FAKE_RG_OBSERVER", ""))
else:
    sys.stdout.write(os.environ.get("FAKE_RG_READ", ""))
sys.exit(int(os.environ.get("FAKE_RG_EXIT", "0")))
'''

FAKE_SLEEP = None  # noqa: F841


class WhoWatchesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-who-watches-")
        self.addCleanup(self.repo.close)
        self.bin = self.repo.bin_dir / "codebase-memory-mcp"
        write_executable(self.bin, FAKE_CBMEM)
        write_executable(self.repo.bin_dir / "rg", FAKE_RG)
        self.lib = self.repo.root / "lib"
        self.lib.mkdir()

    def _run(self, *args: str, cwd: Path | None = None, **env: str):
        extra = {
            "PYTHONPATH": str(self.repo.scripts),
            "CODEBASE_MEMORY_BIN": str(self.bin),
        }
        extra.update(env)
        return self.repo.run_devtool(
            ["who-watches", *args], extra_env=extra, cwd=cwd or self.repo.root
        )

    def _calls(self, tool: str) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.repo.log_entries()
            if entry.get("tool") == tool
        ]

    def _project_response(self, *entries: tuple[str, str]) -> str:
        return json.dumps(
            {"projects": [{"name": n, "root_path": p} for n, p in entries]}
        )

    # -- usage -------------------------------------------------------------
    def test_no_args_exits_two_and_help_exits_zero(self) -> None:
        empty = self._run()
        self.assertEqual(empty.returncode, 2)
        self.assertIn("Usage: devtool who-watches", empty.stdout)
        help_result = self._run("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("CODEBASE_MEMORY_PROJECT", help_result.stdout)
        self.assertEqual(self._calls("cbmem"), [])
        self.assertEqual(self._calls("rg"), [])

    def test_missing_binary_exits_one(self) -> None:
        result = self._run("fooProvider", CODEBASE_MEMORY_BIN="missing-bin")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "who-watches: 'missing-bin' not found — set CODEBASE_MEMORY_BIN or "
            "install codebase-memory-mcp",
            result.stderr,
        )

    # -- project resolution ------------------------------------------------
    def test_project_derived_from_longest_containing_root(self) -> None:
        projects = self._project_response(
            ("tmp", "/tmp"),
            ("exact", str(self.repo.root)),
            ("child", str(self.repo.root / "lib")),
        )
        result = self._run("fooProvider", FAKE_LIST_PROJECTS=projects)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("== graph (codebase-memory · exact) ==", result.stdout)
        calls = self._calls("cbmem")
        self.assertEqual(
            calls[0]["args"],
            ["cli", "--quiet", "list_projects", '{"format":"json"}'],
        )
        self.assertEqual(calls[0]["cwd"], str(self.repo.root))

    def test_explicit_project_skips_list_projects(self) -> None:
        result = self._run(
            "fooProvider",
            CODEBASE_MEMORY_PROJECT="explicit-proj",
            FAKE_LIST_PROJECTS='{"projects":[]}',
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("== graph (codebase-memory · explicit-proj) ==", result.stdout)
        list_calls = [
            c for c in self._calls("cbmem") if "list_projects" in c["args"]
        ]
        self.assertEqual(list_calls, [])

    def test_no_project_exits_one(self) -> None:
        result = self._run("fooProvider", FAKE_LIST_PROJECTS='{"projects":[]}')
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            f"who-watches: no codebase-memory project contains {self.repo.root} "
            "(is the index built?)",
            result.stderr,
        )
        self.assertNotIn("== graph", result.stdout)

    # -- graph lookup / inbound -------------------------------------------
    def test_graph_hits_and_inbound_edges(self) -> None:
        search = {
            "foo": {
                "cols": ["qn", "label", "file", "lines"],
                "rows": [
                    ["pkg.foo", "Function", "lib/a.dart", "10-12"],
                    ["pkg.other", "Function", "lib/b.dart", "3"],
                    ["pkg.foo", "Function", "lib/a.g.dart", "1-2"],
                    ["pkg.foo", "Function", "lib/a.freezed.dart", "4"],
                ],
            },
            "Foo": {
                "cols": ["qn", "label", "file", "lines"],
                "rows": [["pkg.Foo", "Class", "lib/class.dart", "3"]],
            },
        }
        trace = {
            "callers": {
                "groups": [
                    {
                        "qn_prefix": "pkg.SomeController",
                        "rows": [["build"], ["dispose"]],
                    },
                    {
                        "qn_prefix": "pkg.otherProvider",
                        "rows": [["ignored"]],
                    },
                ]
            }
        }
        result = self._run(
            "fooProvider",
            FAKE_LIST_PROJECTS=self._project_response(("exact", str(self.repo.root))),
            FAKE_SEARCH_RESPONSES=json.dumps(search),
            FAKE_TRACE=json.dumps(trace),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("  - foo (Function) lib/a.dart:10", result.stdout)
        self.assertNotIn("pkg.other", result.stdout)
        self.assertNotIn("a.g.dart", result.stdout)
        self.assertNotIn("a.freezed.dart", result.stdout)
        self.assertIn("  - Foo (Class) lib/class.dart:3", result.stdout)
        self.assertIn(
            "  inbound call edges: SomeController.build, "
            "SomeController.dispose",
            result.stdout,
        )
        self.assertNotIn("ignored", result.stdout)
        queries = [
            json.loads(call["args"][-1])["query"]
            for call in self._calls("cbmem")
            if "search_graph" in call["args"]
        ]
        self.assertEqual(queries, ["foo", "Foo", "fooProvider"])
        trace_payload = json.loads(
            [c for c in self._calls("cbmem") if "trace_path" in c["args"]][0][
                "args"
            ][-1]
        )
        self.assertEqual(
            trace_payload,
            {
                "project": "exact",
                "function_name": "foo",
                "direction": "inbound",
                "limit": 20,
                "format": "json",
            },
        )

    def test_failed_lookups_are_reported_not_treated_as_empty(self) -> None:
        result = self._run(
            "fooProvider",
            CODEBASE_MEMORY_PROJECT="p",
            FAKE_SEARCH_FAIL="foo",
            FAKE_SEARCH_RESPONSES="{}",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "  (lookup failed for: foo — the index may be stale or the CLI",
            result.stdout,
        )
        self.assertIn(
            "   unavailable; run task dev:check-graph-freshness before concluding",
            result.stdout,
        )
        self.assertIn("   that no such symbol exists)", result.stdout)

    def test_hits_plus_failed_lookup_prints_cross_check_line(self) -> None:
        search = {
            "Foo": {
                "cols": ["qn", "label", "file", "lines"],
                "rows": [["pkg.Foo", "Class", "lib/class.dart", "3"]],
            }
        }
        result = self._run(
            "fooProvider",
            CODEBASE_MEMORY_PROJECT="p",
            FAKE_SEARCH_FAIL="foo",
            FAKE_SEARCH_RESPONSES=json.dumps(search),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("  - Foo (Class) lib/class.dart:3", result.stdout)
        self.assertIn(
            "  (lookup failed for: foo — cross-check manually)", result.stdout
        )

    def test_no_hits_prints_no_definition_hint(self) -> None:
        result = self._run(
            "foo",
            CODEBASE_MEMORY_PROJECT="p",
            FAKE_SEARCH_RESPONSES="{}",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "  (no definition named foo / Foo — try the hand-written family",
            result.stdout,
        )
        self.assertIn(
            "   name, or check freshness: task dev:check-graph-freshness)",
            result.stdout,
        )
        queries = [
            json.loads(call["args"][-1])["query"]
            for call in self._calls("cbmem")
            if "search_graph" in call["args"]
        ]
        self.assertEqual(queries, ["foo", "Foo", "foo"])

    # -- rg + comment filter ----------------------------------------------
    def test_comments_are_filtered_and_multiline_continuations_indented(self) -> None:
        content = (
            "void f() {\n"
            "  ref.watch(fooProvider);\n"
            "  // ref.watch(fooProvider);\n"
            "  /* ref.watch(fooProvider); */\n"
            '  String s = "// ref.watch(fooProvider);";\n'
            "  ref.watch(\n"
            "    fooProvider,\n"
            "  );\n"
            "}\n"
        )
        path = self.lib / "a.dart"
        path.write_text(content, encoding="utf-8")
        data = content.encode("utf-8")

        def record(line_number: int, line_text: str, offset: int) -> dict:
            return {
                "type": "match",
                "data": {
                    "path": {"text": "lib/a.dart"},
                    "lines": {"text": line_text},
                    "line_number": line_number,
                    "absolute_offset": offset,
                    "submatches": [{"start": 0}],
                },
            }

        offset2 = data.index(b"ref.watch", data.index(b"\n") + 1)
        offset3 = data.index(b"ref.watch", data.index(b"// ref.watch"))
        offset4 = data.index(b"ref.watch", data.index(b"/* ref.watch"))
        offset5 = data.index(b"ref.watch", data.index(b'String s = "// ref.watch'))
        offset6 = data.index(b"ref.watch", data.index(b"  ref.watch(\n"))
        observer_records = [
            record(2, "  ref.watch(fooProvider);\n", offset2),
            record(3, "  // ref.watch(fooProvider);\n", offset3),
            record(4, "  /* ref.watch(fooProvider); */\n", offset4),
            record(5, '  String s = "// ref.watch(fooProvider);";\n', offset5),
            record(6, "  ref.watch(\n    fooProvider,\n  );\n", offset6),
        ]
        # File has no ref.read; append a line and compute its byte offset.
        content2 = content + "  ref.read(fooProvider);\n"
        path.write_text(content2, encoding="utf-8")
        data2 = content2.encode("utf-8")
        read_offset = data2.index(b"ref.read")
        read_records = [
            record(10, "  ref.read(fooProvider);\n", read_offset)
        ]
        result = self._run(
            "fooProvider",
            CODEBASE_MEMORY_PROJECT="p",
            FAKE_RG_OBSERVER="\n".join(json.dumps(r) for r in observer_records) + "\n",
            FAKE_RG_READ="\n".join(json.dumps(r) for r in read_records) + "\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("lib/a.dart:2:ref.watch(fooProvider);", result.stdout)
        self.assertNotIn("lib/a.dart:3:", result.stdout)
        self.assertNotIn("lib/a.dart:4:", result.stdout)
        self.assertIn(
            'lib/a.dart:5:String s = "// ref.watch(fooProvider);";', result.stdout
        )
        self.assertIn("lib/a.dart:6:ref.watch(", result.stdout)
        self.assertIn("  fooProvider,", result.stdout)
        self.assertIn("  );", result.stdout)
        self.assertIn(
            "== observers (ref.watch / ref.listen — these SUBSCRIBE) ==",
            result.stdout,
        )
        self.assertIn(
            "== non-subscribing accesses (ref.read — NOT observers) ==",
            result.stdout,
        )
        self.assertIn("lib/a.dart:10:ref.read(fooProvider);", result.stdout)
        self.assertIn(
            "Both answers together are the answer: the graph names the symbol "
            "and the",
            result.stdout,
        )
        rg_calls = self._calls("rg")
        self.assertEqual(len(rg_calls), 2)
        self.assertEqual(
            rg_calls[0]["args"],
            [
                "--json",
                "-U",
                "-g",
                "!*.g.dart",
                "-g",
                "!vendor/**",
                "-g",
                "!build/**",
                r"ref\.(watch|listen)\(\s*fooProvider\b",
                ".",
            ],
        )
        self.assertEqual(rg_calls[0]["cwd"], str(self.repo.root))
        self.assertEqual(rg_calls[1]["args"][-2:], [r"ref\.read\(\s*fooProvider\b", "."])

    def test_search_path_is_forwarded_to_rg(self) -> None:
        result = self._run(
            "fooProvider",
            "frontend-flutter/lib",
            CODEBASE_MEMORY_PROJECT="p",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._calls("rg")[0]["args"][-1], "frontend-flutter/lib"
        )

    def test_invocation_is_cwd_independent(self) -> None:
        elsewhere = self.repo.root / "elsewhere"
        elsewhere.mkdir()
        result = self._run(
            "fooProvider",
            CODEBASE_MEMORY_PROJECT="p",
            cwd=elsewhere,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._calls("rg")[0]["cwd"], str(self.repo.root))


if __name__ == "__main__":
    unittest.main()
