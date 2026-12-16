# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool flutter apk`` — one-command local dev-flavor test-APK build.

This is the Python replacement for ``frontend-flutter/scripts/dev/build-test-apk.sh``
(issue #475; specs ``flutter-dev-ca``, ``flutter-release-artifacts``). It keeps
the same behavior and safety checks: environment precedence (process env, then
the gitignored ``.env.build-test``, then defaults), the ``DEV-<n>`` marker,
the stamped APK copy with its SHA-256, the ``DEV_AUTH_SUB`` /
``DEFAULT_PROJECT_ID`` preconditions and the X.509/placeholder CA check.
"""

from __future__ import annotations

import hashlib
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Sequence

from .envfile import apply_env_values, parse_env_file, value_or_default

ENV_FILE = ".env.build-test"
CA_PEM = "assets/certs/dev/ca.pem"
PLACEHOLDER_CA_CN = "breakdown-dev-ca"
LOOPBACK_HOSTS = ("10.0.2.2", "127.0.0.1", "localhost")
APK_DIR = "build/app/outputs/flutter-apk"
APK_NAME = "app-dev-release.apk"
TEST_APK_DIR = "build/test-apk"
ENTRYPOINT = "lib/main.dart"
DEFAULT_API_BASE = "http://10.0.2.2:3000"

USAGE = """Usage: devtool flutter apk [--help]

One-command build of an installable dev-flavor test APK (issue #475). The dev
flavor is debug-signed by the Gradle fallback and is NEVER a release artifact
(spec flutter-release-artifacts).

Outputs
  build/app/outputs/flutter-apk/app-dev-release.apk
      raw 'flutter build apk --release --flavor dev' output (overwritten on re-run).
  build/test-apk/breakdown-dev-<marker>.apk
      stamped copy; <marker> is the sanitized APP_VERSION (default 'DEV-<n>').
      A sha256 of the stamped copy is printed.

Precondition checks (hard fail before any build)
  - DEFAULT_PROJECT_ID non-empty. An empty define dispatches a season-create
    with an empty project_id that surfaces only as a generic 422 at runtime
    (issue #467) — the command aborts instead.
  - DEV_AUTH_SUB non-empty. Dev-auth parity with the backend (ADR-018);
    without it the app has no authenticated developer identity.
  - assets/certs/dev/ca.pem must NOT be the committed placeholder
    (CN=breakdown-dev-ca) and must parse as an X.509 certificate. The dev
    flavor pins this CA as its EXCLUSIVE trust anchor (spec flutter-dev-ca); a
    real device on a LAN or remote https edge needs a real CA whose leaf cert
    covers the edge host/IP.
  - API_BASE scheme/host policy hint (mirror of kDevCleartextHosts in
    lib/data/settings/api_base_validation.dart): https always OK; cleartext
    http only for the emulator/loopback hosts 10.0.2.2, 127.0.0.1, localhost.
    An http base to any other host prints a loud warning but is NOT fatal — the
    app's runtime validation is the final gate
    (settings.backend_uri_cleartext_rejected; the transport withholds the
    bearer token).

Dart defines injected (--dart-define)
  API_BASE
      Backend base URL for this build. Default: http://10.0.2.2:3000 (emulator
      loopback — 10.0.2.2 is the Android-emulator alias for the host). A real
      device needs the https edge of the dev machine on your LAN, e.g.
      https://<lan-ip>:3000 — mirror the SAN of the LAN leaf you installed into
      assets/certs/dev/ca.pem. Where it lives: .env.build-test or the calling
      environment.
  DEV_AUTH_SUB
      Authenticated subject for dev-auth mode (backend ADR-018 / DEV_AUTH_SUB).
      REQUIRED (hard fail when empty). Where it lives: your .env.build-test /
      environment; the backend must run with DEV_AUTH_SUB set to match.
  DEFAULT_PROJECT_ID
      Season-creation pre-fill (lib/app_config.dart). REQUIRED (hard fail when
      empty, issue #467). Where it lives: a project id from the dev backend you
      test against, in .env.build-test / environment.
  APP_VERSION
      About-dialog marker (lib/features/app_info/info_dialog.dart). Default:
      '<pubspec version> · DEV-<n>' — <n> auto-increments from the stamps
      already present in build/test-apk/, so every build is unambiguous. Set it
      explicitly for a custom label; the stamped filename uses a sanitized form.

Value source precedence (highest first)
  1. Calling environment
  2. .env.build-test in frontend-flutter/ (gitignored; simple KEY=VALUE per
     line, '#' comments and blank lines ignored, optional surrounding double
     quotes stripped). Create it once so this command becomes truly one step:
       API_BASE=https://<lan-ip>:3000
       DEV_AUTH_SUB=<dev-subject>
       DEFAULT_PROJECT_ID=<project-id>
  3. Built-in defaults (API_BASE emulator default, APP_VERSION auto marker)

Exit codes: 0 ok; 1 precondition/build failure; 2 usage error.
Tools required: flutter, openssl, sha256sum (coreutils).
"""


class _Exit(Exception):
    def __init__(self, status: int) -> None:
        super().__init__(status)
        self.status = status


def _die(lines: Sequence[str], status: int = 1) -> "_Exit":
    first = True
    for line in lines:
        prefix = "error: " if first else "       "
        print(f"{prefix}{line}", file=sys.stderr)
        first = False
    return _Exit(status)


class FlutterApk:
    def __init__(self, repo_root: Path) -> None:
        self.repo_root = repo_root
        self.flutter_dir = repo_root / "frontend-flutter"
        self.env = dict(os.environ)
        self.stdin = sys.stdin

    # -- helpers -----------------------------------------------------------
    def _path(self, relative: str) -> Path:
        return self.flutter_dir / relative

    def _die(self, *lines: str) -> "_Exit":
        return _die(lines)

    def _load_env_file(self) -> None:
        env_path = self._path(ENV_FILE)
        if not env_path.is_file():
            return

        def warn(line: str) -> None:
            print(
                f"warn: {ENV_FILE}: ignoring line '{line}' (expected KEY=VALUE)",
                file=sys.stderr,
            )

        values = parse_env_file(
            env_path,
            allow_export=False,
            first_assignment_wins=True,
            on_warning=warn,
        )
        # Process environment wins, including an empty process value. The file
        # parser keeps its original first-assignment-wins behavior for
        # duplicate keys (the removed shell script skipped later assignments).
        apply_env_values(self.env, values, override=False)

    def _require_tool(self, tool: str) -> None:
        if shutil.which(tool) is None:
            raise self._die(
                f"{tool} not found on PATH — required to build the dev test APK."
            )

    def _require_nonempty(self, name: str, hint: str) -> None:
        if not self.env.get(name, ""):
            raise self._die(
                f"{name} is empty — {hint}",
                f"Set it in {ENV_FILE} or the calling environment (see --help).",
            )

    def _ca_subject(self) -> str:
        try:
            result = subprocess.run(
                [
                    "openssl",
                    "x509",
                    "-in",
                    CA_PEM,
                    "-noout",
                    "-subject",
                    "-nameopt",
                    "RFC2253",
                ],
                cwd=str(self.flutter_dir),
                env=self.env,
                capture_output=True,
                text=True,
                check=False,
            )
        except OSError:
            return ""
        if result.returncode != 0:
            return ""
        return result.stdout.strip()

    def _check_ca(self) -> None:
        if not self._path(CA_PEM).is_file():
            raise self._die(
                f"{CA_PEM} not found — the dev flavor pins this CA exclusively "
                "(spec flutter-dev-ca); restore it,",
                "otherwise the app fails closed at bootstrap (TlsConfigError). "
                "See --help.",
            )
        subject = self._ca_subject()
        if not subject:
            raise self._die(
                f"{CA_PEM} does not parse as an X.509 certificate (openssl x509 "
                "failed) — point it at a real CA PEM,",
                "not a placeholder or text file. See --help.",
            )
        if f"CN={PLACEHOLDER_CA_CN}" in subject:
            raise self._die(
                f"{CA_PEM} is still the committed placeholder "
                f"(CN={PLACEHOLDER_CA_CN}).",
                "The dev flavor pins this CA exclusively; a real device on a "
                "LAN/remote https edge needs a real CA",
                "whose leaf cert covers the edge host/IP. Install a local LAN CA "
                "per the local-testing session notes,",
                f"e.g. backend/dev-certs/lan/ca.crt -> {CA_PEM} (leaf with the "
                "LAN IP in its SAN, see backend/dev-certs/lan/).",
                "Docs: docs/release-process.md 'Local build notes'.",
            )

    def _report_api_base(self, api_base: str) -> None:
        scheme_match = re.match(
            r"^([A-Za-z][A-Za-z0-9+.-]*)://", api_base
        )
        scheme = scheme_match.group(1) if scheme_match else api_base
        host_match = re.match(
            r"^[A-Za-z][A-Za-z0-9+.-]*://([^/:?#]+)", api_base
        )
        host = host_match.group(1).lower() if host_match else api_base.lower()
        if scheme == "https":
            print(f"info : API_BASE {api_base} (https) — OK")
        elif scheme == "http":
            if host in LOOPBACK_HOSTS:
                print(
                    f"note : API_BASE {api_base} is cleartext http to "
                    f"loopback/emulator host {host}"
                )
                print(
                    "       allowed per kDevCleartextHosts; fine for emulator "
                    "runs, NOT for a real"
                )
                print(
                    "       device on a LAN/remote edge (use https + the LAN CA)."
                )
            else:
                print(
                    f"warn : API_BASE {api_base} is cleartext http to {host} — "
                    "the app runtime validation rejects it"
                )
                print(
                    "       (settings.backend_uri_cleartext_rejected; CWE-319) "
                    "and the transport"
                )
                print(
                    "       withholds the bearer token. Point a real device at "
                    "the https edge."
                )
        else:
            print(
                f"warn : API_BASE {api_base} has no http(s) scheme — the app "
                "rejects such a base at bootstrap."
            )

    def _next_marker_number(self) -> int:
        test_apk_dir = self._path(TEST_APK_DIR)
        test_apk_dir.mkdir(parents=True, exist_ok=True)
        number = 1
        for stamp in test_apk_dir.glob("breakdown-dev-*"):
            match = re.search(r"DEV-([0-9]+)\.apk$", str(stamp))
            if match:
                candidate = int(match.group(1), 10)
                if candidate >= number:
                    number = candidate + 1
        return number

    def _pubspec_version(self) -> str:
        pubspec = self._path("pubspec.yaml")
        try:
            text = pubspec.read_text(encoding="utf-8")
        except OSError:
            return ""
        for line in text.splitlines():
            match = re.match(r"^version:[ \t]*([^ \t]+)", line)
            if match:
                return match.group(1)
        return ""

    def _app_version(self, number: int) -> str:
        explicit = self.env.get("APP_VERSION", "")
        if explicit:
            return explicit
        pubspec_version = self._pubspec_version()
        if pubspec_version:
            return f"{pubspec_version} · DEV-{number}"
        return f"DEV-{number}"

    @staticmethod
    def _sanitize_marker(app_version: str) -> str:
        marker = re.sub(r"[^A-Za-z0-9._-]+", "-", app_version)
        marker = re.sub(r"^-+", "", marker)
        marker = re.sub(r"-+$", "", marker)
        return marker

    def _stamp_and_hash(self, marker: str) -> tuple[str, str, str]:
        raw_apk = self._path(f"{APK_DIR}/{APK_NAME}")
        if not raw_apk.is_file():
            raise self._die(
                f"build produced no {APK_NAME} under {APK_DIR} — did "
                "'flutter build apk --release --flavor dev' succeed?",
                "Check the Gradle output directory and the raw commands above.",
            )
        stamped_relative = f"{TEST_APK_DIR}/breakdown-dev-{marker}.apk"
        stamped = self._path(stamped_relative)
        shutil.copyfile(raw_apk, stamped)
        try:
            result = subprocess.run(
                ["sha256sum", stamped_relative],
                cwd=str(self.flutter_dir),
                env=self.env,
                capture_output=True,
                text=True,
                check=False,
            )
        except OSError:
            raise self._die(
                "sha256sum not found on PATH — required to build the dev test APK."
            )
        if result.returncode != 0:
            raise _Exit(result.returncode)
        digest = result.stdout.split(" ", 1)[0].strip()
        if not digest:
            # Fall back to the standard library if the tool printed nothing.
            digest = hashlib.sha256(stamped.read_bytes()).hexdigest()
        return f"{APK_DIR}/{APK_NAME}", stamped_relative, digest

    # -- command -----------------------------------------------------------
    def run(self, args: Sequence[str]) -> int:
        if args:
            first = args[0]
            if first in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            print(f"error: unknown argument: {first}", file=sys.stderr)
            sys.stderr.write(USAGE)
            return 2
        try:
            for tool in ("flutter", "openssl", "sha256sum"):
                self._require_tool(tool)
            self._load_env_file()
            api_base = value_or_default(self.env, "API_BASE", DEFAULT_API_BASE)
            self.env["API_BASE"] = api_base
            self._require_nonempty(
                "DEFAULT_PROJECT_ID",
                "an empty define dispatches a season-create with an empty "
                "project_id that surfaces only as a generic 422 at runtime "
                "(issue #467)",
            )
            self._require_nonempty(
                "DEV_AUTH_SUB",
                "without it the app has no authenticated developer identity "
                "(backend dev-auth parity, ADR-018)",
            )
            self._check_ca()
            self._report_api_base(api_base)

            number = self._next_marker_number()
            app_version = self._app_version(number)
            marker = self._sanitize_marker(app_version)
            if not marker:
                raise self._die(
                    f"APP_VERSION '{app_version}' sanitizes to an empty marker "
                    "— set a non-empty APP_VERSION or unset it."
                )

            print("=== dev test-APK build (issue #475) ===")
            print("  flavor       : dev (debug-signed Gradle fallback — never publish)")
            print(f"  entrypoint   : {ENTRYPOINT}")
            print(f"  API_BASE     : {api_base}")
            print(f"  DEV_AUTH_SUB : {self.env.get('DEV_AUTH_SUB', '')}")
            print(f"  PROJECT_ID   : {self.env.get('DEFAULT_PROJECT_ID', '')}")
            print(f"  APP_VERSION  : {app_version}")
            sys.stdout.flush()
            sys.stderr.flush()

            build = subprocess.run(
                [
                    "flutter",
                    "build",
                    "apk",
                    "--release",
                    "--flavor",
                    "dev",
                    "-t",
                    ENTRYPOINT,
                    f"--dart-define=API_BASE={api_base}",
                    f"--dart-define=DEV_AUTH_SUB={self.env.get('DEV_AUTH_SUB', '')}",
                    "--dart-define=DEFAULT_PROJECT_ID="
                    f"{self.env.get('DEFAULT_PROJECT_ID', '')}",
                    f"--dart-define=APP_VERSION={app_version}",
                ],
                cwd=str(self.flutter_dir),
                env=self.env,
                check=False,
            )
            if build.returncode != 0:
                return build.returncode if build.returncode > 0 else 1

            raw_relative, stamped_relative, digest = self._stamp_and_hash(marker)
            print("=== done ===")
            print(f"  raw     : {raw_relative}")
            print(f"  stamped : {stamped_relative}")
            print(f"  sha256  : {digest}")
            print()
            print(f"Install on a device: adb install -r {stamped_relative}")
            print(
                f"Identify the build on-device: About dialog shows '{app_version}'."
            )
            return 0
        except _Exit as exc:
            return exc.status


def run(args: Sequence[str], repo_root: Path) -> int:
    return FlutterApk(repo_root).run(args)
