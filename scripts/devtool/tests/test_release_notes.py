# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool release-notes`` (ADR-020 D9)."""

from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo  # noqa: E402

CHANGELOG = """# Changelog

## [Unreleased]

### Added

- an unreleased entry that must never reach a release body

## [api-v9.9.9] – Released 2026-01-02

- Shipped artifact: `ghcr.io/<owner>/<repo>:api-v9.9.9` (immutable, SHA-pinned digest).
- Companion crate versions at this release: `core 1.0.0`, `infra 2.0.0`, `api 9.9.9`.

### Added

- **Fixture entry.** The curated prose of the release.

### Fixed

- **Second subsection** survives the extraction.

## [api-v9.9.8] – 2026-01-01

- a previous release that must never appear
"""


class ReleaseNotesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-release-notes-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        self.backend.mkdir(parents=True)
        (self.backend / "CHANGELOG.md").write_text(CHANGELOG, encoding="utf-8")
        self._git("init", "-q")
        self._git("config", "user.email", "test@example.invalid")
        self._git("config", "user.name", "Test")
        self._git("remote", "add", "origin", "git@github.com:acme/widget.git")

    def _git(self, *args: str) -> str:
        return subprocess.run(
            ["git", *args],
            cwd=str(self.repo.root),
            env=self.repo.base_env(),
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["release-notes", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    # -- curated ------------------------------------------------------------
    def test_curated_file_wins_verbatim_minus_header(self) -> None:
        notes = self.backend / "RELEASE-NOTES"
        notes.mkdir()
        (notes / "api-v9.9.9.md").write_text(
            "<!-- SPDX-License-Identifier: AGPL-3.0 -->\n"
            "<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->\n"
            "\n"
            "## Backend API image release `api-v9.9.9`\n"
            "\n"
            "Curated body: the reviewed prose, with its own upgrade guidance.\n",
            encoding="utf-8",
        )
        result = self._run("api-v9.9.9")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(
            result.stdout.startswith("## Backend API image release `api-v9.9.9`\n")
        )
        self.assertIn("Curated body: the reviewed prose", result.stdout)
        self.assertNotIn("**Full diff:**", result.stdout)
        self.assertNotIn("SPDX-License-Identifier", result.stdout)
        self.assertNotIn("**Fixture entry.**", result.stdout)

    def test_curated_out_writes_file_with_clean_stdout(self) -> None:
        notes = self.backend / "RELEASE-NOTES"
        notes.mkdir()
        (notes / "api-v9.9.9.md").write_text(
            "<!-- SPDX-License-Identifier: AGPL-3.0 -->\n"
            "\n# Body\n",
            encoding="utf-8",
        )
        out = self.repo.root / "notes.md"
        result = self._run("api-v9.9.9", "--out", str(out))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(out.read_text(encoding="utf-8"), "# Body\n")
        self.assertIn("(curated, 1 lines)", result.stderr)

    # -- help / errors ------------------------------------------------------
    def test_help_documents_sources_env_and_previous(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        for needle in (
            "RELEASE-NOTES/<tag>.md",
            "section of `backend/CHANGELOG.md`",
            "Neither exists → exit 2",
            "RELEASE_CHANGELOG",
            "RELEASE_NOTES_DIR",
            "RELEASE_REPO",
            "RELEASE_BODY_CHAR_LIMIT",
            "--previous",
        ):
            self.assertIn(needle, result.stdout)

    def test_usage_and_derivation_errors(self) -> None:
        self.assertEqual(self._run().returncode, 1)
        self.assertEqual(self._run("api-v9.9.9", "--nonsense").returncode, 1)
        self.assertEqual(self._run("v0.3.0").returncode, 1)
        missing = self._run("api-v9.9.7")
        self.assertEqual(missing.returncode, 2)
        self.assertIn("api-v9.9.7", missing.stderr)
        self.assertIn("Cut '## [Unreleased]' into a dated section", missing.stderr)
        self.assertIn("backend/RELEASE-NOTES/api-v9.9.7.md", missing.stderr)

    # -- derived render -----------------------------------------------------
    def test_derived_section_render_with_previous_diff_and_placeholders(self) -> None:
        result = self._run(
            "api-v9.9.9", "--previous", "api-v9.9.8", "--out",
            str(self.repo.root / "out.md"),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "")
        body = (self.repo.root / "out.md").read_text(encoding="utf-8")
        self.assertIn("**Fixture entry.** The curated prose of the release.", body)
        self.assertIn("**Second subsection** survives the extraction.", body)
        self.assertNotIn("an unreleased entry", body)
        self.assertNotIn("a previous release that must never appear", body)
        self.assertNotIn("## [api-v9.9.9]", body)
        self.assertIn("## Backend API image release `api-v9.9.9`", body)
        self.assertIn("ghcr.io/acme/widget:api-v9.9.9", body)
        self.assertIn(
            "Moving tags `api-v9.9` (latest patch) and `api-v9` (latest minor)",
            body,
        )
        self.assertIn(
            "https://github.com/acme/widget/blob/api-v9.9.9/backend/CHANGELOG.md",
            body,
        )
        self.assertIn("compare/api-v9.9.8...api-v9.9.9", body)
        self.assertNotIn("<owner>/<repo>", body)
        self.assertIn("Shipped artifact: `ghcr.io/acme/widget:api-v9.9.9`", body)
        self.assertIn("wrote ", result.stderr)

    def test_owner_repo_derivation_https_and_github_env(self) -> None:
        self._git("remote", "set-url", "origin", "https://github.com/acme/widget.git")
        https_body = self._run("api-v9.9.9", "--previous", "api-v9.9.8").stdout
        self.assertIn("ghcr.io/acme/widget:api-v9.9.9", https_body)
        env_body = self._run(
            "api-v9.9.9",
            "--previous",
            "api-v9.9.8",
            GITHUB_REPOSITORY="other-org/other-repo",
        ).stdout
        self.assertIn("ghcr.io/other-org/other-repo:api-v9.9.9", env_body)

    def test_underivable_slug_fails_loudly(self) -> None:
        self._git("remote", "remove", "origin")
        result = self._run("api-v9.9.9")
        self.assertEqual(result.returncode, 1)
        self.assertIn("RELEASE_REPO=owner/repo", result.stderr)

    def test_truncation_is_loud_at_line_boundary(self) -> None:
        changelog = [
            "# Changelog\n\n## [Unreleased]\n\n## [api-v9.9.9] – Released 2026-01-02\n\n",
            "- Shipped artifact: `ghcr.io/<owner>/<repo>:api-v9.9.9`.\n",
            "- Companion crate versions at this release: `core 1.0.0`, `infra 2.0.0`, `api 9.9.9`.\n\n### Added\n\n",
        ]
        for index in range(1, 61):
            changelog.append(
                f"- **Long entry {index:02d}.** " + "filler prose " * 12 + "\n"
            )
        changelog.append("\n## [api-v9.9.8] – 2026-01-01\n\n- previous\n")
        (self.backend / "CHANGELOG.md").write_text(
            "".join(changelog), encoding="utf-8"
        )
        result = self._run(
            "api-v9.9.9",
            "--previous",
            "api-v9.9.8",
            RELEASE_REPO="acme/widget",
            RELEASE_BODY_CHAR_LIMIT="2400",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("## Backend API image release", result.stdout)
        self.assertLessEqual(len(result.stdout), 2400)
        self.assertIn("_truncated at the release-note character limit", result.stdout)
        self.assertIn("blob/api-v9.9.9/backend/CHANGELOG.md", result.stdout)
        self.assertIn("compare/api-v9.9.8...api-v9.9.9", result.stdout)
        self.assertNotIn("**Long entry 60.**", result.stdout)
        self.assertIn("truncated; the full entry stays in the changelog", result.stderr)

    def test_no_previous_omits_diff_footer(self) -> None:
        body = self._run("api-v9.9.9", RELEASE_REPO="acme/widget").stdout
        self.assertNotIn("**Full diff:**", body)


if __name__ == "__main__":
    unittest.main()
