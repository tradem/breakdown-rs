# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool regen-client`` — regenerate vendor/breakdown_api from OpenAPI."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Sequence

BANNER = "// GENERATED — do not edit. Regenerate with `task flutter:regen-client`."
CLIENT_VERSION = "1.16.1"


def _run(argv: Sequence[str], cwd: Path) -> int:
    try:
        result = subprocess.run(
            [str(a) for a in argv],
            cwd=str(cwd),
            env=dict(os.environ),
            check=False,
        )
    except (FileNotFoundError, OSError) as exc:
        print(f"error: cannot run {argv[0]}: {exc}", file=sys.stderr)
        return 127
    return int(result.returncode)


def _patch_json_object_handlers(path: Path) -> None:
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    in_json_object_handler = False
    for i, line in enumerate(lines):
        if line.lstrip().startswith("Future<Response<"):
            in_json_object_handler = False
        elif "required JsonObject body," in line:
            in_json_object_handler = True
        elif in_json_object_handler and line.strip() == "_bodyData = body;":
            lines[i] = line.replace("_bodyData = body;", "_bodyData = body.value;")
    path.write_text("".join(lines), encoding="utf-8")


def _patch_tri_state_serializers(path: Path) -> None:
    text = path.read_text(encoding="utf-8")
    fields = {
        "decisionProvider": "decision_provider",
        "decisionModel": "decision_model",
        "decisionVaultKeyId": "decision_vault_key_id",
        "visionProvider": "vision_provider",
        "visionModel": "vision_model",
        "visionVaultKeyId": "vision_vault_key_id",
    }
    for getter, wire in fields.items():
        pattern = re.compile(
            r"    if \(object\." + getter + r" != null\) \{\n"
            r"      yield r'" + wire + r"';\n"
            r"      yield serializers\.serialize\(\n"
            r"        object\." + getter + r",\n"
            r"        specifiedType: const FullType\.nullable\((\w+)\),\n"
            r"      \);\n"
            r"    \}\n"
        )
        replacement = (
            "    // Tri-state field (issue #722): an unset value serializes as an"
            "\n    // explicit JSON `null` — the backend's clear signal. Never guarded.\n"
            "    yield r'" + wire + r"';\n"
            "    yield object." + getter + " == null\n"
            "        ? null\n"
            "        : serializers.serialize(\n"
            "          object." + getter + ",\n"
            "          specifiedType: const FullType.nullable(\\1),\n"
            "        );\n"
        )
        text, count = pattern.subn(replacement, text)
        if count != 1:
            raise RuntimeError(
                f"error: expected exactly one tri-state block for {getter}, "
                f"found {count} — the generator template changed; revisit this patch"
            )
    path.write_text(text, encoding="utf-8")


def _normalize_pubspec(path: Path) -> None:
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines(keepends=True)
    new_lines: list[str] = []
    i = 0
    while i < len(lines):
        if lines[i].strip() == "dependency_overrides:":
            i += 1
            while i < len(lines) and (
                lines[i].startswith("  ") or lines[i].strip() == ""
            ):
                i += 1
            continue
        new_lines.append(lines[i])
        i += 1
    text = "".join(new_lines)
    if not text.endswith("\n"):
        text += "\n"
    text += "\ndependency_overrides:\n"
    text += "  source_gen: 3.0.0\n"
    text += "  built_value: 8.11.2\n"
    text += "  built_value_generator: 8.11.1\n"
    path.write_text(text, encoding="utf-8")


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool regen-client")
        return 0
    flutter_root = repo_root / "frontend-flutter"
    spec = Path("../backend/openapi.yaml")
    out_rel = Path("vendor") / "breakdown_api"
    out = flutter_root / out_rel
    if not (flutter_root / spec).is_file():
        print(
            f"error: spec not found at {spec} (resolved from {flutter_root})",
            file=sys.stderr,
        )
        return 1
    openapitools = flutter_root / "openapitools.json"
    generator_version = ""
    try:
        match = re.search(
            r'"version"\s*:\s*"([^"]*)"',
            openapitools.read_text(encoding="utf-8"),
        )
        if match:
            generator_version = match.group(1)
    except OSError:
        pass
    print("Regenerating Dart client")
    print(f"  spec : {spec}")
    print(f"  out  : {out_rel}")
    print(
        f"  gen  : openapi-generator-cli (JAR {generator_version} from "
        "openapitools.json)"
    )
    shutil.rmtree(out, ignore_errors=True)
    status = _run(
        [
            "npx", "--yes", "@openapitools/openapi-generator-cli", "generate",
            "-i", str(spec),
            "-g", "dart-dio",
            "-o", str(out_rel),
            "--skip-validate-spec",
            "--additional-properties=pubName=breakdown_api,"
            f"pubVersion={CLIENT_VERSION},hideGenerationTimestamp=true",
            "--reserved-words-mappings", "update=decisionUpdate",
        ],
        cwd=flutter_root,
    )
    if status != 0:
        return status
    for dart_file in sorted(out.rglob("*.dart")):
        try:
            first = dart_file.read_text(encoding="utf-8").splitlines()[:1]
        except OSError:
            continue
        if not first or "GENERATED — do not edit" not in first[0]:
            content = dart_file.read_text(encoding="utf-8")
            dart_file.write_text(BANNER + "\n\n" + content, encoding="utf-8")
    for dart_file in sorted(out.rglob("*.dart")):
        try:
            content = dart_file.read_text(encoding="utf-8")
        except OSError:
            continue
        if re.search(r"OneOf[0-9]*Enum", content):
            content = re.sub(
                r"\bFullType\(OneOf[0-9]+Enum\)",
                "FullType(String)",
                content,
            )
            dart_file.write_text(content, encoding="utf-8")
    try:
        _patch_json_object_handlers(out / "lib/src/api/handlers_api.dart")
        _patch_tri_state_serializers(out / "lib/src/model/update_ai_config_request.dart")
    except (OSError, RuntimeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    pubspec = out / "pubspec.yaml"
    text = pubspec.read_text(encoding="utf-8")
    text = re.sub(
        r"^  build_runner: any$",
        "  build_runner: '^2.7.0'",
        text,
        flags=re.MULTILINE,
    )
    pubspec.write_text(text, encoding="utf-8")
    _normalize_pubspec(pubspec)
    status = _run(["dart", "pub", "get"], cwd=out)
    if status != 0:
        return status
    status = _run(
        ["dart", "run", "build_runner", "build", "--delete-conflicting-outputs"],
        cwd=out,
    )
    if status != 0:
        return status
    status = _run(["dart", "format", "lib"], cwd=out)
    if status != 0:
        return status
    for rel in (
        "test",
        "doc",
        ".openapi-generator",
        ".openapi-generator-ignore",
        ".gitignore",
        ".travis.yml",
        "git_push.sh",
        "README.md",
        "analysis_options.yaml",
    ):
        target = out / rel
        if target.is_dir():
            shutil.rmtree(target, ignore_errors=True)
        elif target.exists() or target.is_symlink():
            try:
                target.unlink()
            except OSError:
                pass
    print(f"Done. Regenerated client is in {out_rel}")
    return 0
