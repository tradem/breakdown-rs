# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Guard tests for workflow -> Task migration and Phase 4 cleanup (issue #1116, ADR-043)."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

SETUP_PREFIXES = (
    "Install Task",
    "Install ast-grep",
    "Install Gitleaks",
    "Install typst",
    "Install poppler-utils",
    "Install icon pipeline dependencies",
    "Install cargo-fuzz",
    "Install coverde",
    "Install OpenAPI generator",
)

SHARED_COMMAND_RE = re.compile(
    r"^(cargo\s+(?:test|build|check|clippy|fmt|hack|semver|mutants|fuzz|run)\b"
    r"|flutter\s+"
    r"|dart\s+(?!pub\s+global\s+activate\b)"
    r"|docker\s+compose\b"
    r"|python3\s+-m\s+devtool\b"
    r"|task\s+-x\b"
    r"|gh\s+"
    r"|gitleaks\s+git\b"
    r"|ast-grep\s+scan\b"
    r"|coverde\s+check\b)"
)


def _parse_task_targets(task_dir: Path) -> set[str]:
    targets: set[str] = set()
    for path in sorted(task_dir.glob("*.yml")):
        namespace = path.stem
        text = path.read_text(encoding="utf-8")
        lines = text.splitlines()
        in_tasks = False
        current: str | None = None
        for line in lines:
            if line == "tasks:":
                in_tasks = True
                current = None
                continue
            if not in_tasks:
                continue
            match = re.match(r"^  ([A-Za-z0-9_-]+):\s*(?:#.*)?$", line)
            if match:
                current = match.group(1)
                targets.add(f"{namespace}:{current}")
                continue
            if current and re.match(r"^    aliases:\s*\[", line):
                body = line.split("[", 1)[1].split("]", 1)[0]
                for alias in body.split(","):
                    alias = alias.strip().strip("'\"")
                    if alias:
                        targets.add(f"{namespace}:{alias}")
            if line and not line.startswith(" "):
                in_tasks = False
    return targets


def _parse_workflow_steps(text: str):
    """Yield (job_id, step_name, run_text) in source order using stdlib only."""
    lines = text.splitlines()
    jobs = []
    jobs_at = None
    for i, line in enumerate(lines):
        if re.match(r"^jobs:\s*(#.*)?$", line):
            jobs_at = i
            break
    if jobs_at is None:
        return jobs
    i = jobs_at + 1
    while i < len(lines):
        line = lines[i]
        if line and not line.startswith(" ") and not line.startswith("#"):
            break
        match = re.match(r"^  ([A-Za-z0-9_-]+):\s*(?:#.*)?$", line)
        if not match:
            i += 1
            continue
        job_id = match.group(1)
        start = i
        j = i + 1
        while j < len(lines):
            nxt = lines[j]
            if re.match(r"^  [A-Za-z0-9_-]+:", nxt) or (
                nxt.strip() and not nxt.startswith(" ") and not nxt.startswith("#")
            ):
                break
            j += 1
        block = lines[start:j]
        steps: list[tuple[str, str | None, str]] = []
        step_start = None
        for k, ln in enumerate(block):
            if re.match(r"^      -\s+", ln):
                if step_start is not None:
                    steps.append(_parse_step(block[step_start:k]))
                step_start = k
        if step_start is not None:
            steps.append(_parse_step(block[step_start:]))
        for name, run in steps:
            if run is not None:
                jobs.append((job_id, name, run))
        i = j
    return jobs


def _parse_step(block: list[str]) -> tuple[str | None, str | None]:
    name: str | None = None
    run: str | None = None
    for idx, line in enumerate(block):
        match = re.match(r"^\s*-\s+name:\s*(.*)$", line)
        if match and name is None:
            value = match.group(1).strip()
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                value = value[1:-1]
            name = value
        match = re.match(r"^\s*(?:-\s+)?run:\s*(.*)$", line)
        if match and run is None:
            rest = match.group(1).strip()
            if rest in ("|", ">", "|-", ">-"):
                content = []
                for sub in block[idx + 1:]:
                    if sub.strip() == "":
                        content.append("")
                    else:
                        content.append(sub.strip())
                run = "\n".join(content)
            else:
                run = rest
    return name, run


def _run_lines(run: str) -> list[str]:
    return [
        line.strip()
        for line in run.splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]


def audit_workflow(name: str, text: str, task_targets: set[str]) -> list[str]:
    errors: list[str] = []
    steps = _parse_workflow_steps(text)
    has_task = False
    installed_jobs: set[str] = set()
    for job_id, step_name, run in steps:
        lines = _run_lines(run)
        if not lines:
            continue
        install = (
            "install-task.sh" in run
            or ("task_linux_amd64.tar.gz" in run and "task --version" in run)
            or (step_name or "").startswith("Install Task")
        )
        if install:
            installed_jobs.add(job_id)
            continue
        task_lines = [line for line in lines if line.startswith("task -x ")]
        toolchain_install = all(
            line.startswith("cargo install ") or line.startswith("sudo apt-get ")
            or line.startswith("set -e")
            for line in lines
        ) and any("cargo install " in line or "sudo apt-get " in line for line in lines)
        if task_lines and len(task_lines) == len(lines):
            has_task = True
            if job_id not in installed_jobs:
                errors.append(
                    f"{name}:{job_id}: task -x step runs before Install Task: {step_name!r}"
                )
            for line in task_lines:
                target = line.split()[2]
                if target not in task_targets:
                    errors.append(
                        f"{name}:{job_id}: task target {target!r} does not exist"
                    )
            continue
        if (step_name or "").startswith(SETUP_PREFIXES):
            for line in lines:
                if SHARED_COMMAND_RE.match(line):
                    errors.append(
                        f"{name}:{job_id}: setup step {step_name!r} duplicates a shared command: {line!r}"
                    )
            continue
        if toolchain_install:
            continue
        # Anything else is an inline command definition. If it ties back to a
        # shared command, this is exactly the duplicate definition ADR-043 bans.
        for line in lines:
            if SHARED_COMMAND_RE.match(line) or line.startswith("task "):
                errors.append(
                    f"{name}:{job_id}: duplicate inline command definition in "
                    f"{step_name!r}: {line!r}"
                )
                break
        else:
            errors.append(
                f"{name}:{job_id}: migrated workflow contains an inline run step "
                f"that is not a Task target: {step_name!r}"
            )
    return errors


class WorkflowTaskGuardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.repo_root = Path(__file__).resolve().parents[3]
        workflows_dir = cls.repo_root / ".github" / "workflows"
        if not workflows_dir.is_dir():
            raise unittest.SkipTest("workflow directory not present in isolated fixture")
        cls.workflows_dir = workflows_dir
        cls.task_targets = _parse_task_targets(cls.repo_root / "tasks")

    def test_task_targets_have_all_namespaces(self) -> None:
        for namespace in ("rust", "flutter", "docker", "dev"):
            self.assertTrue(
                any(t.startswith(namespace + ":") for t in self.task_targets),
                f"missing Task namespace {namespace}:",
            )

    def test_migrated_workflows_use_only_task_targets(self) -> None:
        failures: list[str] = []
        for path in sorted(self.workflows_dir.glob("*.yml")):
            errors = audit_workflow(
                path.name, path.read_text(encoding="utf-8"), self.task_targets
            )
            failures.extend(errors)
        self.assertEqual([], failures, "\n".join(failures))

    def test_spike_cleanup_is_complete(self) -> None:
        for rel in (
            ".plzconfig",
            "BUILD",
            "spike",
            ".github/workflows/spike-build-orchestration.yml",
        ):
            self.assertFalse(
                (self.repo_root / rel).exists(),
                f"spike/Please artifact still present: {rel}",
            )
        self.assertTrue(
            (self.repo_root / "scripts/devtool/tests/fixtures/bin/cargo").is_file()
        )
        self.assertTrue(
            (self.repo_root / "scripts/devtool/tests/test_task_contracts.py").is_file()
        )

    def test_guard_rejects_duplicate_inline_command(self) -> None:
        fixture = """\
jobs:
  build:
    steps:
      - name: Checkout repository
        uses: actions/checkout@0000000000000000000000000000000000000000
      - name: Install Task (pinned, checksummed)
        run: |
          curl -fsSL https://example.invalid/task.tar.gz -o /tmp/task.tar.gz
          task --version
      - name: Build
        run: cargo build --workspace --all-targets
      - name: Test
        run: task -x rust:test-workspace
"""
        errors = audit_workflow("fake.yml", fixture, self.task_targets)
        self.assertTrue(
            any("duplicate inline command definition" in e for e in errors),
            errors,
        )

    def test_guard_rejects_task_in_job_without_install(self) -> None:
        fixture = """\
jobs:
  first:
    steps:
      - name: Install Task (pinned, checksummed)
        run: bash scripts/ci/install-task.sh
      - name: Build
        run: task -x rust:build
  second:
    steps:
      - name: Test
        run: task -x rust:test-workspace
"""
        errors = audit_workflow("fake.yml", fixture, self.task_targets)
        self.assertTrue(
            any("second" in e and "Install Task" in e for e in errors),
            errors,
        )

    def test_guard_rejects_missing_task_target(self) -> None:
        fixture = """\
jobs:
  test:
    steps:
      - name: Install Task (pinned, checksummed)
        run: |
          curl -fsSL https://example.invalid/task.tar.gz -o /tmp/task.tar.gz
          task --version
      - name: Test
        run: task -x rust:does-not-exist
"""
        errors = audit_workflow("fake.yml", fixture, self.task_targets)
        self.assertTrue(
            any("does not exist" in e for e in errors),
            errors,
        )


if __name__ == "__main__":
    unittest.main()
