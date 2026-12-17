# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool verify-signatures`` — release artifact signature verification."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Sequence

BUNDLETOOL_SHA256 = "675786493983787ffa11550bdb7c0715679a44e1643f3ff980a529e9c822595c"
BUNDLETOOL_URL = (
    "https://github.com/google/bundletool/releases/download/1.18.1/"
    "bundletool-all-1.18.1.jar"
)


def _norm(value: str) -> str:
    return value.replace(":", "").lower()


def _run(argv: Sequence[str], cwd: Path, *, capture: bool = False,
         stdout_devnull: bool = False, stderr_devnull: bool = False,
         input_text: str | None = None) -> tuple[int, str]:
    try:
        result = subprocess.run(
            [str(a) for a in argv],
            cwd=str(cwd),
            env=dict(os.environ),
            input=input_text,
            text=True,
            stdout=(
                subprocess.PIPE
                if capture
                else (subprocess.DEVNULL if stdout_devnull else None)
            ),
            stderr=subprocess.DEVNULL if stderr_devnull else None,
            check=False,
        )
    except (FileNotFoundError, OSError):
        return 127, ""
    return int(result.returncode), (result.stdout or "") if capture else ""


def _first_match(output: str, prefix: str) -> str:
    for line in output.splitlines():
        if prefix in line:
            return line.split(prefix, 1)[1].strip()
    return ""


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool verify-signatures")
        return 0
    env = dict(os.environ)
    if not env.get("VERSION_NAME"):
        print(
            "VERSION_NAME is required (the pubspec build-name)",
            file=sys.stderr,
        )
        return 1
    required = ["EXPECTED_SHA256_FINGERPRINT", "KEYSTORE_FILE",
                "KEYSTORE_PASSWORD", "KEY_ALIAS", "KEY_PASSWORD"]
    for name in required:
        if not env.get(name):
            print(f"{name}: parameter null or not set", file=sys.stderr)
            return 1
    version_name = env["VERSION_NAME"]
    want = _norm(env["EXPECTED_SHA256_FINGERPRINT"])
    if not want or want == "tbd":
        print(
            "::error::EXPECTED_SHA256_FINGERPRINT is not configured (still "
            "'TBD'). Run the keystore bootstrap (task 1.2) and set the "
            "fingerprint per docs/release-signing-key-custody.md §2."
        )
        return 1
    flutter = repo_root / "frontend-flutter"
    sdk_root = env.get("ANDROID_HOME") or env.get("ANDROID_SDK_ROOT") or ""
    build_tools = ""
    if sdk_root:
        tools_dir = Path(sdk_root) / "build-tools"
        if tools_dir.is_dir():
            candidates = sorted(
                [p for p in tools_dir.iterdir() if p.is_dir()],
                key=lambda p: [int(x) if x.isdigit() else x for x in re.split(r"(\d+)", p.name)],
            )
            if candidates:
                build_tools = str(candidates[-1])
    if not build_tools:
        print(
            "::error::No Android build-tools found (ANDROID_HOME='"
            f"{sdk_root or 'unset'}') — apksigner is required for APK "
            "verification."
        )
        return 1
    apksigner = str(Path(build_tools) / "apksigner")
    arm64 = f"dist/breakdown-{version_name}-arm64-v8a.apk"
    status, _ = _run(
        [apksigner, "verify", "--print-certs", arm64],
        cwd=flutter,
        stderr_devnull=True,
    )
    if status != 0:
        return status
    apks = sorted(
        str(p.relative_to(flutter)) for p in (flutter / "dist").glob("breakdown-*.apk")
    )
    if not apks:
        apks = ["dist/breakdown-*.apk"]
    for apk in apks:
        status, out = _run(
            [apksigner, "verify", "--print-certs", apk],
            cwd=flutter,
            capture=True,
            stderr_devnull=True,
        )
        cert = _first_match(out, "certificate SHA-256 digest: ")
        if not cert:
            print(
                f"::error::{apk} could not be verified (no SHA-256 digest "
                "reported)."
            )
            return 1
        got = _norm(cert)
        if got != want:
            print(
                f"::error::{apk} was signed with fingerprint '{got}' — does "
                "NOT match the recorded project fingerprint "
                f"'{want}' (D9 one-key invariant)."
            )
            return 1
    print(
        f"::notice::All split APKs carry the recorded project fingerprint "
        f"({want})."
    )
    aab_rel = f"dist/breakdown-{version_name}.aab"
    status, keytool_out = _run(
        ["keytool", "-printcert", "-jarfile", aab_rel],
        cwd=flutter,
        capture=True,
        stderr_devnull=True,
    )
    aab_cert = _first_match(keytool_out, "SHA256: ")
    if not aab_cert:
        print(
            f"::error::staged AAB ({aab_rel}) could not be verified via "
            "keytool -printcert -jarfile (no SHA-256 digest reported)."
        )
        return 1
    got_aab = _norm(aab_cert)
    if got_aab != want:
        print(
            f"::error::staged AAB was signed with fingerprint '{got_aab}' — "
            f"does NOT match the recorded project fingerprint '{want}' (D9 "
            "one-key invariant)."
        )
        return 1
    status, _ = _run(
        ["jarsigner", "-verify", "-verbose:summary", aab_rel],
        cwd=flutter,
        stdout_devnull=True,
    )
    if status != 0:
        return status
    print(
        "::notice::AAB signed with the recorded project fingerprint and "
        "passes jarsigner -verify."
    )

    bt_tmp = Path(env.get("RUNNER_TEMP") or tempfile.mkdtemp())
    bt_tmp.mkdir(parents=True, exist_ok=True)
    jar_path = bt_tmp / "bundletool.jar"
    status, _ = _run(
        ["curl", "-fsSL", "-o", str(jar_path), BUNDLETOOL_URL],
        cwd=flutter,
    )
    if status != 0:
        return status
    status, _ = _run(
        ["sha256sum", "-c", "-"],
        cwd=flutter,
        input_text=f"{BUNDLETOOL_SHA256}  {jar_path}\n",
    )
    if status != 0:
        return status
    status, _ = _run(
        [
            "java", "-jar", str(jar_path), "build-apks",
            f"--bundle={aab_rel}",
            f"--output={bt_tmp / 'roundtrip.apks'}",
            f"--ks={env['KEYSTORE_FILE']}",
            f"--ks-key-alias={env['KEY_ALIAS']}",
            f"--ks-pass=pass:{env['KEYSTORE_PASSWORD']}",
            f"--key-pass=pass:{env['KEY_PASSWORD']}",
            "--overwrite",
        ],
        cwd=flutter,
    )
    if status != 0:
        return status
    roundtrip = bt_tmp / "roundtrip"
    roundtrip.mkdir(parents=True, exist_ok=True)
    status, _ = _run(
        ["unzip", "-q", "-o", str(bt_tmp / "roundtrip.apks"), "-d", str(roundtrip)],
        cwd=flutter,
    )
    if status != 0:
        return status
    found = 0
    for apk in sorted(roundtrip.rglob("*.apk")):
        found += 1
        status, out = _run(
            [apksigner, "verify", "--print-certs", str(apk)],
            cwd=flutter,
            capture=True,
            stderr_devnull=True,
        )
        cert = _first_match(out, "certificate SHA-256 digest: ")
        got = _norm(cert)
        if got != want:
            print(
                f"::error::bundletool round-trip APK {apk} does not carry the "
                "recorded project fingerprint."
            )
            return 1
    if found == 0:
        print("::error::bundletool build-apks produced no APKs to verify.")
        return 1
    print(
        f"::notice::bundletool round-trip verified {found} APK(s) with the "
        f"recorded project fingerprint ({want})."
    )
    return 0
