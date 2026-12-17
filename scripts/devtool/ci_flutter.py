# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Flutter CI workflow steps moved behind Task targets (issue #1116)."""

from __future__ import annotations

import json
import os
import re
import sys
from pathlib import Path

from .ci_common import run_cmd


def _env(name: str, default: str = "") -> str:
    return os.environ.get(name, default)


def _notice(message: str) -> None:
    print(f"::notice::{message}")


def flutter_resolve_tools(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    if not (fe / "pubspec.yaml").is_file():
        _notice(
            "frontend-flutter has no pubspec.yaml yet (scaffold-flutter-project "
            "follow-up not landed); nested tool packages are skipped."
        )
        return 0
    for rel in ("packages/breakdown_lints", "tool/breakdown_lints_runner"):
        rc = run_cmd(["dart", "pub", "get"], cwd=fe / rel).returncode
        if rc != 0:
            return rc
    return 0


def flutter_format(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    if not (fe / "pubspec.yaml").is_file():
        _notice(
            "frontend-flutter has no pubspec.yaml yet (scaffold-flutter-project "
            "follow-up not landed); dart format is advisory-only and skipped."
        )
        return 0
    rc = run_cmd(["flutter", "pub", "get"], cwd=fe).returncode
    if rc != 0:
        return rc
    sources: list[str] = []
    for directory in ("lib", "test", "integration_test"):
        root = fe / directory
        if root.is_dir():
            sources.extend(
                path.relative_to(fe).as_posix()
                for path in root.rglob("*.dart")
                if path.is_file()
            )
    sources.sort()
    if not sources:
        _notice("No hand-written Dart sources to format yet.")
        return 0
    return run_cmd(
        ["dart", "format", "--set-exit-if-changed", *sources], cwd=fe
    ).returncode


def flutter_analyze_ci(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    if not (fe / "pubspec.yaml").is_file():
        _notice(
            "frontend-flutter has no pubspec.yaml yet (scaffold-flutter-project "
            "follow-up not landed); flutter analyze is skipped."
        )
        return 0
    rc = run_cmd(["flutter", "pub", "get"], cwd=fe).returncode
    if rc != 0:
        return rc
    return run_cmd(["flutter", "analyze", "--no-fatal-infos"], cwd=fe).returncode


def _flutter_lints_dir(repo_root: Path) -> Path:
    return repo_root / "frontend-flutter" / "tool" / "breakdown_lints_runner"


def _lints_precondition(repo_root: Path) -> tuple[bool, int]:
    fe = repo_root / "frontend-flutter"
    if not (fe / "pubspec.yaml").is_file():
        _notice(
            "frontend-flutter has no pubspec.yaml yet (scaffold-flutter-project "
            "follow-up not landed); breakdown_lints is skipped."
        )
        return False, 0
    return True, 0


def flutter_lints(repo_root: Path) -> int:
    ok, rc = _lints_precondition(repo_root)
    if not ok:
        return rc
    runner = _flutter_lints_dir(repo_root)
    rc = run_cmd(["dart", "pub", "get"], cwd=runner).returncode
    if rc != 0:
        return rc
    return run_cmd(["dart", "run", "bin/run_lints.dart", "../.."], cwd=runner).returncode


def flutter_lints_test(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    if not (fe / "pubspec.yaml").is_file():
        _notice(
            "frontend-flutter has no pubspec.yaml yet (scaffold-flutter-project "
            "follow-up not landed); breakdown_lints runner tests are skipped."
        )
        return 0
    runner = _flutter_lints_dir(repo_root)
    rc = run_cmd(["dart", "pub", "get"], cwd=runner).returncode
    if rc != 0:
        return rc
    return run_cmd(["dart", "test"], cwd=runner).returncode


def flutter_l10n_check(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    rc = run_cmd(["flutter", "pub", "get"], cwd=fe).returncode
    if rc != 0:
        return rc
    rc = run_cmd(["flutter", "gen-l10n"], cwd=fe).returncode
    if rc != 0:
        return rc
    de_path = fe / "lib" / "l10n" / "app_de.arb"
    en_path = fe / "lib" / "l10n" / "app_en.arb"
    report_path = fe / "l10n-untranslated.json"
    try:
        def keys(path: Path) -> set[str]:
            data = json.loads(path.read_text(encoding="utf-8"))
            return {key for key in data if not key.startswith("@")}

        de = keys(de_path)
        en = keys(en_path)
        if de != en:
            only_de = sorted(de - en)
            only_en = sorted(en - de)
            print(
                f"ARB key-set parity failed: German-only={only_de}, "
                f"English-only={only_en}",
                file=sys.stderr,
            )
            return 1
        report = json.loads(report_path.read_text(encoding="utf-8"))
        if report:
            print(
                f"Untranslated localization entries found: {sorted(report)}",
                file=sys.stderr,
            )
            return 1
    except (OSError, json.JSONDecodeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    rc = run_cmd(
        ["git", "diff", "--exit-code", "--", "lib/l10n/generated"], cwd=fe
    ).returncode
    if rc != 0:
        return rc
    print("Localization catalog is complete and generated output is current.")
    return 0


def flutter_openapi_client_drift(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    mv = run_cmd(
        ["mv", "vendor/breakdown_api", "/tmp/regenerated-client"], cwd=fe
    )
    if mv.returncode != 0:
        return mv.returncode
    checkout = run_cmd(["git", "checkout", "--", "vendor/breakdown_api"], cwd=fe)
    if checkout.returncode != 0:
        return checkout.returncode
    diff = run_cmd(
        [
            "diff", "-rq", "--exclude=.dart_tool", "--exclude=pubspec.lock",
            "/tmp/regenerated-client", "vendor/breakdown_api",
        ],
        cwd=fe,
    )
    if diff.returncode == 0:
        _notice("OpenAPI client is in sync with backend/openapi.yaml.")
        return 0
    print(
        "::error::OpenAPI client drift detected. vendor/breakdown_api/ is out of "
        "sync with backend/openapi.yaml. Regenerate with 'task flutter:regen-client' "
        "and commit the diff. (Hand-edits to vendor/breakdown_api/ are forbidden — "
        "see frontend-flutter/AGENTS.md §3.)"
    )
    run_cmd(
        [
            "diff", "-ruN", "--exclude=.dart_tool", "--exclude=pubspec.lock",
            "vendor/breakdown_api", "/tmp/regenerated-client",
        ],
        cwd=fe,
    )
    return 1


def flutter_version_drift(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    version = ""
    try:
        for line in (fe / "pubspec.yaml").read_text(encoding="utf-8").splitlines():
            match = re.match(r"^version: *(.*)$", line)
            if match:
                version = "".join(match.group(1).split())
                break
    except OSError:
        version = ""
    pattern = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta)\.[0-9]+)?\+[0-9]+$")
    if not pattern.match(version):
        print(
            "::error::frontend-flutter/pubspec.yaml version must be "
            "'X.Y.Z[-alpha.N|-beta.N]+N' (ADR-033 D1, unified release format), "
            f"got '{version}'."
        )
        return 1
    build_name = version.split("+", 1)[0]
    ref_name = _env("REF_NAME")
    if _env("IS_TAG") == "true" and ref_name.startswith("v"):
        tag_version = ref_name[1:]
        if tag_version != build_name:
            print(
                f"::error::Release tag '{ref_name}' disagrees with pubspec "
                f"build-name '{build_name}' (ADR-033 D3/D5, unified "
                "tag/pubspec format)."
            )
            return 1
    _notice(f"Version OK: pubspec '{version}'.")
    return 0


def flutter_coverage_test(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    rc = run_cmd(["flutter", "pub", "get"], cwd=fe).returncode
    if rc != 0:
        return rc
    return run_cmd(
        ["flutter", "test", "--coverage", "--branch-coverage"], cwd=fe
    ).returncode


def flutter_coverage_gate(repo_root: Path) -> int:
    fe = repo_root / "frontend-flutter"
    lcov = fe / "coverage" / "lcov.info"
    try:
        lines = lcov.read_text(encoding="utf-8").splitlines()
    except OSError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    filtered: list[str] = []
    skip = False
    for line in lines:
        if line.startswith("SF:"):
            path = line[3:]
            skip = bool(
                re.search(r"\.(g|freezed)\.dart$", path)
                or re.search(r"(^|/)vendor/breakdown_api/", path)
                or re.search(r"(^|/)(test|integration_test)/", path)
            )
        if line == "end_of_record":
            if not skip:
                filtered.append(line)
            skip = False
            continue
        if not skip:
            filtered.append(line)
    lcov.write_text("\n".join(filtered) + ("\n" if filtered else ""), encoding="utf-8")
    return run_cmd(
        ["coverde", "check", "80", "--file-coverage-log-level", "overview"],
        cwd=fe,
    ).returncode
