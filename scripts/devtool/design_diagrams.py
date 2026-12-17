# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool check-design-diagrams`` — validate fenced PlantUML blocks.

Python replacement for ``scripts/check-design-diagrams.sh``. Extracts every
fenced ``plantuml`` block from the design Markdown files, writes each block to
a temp file and runs ``plantuml -checkonly`` (via ``java -jar``). Exits
non-zero on the first failure, printing the source file, line number and the
PlantUML error output.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Sequence

PLANTUML_VERSION = "1.2026.6"
PLANTUML_SHA256 = "89948f14c93756c7a3fb7b69078ff37e8489fd79dd430c582b931e2f65358690"
PLANTUML_URL = (
    "https://github.com/plantuml/plantuml/releases/download/"
    f"v{PLANTUML_VERSION}/plantuml-{PLANTUML_VERSION}.jar"
)

OPEN_FENCE = re.compile(r"^\s*```plantuml\s*$")
CLOSE_FENCE = re.compile(r"^\s*```\s*$")

USAGE = """Usage: devtool check-design-diagrams [--help] [FILE ...]

Validate every fenced PlantUML block in the design documentation.

With no FILE arguments, scans all Markdown files under docs/design/.
Environment:
  PLANTUML_JAR   use an existing plantuml.jar directly (skips download/verify)
  CI_CACHE_DIR   cache directory for the downloaded jar (default: .cache)

PlantUML provisioning is pinned to version 1.2026.6 with SHA-256 verification.
Exit codes: 0 ok; 1 PlantUML/validation failure; 2 missing JAR or source file.
"""


class _Stop(Exception):
    def __init__(self, status: int) -> None:
        super().__init__(status)
        self.status = status


class DesignDiagramsRunner:
    def __init__(self, repo_root: Path) -> None:
        self.repo_root = repo_root.resolve()
        self.scan_dir = self.repo_root / "docs" / "design"
        self.env = dict(os.environ)

    def _run(self, argv: Sequence[str], **kwargs: object) -> int:
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                env=self.env,
                check=False,
                **kwargs,
            )
        except FileNotFoundError:
            return 127
        except OSError:
            return 126
        return int(result.returncode)

    def _verify_checksum(self, path: str) -> int:
        line = f"{PLANTUML_SHA256}  {path}\n"
        try:
            result = subprocess.run(
                ["sha256sum", "-c", "--strict", "-"],
                input=line,
                text=True,
                env=self.env,
                stdout=subprocess.DEVNULL,
                check=False,
            )
        except FileNotFoundError:
            return 127
        except OSError:
            return 126
        return int(result.returncode)

    def _resolve_jar(self) -> str:
        explicit = self.env.get("PLANTUML_JAR", "")
        if explicit:
            if not Path(explicit).is_file():
                print(f"error: PLANTUML_JAR={explicit} does not exist", file=sys.stderr)
                raise _Stop(2)
            return explicit

        cache_dir = self.env.get("CI_CACHE_DIR") or str(
            self.repo_root / ".cache"
        )
        cache_path = Path(cache_dir)
        try:
            cache_path.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            print(f"error: could not create cache directory {cache_dir}: {exc}", file=sys.stderr)
            raise _Stop(1)
        jar = str(cache_path / f"plantuml-{PLANTUML_VERSION}.jar")
        if Path(jar).is_file():
            return jar

        print(
            f"Downloading PlantUML {PLANTUML_VERSION} jar (SHA-256 verified)..."
        )
        fd, tmp = tempfile.mkstemp(prefix="plantuml-")
        os.close(fd)
        try:
            status = self._run(
                [
                    "curl",
                    "-sSfL",
                    "--retry",
                    "2",
                    "-o",
                    tmp,
                    PLANTUML_URL,
                ]
            )
            if status != 0:
                raise _Stop(status)
            status = self._verify_checksum(tmp)
            if status != 0:
                raise _Stop(status)
            os.replace(tmp, jar)
            tmp = ""
        finally:
            if tmp:
                try:
                    os.unlink(tmp)
                except OSError:
                    pass
        return jar

    def _collect_files(self, args: Sequence[str]) -> list[str]:
        if args:
            return list(args)
        if not self.scan_dir.is_dir():
            return []
        files: list[str] = []
        for root, dirs, names in os.walk(self.scan_dir):
            dirs.sort()
            for name in names:
                if not name.endswith(".md"):
                    continue
                full = os.path.join(root, name)
                if os.path.islink(full) or not os.path.isfile(full):
                    continue
                files.append(full)
        files.sort()
        return files

    @staticmethod
    def _read_lines(file_path: str) -> list[str]:
        data = Path(file_path).read_bytes()
        if not data:
            return []
        parts = data.split(b"\n")
        if parts and parts[-1] == b"":
            parts = parts[:-1]
        return [part.decode("utf-8", errors="replace") for part in parts]

    def _extract_blocks(
        self, file_path: str
    ) -> tuple[list[tuple[int, list[str]]], int | None]:
        blocks: list[tuple[int, list[str]]] = []
        lines: list[str] = []
        in_block = False
        startline = 0
        for lineno, line in enumerate(self._read_lines(file_path), 1):
            if not in_block and OPEN_FENCE.match(line):
                in_block = True
                startline = lineno
                lines = []
            elif in_block and CLOSE_FENCE.match(line):
                in_block = False
                blocks.append((startline, lines))
                lines = []
            elif in_block:
                lines.append(line)
        if in_block:
            return blocks, startline
        return blocks, None

    def _check_file(
        self,
        file_path: str,
        jar: str,
        tmpdir: str,
        counters: list[int],
    ) -> None:
        if not os.path.isfile(file_path):
            print(f"error: file not found: {file_path}", file=sys.stderr)
            raise _Stop(2)
        try:
            blocks, unclosed = self._extract_blocks(file_path)
        except OSError as exc:
            print(f"error: could not read {file_path}: {exc}", file=sys.stderr)
            raise _Stop(1)
        if unclosed is not None:
            print(
                f"error: {file_path}: unterminated ```plantuml fence "
                f"(opened at line {unclosed})",
                file=sys.stderr,
            )
            raise _Stop(1)
        counters[0] += len(blocks)
        for index, (startline, lines) in enumerate(blocks, 1):
            block_path = os.path.join(tmpdir, f"{index}.puml")
            content = "".join(line + "\n" for line in lines)
            Path(block_path).write_text(content, encoding="utf-8")
            try:
                result = subprocess.run(
                    [
                        "java",
                        "-jar",
                        jar,
                        "-checkonly",
                        block_path,
                    ],
                    env=self.env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    check=False,
                )
                err = result.stdout.decode("utf-8", errors="replace")
                status = int(result.returncode)
            except FileNotFoundError:
                err = "java: command not found"
                status = 127
            except OSError as exc:
                err = str(exc)
                status = 126
            if status != 0:
                counters[1] += 1
                print(
                    f"FAIL: {file_path}:{startline}: PlantUML block does not "
                    "compile",
                    file=sys.stderr,
                )
                sys.stderr.write(err.rstrip("\n") + "\n")

    def _check(self, args: Sequence[str]) -> int:
        jar = self._resolve_jar()
        files = self._collect_files(args)
        if not files:
            print(
                f"No markdown files found under {self.scan_dir}; nothing to "
                "check."
            )
            return 0

        counters = [0, 0]  # blocks_total, failures
        with tempfile.TemporaryDirectory(
            prefix="check-design-diagrams."
        ) as tmpdir:
            for file_path in files:
                self._check_file(file_path, jar, tmpdir, counters)

        print(
            f"Checked {counters[0]} PlantUML block(s) in {len(files)} file(s)."
        )
        if counters[1] > 0:
            print(
                f"{counters[1]} block(s) failed -checkonly validation.",
                file=sys.stderr,
            )
            return 1
        print("OK: all PlantUML blocks compile.")
        return 0

    def run(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            sys.stdout.write(USAGE)
            return 0
        try:
            return self._check(args)
        except _Stop as stop:
            return stop.status


def run(args: Sequence[str], repo_root: Path) -> int:
    return DesignDiagramsRunner(repo_root).run(args)
