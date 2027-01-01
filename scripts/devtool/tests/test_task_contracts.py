# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Contract tests for the Task command surface (ADR-043, issue #1116).

Moved from the issue #1010 spike during the Phase 4 cleanup. Drives the real
``Taskfile.yml`` + ``tasks/*.yml`` from an isolated temporary repository with
the deterministic fake cargo/flutter/docker/reset-dev-data fixtures.
"""

from __future__ import annotations

import os
import shutil
import unittest

from harness import (  # noqa: E402
    REPO_ROOT,
    IsolatedRepo,
    make_cert,
    populate_task_fixture,
)


def task_bin() -> str:
    return os.environ.get("TASK_BIN") or shutil.which("task") or "task"


def task_available() -> bool:
    candidate = os.environ.get("TASK_BIN") or "task"
    return shutil.which(candidate) is not None


class TaskContractTest(unittest.TestCase):
    def setUp(self) -> None:
        if not task_available():
            self.skipTest("task binary not on PATH; set TASK_BIN to run contract tests")
        self.repo = IsolatedRepo()
        self.addCleanup(self.repo.close)
        populate_task_fixture(self.repo)
        shutil.copy2(REPO_ROOT / "Taskfile.yml", self.repo.root / "Taskfile.yml")
        shutil.copytree(REPO_ROOT / "tasks", self.repo.root / "tasks")

    # -- helpers -----------------------------------------------------------
    def task(self, *args: str, **env: str):
        return self.repo.run([task_bin(), *args], extra_env=env, cwd=self.repo.root)

    def ff(self, *parts: str):
        return self.repo.root / "frontend-flutter" / "/".join(parts)

    # -- public surface ----------------------------------------------------
    def test_public_surface_is_namespaced_and_hides_internal_helpers(self) -> None:
        result = self.task("--list-all")
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in (
            "rust:test",
            "flutter:analyze",
            "flutter:test",
            "flutter:apk",
            "docker:api",
            "dev:reset",
            "dev:reset-plan",
            "dev:model-value",
            "dev:model-value-test",
        ):
            self.assertIn(name, result.stdout)
        self.assertNotIn("require-cargo", result.stdout)
        self.assertNotIn("check-dev-ca", result.stdout)

    def test_dry_run_shows_expanded_command_construction(self) -> None:
        result = self.task("--dry", "flutter:analyze")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "flutter analyze --no-fatal-infos", result.stdout + result.stderr
        )
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_shared_tasks_avoid_misleading_incremental_declarations(self) -> None:
        # Evaluation finding (issues #1010 phase 3): neither `flutter analyze`
        # nor `flutter test` has an output artifact, and the dev APK filename
        # is derived procedurally from APP_VERSION/DEV-<n>. Declaring
        # sources/generates/status on the shared tasks would silently skip
        # runs or freeze the marker, so the library deliberately omits them.
        for taskfile in (REPO_ROOT / "tasks").glob("*.yml"):
            text = taskfile.read_text(encoding="utf-8")
            for key in ("sources:", "generates:", "status:"):
                self.assertNotIn(key, text, f"{taskfile}: {key}")

    # -- rust --------------------------------------------------------------
    def test_rust_test_runs_in_backend_with_default_crate(self) -> None:
        result = self.task("rust:test")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.repo.calls("cargo")
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["args"], ["test", "-p", "breakdown_core"])
        self.assertEqual(calls[0]["cwd"], str(self.repo.root / "backend"))
        self.assertEqual(calls[0]["env"]["CARGO_TERM_COLOR"], "always")

    def test_rust_test_accepts_crate_parameter(self) -> None:
        result = self.task("rust:test", "CRATE=api", "ARGS=--lib")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.repo.calls("cargo")[0]["args"], ["test", "-p", "api", "--lib"]
        )

    def test_rust_tool_failure_default_exit_code_is_tasks_own_code(self) -> None:
        # Finding: without `--exit-code` Task maps every command failure to its
        # own exit code 201; the child's code is NOT propagated by default.
        result = self.task("rust:test", FAKE_CARGO_EXIT="7")
        self.assertEqual(result.returncode, 201)
        self.assertIn("fake-cargo stdout", result.stdout)
        self.assertIn("fake-cargo stderr", result.stderr)

    def test_rust_tool_failure_exit_code_passthrough_flag(self) -> None:
        result = self.task("-x", "rust:test", FAKE_CARGO_EXIT="7")
        self.assertEqual(result.returncode, 7)
        self.assertIn("fake-cargo stderr", result.stderr)

    # -- flutter analyze/test ---------------------------------------------
    def test_flutter_analyze_invariant_command(self) -> None:
        result = self.task("flutter:analyze")
        self.assertEqual(result.returncode, 0, result.stderr)
        call = self.repo.calls("flutter")[0]
        self.assertEqual(call["args"], ["analyze", "--no-fatal-infos"])
        self.assertEqual(call["cwd"], str(self.repo.root / "frontend-flutter"))

    def test_flutter_test_forwards_named_arguments(self) -> None:
        result = self.task("flutter:test", "ARGS=test/widget_test.dart --coverage")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.repo.calls("flutter")[0]["args"],
            ["test", "test/widget_test.dart", "--coverage"],
        )

    def test_flutter_test_tool_failure_propagates_with_exit_code_flag(self) -> None:
        result = self.task(
            "-x", "flutter:test", FAKE_FLUTTER_EXIT="3"
        )
        self.assertEqual(result.returncode, 3)
        self.assertIn("fake-flutter stdout", result.stdout)
        self.assertIn("fake-flutter stderr", result.stderr)

    # -- flutter apk -------------------------------------------------------
    def _apk_env(self, **overrides: str) -> dict[str, str]:
        env = {
            "DEV_AUTH_SUB": "dev-sub",
            "DEFAULT_PROJECT_ID": "11111111-1111-7111-8111-111111111111",
        }
        env.update(overrides)
        return env

    def test_flutter_apk_command_construction_and_output_detection(self) -> None:
        result = self.task("flutter:apk", **self._apk_env(APP_VERSION="0.4.0+21 · DEV-1"))
        self.assertEqual(result.returncode, 0, result.stderr)
        call = self.repo.calls("flutter")[0]
        self.assertEqual(
            call["args"],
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
        self.assertEqual(call["cwd"], str(self.repo.root / "frontend-flutter"))

    def test_flutter_apk_requires_dev_auth_sub_before_any_build(self) -> None:
        result = self.task(
            "flutter:apk",
            DEFAULT_PROJECT_ID="11111111-1111-7111-8111-111111111111",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEV_AUTH_SUB", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_requires_default_project_id_before_any_build(self) -> None:
        result = self.task("flutter:apk", DEV_AUTH_SUB="dev-sub")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEFAULT_PROJECT_ID", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_rejects_placeholder_ca(self) -> None:
        make_cert(self.ff("assets", "certs", "dev", "ca.pem"), "breakdown-dev-ca")
        result = self.task("flutter:apk", **self._apk_env())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("CN=breakdown-dev-ca", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_rejects_unparseable_ca(self) -> None:
        self.ff("assets", "certs", "dev", "ca.pem").write_text(
            "not a certificate\n", encoding="utf-8"
        )
        result = self.task("flutter:apk", **self._apk_env())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("X.509", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_rejects_missing_ca(self) -> None:
        self.ff("assets", "certs", "dev", "ca.pem").unlink()
        result = self.task("flutter:apk", **self._apk_env())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not found", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_fails_when_build_produces_no_apk(self) -> None:
        result = self.task(
            "flutter:apk", **self._apk_env(FAKE_FLUTTER_NO_APK="1")
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("build produced no app-dev-release.apk", result.stderr + result.stdout)

    def test_flutter_apk_ignores_alternate_ca_pem_override(self) -> None:
        # The APK embeds assets/certs/dev/ca.pem. A valid alternate CA path
        # must not satisfy the pre-build check while the bundled asset is the
        # committed placeholder.
        make_cert(
            self.ff("assets", "certs", "alternate-ca.pem"),
            "breakdown-lan-test-ca",
        )
        make_cert(self.ff("assets", "certs", "dev", "ca.pem"), "breakdown-dev-ca")
        result = self.task(
            "flutter:apk",
            "CA_PEM=assets/certs/alternate-ca.pem",
            **self._apk_env(),
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("CN=breakdown-dev-ca", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_flutter_apk_ignores_flavor_and_entrypoint_overrides(self) -> None:
        result = self.task(
            "flutter:apk",
            "FLAVOR=prod",
            "ENTRYPOINT=lib/other.dart",
            **self._apk_env(),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("dev", args)
        self.assertNotIn("prod", args)
        self.assertNotIn("lib/other.dart", args)
        self.assertEqual(
            args[args.index("--flavor"): args.index("--flavor") + 4],
            ["--flavor", "dev", "-t", "lib/main.dart"],
        )

    def test_flutter_apk_dotenv_precedence_process_env_wins(self) -> None:
        self.ff(".env.build-test").write_text(
            "API_BASE=https://file.example:8443\n"
            "DEV_AUTH_SUB=file-sub\n"
            "DEFAULT_PROJECT_ID=file-project\n"
            "APP_VERSION=file-version\n",
            encoding="utf-8",
        )
        result = self.task("flutter:apk", API_BASE="https://env.example:8443")
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=API_BASE=https://env.example:8443", args)
        self.assertIn("--dart-define=DEV_AUTH_SUB=file-sub", args)
        self.assertIn("--dart-define=DEFAULT_PROJECT_ID=file-project", args)
        self.assertIn("--dart-define=APP_VERSION=file-version", args)

    def test_flutter_apk_empty_process_env_wins_over_dotenv_file(self) -> None:
        # Preserves build-test-apk.sh: a variable that is present in the
        # environment (even empty) beats the .env.build-test file.
        self.ff(".env.build-test").write_text(
            "API_BASE=https://file.example:8443\n"
            "DEV_AUTH_SUB=file-sub\n"
            "DEFAULT_PROJECT_ID=file-project\n",
            encoding="utf-8",
        )
        result = self.task(
            "flutter:apk",
            DEV_AUTH_SUB="",
            DEFAULT_PROJECT_ID="file-project",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEV_AUTH_SUB", result.stderr + result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    # -- docker ------------------------------------------------------------
    def test_docker_api_build_command(self) -> None:
        result = self.task("docker:api")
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
        self.assertEqual(call["cwd"], str(self.repo.root))

    def test_docker_tool_failure_propagates_with_exit_code_flag(self) -> None:
        result = self.task("-x", "docker:api", FAKE_DOCKER_EXIT="5")
        self.assertEqual(result.returncode, 5)

    # -- dev reset (non-destructive only) ---------------------------------
    def _reset_env(self) -> dict[str, str]:
        return {
            "DATABASE_URL": "postgres://postgres@127.0.0.1:5432/breakdown",
            "RESET_DEV_DATA_BIN": str(self.repo.bin_dir / "reset-dev-data"),
        }

    def test_dev_reset_forwards_cli_args_to_plan(self) -> None:
        result = self.task(
            "dev:reset", "--", "plan", "--level", "business", **self._reset_env()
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

    def test_dev_reset_forwards_help_and_never_runs_the_binary(self) -> None:
        result = self.task("dev:reset", "--", "--help", **self._reset_env())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool reset", result.stdout)
        self.assertEqual(self.repo.calls("reset-dev-data"), [])

    def test_dev_reset_plan_convenience_is_dry_run_only(self) -> None:
        result = self.task("dev:reset-plan", **self._reset_env())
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


if __name__ == "__main__":
    unittest.main()
