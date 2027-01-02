# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit tests for ``devtool check-ignore-justification`` (issue #1185).

Covers the accepted and rejected shapes of an ``// ast-grep-ignore:``
suppression and the pre-commit guardrail banner that the same issue repaired.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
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

    # -- the directive grammar ast-grep actually accepts ---------------------
    def test_bare_directive_requires_a_justification(self) -> None:
        """`// ast-grep-ignore` suppresses every rule; it must not slip through."""
        violations, counts = ignore_justification.scan_text(
            "let x = call();\n"
            "let y = other(); // ast-grep-ignore\n"
        )
        self.assertEqual(violations, [2])
        self.assertEqual(counts, {ignore_justification.ALL_RULES: 1})

    def test_justified_bare_directive_is_accepted(self) -> None:
        violations, counts = ignore_justification.scan_text(
            "// The only waiver in this module; every rule is suppressed on purpose.\n"
            "// ast-grep-ignore\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [])
        self.assertEqual(counts, {ignore_justification.ALL_RULES: 1})

    def test_empty_rule_list_is_not_a_directive(self) -> None:
        """ast-grep suppresses nothing for `// ast-grep-ignore:` (measured)."""
        violations, counts = ignore_justification.scan_text(
            "// ast-grep-ignore:\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [])
        self.assertEqual(counts, {})

    def test_comma_separated_rule_ids_are_each_counted(self) -> None:
        violations, counts = ignore_justification.scan_text(
            "// ast-grep-ignore: cqrs-boundary, discard-result\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [1])
        self.assertEqual(counts, {"cqrs-boundary": 1, "discard-result": 1})

    def test_doc_comment_directive_is_recognized(self) -> None:
        violations, _ = ignore_justification.scan_text(
            "/// ast-grep-ignore: discard-result\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [1])

    # -- lexical context -----------------------------------------------------
    def test_directive_text_inside_a_string_is_not_a_suppression(self) -> None:
        violations, counts = ignore_justification.scan_text(
            'let example = "// ast-grep-ignore: discard-result";\n'
            'let raw = r#"\n// ast-grep-ignore\n"#;\n'
        )
        self.assertEqual(violations, [])
        self.assertEqual(counts, {})

    def test_comment_shaped_text_inside_a_string_is_not_a_justification(self) -> None:
        violations, _ = ignore_justification.scan_text(
            'let doc = r#"\n'
            '// this is string content, not a justification.\n'
            '"#;\n'
            "// ast-grep-ignore: discard-result\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [4])

    def test_comment_shaped_text_inside_a_block_comment_is_not_a_justification(self) -> None:
        violations, _ = ignore_justification.scan_text(
            "/*\n"
            "// this is block-comment content, not a justification.\n"
            "*/\n"
            "// ast-grep-ignore: discard-result\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [4])

    def test_block_comment_directive_is_recognized(self) -> None:
        violations, counts = ignore_justification.scan_text(
            "/* ast-grep-ignore: discard-result */\n"
            "let x = call();\n"
        )
        self.assertEqual(violations, [1])
        self.assertEqual(counts, {"discard-result": 1})

    def test_block_doc_comment_directive_is_recognized(self) -> None:
        """`/** ast-grep-ignore */` keeps a leading `*` in the body — ast-grep applies it."""
        violations, counts = ignore_justification.scan_text(
            "struct Holder {\n"
            "    cells: Arc<Mutex<u64>>, /** ast-grep-ignore: arc-non-di-container */\n"
            "}\n"
        )
        self.assertEqual(violations, [2])
        self.assertEqual(counts, {"arc-non-di-container": 1})

    # -- what may serve as a justification ----------------------------------
    def test_justification_may_mention_the_directive_name(self) -> None:
        """Prose mentioning `ast-grep-ignore` is a reason, not a directive."""
        self.assert_accepted(
            "// This ast-grep-ignore exception is needed for cleanup.\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(bucket);\n"
        )

    def test_empty_directive_prefix_is_not_a_justification(self) -> None:
        """`// ast-grep-ignore:` suppresses nothing — and justifies nothing either."""
        violations, counts = ignore_justification.scan_text(
            "// ast-grep-ignore:\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(bucket);\n"
        )
        self.assertEqual(violations, [2])
        self.assertEqual(counts, {"discard-result": 1})

    def test_a_directive_does_not_justify_the_next_directive(self) -> None:
        violations, _ = ignore_justification.scan_text(
            "// ast-grep-ignore is the only waiver in this module\n"
            "// ast-grep-ignore: discard-result\n"
            "drop(bucket);\n"
        )
        self.assertEqual(violations, [1, 2])

    # -- statement boundaries ------------------------------------------------
    def test_multiline_expression_continuation_keeps_the_statement(self) -> None:
        """A standalone `)` continues an expression, it does not end it."""
        self.assert_accepted(
            "// Reason for this exception.\n"
            "let x = call(\n"
            "    a,\n"
            ")\n"
            ".method(); // ast-grep-ignore: discard-result\n"
        )

    def test_justification_does_not_leak_to_the_next_statement(self) -> None:
        """A trailing comment must not hide the `;` of the previous statement."""
        self.assert_rejected(
            "// Reason for the first statement.\n"
            "let a = p(); // ast-grep-ignore: discard-result\n"
            "let b = q(); // ast-grep-ignore: discard-result\n",
            expected_line=3,
        )

    def test_justification_does_not_leak_to_a_sibling_struct_field(self) -> None:
        self.assert_rejected(
            "struct Holder {\n"
            "    // Shared cross-task budget guard.\n"
            "    a: Arc<Mutex<u64>>, // ast-grep-ignore: arc-non-di-container\n"
            "    b: Arc<Mutex<u64>>, // ast-grep-ignore: arc-non-di-container\n"
            "}\n",
            expected_line=4,
        )

    def test_brackets_inside_a_string_do_not_skew_the_walk(self) -> None:
        self.assert_accepted(
            "// Reason for this exception.\n"
            "let x = call(\n"
            '    ")",\n'
            ")\n"
            ".method(); // ast-grep-ignore: discard-result\n"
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

    def test_scan_root_under_a_directory_named_tests_still_scans(self) -> None:
        """Exclusions are relative to the scan root, not to checkout ancestors."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "tests" / "repo" / "backend" / "crates"
            source = root / "infra" / "src" / "thing.rs"
            source.parent.mkdir(parents=True)
            source.write_text(
                "// ast-grep-ignore: discard-result\nlet x = call();\n",
                encoding="utf-8",
            )
            selected = [
                path.name
                for path in ignore_justification.select_production_files(root)
            ]
            self.assertEqual(selected, ["thing.rs"])

            result = subprocess.run(
                [sys.executable, "-m", "devtool", "check-ignore-justification", str(root)],
                cwd=self.backend,
                env={
                    **self.repo.base_env(),
                    "PYTHONPATH": str(self.repo.scripts),
                },
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("thing.rs:1:", result.stdout)


class RepositoryTreeTest(unittest.TestCase):
    """The checked-in production tree is the real fixture for the gate."""

    def test_repository_tree_is_clean(self) -> None:
        """The checked-in tree must pass the check (issue #1185 acceptance)."""
        result = subprocess.run(
            [sys.executable, "-m", "devtool", "check-ignore-justification", "crates"],
            cwd=REPO_ROOT / "backend",
            env={**os.environ, "PYTHONPATH": str(SCRIPTS_DIR)},
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        # An empty scan must not satisfy the test: assert the real files were read.
        self.assertNotIn("(none present)", result.stdout)
        self.assertIn("cqrs-boundary=", result.stdout)
        self.assertIn("arc-non-di-container=", result.stdout)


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
        # `schema-ownership` runs through `check-schema-ownership`, which applies the
        # per-schema owner paths from the rule's metadata (ast-grep `ignores` is
        # file-scoped and cannot express per-schema ownership).
        self.assertEqual(
            all_rules - hook_rules,
            {"problem-code-registry", "schema-ownership"},
            "every ast-grep rule must be wired into the pre-commit hook",
        )
        self.assertIn("check-problem-code-registry", self._hook_text())
        self.assertIn("check-ignore-justification", self._hook_text())
        self.assertIn("check-schema-ownership", self._hook_text())


if __name__ == "__main__":
    unittest.main()
