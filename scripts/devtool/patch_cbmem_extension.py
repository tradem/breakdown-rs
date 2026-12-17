# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool patch-cbmem-extension`` — patch generated cbmem.ts project arg.

Python replacement for ``scripts/patch-cbmem-extension.sh``. Makes ``project``
OPTIONAL in the generated codebase-memory pi extension, defaulting to the
indexed project that contains the session cwd. Re-running is a no-op.

Usage:
  devtool patch-cbmem-extension              apply (idempotent)
  devtool patch-cbmem-extension --check      exit 0 patched, 1 not, 2 unsupported
  devtool patch-cbmem-extension --dry-run    report what would change

Env: PI_CODING_AGENT_DIR (default: ~/.pi/agent)
"""

from __future__ import annotations

import os
import re
import sys
from typing import Sequence

USAGE = """Usage: devtool patch-cbmem-extension [--check] [--dry-run] [--help]

Make `project` OPTIONAL in the generated codebase-memory pi extension
($PI_CODING_AGENT_DIR/extensions/cbmem.ts, default ~/.pi/agent), defaulting to
the indexed project that contains the session cwd. Re-running is a no-op.

  --check      exit 0 patched, 1 not patched, 2 unsupported
  --dry-run    report what would change without writing
  -h, --help   show this help

Exit codes: 0 patched/applied, 1 not patched (--check), 2 anchor missing or
generated file absent (refuse to half-patch).
"""

MARKER = "// breakdown-rs: project default (scripts/patch-cbmem-extension.sh)"
CALL_ANCHOR = "async function call(tool, args, signal) {"
SCHEMA_RE = re.compile(r"(?<![\w.$])project: Type\.String\(\)")
NO_DEFAULT = {"delete_project"}

HELPERS = r"""// breakdown-rs: project default (scripts/patch-cbmem-extension.sh)
// `codebase-memory-mcp` generates this file and declares `project` as required
// on every project-scoped tool. pi validates arguments BEFORE any `tool_call`
// hook runs, so the value cannot be supplied by an extension-side hook — it is
// made optional here and resolved from the session cwd instead.
const PROJECT_TOOLS = new Set([
__PROJECT_TOOLS__
]);

/** `project` for every scoped tool: optional, resolved from the session cwd. */
function projectArg() {
  return Type.Optional(Type.String({
    description: 'Indexed project name. Omit it: the project containing the session cwd is used.',
  }));
}

let __cbmProjectCache = { at: 0, value: null };

/**
 * The indexed project for the session cwd: the `project` field of the nearest
 * `.codebase-memory/artifact.json` walking UP from the cwd. The indexer writes
 * that file beside the index (per worktree), so a session below the monorepo
 * root resolves the same project a root session does. `null` means "do not
 * guess": the caller reports it instead of querying the wrong index.
 */
async function defaultProject() {
  if (Date.now() - __cbmProjectCache.at < 60000) return __cbmProjectCache.value;
  let value = null;
  try {
    const fs = await import('node:fs');
    const path = await import('node:path');
    let dir = process.cwd();
    for (let depth = 0; depth < 40; depth++) {
      const artifact = path.join(dir, '.codebase-memory', 'artifact.json');
      if (fs.existsSync(artifact)) {
        const parsed = JSON.parse(fs.readFileSync(artifact, 'utf8'));
        if (typeof parsed?.project === 'string' && parsed.project.length > 0) {
          value = parsed.project;
        }
        break;
      }
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  } catch {
    value = null;
  }
  __cbmProjectCache = { at: Date.now(), value };
  return value;
}

"""

GUARD = r"""  if (PROJECT_TOOLS.has(tool) && !(args && typeof args.project === 'string' && args.project.length > 0)) {
    const resolved = await defaultProject();
    if (!resolved) {
      return {
        error: `codebase-memory: no .codebase-memory/artifact.json above ${process.cwd()}; pass "project" explicitly (list_projects shows the names).`,
      };
    }
    args = { ...(args ?? {}), project: resolved };
  }
"""


def _target() -> str:
    agent_dir = os.environ.get("PI_CODING_AGENT_DIR", "")
    if not agent_dir:
        agent_dir = os.environ.get("HOME", "") + "/.pi/agent"
    return agent_dir + "/extensions/cbmem.ts"


def apply_patch(mode: str, target: str) -> int:
    source = open(target, encoding="utf-8").read()

    if MARKER in source:
        print("already patched: " + target)
        return 0

    if CALL_ANCHOR not in source:
        print(
            "unsupported: anchor '" + CALL_ANCHOR + "' not found in " + target,
            file=sys.stderr,
        )
        print(
            "The generated extension format changed; review "
            "devtool patch-cbmem-extension.",
            file=sys.stderr,
        )
        return 2

    schema_matches = len(SCHEMA_RE.findall(source))
    if schema_matches == 0:
        print(
            "unsupported: no 'project: Type.String()' schema found in " + target,
            file=sys.stderr,
        )
        return 2

    project_tools = sorted(
        match.group(1)
        for block in re.split(r"pi\.registerTool\(\{", source)[1:]
        for match in [re.search(r"name:\s*'([^']+)'", block)]
        if match and SCHEMA_RE.search(block) and match.group(1) not in NO_DEFAULT
    )
    if not project_tools:
        print(
            "unsupported: could not derive the tool allowlist from " + target,
            file=sys.stderr,
        )
        return 2

    if mode == "check":
        print(
            "not patched: "
            + target
            + " ("
            + str(schema_matches)
            + " required 'project' schemas)"
        )
        return 1

    if mode == "dry-run":
        print("would patch " + target + ":")
        print(
            "  "
            + str(schema_matches - len(NO_DEFAULT))
            + " 'project' schemas -> optional"
        )
        print(
            "  project default injected into call(), allowlist ("
            + str(len(project_tools))
            + "): "
            + ", ".join(project_tools)
        )
        print(
            "  untouched (still required): " + ", ".join(sorted(NO_DEFAULT))
        )
        return 0

    allowlist = "\n".join("  '" + name + "'," for name in project_tools)
    helpers = HELPERS.replace("__PROJECT_TOOLS__", allowlist)
    injection = helpers + CALL_ANCHOR + "\n" + GUARD

    patched = source.replace(CALL_ANCHOR, injection, 1)

    chunks = re.split(r"(?=pi\.registerTool\(\{)", patched)
    rewritten = 0
    for index, chunk in enumerate(chunks):
        name_match = re.search(r"name:\s*'([^']+)'", chunk)
        name = name_match.group(1) if name_match else None
        if index == 0 or name in NO_DEFAULT:
            chunks[index] = chunk
            continue
        chunks[index], count = SCHEMA_RE.subn("project: projectArg()", chunk)
        rewritten += count
    patched = "".join(chunks)

    if MARKER not in patched or CALL_ANCHOR not in patched:
        print(
            "failed: patch did not apply cleanly (no anchor in result)",
            file=sys.stderr,
        )
        return 2
    if rewritten != len(project_tools):
        print(
            "failed: rewrote "
            + str(rewritten)
            + " schemas for "
            + str(len(project_tools))
            + " allowlisted tools",
            file=sys.stderr,
        )
        return 2
    if "projectArg()" not in patched or "defaultProject()" not in patched:
        print(
            "failed: patch result is missing its own parts",
            file=sys.stderr,
        )
        return 2

    with open(target, "w", encoding="utf-8") as handle:
        handle.write(patched)

    print("patched " + target)
    print("  " + str(rewritten) + " 'project' schemas -> optional")
    print(
        "  cwd default injected; untouched (still required): "
        + ", ".join(sorted(NO_DEFAULT))
    )
    return 0


class PatchCbmemExtensionRunner:
    def __init__(self) -> None:
        self.mode = "apply"

    def _parse(self, args: Sequence[str]) -> int | None:
        for arg in args:
            if arg == "--check":
                self.mode = "check"
            elif arg == "--dry-run":
                self.mode = "dry-run"
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            else:
                print(
                    f"patch-cbmem-extension: unknown argument: {arg}",
                    file=sys.stderr,
                )
                print("Try --help.", file=sys.stderr)
                return 64
        return None

    def run(self, args: Sequence[str]) -> int:
        parsed = self._parse(args)
        if parsed is not None:
            return parsed
        target = _target()
        if not os.path.isfile(target):
            print(
                f"patch-cbmem-extension: no generated extension at {target}",
                file=sys.stderr,
            )
            print(
                "Install codebase-memory-mcp for pi first (it writes that file).",
                file=sys.stderr,
            )
            return 2
        return apply_patch(self.mode, target)


def run(args: Sequence[str], repo_root: object = None) -> int:
    return PatchCbmemExtensionRunner().run(args)
