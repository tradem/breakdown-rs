# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Small Flutter release pipeline commands."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Sequence


def _flutter_dir(repo_root: Path) -> Path:
    return repo_root / "frontend-flutter"


def _run(argv: Sequence[str], cwd: Path, env: dict[str, str] | None = None,
         capture: bool = False, stderr_devnull: bool = False,
         input_text: str | None = None) -> tuple[int, str]:
    try:
        result = subprocess.run(
            [str(a) for a in argv],
            cwd=str(cwd),
            env=env if env is not None else dict(os.environ),
            input=input_text,
            text=True,
            stdout=subprocess.PIPE if capture else None,
            stderr=subprocess.DEVNULL if stderr_devnull else None,
            check=False,
        )
    except (FileNotFoundError, OSError):
        return 127, ""
    return int(result.returncode), (result.stdout or "") if capture else ""


def check_build_config(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool check-build-config")
        return 0
    for var in ("OIDC_ISS", "OIDC_CLIENT_ID"):
        if not os.environ.get(var):
            print(
                f"::error::{var} is not set on the 'Release' environment — a "
                "prod build without it fails closed at startup. Provision the "
                "environment secrets (docs/release-signing-key-custody.md)."
            )
            return 1
    print("::notice::Prod OIDC build configuration present (OIDC_ISS, OIDC_CLIENT_ID).")
    return 0


def build_release(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool build-release")
        return 0
    env = dict(os.environ)
    required = [
        ("VERSION_FULL", "VERSION_FULL is required (the full pubspec version)"),
        (
            "KEYSTORE_FILE",
            "KEYSTORE_FILE is required (decoded keystore path — run "
            "devtool decode-keystore first)",
        ),
        ("KEYSTORE_PASSWORD", "KEYSTORE_PASSWORD is required"),
        ("KEY_ALIAS", "KEY_ALIAS is required"),
        ("KEY_PASSWORD", "KEY_PASSWORD is required"),
        ("OIDC_ISS", "OIDC_ISS is required"),
        ("OIDC_CLIENT_ID", "OIDC_CLIENT_ID is required"),
        ("OIDC_AUDIENCE", "OIDC_AUDIENCE is required"),
    ]
    for name, message in required:
        if not env.get(name):
            print(message, file=sys.stderr)
            return 1
    flutter = _flutter_dir(repo_root)
    defines = [
        f"--dart-define=APP_VERSION={env['VERSION_FULL']}",
        f"--dart-define=OIDC_ISS={env['OIDC_ISS']}",
        f"--dart-define=OIDC_CLIENT_ID={env['OIDC_CLIENT_ID']}",
        f"--dart-define=OIDC_AUDIENCE={env['OIDC_AUDIENCE']}",
        "--dart-define-from-file=oidc-config.json",
    ]
    apk_argv = [
        "flutter", "build", "apk", "--release", "--flavor", "prod",
        "-t", "lib/main_prod.dart", "--split-per-abi", *defines,
    ]
    status, _ = _run(apk_argv, cwd=flutter, env=env)
    if status != 0:
        return status
    aab_argv = [
        "flutter", "build", "appbundle", "--release", "--flavor", "prod",
        "-t", "lib/main_prod.dart", *defines,
    ]
    status, _ = _run(aab_argv, cwd=flutter, env=env)
    if status != 0:
        return status
    print("::notice::Split APKs (arm64-v8a, armeabi-v7a, x86_64) and AAB built.")
    return 0


def stage_artifacts(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool stage-artifacts")
        return 0
    version_name = os.environ.get("VERSION_NAME")
    if not version_name:
        print(
            "VERSION_NAME is required (the pubspec build-name)",
            file=sys.stderr,
        )
        return 1
    flutter = _flutter_dir(repo_root)
    apk_dir = flutter / "build" / "app" / "outputs" / "flutter-apk"
    aab = flutter / "build" / "app" / "outputs" / "bundle" / "prodRelease" / "app-prod-release.aab"
    dist = flutter / "dist"
    dist.mkdir(parents=True, exist_ok=True)
    missing = ""
    for abi in ("arm64-v8a", "armeabi-v7a", "x86_64"):
        src = apk_dir / f"app-{abi}-prod-release.apk"
        if not src.is_file():
            missing += " " + str(src.relative_to(flutter))
            continue
        src.replace(dist / f"breakdown-{version_name}-{abi}.apk")
    if not aab.is_file():
        missing += " " + str(aab.relative_to(flutter))
    if missing:
        print(
            f"::error::Expected build outputs are missing:{missing} — did both "
            "`flutter build apk --release --flavor prod -t "
            "lib/main_prod.dart --split-per-abi` and `flutter build appbundle "
            "--release --flavor prod -t lib/main_prod.dart` succeed?"
        )
        return 1
    aab.replace(dist / f"breakdown-{version_name}.aab")
    _run(["ls", "-la", "dist"], cwd=flutter)
    return 0


def _natural_key(name: str):
    return [int(p) if p.isdigit() else p for p in re.split(r"(\d+)", name)]


def version_gate(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool version-gate")
        return 0
    flutter_dir = Path(os.environ.get("FLUTTER_DIR") or _flutter_dir(repo_root)).resolve()
    repo_root_git = flutter_dir.parent
    pubspec = flutter_dir / "pubspec.yaml"
    tag = os.environ.get("TAG_NAME")
    if not tag:
        print("TAG_NAME is required (e.g. 'v1.2.0-alpha.1')", file=sys.stderr)
        return 1
    if not pubspec.is_file():
        print(f"::error::pubspec.yaml not found at {pubspec}")
        return 1
    if not tag.startswith("v"):
        print(
            f"::error::Release tag '{tag}' is missing the required 'v' "
            "prefix. Tags are 'v<build-name>'."
        )
        return 1
    version = ""
    try:
        for line in pubspec.read_text(encoding="utf-8").splitlines():
            match = re.match(r"^version: *(.*)$", line)
            if match:
                version = re.sub(r"\s+", "", match.group(1))
                break
    except OSError as exc:
        print(f"::error::pubspec.yaml not found at {pubspec}: {exc}")
        return 1
    if not re.fullmatch(
        r"[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta)\.[0-9]+)?\+[0-9]+",
        version,
    ):
        print(
            "::error::frontend-flutter/pubspec.yaml version must be "
            f"'X.Y.Z[-alpha.N|-beta.N]+N' (ADR-033 D1, unified release "
            f"format), got '{version}'."
        )
        return 1
    build_name = version.split("+", 1)[0]
    build_number = int(version.rsplit("+", 1)[1])
    if tag[1:] != build_name:
        print(
            f"::error::Release tag '{tag}' disagrees with pubspec build-name "
            f"'{build_name}'. The tag MUST be 'v<build-name>' (pubspec.yaml is "
            "the single version source). Fix the tag or the pubspec version "
            "and re-tag."
        )
        return 1
    pubspec_str = str(pubspec)
    repo_root_str = str(repo_root_git) + "/"
    rel_pubspec = (
        pubspec_str[len(repo_root_str):]
        if pubspec_str.startswith(repo_root_str)
        else pubspec_str
    )
    prev_max = 0
    status, tags_out = _run(
        ["git", "tag", "-l", "v*"],
        cwd=Path.cwd(),
        capture=True,
        stderr_devnull=True,
    )
    tags = tags_out.splitlines() if status == 0 else []
    for candidate in tags:
        if candidate == tag:
            continue
        status_anc, _ = _run(
            ["git", "merge-base", "--is-ancestor", candidate, tag],
            cwd=Path.cwd(),
            capture=True,
            stderr_devnull=True,
        )
        if status_anc != 0:
            continue
        status_show, show_out = _run(
            ["git", "show", f"{candidate}:{rel_pubspec}"],
            cwd=Path.cwd(),
            capture=True,
            stderr_devnull=True,
        )
        if status_show != 0:
            continue
        pv = ""
        for line in show_out.splitlines():
            match = re.match(r"^version: *(.*)$", line)
            if match:
                raw_version = re.sub(r"\s+", "", match.group(1))
                suffix = re.match(r"^.*\+([0-9][0-9]*)$", raw_version)
                if suffix:
                    pv = suffix.group(1)
                    break
        if pv and int(pv) > prev_max:
            prev_max = int(pv)
    if build_number <= prev_max:
        print(
            f"::error::versionCode {build_number} is not strictly greater than "
            f"the highest previous release versionCode ({prev_max}). Bump the "
            "pubspec build number."
        )
        return 1
    github_output = os.environ.get("GITHUB_OUTPUT", "")
    if github_output:
        with open(github_output, "a", encoding="utf-8") as handle:
            handle.write(f"version_name={build_name}\n")
            handle.write(f"version_full={version}\n")
    print(
        f"::notice::Version gate OK: tag '{tag}' == pubspec build-name "
        f"'{build_name}', versionCode {build_number} > {prev_max}."
    )
    return 0
