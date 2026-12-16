<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Design — Task vs Please orchestration spike (issue #1010)

## Inventory of the six studied scenarios

| Scenario | Existing command / source of truth | cwd | Required input | Output / guard |
|---|---|---|---|---|
| 1. Rust unit test | `cargo test -p breakdown_core` (issue's illustrative `-p core` does not resolve: the crate package is `breakdown_core`) | `backend/` | `backend/Cargo.toml`, `Cargo.lock`, `.cargo/config.toml` (linker wrapper `scripts/cc-linker.sh`), `.patches/**`, `crates/**` | exit code; `backend/target/` cache |
| 2. Flutter analyze/test | `flutter analyze --no-fatal-infos`, `flutter test` | `frontend-flutter/` | manifest, `analysis_options.yaml`, `l10n.yaml`, `oidc-config.json`, `lib/**`, `test/**`, `integration_test/**`, `packages/**`, `tool/**`, `assets/**`, `vendor/**`, `android/**` | exit code; analyzer output; no output artifact |
| 3. Dev APK | `frontend-flutter/scripts/dev/build-test-apk.sh` | `frontend-flutter/` | `.env.build-test` (gitignored) or process env: `DEV_AUTH_SUB`, `DEFAULT_PROJECT_ID`; optional `API_BASE`, `APP_VERSION`; pinned CA `assets/certs/dev/ca.pem` | `build/app/outputs/flutter-apk/app-dev-release.apk`; script additionally stamps `build/test-apk/breakdown-dev-<marker>.apk` + sha256 |
| 4. Local API image | `docker build -f backend/Dockerfile -t breakdown-api:local backend` | repo root | `backend/Dockerfile`, backend source | local image in daemon; no push, no release tag |
| 5. Safe dev-system command | `backend/scripts/reset-dev-data.sh plan --level business` | `backend/` | `DATABASE_URL`, `SIERRADB_URL` (from env or `backend/.env.local`); local docker context guard (destructive paths) | dry-run plan output; `RESET_DEV_DATA_BIN` test seam |
| 6. Manual CI | workflow dispatch, two candidate jobs | repo root | pinned Task/Please binaries with checksums, Rust + Flutter SDKs, Docker daemon | local/CI parity comparison; no secrets, no push |

### Safety guards that must not be weakened

- Dev APK: `DEFAULT_PROJECT_ID` and `DEV_AUTH_SUB` non-empty; CA file exists,
  parses as X.509 and is **not** the committed placeholder
  (`CN=breakdown-dev-ca`); preconditions run **before** Flutter/Gradle.
- Reset script: never bypass its local-Docker context/endpoint checks, backup,
  confirmation or restore logic; only `plan` and `--help` are exercised.
- Docker: no push, no release tagging.

### Command/target naming proposal (future `web:*` included)

| Scenario | Task | Please |
|---|---|---|
| Rust test | `task rust:test [CRATE=breakdown_core] [ARGS=...]` | `plz test //:rust_test_core` |
| Flutter analyze | `task flutter:analyze` | `plz build //:flutter_analyze` |
| Flutter test | `task flutter:test [ARGS="test/..."]` | `plz test //:flutter_test_unit_uuid` (static targets; see report) |
| Dev APK | `task flutter:apk` | `plz build //:flutter_apk_dev` |
| Local API image | `task docker:api [IMAGE=...]` | `plz build //:docker_api_image` |
| Dev reset | `task dev:reset -- plan --level business` | `plz run //:dev_reset -- plan --level business` |
| Future WebUI | `task web:build` (`tasks/web.yml` include) | `plz build //web:...` |

## Shared behavioral fixtures

`spike/build-orchestration/fixtures/bin/` contains deterministic fakes for
`cargo`, `flutter`, `docker` and `reset-dev-data`. Each records its tool name,
cwd, argv and selected environment into `$SPIKE_FAKE_LOG`; exit codes come from
`SPIKE_FAKE_*_EXIT`. The fake `flutter` creates the raw APK on
`build apk` unless `SPIKE_FAKE_FLUTTER_NO_APK=1`.

`spike/build-orchestration/tests/harness.py` creates a throwaway repository in
a temp directory for every test (never the working tree), copies the
candidate's real definition files plus a minimal source tree, generates real
X.509 certificates with `openssl` (valid, placeholder CN and unparseable), and
prefixes `PATH` with the fakes. No clock thresholds, no network, no Docker
daemon, no database.

Coverage matrix (identical for both candidates where the execution model
allows):

- successful execution and command construction (argv, cwd, env);
- tool failure (exit code, stdout/stderr visibility);
- missing required variables (`DEV_AUTH_SUB`, `DEFAULT_PROJECT_ID`);
- invalid CA (missing, unparseable, placeholder) and APK output detection;
- argument forwarding with the safe reset `plan` and `--help`;
- cache reuse / invalidation (Please only: unchanged inputs reuse, Dart and
  certificate changes invalidate, failed builds are not reported current).

## Baseline complexity

Measured at spike time over the repository: 21 workflows / 4,858 lines / 174
`run:` blocks; root scripts 12 files / 2,402 lines; backend scripts 24 / 7,114;
Flutter scripts 15 / 2,216. Line count is recorded as context, not as the
quality metric: the report explains semantics, cache behaviour and the
procedural-logic boundary.

## Scorecard

Weights fixed before implementation:

| Criterion | Weight |
|---|---:|
| Developer ergonomics | 30% |
| Duplication reduction and CI parity | 25% |
| Build/test and cache semantics | 20% |
| Introduction and maintenance complexity | 15% |
| Extensibility | 10% |

## Deliberate boundaries

- Taskfile/`BUILD`/`build_defs` declarations stay declarative; procedural
  behaviour (`.env.build-test` parsing beyond dotenv, `DEV-<n>` marker
  selection, stamping/naming, SHA-256 reporting, the reset script's stateful
  operations) moves to a Python standard-library-only developer CLI,
  `devtool`.
- Please rules do not model Cargo crates, Gradle modules or Docker layers as
  native targets; they invoke the native tools and declare inputs/outputs.
- The spike adds no production workflow changes and no remote/please plugin
  dependencies.

## Follow-up implementation scope

The decision is normative in ADR-043 §"Binding delivery rules" and tracked in
issue **#1116** (written in ASD-STE100). The target state is no hand-maintained
developer shell scripts:

1. `scripts/devtool/` (Python stdlib only, `python3 -m devtool`, `unittest`)
   with `devtool flutter apk` and `devtool reset` first; parity tests before
   each replaced `.sh` is deleted; Task targets call `devtool`; no shell
   fallback.
2. Root, backend and Flutter scripts move to `devtool` subcommands one pull
   request at a time (`cc-linker.sh` remains the only documented toolchain
   shell exception).
3. CI workflows call `task -x <target>` for shared commands. A workflow
   contains only toolchain setup, `env:` values, `task -x <target>` and `uses:`
   steps for those commands. Job names and required check names do not change.
   A guard test rejects duplicated command definitions.
4. Environment precedence has one implementation (process environment, then
   checked file, then default; an empty process variable counts as set). No
   secrets are committed. Release signing/publishing/deployment/approval steps
   stay in their own hardened CI paths.
5. Spike-only Please files and fixtures are removed after ADR acceptance and
   migration, with useful fixtures moved into the `devtool` test tree.
