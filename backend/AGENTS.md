<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: gpt-5.6-luna (opencode-go) -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->
<!-- Co-authored-by: glm-5.3-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Agent Guidelines for breakdown-rs

You are the primary coding agent for `breakdown-rs` – a collaborative costume scheduling app. Your goal is to implement features securely, test-driven, and with clean architecture.

> **Layout of this file / on-demand instructions:** It contains only the **core rules** (always
> loaded). Long-form rationale and reference material live as glob-scoped rule files:
> backend-scoped rules in `backend/.github/instructions/`, repo-level rules (workflows, root
> scripts) in the monorepo-root `../.github/instructions/` — see the §6 register. pi-rules
> resolves the project root **per read file** (first `Cargo.toml` / `.git` marker walking up), so
> backend rules fire for `backend/**` reads regardless of where pi was launched. `/rules` lists
> only always-on rules — glob rules appear attached to the file reads they match. Section
> numbers (§1–§5, §7) and titles are **stable**: source-code comments and CI workflows
> reference them (`AGENTS.md §1`, `§3`, `§4`).

## 1. Architecture & Core Patterns
- **Hexagonal Architecture / Poor Man's DI:** No DI frameworks. External dependencies are defined as traits (ports) in `core` and manually injected in the composition root (`crates/api/src/composition.rs`, called from `main.rs` — it is a library seam so a test can compose the real backend, issue #1045). `Arc<T>` is reserved for exactly that: `Arc<dyn Port>` trait objects and composition-root dependencies. `crates/core` stays `Arc`-free (`Rc`/`RefCell` too) — unique ownership, borrowing, or `Box<[T]>`. Shared non-DI state (`Arc<Atomic*>`/`Arc<Mutex<_>>`/`Arc<RwLock<_>>`) or an expensive immutable asset needs an explicit justification comment plus `// ast-grep-ignore: arc-non-di-container`. Always write `Arc::clone(&x)`, never `.clone()` on an `Arc`. → Long form: `.github/instructions/idiomatic-rust.instructions.md`
- **CQRS & Event Sourcing:** All state changes occur via **Commands** sent to **Aggregates** (which validate and emit **Events**; state is rebuilt by replay). **Queries** read from flat PostgreSQL **Projections**; event handlers update projections asynchronously. Never query aggregates directly for views.
- **CQRS Boundary (hard rule):** Write-side code (Command adapters, Sagas, Aggregates) must **never** query a read-model projection (`*Repository::find_by_id`) to resolve audit/derived context (e.g. `series_id`) — that context comes from **event data** or a **command field** populated at the API edge (the only legitimate read-model consumer). Exceptions only with `// ast-grep-ignore: cqrs-boundary` + justification (rule `backend/rules/cqrs-boundary.yml`, job `cqrs-boundary`). Audit metadata must never block command processing: resolve best-effort, `None`/default on projection misses. → Long form: `.github/instructions/architecture-hard-rules.instructions.md`
- **Authorization scopes (openspec change `project-scoped-membership`):** a costume-department role is held **block-scoped** (`projection_membership`, joins `projection_block`, rotates at block boundaries) **or project-scoped** (`projection_project_membership`, one stream per project, PK `(project_id, user_id)`, bootstrapped on season creation). Every season-scoped costume check resolves the **effective** role through one port method, `MembershipRepository::effective_costume_role_in_season`: block scope first, else the season's `project_id`, else deny — fail-closed on a projection miss, an unresolvable season or a repository error. Handlers and policies must not re-implement that precedence. Deliberate exceptions (do not "fix"): `has_active_report_archive_role_in_season` keeps the block-only resolution plus its narrower two-role list, and the credential/ops gates are untouched. Motivating case: a season with no block is role-less in the block scope, so the block-less AI-import upload (`829` D1) was refused even for the production's costume designer. → `docs/security/security-architecture.md` §"Project-scoped costume roles"
- **Event sourcing (ADR-044):** The workspace uses the PostgreSQL-native event store (`infra::pg_event_store::PgEventStore` over `event_store.es_events/es_streams/es_checkpoints/es_uniqueness_claims`) behind the framework-free `core::es` traits (`Aggregate`, `DomainEvent`, `HandleCommand`, `CommandName`, `EventStore`). Aggregates implement those traits directly; the command adapters in `crates/infra/src/event_store/command_adapters.rs` dispatch through `CommandBackend`. Projections are driven by `PgProjectorRunner` over `event_store.es_events` in strict `global_position` order (ADR-044 replaced SierraDB and the actor framework; do not reintroduce them).
- **Cross-aggregate invariant doctrine (issues #404/#37, ADR-036/ADR-044):** Global invariants spanning multiple aggregates (e.g. uniqueness) MUST specify four things: (a) an **authoritative enforcement point** (a projection unique constraint as backstop is legitimate), (b) a **client-facing 409** via an API-edge pre-check *before* dispatch (the handler is the only legitimate read-model consumer), (c) **projector failure behavior** — a permanent constraint violation must never panic-kill the projector (shipped: #404 savepoint-skip for the authoritative constraints + #37 generic dead-letter — durable `projection_dead_letter` row + checkpoint advance + health signal), and (d) an **atomic uniqueness claim at the write boundary** for the four migrated invariants (episode/season/block numbering `(project_id, number)`, scene_shoot pair-uniqueness): the command adapter inserts into `event_store.es_uniqueness_claims` inside the **same PostgreSQL transaction** as the event append — a duplicate answers the registered 409 and appends zero events. There is no reaper: PostgreSQL rolls an uncommitted claim back with its transaction. Do not adopt the mechanism for NEW invariants without noting which layers the claim rides on. → Long form: `.github/instructions/architecture-hard-rules.instructions.md`, ADRs: `docs/architecture/adrs/ADR-036-es-native-reservation-streams-cross-aggregate-uniqueness.md` and `docs/architecture/adrs/ADR-044-postgresql-event-store-and-query-ports.md`
- **Referential integrity inside the read model (ADR-042, issue #1074):** a projection foreign key may only assert a relation **one projector owns both sides of**. Where two different projectors write the two tables there is no causal order between them, so a child row legitimately arrives before its parent: the insert answers 23503, the retry budget runs out, and the class-23 classification dead-letters the event — the child row is dropped with a log line as the only evidence (measured: 76 such violations in ONE 40-scene import, all recovered by backoff, i.e. latent loss). So `projection_scene_shoot.{scene_id,shooting_day_id}`, `projection_scene_shooting_day.shooting_day_id` and `projection_continuity_photo.scene_shoot_id` carry **no** FK (migration `20261128000001`, same convention `projection_outfit_piece.piece_id` has always had), and the `ON DELETE CASCADE` they used to provide is spelled out in the parent's `*Deleted` handler (children first) plus `dev_reset`'s wipe. The trade, recorded in the ADR: the database no longer refuses a **genuinely** dangling reference, because no FK can distinguish it from lag — that question is answered by counts after settle (the corpus gate compares `projection_scene_shoot` with the apply's `planned_shoots` counter), never by a constraint. A 23503 on a projection table is now a same-projector bug — except the deliberately deferred `report_ops.report_job.shooting_day_id → projection_shooting_day` (`ON DELETE RESTRICT`): that is a job-queue row the API writes, not a projection row a projector writes. The `ShootingDayDeleted` handler deletes the day's jobs first in the same transaction, so an attached job alone does not produce 23503. The concurrent race (issue #1179) is closed by **row-level locking** on the day row, not by dropping the FK: the projector takes `FOR UPDATE` on `projection_shooting_day` before the job cleanup, and `PgReportArchivalQueue::enqueue_job` takes `FOR KEY SHARE` on the same row inside its enqueue transaction (`ShootingDayNotFound` when the row is gone); both lock statements live in `crates/infra/src/queries/shooting_day_lock.rs` (ADR-044 §4, issue #1138). A job can therefore no longer land between the cleanup and the day delete; a day deleted by hand outside the handler still legitimately answers 23503 (clean the jobs first — do not drop the FK to silence it). → `docs/architecture/adrs/ADR-042-projection-foreign-keys-follow-projector-ownership.md`

## 2. Workspace Structure
- **`crates/core`:** Pure domain logic — Commands, Events, Aggregates, Read-Model DTOs, Port Traits. **No dependencies** on `sqlx`, `axum`, or infrastructure.
- **`crates/infra`:** Infrastructure — EventStore integrations, Projectors, `sqlx` queries.
- **`crates/api`:** Axum web server — HTTP → Core Commands (Write) / Infrastructure Queries (Read).

**Domain map (production hierarchy, ADR: introduce-season-block-episode-hierarchy):**
`Project` (opaque `ProjectId` seam, no aggregate yet; renamed from `Series`/`SeriesId` by issue #591; projection columns and wire fields follow in #599, only persisted event payloads keep the old key) → `Season` → `Block` → `Episode` → `Scene`; `Character` scoped to a Season. The wardrobe is **two** aggregates (OpenSpec change `separate-piece-and-outfit-domain`): `Piece` (a fundus garment — `name`, one optional `category_id`, season repertoire, no character binding) and `Outfit` (a character's composed look — mandatory `character_id`, `0..n` pieces with layering allowed, `variant_of` for copy-on-write forks). Scenes cast `Outfit`s (`SceneOutfitBeat`), never bare pieces. Core modules: `season`, `block`, `episode`, `scene`, `scene_shoot`, `shooting_day`, `character`, `piece`, `outfit`, `costume_category`, `shared`. The `calculation` context was removed — do not reintroduce it; the former `costume` module was split into `piece` + `outfit` — do not reintroduce it.
Aggregate details and invariants (`shooting_day`/`wrapped_at`, `scene_shoot` lifecycle & pair-uniqueness, `costume_category` seeding saga, `photo` bounded context with sagas) → long form: `.github/instructions/domain-model.instructions.md` and `.github/instructions/photo-context.instructions.md`

## 3. Workflow & Best Practices
- **EventStorming Mapping:** **Event** (past tense, e.g. `SceneCreated`) → `enum` in `core`; **Command** (imperative, e.g. `CreateScene`) → `struct` in `core`; **Aggregate** (noun) → state `struct` in `core`.
- **Open-Spec / API First:** API contract is authored **code-first** via `utoipa` derives (ADR-006); the checked-in **`backend/openapi.yaml`** is the review artifact and MUST be kept in sync (`UPDATE_OPENAPI=1 cargo test -p api --test contract openapi_drift`); CI fails on drift. Map exact types using `serde`.
- **ID Generation:** Strictly **UUIDv7** (`uuid::Uuid::now_v7()`) for all entities and events. No UUIDv4.
- **Time types (ADR-040, issue #929):** the workspace time library is **`jiff`** (`chrono` is out of the dependency graph — `RUSTSEC-2026-0543`, unmaintained for every version, no safe upgrade). Use `jiff::Timestamp` for instants, `jiff::civil::Date`/`DateTime` for civil values and `jiff::SignedDuration` for durations; `Utc::now()` is `Timestamp::now()`. Two rules come with it, both because persisted timestamps are load-bearing: (a) **never introduce another time crate or a custom RFC 3339 serializer** — `jiff::Timestamp`'s serde rendering is byte-identical to chrono's, and `projection_audit.event_key` is derived from the *re-serialized* payload, so a "cosmetic" format change duplicates every replayed audit row (regression gate: `pre_migration_timestamps_round_trip_byte_identically` in `crates/integration-tests/tests/event_fixture_contract_tests.rs`); (b) **all `timestamptz`/`date` binding and decoding goes through `infra::db_time`** (`ts`/`ts_opt`/`date`/`date_opt`, `sql_ts`/`sql_ts_opt`/`sql_date`/`sql_date_opt`, `PgRowTimeExt::get_ts`) — `sqlx` has no jiff feature, and the bridge keeps the native column type and microsecond precision. `utoipa` 6 only bridges `Timestamp`/`Date`/`Zoned`; a `jiff::civil::DateTime` field in an API DTO needs `#[schema(value_type = Option<String>, format = DateTime)]` (the `Option` is mandatory — rule `openapi-value-type-nullable`).
- **Security:** Never hardcode secrets. Your code must pass `gitleaks`. Authoritative threat model / authorization architecture: `docs/security/security-architecture.md` — keep it in sync when touching auth/authz code (issue #85).
- **No panics in production code (hard rule):** `unwrap()`/`expect()`/`panic!()`/`unreachable!()`/`todo!()` forbidden in production paths (adapters, sagas, projectors, handlers, `main.rs`). Use `?` with `DomainError`/`anyhow` or `match` with explicit fallback. Clippy `unwrap_used`/`expect_used`/`panic` are `deny`; the escape hatch is `#[expect(<lint>, reason = "...")]` (issue #1004; the `reason` becomes compiler-checked once `clippy::allow_attributes_without_reason` is `deny`, which the test-tree slice of the same change enables — it can only flip when no outer `#[allow]` is left), used only for const-time construction from known-valid literals or test code.
- **No string-interpolated SQL (hard rule):** SQL passed to `sqlx::query*/query_as*/query_scalar*` must be static `&str` literals; dynamic values via `.bind()`; identifiers only from a hardcoded allowlist, never request input. Enforced by job `no-string-interpolation-sql`. Safe patterns: `docs/security/README.md`.
- **Handler-internal auth gates (hard rule):** Handlers gated only by `Requirement::Authenticated` get no middleware membership enforcement — they MUST call the relevant `AuthorizationPolicy` method *inside the handler body* (403 on denial) and carry an `// AUTHZ-GATE:` comment. Reviewers `grep` for `AUTHZ-GATE`.
- **HTTP error surface (ADR-031):** Every HTTP failure is RFC 9457 `application/problem+json` from the single problem builder (`crates/api/src/problems`) over the `problem_codes!` registry (`crates/core/src/error_registry.rs`). New codes only as entries in that macro — never standalone `pub const ProblemCode` (job `problem-code-registry`, non-suppressible). Handlers return `Result<_, ApiError>` and use `?` — no per-handler status mapping. Clients branch on stable `code`, never `detail`. Extension fields per code (S0/S1/S2); S2 data (OIDC `sub`, e-mail) structurally banned; `detail` localized via Fluent (`crates/api/locales/<lang>/errors.ftl`), never `format!` in core. → `docs/errors/`
- **Reliability (issue #165):** Never discard fallible results (`let _ = <call>` → rule `discard-result`); classify transient OpenDAL errors → `ServiceUnavailable` (in-loop retry), permanent → `ValidationError`; ignore only not-found in delete paths; couple ordered config constants via a shared constant + `const _INVARIANT` assert; flush partial batches before `run()` returns `Ok(())`. → Long form: `.github/instructions/architecture-hard-rules.instructions.md`
- **Release mechanics (ADR-020 D9):** Post-release development accumulates under `backend/CHANGELOG.md` `[Unreleased]`; version bumps land per PR (dependency-order lockstep `core → infra → api`), image tags (`api-vX.Y.Z`) are cut on demand by the release owner — no per-fix patch releases before the first deployment target exists.
- **Idiomatic Rust (Google Rust Style Guide + Microsoft Pragmatic Rust Guidelines):** (1) borrow instead of `.clone()` — never clone to silence the borrow checker; (2) accept `&str`/`&[T]`/`&T`/`Option<&T>`, not `&String`/`&Vec<T>`/`&Box<T>`/`&Option<T>`; (3) newtypes and explicit enums over bare primitives and `bool` parameters, standard traits (`From`/`TryFrom`/`Default`/`Display`) over ad-hoc conversions; (4) `#[expect(lint, reason = "...")]` over `#[allow]` (`clippy::allow_attributes` / `allow_attributes_without_reason` turn that into a build error once the test-tree slice of #1004 lands — advisory until then), `spawn_blocking`/`tokio::spawn`/kameo instead of `std::thread::spawn`, no glob imports in production modules, with `clippy::pedantic` on plus a curated allow-list in `Cargo.toml` (fix a finding, or justify an allow-list entry — never a per-site `#[expect]` farm); (5) project overrides win — `jiff` (ADR-040), `DomainError` + `problem_codes!` (ADR-031), UUIDv7. → Long form + `Arc<T>` decision tree + before/after examples: `.github/instructions/idiomatic-rust.instructions.md`
- **Handoff-Prompt / Task-Spec Architecture Review (pre-implementation checklist):** Every handoff prompt or task spec MUST pass this review **before** dispatch to an agent; any "yes" means rewrite first (issues #147/#148):
  - [ ] Write-side queries a read-model projection? (CQRS violation — reject unless at the API edge.)
  - [ ] `unwrap`/`expect`/`panic` in hot paths (adapters, sagas, projectors, handlers)?
  - [ ] Test-only helpers called from production spawn paths?
  - [ ] Audit metadata (`project_id`) coupled to projector presence?
  - [ ] Fallible result discarded with `let _ = <call>`?
  - [ ] Test-only helper (`*_for_test`) without `#[cfg(feature = "test-support")]` gating?
  - [ ] New cross-aggregate invariant (e.g. uniqueness) without API-edge pre-check (409), authoritative backstop, and projector-failure spec? (doctrine, AGENTS.md §1 / issues #404/#37)
  - [ ] New `Arc<T>` in `crates/core`, or outside Poor Man's DI without an explicit shared-resource/concurrency justification comment?
  - [ ] Defensive `.clone()` or owned/boxed container parameters (`&String`, `&Vec<T>`, `Arc<Vec<T>>`) where borrowing or `Box<[T]>` suffices?

## 4. Testing & Guardrails
- **Unit/Integration Tests:** Deterministic tests for domain logic in `core`. **Timing-safe:** never gate on wall-clock timing or sleep-with-jitter budgets — compute the worst case analytically.
- **Mutation Testing:** CI-only — **do NOT run locally** (saturates CPU/memory for hours; local feedback via `cargo llvm-cov` / `cargo tarpaulin`). Config lives in `.cargo/mutants.toml` (a top-level `.mutants.toml` is silently ignored). `cargo mutants --in-diff` for changed code only.
- **Architecture Tests:** `rust_arkitect` + `cargo-deny` (ADR-017). Run `cargo test -p architecture_tests` and `cargo deny check bans` — core must not depend on infra/api.
- **Mechanical Guardrails (CI):** `architecture-checks.yml` + `backend/rules/*.yml` (ast-grep) enforce: CQRS boundary (`cqrs-boundary`), no-string-interpolation-SQL, test-shim leak (`test-shim-leak`), error hygiene (`discard-result`, `test-helper-gate`), problem-code registry (non-suppressible), UUIDv7-only, reqwest TLS/auth security rules (Layer 9, ADR-024: rustls + pinned CAs). Suppression only via `// ast-grep-ignore: <rule-id>` with a justification comment — mechanically checked (`ignore-justification` job step / `task rust:ignore-justification`, issue #1185). `backend/git-hooks/pre-commit` mirrors these on staged files; CI is authoritative. → Job/rule detail: `.github/instructions/ci-hardening.instructions.md`
- **Integration Tests:** Black-box E2E in `crates/integration-tests` (tiers 1–4, testcontainers, PostgreSQL-only since ADR-044). The crate consumes only the `pub` API of `core`/`infra`. Tier 4 drives real commands through the production adapters (`CreateScene`/`UpdateSceneDetails`), verifies persistence in `event_store.es_events`, and asserts projector catch-up; direct event-store appends cover projector idempotency/redelivery. → Tiers, local execution, troubleshooting, gotchas: `.github/instructions/integration-tests.instructions.md`
- **CI hardening (hard rule):** SHA-pin third-party actions (40-char SHA + `# vX` comment); never interpolate `${{ github.event.* }}` into `run:` — pass via `env:`. → Workflow detail: `../.github/instructions/workflow-hardening.instructions.md`

## 5. Code Example: core::es Aggregate

The domain vocabulary lives in `crates/core/src/es.rs` (ADR-044). The
**aggregate is the impl target**; the **command is the trait's type parameter** —
`impl HandleCommand<AssignPiece> for PieceAggregate`. Aggregates are plain
data (no actor framework, no `Arc`).

```rust
pub struct PieceAggregate { id: PieceId, name: String /* ... */ }

impl Aggregate for PieceAggregate {
    type Id = Uuid;
    type Event = PieceEvent;

    fn category() -> &'static str { "piece" }

    // State rebuild. MUST be idempotent: the projector redelivers events.
    fn apply(&mut self, event: &Self::Event, _meta: &EventMetadata) {
        if let PieceEvent::PieceCreated { name, .. } = event { self.name = name.clone(); }
    }
}

// The command carries a name for causation/idempotency bookkeeping.
impl CommandName for RenamePiece {
    fn command_name() -> &'static str { "rename_piece" }
}

impl HandleCommand<RenamePiece> for PieceAggregate {
    type Error = PieceError;

    // `handle` takes `&self` (state is already rebuilt) and returns a Vec:
    // one command may emit several events.
    fn handle(&self, cmd: RenamePiece, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        if cmd.name.trim().is_empty() { return Err(PieceError::BlankName); }
        Ok(vec![PieceEvent::PieceRenamed { id: self.id, name: cmd.name }])
    }

    // Optional state-based idempotency hook (this is how a repeat command
    // becomes a no-op — a rejected command is NOT the idiom here).
    fn is_idempotent(&self, cmd: &RenamePiece, _version: u64) -> bool {
        self.name == cmd.name
    }
}
```


## 6. Reference Register (on-demand instructions)
Detailed documentation lives as glob-scoped rule files (Markdown with YAML frontmatter,
frontmatter aliases `globs`/`paths`/`applyTo`), loaded by `pi-rules` when a file is read that
matches the rule's globs; `read`/`edit`/`write` are the tracked tools. Bodies are capped at
12k chars per rule, 40k per tool result. `/rules` lists only always-on rules — glob rules
appear attached to the file reads they match. **Placement follows pi-rules' per-target project
root:** the first marker (`Cargo.toml`, `.git`, …) walking up from the read file decides which
level's instructions fire: `backend/**` files discover `backend/.github/instructions/`,
repo-level files (workflows, root scripts) discover the root `.github/instructions/`.
Keep the split discipline when moving or adding rules: **normative stays in this file,
descriptive goes to the instruction that scopes it** — backend-relative globs for files under
`backend/.github/instructions/`, repo-relative for the root.

| File | Scope (repo-root-relative globs) | Content |
|---|---|---|
| `backend/.github/instructions/architecture-hard-rules.instructions.md` | `backend/crates/**/*.rs` | Hard-rules long form (CQRS boundary, no panics, SQL, AUTHZ-GATE, ADR-031, reliability) |
| `backend/.github/instructions/idiomatic-rust.instructions.md` | `backend/crates/**/*.rs` | Idiomatic Rust: `Arc<T>` decision tree (Poor Man's DI), ownership/borrowing, type & module hygiene, lint discipline, before/after examples (Google + Microsoft guidelines) |
| `backend/.github/instructions/domain-model.instructions.md` | `backend/crates/{core,infra,api}/src/**` | Domain model: hierarchy, aggregates, invariants, seeding saga |
| `backend/.github/instructions/write-path-cost-model.instructions.md` | `backend/crates/{core,infra,api}/src/**` | What one append costs (`1 + N` fsyncs), batching guidance, no durability relaxation (ADR-016 §6, issue #901) |
| `backend/.github/instructions/photo-context.instructions.md` | `backend/crates/*/src/photo/**`, backend compose/scripts | Photo bounded context, sagas, Garage/S3 env, GC |
| `backend/.github/instructions/ai-import.instructions.md` | `backend/crates/*/src/ai/**`, `backend/config/default_ai_prompts.toml` | AI import: env, concurrency permits, payload storage/GC, restart recovery |
| `backend/.github/instructions/integration-tests.instructions.md` | `backend/crates/integration-tests/**` | Tiers, local execution, troubleshooting, gotchas, CI prerequisites |
| `backend/.github/instructions/local-dev-runtime.instructions.md` | backend compose/scripts/`.env*`/dev-certs | Dev runtime, boot sequence, env vars, OIDC/dev-auth, IdP overlay |
| `backend/.github/instructions/ci-hardening.instructions.md` | `backend/rules{,-tests}/**`, `backend/scripts/**` | Guardrail ast-grep rule + job detail |
| `.github/instructions/workflow-hardening.instructions.md` | `.github/workflows/**`, `.github/dependabot.yml` | SHA-pinning, Dependabot, script-injection hygiene |
| `.github/instructions/local-dev-root.instructions.md` | root `scripts/**`, root `.env*` | Pointer to the local-dev-runtime documentation for root dev assets |
| `backend/.github/instructions/build-performance.instructions.md` | `backend/Cargo.toml`, `backend/.cargo/**`, `backend/scripts/cc-linker.sh`, `backend/crates/api/{Cargo.toml,tests/**}` | Dev/test profiles, linker wrapper, integration-test harness layout, artifact/container cleanup recipe (issue #631) |
| `.github/instructions/flutter-code-discovery.instructions.md` | `frontend-flutter/{lib,test,integration_test,tool}/**/*.dart`, `frontend-flutter/features-spec/**/*.feature` | Graph-first code discovery for the Flutter tree: tool precedence (knowledge graph vs ast-bro vs grep), index freshness (`task dev:check-graph-freshness`, `task dev:reindex-graph`), Dart coverage and its honest limits |

Further references: `docs/security/security-architecture.md` (threat model),
`docs/errors/` (problem codes, ADR-031), `backend/openapi.yaml` (API contract), ADRs.

## 7. Licensing & Headers
- **License:** AGPL-3.0 (see `LICENSE`)
- **SPDX Headers:** Run `task dev:spdx -- [dir]` (or `devtool spdx`) to add headers to `.rs`, `.typ`, `.sh`, `.dart`, `.feature`, `.yaml`/`.yml` and `.md` files. Verify without writing via `task dev:spdx-check` (`--check`; exit 1 + offender list) or list pending work via `task dev:spdx -- --dry-run`; the `spdx-headers` CI job runs `--check` over the whole tree on every PR, and `backend/git-hooks/pre-commit` runs it on staged files only. Regenerated and frozen artifacts are exempt by design (`frontend-flutter/vendor/**`, `frontend-flutter/lib/l10n/generated/**`, `backend/rules-tests/__snapshots__/**`, `openspec/changes/archive/**`, `backend/openapi.yaml`, `*.g.dart` / `*.freezed.dart` / `*.mocks.dart`, any first line matching `GENERATED`) — the skip list lives in `scripts/devtool/spdx.py`, issue #814.)
- **Format:** `// SPDX-License-Identifier: AGPL-3.0` + `// Copyright (C) 2026-2027 Breakdown RS Contributors`
- **Copyright year:** the range runs from the project year to the **current year** (`2026-2027` today; the project started 2026, ADR-001 is dated 2026-06-16). `devtool spdx` rewrites an outdated copyright line in place in every header block it finds (a merged module's second header block, a documentation example, a generator template) and `--check` exits 1 on a stale year, so the 1 January rollover is one `task dev:spdx` run plus a commit — never edit the year by hand and never leave a file on an old year.
- **Co-authors:** Add one `// Co-authored-by: <model> (<provider|tool>)` line per contributor, directly under the Copyright line. Use a **separate line per author** (not a comma-separated list) — this matches the git `Co-authored-by` trailer convention, is greppable (`grep "Co-authored-by: <model>"`), and keeps diff-based attribution stable. Values come from `$PI_MODEL` and `$PI_PROVIDER` (e.g. `// Co-authored-by: glm-5.2 (neuralwatt)`). Append, don't duplicate — if an author line already exists, don't re-add it.

*When in doubt about the domain logic or workflow, ask questions before generating code.*

## 8. Build performance & dev-machine hygiene (issue #631)

Local iteration is dominated by **link time and `target/` footprint**, not test
runtime. The workspace ships a dev/test profile and a linker wrapper so a full
graph links a handful of times, not 30+:

- **Profiles:** dev/test use `debug = "line-tables-only"` +
  `split-debuginfo = "unpacked"` (workspace `Cargo.toml`); release is untouched.
  Do not re-enable full DWARF locally — it made `api` test binaries ~1 GB each
  and pushed a single link to 26–40 min (and can SIGBUS `ld` on btrfs).
- **Linker:** `.cargo/config.toml` wires `scripts/cc-linker.sh`, which prefers
  `mold` → `lld` → the system linker. Install one for the fast path; without
  them the build still works.
- **Test harnesses:** `crates/api/tests/*.rs` are grouped into the explicit
  `[[test]]` harnesses in `crates/api/Cargo.toml` (`autotests = false`). Add a
  case file as a `#[path]` module in the matching harness — never as a new
  top-level test target.
- **Artifact/container hygiene:** after heavy local runs,
  `task dev:reclaim-disk -- --apply` (report; sweeps artifacts older than
  30 days with `cargo sweep`), or `cargo clean` for the full reset, plus
  `docker container prune` and `docker volume prune`. On btrfs the metadata
  chunk can exhaust long before data space; a periodic
  `btrfs balance start -musage=50` (root) reclaims it.

Full rationale and the cleanup runbook:
`.github/instructions/build-performance.instructions.md`.
