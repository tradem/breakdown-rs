# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool check-design-diagrams`` (issue #1116).

Drives the real devtool package against an isolated temporary repository with
fake ``java``/``curl``/``sha256sum`` executables; no PlantUML download, JVM or
real diagram compile is needed.
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_JAVA = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
content = ""
if args:
    try:
        content = Path(args[-1]).read_text(encoding="utf-8")
    except OSError:
        content = ""
entry = {"tool": "java", "cwd": os.getcwd(), "args": args, "content": content}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

print("fake-java stdout")
match = os.environ.get("FAKE_JAVA_FAIL_MATCH", "")
if match and match in content:
    print("fake-java syntax error", file=sys.stderr)
    sys.exit(int(os.environ.get("FAKE_JAVA_FAIL_EXIT", "1")))
sys.exit(int(os.environ.get("FAKE_JAVA_EXIT", "0")))
'''

FAKE_CURL = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
entry = {"tool": "curl", "cwd": os.getcwd(), "args": args}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

fail = os.environ.get("FAKE_CURL_FAIL", "")
if fail:
    print("fake-curl: network failure", file=sys.stderr)
    sys.exit(int(fail))

if "-o" in args:
    out = Path(args[args.index("-o") + 1])
    out.write_text(
        os.environ.get("FAKE_CURL_CONTENT", "fake-jar-bytes"), encoding="utf-8"
    )
sys.exit(0)
'''

FAKE_SHA256SUM = r'''#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
stdin_text = sys.stdin.read()
entry = {"tool": "sha256sum", "cwd": os.getcwd(), "args": args, "stdin": stdin_text}
with Path(os.environ["DEVTOOL_FAKE_LOG"]).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")

print("fake-sha256sum stdout")
sys.exit(int(os.environ.get("FAKE_SHA_EXIT", "0")))
'''


class DesignDiagramsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-diagrams-")
        self.addCleanup(self.repo.close)
        self.design = self.repo.root / "docs" / "design"
        self.design.mkdir(parents=True)
        write_executable(self.repo.bin_dir / "java", FAKE_JAVA)
        write_executable(self.repo.bin_dir / "curl", FAKE_CURL)
        write_executable(self.repo.bin_dir / "sha256sum", FAKE_SHA256SUM)
        self.jar = self.repo.root / "plantuml.jar"
        self.jar.write_text("fake jar", encoding="utf-8")

    def _write(self, relative: str, content: str) -> Path:
        path = self.repo.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def _run(
        self,
        *args: str,
        use_jar: bool = True,
        cwd: Path | None = None,
        **env: str,
    ):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        if use_jar:
            extra["PLANTUML_JAR"] = str(self.jar)
        extra.update(env)
        return self.repo.run_devtool(
            ["check-design-diagrams", *args],
            extra_env=extra,
            cwd=cwd or self.repo.scripts,
        )

    def _java_calls(self) -> list[dict[str, object]]:
        return self.repo.calls("java")

    def test_scans_docs_design_sorted_and_checks_all_blocks(self) -> None:
        self._write(
            "docs/design/b.md",
            "# B\n\n"
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n\n"
            "```plantuml\n@startuml\nC -> D\n@enduml\n```\n",
        )
        self._write(
            "docs/design/a.md",
            "```plantuml\n@startuml\nE -> F\n@enduml\n```\n",
        )
        self._write(
            "docs/design/sub/c.md",
            "  ```plantuml  \n  @startuml\n  G -> H\n  @enduml\n  ```  \n",
        )
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Checked 4 PlantUML block(s) in 3 file(s).", result.stdout)
        self.assertIn("OK: all PlantUML blocks compile.", result.stdout)
        self.assertNotIn("fake-java stdout", result.stdout + result.stderr)

        calls = self._java_calls()
        self.assertEqual(len(calls), 4)
        self.assertEqual(
            set(call["content"] for call in calls),
            {
                "@startuml\nA -> B\n@enduml\n",
                "@startuml\nC -> D\n@enduml\n",
                "@startuml\nE -> F\n@enduml\n",
                "  @startuml\n  G -> H\n  @enduml\n",
            },
        )
        for call in calls:
            args = call["args"]
            self.assertEqual(len(args), 4)
            self.assertEqual(
                args[:3],
                ["-jar", str(self.jar), "-checkonly"],
            )
            self.assertFalse(Path(args[3]).exists())

    def test_failure_reports_line_output_and_continues(self) -> None:
        path = self._write(
            "docs/design/bad.md",
            "line one\n"
            "```plantuml\n"
            "@startuml\n"
            "BROKEN -> X\n"
            "@enduml\n"
            "```\n"
            "```plantuml\n"
            "@startuml\n"
            "OK -> Y\n"
            "@enduml\n"
            "```\n",
        )
        result = self._run(
            FAKE_JAVA_FAIL_MATCH="BROKEN",
            FAKE_JAVA_FAIL_EXIT="1",
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            f"FAIL: {path}:2: PlantUML block does not compile", result.stderr
        )
        self.assertIn("fake-java syntax error", result.stderr)
        self.assertIn("fake-java stdout", result.stderr)
        self.assertIn("Checked 2 PlantUML block(s) in 1 file(s).", result.stdout)
        self.assertIn("1 block(s) failed -checkonly validation.", result.stderr)
        self.assertEqual(len(self._java_calls()), 2)

    def test_unterminated_fence_fails_without_running_java(self) -> None:
        path = self._write(
            "docs/design/unterminated.md",
            "intro\n```plantuml\n@startuml\nA -> B\n",
        )
        result = self._run()
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            f"error: {path}: unterminated ```plantuml fence (opened at line 2)",
            result.stderr,
        )
        self.assertEqual(self._java_calls(), [])

    def test_explicit_file_argument_accepts_paths_outside_docs_design(self) -> None:
        outside = self._write(
            "tmp/extra.md",
            "```plantuml\n@startuml\nX -> Y\n@enduml\n```\n",
        )
        result = self._run(str(outside))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Checked 1 PlantUML block(s) in 1 file(s).", result.stdout)
        self.assertEqual(len(self._java_calls()), 1)

    def test_missing_source_file_exits_two(self) -> None:
        missing = str(self.repo.root / "does-not-exist.md")
        result = self._run(missing)
        self.assertEqual(result.returncode, 2)
        self.assertIn(f"error: file not found: {missing}", result.stderr)
        self.assertEqual(self._java_calls(), [])

    def test_invalid_plantuml_jar_exits_two(self) -> None:
        bad = str(self.repo.root / "missing.jar")
        result = self._run(PLANTUML_JAR=bad)
        self.assertEqual(result.returncode, 2)
        self.assertIn(f"error: PLANTUML_JAR={bad} does not exist", result.stderr)
        self.assertEqual(self._java_calls(), [])

    def test_no_markdown_files_is_ok(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            f"No markdown files found under {self.design}; nothing to check.",
            result.stdout,
        )
        self.assertEqual(self._java_calls(), [])

    def test_existing_cache_jar_is_reused_without_curl(self) -> None:
        cache = self.repo.root / "cache"
        cache.mkdir()
        cached_jar = cache / "plantuml-1.2026.6.jar"
        cached_jar.write_text("cached jar", encoding="utf-8")
        self._write(
            "docs/design/screen.md",
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
        )
        result = self._run(use_jar=False, CI_CACHE_DIR=str(cache))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.repo.calls("curl"), [])
        self.assertEqual(
            self._java_calls()[0]["args"][:3],
            ["-jar", str(cached_jar), "-checkonly"],
        )

    def test_missing_cache_jar_downloads_verifies_and_moves(self) -> None:
        cache = self.repo.root / "cache-download"
        self._write(
            "docs/design/screen.md",
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
        )
        result = self._run(
            use_jar=False,
            CI_CACHE_DIR=str(cache),
            FAKE_CURL_CONTENT="downloaded-jar-bytes",
            FAKE_SHA_EXIT="0",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "Downloading PlantUML 1.2026.6 jar (SHA-256 verified)...",
            result.stdout,
        )
        curls = self.repo.calls("curl")
        self.assertEqual(len(curls), 1)
        curl_args = curls[0]["args"]
        self.assertEqual(
            curl_args[:5], ["-sSfL", "--retry", "2", "-o", curl_args[4]]
        )
        self.assertEqual(
            curl_args[-1],
            "https://github.com/plantuml/plantuml/releases/download/"
            "v1.2026.6/plantuml-1.2026.6.jar",
        )
        temp_path = Path(curl_args[4])
        self.assertFalse(temp_path.exists())
        checks = self.repo.calls("sha256sum")
        self.assertEqual(len(checks), 1)
        self.assertEqual(checks[0]["args"], ["-c", "--strict", "-"])
        self.assertIn("89948f14c93756c7a3fb7b69078ff37e8489fd79dd430c582b931e2f65358690",
                      checks[0]["stdin"])
        jar = cache / "plantuml-1.2026.6.jar"
        self.assertEqual(jar.read_text(encoding="utf-8"), "downloaded-jar-bytes")
        self.assertEqual(self._java_calls()[0]["args"][:3],
                         ["-jar", str(jar), "-checkonly"])

    def test_checksum_failure_removes_temp_and_never_moves_jar(self) -> None:
        cache = self.repo.root / "cache-bad-sha"
        self._write(
            "docs/design/screen.md",
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
        )
        result = self._run(
            use_jar=False,
            CI_CACHE_DIR=str(cache),
            FAKE_CURL_CONTENT="wrong bytes",
            FAKE_SHA_EXIT="1",
        )
        self.assertEqual(result.returncode, 1)
        self.assertFalse((cache / "plantuml-1.2026.6.jar").exists())
        self.assertEqual(self._java_calls(), [])
        temp_path = Path(self.repo.calls("curl")[0]["args"][4])
        self.assertFalse(temp_path.exists())

    def test_curl_failure_propagates_and_removes_temp(self) -> None:
        cache = self.repo.root / "cache-curl-fail"
        self._write(
            "docs/design/screen.md",
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
        )
        result = self._run(
            use_jar=False,
            CI_CACHE_DIR=str(cache),
            FAKE_CURL_FAIL="22",
        )
        self.assertEqual(result.returncode, 22)
        self.assertFalse((cache / "plantuml-1.2026.6.jar").exists())
        self.assertEqual(self._java_calls(), [])
        temp_path = Path(self.repo.calls("curl")[0]["args"][4])
        self.assertFalse(temp_path.exists())

    def test_missing_java_reports_block_failure(self) -> None:
        empty_bin = self.repo.root / "empty-bin"
        empty_bin.mkdir()
        self._write(
            "docs/design/screen.md",
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
        )
        result = self._run(PATH=str(empty_bin))
        self.assertEqual(result.returncode, 1)
        self.assertIn("PlantUML block does not compile", result.stderr)
        self.assertIn("java: command not found", result.stderr)

    def test_help_prints_usage_and_runs_no_tool(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool check-design-diagrams", result.stdout)
        self.assertIn("PLANTUML_JAR", result.stdout)
        self.assertEqual(self._java_calls(), [])

    def test_invocation_is_cwd_independent_for_default_scan(self) -> None:
        self._write(
            "docs/design/screen.md",
            "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
        )
        elsewhere = self.repo.root / "elsewhere"
        elsewhere.mkdir()
        result = self._run(cwd=elsewhere)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self._java_calls()), 1)
        self.assertIn("Checked 1 PlantUML block(s) in 1 file(s).", result.stdout)


if __name__ == "__main__":
    unittest.main()
