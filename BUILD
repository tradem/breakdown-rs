# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)

# Consumer-facing Please targets for the issue #1010 build-orchestration spike.
# Small and consistent: each target names the authoritative tool invocation and
# declares its inputs; the reusable rules live in the local build_defs library
# at spike/build-orchestration/please/build_defs/defs.build_defs.
# NOT referenced by any production workflow yet.

# Backend workspace inputs for the bounded Cargo test and the API image build.
# Cargo owns crate/feature/patch resolution; these globs are only the declared
# build inputs (no target/, backups, local secrets or dev state).
BACKEND_SRCS = glob(
    [
        "backend/Cargo.toml",
        "backend/Cargo.lock",
        "backend/.cargo/**",
        "backend/.patches/**",
        "backend/crates/**",
        "backend/scripts/**",
        "backend/config/**",
        "backend/prompts/**",
        "backend/Dockerfile",
    ],
    exclude = [
        "backend/target/**",
        "backend/**/target/**",
        "backend/crates/**/.ast-bro/**",
        "backend/crates/**/proptest-regressions/**",
    ],
)

# Flutter/Dart inputs: sources, manifests, generated client, package config
# files and the pinned dev CA certificate. Build outputs and resolved tool
# state (.dart_tool/, build/) are excluded; `flutter pub get --offline`
# derives them inside the rule. Gitignored files (including
# android/local.properties) are not matched by Please's glob: the Android SDK
# path must come from ANDROID_HOME (passed through pass_env, so a changed
# value invalidates the APK target).
FLUTTER_SRCS = glob(
    [
        "frontend-flutter/pubspec.yaml",
        "frontend-flutter/pubspec.lock",
        "frontend-flutter/analysis_options.yaml",
        "frontend-flutter/l10n.yaml",
        "frontend-flutter/oidc-config.json",
        "frontend-flutter/lib/**",
        "frontend-flutter/test/**",
        "frontend-flutter/integration_test/**",
        "frontend-flutter/packages/**",
        "frontend-flutter/tool/**",
        "frontend-flutter/assets/**",
        "frontend-flutter/vendor/**",
        "frontend-flutter/android/**",
    ],
    exclude = [
        "frontend-flutter/**/.dart_tool/**",
        "frontend-flutter/**/build/**",
        "frontend-flutter/android/.gradle/**",
        "frontend-flutter/android/.kotlin/**",
        "frontend-flutter/.ast-bro/**",
    ],
)

# Scenario 1: bounded Rust unit-test target (`cargo test -p breakdown_core`).
# Note: the issue's illustrative `-p core` does not resolve in this workspace;
# the core crate's package name is `breakdown_core`.
cargo_test(
    name = "rust_test_core",
    package = "breakdown_core",
    srcs = BACKEND_SRCS,
)

# Scenario 2: Flutter analysis and tests.
flutter_analyze(
    name = "flutter_analyze",
    srcs = FLUTTER_SRCS,
)

flutter_test(
    name = "flutter_test",
    data = FLUTTER_SRCS,
)

# Bounded representative Flutter test (same target as the Task smoke run).
flutter_test(
    name = "flutter_test_unit_uuid",
    data = FLUTTER_SRCS,
    args = "test/unit/uuid_test.dart",
)

# Scenario 3: development APK build (dev flavor, never a release artifact).
flutter_apk(
    name = "flutter_apk_dev",
    srcs = FLUTTER_SRCS,
)

# Scenario 4: local API Docker image (never pushes).
docker_image(
    name = "docker_api_image",
    srcs = BACKEND_SRCS,
    dockerfile = "backend/Dockerfile",
    context = "backend",
    image = "breakdown-api:local",
)

# Scenario 5: non-hermetic developer-system command via `plz run`:
#   plz run //:dev_reset -- plan --level business
#   plz run //:dev_reset -- --help
dev_command(
    name = "dev_reset",
    python_module = "devtool reset",
    srcs = glob(
        ["scripts/devtool/**"],
        exclude = [
            "scripts/devtool/**/__pycache__/**",
            "scripts/devtool/tests/**",
        ],
    ),
)
