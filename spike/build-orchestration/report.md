<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Spike report — Task vs Please for build and developer-task orchestration (issue #1010)

**Date:** 2026-12-16
**Candidates:** Task (go-task) **3.55.0**, Please (please.build) **17.37.0**
**Scope:** isolated spike; no production workflow, release job, required check or
application/domain code changed.

---

## 1. Executive summary and recommendation

**Recommendation: Task**, with two explicit boundaries:

1. **Cargo, Flutter/Dart, Gradle and Docker stay authoritative build tools.**
   Task only formalizes working directory, command construction, environment
   and preconditions.
2. **Procedural logic moves to a Python standard-library-only developer CLI,
   `devtool`**, that Task invokes. `.env.build-test` handling beyond simple
   KEY=VALUE dotenv loading, `DEV-<n>` marker selection, artifact
   stamping/naming, SHA-256 reporting and the stateful reset flow belong there,
   not in YAML or Starlark.
3. **No hand-maintained developer shell scripts.** Existing `.sh` scripts are
   replaced by `devtool` subcommands and deleted after their parity tests pass.
   The binding delivery rules are normative in ADR-043; follow-up
   implementation issue is #1116.

Why Task over Please:

- **It solves the stated problem without fighting the toolchain.** Native
  tools run in the real project directory with their own caches
  (`backend/target/`, Gradle cache, pub cache). No rule sandbox, no `HOME`
  reset, no copied 190 MB Flutter package, no empty `pass_env` strings.
- **The consumer surface is small and consistent** (~230 lines, 7 public
  targets) and argument/env/cwd forwarding is first-class (`ARGS`, `.CLI_ARGS`,
  dotenv, `requires.vars`, preconditions).
- **CI parity is literal:** the same `task <target>` runs locally and in the
  manual workflow; exit-code passthrough is one flag (`-x`).
- **Procedural logic ends up in tested code, not YAML or Starlark.**

Why not Please:

- Its input/output cache is real and was demonstrated, but Cargo, Flutter and
  Gradle already own caching for this repository. Please cached only the wrapper
  result, discarded Cargo's incremental target on invalidation, and copied the
  package for every Flutter rule.
- The sandbox resets `HOME` and passes unset `pass_env` variables as empty
  strings; this broke rustup, Cargo, pub and the unionfs-based Flutter wrapper
  and needed explicit cache exports and shell normalization. Docker and the
  Android APK still require `sandbox = False`.
- The custom Starlark library (~450 lines across `.plzconfig` + `BUILD` +
  `build_defs`) is heavier to maintain and still needs the developer CLI for
  the same procedural parts.

Please remains the stronger choice **only if** repository-wide hermetic
caching or remote execution becomes an explicit goal. Dagger is **not**
proposed (see §11).

---

## 2. Spike setup and versions

| Component | Version / location |
|---|---|
| Task | 3.55.0 (`task_linux_amd64.tar.gz`, sha256 `82ed4207…21dd03`) |
| Please | 17.37.0 (`please_17.37.0_linux_amd64.tar.xz`, sha256 `87bf719b…cff586e`; matches upstream `.sha256`) |
| Flutter | 3.50.1 (installed at `/opt/flutter`, user wrapper at `/usr/bin/flutter`) |
| Rust | workspace toolchain (MSRV 1.100 per `backend/Cargo.toml`) |
| Python (fixtures) | 3.14 |
| Docker | 29.10.1, local `default` context |

Real smoke runs took place on the developer machine with the gitignored
`frontend-flutter/.env.build-test` already present (values never printed or
committed). The Docker daemon in this environment has no DNS for containers
(`docker run --rm alpine:3 sh -c 'getent hosts index.crates.io'` → `NO-DNS`),
so the real image build is the one scenario that could not complete locally
(§3.4).

Contract tests need only `python3`, `openssl`, `task` and `please`:
`bash spike/build-orchestration/tests/run.sh`. They create an isolated temporary
repository per test (never the working tree, real `.env` files or build output
paths) and drive the real candidate definition files with fake
`cargo`/`flutter`/`docker`/`reset-dev-data` executables.

---

## 3. Scenario-by-scenario behavior

### 3.1 Rust unit-test target

| | Task | Please |
|---|---|---|
| Command | `task rust:test` | `plz test //:rust_test_core` |
| Real invocation | `cargo test -p breakdown_core` in `backend/` | `cargo test --offline -p breakdown_core` in a test-dir copy of `backend/`, `CARGO_TARGET_DIR` inside the test dir |
| Real result | **rc 0**, all `breakdown_core` test binaries passed (703 lib tests + 24 further targets, 0 failed), 24.4 s using the native incremental `backend/target/` | **rc 0**, 1 test run passed, 54.8 s total / 51.3 s compute (fresh target dir; recompiled all deps) |
| Exit code | `-x` passes the child code (without `-x`: Task's own `201`) | `plz test` returns its own code (`7` on a failed test); child exit code is reported in output |
| Input declaration | none (native Cargo incrementality) | glob of backend workspace incl. `scripts/**` (discovered: `.cargo/config.toml` references `scripts/cc-linker.sh`; omitting it failed the build) |
| Env | `CARGO_TERM_COLOR` set by the task | `CARGO_TERM_COLOR=never` pinned; `PATH`, `CARGO_HOME`, `RUSTUP_HOME` passed through |

**Note:** the issue's illustrative command `cargo test -p core` does **not**
resolve in this workspace — the crate package is `breakdown_core` (directory
`crates/core`). Both candidates use the real package name.

Failure behavior (fixtures): Task preserves stdout/stderr; Please shows the
test's captured output on failure and does not cache a failed result.

### 3.2 Flutter analysis and tests

| | Task | Please |
|---|---|---|
| Commands | `task flutter:analyze`, `task flutter:test ARGS="test/unit/uuid_test.dart"` | `plz build //:flutter_analyze`, `plz test //:flutter_test_unit_uuid` |
| Real analyze | **rc 0**, 2 info diagnostics (14.3 s) | **rc 0**, same 2 info diagnostics (43.6 s incl. copying the package; ~33.8 s analyze) |
| Real bounded test | **rc 0**, 3 tests passed (19.7 s) | **rc 0**, 1 test run passed (37.2 s) |
| Arguments | `ARGS` variable (any test file/flags) | static BUILD target per argument set; no CLI parameterization without a new target |
| Output | analyzer/test stdout directly | analyze: `<name>.log` output + tee; test: exit code only (`no_test_output = True`; captured output hidden on success) |
| Cache | always runs (native Flutter cache/incrementality stays in the tool) | rule-level: unchanged inputs → cached (0 calls); changed Dart input → rerun; failed build never reported current |

Real-run findings for Please:

- `PUB_HOSTED_URL=""` (an unset `pass_env` var passed as empty by Please)
  fails Dart pub; fixed with a normalization snippet that unsets empty passed
  variables.
- The Flutter unionfs wrapper defaulted its cache to `$HOME/.cache`, which is
  the rule's build directory (copied the SDK); exporting `XDG_CACHE_HOME` and
  `PUB_CACHE` fixes it.
- A missing input (`frontend-flutter/oidc-config.json`, a pubspec asset)
  surfaced only as an analyzer **warning** and made `flutter analyze` exit
  non-zero. Input globs must be complete; the analyzer is the only check.
- `flutter pub get --offline` fails on a cold pub cache; the rule falls back to
  online `flutter pub get` (network inside a build rule — see §7).

### 3.3 Development APK build

Declarative part in both candidates: Flutter command construction, flavor
`dev`, entrypoint `lib/main.dart`, the four dart defines (`API_BASE`,
`DEV_AUTH_SUB`, `DEFAULT_PROJECT_ID`, `APP_VERSION`), tool/CA preconditions,
APK output detection. Safety semantics preserved: `DEV_AUTH_SUB` and
`DEFAULT_PROJECT_ID` must be non-empty; missing/unparseable/placeholder CA
(`CN=breakdown-dev-ca`) fails **before** Flutter is invoked (fixtures assert no
`flutter` call). No `.env.build-test` or credential is committed.

| | Task | Please |
|---|---|---|
| Command | `task flutter:apk` | `plz build //:flutter_apk_dev` |
| Developer values | root dotenv (`frontend-flutter/.env.build-test`) + process env; shell-side expansion preserves env > file precedence (incl. env set to empty winning) | process env passed through `pass_env` (values never baked into `BUILD`; changing them invalidates the cache) |
| Real result | **rc 0**, `✓ Built build/app/outputs/flutter-apk/app-dev-release.apk (107.9MB)` in 6m04s (Gradle), using the gitignored `frontend-flutter/.env.build-test`; output detection passed. Stamping/sha256 deliberately not in the task | **rc 0**, `plz-out/gen/flutter_apk_dev.apk` (107.9 MB real APK, `file` → Android package) in 2m38s; a second identical invocation reused the cached result in 7.4s without rebuilding |
| Procedural remainder | `DEV-<n>` auto marker, stamped copy name, sha256 — **not** in Taskfile | same — **not** in `build_defs` |

Real-run findings:

- **Task:** root-level dotenv only (included Taskfiles reject `dotenv`); Task
  template variables take the dotenv value over process env while the shell
  keeps process env precedence, so the dart defines are expanded by the shell
  (`${API_BASE:-…}`) rather than `{{.API_BASE}}`; `requires.vars` is kept plus
  shell preconditions for the exact empty-env-wins semantics.
- **Please:** the APK rule needs `sandbox = False` (Android SDK/JDK/Gradle/
  keystore are host state) and passes host cache variables through `pass_env`;
  `HOME` is still reset inside the rule, so cache paths must be exported by the
  caller.

### 3.4 Local API Docker image

| | Task | Please |
|---|---|---|
| Command | `task docker:api` | `plz build //:docker_api_image` |
| Command construction | `docker build -f backend/Dockerfile -t breakdown-api:local backend` (verified by fixture and real invocation) | same, in a rule with `sandbox = False`, output = tag stamp file |
| Real result | Build context loaded (9.84 MB), Dockerfile parsed, base images resolved, then `cargo build` in the buildkit container failed with `Could not resolve host: index.crates.io` — the local Docker daemon has no DNS (`NO-DNS` from an `alpine` probe) | not attempted after the daemon DNS limitation was established; fixture covers the same command and a failing-daemon case |

Assessment: Please's file model **only wraps a side effect** here. The stamp
file is not the image, cannot verify the daemon result and gives no
garbage-collection story; Docker's own layer cache is what actually matters.
Task's one-line invocation is clear without further abstraction.

### 3.5 Non-destructive developer-system command

| | Task | Please |
|---|---|---|
| Command | `task dev:reset -- plan --level business`, `task dev:reset -- --help`, `task dev:reset-plan` | `plz run //:dev_reset -- plan --level business`, `plz run //:dev_reset -- --help` |
| Forwarding | `.CLI_ARGS` (raw shell word-splitting), `dir: backend` | `plz run` passes args to the launcher, runs from repo root, launcher `exec`s the real script in place |
| Real `--help` | **rc 0**, script usage printed | **rc 0**, identical usage printed |
| Real `plan` | forwarded correctly to the wrapper, which ran the maintenance binary; the attempt hit the bounded timeout while the binary connected to the local dev stack (Postgres/SierraDB endpoints from `backend/.env.local` did not answer) | same |

No destructive subcommand was run; the wrapper's own local-Docker, backup,
confirmation and restore logic was untouched. Contract fixtures exercise the
full `plan` argument path with the wrapper's documented `RESET_DEV_DATA_BIN`
seam and assert the exact forwarding (`--level business --phase export
--dry-run --env dev`) and that `--help` never calls the binary.

`plz run` runs from the repository root and executes the launcher; the wrapper
therefore `exec`s `$repo_root/backend/scripts/reset-dev-data.sh` in place, so
the script's `BASH_SOURCE`-based repository-root resolution keeps working
(verified by the real `--help` run). Copying the script into `plz-out/bin`
would have broken it.

### 3.6 Manual draft CI workflow

`.github/workflows/spike-build-orchestration.yml`:

- `workflow_dispatch` only; permissions `contents: read`;
- two separate jobs, `Spike - Task candidate` and `Spike - Please candidate`,
  names that cannot satisfy a required branch-protection check;
- pinned, checksummed Task 3.55.0 / Please 17.37.0 downloads;
- `actions/checkout`, `dtolnay/rust-toolchain` and `subosito/flutter-action`
  SHA-pinned with version comments; no `${{ github.event.* }}` interpolation
  into `run:` (all values are workflow `env:` or shell-local);
- no secrets, no release environment, no signing/publishing/deploy/push;
- local/CI parity: same representative targets as the local smoke runs
  (`rust:test`, `flutter:analyze`, bounded Flutter test, Docker build, dev
  `--help`, plus the contract fixtures); the dev APK is omitted because it
  needs developer-provided local config;
- the Please job exports the host cache variables (`RUSTUP_HOME`, `CARGO_HOME`,
  `PUB_CACHE`, `XDG_CACHE_HOME`) that its sandbox otherwise loses;
- existing workflows are unchanged. `actionlint` (same image/args as
  `lint-workflows.yml`) passes with rc 0 on the new file.

The workflow was not triggered on GitHub from this local spike (it is manual
by design); parity is verified by running the exact commands locally and by the
actionlint pass.

---

## 4. Consumer-facing Taskfile and BUILD examples

Task (from the repository root):

```bash
task --list-all
task rust:test                     # default CRATE=breakdown_core
task rust:test CRATE=api ARGS=--lib
task flutter:analyze
task flutter:test ARGS="test/unit/uuid_test.dart --coverage"
task flutter:apk                   # reads frontend-flutter/.env.build-test
task docker:api
task dev:reset -- plan --level business
task dev:reset -- --help
```

Please:

```bash
please test //:rust_test_core
please build //:flutter_analyze
please test //:flutter_test_unit_uuid
please build //:flutter_apk_dev
please build //:docker_api_image
please run //:dev_reset -- plan --level business
```

Public surface:

- Task: 6 public targets + 1 convenience wrapper (`dev:reset-plan`); internal
  helpers (`rust:require-cargo`, `flutter:check-dev-ca`) are hidden from
  `task --list-all`.
- Please: 6 public targets in the root `BUILD`; no CLI parameters (each
  variant is a target).

---

## 5. Library/rule implementation comparison

| Aspect | Task | Please |
|---|---|---|
| Consumer readability | Very high: one task per scenario, flags-via-vars, no target graph to learn | High: labels are explicit and cache-correct, but arguments become targets |
| Library maintainability | ~230 lines of YAML across 5 files; includes + vars + preconditions; no typed rules | ~454 lines across `.plzconfig`, `BUILD`, Starlark `build_defs`; docstrings and shared helpers, but Starlark lacks `-> None` annotations and some f-string expressions (both hit while authoring) |
| Reusability | `tasks/flutter.yml` included with variables/preconditions; future `web` namespace is one include | custom rules are reusable across packages; a plugin could be published, but local `PreloadBuildDefs` is enough here |
| Debuggability | `task --dry`, direct shell output, native tool errors | `plz query`, build logs; sandbox hides host state and makes failures indirect (each real failure was an environment/input issue) |
| Testing | contract tests against fake tools | same contract tests against fake tools |
| Onboarding | single binary, one YAML dialect | single binary but `.plzconfig` vocabulary, Starlark, `pass_env`/sandbox semantics, cache exports |

---

## 6. Stateful developer operations and the Python `devtool` CLI boundary

Classification of each studied shell-script responsibility:

| Responsibility | (a) Declarative Task/Please rule | (b) Native tool | (c) Tested Python `devtool` CLI | (d) GitHub Actions-only |
|---|---|---|---|---|
| Cargo test invocation, cwd, env | Task `rust:test` (Please rule) | Cargo (resolution, features, patches, target cache) | — | matrix/nightly orchestration |
| Flutter analyze/test invocation | Task/Please target | Flutter/Dart/Gradle | — | SDK setup, caching, runner disk space |
| Dart-define construction, flavor, entrypoint, APK output detection | Task/Please target | Flutter/Gradle | — | — |
| Tool + X.509/placeholder CA preconditions | Task/Please target (preconditions / checks in rule) | openssl | CA policy may be centralized later | — |
| `.env.build-test` parsing & precedence | Task root dotenv + shell expansion (partial) | — | **Yes** — full precedence rules, explicit empty var semantics, all-or-nothing validation | — |
| `DEV-<n>` auto-increment, stamped filename, sha256 | **No** — deliberately not in YAML/Starlark | — | **Yes** | — |
| `reset-dev-data.sh` (plan/imports/business/verify, backups, restore trap, compose volume ops, postconditions) | Task/Please only forward args (`dev:reset`, `plz run`) | docker/cargo maintenance binary | **Yes** — replace the shell wrapper incrementally (keep its safety guards and tests) | — |
| Local Docker image build | Task target (one line) | Docker/BuildKit | optional wrapper if tag/registry policy grows | release image build |
| Release signing, publishing, deploys, artifact upload | **No** | — | — | **Yes** |

Both candidates confirm the boundary: declarative orchestration is thin; the
real logic belongs in a tested CLI. The spike intentionally did not rewrite
`build-test-apk.sh` or `reset-dev-data.sh`.

---

## 7. Cache and invalidation evidence

Contract tests (both candidates, fake tools):

- **Task** has no build cache declarations. `sources`/`generates`/`status`
  were evaluated and **omitted**: `flutter analyze`/`flutter test` have no
  output artifact, and the dev APK filename is derived procedurally from
  `APP_VERSION`/`DEV-<n>` (declaring it would freeze the marker or skip
  rebuilds). A guard test asserts the shared task files contain none of the
  three keys.
- **Please** (`test_please_contracts.py`):
  - unchanged inputs → second `plz build //:flutter_analyze` runs **0**
    additional Flutter invocations;
  - changed Dart source (`lib/main.dart`) → cache invalidated, Flutter reruns;
  - changed pinned CA (`assets/certs/dev/ca.pem`) → `flutter_apk_dev`
    invalidated and rebuilt;
  - failed `flutter_analyze` → target fails, no output file, next successful
    run is not served from the failure.
- Please's real-run cache evidence: unchanged `flutter_apk_dev` inputs reused the cached APK in 7.4 s versus 2m38s for the real build; the contract tests cover certificate invalidation and failure non-caching.
- Please's real-run cache caveats:
  - Cargo's target directory lives in the rule's test dir, so any Rust input
    change recompiles from scratch (51 s fresh vs Task reusing `backend/target`);
  - Flutter rules copy the declared package (63 MB `vendor/`, 113 MB `tool/`
    trees present locally) into the build/test dir;
  - `pass_env` changes (e.g. `API_BASE`, `DEV_AUTH_SUB`) correctly invalidate
    the APK target;
  - `flutter pub get --offline` requires a host pub cache; the rule falls back
    to an online `flutter pub get`, i.e. the rule is not fully hermetic;
  - build output visibility differs: Please hides passing test output by
    default and `no_test_output = True` reports only pass/fail for Cargo.

---

## 8. GitHub Actions comparison

At spike time: 21 workflows, 4,858 YAML lines, 174 `run:` blocks. The manual
spike workflow is 150 lines for both candidates together.

- Task job: one install step (checksum), then one line per target
  (`task -x rust:test`, ...). The jobs read nearly identically to the local
  commands in §4.
- Please job: one install step (checksum), a cache-export step required only
  because the rule sandbox resets `HOME`, a `cargo fetch --locked` step to
  populate the CARGO_HOME registry cache before the offline Cargo target, then
  one `please …` line per target. Flutter/Cargo cache behaviour on a cold CI
  runner was designed for via the offline-then-online pub fallback and exported
  cache dirs, but was not exercised on GitHub from this local spike.
- Neither job uses secrets, release environments, publishing, pushes or
  required check names; all existing workflows are untouched.

Real duplication reduction is **not** realised until existing workflow slices
call shared targets: both candidates can remove inline `run:` blocks, but Task
does it with fewer moving parts and no sandbox/cache-export indirection.

---

## 9. Scorecard and trade-offs

| Criterion | Weight | Task | Please | Evidence |
|---|---:|---|---|---|
| Developer ergonomics | 30% | **4.5 / 5** | 3 / 5 | Task: native tool output/caches, `ARGS`/`.CLI_ARGS`, dotenv, preconditions; quirks are bounded (`-x`, dotenv var shadowing). Please: cache exports, `HOME` reset, empty `pass_env`, static targets, copy overhead |
| Duplication reduction and CI parity | 25% | **4 / 5** | 3.5 / 5 | Same commands locally and in CI; namespaced includes are small. Please rules are equally callable in CI but require cache-export indirection and package copies |
| Build/test and cache semantics | 20% | **3 / 5** | **4 / 5** | Task delegates all caching to native tools and declares none; Please delivers real input/output invalidation (proven) but loses Cargo incrementality and not-fully-hermetic Flutter rules |
| Introduction and maintenance complexity | 15% | **4.5 / 5** | 2.5 / 5 | Task: ~230 YAML lines, one binary, no sandbox; Please: `.plzconfig` + Starlark library (~450 lines), sandbox/`pass_env` knowledge, real-run failures were all environment/input discovery |
| Extensibility | 10% | **4.5 / 5** | 3.5 / 5 | Task namespaces (`web:*` = one include); Please supports packages/plugins but adds graph/sandbox concepts for every new area |
| **Weighted** | 100% | **4.075 / 5** | **3.30 / 5** | |

Qualitative comparison requested by the issue:

1. **Consumer readability:** Task wins — `task flutter:test ARGS=...` is one
   line; Please needs a new target per argument combination.
2. **Library maintainability:** Task's YAML includes are simpler to read; Please
   offers more structure but its Starlark rule library plus config is twice the
   lines and requires sandbox/env expertise.
3. **Procedural logic boundary:** identical conclusion for both — procedural
   code belongs in a tested Python `devtool` (standard library only). Neither
   candidate should own it.

---

## 10. Recommended migration phases after approval (binding rules: ADR-043; tracked in #1116)

The binding delivery rules are recorded normatively in ADR-043 §"Binding
delivery rules" and are implemented through issue **#1116**. In short: one
definition per shared command (Task target + `devtool` subcommand); a CI
workflow contains only toolchain setup, `env:`, `task -x <target>` and `uses:`
steps for a shared command; no new developer shell scripts; `devtool` uses only
the Python standard library; Taskfiles stay declarative; environment
precedence has one implementation (process env, then file, then default, with
an empty process variable counting as set); a shell script is deleted only
after its parity tests pass and never kept as a fallback; no secrets are
committed; release signing/publishing/deployment/approval steps stay in their
own hardened CI paths; `task -x` is used in CI so the child exit code passes
through.

Phases (tracked in #1116):

1. **Accept ADR-043** (human review) and keep the spike artifacts as reference.
2. **Phase 1 — `devtool` package and first two commands:** add
   `scripts/devtool/` (Python stdlib only, `python3 -m devtool`, `unittest`
   tests) with `devtool flutter apk` (same precedence, marker, stamping,
   SHA-256 and safety checks as `build-test-apk.sh`) and `devtool reset` (same
   guards as `reset-dev-data.sh`). Port the existing shell tests to parity
   tests. Change Task targets to call `devtool`; delete each replaced `.sh`
   in the same PR once its parity tests pass, after updating or removing the
   remaining spike consumers (`harness.py` copy and the Please `dev_reset`
   target), or retain the script until Phase 4 spike cleanup removes them. Keep
   `cc-linker.sh` only as the documented toolchain exception.
3. **Phase 2 — replace root, backend and Flutter scripts one PR at a time:**
   move the scripts listed in #1116 to `devtool` subcommands; port their
   `*-test.sh` cases to Python unit/parity tests in the same PR; no shell
   fallback remains.
4. **Phase 3 — migrate workflows to Task targets one workflow at a time:**
   replace inline command construction in workflows with `task -x <target>`
   (e.g. `flutter-ci.yml` analyze/test, then `ci.yml` test/clippy/fmt, then
   Docker/build verification). Keep each job name and required check name, the
   toolchain setup, `uses:` steps, `env:` values, permissions, matrices and
   concurrency settings. Run the workflow in CI before merge. Add a guard test
   that fails when a migrated workflow contains a duplicate command
   definition.
5. **Phase 4 — cleanup:** remove the Please spike artifacts (`.plzconfig`,
   root `BUILD`, `spike/build-orchestration/please/`) after ADR acceptance,
   move useful fixtures/tests into the `devtool` test tree, and remove the
   remaining spike files after the migration completes.
6. **Re-evaluate cache/hermeticity** (or Please/Dagger) only if repository-wide
   remote caching or hermetic builds become explicit goals.

---

## 11. Dagger follow-up trigger

Not proposed. The issue's trigger requires **both** Task and Please to be
unsatisfactory. Task meets the stated goals; the YAML surface is small and the
procedural boundary is clear. If future requirements add remote execution,
cross-language container pipelines or reproducible hermetically cached builds
across backend + Flutter + future WebUI, a separate Dagger spike (covering
Android/Flutter images, local Docker/adb/emulator, certificates, stateful dev
ops) would be the next evaluation — not part of this change.

---

## 12. Proposed ADR and updated OpenSpec artifacts

- Follow-up implementation issue: [#1116](https://github.com/tradem/breakdown-rs/issues/1116)
  (binding delivery rules + phased `devtool` migration, written in ASD-STE100).
- Proposed ADR: `backend/docs/architecture/adrs/ADR-043-task-for-build-and-developer-task-orchestration.md`
  (Status **Proposed**; added to the ADR index table).
- OpenSpec change: `openspec/changes/evaluate-build-task-orchestration/`
  (`proposal.md`, `design.md`, `tasks.md`) updated with the findings.
- Suggested classification of scripts (§6) feeds the post-approval CLI
  proposal.
