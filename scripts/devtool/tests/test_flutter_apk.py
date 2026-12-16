# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool flutter apk`` (issue #1116).

These port the behavior and safety checks of the deleted
``frontend-flutter/scripts/dev/build-test-apk.sh`` and drive the real devtool
package against isolated temporary repositories with a fake ``flutter`` and
real ``openssl``/``sha256sum``.
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import (  # noqa: E402
    IsolatedRepo,
    make_cert,
    populate_flutter_fixture,
    sha256_file,
)


class FlutterApkTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo()
        self.addCleanup(self.repo.close)
        self.ff_dir = populate_flutter_fixture(self.repo)

    def ff(self, *parts: str) -> Path:
        return self.ff_dir / "/".join(parts)

    def _env(self, **overrides: str) -> dict[str, str]:
        env = {
            "DEV_AUTH_SUB": "dev-sub",
            "DEFAULT_PROJECT_ID": "11111111-1111-7111-8111-111111111111",
        }
        env.update(overrides)
        return env

    def _run(self, args=(), cwd=None, **env: str):
        return self.repo.run_devtool(
            ["flutter", "apk", *args],
            extra_env=self._env(**env),
            cwd=cwd,
        )

    # -- help / usage ------------------------------------------------------
    def test_help_is_usage_only_and_runs_no_tool(self) -> None:
        result = self._run(["--help"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool flutter apk", result.stdout)
        self.assertIn("DEV_AUTH_SUB", result.stdout)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_unknown_argument_is_usage_error_exit_two(self) -> None:
        result = self._run(["--bogus"])
        self.assertEqual(result.returncode, 2)
        self.assertIn("unknown argument", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    # -- success / command construction -----------------------------------
    def test_command_construction_defaults_and_stamped_sha256(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.repo.calls("flutter")
        self.assertEqual(len(calls), 1)
        call = calls[0]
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
        self.assertEqual(call["cwd"], str(self.ff_dir))
        stamped = self.ff("build", "test-apk", "breakdown-dev-0.4.0-21-DEV-1.apk")
        self.assertTrue(stamped.is_file())
        self.assertEqual(
            stamped.read_text(encoding="utf-8"), "fake-apk-bytes\n"
        )
        self.assertIn(f"sha256  : {sha256_file(stamped)}", result.stdout)
        self.assertIn("=== dev test-APK build (issue #475) ===", result.stdout)
        self.assertIn("=== done ===", result.stdout)
        self.assertIn(
            "Identify the build on-device: About dialog shows "
            "'0.4.0+21 · DEV-1'.",
            result.stdout,
        )

    def test_auto_marker_increments_over_existing_stamps(self) -> None:
        test_apk = self.ff("build", "test-apk")
        test_apk.mkdir(parents=True)
        (test_apk / "breakdown-dev-x-DEV-2.apk").write_text("x", encoding="utf-8")
        (test_apk / "breakdown-dev-other.apk").write_text("x", encoding="utf-8")
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=APP_VERSION=0.4.0+21 · DEV-3", args)
        self.assertTrue(
            (test_apk / "breakdown-dev-0.4.0-21-DEV-3.apk").is_file()
        )

    def test_explicit_app_version_is_sanitized_for_filename(self) -> None:
        result = self._run(APP_VERSION="my version/1 · DEV-9")
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=APP_VERSION=my version/1 · DEV-9", args)
        stamped = self.ff(
            "build", "test-apk", "breakdown-dev-my-version-1-DEV-9.apk"
        )
        self.assertTrue(stamped.is_file())
        self.assertIn(f"stamped : {stamped.relative_to(self.ff_dir)}", result.stdout)

    def test_app_version_sanitizing_to_empty_fails_before_build(self) -> None:
        result = self._run(APP_VERSION="···")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("sanitizes to an empty marker", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_invocation_is_cwd_independent(self) -> None:
        result = self.repo.run_devtool(
            ["flutter", "apk"],
            extra_env=self._env(PYTHONPATH=str(self.repo.scripts)),
            cwd=self.repo.root,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.repo.calls("flutter")[0]["cwd"], str(self.ff_dir))

    # -- environment precedence -------------------------------------------
    def test_dotenv_file_is_used_and_process_env_wins(self) -> None:
        self.ff(".env.build-test").write_text(
            "API_BASE=https://file.example:8443\n"
            "DEV_AUTH_SUB=file-sub\n"
            "DEFAULT_PROJECT_ID=file-project\n"
            "APP_VERSION=file-version\n",
            encoding="utf-8",
        )
        result = self.repo.run_devtool(
            ["flutter", "apk"],
            extra_env={"API_BASE": "https://env.example:8443"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=API_BASE=https://env.example:8443", args)
        self.assertIn("--dart-define=DEV_AUTH_SUB=file-sub", args)
        self.assertIn("--dart-define=DEFAULT_PROJECT_ID=file-project", args)
        self.assertIn("--dart-define=APP_VERSION=file-version", args)

    def test_dotenv_file_keeps_first_assignment_for_duplicate_key(self) -> None:
        self.ff(".env.build-test").write_text(
            "DEV_AUTH_SUB=first-sub\n"
            "DEV_AUTH_SUB=second-sub\n"
            "DEFAULT_PROJECT_ID=file-project\n",
            encoding="utf-8",
        )
        result = self.repo.run_devtool(["flutter", "apk"])
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=DEV_AUTH_SUB=first-sub", args)
        self.assertNotIn("--dart-define=DEV_AUTH_SUB=second-sub", args)

    def test_dotenv_file_keeps_single_quotes_in_apk_grammar(self) -> None:
        self.ff(".env.build-test").write_text(
            "DEV_AUTH_SUB='literal-sub'\nDEFAULT_PROJECT_ID=file-project\n",
            encoding="utf-8",
        )
        result = self.repo.run_devtool(["flutter", "apk"])
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=DEV_AUTH_SUB='literal-sub'", args)

    def test_empty_process_variable_counts_as_set_over_dotenv_file(self) -> None:
        self.ff(".env.build-test").write_text(
            "DEV_AUTH_SUB=file-sub\nDEFAULT_PROJECT_ID=file-project\n",
            encoding="utf-8",
        )
        result = self.repo.run_devtool(
            ["flutter", "apk"],
            extra_env={"DEV_AUTH_SUB": "", "DEFAULT_PROJECT_ID": "file-project"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEV_AUTH_SUB", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_dotenv_file_strips_quotes_and_warns_on_malformed_line(self) -> None:
        self.ff(".env.build-test").write_text(
            "# comment\n"
            '\n'
            'API_BASE="https://quoted.example:8443"\n'
            'DEV_AUTH_SUB=file-sub\n'
            'DEFAULT_PROJECT_ID=file-project\n'
            'this is not KEY=VALUE\n',
            encoding="utf-8",
        )
        result = self.repo.run_devtool(["flutter", "apk"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("ignoring line 'this is not KEY=VALUE'", result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("--dart-define=API_BASE=https://quoted.example:8443", args)

    # -- required variables -------------------------------------------------
    def test_missing_default_project_id_fails_before_build(self) -> None:
        result = self._run(DEFAULT_PROJECT_ID="")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEFAULT_PROJECT_ID is empty", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_missing_dev_auth_sub_fails_before_build(self) -> None:
        result = self._run(DEV_AUTH_SUB="")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DEV_AUTH_SUB is empty", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    # -- pinned CA checks ---------------------------------------------------
    def test_placeholder_ca_is_rejected(self) -> None:
        make_cert(self.ff("assets", "certs", "dev", "ca.pem"), "breakdown-dev-ca")
        result = self._run()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("CN=breakdown-dev-ca", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_unparseable_ca_is_rejected(self) -> None:
        self.ff("assets", "certs", "dev", "ca.pem").write_text(
            "not a certificate\n", encoding="utf-8"
        )
        result = self._run()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("X.509", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_missing_ca_is_rejected(self) -> None:
        self.ff("assets", "certs", "dev", "ca.pem").unlink()
        result = self._run()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not found", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    def test_alternate_ca_override_is_ignored(self) -> None:
        make_cert(self.ff("assets", "certs", "alternate-ca.pem"), "breakdown-lan")
        make_cert(self.ff("assets", "certs", "dev", "ca.pem"), "breakdown-dev-ca")
        result = self._run(CA_PEM="assets/certs/alternate-ca.pem")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("CN=breakdown-dev-ca", result.stderr)
        self.assertEqual(self.repo.calls("flutter"), [])

    # -- build failure / output detection ----------------------------------
    def test_flutter_failure_propagates_status_and_stamps_nothing(self) -> None:
        result = self._run(FAKE_FLUTTER_EXIT="3")
        self.assertEqual(result.returncode, 3)
        self.assertIn("fake-flutter stderr", result.stderr)
        stamped = self.ff("build", "test-apk")
        self.assertFalse(any(stamped.glob("*.apk")) if stamped.exists() else False)

    def test_missing_apk_output_fails(self) -> None:
        result = self._run(FAKE_FLUTTER_NO_APK="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("build produced no app-dev-release.apk", result.stderr)
        self.assertIn("--dart-define=API_BASE", " ".join(self.repo.calls("flutter")[0]["args"]))

    # -- API_BASE policy hint (non-fatal) ----------------------------------
    def test_api_base_policy_messages(self) -> None:
        https_result = self._run(API_BASE="https://lan.example:8443")
        self.assertEqual(https_result.returncode, 0, https_result.stderr)
        self.assertIn("(https) — OK", https_result.stdout)

        loopback_result = self._run(API_BASE="http://10.0.2.2:3000")
        self.assertEqual(loopback_result.returncode, 0, loopback_result.stderr)
        self.assertIn("cleartext http to loopback/emulator host 10.0.2.2",
                      loopback_result.stdout)

        remote_result = self._run(API_BASE="http://192.0.2.10:3000")
        self.assertEqual(remote_result.returncode, 0, remote_result.stderr)
        self.assertIn("the app runtime validation rejects it", remote_result.stdout)

        no_scheme_result = self._run(API_BASE="not-a-url")
        self.assertEqual(no_scheme_result.returncode, 0, no_scheme_result.stderr)
        self.assertIn("has no http(s) scheme", no_scheme_result.stdout)

    def test_ignores_flavor_and_entrypoint_overrides(self) -> None:
        result = self._run(FLAVOR="prod", ENTRYPOINT="lib/other.dart")
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.repo.calls("flutter")[0]["args"]
        self.assertIn("dev", args)
        self.assertNotIn("prod", args)
        self.assertNotIn("lib/other.dart", args)


if __name__ == "__main__":
    unittest.main()
