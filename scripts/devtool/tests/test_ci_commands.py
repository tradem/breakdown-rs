# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit tests for the Phase 3 ``devtool ci`` workflow commands."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Sequence
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import SCRIPTS_DIR, write_executable  # noqa: E402

sys.path.insert(0, str(SCRIPTS_DIR))

from devtool import ci, ci_ai, ci_flutter  # noqa: E402


class CiCommandTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="breakdown-ci-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name).resolve()
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.log = self.root / "tool.log"

    def _env(self, **extra: str) -> dict[str, str]:
        env = dict(os.environ)
        env["PATH"] = str(self.bin) + os.pathsep + env.get("PATH", "")
        env["FAKE_LOG"] = str(self.log)
        env.update(extra)
        return env

    def _custom_env(self, **extra: str) -> mock._patch:
        return mock.patch.dict(os.environ, self._env(**extra), clear=True)

    def test_docs_version_and_date(self) -> None:
        output = self.root / "output"
        with self._custom_env(
            REF_NAME="api-v0.71.2", GITHUB_SHA="abcdef1234567",
            HEAD_COMMIT_TS="2026-12-16T10:00:00Z", GITHUB_OUTPUT=str(output),
        ):
            self.assertEqual(ci.docs_version(self.root), 0)
            self.assertEqual(ci.docs_date(self.root), 0)
        text = output.read_text()
        self.assertIn("version=0.71.2", text)
        self.assertIn("date=2026-12-16", text)
        output.write_text("")
        with self._custom_env(
            REF_NAME="main", GITHUB_SHA="abcdef1234567", HEAD_COMMIT_TS="",
            GITHUB_OUTPUT=str(output),
        ):
            self.assertEqual(ci.docs_version(self.root), 0)
            self.assertEqual(ci.docs_date(self.root), 0)
        text = output.read_text()
        self.assertIn("version=dev-abcdef1", text)
        self.assertRegex(text, r"date=\d{4}-\d{2}-\d{2}")

    def test_docs_publish_release_requires_pdf_and_html(self) -> None:
        dist = (
            self.root
            / "backend"
            / "docs"
            / "architecture"
            / "arc42-typst"
            / "dist"
        )
        dist.mkdir(parents=True)
        calls: list[list[str]] = []

        def fake_run_cmd(argv: Sequence[object], **kwargs: object) -> mock.Mock:
            command = [str(part) for part in argv]
            calls.append(command)
            return mock.Mock(
                returncode=1 if command[:3] == ["gh", "release", "view"] else 0,
                stdout="",
            )

        with (
            mock.patch.object(ci, "run_cmd", side_effect=fake_run_cmd),
            mock.patch.object(ci.release_notes, "run", return_value=0) as notes,
            self._custom_env(
                RELEASE_TAG="api-v1.2.3", RUNNER_TEMP=str(self.root)
            ),
        ):
            self.assertEqual(ci.docs_publish_release(self.root), 1)
            self.assertFalse(notes.called)
            (dist / "architecture-1.pdf").write_text("pdf", encoding="utf-8")
            self.assertEqual(ci.docs_publish_release(self.root), 1)
            self.assertFalse(notes.called)
            self.assertFalse(
                any(c[:3] == ["gh", "release", "create"] for c in calls)
            )
            (dist / "architecture-1.html").write_text("html", encoding="utf-8")
            self.assertEqual(ci.docs_publish_release(self.root), 0)
        self.assertTrue(notes.called)
        create = next(
            c for c in calls if c[:3] == ["gh", "release", "create"]
        )
        self.assertIn(
            "backend/docs/architecture/arc42-typst/dist/architecture-1.pdf", create
        )
        self.assertIn(
            "backend/docs/architecture/arc42-typst/dist/architecture-1.html", create
        )

    def test_check_production_deps_fails_when_cargo_tree_fails(self) -> None:
        (self.root / "backend").mkdir()
        write_executable(
            self.bin / "cargo",
            "#!/bin/sh\nexit 7\n",
        )
        with self._custom_env():
            self.assertEqual(ci.check_production_deps(self.root), 7)

    def test_release_image_tags(self) -> None:
        output = self.root / "output"
        with self._custom_env(
            REF_NAME="api-v1.2.3", REGISTRY="ghcr.io", IMAGE_NAME="o/r",
            GITHUB_OUTPUT=str(output),
        ):
            self.assertEqual(ci.release_image_tags(self.root), 0)
        text = output.read_text()
        self.assertIn("tags<<EOF", text)
        self.assertIn("ghcr.io/o/r:api-v1.2.3", text)
        self.assertIn("ghcr.io/o/r:api-v1.2", text)
        self.assertIn("ghcr.io/o/r:api-v1", text)

    def test_mutation_shard_validation_and_combine(self) -> None:
        output = self.root / "output"
        with self._custom_env(GITHUB_OUTPUT=str(output)):
            self.assertEqual(ci.mutants_validate_shards(self.root), 1)
            (self.root / "mutants-fragments" / "mutants-out-weekly-shard-0").mkdir(parents=True)
            (self.root / "mutants-fragments" / "mutants-out-weekly-shard-1").mkdir(parents=True)
        with self._custom_env(
            GITHUB_OUTPUT=str(output), MUTANTS_SHARD_COUNT="2",
        ):
            self.assertEqual(ci.mutants_validate_shards(self.root), 0)
        out_dir = self.root / "mutants-fragments" / "mutants-out-weekly-shard-0"
        (out_dir / "missed.txt").write_text("m1\nm2\n")
        out_dir1 = self.root / "mutants-fragments" / "mutants-out-weekly-shard-1"
        (out_dir1 / "missed.txt").write_text("m3\n")
        with self._custom_env(GITHUB_OUTPUT=str(output)):
            self.assertEqual(ci.mutants_combine_shards(self.root), 0)
        combined = (
            self.root / "backend" / "mutants.out" / "missed.txt"
        ).read_text()
        self.assertEqual(combined, "m1\nm2\nm3\n")
        self.assertIn("missed=3", output.read_text())

    def test_mutation_reports(self) -> None:
        summary = self.root / "summary"
        out = self.root / "backend" / "mutants.out"
        out.mkdir(parents=True)
        with self._custom_env(GITHUB_STEP_SUMMARY=str(summary)):
            self.assertEqual(ci.mutants_report_core(self.root), 0)
        self.assertIn("No surviving mutants", summary.read_text())
        (out / "missed.txt").write_text("mutant-a\n")
        (out / "outcomes.json").write_text(
            json.dumps({"caught": 9, "missed": 1})
        )
        with self._custom_env(GITHUB_STEP_SUMMARY=str(summary)):
            self.assertEqual(ci.mutants_report_security(self.root), 1)
        self.assertIn("❌ Surviving mutants", summary.read_text())

    def test_flutter_version_drift(self) -> None:
        fe = self.root / "frontend-flutter"
        fe.mkdir()
        pubspec = fe / "pubspec.yaml"
        pubspec.write_text("name: app\nversion: 1.2.3-beta.4+7\n")
        with self._custom_env(REF_NAME="main", IS_TAG="false"):
            self.assertEqual(ci_flutter.flutter_version_drift(self.root), 0)
        with self._custom_env(REF_NAME="v1.2.3", IS_TAG="true"):
            self.assertEqual(ci_flutter.flutter_version_drift(self.root), 1)
        pubspec.write_text("version: nope\n")
        with self._custom_env(REF_NAME="main", IS_TAG="false"):
            self.assertEqual(ci_flutter.flutter_version_drift(self.root), 1)

    def test_flutter_coverage_gate_filters_lcov(self) -> None:
        fe = self.root / "frontend-flutter"
        coverage = fe / "coverage"
        coverage.mkdir(parents=True)
        lcov = coverage / "lcov.info"
        lcov.write_text(
            "SF:lib/main.dart\nDA:1,1\nend_of_record\n"
            "SF:lib/model.g.dart\nDA:1,0\nend_of_record\n"
            "SF:vendor/breakdown_api/lib/a.dart\nDA:1,0\nend_of_record\n"
            "SF:test/foo_test.dart\nDA:1,0\nend_of_record\n"
        )
        write_executable(
            self.bin / "coverde",
            "#!/bin/sh\necho \"coverde $*\" >> \"$FAKE_LOG\"\n",
        )
        with self._custom_env():
            self.assertEqual(ci_flutter.flutter_coverage_gate(self.root), 0)
        filtered = lcov.read_text()
        self.assertIn("SF:lib/main.dart", filtered)
        self.assertNotIn("model.g.dart", filtered)
        self.assertNotIn("vendor/breakdown_api", filtered)
        self.assertNotIn("test/foo_test.dart", filtered)
        self.assertIn("coverde check 80 --file-coverage-log-level overview", self.log.read_text())

    def test_gitleaks_scoped_push_args(self) -> None:
        write_executable(
            self.bin / "gitleaks",
            "#!/bin/sh\nprintf 'gitleaks' >> \"$FAKE_LOG\"\n"
            "for a in \"$@\"; do printf ' [%s]' \"$a\" >> \"$FAKE_LOG\"; done\n"
            "printf '\\n' >> \"$FAKE_LOG\"\n",
        )
        write_executable(
            self.bin / "git",
            "#!/bin/sh\nprintf 'git %s\\n' \"$*\" >> \"$FAKE_LOG\"\n",
        )
        env = self._env(
            GITHUB_EVENT_NAME="push",
            GITLEAKS_CONFIG="frontend-flutter/.gitleaks.toml",
            GITLEAKS_REPORT_PATH="/tmp/out.sarif",
            GITLEAKS_SCOPE="frontend-flutter",
        )
        with mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(ci.gitleaks(self.root), 0)
        logged = self.log.read_text()
        self.assertIn("[--config=frontend-flutter/.gitleaks.toml]", logged)
        self.assertIn("[--log-opts=-- frontend-flutter]", logged)

    def test_pull_images_retries_and_fails(self) -> None:
        state = self.root / "attempt"
        write_executable(
            self.bin / "docker",
            "#!/bin/sh\n"
            "echo \"$*\" >> \"$FAKE_LOG\"\n"
            "count=0; [ -f \"$STATE\" ] && count=$(cat \"$STATE\")\n"
            "count=$((count + 1)); echo \"$count\" > \"$STATE\"\n"
            "if [ \"$count\" -lt 2 ]; then exit 1; fi\n"
            "exit 0\n",
        )
        write_executable(
            self.bin / "sleep",
            "#!/bin/sh\necho \"sleep $*\" >> \"$FAKE_LOG\"\n",
        )
        env = self._env(
            DOCKER_PULL_IMAGES="postgres:16", STATE=str(state),
        )
        with mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(ci_ai.pull_images(self.root), 0)
        log = self.log.read_text()
        self.assertEqual(log.count("pull postgres:16"), 2)
        self.assertIn("sleep 5", log)


if __name__ == "__main__":
    unittest.main()
