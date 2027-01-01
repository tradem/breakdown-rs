<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: hy3 (opencode-go) -->
<!-- Co-authored-by: qwen3.8-flash (opencode-go) -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->
<!-- Co-authored-by: space-bunny-free (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->


# Agent Guidelines for the Flutter App (`frontend-flutter/`)

> **This file was `design.md` for the `add-flutter-app-foundation` OpenSpec
> change and was copied verbatim during the foundation apply step (Task 1.2
> of `tasks.md`).** That change is archived
> (`openspec/changes/archive/2026-09-02-add-flutter-app-foundation/`), so the
> byte-identity contract with `design.md` no longer applies — this on-disk
> `AGENTS.md` is now the authoritative copy and is edited in place.

You are the primary coding agent for the Flutter client of `breakdown-rs` —
a collaborative costume scheduling app whose Rust backend is CQRS /
event-sourced. Android is the first target; macOS is explicitly later. Your
goal is to implement features securely, test-driven, and with clean
architecture, mirroring the backend `AGENTS.md` in spirit and adapting its
hard rules to the Flutter/Dart ecosystem where a 1:1 translation exists,
and documenting the gaps honestly where it does not.

The backend `AGENTS.md` is the authoritative reference for the server side;
this document is authoritative for the client side. Where the two disagree on
a server-owned concern (API shape, error surface, auth), the backend wins.

> **Code discovery (graph-first, mandatory).** Before reading files to answer a
> structural question — *how does X work, who calls X, what breaks if I change
> X, where is X* — query the **`codebase-memory` knowledge graph** for project
> **`breakdown-rs`** (root = the monorepo root, not this folder). Dart **is**
> indexed (≈500 files, ≈3.7k methods, ≈6.5k call edges; `vendor/breakdown_api/`
> is excluded, committed `.g.dart` is not). Tool precedence and the honest
> limits are in `.github/instructions/flutter-code-discovery.instructions.md`
> (auto-loaded on Dart reads): graph for symbols and call relationships,
> `grep`/`rg` for string literals, problem codes, ARB keys and config values —
> never the wrong one of the two.
>
> The index is **machine-local and gitignored**, so CI cannot keep it fresh:
> run `task dev:check-graph-freshness` when a lookup comes back suspiciously
> empty, then `task dev:reindex-graph -- --if-stale`. The `post-merge`,
> `post-checkout` and `post-rewrite` hooks in `backend/git-hooks/` refresh it in
> the background **once activated per clone** — run
> `task dev:install-git-hooks` or set `core.hooksPath=backend/git-hooks`;
> `CODEBASE_MEMORY_SKIP_AUTOINDEX=1` opts out. An empty graph result for code
> you can see on disk means *stale index*, not *broken tool* — except under
> `vendor/breakdown_api/`, which the indexer prunes by design.
>
> The `graph-first-nudge` advisory (it annotates symbol-shaped `rg`/`grep` and
> cold whole-file reads) is a **global** extension: project-local extensions
> only load for sessions started at *their* directory, so an area session like
> this one needs `task dev:install-pi-extensions` once per clone (it links
> the monorepo's `.pi/extensions/*.ts` into `~/.pi/agent/extensions/`, or
> `$PI_CODING_AGENT_DIR`). `/reload` activates it in a running session. No
> `── code-aware (… )` block after a symbol-shaped grep means it is not
> loaded — not that the tool is broken. Silence alone is not proof though: the
> advisory also stays quiet inside its cooldowns (12 s after a search nudge,
> 45 s after a read nudge), after its per-session caps, with
> `PI_GRAPH_NUDGE=0`, and in a cwd no indexed project contains — so check
> `/extensions` before concluding it is missing.

---

## 1. Architecture & Core Patterns

- **Layered + CQRS-aware client:** The app is split into `core/` (pure,
  framework-free: `Result`/`Either`, `ProblemError`, value objects),
  `data/` (repositories wrapping the generated OpenAPI client + the Drift
  cache), `domain/` (use-case orchestration, projector-lag reconciliation),
  and `features/` (one folder per aggregate boundary, one screen per
  read-model query). Widgets are presentation-only adapters — they render
  and dispatch, never branch on domain semantics.
- **Riverpod as the sole composition mechanism (Decision D3):**
  `flutter_riverpod` + `riverpod_generator` is the **only** state-management
  and dependency-injection mechanism. Providers are declared via codegen
  (`@riverpod`); widgets consume via `ref.watch` / `ref.read`. No competing
  container (Bloc, GetIt, MobX, scoped `InheritedWidget` graphs) is
  introduced.
  - This is a **deliberate departure** from the backend's "no DI framework"
    ethos: Riverpod is compile-safe and its `override` system is honest DI
    (not a hidden service locator), which is accepted as the cost of
    widget-test velocity. A hidden `GetIt.I<…>()` locator in `build()` is
    the direct analog of the backend's forbidden audit-metadata coupling —
    a hidden dependency you cannot see at the call site — and is rejected
    for the same reason.
  - **A notifier is declared through codegen too (issue #905).** A new
    `Notifier` + `NotifierProvider` pair is not accepted; use
    `@Riverpod(keepAlive: …) class X extends _$X` and let the generator own
    the provider variable (it derives the name from the class, so a
    `PendingDocument` class *is* `pendingDocumentProvider`). State the
    lifetime explicitly — `@Riverpod` defaults to auto-dispose while a plain
    `NotifierProvider` is keep-alive, so a migration that omits `keepAlive`
    silently changes behaviour. A shared notifier base type is expressed as a
    `mixin … on AnyNotifier<…>` (see `OverlayStore`), never as an `abstract
    class … extends Notifier<…>`: a generated notifier must extend its own
    `_$Class` base and Dart allows one superclass. Exactly one hand-written
    pair remains, as a documented exception: `easterEggProvider`
    (`data/settings/easter_eggs_store.dart`) — a `NotifierProvider.family`
    whose family argument is a constructor field and whose bootstrap seeding
    goes through the `HydratedEasterEggs` subclass via `overrideWith`. It is
    an exception, not a template; do not copy it, and do not assume another
    hand-written provider is equally justified.
- **CQRS on the client (Decision D2):**
  - **Write side:** Commands are `POST` to resource/collection routes
    (`POST /seasons`, `POST /outfits/{id}/pieces`, …). The client treats
    the HTTP response as command acknowledgement (immediate) and reconciles
    the eventual projection update with an optimistic state update +
    bounded-retry refetch (see §4). The client is **resource-REST**, not a
    stylized `POST /commands/{aggregate}/{action}` command bus — this
    corrects the sketch in ADR-007 §"CQRS-Aware API Design" against the
    actual checked-in `backend/openapi.yaml`.
  - **Read side:** Screens read flattened projection DTOs via `GET` routes.
    The client never queries aggregates directly (there is no aggregate API
    to query) and never reconstructs aggregate state client-side.
  - **CQRS boundary on the client (mirror of the backend hard rule):** The
    client must never derive audit/derived context (`project_id`, etc.) from
    a *different* read-model projection call to "fill in" a command. Such
    context comes from the command's own payload (populated at the API edge
    by the backend handler) or from the read DTO the user is acting on —
    never from a second projection lookup. The same hidden-coupling /
    projection-lag risk the backend rule exists to prevent applies here.
- **Season lifecycle (issue #533):** a season carries a terminal
  `archived` flag (`SeasonArchived`, `POST /v1/seasons/{id}/archive`). The
  home list fetch passes `include_archived: true` so the badge is reachable:
  a locked row renders the localized archived badge and drops its write
  affordance (card menu) while the read affordance stays — the inventory of
  an archived season stays readable by backend decision. The archive command
  runs the same client-side AUTHZ-GATE mirror as the backend handler
  (season costume-dept membership via the backend-computed predicate, awaited
  before dispatch — a pending fetch disables, never denies), and the
  rejection codes it localizes are the server's: 403 `domain.forbidden`,
  409 `season.archived` (idempotent-reject) and
  409 `concurrency.version-mismatch`.
- **EventStorming mapping (ported):** Event → Command → Aggregate still
  applies as a *reading* tool for the client, but the client's生成 is the
  *command*, and its consumption is the *read DTO*. A "Create Season"
  button yields a `CreateSeasonCommand` payload; the resulting
  `SeasonCreated` event is something the client only observes indirectly
  via the projection refresh.
- **kameo_es (no client analog):** The actor/event-sourcing machinery is
  server-owned. The client models async state with Riverpod's `AsyncValue`
  (`loading` / `data` / `error`); projector-lag windows are explicit
  `AsyncValue` transitions, not hidden. See §4.
- **A configuration entry point renders its state; it is never hidden
  (issue #809, hard rule):** "a pending fetch hides, never denies" (D3)
  governs *acting on domain data* — it must NOT be applied to an *entry
  point* into a configuration surface. Hiding an entry is indistinguishable
  from the surface not existing, and it fails exactly in the state where
  the entry is needed (cold start with no active-block scope, a dev data
  reset whose persisted season anchor resolves to no row, projector lag).
  So a configuration entry (today: the Settings → KI entry) is ALWAYS
  rendered; it states what the client knows (reachability via the one-shot
  `backendHealthProbeProvider` seam — reachable / checking / backend not
  reachable + Retry), and the SERVER decides the permission (a 403
  `ai-config.forbidden` / `settings.forbidden` renders the localized
  administrator narrative inside the screen, the documented D4 exception).
  A pending, erroring, stale or absent *scope* never removes such an
  entry, and no client-side role approximation pre-gates it. Contrast the
  *action* gates in §5 (photo upload/delete and other handler-internal
  authz paths still pre-gate via `currentMembershipProvider`).
- **A deployment-scoped permission is READ from the wire, never
  approximated (issue #816, hard rule):** a server predicate that is not
  scoped to the caller's ambient context (today:
  `has_active_credential_role`, ADR-027) is mirrored by a client-side
  AUTHZ-GATE via its own endpoint (`GET /v1/me/capabilities` →
  `myCapabilitiesProvider`), never by reusing a *scoped* membership
  signal. The scoped substitute is always wrong twice over: it is a
  superset (the season signal admits `wardrobe_supervisor`) and it is
  ambient (a stale or absent scope reads as a denial). A RESOLVED denial
  is (a) a rendered state — "Keine Berechtigung" in the entry's subtitle,
  never a hidden entry — and (b) a real gate: the gated read is not
  dispatched (`aiConfigDiscovery` short-circuits with the
  client-detected `ai_config.capability_denied`), so no request leaves
  the device for a caller the server would refuse. An UNKNOWN answer
  (probe in flight, transport failure, 5xx) is NEVER a denial — the
  request proceeds and the server stays authoritative. ADR-035 B2
  forbids adding a new `*_in_season` predicate to make such a gate fit;
  publish the global predicate instead.

## 2. Workspace Structure

- **`frontend-flutter/`** sits at the monorepo root, sibling to `backend/`
  and `frontend-web/`. It is created by this change's follow-up scaffold
  task; until then, only `AGENTS.md` (a copy of this `design.md`) and the
  OpenSpec artifacts exist.
- **`lib/` tree (target layout):**
  ```
  frontend-flutter/
  ├── AGENTS.md                 # copy of this design.md
  ├── pubspec.yaml
  ├── analysis_options.yaml     # `breakdown_lints` analyzer-plugin rules (analysis_server_plugin, see §5)
  ├── lib/
  │   ├── main.dart             # composition root: ProviderScope, flavor wiring
  │   ├── app.dart              # MaterialApp.router root
  │   ├── core/                 # Result/Either, ProblemError, value objects
  │   ├── auth/                 # OIDC client, secure token store, currentMembershipProvider
  │   ├── (no api/)           # generated client lives in top-level vendor/breakdown_api/
  │   ├── data/                 # repositories: wrap API client + Drift cache
  │   ├── domain/               # use-cases, projector-lag reconciliation
  │   ├── features/             # one folder per aggregate boundary
  │   │   ├── seasons/  blocks/  episodes/  scenes/
  │   │   ├── shooting_days/  scene_shoots/   (Soll/Ist reports)
  │   │   ├── pieces/  outfits/  characters/  photos/ (capture/upload,
  │   │   │   continuity)
  │   │   └── costume_categories/
  │   ├── design/               # theme tokens, Material 3 components
  │   └── routing/
  ├── test/                     # unit + widget tests
  ├── integration_test/         # on-device E2E (flutter integration_test)
  ├── features-spec/            # Gherkin .feature files (see §6)
  └── .pi/skills/               # ported pi-code skills (see §9)
  ```
- **Generated vs hand-written (hard rule):** `vendor/breakdown_api/` is
  rebuild-only. Hand-edits are forbidden; the folder is regenerated from
  `backend/openapi.yaml` (see §3). The same rule applies to Drift's
  `.g.dart` files, Riverpod's `.g.dart`, and freezed/json_serializable
  outputs: regenerate, never edit.

### Production hierarchy (mirrors backend)
The client models the same four-level hierarchy as the backend:
`Project` (opaque id) → `Season` → `Block` → `Episode` → `Scene`, with
`SceneShoot` per `ShootingDay`, `Character` scoped to a `Season`, and the
wardrobe split into **two** aggregates: `Piece` (a fundus garment with no
character binding) and `Outfit` (a character's composed look, `0..n` pieces,
`variant_of` for copy-on-write forks) — scenes cast outfits, never bare
pieces. The `features/` tree **is** the navigation tree of the app: one
feature folder per aggregate boundary, one screen per read-model query.
Costume categories are season-scoped (the `costume-category` vocabulary kept
the word — so do its copy keys); continuity photos bind to scene shoots and
carry a `piece` binding; the photo bounded context's `binding` discriminator
(`Piece {| Outfit}`) is surfaced in the photos feature.
**The `Series` → `Project` rename is complete (issues #591 and #599, ADR-035 D1/S1).**
The backend type is `ProjectId`; the hierarchy above reads `Project` and the
client follows. **The wire contract moved with it (issue #599, layer 3):** the
OpenAPI field and query parameter are `project_id`, so the generated Dart
accessor is `projectId` and every call site, cache column and Drift schema in
the client moved in the same PR (`devtool regen-client` diff committed; hand-edits
in `vendor/breakdown_api/**` are forbidden). No `/v2` path version was cut:
nothing had been released against `/v1`, so the rename landed in place
(ADR-035 B5 outcome). `Season` and the `Series` term are the terms being
dissolved — do not build new navigation, feature folders
or authorization gates on either as if it were permanent. The chain *below*
`Project` becomes production-kind-configurable in a later change (film and
theatre have no seasons).
A **piece**'s domain scope is its **repertoire** seasons (a garment has no
character); an **outfit**'s scope derives from its mandatory character. The
photo gate's authorization scope is *not* either union: per backend ADR-035
B2/S2 it is a costume-department role in any active block of the owning
**project** (#535 widens the boundary up and removes the `…_in_season` call).
Do not make the client-side AUTHZ-GATE mirror in S5 deny on a season union —
it would block flows the server permits. Outfit commands are gated by the
season-scoped role of the outfit's character (the backend's handler-internal
check).

## 3. OpenAPI Contract & Drift Discipline

- **Code-first, drift-checked (Decision D1, D8):** The checked-in
  `backend/openapi.yaml` is the single source of truth for the API surface.
  The typed Dart client is generated into `vendor/breakdown_api/` (package
  `breakdown_api`) via `openapi-generator-cli` (or `dart pub run
  build_runner build`). This mirrors the backend's ADR-006 code-first +
  `UPDATE_OPENAPI=1 openapi_drift` discipline.
- **Drift check in CI:** A PR that changes `backend/openapi.yaml` must
  regenerate the Dart client and commit the diff. CI regenerates into a
  throwaway, diffs against the committed tree, and fails on difference with
  a regenerate instruction. A PR that hand-edits `vendor/breakdown_api/`
  fails the same check. The comparison covers the **contract surface** —
  `lib/`, `pubspec.yaml`, `build.yaml` — and excludes two non-contract
  artifacts: `.dart_tool` (build output) and `pubspec.lock`
  (dependency resolution). The lock is excluded because
  ``task flutter:regen-client`` wipes the output directory first, so the lock is
  resolved **fresh** on every regen and absorbs whatever transitive versions
  pub.dev published since the last commit — which made the gate fail on
  upstream publishes while `lib/` was byte-identical. The lock stays
  committed as provenance; it is simply not what the gate guards.
- **Never manually type API responses.** Always consume the generated types.
  The downstream of every API call is a generated DTO; mappers to domain
  entities live in `data/` and are unit-tested in isolation.

## 4. CQRS on the Client — Optimistic Updates & Projector-Lag Reconciliation

The backend's projector lag is a **first-class concern** the client must
model. A successful command `POST` ≠ a refreshed projection; the read model
updates asynchronously.

- **Optimistic update:** On a successful command acknowledgement, the
  provider inserts/updates the affected DTO in the local state
  optimistically (status: `processing`, etc.).
- **Reconciliation:** The provider kicks off a bounded-retry refetch of the
  affected read projection; on success it swaps the optimistic entry for
  the projected one. On timeout (bounded retries exhausted) the optimistic
  entry is retained with a stale indicator; the user can pull-to-refresh.
- **No silent discard:** A failed refetch is surfaced as `AsyncError`,
  never swallowed. This is the client-side analog of the backend's
  `discard-result` rule (see §5).
- **Stream where helpful:** For photos (variants processing → uploaded),
  `ref.read(photoRepositoryProvider).watch(id)` exposes a `Stream`; the
  provider terminates the watch when the variant reaches terminal state.

## 5. Security, Reliability & Hard Rules

These mirror the backend hard rules, translated to Dart/Flutter.

- **No `throw` in `data/` or `domain/` (analog of "no panics in prod"):**
  Fallible operations return `fpdart`'s `Result`/`Either` (or an equivalent
  `Result` type); errors are values. Widgets/providers translate `Err` into
  `AsyncError`. The analyzer's `discard-result`-equivalent rule
  (`breakdown_lints`) forbids `let _ = <fallible call>` (an un-awaited
  `Future`, a discarded fpdart `Result`/`Either`, a swallowed `Future`
  returned from a function). Enforced in IDE/LSP via `analysis_server_plugin`
  and in CI via the custom lint runner (issue #299). Either propagate
  (`?`-style via `match`), handle explicitly, or suppress with a
  justification comment (`// lint-ignore: discard-result` + reason above).
  This is the client-side twin of the backend `error-hygiene` job.
- **Client-side AUTHZ-GATE (Decision D6):** Every screen route is gated by
  auth state, and every call to a handler-internal-authz-gated backend
  endpoint (photo upload, photo byte fetch, photo delete, continuity-photo
  handlers) runs a **client-side role/membership check** via
  `currentMembershipProvider` *before* any network call. This mirrors the
  backend's `// AUTHZ-GATE:` handler-internal authorization pattern. A new
  handler call without a `// AUTHZ-GATE:` comment and a
  `currentMembershipProvider` check is rejected at review — `grep AUTHZ-GATE`
  verification applies. Client-side denial shows a localized 403 narrative
  and never issues the request.
  **Scope of this rule:** it applies to *actions* on domain data. A
  *configuration entry point* is never hidden by an unresolved scope — see
  §1 ("A configuration entry point renders its state") for the inverted
  rule and the AI-configuration entry's server-authoritative D4 exception.
- **OIDC token storage & cert pinning:** OIDC tokens live in
  `flutter_secure_storage` (never plaintext preferences). The HTTP client
  pins TLS roots matching the backend's pinned-CA stance (ADR-024),
  configured per-flavor via `--dart-define`. No
  `danger_accept_invalid_certs`-equivalent in any code path (the client
  uses a pinned-CA `HttpClient`/`dio` config). Dev trusts go into the dev
  flavor's pinned CA set, never into a disable-verification switch.
- **No hardcoded secrets:** No OIDC client secrets, API keys, or Garage
  credentials in the Flutter tree. Environment-specific values are supplied
  via `--dart-define` from CI secrets at build time. `gitleaks` scans
  `.dart`, `.yaml`, and `.arb` files (the backend's gitleaks config is
  extended to cover `frontend-flutter/`).
- **Problem Details JSON (RFC 9457):** Errors are consumed from the backend
  as `application/problem+json`. The widget branches on the stable `code`
  (`{context}.{reason}`), never on `detail` text (the backend localizes
  `detail` server-side via Fluent). The generated client surfaces `code`;
  the UI explains per `code` with localized copy of its own. Never build
  client-facing error strings with `format!` / string interpolation from
  backend `detail` — localize client-side, keyed on `code`.
- **HTTP error surface is server-owned:** The client does not invent HTTP
  status mappings; it consumes what the backend emits. A `409` is a `409`;
  the actionable branch is the `code` field.

## 6. Testing & Guardrails

### Test pyramid (4 tiers)

```
                         ┌───────────────────────────────┐
   Tier 4 (CI)           │  integration_test on device   │  a few: full screen flows
                         │   (emulator, _test.yaml)      │     against a real or mocked API
                         └───────────────────────────────┘
                       ┌───────────────────────────────────┐
   Tier 3 (CI)         │  Gherkin .feature (business-     │  hybrid: only designated
                       │  critical acceptance scenarios)  │  critical flows
                       └───────────────────────────────────┘
                     ┌─────────────────────────────────────┐
   Tier 2 (CI/local) │  widget tests (flutter_test) +       │  bulk: per-screen,
                     │  golden tests (matchesGoldenFile)    │  per-component
                     └─────────────────────────────────────┘
                   ┌───────────────────────────────────────┐
   Tier 1 (fast)   │  unit tests (pure domain/data logic)   │  no Flutter imports
                   └───────────────────────────────────────┘
```

- **Unit tests** cover pure logic in `core/` + `data/` + `domain/` (mappers,
  use-cases, `Result` pipelines, problem-code routing) with no Flutter
  imports.
- **Widget tests** are the bulk, per-screen and per-component, built on
  semantic finders (`find.text` / `byKey` / `byType`). Never `find.byType`
  alone for layout — pair with a `find.text` / golden so a tree-shuffled
  widget still fails the test.
- **Golden tests** (`matchesGoldenFile`) are required for any non-trivial
  widget (stateful, renders domain state). They catch logic/rendering drift
  a plain assertion misses.
- **Integration tests** (`integration_test`, on device/emulator) cover a few
  full screen-flow scenarios against a real or mocked API.
- **Err-branch assertions:** Every `Result`-returning repo/use-case test
  must assert both `Ok` and `Err` branches. An unmatched `Err` variant is a
  visible coverage hole. (Backend analog: explicit error-path tests.)

### Hybrid Gherkin (Decision Q2 → c)

Gherkin (`.feature` files under `features-spec/`) is used **only** for
business-critical acceptance scenarios, driven via `flutter_gherkin` on
device. Designated critical scopes (minimum):

- **Soll-Ist report** (scene_shoot reports: planned vs actual,
  moved/missing/skipped/reshot flags, `final` from `wrapped_at`).
- **Continuity photo capture** (end-to-end: AUTHZ-GATE → multipart upload →
  projector-lag reconciliation → thumb appears).
- **Outfit casting** (command → optimistic update → projection refresh;
  continuity by repeated `outfit_id`, deviation via a variant fork, role
  denial on the look surface).

A `.feature` for a non-critical screen is not forbidden, but reviewers
challenge it; the default is a widget test. Steps must run on device via
`flutter_gherkin` — a step whose body only calls a pure function belongs in
the unit-test tier, not in `features-spec/`.

### Mutation-testing gap (honest, Decision D5)

**No mutation-testing gate exists for Dart/Flutter.** There is no maintained
production-grade mutator comparable to Stryker or `cargo-mutants`; nothing
wired into CI would produce signal rather than noise. This is a known gap
versus the backend's `cargo-mutants` gate (CI-only). Compensation is
enforced via four compositional substitutes:

1. **`coverde` line+branch coverage threshold** on changed code (CI gate).
2. **Golden tests** for non-trivial widgets.
3. **Explicit Err-branch assertions** on every `Result`-returning repo/use-case.
4. **Semantic-finder widget tests** (never `find.byType` alone for layout).

If a maintained mutator emerges, it is scoped to `lib/domain/` + `lib/data/`
only (never widgets, never goldens — mutating rendered pixels produces
chaos, not signal). Mutation testing is **not** codified as a rule with no
tool behind it; cargo-culting the backend gate here would be dishonest.

### Deterministic tests

Never gate a test on wall-clock timing or sleep-with-jitter budgets (direct
port of the backend's "deterministic tests" rule). Compute the worst case
analytically against the test budget instead; use fake clocks / controllable
`StreamController`s for projector-lag reconciliation tests rather than real
`Future.delayed`.

### CI quality gates (Decision D8)

CI runs:
- `dart format --set-exit-if-changed`
- `flutter analyze` (standard analyzer/lint rules)
- `breakdown_lints` custom lint runner (`tool/breakdown_lints_runner`) — enforces
  the five custom rules (`discard_result`, `no_throw_in_data_domain`,
  `no_insecure_tls`, `no_hardcoded_secrets`,
  `no_field_access_string_interpolation`) using the `analyzer` package
  directly, because the `analysis_server_plugin` package only loads in
  IDE/LSP mode and the batch CLI does not load plugins (issue #299); its own
  rule unit tests run via `dart test` in that package
- `flutter test --coverage` + `coverde` threshold gate on changed code
- OpenAPI-client drift check (§3)
- `gitleaks` on `.dart` / `.yaml` / `.arb`
- `flutter gen-l10n` with a parsed `l10n-untranslated.json` report, a
  de/en ARB key-parity check, and generated-output drift detection
- SHA-pinned GitHub Actions following the backend's CI-hardening rules (no
  moving `@v4` tags; Dependabot bumps SHAs)

## 7. Local Dev Runtime

- **Backend dev runtime:** The Flutter app points at the backend dev
  compose (Postgres + SierraDB + API on `:3000`, optional Logto IdP on
  `:3301`). Start the backend first:
  ```bash
  cd backend && docker compose -f docker-compose.dev.yml up -d
  DATABASE_URL=postgres://postgres:postgres@localhost:5432/breakdown \
  SIERRADB_URL=redis://127.0.0.1:9090/?protocol=resp3 \
  cargo run --bin api
  ```
  The API serves Swagger UI at `http://localhost:3000/swagger-ui`.
- **Flutter run (dev flavor):**
  ```bash
  cd frontend-flutter
  flutter run --flavor dev --dart-define=API_BASE=http://localhost:3000 \
    --dart-define=OIDC_ISS=http://localhost:3301
  ```
- **Regenerating the Dart client:** The single source of truth is
  ``task flutter:regen-client`` — run it from anywhere (it resolves the
  frontend-flutter root from its own location). It pins the generator version
  from the committed `frontend-flutter/openapitools.json`, strips generation
  timestamps, injects a `// GENERATED — do not edit` banner, pins `build_runner`,
  and overrides `source_gen` to a Dart-3.13-compatible version (see note below)
  before running `build_runner` to emit the built_value `.g.dart` files. The
  generated tree is consumed as a **real path dependency** named `breakdown_api`
  (import via `package:breakdown_api/breakdown_api.dart`); the script drops the
  standalone-package cruft (tests/docs/CI files) but keeps `pubspec.yaml`,
  `lib/`, and `build.yaml`. The CI OpenAPI drift check invokes this same script,
  so the committed tree MUST be byte-identical to its output — except
  `pubspec.lock`, which the gate excludes on purpose (see §3: the script wipes
  the directory first, so the lock re-resolves to the newest published
  transitive versions on every run).

  ```bash
  bash `task flutter:regen-client`
  ```

  The raw generator invocation it wraps (for reference only — prefer the
  script):

  The package's own version (`vendor/breakdown_api/pubspec.yaml`) is passed as
  the `pubVersion` generator property from a `CLIENT_VERSION` constant in the
  script — bump it (MINOR for additive wire fields, MAJOR for a breaking
  contract) in the commit that changes `backend/openapi.yaml`. Hand-editing the
  version inside `vendor/` cannot survive: the script wipes the directory first,
  so the CI drift check would regenerate the old number back.

  ```bash
  npx @openapitools/openapi-generator-cli generate \
    -i ../backend/openapi.yaml \
    -g dart-dio -o vendor/breakdown_api \
    --skip-validate-spec \
    --additional-properties=pubName=breakdown_api,pubVersion=<CLIENT_VERSION>,hideGenerationTimestamp=true \
    --reserved-words-mappings update=decisionUpdate
  ```
  `--reserved-words-mappings update=decisionUpdate` is required: utoipa emits a
  property literally named `Update` (an externally-tagged enum variant), and the
  resulting Dart getter `update` collides with built_value's `Builder.update`
  method, so the generated client does not compile without the rename (only the
  Dart identifier changes; the JSON wire name stays `Update`). Other
  generator-7.25.0 workarounds (`source_gen`/`built_value` pins, rewriting the
  undefined inline-`oneOf`-enum type `OneOf0Enum` to `String`) live in
  ``task flutter:regen-client``, which remains the single source of truth.
  ```
  `--skip-validate-spec` is required because four backend PDF report routes
  (`/v1/shooting-days/{id}/report/*.pdf`) declare the `{id}` path parameter
  without defining it; the generator still derives it from the path template.
  This is a backend spec defect tracked separately — do **not** edit
  `backend/openapi.yaml` from this client change (non-goal of
  `wire-openapi-dart-client`).

  **Generator/SDK note:** openapi-generator 7.25.0 is the latest release; its
  generated `source_gen` constraint resolves to 3.1.0, which is incompatible
  with the Dart 3.13.x analyzer API (`getInvocation` undefined). The script
  injects `dependency_overrides: source_gen: 3.0.0` into the generated
  `pubspec.yaml` so `build_runner` succeeds. Revisit this override if the
  generator is ever upgraded past 7.25.0.

- **After a backend data reset:** `task dev:reset --` (`devtool reset`, issue
  #770) resets the server-side data set. Both levels **keep** the AI config
  (`ai_config` stream, its id and the credential bindings in `settings`), so the
  remembered AI-config id and the remembered provider credentials stay valid —
  do not clear them. What does go stale: the persisted **business scope**
  (season/block/episode ids, and after a `business` reset the production
  structure itself) and any remembered **import job ids** — those calls answer
  `404`. Clear the Drift database (projections cache + AI handoff store) via
  `adb shell pm clear <applicationId>` or a reinstall, and drop the persisted
  season/block/episode scope from secure storage; keep the AI-config id.
  Procedure: `backend/docs/operations/runbooks.md` → "13. Dev data reset (issue
  #770)".
- **Flavors:** `dev` (localhost backend, optional Logto, dev-pinned CA set)
  and `prod` (deployed edge, Logto/Zitadel cloud, pinned prod CA,
  `REQUIRE_IN_TRANSIT_TLS`-grade posture). No other flavors without a
  change proposal.
- **Dev auth mode:** When the backend runs in dev auth mode
  (`DEV_AUTH_SUB` set, `OIDC_ISS` absent), the client treats the dummy user
  as authenticated; `currentMembershipProvider` returns a permissive
  membership for local development. **Never set `DEV_AUTH_SUB` in a prod
  build.**

## 8. Offline Scope (Decision Q1 → b)

- **Online-first with read-projection cache:** Commands are always
  dispatched over the network and never queued offline. A failed command
  returns `Err` to the provider; the widget surfaces a retry affordance. No
  local command persistence, no sync/conflict resolution, no offline
  audit-metadata reconstruction (which would violate the backend's
  CQRS-boundary hard rule if reconstructed client-side).
- **Drift cache:** Read projections are cached locally in **Drift**
  (type-safe, codegen-friendly SQLite) for fast boot, "last seen" state on
  cold start, and brief-connectivity-drop read-only survival. Drift tables
  mirror the read-projection DTOs (not the event-store schema). Cache
  invalidation is TTL + on-write-invalidate (a successful command that
  mutates a projection triggers a refetch of the affected read). The cache
  is a performance/offline-tolerance layer only — it never holds state the
  server does not also hold.
- **A projection DTO shape change** requires a Drift migration in the same
  PR, so the cache never silently drops a field.
- **Offline writes deferred to a later change:** A future change proposal
  may introduce an offline command queue with replay; this requires solving
  sync/conflict semantics and offline `project_id` resolution and is out of
  scope for the foundation.

## 9. Design System & Code Generation

- **Reference screen pattern:** `lib/features/seasons/` (`SeasonsScreen` +
  `SeasonsController` + `SeasonRepository`-owned Drift cache) is the
  concrete reference implementation of every convention in this document:
  `ConsumerWidget` screen, `@riverpod` controller returning
  `SeasonsScreenState` (`projected` `AsyncValue` + ephemeral
  `SeasonOverlay` list), Result-typed repository, `AUTHZ-GATE`-commented
  command dispatch, optimistic-after-2xx + bounded-retry reconciliation,
  and the four-tier test set (unit merge/Err-branch, widget + golden,
  integration_test smoke). Subsequent screens open their own changes
  following this pattern (`first-screen-seasons`).
- **Material 3 + theme tokens:** Reusable components live under
  `lib/design/`; theme tokens are the single source for colors, type, and
  spacing. No hardcoded colors/styles inline in widgets.
- **Codegen conventions:** `build_runner`, `freezed`, `json_serializable`,
  `riverpod_generator`, `drift_dev`, `openapi_generator`, and the official
  `flutter gen-l10n` pipeline. User-facing copy comes from `lib/l10n/*.arb`
  (German template plus complete English catalog), with placeholders and
  plurals expressed in ICU syntax. Generated files (`.g.dart`,
  `.freezed.dart`, `vendor/breakdown_api/`, `lib/l10n/generated/`) are
  read-only — regenerate, don't edit. Run `flutter gen-l10n` before commit;
  goldens use the German template locale.
- **`flutter/genui` (Decision Q4 → defer-ban):** Not adopted as a
  prescribed drafting workflow. The conventions here are opinionated enough
  that genui output is an 80%+ rewrite (StatefulWidget+setState rejected,
  http replaced by generated client, throw→Result, missing AUTHZ-GATE
  retrofit). A frontier coding assistant that has read these specs produces
  convention-conformant code in a single deterministic pass — strictly
  superior to genui-as-intermediate. Re-evaluation possible only with
  reliable Android-fleet on-device LLM availability + tooling constrained
  to emit Riverpod/OpenAPI/Result-conformant code. A PR that ships
  genui-generated widget code is challenged at review; recurring misuse
  upgrades this from SHOULD-NOT to MUST-NOT (hard ban).

## 10. Licensing & Headers

- **License:** AGPL-3.0 (same as the backend).
- **SPDX headers:** `// SPDX-License-Identifier: AGPL-3.0` +
  `// Copyright (C) 2026-2027 Breakdown RS Contributors` on every `.dart`,
  `.feature`, `.yaml` file. The copyright range ends in the **current year**
  (`2026-2027` today): `task dev:spdx -- [path ...]` (or `devtool spdx`) adds
  headers and rolls an outdated copyright line forward in every header block,
  and `task dev:spdx-check` — what the `spdx-headers` CI job runs — also exits
  1 on a stale year. Never hand-edit the tree to satisfy the check.
- **Header-exempt trees (by design, issue #814):**
  `lib/l10n/generated/**` is `flutter gen-l10n` output — the generator cannot
  emit a header, so adding one by hand breaks the gen-l10n drift gate; the
  script skips it. Same class: `vendor/breakdown_api/**` (`devtool regen-client`),
  `*.g.dart` / `*.freezed.dart` / `*.mocks.dart` (`build_runner`), and any file
  whose first line carries a `GENERATED` banner. "Fixing" a missing header in
  one of these is a regression, not a cleanup — if you believe a non-generated
  file is wrongly exempt, change the skip list in
  `scripts/devtool/spdx.py` and extend its guard test
  (`scripts/devtool/tests/test_spdx.py`) in the same PR.
- **Co-authors:** Same convention as backend — one
  `// Co-authored-by: <model> (<provider|tool>)` line per contributor
  (values from `$PI_MODEL` / `$PI_PROVIDER`), directly under the Copyright
  line. Separate line per author (not comma-separated); greppable; append,
  don't duplicate.

---

## Ported pi-code Skills (`frontend-flutter/.pi/skills/`)

Skills are ported from `flutter/agent-plugins` and `dart-lang/skills` where
applicable to the project's conventions, and live at
`frontend-flutter/.pi/skills/` (parallel to `backend/.pi/skills/`). Each
port carries an SPDX header and is regenerated if upstream changes
materially. Portable subset:

- **Lint/analysis guidance** → maps to `analysis_options.yaml` + the
  `breakdown_lints` analyzer-plugin package (built on `analysis_server_plugin`)
  for IDE/LSP enforcement, plus the `breakdown_lints_runner` custom lint runner
  for CI enforcement (issue #299); the skill wraps "apply these lints, explain
  the fix."
- **Testing recipes** → widget test scaffolding, golden setup,
  integration_test harness — portable as skills.
- **Codegen conventions** → freezed / json_serializable / riverpod_generator
  / build_runner workflows — portable.
- **Material 3 / ThemeData** patterns — portable as a design skill.

The skills-ported directory is created by a follow-up scaffold task, not by
this foundation change.

---

## Cross-references

- **Locked decisions (D1–D8)** and **resolved questions (Q1–Q4)** live in
  `openspec/changes/add-flutter-app-foundation/proposal.md`.
- **Delta specs** (`flutter-openapi-client`, `flutter-state-management`,
  `flutter-test-pyramid`, `flutter-client-authz`, `flutter-offline-scope`,
  `flutter-gherkin-hybrid`, `flutter-openspec-home`, `flutter-genui-policy`)
  are the machine-checkable encoding of the rules above; this document is
  the prose explanation a coding agent reads first.
- **OpenSpec canonical root** (Decision Q3 → c) is the monorepo-root
  `/openspec/`; the `migrate-openspec-to-monorepo-root` follow-up has landed,
  so this change's artifacts now live at
  `/openspec/changes/add-flutter-app-foundation/` and validate against the
  monorepo root.

*When in doubt about the backend contract, read `backend/AGENTS.md` and the
referenced ADRs before generating client code.*

---

## 11. Design Documentation Workflow

Design docs live at the monorepo root under `docs/design/`: the
screen-spec template (`docs/design/screens/README.md`), per-screen
specs (`docs/design/screens/<screen-name>.md`, authored in the same
OpenSpec change that implements the screen, before its implementation
tasks run), and the icon/terminology glossary
(`docs/design/glossary.md`) — the mandatory source for UI copy keys,
visible labels, and Material Symbols icons. Layout is expressed as
PlantUML Salt wireframes (static layout only; behavior lives in the
spec's Markdown sections and tests). Use the `design-wireframe-salt`
skill (`.pi/skills/design-wireframe-salt/`) to author, modify, and
review specs and wireframes; CI validates that every PlantUML block
under `docs/design/` compiles
(`task dev:check-design-diagrams` → `.github/workflows/docs-design-lint.yml`).
