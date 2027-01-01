# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool spdx`` (issues #345, #814, #1116).

Ports the assertions of the deleted ``scripts/test-add-spdx-headers.sh`` and
adds unit coverage for the skip list, header comment syntax and idempotency.
Every test runs against an isolated temporary fixture tree.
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

from harness import SCRIPTS_DIR, sha256_file  # noqa: E402

sys.path.insert(0, str(SCRIPTS_DIR))

# The copyright year rolls on 1 January (``COPYRIGHT`` derives it from today), so
# the tests assert against the tool's own line instead of a literal year.
from devtool.spdx import COPYRIGHT, START_YEAR, YEAR  # noqa: E402


class SpdxTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="breakdown-spdx-")
        self.addCleanup(self._tmp.cleanup)
        self.fixture = Path(self._tmp.name).resolve()
        self._build_fixture()

    def _write(self, relative: str, content: str) -> Path:
        path = self.fixture / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def _build_fixture(self) -> None:
        # Generated / exempt artifacts that must remain byte-identical.
        self.exempt_files = [
            self._write("backend/openapi.yaml", "components:\n  schemas: {}\n"),
            self._write(
                "frontend-flutter/vendor/breakdown_api/lib/src/soll_ist_report.dart",
                "// Vendor artifact — committed output of devtool regen-client.\n"
                "// other content\n",
            ),
            self._write(
                "frontend-flutter/lib/l10n/generated/app_localizations.dart",
                "// ignore_for_file: type=lint\nclass AppLocalizations {}\n",
            ),
            self._write(
                "backend/rules-tests/__snapshots__/reqwest-no-dangerous-tls-snapshot.yml",
                "id: reqwest-no-dangerous-tls\nsnapshots: []\n",
            ),
            self._write(
                "openspec/changes/archive/2026-01-01-frozen-change/proposal.md",
                "# Frozen proposal\n\nBody.\n",
            ),
            self._write(
                "frontend-flutter/lib/src/cache_database.g.dart",
                "// build_runner output\n// other content\n",
            ),
            self._write(
                "frontend-flutter/lib/src/model.freezed.dart",
                "// freezed output\n// other content\n",
            ),
            self._write(
                "frontend-flutter/lib/src/service.mocks.dart",
                "// mockito output\n// other content\n",
            ),
            self._write(
                "frontend-flutter/lib/src/future_generated.dart",
                "// GENERATED, DO NOT EDIT: future generated tree at an unknown "
                "path.\n// covered by the content-level banner guard, not the "
                "path prune.\n",
            ),
            self._write(
                "frontend-flutter/.dart_tool/package_config.dart",
                "// some dart_tool artifact\n",
            ),
            self._write(
                "design/node_modules/pkg/ignored.dart",
                "// dependency output\n",
            ),
            self._write(".git/internal.md", "# git metadata\n"),
            self._write("backend/target/generated.rs", "fn main() {}\n"),
            self._write("frontend-flutter/build/cache.dart", "// build output\n"),
        ]
        # Hand-authored files that must gain a header.
        self.authored_files = [
            self._write("backend/src/main.rs", "fn main() {}\n"),
            self._write(
                "frontend-flutter/lib/src/hand_written.dart",
                "void main() {}\n",
            ),
            self._write("docs/openapi.yaml", "components:\n  schemas: {}\n"),
            self._write("backend/scripts/tool.sh", "#!/usr/bin/env bash\necho hi\n"),
            self._write(
                ".github/instructions/rule.md",
                '---\nglobs: ["**/*.dart"]\n---\n\n# Rule\n\nBody.\n',
            ),
            self._write("docs/feature.feature", "Feature: demo\n"),
            self._write("docs/diagram.typ", "#set page(width: 10cm)\n"),
            self._write("docs/config.yml", "key: value\n"),
        ]

    def _run(self, *args: str, cwd: Path | None = None):
        env = dict(os.environ)
        env["PYTHONPATH"] = str(SCRIPTS_DIR)
        return subprocess.run(
            [sys.executable, "-m", "devtool", "spdx", *args],
            cwd=str(cwd or SCRIPTS_DIR),
            env=env,
            text=True,
            capture_output=True,
            timeout=60,
        )

    # -- apply -------------------------------------------------------------
    def test_apply_skips_exempt_files_and_headers_authored_files(self) -> None:
        before = {path: sha256_file(path) for path in self.exempt_files}
        result = self._run(str(self.fixture))
        self.assertEqual(result.returncode, 0, result.stderr)

        for path, digest in before.items():
            self.assertEqual(sha256_file(path), digest, f"{path} was modified")
            self.assertNotIn(
                "SPDX-License-Identifier",
                path.read_text(encoding="utf-8"),
                f"{path} gained an SPDX header",
            )

        for path in self.authored_files:
            text = path.read_text(encoding="utf-8")
            self.assertIn("SPDX-License-Identifier", text, f"{path} missing header")
            self.assertIn(COPYRIGHT, text)

        self.assertIn("Added SPDX headers to 8 file(s)", result.stdout)
        # Scoped openapi exclusion: docs/openapi.yaml gained a header, the
        # backend-generated one did not.
        self.assertTrue(
            (self.fixture / "docs/openapi.yaml")
            .read_text(encoding="utf-8")
            .startswith("# SPDX-License-Identifier: AGPL-3.0\n")
        )

    def test_comment_syntax_follows_extension(self) -> None:
        result = self._run(str(self.fixture))
        self.assertEqual(result.returncode, 0, result.stderr)
        expected_prefix = {
            "backend/src/main.rs": "// SPDX-License-Identifier: AGPL-3.0",
            "frontend-flutter/lib/src/hand_written.dart": "// SPDX-License-Identifier: AGPL-3.0",
            "docs/openapi.yaml": "# SPDX-License-Identifier: AGPL-3.0",
            "backend/scripts/tool.sh": None,  # shebang line 1; checked below
            "docs/feature.feature": "# SPDX-License-Identifier: AGPL-3.0",
            "docs/diagram.typ": "// SPDX-License-Identifier: AGPL-3.0",
            "docs/config.yml": "# SPDX-License-Identifier: AGPL-3.0",
        }
        for relative, expected in expected_prefix.items():
            lines = (self.fixture / relative).read_text(encoding="utf-8").splitlines()
            if expected is not None:
                self.assertEqual(lines[0], expected, relative)
            else:
                self.assertEqual(lines[0], "#!/usr/bin/env bash")
                self.assertEqual(lines[1], "# SPDX-License-Identifier: AGPL-3.0")
                self.assertEqual(lines[2], f"# {COPYRIGHT}")
                # Header is followed by a blank line, then original content.
                self.assertEqual(lines[3], "")
                self.assertEqual(lines[4], "echo hi")

    def test_shebang_survives_on_line_one(self) -> None:
        path = self.fixture / "backend/scripts/tool.sh"
        result = self._run(str(path))
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[0], "#!/usr/bin/env bash")
        self.assertEqual(lines[1], "# SPDX-License-Identifier: AGPL-3.0")
        self.assertEqual(lines[2], f"# {COPYRIGHT}")
        self.assertEqual(lines[3], "")
        self.assertEqual(lines[4], "echo hi")

    def test_markdown_frontmatter_stays_at_top(self) -> None:
        path = self.fixture / ".github/instructions/rule.md"
        result = self._run(str(path))
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[0], "---")
        self.assertEqual(lines[1], 'globs: ["**/*.dart"]')
        self.assertEqual(lines[2], "---")
        self.assertEqual(lines[3], "")
        self.assertEqual(lines[4], "<!-- SPDX-License-Identifier: AGPL-3.0 -->")
        self.assertEqual(lines[5], f"<!-- {COPYRIGHT} -->")
        self.assertEqual(lines[6], "")
        self.assertEqual(lines[7], "# Rule")
        self.assertEqual(lines[9], "Body.")

    def test_apply_is_idempotent(self) -> None:
        first = self._run(str(self.fixture))
        self.assertEqual(first.returncode, 0, first.stderr)
        digests = {path: sha256_file(path) for path in self.authored_files}
        second = self._run(str(self.fixture))
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("Added SPDX headers to 0 file(s)", second.stdout)
        self.assertIn("Skipping (already has header)", second.stdout)
        for path, digest in digests.items():
            self.assertEqual(sha256_file(path), digest)

    # -- the copyright year is the current year ---------------------------
    def _stale_copyright(self) -> str:
        """A copyright line from a previous year (the pre-rollover shape)."""
        previous = int(YEAR) - 1
        if previous <= int(START_YEAR):
            return f"Copyright (C) {START_YEAR} Breakdown RS Contributors"
        return f"Copyright (C) {START_YEAR}-{previous} Breakdown RS Contributors"

    def test_check_and_apply_roll_a_stale_copyright_line_forward(self) -> None:
        stale = self._stale_copyright()
        path = self._write(
            "backend/src/stale.rs",
            "// SPDX-License-Identifier: AGPL-3.0\n"
            f"// {stale}\n"
            "// Co-authored-by: someone (somewhere)\n\n"
            "fn main() {}\n",
        )
        before = sha256_file(path)

        check = self._run("--check", str(path))
        self.assertEqual(check.returncode, 1)
        output = check.stdout + check.stderr
        self.assertIn("outdated copyright line", output)
        self.assertIn("stale.rs", output)
        self.assertEqual(sha256_file(path), before)

        dry = self._run("--dry-run", str(path))
        self.assertEqual(dry.returncode, 0, dry.stderr)
        self.assertIn("Would update copyright line in", dry.stdout + dry.stderr)
        self.assertEqual(sha256_file(path), before)

        applied = self._run(str(path))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertIn("Updated the copyright line in 1 file(s)", applied.stdout)
        lines = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[0], "// SPDX-License-Identifier: AGPL-3.0")
        self.assertEqual(lines[1], f"// {COPYRIGHT}")
        # The co-author line and the body are untouched by the year roll.
        self.assertEqual(lines[2], "// Co-authored-by: someone (somewhere)")
        self.assertEqual(lines[4], "fn main() {}")

        clean = self._run("--check", str(path))
        self.assertEqual(clean.returncode, 0, clean.stderr)
        self.assertIn(COPYRIGHT, clean.stdout)
        second = self._run(str(path))
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("Updated the copyright line in 0 file(s)", second.stdout)

    def test_year_roll_reaches_a_header_below_frontmatter(self) -> None:
        stale = self._stale_copyright()
        path = self._write(
            ".github/instructions/rule.md",
            "---\nglobs: [\"**/*.dart\"]\n---\n\n"
            "<!-- SPDX-License-Identifier: AGPL-3.0 -->\n"
            f"<!-- {stale} -->\n\n# Rule\n",
        )
        applied = self._run(str(path))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        lines = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[4], "<!-- SPDX-License-Identifier: AGPL-3.0 -->")
        self.assertEqual(lines[5], f"<!-- {COPYRIGHT} -->")
        self.assertEqual(lines[7], "# Rule")

    def test_year_roll_reaches_header_bearing_files_outside_header_extensions(
        self,
    ) -> None:
        stale = self._stale_copyright()
        migration = self._write(
            "db/migrations/0001_init.sql",
            f"-- SPDX-License-Identifier: AGPL-3.0\n-- {stale}\n\nCREATE TABLE t ();\n",
        )
        plain = self._write("db/migrations/0002_plain.sql", "SELECT 1;\n")
        before = sha256_file(plain)

        applied = self._run(str(self.fixture))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertEqual(
            migration.read_text(encoding="utf-8").splitlines()[1],
            f"-- {COPYRIGHT}",
        )
        # `.sql` is not a header-gaining extension: presence stays unenforced.
        self.assertEqual(sha256_file(plain), before)
        check = self._run("--check", str(self.fixture))
        self.assertEqual(check.returncode, 0, check.stderr)

    def test_year_roll_handles_coauthor_order_and_every_block_in_a_file(
        self,
    ) -> None:
        stale = self._stale_copyright()
        path = self._write(
            "backend/src/merged.rs",
            "// SPDX-License-Identifier: AGPL-3.0\n"
            f"// {stale}\n"
            "// Co-authored-by: one (x)\n\n"
            "// SPDX-License-Identifier: AGPL-3.0\n"
            "// Co-authored-by: two (y)\n"
            f"// {stale}\n\n"
            "fn main() {}\n",
        )
        applied = self._run(str(path))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        lines = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[1], f"// {COPYRIGHT}")
        self.assertEqual(lines[2], "// Co-authored-by: one (x)")
        self.assertEqual(lines[6], f"// {COPYRIGHT}")
        clean = self._run("--check", str(path))
        self.assertEqual(clean.returncode, 0, clean.stderr)

    def test_year_roll_fixes_a_wrong_start_year(self) -> None:
        path = self._write(
            "backend/src/wrong_start.rs",
            "// SPDX-License-Identifier: AGPL-3.0\n"
            f"// Copyright (C) 2024-{YEAR} Breakdown RS Contributors\n\n"
            "fn main() {}\n",
        )
        check = self._run("--check", str(path))
        self.assertEqual(check.returncode, 1)
        applied = self._run(str(path))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        lines = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[1], f"// {COPYRIGHT}")
        self.assertTrue(lines[1].startswith("// Copyright (C) 2026-"))
        self.assertEqual(self._run("--check", str(path)).returncode, 0)

    def test_year_roll_only_touches_the_line_below_the_spdx_line(self) -> None:
        stale = self._stale_copyright()
        path = self._write(
            "docs/prose.md",
            "<!-- SPDX-License-Identifier: AGPL-3.0 -->\n"
            f"<!-- {COPYRIGHT} -->\n\n"
            "# Doc\n\n"
            f"The example header shows `{stale}`.\n",
        )
        before = path.read_text(encoding="utf-8")
        check = self._run("--check", str(path))
        self.assertEqual(check.returncode, 0, check.stderr)
        applied = self._run(str(path))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertEqual(path.read_text(encoding="utf-8"), before)

    # -- --check -----------------------------------------------------------
    def test_check_reports_offenders_read_only_and_exits_1(self) -> None:
        applied = self._run(str(self.fixture))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        missing = self._write(
            "docs/still_missing.md", "# Not yet headered\n\nBody.\n"
        )
        before = sha256_file(missing)
        result = self._run("--check", str(self.fixture))
        self.assertEqual(result.returncode, 1)
        output = result.stdout + result.stderr
        self.assertIn("still_missing.md", output)
        self.assertIn("file(s) missing an SPDX header", output)
        self.assertEqual(sha256_file(missing), before)

        apply_result = self._run(str(missing))
        self.assertEqual(apply_result.returncode, 0, apply_result.stderr)
        clean = self._run("--check", str(self.fixture))
        self.assertEqual(clean.returncode, 0, clean.stderr)
        self.assertIn("All checked files carry an SPDX header", clean.stdout)

    # -- --dry-run ---------------------------------------------------------
    def test_dry_run_lists_pending_change_and_never_writes(self) -> None:
        applied = self._run(str(self.fixture))
        self.assertEqual(applied.returncode, 0, applied.stderr)
        missing = self._write(
            "docs/second_unheadered.md", "# Second unheadered doc\n\nBody.\n"
        )
        before = sha256_file(missing)
        result = self._run("--dry-run", str(missing))
        self.assertEqual(result.returncode, 0, result.stderr)
        output = result.stdout + result.stderr
        self.assertIn("Would add header to", output)
        self.assertIn("1 file(s) would gain a header", output)
        self.assertEqual(sha256_file(missing), before)

        clean = self._run("--dry-run", str(self.fixture / "docs/openapi.yaml"))
        self.assertEqual(clean.returncode, 0, clean.stderr)
        self.assertIn("Nothing to do", clean.stdout)

    # -- argument errors / help -------------------------------------------
    def test_unknown_option_fails_loudly(self) -> None:
        result = self._run("--bogus", str(self.fixture))
        self.assertEqual(result.returncode, 2)
        self.assertIn("Unknown option: --bogus", result.stderr)
        # Nothing may be written on an unknown option.
        for path in self.authored_files:
            self.assertNotIn(
                "SPDX-License-Identifier",
                path.read_text(encoding="utf-8"),
                f"{path} was modified despite the usage error",
            )

    def test_missing_path_fails_instead_of_passing_vacuously(self) -> None:
        result = self._run("--check", str(self.fixture / "does-not-exist.md"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("No such file or directory", result.stderr)

    def test_help_prints_usage_and_writes_nothing(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage:", result.stdout)
        self.assertIn("--check", result.stdout)


if __name__ == "__main__":
    unittest.main()
