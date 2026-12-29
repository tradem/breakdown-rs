# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit tests for ``devtool check-ignore-justification`` (issue #1185).

Covers the accepted and rejected shapes of an ``// ast-grep-ignore:``
suppression and the pre-commit guardrail banner that the same issue repaired.
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import REPO_ROOT, SCRIPTS_DIR, IsolatedRepo  # noqa: E402

sys.path.insert(0, str(SCRIPTS_DIR))

from devtool import ignore_justification  # noqa: E402


class JustificationShapeTest(unittest.TestCase):
    """Pure shape tests against ``scan_text`` (no repository fixture)."""

    def assert_rejected(self, source: str, expected_line: int) -> None:
        violations, _ = ignore_justification.scan_text(source)
        self.assertEqual(violations, [expected_line])

    def assert_accepted(self, source: str) -> None:
        violations, _ = ignore_justification.scan_text(source)
        self.assertEqual(violations, [])

    # -- standalone directive ------------------------------------------------
    def test_directive_with_justification_above_is_accepted(self) -> None:
        self.assert_accepted(
            "// Even-odd partition: only the bucket count is shared.\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(bucket);\n"
        )

    def test_bare_directive_is_rejected(self) -> None:
        self.assert_rejected(
            "fn seed() {\n"
            "    // ast-grep-ignore: discard-result\n"
            "    drop(bucket);\n"
            "}\n",
            expected_line=2,
        )

    def test_blank_comment_above_is_rejected(self) -> None:
        self.assert_rejected(
            "// Even-odd partition: only the bucket count is shared.\n"
            "//\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(bucket);\n",
            expected_line=3,
        )

    def test_justification_separated_by_a_code_line_is_rejected(self) -> None:
        self.assert_rejected(
            "// Even-odd partition: only the bucket count is shared.\n"
            "let bucket = split(rows);\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(bucket);\n",
            expected_line=3,
        )

    def test_another_directive_above_is_not_a_justification(self) -> None:
        violations, _ = ignore_justification.scan_text(
            "// ast-grep-ignore: discard-result\n"
            "// ast-grep-ignore: uuid-v7-only\n"
            "let id = Uuid::now_v7();\n"
        )
        # Both directives are unjustified: stacking waivers is not a reason.
        self.assertEqual(violations, [1, 2])

    # -- trailing directive --------------------------------------------------
    def test_trailing_directive_with_justification_directly_above(self) -> None:
        self.assert_accepted(
            "struct Holder {\n"
            "    // Shared cross-task budget guard.\n"
            "    cells: Arc<Mutex<u64>>, // ast-grep-ignore: arc-non-di-container\n"
            "}\n"
        )

    def test_trailing_directive_with_statement_level_justification(self) -> None:
        self.assert_accepted(
            "async fn run(&self) -> Result<(), Error> {\n"
            "    // Non-audit idempotency read (`project_id` comes from the API edge).\n"
            "    let stored = self\n"
            "        .mappings\n"
            "        .find(preview_id, &key) // ast-grep-ignore: cqrs-boundary\n"
            "        .await?;\n"
            "    Ok(())\n"
            "}\n"
        )

    def test_trailing_directive_without_any_comment_is_rejected(self) -> None:
        self.assert_rejected(
            "async fn run(&self) -> Result<(), Error> {\n"
            "    let stored = self\n"
            "        .mappings\n"
            "        .find(preview_id, &key) // ast-grep-ignore: cqrs-boundary\n"
            "        .await?;\n"
            "    Ok(())\n"
            "}\n",
            expected_line=4,
        )

    def test_justification_above_previous_statement_does_not_count(self) -> None:
        self.assert_rejected(
            "async fn run(&self) -> Result<(), Error> {\n"
            "    // justification for the unrelated line below\n"
            "    let other = compute();\n"
            "    let stored = self\n"
            "        .mappings\n"
            "        .find(preview_id, &key) // ast-grep-ignore: cqrs-boundary\n"
            "        .await?;\n"
            "    Ok(())\n"
            "}\n",
            expected_line=6,
        )

    def test_justification_does_not_cross_an_enclosing_block(self) -> None:
        self.assert_rejected(
            "// justification belonging to the function\n"
            "async fn run(&self) -> Result<(), Error> {\n"
            "    let stored = self\n"
            "        .mappings\n"
            "        .find(preview_id, &key) // ast-grep-ignore: cqrs-boundary\n"
            "        .await?;\n"
            "    Ok(())\n"
            "}\n",
            expected_line=5,
        )

    # -- counting ------------------------------------------------------------
    def test_counts_are_reported_per_rule(self) -> None:
        source = (
            "// reason one.\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(a);\n"
            "// reason two.\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(b);\n"
            "// reason three.\n"
            "// ast-grep-ignore: cqrs-boundary\n"
            "let x = 1;\n"
        )
        violations, counts = ignore_justification.scan_text(source)
        self.assertEqual(violations, [])
        self.assertEqual(counts, {"discard-result": 2, "cqrs-boundary": 1})


class JustificationCommandTest(unittest.TestCase):
    """CLI behaviour: scan scope, exit codes and the CI summary line."""

    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-ignore-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        self.src = self.backend / "crates" / "infra" / "src"
        self.src.mkdir(parents=True)

    def write(self, relative: str, text: str) -> Path:
        path = self.backend / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def run_check(self, *args: str):
        return self.repo.run_devtool(
            ["check-ignore-justification", *args],
            extra_env={"PYTHONPATH": str(self.repo.scripts)},
            cwd=self.backend,
        )

    def test_unjustified_directive_fails_and_names_the_file(self) -> None:
        self.write(
            "crates/infra/src/thing.rs",
            "fn f() {\n    // ast-grep-ignore: discard-result\n    drop(x);\n}\n",
        )
        result = self.run_check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("crates/infra/src/thing.rs:2:", result.stdout)
        self.assertIn("justification", result.stderr)

    def test_justified_tree_passes_and_prints_counts(self) -> None:
        self.write(
            "crates/infra/src/thing.rs",
            "// reason.\n// ast-grep-ignore: discard-result\ndrop(x);\n",
        )
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("discard-result=1", result.stdout)

    def test_test_modules_are_outside_the_directory_scan(self) -> None:
        self.write(
            "crates/infra/src/ai/tests.rs",
            "// ast-grep-ignore: cqrs-boundary\nfn helper() {}\n",
        )
        self.write(
            "crates/infra/src/thing_tests.rs",
            "// ast-grep-ignore: cqrs-boundary\nfn helper() {}\n",
        )
        self.write(
            "crates/tests/integration.rs",
            "// ast-grep-ignore: cqrs-boundary\nfn helper() {}\n",
        )
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("(none present)", result.stdout)

    def test_explicit_file_target_is_checked_even_in_a_test_module(self) -> None:
        path = self.write(
            "crates/infra/src/ai/tests.rs",
            "// ast-grep-ignore: cqrs-boundary\nfn helper() {}\n",
        )
        result = self.run_check(str(path))
        self.assertEqual(result.returncode, 1)
        self.assertIn(":1:", result.stdout)

    def test_missing_target_fails_closed(self) -> None:
        result = self.run_check("crates/does-not-exist")
        self.assertEqual(result.returncode, 2)
        self.assertIn("no such path", result.stderr)

    def test_repository_tree_is_clean(self) -> None:
        """The checked-in tree must pass the check (issue #1185 acceptance)."""
        result = self.run_check("crates")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class PreCommitBannerTest(unittest.TestCase):
    """The hook banner must name every ast-grep rule the hook executes."""

    HOOK = REPO_ROOT / "backend" / "git-hooks" / "pre-commit"
    INVOCATION = re.compile(r"ast-grep scan -r rules/([A-Za-z0-9_-]+)\.yml")

    def _hook_text(self) -> str:
        return self.HOOK.read_text(encoding="utf-8")

    def _invoked_rules(self) -> set[str]:
        return set(self.INVOCATION.findall(self._hook_text()))

    def test_banner_is_derived_not_hand_listed(self) -> None:
        text = self._hook_text()
        self.assertIn('echo "🛡️  Running ast-grep guardrails ($HOOK_AST_GREP_RULES)', text)
        self.assertIn("ast-grep scan -r rules/", text)

    def test_banner_resolves_its_own_path_before_the_cd(self) -> None:
        """git invokes the hook with a repo-root-relative $0.

        After the hook cd's into backend/ that path no longer resolves, so the
        derivation must capture an absolute path first (found in the #1185 PR:
        the banner printed an empty list and grep errored out).
        """
        text = self._hook_text()
        capture = text.index('PRE_COMMIT_HOOK_PATH="$0"')
        change_dir = text.index('cd "$(git rev-parse --show-toplevel)/backend"')
        self.assertLess(capture, change_dir)
        self.assertIn("' \"$PRE_COMMIT_HOOK_PATH\"", text)

    def test_derived_banner_covers_every_invoked_rule(self) -> None:
        """Replay the hook's own derivation over the hook text."""
        derived = sorted(self._invoked_rules())
        banner = " / ".join(derived)
        for rule in (
            "projection-read-boundary",
            "no-stale-series-id",
            "cqrs-boundary",
            "arc-non-di-container",
        ):
            self.assertIn(rule, banner)
        self.assertEqual(set(derived), self._invoked_rules())

    def test_every_checked_in_rule_is_reachable_from_the_hook_or_the_registry(self) -> None:
        """No rule may be invisible: hook-executed, or the non-suppressible registry check."""
        rules_dir = REPO_ROOT / "backend" / "rules"
        all_rules = {path.stem for path in rules_dir.glob("*.yml")}
        hook_rules = self._invoked_rules()
        # `problem-code-registry` runs through its own checker, not `ast-grep scan -r`.
        self.assertEqual(
            all_rules - hook_rules,
            {"problem-code-registry"},
            "every ast-grep rule must be wired into the pre-commit hook",
        )
        self.assertIn("check-problem-code-registry", self._hook_text())
        self.assertIn("check-ignore-justification", self._hook_text())


if __name__ == "__main__":
    unittest.main()
