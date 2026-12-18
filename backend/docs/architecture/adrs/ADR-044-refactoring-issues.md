<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: gemini-4-neon (google) -->

# ADR-044 Refactoring Issues — Implementation Plan (ASD-STE100)

This document defines **12 small, reviewable issues** (tracked under parent issue **#1149**) that implement [ADR-044](ADR-044-postgresql-event-store-and-query-ports.md). Every issue is written in **ASD-STE100 (Simplified Technical English)** so a fast coding model (for example `deepseek-v1-flash` or `deepseek-v4.1-flash`) can complete one focused pull request without architectural drift.

## Global Rules for Every Issue

Follow these rules in every pull request:

1. **Read `backend/AGENTS.md` before you write code.**
2. **Do not use `unwrap()`, `expect()`, `panic!()`, `todo!()`, or `unreachable!()` in production code.** Use `?` with `DomainError` or `anyhow`.
3. **Do not put `Arc`, `Rc`, or `RefCell` in `crates/core`.** Use `Arc::clone(&x)` in `infra` and `api`.
4. **Do not change persisted wire keys.** Keep `series_id` on `SeasonCreated`, `BlockCreated`, `EpisodeCreated`, and `EventMetadata`. Keep `jiff::Timestamp` serialization unchanged.
5. **Use UUIDv7 (`Uuid::now_v7()`) for all new IDs.** Never use UUIDv4.
6. **Use static SQL strings with `.bind()` parameters.** Never interpolate variables into SQL strings.
7. **Do not write time-dependent concurrency tests.** Never rely on bare `tokio::join!` or `yield_now()` loops to prove lock or conflict behavior. Always interleave two transactions or observe `pg_stat_activity`.
8. **Run verification before you open a pull request:**
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test -p breakdown_core -p architecture_tests`
   - `task dev:spdx-check` (from monorepo root)

## Issue Dependency Order

```text
Wave 1 (Parallel Change — Concurrency Tests & Query Ports; store-neutral)
  Issue 01 (#1137): Fix 4 time-dependent concurrency tests + add missing Postgres lock tests
  Issue 02 (#1138): Remove direct `projection_*` SQL reads outside `queries/` + add `ast-grep` rule
  Issue 03 (#1139): Move infra ports to `core`, split wide read traits, add `REPEATABLE READ` snapshots (depends on #1138)

Wave 2 (Parallel Change — Decouple `crates/core` from `kameo_es`)
  Issue 04 (#1140): Add framework-free `crates/core/src/es.rs` traits + `kameo_es` bridge in `infra`
  Issue 05 (#1141): Migrate 7 aggregates (Batch 1) from `kameo_es` to `core::es` (depends on #1140)
  Issue 06 (#1142): Migrate 8 aggregates (Batch 2) + remove `kameo`/`kameo_es` from `crates/core` (depends on #1141)

Wave 3 (Expand — PostgreSQL Event Store & Projector Engine)
  Issue 07 (#1143): Add SQLx migration for `event_store` schema + `read_models` views (depends on #1138)
  Issue 08 (#1144): Implement `PgEventStore`, atomic uniqueness claims, same-DB `WrapFinalityGate` + deterministic tests (depends on #1142, #1143)
  Issue 09 (#1145): Implement `PgProjectorRunner` (`global_position`, `LISTEN/NOTIFY`, DLQ, watermarks) (depends on #1143, #1144)

Wave 4 (Migrate & Blue-Green Cutover)
  Issue 10 (#1146): Add `EVENT_STORE_BACKEND` switch + SierraDB-to-PostgreSQL backfill/verifier CLI + Blue-Green runbook (depends on #1144, #1145)
  Issue 11 (#1147): Switch `composition.rs` and Tier-4 integration tests to `PgEventStore` (depends on #1146)

Wave 5 (Contract — Remove Legacy Stack)
  Issue 12 (#1148): Remove SierraDB, `.patches/kameo_es`, RESP3/stunnel, and reservation reaper after soak (depends on #1147)
```

---

## Wave 1: Parallel Change — Hardening and Query Encapsulation

### Issue 01: Replace Time-Dependent Concurrency Tests and Cover Missing PostgreSQL Locks

- **Pattern:** Parallel Change (Test Hardening)
- **Depends on:** None
- **Target PR size:** Medium (tests only, zero production behavior changes)

#### Goal
Replace the four time-dependent concurrency tests found in the 2026-12-17 audit with deterministic tests. Add deterministic two-transaction PostgreSQL conflict tests for `PgAiConcurrencyLimiter`, `PgAiImportQueue`, and `PgReportArchivalQueue`.

#### Files to Read First
- `backend/crates/integration-tests/tests/ai_concurrency_permit_cancellation.rs` (lines 80–150 and 300–400 — reference pattern using `pg_stat_activity`)
- `backend/crates/integration-tests/tests/command_adapter_tests.rs` (lines 1120–1170)
- `backend/crates/integration-tests/tests/reservation_streams_tests.rs` (lines 195–265 and 715–770)
- `backend/crates/integration-tests/tests/ai_queue_mutation_hardening.rs` (lines 660–685)
- `backend/crates/infra/src/ai/pg_concurrency.rs` (lines 220–345)
- `backend/crates/infra/src/reporting/jobs.rs` (lines 150–330)

#### Files to Modify or Create
- Modify: `backend/crates/integration-tests/tests/command_adapter_tests.rs`
- Modify: `backend/crates/integration-tests/tests/reservation_streams_tests.rs`
- Modify: `backend/crates/integration-tests/tests/ai_concurrency_permit_cancellation.rs`
- Modify: `backend/crates/integration-tests/tests/ai_concurrency_mutation_hardening.rs`
- Modify: `backend/crates/integration-tests/tests/ai_queue_mutation_hardening.rs`
- Create: `backend/crates/integration-tests/tests/reporting_jobs_concurrency.rs`

#### Out of Scope (Hard Guardrails)
- Do not change production SQL logic or public trait signatures.
- Do not add test-only branches to production code without `#[cfg(feature = "test-support")]`.
- Do not use `tokio::time::sleep` to force race timing.

#### Steps
1. In `command_adapter_tests.rs` (`wrap_finality_gate_serializes_per_day`), remove the `for _ in 0..200 { yield_now() }` loop. Poll `pg_stat_activity` until one backend waits with `wait_event_type = 'Lock'` on `pg_advisory_xact_lock`. Assert `acquired_rx.try_recv().is_err()`. Drop `first` and assert `acquired_rx.recv().await.is_some()`.
2. In `reservation_streams_tests.rs`, keep the existing smoke tests or convert `concurrent_creates_same_episode_number_exactly_one_wins` and `concurrent_creates_same_season_number_exactly_one_wins` to deterministic conflict tests: pre-seed a `ReservationReserved` event for `id_a`, then call `create` for `id_b`, and assert `409` plus `0` events on `id_b`'s aggregate stream. Add the same deterministic conflict test for `BlockCommandsImpl::create` and `SceneShootCommandsImpl::plan`.
3. In `ai_concurrency_permit_cancellation.rs`, replace the `40`-iteration `yield_now()` loop in `cancelling_an_acquisition_leaves_no_orphan_permit` with a deterministic lock-wait cancellation test: acquire the limiter's PostgreSQL advisory lock on connection A, start `try_acquire` on task B, wait until `pg_stat_activity` shows task B blocked on the lock, abort task B, release connection A, and assert `in_flight() == 0`.
4. In `ai_concurrency_mutation_hardening.rs`, add a deterministic two-transaction Write Skew test for `PgAiConcurrencyLimiter::try_acquire_as` with `global_limit = 1`: hold the advisory lock on connection A while inserting 1 permit without commit, start `try_acquire_as` on task B, verify `pg_stat_activity` lock wait, commit A, and assert B returns `Ok(None)` with `COUNT(*) == 1`.
5. In `ai_queue_mutation_hardening.rs`, add a deterministic `FOR UPDATE SKIP LOCKED` test: open `tx_a`, lock the pending job row with `SELECT id FROM ai_import.ai_import_job WHERE id = $1 FOR UPDATE`, call `queue.claim_next("worker-2")` while `tx_a` stays open, and assert `Ok(None)`. Roll back `tx_a`, call `queue.claim_next("worker-2")`, and assert it claims the job.
6. Create `reporting_jobs_concurrency.rs` with two deterministic PostgreSQL tests for `PgReportArchivalQueue`: (a) duplicate `enqueue` with the same `dedup_key` returns the existing job ID; (b) `claim_next` skips a row locked with `SELECT ... FOR UPDATE` in an open transaction.

#### Acceptance Criteria
- `cargo test -p integration-tests --test reporting_jobs_concurrency` passes.
- `cargo test -p integration-tests --test ai_queue_mutation_hardening --test ai_concurrency_mutation_hardening --test ai_concurrency_permit_cancellation` passes.
- `cargo test -p integration-tests --test command_adapter_tests wrap_finality_gate_serializes_per_day` passes.
- `cargo test -p integration-tests --test reservation_streams_tests` passes.
- Zero `yield_now()` loops remain as synchronization in concurrency tests.

---

### Issue 02: Encapsulate Direct `projection_*` Reads Behind Core Query Ports and Add `ast-grep` Rule

- **Pattern:** Parallel Change (Query Port Encapsulation — Materialize Layering Principle)
- **Depends on:** None
- **Target PR size:** Medium

#### Goal
Remove all direct `SELECT` and `JOIN` queries against `projection_*` tables outside `crates/infra/src/queries/`. Route every internal consumer through typed Query Ports in `crates/core`. Enforce this boundary mechanically with an `ast-grep` rule.

#### Files to Read First
- `backend/crates/infra/src/ai/queue.rs` (lines 215–265)
- `backend/crates/infra/src/reporting/triggers.rs` (lines 145–195)
- `backend/crates/infra/src/reservations/reaper.rs` (lines 160–210)
- `backend/crates/infra/src/photo/repository.rs` (lines 90–145)
- `backend/crates/infra/src/projectors/piece.rs` (lines 335–370)
- `backend/crates/api/src/health.rs` (lines 205–245)
- `backend/rules/cqrs-boundary.yml` (existing rule format)

#### Files to Modify or Create
- Modify: `backend/crates/core/src/ai/ports.rs` (add `AppliedEpisodeSummaryQuery` trait)
- Modify: `backend/crates/core/src/shooting_day/ports.rs` (add `ArchivalCandidateQueries` trait)
- Modify: `backend/crates/core/src/photo/ports.rs` (add `PhotoReferenceCountQuery` trait)
- Create: `backend/crates/infra/src/queries/internal_queries.rs` (implement the new Query Ports)
- Modify: `backend/crates/infra/src/queries/mod.rs` (export new adapters)
- Modify: `backend/crates/infra/src/ai/queue.rs` (call injected `AppliedEpisodeSummaryQuery`)
- Modify: `backend/crates/infra/src/reporting/triggers.rs` (call injected `ArchivalCandidateQueries`)
- Modify: `backend/crates/infra/src/photo/repository.rs` (call injected `PhotoReferenceCountQuery`)
- Modify: `backend/crates/infra/src/projectors/piece.rs` (remove cross-projector `SELECT name FROM projection_costume_category`; resolve category name at query time in `PieceRepositoryImpl` instead)
- Modify: `backend/crates/api/src/health.rs` and `backend/crates/infra/src/queries/mod.rs` (move raw `SELECT 1` probe into `infra::PgDatabaseHealthCheck`)
- Create: `backend/rules/projection-read-boundary.yml` and snapshot test under `backend/rules-tests/`
- Modify: `.github/workflows/architecture-checks.yml` (wire the new rule if rules are listed explicitly)

#### Out of Scope (Hard Guardrails)
- Do not change OpenAPI DTO shapes (`backend/openapi.yaml` must have zero diff).
- Do not modify `crates/infra/src/dev_reset/` or `crates/infra/migrations/`.
- Do not touch `crates/infra/src/reservations/reaper.rs` event-store logic; only move its `SELECT ... FROM projection_number_reservation` behind a `ReservationCandidateQuery` adapter in `crates/infra/src/queries/`.

#### Steps
1. Define focused, read-only Query Port traits in `crates/core`:
   - `AppliedEpisodeSummaryQuery::summarize_for_jobs(&self, job_ids: &[AiImportJobId]) -> Result<HashMap<AiImportJobId, Vec<AppliedEpisode>>, DomainError>`
   - `ArchivalCandidateQueries::list_unarchived_wrapped_days(&self, template_version: &str, limit: i64) -> Result<Vec<ShootingDayId>, DomainError>`
   - `PhotoReferenceCountQuery::count_references(&self, photo_id: PhotoId) -> Result<i64, DomainError>`
2. Implement these traits in `crates/infra/src/queries/internal_queries.rs` using `sqlx::PgPool`.
3. Inject each port as `Arc<dyn ...>` (or generic parameter) into `PgAiImportQueue`, `reporting::triggers`, and `PhotoRepositoryImpl` in `crates/api/src/composition.rs`.
4. Remove `SELECT name FROM projection_costume_category` from `crates/infra/src/projectors/piece.rs:347`. Update `crates/infra/src/queries/piece.rs` to `LEFT JOIN projection_costume_category` when building `PieceView`.
5. Move the `SELECT 1` database check from `crates/api/src/health.rs` into `crates/infra`. Keep `crates/api/src/health.rs` free of `sqlx::query*`.
6. Create `backend/rules/projection-read-boundary.yml` to block `FROM projection_` and `JOIN projection_` SQL literals outside `crates/infra/src/queries/`, `crates/infra/src/projectors/` (deletes only), `crates/infra/src/dev_reset/`, and `crates/infra/migrations/`.

#### Acceptance Criteria
- `rg "FROM\s+projection_|JOIN\s+projection_" backend/crates/ --glob "!*queries*" --glob "!*dev_reset*" --glob "!*migrations*" --glob "!*test*"` returns only projector `DELETE` statements.
- `rg "sqlx::query" backend/crates/api/src/` returns zero read/health queries outside `composition.rs` migration/REVOKE setup.
- `cargo test -p api --test contract openapi_drift` passes with zero OpenAPI drift.
- `cargo test -p integration-tests --test query_repository_tests --test photo_nm_deletion` passes.
- `ast-grep` rule test passes in CI config.

---

### Issue 03: Move Domain Ports to `crates/core`, Split Wide Read Traits, and Add `REPEATABLE READ` Snapshots

- **Pattern:** Parallel Change (Query Port Splitting + Read Skew Protection)
- **Depends on:** Issue 02
- **Target PR size:** Medium

#### Goal
Move storage and report-loading traits that belong to the domain boundary from `crates/infra` into `crates/core`. Wrap multi-query read-model methods in `REPEATABLE READ READ ONLY` transactions to eliminate Read Skew.

#### Files to Read First
- `backend/crates/infra/src/ai/preview_store.rs`
- `backend/crates/infra/src/reporting/backup.rs`
- `backend/crates/infra/src/queries/reports.rs`
- `backend/crates/infra/src/queries/piece.rs`
- `backend/crates/infra/src/queries/outfit.rs`
- `backend/crates/api/src/state.rs`

#### Files to Modify or Create
- Modify: `backend/crates/core/src/ai/ports.rs` (add `AiPreviewStore`, `AiDocumentStore`, `AiDocumentSource`, `AiUsageSpool`)
- Modify: `backend/crates/core/src/reporting/mod.rs` (add `ReportDataLoader`)
- Modify: `backend/crates/infra/src/ai/preview_store.rs` (re-export from `breakdown_core::ai` with `#[deprecated]` notice during transition, implement core traits)
- Modify: `backend/crates/infra/src/reporting/backup.rs` (implement `breakdown_core::reporting::ReportDataLoader`)
- Create: `backend/crates/infra/src/queries/snapshot.rs` (small helper `begin_read_snapshot(pool: &PgPool) -> Result<Transaction<'_, Postgres>, DomainError>` that executes `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY`)
- Modify: `backend/crates/infra/src/queries/reports.rs`, `piece.rs`, `outfit.rs`, `scene.rs` (execute multi-query view builders inside `begin_read_snapshot`)
- Create: `backend/crates/integration-tests/tests/read_skew_snapshot_tests.rs`

#### Out of Scope (Hard Guardrails)
- Do not add `sqlx` or `opendal` types to trait signatures moved into `crates/core`.
- Do not break `AppState<P: Ports>` tests in `crates/api/tests/`.

#### Steps
1. Move `AiPreviewStore`, `AiDocumentStore`, `AiDocumentSource`, `AiUsageSpool`, and `ReportDataLoader` trait definitions into `crates/core` using only core types (`DomainError`, `Vec<u8>`, `Uuid`, `jiff::Timestamp`, core DTOs).
2. Keep `pub use breakdown_core::...` re-exports in `crates/infra` marked `#[deprecated(note = "import from breakdown_core")]` (Parallel Change). Update `crates/api/src/state.rs` to import from `breakdown_core`.
3. Create `crates/infra/src/queries/snapshot.rs` with `pub(crate) async fn begin_read_snapshot(pool: &PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, DomainError>`. Run `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY` as the first statement of the transaction.
4. Update `SceneShootReportRepositoryImpl` (Dispo, Shoot Day, Soll-Ist, Season Soll-Ist, Episode Soll-Ist) and `PieceRepositoryImpl::find_by_id` to run all their `SELECT` statements on one snapshot transaction `&mut *tx`.
5. Add a deterministic Read Skew test in `read_skew_snapshot_tests.rs`: start a `REPEATABLE READ` snapshot read transaction, read table A, commit an update to table B on a second connection, read table B inside the snapshot transaction, and assert the snapshot sees the pre-commit state of table B.

#### Acceptance Criteria
- `cargo test -p breakdown_core -p architecture_tests` passes.
- `cargo test -p integration-tests --test read_skew_snapshot_tests` passes.
- `cargo test -p integration-tests --test query_repository_tests --test scene_shoot_repository_tests` passes.
- `cargo clippy --workspace --all-targets -- -D warnings` passes.

---

## Wave 2: Parallel Change — Decouple `crates/core` from `kameo_es`

### Issue 04: Add Framework-Free Event Sourcing Traits in `crates/core/src/es.rs` and `kameo_es` Bridge

- **Pattern:** Parallel Change (Core Port Introduction)
- **Depends on:** None (can run in parallel with Wave 1)
- **Target PR size:** Small

#### Goal
Define a minimal, owned Event Sourcing port module in `crates/core/src/es.rs` with zero external framework dependencies. Add a thin adapter bridge in `crates/infra` so existing `kameo_es` command adapters keep working while aggregates migrate one batch at a time.

#### Files to Read First
- `backend/.patches/kameo_es/core/src/lib.rs` (exact `Entity`, `Apply`, `Command`, `CommandName`, `EventType`, `Context` signatures)
- `backend/crates/core/src/shared.rs` (`EventMetadata`, `AggregateVersion`)
- `backend/crates/core/src/season/aggregate.rs` (representative aggregate)

#### Files to Modify or Create
- Create: `backend/crates/core/src/es.rs`
- Modify: `backend/crates/core/src/lib.rs` (`pub mod es;`)
- Create: `backend/crates/infra/src/event_store/kameo_bridge.rs` (blanket or macro bridge from `core::es` traits to `kameo_es` traits during Wave 2)
- Modify: `backend/crates/infra/src/event_store/mod.rs`

#### Out of Scope (Hard Guardrails)
- Do not migrate any aggregate yet in this issue.
- Do not put `Arc`, `kameo`, `kameo_es`, or `sqlx` in `crates/core/src/es.rs`.
- Do not alter `EventMetadata` serde field names (`series_id` wire key must stay unchanged).

#### Steps
1. Create `crates/core/src/es.rs` with these minimal traits and types:
   - `pub trait DomainEvent: Serialize + DeserializeOwned + Send + Sync + 'static { fn event_type(&self) -> &'static str; }`
   - `pub trait CommandName { fn command_name() -> &'static str; }`
   - `pub trait Aggregate: Default + Send + Sync + 'static { type Id; type Event: DomainEvent; fn category() -> &'static str; fn apply(&mut self, event: &Self::Event, meta: &EventMetadata); }`
   - `pub trait HandleCommand<C: CommandName>: Aggregate { type Error; fn handle(&self, cmd: C, version: u64) -> Result<Vec<Self::Event>, Self::Error>; fn is_idempotent(&self, _cmd: &C, _version: u64) -> bool { false } }`
   - `pub enum ExpectedVersion { Any, Empty, Exact(u64) }`
   - `pub struct StoredEvent { pub global_position: i64, pub event_id: Uuid, pub stream_id: String, pub stream_version: u64, pub category: String, pub event_type: String, pub payload: Vec<u8>, pub metadata: EventMetadata, pub recorded_at: jiff::Timestamp }`
   - `pub struct AppendResult { pub new_version: u64, pub last_global_position: i64 }`
   - `#[async_trait] pub trait EventStore: Send + Sync { ... }` (methods: `read_stream`, `append_to_stream`, `stream_version`).
   - `pub struct GivenAggregate<A>` test helper in `crates/core/src/es.rs` (replaces `kameo_es::test_utils::GivenEntity`).
2. Add unit tests for `GivenAggregate` and `ExpectedVersion` in `crates/core/src/es.rs`.
3. Create `crates/infra/src/event_store/kameo_bridge.rs` providing a small wrapper struct `KameoEntityBridge<A>` that implements `kameo_es::{Entity, Apply, Command}` for any `A: core::es::Aggregate`.

#### Acceptance Criteria
- `cargo test -p breakdown_core` passes.
- `crates/core/src/es.rs` contains zero imports from `kameo`, `kameo_es`, `sqlx`, or `std::sync::Arc`.
- `cargo clippy --workspace --all-targets -- -D warnings` passes.

---

### Issue 05: Migrate Aggregates Batch 1 (Hierarchy, Authz, Settings, AI) to `core::es`

- **Pattern:** Parallel Change (Incremental Migration)
- **Depends on:** Issue 04
- **Target PR size:** Medium

#### Goal
Migrate 7 aggregates (`season`, `block`, `episode`, `membership`, `project_membership`, `settings`, `ai`) from `kameo_es` traits to `core::es` traits while keeping all wire formats and existing SierraDB tests green through `KameoEntityBridge`.

#### Files to Read First
- `backend/crates/core/src/es.rs`
- `backend/crates/infra/src/event_store/kameo_bridge.rs`
- `backend/crates/integration-tests/tests/event_fixture_contract_tests.rs`
- `backend/crates/integration-tests/tests/project_id_rename_replay.rs`

#### Files to Modify
- `backend/crates/core/src/{season,block,episode,membership,project_membership,settings,ai}/{aggregate.rs,commands.rs,events.rs}` and their `*_tests.rs`
- `backend/crates/infra/src/event_store/command_adapters.rs` (switch those 7 adapters to `KameoEntityBridge<...>`)

#### Out of Scope (Hard Guardrails)
- Do not migrate the remaining 8 aggregates (they belong to Issue 06).
- Do not change any serde attribute (`#[serde(rename = "series_id")]`, enum tagging, or field types).
- Do not change any error variant or problem code.

#### Steps
1. For each of the 7 modules, replace `use kameo_es::{Apply, Command, Context, Entity, Metadata}` with `use crate::es::{Aggregate, CommandName, DomainEvent, HandleCommand}`.
2. Replace `kameo_es::test_utils::GivenEntity` in unit tests with `crate::es::GivenAggregate`.
3. Update the corresponding 7 command adapter impls in `crates/infra/src/event_store/command_adapters.rs` to dispatch through `KameoEntityBridge`.
4. Verify event serialization byte-identity with the fixture replay tests.

#### Acceptance Criteria
- `rg "kameo_es|kameo::" backend/crates/core/src/{season,block,episode,membership,project_membership,settings,ai}/` returns 0 matches.
- `cargo test -p breakdown_core` passes.
- `cargo test -p integration-tests --test event_fixture_contract_tests --test project_id_rename_replay` passes.
- `cargo test -p api` passes.

---

### Issue 06: Migrate Aggregates Batch 2 (Production & Wardrobe) and Remove `kameo_es` from `crates/core`

- **Pattern:** Parallel Change (Completion in `core`)
- **Depends on:** Issue 05
- **Target PR size:** Medium

#### Goal
Migrate the remaining 8 aggregates (`scene`, `shooting_day`, `scene_shoot`, `character`, `costume_category`, `piece`, `outfit`, `photo`) to `core::es`. Remove `kameo` and `kameo_es` from `crates/core/Cargo.toml` and lock this rule in `crates/architecture`.

#### Files to Read First
- `backend/crates/core/Cargo.toml`
- `backend/crates/architecture/` (existing `rust_arkitect` rules)
- `backend/deny.toml`

#### Files to Modify
- `backend/crates/core/src/{scene,shooting_day,scene_shoot,character,costume_category,piece,outfit,photo}/{aggregate.rs,commands.rs,events.rs}` and their tests
- `backend/crates/infra/src/event_store/command_adapters.rs`
- `backend/crates/core/Cargo.toml` (remove `kameo` and `kameo_es`)
- `backend/crates/architecture/src/lib.rs` (or test file — assert `breakdown_core` does not depend on `kameo` or `kameo_es`)

#### Out of Scope (Hard Guardrails)
- Do not remove `kameo_es` from `crates/infra` yet (SierraDB stays active until Wave 5).
- Do not change event serialization or OpenAPI contracts.

#### Steps
1. Migrate all 8 remaining aggregates and their tests to `crate::es`.
2. Update their command adapters in `crates/infra/src/event_store/command_adapters.rs` to use `KameoEntityBridge`.
3. Remove `kameo.workspace = true` and `kameo_es.workspace = true` from `backend/crates/core/Cargo.toml`.
4. Add an architecture test in `crates/architecture` that fails if `crates/core/Cargo.toml` re-adds `kameo`, `kameo_es`, `sierradb-client`, or `redis`.

#### Acceptance Criteria
- `rg "kameo" backend/crates/core/` returns 0 matches.
- `cargo test -p breakdown_core -p architecture_tests` passes.
- `cargo test -p integration-tests --test command_adapter_tests --test event_fixture_contract_tests` passes.
- `cargo clippy --workspace --all-targets -- -D warnings` passes.

---

## Wave 3: Expand — PostgreSQL-Native Event Store and Projector Engine

### Issue 07: Expand Database Schema with `event_store` Tables and `read_models` Views

- **Pattern:** Expand (Expand-Migrate-Contract)
- **Depends on:** Issue 02
- **Target PR size:** Small

#### Goal
Add a forward-only SQLx migration that creates the `event_store` schema (`es_streams`, `es_events`, `es_checkpoints`, `es_uniqueness_claims`) and initial `read_models` SQL views without changing any existing `projection_*` tables.

#### Files to Read First
- `backend/crates/infra/migrations/` (latest migration naming convention)
- `backend/crates/api/src/composition.rs` (lines 510–545 — `REVOKE UPDATE, DELETE ON projection_audit`)
- `backend/crates/infra/bootstrap/02_grant_app_permissions.sql`

#### Files to Modify or Create
- Create: `backend/crates/infra/migrations/<timestamp>_postgresql_event_store.up.sql`
- Create: `backend/crates/infra/migrations/<timestamp>_postgresql_event_store.down.sql`
- Modify: `backend/crates/api/src/composition.rs` (add `REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app`)
- Modify: `backend/crates/infra/bootstrap/02_grant_app_permissions.sql` (grant `SELECT, INSERT` on `event_store.es_events`, `SELECT, INSERT, UPDATE` on `es_streams`, `es_checkpoints`, `es_uniqueness_claims`, and `USAGE, SELECT` on sequence)
- Create: `backend/crates/integration-tests/tests/event_store_schema_tests.rs`

#### Out of Scope (Hard Guardrails)
- Do not drop or alter `sierradb_event_checkpoints` or `projection_number_reservation`.
- Do not modify existing `projection_*` tables.

#### Steps
1. Create schema `event_store` with four tables:
   - `event_store.es_streams (stream_id TEXT PRIMARY KEY, category TEXT NOT NULL, current_version BIGINT NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now(), updated_at TIMESTAMPTZ NOT NULL DEFAULT now())`
   - `event_store.es_events (global_position BIGSERIAL PRIMARY KEY, event_id UUID NOT NULL UNIQUE, stream_id TEXT NOT NULL REFERENCES event_store.es_streams(stream_id), stream_version BIGINT NOT NULL, category TEXT NOT NULL, event_type TEXT NOT NULL, payload BYTEA NOT NULL, metadata JSONB NOT NULL, recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(), UNIQUE (stream_id, stream_version))`
   - Index `idx_es_events_category_pos ON event_store.es_events (category, global_position)` and `idx_es_events_stream_ver ON event_store.es_events (stream_id, stream_version)`
   - `event_store.es_checkpoints (projector_name TEXT PRIMARY KEY, last_global_position BIGINT NOT NULL DEFAULT 0, updated_at TIMESTAMPTZ NOT NULL DEFAULT now())`
   - `event_store.es_uniqueness_claims (claim_key TEXT PRIMARY KEY, claim_kind TEXT NOT NULL, aggregate_id UUID NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now())`
2. Create schema `read_models` with a first named SQL view `read_models.v_unarchived_wrapped_shooting_days` (used by archival triggers — Materialize-inspired derived view layer).
3. Add `REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app` in `composition.rs` and permissions in `02_grant_app_permissions.sql`.
4. Add `event_store_schema_tests.rs` verifying that migrations apply cleanly, duplicate `(stream_id, stream_version)` raises SQLSTATE `23505`, duplicate `event_id` raises `23505`, and `breakdown_app` cannot `UPDATE` or `DELETE` rows in `event_store.es_events`.

#### Acceptance Criteria
- `cargo test -p integration-tests --test event_store_schema_tests --test role_separation_tests` passes.
- Existing migrations and all existing tests stay green.

---

### Issue 08: Implement `PgEventStore`, Atomic Uniqueness Claims, and Same-DB `WrapFinalityGate`

- **Pattern:** Expand (Write-Side Implementation + Deterministic Concurrency Suite)
- **Depends on:** Issue 06, Issue 07
- **Target PR size:** Large (core engine; split benchmark into a separate commit inside PR or follow-up if needed)

#### Goal
Implement `core::es::EventStore` on PostgreSQL (`PgEventStore`). Enforce single-aggregate Lost Update protection, cross-aggregate uniqueness claims (ADR-036), and `WrapFinalityGate` Write Skew protection inside **one PostgreSQL transaction**. Prove every guarantee with deterministic two-transaction tests.

#### Files to Read First
- `backend/crates/core/src/es.rs`
- `backend/crates/infra/src/event_store/wrap_finality.rs`
- `backend/crates/infra/src/reservations/event.rs` (exact claim key builders — do not change key format!)
- `backend/crates/infra/src/db_time.rs` (`jiff` ↔ SQLx bridge)
- `backend/scripts/bench-sierradb-append.py` (baseline benchmark format)

#### Files to Modify or Create
- Create: `backend/crates/infra/src/pg_event_store/mod.rs`
- Create: `backend/crates/infra/src/pg_event_store/store.rs` (`PgEventStore` impl)
- Create: `backend/crates/infra/src/pg_event_store/executor.rs` (generic `PgAggregateExecutor` with optional `UniquenessClaim` and optional `TxLock` callback)
- Modify: `backend/crates/infra/src/lib.rs` (export `pub mod pg_event_store;`)
- Create: `backend/crates/integration-tests/tests/pg_event_store_concurrency.rs`

#### Out of Scope (Hard Guardrails)
- Do not switch `composition.rs` default backend yet (that is Issue 10/11).
- Do not call external HTTP/S3/Vault services inside any `PgEventStore` transaction.
- Do not use `chrono` or custom RFC 3339 serializers; use `infra::db_time` and `jiff::Timestamp`.

#### Steps
1. Implement `PgEventStore::append_to_stream` in one PostgreSQL transaction:
   - Upsert or lock the stream row in `event_store.es_streams` (`SELECT current_version FROM event_store.es_streams WHERE stream_id = $1 FOR UPDATE`, or `INSERT ... ON CONFLICT DO NOTHING` for `ExpectedVersion::Empty`).
   - Validate `ExpectedVersion` (`Empty`, `Exact(v)`, `Any`). Return `DomainError::VersionConflict` on mismatch.
   - Insert all new events in batch into `event_store.es_events` with sequential `stream_version` (`0`-based to match existing convention) and `Uuid::now_v7()` event IDs.
   - Update `event_store.es_streams.current_version`.
   - Call `SELECT pg_notify('es_events', $1)` with the category and max `global_position`.
   - Commit and return `AppendResult { new_version, last_global_position }`.
2. Add transactional `append_with_uniqueness_claim`: inside the **same** transaction before event insert, run `INSERT INTO event_store.es_uniqueness_claims (claim_key, claim_kind, aggregate_id) VALUES ($1, $2, $3)`. Map SQLSTATE `23505` on `es_uniqueness_claims_pkey` to the invariant's registered `DomainError::Conflict` problem code (ADR-031). Allow idempotent holder retry when the existing row matches `aggregate_id`.
3. Add transactional `append_with_day_wrap_guard`: inside the **same** transaction, execute `SET LOCAL lock_timeout = '5s'`, `SELECT pg_advisory_xact_lock($1)` on `lock_key(day_id)`, read the shooting day stream from `event_store.es_events` to verify `wrapped_at.is_none()`, and append the `SceneShoot` event. On `WrapShootingDay`, acquire the same `pg_advisory_xact_lock` inside the `ShootingDay` append transaction.
4. Implement `PgEventStore::read_stream` returning events ordered by `stream_version ASC`.
5. Write **four mandatory deterministic concurrency tests** in `pg_event_store_concurrency.rs`:
   - **Lost Update:** A and B both read stream at version `1`. A appends with `ExpectedVersion::Exact(1)` and commits. B attempts `ExpectedVersion::Exact(1)` → `DomainError::VersionConflict`, stream stays at version `2`.
   - **Duplicate (all 4 ADR-036 keys):** `tx_a` inserts claim key without commit; task B calls `append_with_uniqueness_claim` for the same key; wait until `pg_stat_activity` shows task B waiting on `Lock`; commit `tx_a`; assert B returns the registered `409` problem code and appends `0` events.
   - **Write Skew (`WrapShootingDay` vs. `StartSceneShoot`):** Hold `pg_advisory_xact_lock(lock_key(day_id))` in `tx_a` while appending `ShootingDayWrapped` without commit; start `StartSceneShoot` on task B; verify `pg_stat_activity` shows task B blocked on `advisory` lock; commit `tx_a`; assert B returns `DomainError::ShootingDayWrapped` and appends `0` events.
   - **Batch append latency check:** Verify 20-event append commits cleanly in one transaction and records 20 consecutive versions.

#### Acceptance Criteria
- `cargo test -p integration-tests --test pg_event_store_concurrency` passes 100 % deterministically.
- `cargo clippy --workspace --all-targets -- -D warnings` passes with zero `unwrap`/`expect` in `crates/infra/src/pg_event_store/`.

---

### Issue 09: Implement `PgProjectorRunner` (`global_position`, `LISTEN/NOTIFY`, DLQ, Watermarks)

- **Pattern:** Expand (Read-Side Projector Pipeline)
- **Depends on:** Issue 07, Issue 08
- **Target PR size:** Medium

#### Goal
Build a supervised PostgreSQL projector runner that reads from `event_store.es_events` in strict `global_position` order, wakes on `pg_notify('es_events')` with polling fallback, and preserves `#37` dead-lettering, `#404` savepoint-skip, and `ProjectorHealthRepository`.

#### Files to Read First
- `backend/crates/infra/src/projectors/mod.rs`
- `backend/crates/infra/src/projectors/supervisor.rs`
- `backend/crates/infra/src/projectors/invariant_skip.rs`
- `backend/crates/infra/src/projectors/health.rs`
- `backend/crates/infra/src/projectors/audit.rs`

#### Files to Modify or Create
- Create: `backend/crates/infra/src/pg_projectors/mod.rs`
- Create: `backend/crates/infra/src/pg_projectors/runner.rs` (`PgProjectorRunner`, `PgEventHandler` trait, `PgListener` + fallback poll)
- Create: `backend/crates/infra/src/pg_projectors/dead_letter.rs` (reuse existing `projection_dead_letter` table and SQLSTATE class `23`/`22` permanent classification)
- Modify: `backend/crates/infra/src/projectors/health.rs` (support reading `event_store.es_checkpoints`)
- Create: `backend/crates/integration-tests/tests/pg_projector_runner_tests.rs`

#### Out of Scope (Hard Guardrails)
- Do not delete existing `kameo_es::PostgresProcessor` projectors yet.
- Do not change `projection_audit.event_key` calculation.
- Do not re-add cross-projector foreign keys dropped by ADR-042 while independent projectors run.

#### Steps
1. Define `#[async_trait] pub trait PgEventHandler: Send + Sync { fn projector_name(&self) -> &'static str; fn categories(&self) -> &'static [&'static str]; async fn handle(&self, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, event: &StoredEvent) -> Result<(), sqlx::Error>; }`.
2. In `PgProjectorRunner::process_batch`:
   - Read `last_global_position` from `event_store.es_checkpoints`.
   - Fetch up to `batch_size` events from `event_store.es_events` where `category = ANY($1) AND global_position > $2 ORDER BY global_position ASC LIMIT $3`.
   - For each event, run `handler.handle(&mut tx, &event)` inside a `SAVEPOINT`.
   - On `#404` authoritative uniqueness constraint `23505`, roll back to savepoint, log `warn!`, and advance checkpoint.
   - On permanent error (SQLSTATE `22*`/`23*` or deserialization failure) after retry budget (`5` attempts), insert into `projection_dead_letter` and advance checkpoint in the same transaction (`#37`).
   - On transient error (connection, `40001`, `40P01`), roll back batch and return error to the existing supervisor for backoff retry.
   - Commit checkpoint update to `event_store.es_checkpoints`.
3. Wake the runner loop with `sqlx::postgres::PgListener` listening on `es_events`, combined with a fallback poll interval (for example `2 s` in prod, `50 ms` in test profile) and clean shutdown via `ShutdownSignal`.
4. Add `pg_projector_runner_tests.rs` covering: (a) live catch-up via `LISTEN/NOTIFY`, (b) idempotent replay from checkpoint `0`, (c) `#404` savepoint-skip advances checkpoint, (d) `#37` permanent error records `projection_dead_letter` and advances checkpoint, (e) graceful shutdown flushes partial batch.

#### Acceptance Criteria
- `cargo test -p integration-tests --test pg_projector_runner_tests` passes.
- `cargo clippy --workspace --all-targets -- -D warnings` passes.

---

## Wave 4: Migrate and Blue-Green Cutover

### Issue 10: Add `EVENT_STORE_BACKEND` Switch, Idempotent Backfill/Verifier CLI, and Blue-Green Runbook

- **Pattern:** Migrate + Blue-Green Deployment
- **Depends on:** Issue 08, Issue 09
- **Target PR size:** Medium

#### Goal
Add a startup configuration switch (`EVENT_STORE_BACKEND=sierradb|postgres`), build an idempotent SierraDB-to-PostgreSQL backfill and parity verifier CLI, and document the Blue-Green cutover procedure with its rollback boundary.

#### Files to Read First
- `backend/crates/api/src/composition.rs`
- `backend/crates/infra/src/dev_reset/events.rs` (existing `ESCAN` stream reading)
- `backend/docs/operations/runbooks.md`

#### Files to Modify or Create
- Create: `backend/crates/api/src/bin/migrate_event_store.rs` (subcommands: `backfill`, `verify`)
- Modify: `backend/crates/api/src/composition.rs` (parse `EVENT_STORE_BACKEND`, fail fast on unknown values, default `sierradb` in this issue)
- Modify: `backend/docs/operations/runbooks.md` (add section "Event Store Migration and Blue-Green Cutover (ADR-044)")
- Create: `backend/crates/integration-tests/tests/event_store_backfill_tests.rs`

#### Out of Scope (Hard Guardrails)
- Do not enable active-active dual writes to both SierraDB and PostgreSQL.
- Do not change the default backend from `sierradb` yet (that is Issue 11).

#### Steps
1. Implement `migrate_event_store backfill`:
   - Scan all domain streams from SierraDB (`ESCAN`). Skip `reservation-*` bookkeeping streams; instead derive active `es_uniqueness_claims` rows directly from existing `SeasonCreated`, `BlockCreated`, `EpisodeCreated`, and `SceneShootPlanned` events.
   - Insert events into `event_store.es_events` in stream order using `ON CONFLICT (event_id) DO NOTHING`.
   - Update `event_store.es_streams.current_version`.
2. Implement `migrate_event_store verify`:
   - Compare total event counts and max `stream_version` per stream between SierraDB and `event_store.es_events`.
   - Replay all events into a clean verification schema and compare `projection_audit.event_key` counts and row counts per `projection_*` table. Exit non-zero on any mismatch.
3. Add `EVENT_STORE_BACKEND` parsing (`sierradb` or `postgres`, read once at boot, fail startup on invalid value).
4. Write the Blue-Green runbook in `docs/operations/runbooks.md`:
   - Step 1: Online backfill while Blue serves traffic on SierraDB.
   - Step 2: Boot Green against `postgres` in read-only / internal validation mode; run `migrate_event_store verify` and verify `/v1/health` and `projection_dead_letter == 0`.
   - Step 3: Short write-freeze window on proxy → run final `backfill` + `verify` → switch HTTPS proxy to Green.
   - Step 4: Document the honest rollback boundary (instant rollback before Green commits new writes; forward-fix or controlled reverse-export after Green commits writes).
5. Add `event_store_backfill_tests.rs` (Tier-4 test with SierraDB + Postgres containers): create events across multiple aggregates in SierraDB, run `backfill` twice (verify idempotency), run `verify`, and assert 0 diffs and identical `projection_audit.event_key` hashes.

#### Acceptance Criteria
- `cargo test -p integration-tests --test event_store_backfill_tests` passes.
- `migrate_event_store verify` detects a deliberately altered row or missing event and returns exit code `1`.

---

### Issue 11: Cut Over Command Adapters, Projectors, Sagas, and Tier-4 Integration Tests to `PgEventStore`

- **Pattern:** Migrate (Active Backend Switch)
- **Depends on:** Issue 10
- **Target PR size:** Large (mechanical wiring across 15 adapters and projectors; reviewable by file group)

#### Goal
Wire all 15 command adapters, projectors, and sagas to `PgEventStore` and `PgProjectorRunner`. Set `EVENT_STORE_BACKEND=postgres` as the default in `composition.rs`, dev/prod compose, and Tier-4 integration tests.

#### Files to Read First
- `backend/crates/infra/src/event_store/command_adapters.rs`
- `backend/crates/infra/src/projectors/` (all 15 domain projectors + audit projector)
- `backend/crates/infra/src/sagas/season_seeding.rs`
- `backend/crates/infra/src/photo/sagas/`
- `backend/crates/api/src/composition.rs`

#### Files to Modify
- Create `Pg*CommandsImpl` (or make `*CommandsImpl` generic over `core::es::EventStore`) for all 15 aggregates
- Wire all 15 projectors + `AuditProjector` + `SeasonSeedingSaga` + `PhotoDeletionSaga` to `PgEventHandler`
- Update `backend/crates/api/src/composition.rs` default `EVENT_STORE_BACKEND` to `postgres`
- Update Tier-4 tests in `backend/crates/integration-tests/tests/` to run against PostgreSQL-only (keep `event_store_backfill_tests.rs` testing SierraDB → Postgres until Issue 12)

#### Out of Scope (Hard Guardrails)
- Do not delete SierraDB containers, `.patches/kameo_es`, or `sierradb_event_checkpoints` yet (keep rollback/soak option until Issue 12).
- Do not change HTTP routes, status codes, problem codes, or `backend/openapi.yaml`.

#### Steps
1. Wire all 15 command adapters to `PgEventStore` (using `append_with_uniqueness_claim` for Season, Block, Episode, and SceneShoot create/plan; using `append_with_day_wrap_guard` for ShootingDay wrap and SceneShoot execution commands).
2. Wire all 15 domain projectors, `AuditProjector`, and sagas to `PgProjectorRunner`.
3. Switch the default in `composition.rs` to `EVENT_STORE_BACKEND=postgres`.
4. Run the full integration suite and the AI Golden Corpus round-trip test against PostgreSQL. Measure append latency and record numbers in ADR-044 Notes or a follow-up benchmark note.

#### Acceptance Criteria
- `cargo test --workspace` passes.
- `cargo test -p integration-tests` passes with PostgreSQL-only Tier-4 tests green and faster than the SierraDB baseline.
- `cargo test -p api --test contract openapi_drift` passes with zero diff.
- `projection_dead_letter` count is `0` across the full suite (except intentional `#37` dead-letter tests).

---

## Wave 5: Contract — Decommission SierraDB and Vendored `kameo_es`

### Issue 12: Remove SierraDB, `.patches/kameo_es`, RESP3/Stunnel, and Reservation Reaper

- **Pattern:** Contract (Expand-Migrate-Contract Completion)
- **Depends on:** Issue 11 (only execute after the production soak window passes with zero incidents)
- **Target PR size:** Medium (mostly deletions)

#### Goal
Complete the Contract phase of ADR-044 by removing SierraDB, `.patches/kameo_es`, `sierradb-client`, RESP3 `stunnel` config, the ADR-036 reservation reaper, and the obsolete `sierradb_event_checkpoints` table.

#### Files to Read First
- `backend/Cargo.toml`
- `backend/docker-compose.dev.yml` and `backend/docker-compose.prod.yml`
- `backend/crates/infra/src/reservations/`
- `backend/crates/test_support/src/containers.rs`
- `.github/workflows/integration-tests.yml`
- `backend/AGENTS.md`

#### Files to Modify or Delete
- Delete: `backend/.patches/kameo_es/`
- Delete: `backend/crates/infra/src/reservations/`
- Delete: `backend/crates/infra/src/event_store/kameo_bridge.rs`
- Delete: `backend/crates/api/src/bin/migrate_event_store.rs` and `backend/crates/integration-tests/tests/event_store_backfill_tests.rs`
- Create: `backend/crates/infra/migrations/<timestamp>_drop_sierradb_legacy.up.sql` (drops `sierradb_event_checkpoints` and `projection_number_reservation`)
- Modify: `backend/Cargo.toml` and `backend/crates/*/Cargo.toml` (remove `kameo_es`, `sierradb-client`, and `redis` if no other module uses it)
- Modify: `backend/docker-compose.dev.yml`, `backend/docker-compose.prod.yml`, `.github/workflows/integration-tests.yml`, `backend/crates/test_support/src/containers.rs` (remove `tqwewe/sierradb:0.3.1` service/image)
- Modify: `backend/AGENTS.md` and `backend/.github/instructions/` (update references from SierraDB/`kameo_es` to `PgEventStore` and ADR-044)

#### Out of Scope (Hard Guardrails)
- Do not run this issue before production has soaked cleanly on `EVENT_STORE_BACKEND=postgres`.
- Do not drop `projection_dead_letter` or `projection_audit` (both remain active).

#### Steps
1. Delete `.patches/kameo_es/`, `crates/infra/src/reservations/`, `kameo_bridge.rs`, and the migration CLI.
2. Remove `EVENT_STORE_BACKEND` branching in `composition.rs` so `PgEventStore` is the single production path.
3. Remove `kameo_es`, `sierradb-client`, and unused `redis` entries from `Cargo.toml` files and run `cargo update --workspace` / `cargo deny check bans`.
4. Remove the `sierradb` service and RESP3 `stunnel` sidecar from dev/prod compose files and CI image pre-pull steps.
5. Add the contract migration dropping `sierradb_event_checkpoints` and `projection_number_reservation`.
6. Update `backend/AGENTS.md`, `backend/.github/instructions/write-path-cost-model.instructions.md`, and `backend/.github/instructions/integration-tests.instructions.md`.

#### Acceptance Criteria
- `rg "sierradb|kameo_es" backend/crates/ backend/Cargo.toml backend/docker-compose*.yml` returns 0 matches.
- `cargo test --workspace` and `cargo test -p integration-tests` pass using only PostgreSQL (plus Vault/Garage where needed).
- `cargo deny check bans` and `cargo test -p architecture_tests` pass.
- `task dev:spdx-check` passes cleanly.
