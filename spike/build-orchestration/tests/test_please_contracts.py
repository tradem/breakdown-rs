# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Contract tests for the Please candidate (issue #1010, phase 4).

Drives the real `.plzconfig` + local build_defs library + root BUILD targets
from an isolated temporary repository with fake cargo/flutter/docker and the
real reset-dev-data.sh wrapper over its documented RESET_DEV_DATA_BIN seam.
"""

from __future__ import annotations

import os
import shutil
import unittest

from harness import (
    FIXTURE_BIN,
    IsolatedRepo,
    make_cert,
    populate_minimal_sources,
    populate_please_fixture,
)


def plz_bin() -> str:
    return os.environ.get("PLZ_BIN") or shutil.which("please") or "please"


class PleaseContractTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo()
        self.addCleanup(self.repo.close)
        populate_minimal_sources(self.repo)
        populate_please_fixture(self.repo)

    def plz(self, *args: str, **env: str):
        extra = {"SPIKE_FAKE_LOG": str(self.repo.log)}
        extra.update(env)
        return self.repo.run([plz_bin(), *args], extra_env=extra)

    def ff(self, *parts: str):
        return self.repo.root / "frontend-flutter" / "/".join(parts)

    def out(self, *parts: str):
        return self.repo.root / "plz-out" / "gen" / "/".join(parts)

    # -- scenario 2: flutter analyze --------------------------------------
    def test_flutter_analyze_builds_with_native_command(self) -> None:
        result = self.plz("build", "//:flutter_analyze")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.repo.calls("flutter")
        self.assertEqual(
            [c["args"] for c in calls],
            [
                ["pub", "get", "--offline"],
                ["analyze", "--no-fatal-infos"],
            ],
        )
        self.assertTrue(calls[0]["cwd"].endswith("/plz-out/tmp/flutter_analyze._build/_work/app"))
        log = self.out("flutter_analyze.log")
        self.assertTrue(log.exists())
        self.assertIn("fake-flutter stdout", log.read_text(encoding="utf-8"))

    def test_flutter_analyze_cache_reuse_and_invalidation(self) -> None:
        first = self.plz("build", "//:flutter_analyze")
        self.assertEqual(first.returncode, 0, first.stderr)
        first_calls = len(self.repo.calls("flutter"))
        self.assertEqual(first_calls, 2)

        second = self.plz("build", "//:flutter_analyze")
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual(len(self.repo.calls("flutter")), first_calls)

        self.ff("lib", "main.dart").write_text(
            "void main() { print('changed'); }\n", encoding="utf-8"
        )
        third = self.plz("build", "//:flutter_analyze")
        self.assertEqual(third.returncode, 0, third.stderr)
        self.assertGreater(len(self.repo.calls("flutter")), first_calls)

    def test_flutter_analyze_failure_is_not_reported_as_current(self) -> None:
        failed = self.plz(
            "build",
            "//:flutter_analyze",
            SPIKE_FAKE_FLUTTER_EXIT="3",
            SPIKE_FAKE_FLUTTER_FAIL_SUBCOMMAND="analyze",
        )
        self.assertNotEqual(failed.returncode, 0)
        calls = [c["args"] for c in self.repo.calls("flutter")]
        self.assertIn(["analyze", "--no-fatal-infos"], calls)
        self.assertFalse(self.out("flutter_analyze.log").exists())
        # A later successful run must not be served from the failed attempt.
        ok = self.plz("build", "//:flutter_analyze")
        self.assertEqual(ok.returncode, 0, ok.stderr)

    def test_flutter_analyze_dependency_setup_failure_is_separate(self) -> None:
        failed = self.plz(
            "build",
            "//:flutter_analyze",
            SPIKE_FAKE_FLUTTER_EXIT="3",
            SPIKE_FAKE_FLUTTER_FAIL_SUBCOMMAND="pub",
        )
        self.assertNotEqual(failed.returncode, 0)
        calls = [c["args"] for c in self.repo.calls("flutter")]
        self.assertIn(["pub", "get", "--offline"], calls)
        self.assertNotIn(["analyze", "--no-fatal-infos"], calls)

    # -- scenario 2: flutter test -----------------------------------------
    def test_flutter_test_runs_through_plz_test(self) -> None:
        result = self.plz("test", "//:flutter_test")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.repo.calls("flutter")
        self.assertEqual(
            [c["args"] for c in calls],
            [["pub", "get", "--offline"], ["test"]],
        )

    def test_flutter_test_failure_fails_the_target(self) -> None:
        result = self.plz(
            "test",
            "//:flutter_test",
            SPIKE_FAKE_FLUTTER_EXIT="3",
            SPIKE_FAKE_FLUTTER_FAIL_SUBCOMMAND="test",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(["test"], [c["args"] for c in self.repo.calls("flutter")])

    def test_flutter_test_dependency_setup_failure_is_separate(self) -> None:
        result = self.plz(
            "test",
            "//:flutter_test",
            SPIKE_FAKE_FLUTTER_EXIT="3",
            SPIKE_FAKE_FLUTTER_FAIL_SUBCOMMAND="pub",
        )
        self.assertNotEqual(result.returncode, 0)
        calls = [c["args"] for c in self.repo.calls("flutter")]
        self.assertIn(["pub", "get", "--offline"], calls)
        self.assertNotIn(["test"], calls)

    # -- scenario 1: cargo test -------------------------------------------
    def test_rust_test_core_runs_through_plz_test(self) -> None:
        result = self.plz("test", "//:rust_test_core")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.repo.calls("cargo")
        self.assertEqual(len(calls), 1)
        self.assertEqual(
            calls[0]["args"], ["test", "--offline", "-p", "breakdown_core"]
        )
        self.assertTrue(calls[0]["cwd"].endswith("/backend"))

    def test_rust_test_core_failure_fails_the_target(self) -> None:
        result = self.plz(
            "test", "//:rust_test_core", SPIKE_FAKE_CARGO_EXIT="7"
        )
        self.assertNotEqual(result.returncode, 0)

    # -- scenario 3: development APK --------------------------------------
    def _apk_env(self, **overrides: str) -> dict[str, str]:
        env = {
            "DEV_AUTH_SUB": "dev-sub",
            "DEFAULT_PROJECT_ID": "11111111-1111-7111-8111-111111111111",
        }
        env.update(overrides)
        return env

    def test_flutter_apk_builds_with_declarative_command(self) -> None:
        result = self.plz(
            "build",
            "//:flutter_apk_dev",
            APP_VERSION="0.4.0+21 · DEV-1",
            **self._apk_env(),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        build_calls = [
            c
            for c in self.repo.calls("flutter")
            if c["args"][:2] == ["build", "apk"]
        ]
        self.assertEqual(len(build_calls), 1)
        self.assertEqual(
            build_calls[0]["args"],
            [
                "build",
                "apk",
                "--release",
                "--flavor",
                "dev",
                "-t",
                "lib/main.dart",
                "--dart-define=API_BASE=http://10.0.2.2:3000",
                "--dart-define=DEV_AUTH_SUB=dev-sub",
                "--dart-define=DEFAULT_PROJECT_ID=11111111-1111-7111-8111-111111111111",
                "--dart-define=APP_VERSION=0.4.0+21 · DEV-1",
            ],
        )
        apk = self.out("flutter_apk_dev.apk")
        self.assertTrue(apk.exists())
        self.assertEqual(apk.read_text(encoding="utf-8"), "fake-apk-bytes\n")

    def test_flutter_apk_requires_dev_auth_sub_before_any_build(self) -> None:
        result = self.plz(
            "build",
            "//:flutter_apk_dev",
            DEFAULT_PROJECT_ID="11111111-1111-7111-8111-111111111111",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEV_AUTH_SUB is empty", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_requires_default_project_id_before_any_build(self) -> None:
        result = self.plz(
            "build", "//:flutter_apk_dev", DEV_AUTH_SUB="dev-sub"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "DEFAULT_PROJECT_ID is empty", result.stderr + result.stdout
        )
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_rejects_placeholder_ca(self) -> None:
        make_cert(self.ff("assets", "certs", "dev", "ca.pem"), "breakdown-dev-ca")
        result = self.plz("build", "//:flutter_apk_dev", **self._apk_env())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "CN=breakdown-dev-ca", result.stderr + result.stdout
        )
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_rejects_unparseable_ca(self) -> None:
        self.ff("assets", "certs", "dev", "ca.pem").write_text(
            "not a certificate\n", encoding="utf-8"
        )
        result = self.plz("build", "//:flutter_apk_dev", **self._apk_env())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("X.509", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_rejects_missing_ca(self) -> None:
        self.ff("assets", "certs", "dev", "ca.pem").unlink()
        result = self.plz("build", "//:flutter_apk_dev", **self._apk_env())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "not found", result.stderr + result.stdout
        )
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_fails_when_build_produces_no_apk(self) -> None:
        result = self.plz(
            "build",
            "//:flutter_apk_dev",
            SPIKE_FAKE_FLUTTER_NO_APK="1",
            **self._apk_env(),
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "build produced no app-dev-release.apk",
            result.stderr + result.stdout,
        )

    def test_flutter_apk_cache_invalidates_on_certificate_change(self) -> None:
        first = self.plz("build", "//:flutter_apk_dev", **self._apk_env())
        self.assertEqual(first.returncode, 0, first.stderr)
        first_calls = len(
            [c for c in self.repo.calls("flutter") if c["args"][:2] == ["build", "apk"]]
        )
        self.assertEqual(first_calls, 1)

        reuse = self.plz("build", "//:flutter_apk_dev", **self._apk_env())
        self.assertEqual(reuse.returncode, 0, reuse.stderr)
        self.assertEqual(
            len(
                [
                    c
                    for c in self.repo.calls("flutter")
                    if c["args"][:2] == ["build", "apk"]
                ]
            ),
            first_calls,
        )

        # A relevant input change (the pinned certificate) must invalidate.
        make_cert(self.ff("assets", "certs", "dev", "ca.pem"), "breakdown-lan-test-ca-2")
        rebuilt = self.plz("build", "//:flutter_apk_dev", **self._apk_env())
        self.assertEqual(rebuilt.returncode, 0, rebuilt.stderr)
        self.assertGreater(
            len(
                [
                    c
                    for c in self.repo.calls("flutter")
                    if c["args"][:2] == ["build", "apk"]
                ]
            ),
            first_calls,
        )

    # -- scenario 4: docker ------------------------------------------------
    def test_docker_image_builds_local_image_and_stamps_tag(self) -> None:
        result = self.plz("build", "//:docker_api_image")
        self.assertEqual(result.returncode, 0, result.stderr)
        call = self.repo.calls("docker")[0]
        self.assertEqual(
            call["args"],
            [
                "build",
                "-f",
                "backend/Dockerfile",
                "-t",
                "breakdown-api:local",
                "backend",
            ],
        )
        stamp = self.out("docker_api_image.tag")
        self.assertTrue(stamp.exists())
        self.assertEqual(stamp.read_text(encoding="utf-8"), "breakdown-api:local\n")

    def test_docker_image_failure_fails_the_target(self) -> None:
        result = self.plz(
            "build", "//:docker_api_image", SPIKE_FAKE_DOCKER_EXIT="5"
        )
        self.assertNotEqual(result.returncode, 0)

    # -- scenario 5: non-destructive dev command --------------------------
    def _reset_env(self) -> dict[str, str]:
        return {
            "DATABASE_URL": "postgres://postgres@127.0.0.1:5432/breakdown",
            "SIERRADB_URL": "sierradb://127.0.0.1:9090",
            "RESET_DEV_DATA_BIN": str(FIXTURE_BIN / "reset-dev-data"),
        }

    def test_dev_reset_run_forwards_args_to_plan(self) -> None:
        result = self.plz(
            "run",
            "//:dev_reset",
            "--",
            "plan",
            "--level",
            "business",
            **self._reset_env(),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        call = self.repo.calls("reset-dev-data")[0]
        self.assertEqual(
            call["args"],
            [
                "--level",
                "business",
                "--phase",
                "export",
                "--dry-run",
                "--env",
                "dev",
            ],
        )
        self.assertEqual(call["cwd"], str(self.repo.root / "backend"))

    def test_dev_reset_run_preserves_bash_source_root_resolution_for_help(self) -> None:
        result = self.plz(
            "run", "//:dev_reset", "--", "--help", **self._reset_env()
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("reset-dev-data.sh", result.stdout)
        self.assertEqual(self.repo.calls("reset-dev-data"), [])


if __name__ == "__main__":
    unittest.main()
