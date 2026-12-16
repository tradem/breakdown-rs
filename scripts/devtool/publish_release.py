# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool publish-release`` — idempotent GitHub Release create/upload."""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Sequence


def _run(argv: Sequence[str], cwd: Path, capture: bool = False,
         stdout_devnull: bool = False) -> tuple[int, str]:
    try:
        result = subprocess.run(
            [str(a) for a in argv],
            cwd=str(cwd),
            env=dict(os.environ),
            text=True,
            stdout=(
                subprocess.PIPE
                if capture
                else (subprocess.DEVNULL if stdout_devnull else None)
            ),
            stderr=subprocess.DEVNULL if stdout_devnull else None,
            check=False,
        )
    except (FileNotFoundError, OSError):
        return 127, ""
    return int(result.returncode), (result.stdout or "") if capture else ""


def run(args: Sequence[str], repo_root: Path) -> int:
    dry_run = False
    for arg in args:
        if arg == "--dry-run":
            dry_run = True
        elif arg in ("-h", "--help"):
            print("Usage: devtool publish-release [--dry-run]")
            return 0
        else:
            print(f"Unknown argument: {arg} (supported: --dry-run)")
            return 1
    version_name = os.environ.get("VERSION_NAME")
    version_full = os.environ.get("VERSION_FULL")
    if not version_name:
        print("VERSION_NAME is required (the pubspec build-name)", file=sys.stderr)
        return 1
    if not version_full:
        print("VERSION_FULL is required (the full pubspec version)", file=sys.stderr)
        return 1
    release_tag = f"v{version_name}"
    if not dry_run:
        if not os.environ.get("GH_TOKEN"):
            print("GH_TOKEN is required for publishing", file=sys.stderr)
            return 1
        if not os.environ.get("GITHUB_REPOSITORY"):
            print("GITHUB_REPOSITORY is required for publishing", file=sys.stderr)
            return 1
    flutter = repo_root / "frontend-flutter"
    prerelease = ""
    if any(part in version_name for part in ("-alpha.", "-beta.")):
        # Match bash case *-alpha.*|*-beta.*: only suffix after '-' matters.
        if version_name.endswith("-alpha.") or "-alpha." in version_name or "-beta." in version_name:
            prerelease = "true"
    notes_fd, notes_path = tempfile.mkstemp()
    os.close(notes_fd)
    try:
        curated = flutter / "RELEASE-NOTES" / f"v{version_name}.md"
        if curated.is_file():
            raw_lines = curated.read_text(encoding="utf-8").splitlines(keepends=True)
            kept: list[str] = []
            header = True
            for line in raw_lines:
                if header and line.rstrip("\n").startswith("<!--") and line.rstrip("\n").endswith("-->"):
                    # awk /^<!--.*-->$/ requires nothing after --> except newline
                    stripped = line.rstrip("\n")
                    if not stripped.endswith("--> ") and stripped.endswith("-->"):
                        continue
                if header and line.strip() == "":
                    continue
                header = False
                kept.append(line)
            Path(notes_path).write_text("".join(kept), encoding="utf-8")
            print(
                f"::notice::Release body: RELEASE-NOTES/v{version_name}.md "
                "(curated, used verbatim)."
            )
        else:
            print(
                "::notice::Release body: mechanical artifact list — check in "
                f"RELEASE-NOTES/v{version_name}.md to make the reviewed prose "
                "what readers see."
            )
            body = (
                f"## Breakdown {version_name}\n"
                "\n"
                "Install the APK for YOUR device architecture (most modern\n"
                "devices: **arm64-v8a**):\n"
                "\n"
                f"- `breakdown-{version_name}-arm64-v8a.apk` — arm64-v8a (modern phones/tablets)\n"
                f"- `breakdown-{version_name}-armeabi-v7a.apk` — armeabi-v7a (older devices)\n"
                f"- `breakdown-{version_name}-x86_64.apk` — x86_64 (emulators, x86 devices)\n"
                f"- `breakdown-{version_name}.aab` — Play-Store bundle (for the future Play channel)\n"
                "\n"
                "Sideloading: enable \"Install unknown apps\" for your file\n"
                "manager/browser, then install the downloaded APK directly —\n"
                "no store account required. A later install with the same\n"
                "project key updates in place (no uninstall needed).\n"
                "\n"
                f"Version: `{version_full}` (pubspec.yaml is the single version "
                "source; tags are `v<build-name>`).\n"
            )
            Path(notes_path).write_text(body, encoding="utf-8")
        artifacts = [
            f"dist/breakdown-{version_name}-arm64-v8a.apk",
            f"dist/breakdown-{version_name}-armeabi-v7a.apk",
            f"dist/breakdown-{version_name}-x86_64.apk",
            f"dist/breakdown-{version_name}.aab",
        ]
        for artifact in artifacts:
            if not (flutter / artifact).is_file():
                print(
                    f"::error::Expected artifact {artifact} is missing — run "
                    f"devtool stage-artifacts for {version_name} first (stale "
                    "dist/ from another version is not publishable)."
                )
                return 1
        repo = os.environ.get("GITHUB_REPOSITORY") or "<unset>"
        if dry_run:
            print(f"[dry-run] release tag:      {release_tag}")
            print(f"[dry-run] pre-release:      {prerelease}")
            print(
                f"[dry-run] artifacts:        {' '.join(artifacts)}"
            )
            print(
                "[dry-run] would create (or --clobber re-upload to) the "
                "GitHub Release"
            )
            status_view, _ = _run(
                ["gh", "release", "view", release_tag, "--repo", repo],
                cwd=flutter,
                stdout_devnull=True,
            )
            if status_view == 0:
                print(
                    "[dry-run] (release currently exists — re-run would go the "
                    "--clobber path)"
                )
            else:
                print(
                    "[dry-run] (release currently does NOT exist — re-run "
                    "would create it)"
                )
            return 0
        repo = os.environ["GITHUB_REPOSITORY"]
        status_view, _ = _run(
            ["gh", "release", "view", release_tag, "--repo", repo],
            cwd=flutter,
            stdout_devnull=True,
        )
        if status_view == 0:
            print(
                f"::notice::Release '{release_tag}' already exists — "
                "re-uploading artifacts (idempotent re-run, --clobber replaces "
                "files; no duplicates are created)."
            )
            status, _ = _run(
                [
                    "gh", "release", "upload", release_tag, *artifacts,
                    "--clobber", "--repo", repo,
                ],
                cwd=flutter,
            )
            if status != 0:
                return status
        else:
            create_args = [
                "gh", "release", "create", release_tag, *artifacts,
                "--title", f"Breakdown {version_name}",
                "--notes-file", notes_path,
                "--repo", repo,
            ]
            if prerelease == "true":
                create_args.append("--prerelease")
            status, _ = _run(create_args, cwd=flutter)
            if status != 0:
                return status
        artifact_count = len(list((flutter / "dist").glob("breakdown-*")))
        print(
            f"::notice::Release '{release_tag}' published with "
            f"{artifact_count} artifact(s)."
        )
        return 0
    finally:
        try:
            os.unlink(notes_path)
        except OSError:
            pass
