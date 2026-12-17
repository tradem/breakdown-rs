# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Ported guard tests for Flutter review/release devtool commands."""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo, write_executable  # noqa: E402

FAKE_DART = r'''#!/usr/bin/env python3
import os
import sys

args = sys.argv[1:]
if args[:1] == ["--version"]:
    print(f'Dart SDK version: {os.environ["FAKE_DART_VERSION"]} (stable) (Wed Nov 4 16:28:39 2026 -0800) on "linux_x64"')
    sys.exit(0)
if args[:1] == ["compile"]:
    mode = os.environ["FAKE_DART_COMPILE"]
    if mode == "ok":
        print(f"Generated: {args[4]}")
        sys.exit(0)
    if mode == "linearscan":
        sys.stderr.write("../../runtime/vm/compiler/backend/linearscan.cc: 3013: error: unreachable code\n")
        sys.stderr.write("Error: AOT compilation failed\n")
        sys.exit(254)
    if mode == "other":
        sys.stderr.write("repro.dart:7:3: Error: Expected a declaration, but got end of file.\n")
        sys.exit(254)
    sys.exit(99)
sys.exit(99)
'''

FAKE_GH = r'''#!/usr/bin/env python3
import os
import shutil
import sys
from pathlib import Path

args = sys.argv[1:]
if args[:2] == ["release", "view"]:
    sys.exit(1)
if args[:2] == ["release", "create"]:
    Path(os.environ["CAPTURE_ARGS"]).write_text(" ".join(args) + "\n")
    if "--notes-file" in args:
        src = args[args.index("--notes-file") + 1]
        shutil.copyfile(src, os.environ["CAPTURE_NOTES"])
    sys.exit(0)
if args[:2] == ["release", "upload"]:
    Path(os.environ["CAPTURE_ARGS"]).write_text(" ".join(args) + "\n")
    sys.exit(0)
sys.exit(1)
'''


class FlutterReleaseGuardTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-flutter-guards-")
        self.addCleanup(self.repo.close)
        self.flutter = self.repo.root / "frontend-flutter"

    def _devtool(self, *args: str, env: dict[str, str] | None = None):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        if env:
            extra.update(env)
        return self.repo.run_devtool(
            list(args), extra_env=extra, cwd=self.repo.root
        )

    def test_aot_contract_all_four_states_and_prereq_ordering(self) -> None:
        write_executable(self.repo.bin_dir / "dart", FAKE_DART)
        probe = self.flutter / "tool" / "aot-regressions" / "probe.dart"
        probe.parent.mkdir(parents=True)
        probe.write_text("void main() {}\n", encoding="utf-8")
        output = self.repo.root / "github-output.txt"

        def run_case(version: str, mode: str):
            output.write_text("", encoding="utf-8")
            result = self._devtool(
                "check-flutter-aot-regression",
                env={
                    "DART_BIN": str(self.repo.bin_dir / "dart"),
                    "PROBE": str(probe),
                    "GITHUB_OUTPUT": str(output),
                    "FAKE_DART_VERSION": version,
                    "FAKE_DART_COMPILE": mode,
                },
            )
            lines = dict(
                line.split("=", 1)
                for line in output.read_text().splitlines()
                if "=" in line
            )
            return result, lines

        result, lines = run_case("3.13.2", "ok")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(lines["state"], "prereq")
        self.assertEqual(lines["dart_version"], "3.13.2")
        self.assertIn("predates the dart-lang/sdk#64917 regression", result.stdout)

        result, lines = run_case("3.14.0", "linearscan")
        self.assertEqual(result.returncode, 3)
        self.assertEqual(lines["state"], "broken")
        self.assertIn("linearscan.cc: 3013", result.stderr)
        self.assertIn("dart-lang/sdk/issues/64917", result.stdout)

        result, lines = run_case("3.14.0", "other")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(lines["state"], "unknown")
        self.assertIn("::error::", result.stdout)

        result, lines = run_case("3.14.7", "ok")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(lines["state"], "fixed")
        self.assertIn("flutter-ci.yml AND flutter-release.yml", result.stdout)

        result, lines = run_case("3.9.0", "linearscan")
        self.assertEqual(lines["state"], "prereq")

        result = self._devtool(
            "check-flutter-aot-regression",
            env={
                "DART_BIN": str(self.repo.bin_dir / "dart"),
                "PROBE": str(self.repo.root / "missing.dart"),
                "FAKE_DART_VERSION": "3.14.0",
                "FAKE_DART_COMPILE": "ok",
            },
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("probe missing", result.stdout)

    def test_publish_release_curated_fallback_and_prerelease(self) -> None:
        write_executable(self.repo.bin_dir / "gh", FAKE_GH)
        base = self.flutter
        self.assertTrue(base.exists() or True)
        base.mkdir(parents=True, exist_ok=True)
        (base / "dist").mkdir(exist_ok=True)
        (base / "RELEASE-NOTES").mkdir(exist_ok=True)

        def make_artifacts(name: str):
            for abi in ("arm64-v8a", "armeabi-v7a", "x86_64"):
                (base / "dist" / f"breakdown-{name}-{abi}.apk").write_text("")
            (base / "dist" / f"breakdown-{name}.aab").write_text("")

        def run_publish(name: str, full: str):
            args_file = self.repo.root / "gh-args.txt"
            notes_file = self.repo.root / "body.md"
            result = self._devtool(
                "publish-release",
                env={
                    "PATH": str(self.repo.bin_dir) + os.pathsep + os.environ["PATH"],
                    "GH_TOKEN": "dummy",
                    "GITHUB_REPOSITORY": "acme/widget",
                    "CAPTURE_ARGS": str(args_file),
                    "CAPTURE_NOTES": str(notes_file),
                    "VERSION_NAME": name,
                    "VERSION_FULL": full,
                },
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            return notes_file.read_text(encoding="utf-8"), args_file.read_text(encoding="utf-8")

        make_artifacts("0.4.0")
        (base / "RELEASE-NOTES" / "v0.4.0.md").write_text(
            "<!-- SPDX-License-Identifier: AGPL-3.0 -->\n"
            "<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->\n"
            "<!-- Co-authored-by: someone (somewhere) -->\n\n"
            "## Breakdown 0.4.0\n\nCURATED-MARKER: the owner's reviewed prose.\n",
            encoding="utf-8",
        )
        body, args = run_publish("0.4.0", "0.4.0+155")
        self.assertIn("CURATED-MARKER:", body)
        self.assertNotIn("Install the APK for YOUR device architecture", body)
        self.assertTrue(body.startswith("## Breakdown 0.4.0\n"))
        self.assertNotIn("SPDX-License-Identifier", body)
        self.assertNotIn("--prerelease", args)

        (base / "RELEASE-NOTES" / "v0.4.0.md").unlink()
        body, _ = run_publish("0.4.0", "0.4.0+155")
        self.assertIn("## Breakdown 0.4.0", body)
        self.assertIn("breakdown-0.4.0-arm64-v8a.apk", body)
        self.assertIn("Version: `0.4.0+155`", body)

        make_artifacts("0.4.1-beta.1")
        _, args = run_publish("0.4.1-beta.1", "0.4.1-beta.1+156")
        self.assertIn("--prerelease", args)
        (base / "RELEASE-NOTES" / "v0.4.1-beta.2.md").write_text(
            "## Breakdown 0.4.1-beta.2\n\nCURATED-BETA\n", encoding="utf-8"
        )
        make_artifacts("0.4.1-beta.2")
        _, args = run_publish("0.4.1-beta.2", "0.4.1-beta.2+157")
        self.assertIn("--prerelease", args)

    def test_authz_gates_design_tokens_and_decode_keystore(self) -> None:
        lib = self.flutter / "lib"
        (lib / "features").mkdir(parents=True)
        (lib / "features" / "bad.dart").write_text(
            "// continuity-photos\nfinal x = call('/photos');\n", encoding="utf-8"
        )
        result = self._devtool("check-authz-gates")
        self.assertEqual(result.returncode, 1)
        self.assertIn("MISSING AUTHZ-GATE:", result.stdout)
        (lib / "features" / "bad.dart").write_text(
            "// AUTHZ-GATE:\nfinal ok = currentMembershipProvider;\n"
            "final x = call('/photos');\n",
            encoding="utf-8",
        )
        self.assertEqual(self._devtool("check-authz-gates").returncode, 0)
        (lib / "features" / "color.dart").write_text(
            "final c = Color(0xFF000000);\n", encoding="utf-8"
        )
        result = self._devtool("check-design-tokens")
        self.assertEqual(result.returncode, 1)
        self.assertIn("HARDCODED COLOR:", result.stdout)
        (lib / "features" / "color.dart").write_text(
            "// Color(\nfinal c = colorScheme.primary;\n", encoding="utf-8"
        )
        self.assertEqual(self._devtool("check-design-tokens").returncode, 0)

        runner = self.repo.root / "runner"
        runner.mkdir()
        result = self._devtool(
            "decode-keystore",
            env={
                "RUNNER_TEMP": str(runner),
                "KEYSTORE_BASE64": " " + "a" * 200 + "\n",
            },
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((runner / "keystore" / "release.keystore").is_file())
        result = self._devtool(
            "decode-keystore",
            env={"RUNNER_TEMP": str(runner), "KEYSTORE_BASE64": "abc" * 80 + "!"},
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("non-base64", result.stdout)

    def test_version_gate_and_stage_artifacts(self) -> None:
        (self.flutter).mkdir(parents=True, exist_ok=True)
        (self.flutter / "pubspec.yaml").write_text(
            "name: x\nversion: 0.4.0+155\n", encoding="utf-8"
        )
        output = self.repo.root / "gh-out.txt"
        result = self._devtool(
            "version-gate",
            env={
                "FLUTTER_DIR": str(self.flutter),
                "TAG_NAME": "v0.4.0",
                "GITHUB_OUTPUT": str(output),
            },
        )
        # Outside a git repo with no tags this still passes the format/tag checks.
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertIn("version_name=0.4.0", output.read_text())
        result = self._devtool(
            "version-gate",
            env={"FLUTTER_DIR": str(self.flutter), "TAG_NAME": "0.4.0"},
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("missing the required 'v' prefix", result.stdout)

        apk_dir = self.flutter / "build" / "app" / "outputs" / "flutter-apk"
        aab_dir = self.flutter / "build" / "app" / "outputs" / "bundle" / "prodRelease"
        apk_dir.mkdir(parents=True)
        aab_dir.mkdir(parents=True)
        for abi in ("arm64-v8a", "armeabi-v7a", "x86_64"):
            (apk_dir / f"app-{abi}-prod-release.apk").write_text("apk")
        (aab_dir / "app-prod-release.aab").write_text("aab")
        result = self._devtool("stage-artifacts", env={"VERSION_NAME": "0.4.0"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(
            (self.flutter / "dist" / "breakdown-0.4.0-arm64-v8a.apk").is_file()
        )
        result = self._devtool("verify-signatures", env={"VERSION_NAME": "0.4.0", "EXPECTED_SHA256_FINGERPRINT": "TBD", "KEYSTORE_FILE": "x", "KEYSTORE_PASSWORD": "x", "KEY_ALIAS": "x", "KEY_PASSWORD": "x"})
        self.assertEqual(result.returncode, 1)
        self.assertIn("still 'TBD'", result.stdout)


if __name__ == "__main__":
    unittest.main()
