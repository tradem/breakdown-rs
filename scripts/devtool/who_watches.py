# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool who-watches`` — answer "who observes this Riverpod provider?".

Python replacement for ``scripts/who-watches.sh``. Combines the
codebase-memory graph (definition/family and inbound call edges) with
comment-aware `rg` call-site search for `ref.watch/ref.listen` (observers) and
`ref.read` (one-shot accesses).
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Sequence

DEFAULT_BIN = "codebase-memory-mcp"

USAGE = """Usage: devtool who-watches PROVIDER [SEARCH_PATH]

Answer "who observes this Riverpod provider?" in one call.

  1. the graph: the provider's definition(s)/family and inbound call edges;
  2. text search: ref.watch/ref.listen call sites (the observer set) and
     ref.read accesses, with commented-out matches filtered out.

SEARCH_PATH defaults to `.` (relative to the repo root).

Env:
  CODEBASE_MEMORY_BIN      binary to call (default: codebase-memory-mcp)
  CODEBASE_MEMORY_PROJECT  project name override (default: derived)
"""


def in_comment(src: bytes, offset: int) -> bool:
    """True when `offset` sits inside a `//` or `/* */` comment."""
    i = 0
    n = min(offset, len(src))
    state: object = None
    depth = 0
    while i < n:
        c = src[i : i + 1]
        if state is None:
            if c == b"/" and src[i + 1 : i + 2] == b"/":
                state = "line"
                i += 2
                continue
            if c == b"/" and src[i + 1 : i + 2] == b"*":
                state = "block"
                depth = 1
                i += 2
                continue
            if c in (b"'", b'"'):
                if src[i : i + 3] == c * 3:
                    state = c * 3
                    i += 3
                    continue
                state = c
                i += 1
                continue
            i += 1
            continue
        if state == "line":
            if c == b"\n":
                state = None
            i += 1
            continue
        if state == "block":
            if c == b"/" and src[i + 1 : i + 2] == b"*":
                depth += 1
                i += 2
                continue
            if c == b"*" and src[i + 1 : i + 2] == b"/":
                depth -= 1
                i += 2
                if depth == 0:
                    state = None
                continue
            i += 1
            continue
        # Inside a string literal.
        if c == b"\\" and len(state) == 1:
            i += 2
            continue
        if src[i : i + len(state)] == state:
            i += len(state)
            state = None
            continue
        i += 1
    return state in ("line", "block")


def comment_filter(
    output: str, root: str, limit: int
) -> None:
    cache: dict[str, bytes | None] = {}
    kept = 0
    for raw in output.splitlines():
        raw = raw.strip()
        if not raw:
            continue
        try:
            record = json.loads(raw)
        except ValueError:
            continue
        if record.get("type") != "match":
            continue
        data = record.get("data") or {}
        path = (data.get("path") or {}).get("text") or ""
        offset = data.get("absolute_offset") or 0
        submatches = data.get("submatches") or []
        if submatches:
            offset += submatches[0].get("start") or 0
        line_number = data.get("line_number") or 0
        text = ((data.get("lines") or {}).get("text") or "").rstrip("\n")
        if not path:
            continue
        full_path = path if os.path.isabs(path) else os.path.join(root, path)
        if full_path not in cache:
            try:
                with open(full_path, "rb") as handle:
                    cache[full_path] = handle.read()
            except OSError:
                cache[full_path] = None
        source = cache[full_path]
        if source is not None and in_comment(source, offset):
            continue
        first, _, rest = text.partition("\n")
        print("%s:%s:%s" % (path, line_number, first.strip()))
        for line in rest.splitlines():
            if line.strip():
                print("  " + line.strip())
        kept += 1
        if limit and kept >= limit:
            break


class WhoWatchesRunner:
    def __init__(self, repo_root: Path) -> None:
        self.fallback_root = repo_root.resolve()
        self.env = dict(os.environ)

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
        return self.env.get("CODEBASE_MEMORY_BIN") or DEFAULT_BIN

    def _find_bin(self) -> str | None:
        binary = self._bin()
        if os.path.sep in binary or (os.path.altsep and os.path.altsep in binary):
            if os.path.isfile(binary) and os.access(binary, os.X_OK):
                return binary
            return None
        return shutil.which(binary, path=self.env.get("PATH", ""))

    def _run_capture(
        self, argv: Sequence[str], root: str, *, capture: bool = True
    ) -> tuple[int, bytes]:
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                cwd=root,
                env=self.env,
                stdout=subprocess.PIPE if capture else subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except FileNotFoundError:
            return 127, b""
        except OSError:
            return 126, b""
        return int(result.returncode), result.stdout or b""

    @staticmethod
    def _parse_project(payload_text: str, root: str) -> str:
        try:
            payload = json.loads(payload_text)
        except (ValueError, TypeError):
            return ""

        def contains(directory: str, root_path: str) -> bool:
            root_path = root_path.rstrip("/")
            return directory == root_path or directory.startswith(root_path + "/")

        matches = [
            project
            for project in payload.get("projects", [])
            if isinstance(project.get("root_path"), str)
            and contains(root, project["root_path"])
        ]
        matches.sort(key=lambda project: len(project["root_path"]), reverse=True)
        return matches[0]["name"] if matches else ""

    def _resolve_project(self, root: str) -> str:
        project = self.env.get("CODEBASE_MEMORY_PROJECT", "")
        if project:
            return project
        _, out = self._run_capture(
            [self._bin(), "cli", "--quiet", "list_projects", '{"format":"json"}'],
            root,
        )
        return self._parse_project(out.decode("utf-8", errors="replace"), root)

    def _search_graph(
        self, root: str, project: str, symbol: str
    ) -> tuple[bool, list[str]]:
        payload = (
            '{"project":"' + project + '","query":"' + symbol
            + '","limit":40,"format":"json"}'
        )
        status, out = self._run_capture(
            [self._bin(), "cli", "--quiet", "search_graph", payload], root
        )
        if status != 0:
            return False, []
        try:
            response = json.loads(out.decode("utf-8", errors="replace"))
        except ValueError:
            return True, []
        cols = response.get("cols") or []
        rows = response.get("rows") or []
        hits: list[str] = []
        for row in rows:
            record = dict(zip(cols, row))
            qn = str(record.get("qn") or "")
            file_name = str(record.get("file") or "")
            if not file_name or not qn.rsplit(".", 1)[-1] == symbol:
                continue
            if file_name.endswith(".g.dart") or file_name.endswith(".freezed.dart"):
                continue
            lines = str(record.get("lines") or "").split("-")[0]
            hits.append(
                "  - %s (%s) %s:%s"
                % (symbol, record.get("label"), file_name, lines)
            )
        return True, hits[:3]

    def _trace_inbound(self, root: str, project: str, family: str) -> str:
        payload = (
            '{"project":"' + project + '","function_name":"' + family
            + '","direction":"inbound","limit":20,"format":"json"}'
        )
        _, out = self._run_capture(
            [self._bin(), "cli", "--quiet", "trace_path", payload], root
        )
        try:
            response = json.loads(out.decode("utf-8", errors="replace"))
        except ValueError:
            return ""
        groups = (response.get("callers") or {}).get("groups") or []
        names: list[str] = []
        for group in groups:
            owner = (group.get("qn_prefix") or "").rsplit(".", 1)[-1]
            if owner.endswith("Provider"):
                continue
            for row in group.get("rows") or []:
                names.append(
                    "%s.%s" % (owner, row[0]) if owner else str(row[0])
                )
        return ", ".join(names[:6]) + (" …" if len(names) > 6 else "")

    def _run_rg(self, root: str, pattern: str, search_path: str) -> str:
        status, out = self._run_capture(
            [
                "rg",
                "--json",
                "-U",
                "-g",
                "!*.g.dart",
                "-g",
                "!vendor/**",
                "-g",
                "!build/**",
                pattern,
                search_path,
            ],
            root,
        )
        if status == 126 or status == 127:
            return ""
        return out.decode("utf-8", errors="replace")

    def _run(self, args: Sequence[str]) -> int:
        if not args:
            sys.stdout.write(USAGE)
            return 2
        if args[0] in ("-h", "--help"):
            sys.stdout.write(USAGE)
            return 0

        provider = args[0]
        search_path = args[1] if len(args) > 1 else "."
        if self._find_bin() is None:
            print(
                f"who-watches: '{self._bin()}' not found — set "
                "CODEBASE_MEMORY_BIN or install codebase-memory-mcp",
                file=sys.stderr,
            )
            return 1

        root = self._root()
        if not os.path.isdir(root):
            return 1

        project = self._resolve_project(root)
        if not project:
            print(
                f"who-watches: no codebase-memory project contains {root} "
                "(is the index built?)",
                file=sys.stderr,
            )
            return 1

        family = (
            provider[:-len("Provider")]
            if provider.endswith("Provider")
            else provider
        )
        if family and "a" <= family[0] <= "z":
            pascal = family[0].upper() + family[1:]
        else:
            pascal = family

        print(f"== graph (codebase-memory · {project}) ==")
        failed: list[str] = []
        graph_hits: list[str] = []
        for symbol in (family, pascal, provider):
            ok, hits = self._search_graph(root, project, symbol)
            if not ok:
                failed.append(symbol)
                continue
            graph_hits.extend(hits)
        graph_hits = sorted(set(graph_hits))[:6]
        failed_text = " ".join(sorted(set(failed)))
        if graph_hits:
            for line in graph_hits:
                print(line)
            if failed_text:
                print(
                    f"  (lookup failed for: {failed_text} — cross-check "
                    "manually)"
                )
        elif failed_text:
            print(
                f"  (lookup failed for: {failed_text} — the index may be stale "
                "or the CLI"
            )
            print(
                "   unavailable; run task dev:check-graph-freshness before "
                "concluding"
            )
            print("   that no such symbol exists)")
        else:
            print(
                f"  (no definition named {family} / {pascal} — try the "
                "hand-written family"
            )
            print(
                "   name, or check freshness: task dev:check-graph-freshness)"
            )

        inbound = self._trace_inbound(root, project, family)
        if inbound:
            print(f"  inbound call edges: {inbound}")

        print()
        print("== observers (ref.watch / ref.listen — these SUBSCRIBE) ==")
        observer_output = self._run_rg(
            root,
            rf"ref\.(watch|listen)\(\s*{provider}\b",
            search_path,
        )
        comment_filter(observer_output, root, 40)

        print()
        print("== non-subscribing accesses (ref.read — NOT observers) ==")
        read_output = self._run_rg(
            root,
            rf"ref\.read\(\s*{provider}\b",
            search_path,
        )
        comment_filter(read_output, root, 20)

        print()
        print(
            "Both answers together are the answer: the graph names the symbol "
            "and the"
        )
        print(
            "edges it models; the ref.watch/ref.listen call sites above are "
            "the observer"
        )
        print("set, the ref.read lines are one-shot accesses.")
        return 0

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return WhoWatchesRunner(repo_root).run(args)
