<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: gemini-4-neon (google) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# ADR-044: Replace SierraDB and `kameo_es` with a PostgreSQL Event Store and Strict Query Ports

**Status**: Accepted  
**Date**: 2026-12-17  
**Author**: Tobias Rademacher (@tradem); gemini-4-neon (google)  
**Supersedes**: ADR-015, ADR-016 (in force since the contract completed, 2026-12-21, issue #1148)  
**Related**: ADR-001 (Hexagonal Architecture), ADR-002 (Event Sourcing and CQRS), ADR-004 (UUIDv7), ADR-014 (Testcontainers), ADR-024 (Database TLS), ADR-026 (Arch Linux VPS Hardening), ADR-029 (GDPR Art. 17), ADR-031 (HTTP Error Surface), ADR-035 (Project Hierarchy), ADR-036 (Reservation Streams), ADR-040 (`jiff` Time Types), ADR-042 (Projection Foreign Keys), `01-howto-nebenlaeufigkeit-kurzfassung.md`, `02-howto-nebenlaeufigkeit-deep-dive.md`  
**Source change**: tracked in GitHub issue #1149 (`docs/architecture/adrs/ADR-044-refactoring-issues.md`)

---

## Context

### 1. Upstream Risk in SierraDB and `kameo_es`

The backend uses `sierra-db/sierradb` (`tqwewe/sierradb:0.3.1`) as the event store and `sierra-db/kameo_es` as the event-sourcing framework (ADR-015, ADR-016). This stack has four critical risks:

- **Stalled upstream:** SierraDB has no release after `v0.3.1`. Upstream documentation states that SierraDB is not ready for production. `kameo_es` has no stable release.
- **Local fork burden:** The repository maintains a vendored patch tree under `backend/.patches/kameo_es/` for dead-letter handling (#37), `jiff` time support (#929), manifest fixes (#994), and projector error rules (#1073, #1074).
- **Framework lock-in in `crates/core`:** ADR-001 requires an infrastructure-free domain crate. Today, `crates/core/Cargo.toml` depends on `kameo` and `kameo_es`. All 15 aggregates (`132` references across `53` files in `crates/core/src/`) implement `kameo_es` traits directly.
- **High write latency:** ADR-016 §6 measured `1 + N` `fdatasync` calls per SierraDB append (`4–9 ms` for 1 event, `41 ms` for 20 events). One PostgreSQL row upsert on the same host takes `0.3 ms`. Bulk AI imports issue about `740` appends and hit this bottleneck directly.

### 2. Two-Database Concurrency Limits (Write Skew and Read Skew)

The two-tier split (SierraDB for writes, PostgreSQL for projections) prevents single-transaction consistency across write data and locks. As documented in `01-howto-nebenlaeufigkeit-kurzfassung.md` and `02-howto-nebenlaeufigkeit-deep-dive.md`, database isolation and locks protect only data that one transaction reads and writes in one database.

This split forced four complex workarounds in the current backend:

1. **Cross-aggregate uniqueness (ADR-036):** Four uniqueness rules (Season, Block, Episode numbering, and `SceneShoot` pair uniqueness) required synthetic `reservation-*` streams, a projection table, a 600-second background reaper, and four projector savepoint-skips.
2. **Cross-database lock bridge (`WrapFinalityGate`):** `crates/infra/src/event_store/wrap_finality.rs` acquires `pg_advisory_xact_lock` in PostgreSQL to protect event appends in SierraDB. A process crash or a write path outside this gate breaks the Write Skew protection.
3. **No causal order across projectors (ADR-042):** Fifteen independent projectors poll separate checkpoints. Child events arrive before parent rows, so we dropped four cross-projector foreign keys to stop false dead letters.
4. **Read Skew on multi-query views:** Multi-table read models (for example `SceneShootReportRepository` and `PieceView.photos`) run under default `READ COMMITTED` isolation without a snapshot transaction.

### 3. Concurrency Test Audit Findings (2026-12-17)

Before this decision, we audited all tests in `backend/crates/{core,infra,api,integration-tests}` against the rules in `02-howto-nebenlaeufigkeit-deep-dive.md`.

- **Four time-dependent tests found:**
  - `crates/integration-tests/tests/reservation_streams_tests.rs:199` (`concurrent_creates_same_episode_number_exactly_one_wins`): uses `tokio::join!` without forced interleaving.
  - `crates/integration-tests/tests/reservation_streams_tests.rs:717` (`concurrent_creates_same_season_number_exactly_one_wins`): uses `tokio::join!` without forced interleaving.
  - `crates/integration-tests/tests/command_adapter_tests.rs:1126` (`wrap_finality_gate_serializes_per_day`): loops `200` `yield_now()` calls instead of observing `pg_stat_activity` for an active lock wait.
  - `crates/integration-tests/tests/ai_concurrency_permit_cancellation.rs:301` (`cancelling_an_acquisition_leaves_no_orphan_permit`): loops `40` `yield_now()` cancellations without pinning the `COMMIT` boundary.
- **Critical write paths without deterministic conflict tests:**
  - Optimistic concurrency (`VersionConflict` / Lost Update) across all 15 aggregates against a real event store.
  - Block numbering and `SceneShoot` pair uniqueness write-side conflict tests.
  - Interleaved `WrapShootingDay` versus `StartSceneShoot` Write Skew test.
  - `PgAiConcurrencyLimiter::try_acquire_as` two-transaction limit test.
  - `PgAiImportQueue::claim_next*` (`FOR UPDATE SKIP LOCKED`) and `claim_apply_run` two-transaction PostgreSQL tests.
  - `PgReportArchivalQueue` PostgreSQL concurrency and deduplication tests (zero DB tests exist today).
  - `PgAiImportMappingRepository::reserve` uncommitted two-transaction conflict test.
  - `SeasonSeedingSaga` duplicate delivery check-then-act test.

### 4. Read-Model and Query Port Leaks

HTTP handlers in `crates/api/src/handlers/mod.rs` already read through `AppState<P: Ports>`. But internal modules bypass Query Ports and run raw SQL directly on `projection_*` tables:

- `crates/infra/src/ai/queue.rs:225–226` joins `projection_scene` and `projection_episode` directly.
- `crates/infra/src/reporting/triggers.rs:162` queries `projection_shooting_day` directly.
- `crates/infra/src/reservations/reaper.rs:177` queries `projection_number_reservation` directly.
- `crates/infra/src/projectors/piece.rs:347` reads `projection_costume_category` inside `PieceProjector` (cross-projector read).
- `crates/infra/src/photo/repository.rs:116–117` reads `projection_piece_photo` and `projection_outfit_photo` directly.
- `crates/api/src/health.rs:230` runs raw `sqlx::query_scalar("SELECT 1")` inside `crates/api`.
- Seven traits (`AiPreviewStore`, `AiDocumentStore`, `AiDocumentSource`, `AiUsageSpool`, `ProviderProbe`, `ReportDataLoader`, `PhotoStorageKeySource`) live in `crates/infra` instead of `crates/core`.
- Core repository traits are too wide (for example `crates/core/src/ai/ports.rs` has `72` methods) and mix UI views, authorization lookups, pre-checks, and write-side helpers.

---

## Decision

We replace SierraDB and `kameo_es` with a **PostgreSQL-native Event Store** behind a small, framework-free port in `crates/core`. At the same time, we enforce strict **Query Port** encapsulation inspired by **Materialize** (`materializeinc/materialize`).

### 1. Framework-Free Event Sourcing Core (`crates/core/src/es.rs`)

- Define small, owned traits in `crates/core`: `Aggregate`, `DomainEvent`, `CommandName`, `EventEnvelope`, `ExpectedVersion`, `EventMetadata`, `EventStore`, and `GivenAggregate`.
- Keep `crates/core` free of `kameo`, `kameo_es`, `sqlx`, and `Arc`.
- Keep persisted event serialization byte-identical. Keep the `series_id` wire key on historical events and keep `jiff::Timestamp` RFC 3339 rendering unchanged (ADR-035, ADR-040) so `projection_audit.event_key` never duplicates rows on replay.

### 2. PostgreSQL-Native Event Store (`event_store` Schema)

Store all domain events in the existing PostgreSQL 16 database under a dedicated schema `event_store`:

- `event_store.es_streams`: stream metadata (`stream_id`, `category`, `current_version`, `updated_at`).
- `event_store.es_events`: append-only event log with:
  - `global_position BIGSERIAL PRIMARY KEY` (strict global causal order),
  - `event_id UUID NOT NULL UNIQUE` (UUIDv7, ADR-004, idempotent backfill key),
  - `stream_id TEXT NOT NULL`,
  - `stream_version BIGINT NOT NULL`,
  - `category TEXT NOT NULL`,
  - `event_type TEXT NOT NULL`,
  - `payload BYTEA NOT NULL` (or `JSONB` with canonical wire contract; byte-identity test required),
  - `metadata JSONB NOT NULL`,
  - `recorded_at TIMESTAMPTZ NOT NULL DEFAULT now()`,
  - `UNIQUE (stream_id, stream_version)` (authoritative Lost Update guard).
- `event_store.es_checkpoints`: projector progress tracked by `global_position`.
- `event_store.es_uniqueness_claims`: atomic cross-aggregate uniqueness table (`claim_key TEXT PRIMARY KEY`, `aggregate_id UUID NOT NULL`, `created_at TIMESTAMPTZ NOT NULL`).
- Immutability guard: run `REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app` at migration time (same pattern as `projection_audit`).
- Event delivery: emit `pg_notify('es_events', ...)` after commit to wake projectors immediately, paired with bounded polling fallback.
- Optional future extension: add a tag index table (`es_event_tags`) if a future invariant requires Dynamic Consistency Boundary (DCB) queries.

### 3. Concurrency Rules (Write Skew and Read Skew)

Apply `01-howto-nebenlaeufigkeit-kurzfassung.md` and `02-howto-nebenlaeufigkeit-deep-dive.md` inside PostgreSQL as one ACID database:

| Invariant / Workload | Anomaly | Required PostgreSQL Control |
|---|---|---|
| Single-aggregate command update | **Lost Update** | `UNIQUE (stream_id, stream_version)` on `event_store.es_events` + client `expected_version` check (`409` on conflict). |
| Season, Block, Episode numbering; `SceneShoot` pair (ADR-036) | **Duplicate** | `INSERT INTO event_store.es_uniqueness_claims` inside the **same transaction** as the event append. Unique violation `23505` maps directly to the registered `409` problem code (ADR-031). Removes the 600-second reaper window. |
| `WrapShootingDay` versus `SceneShoot` execution (`WrapFinalityGate`) | **Write Skew** | **Building Block C** (`pg_advisory_xact_lock` with `SET LOCAL lock_timeout = '5s'`) or **Building Block B** (version anchor on the shooting day stream row) executed inside the **same transaction** as reading the day wrap state and appending the event. |
| Complex multi-row write rules (future invariants) | **Write Skew** | **Building Block A** (`SET TRANSACTION ISOLATION LEVEL SERIALIZABLE` with bounded retry on SQLSTATE `40001`). All competing write paths must use `SERIALIZABLE`. |
| Multi-table read reports (Dispo, Soll-Ist, `PieceView.photos`) | **Read Skew** | Run multi-query read methods inside a read-only `REPEATABLE READ` transaction (`BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY`) so all queries read one consistent snapshot. |
| Job queues (`ai_import_job`, `report_job`) | **Double Claim** | `SELECT ... FOR UPDATE SKIP LOCKED` inside one transaction + owner-fenced updates. |
| Concurrency permits (`PgAiConcurrencyLimiter`) | **Write Skew** | `pg_advisory_xact_lock` before `COUNT(*)` and `INSERT` inside one transaction (existing design, now covered by deterministic 2-transaction test). |

**Mandatory companion rules:**

1. Every write path (HTTP API, AI apply worker, sagas, data migrations) must use the same concurrency control for a shared invariant.
2. Never run external I/O (LLM requests, S3/Garage uploads, Vault HTTP calls) inside a database transaction or lock. Trigger external effects after commit with a transactional outbox.
3. Every concurrency control must have a **deterministic conflict test** (two interleaved transactions or `pg_stat_activity` lock-wait proof). Do not accept timing-dependent `tokio::join!` or `yield_now()` loop tests.

### 4. Read-Model Encapsulation Inspired by Materialize

We do **not** deploy Materialize (`materializeinc/materialize`) as a runtime service on the VPS. Materialize uses the BSL 1.1 license (not OSI open source until 4 years after release) and needs high RAM for in-memory differential dataflow state. Our dataset size (thousands to low hundreds of thousands of rows) runs in sub-milliseconds on PostgreSQL.

Instead, we adopt **four architectural patterns from Materialize** inside PostgreSQL and Rust:

1. **Layered Read Models (Base Projections -> Derived Views):**
   - **Layer 1 (`projection_*` tables):** Owned strictly by one projector each. One projector must never read another projector's table (fixes `crates/infra/src/projectors/piece.rs:347`).
   - **Layer 2 (`read_models.*` SQL views / materialized views):** Cross-aggregate read shapes (Dispo, Soll-Ist, `PieceView.photos`, AI applied-episode summaries, archival trigger candidates) live as explicit, named SQL views in PostgreSQL. If a report view later becomes expensive, upgrade that single view to a materialized view or `pg_ivm` without changing any Rust caller.
2. **Granular Query Ports in `crates/core`:**
   - Separate read contracts by use case (`*ReadQueries`, `*ReportQueries`, `*AuthzQueries`, `*PreCheckQueries`, `*TriggerQueries`) instead of adding methods to wide `*Repository` traits.
   - All internal consumers (`ai/queue.rs`, `reporting/triggers.rs`, `photo/repository.rs`, `reservations/reaper.rs`) must read through core Query Ports, never through inline `projection_*` SQL.
3. **Mechanical Boundary Enforcement (`ast-grep`):**
   - Add rule `backend/rules/projection-read-boundary.yml`. Fail CI if `FROM projection_` or `JOIN projection_` appears outside `crates/infra/src/queries/`, `crates/infra/src/projectors/`, `crates/infra/src/dev_reset/`, and `crates/infra/migrations/`.
4. **Watermark and Reactive Push (`SUBSCRIBE` Concept):**
   - Command results carry the written `global_position`.
   - Projectors advance `es_checkpoints` in causal `global_position` order and emit `pg_notify` for SSE progress streams (ADR-038) and optional read-your-own-writes waits.

### 5. Migration and Deployment Strategy

Execute the transition with three coordinated patterns:

1. **Parallel Change (Code and Contracts):**
   - Introduce `core::es` traits and granular Query Ports beside existing `kameo_es` traits and wide repositories.
   - Mark replaced methods `#[deprecated]`. Migrate callers incrementally. Remove old interfaces only after all callers move.
2. **Expand-Migrate-Contract (Database and Data):**
   - **Expand:** Deploy `event_store.*` tables and `PgEventStore` + `PgProjectorRunner` behind `EVENT_STORE_BACKEND=sierradb|postgres`. Keep SierraDB active.
   - **Migrate (with explicit migration concurrency protection):**
     - Do **not** run active-active dual writes to both event stores (prevents split-brain and Write Skew).
     - Run an idempotent online backfill tool that reads SierraDB streams (`ESCAN`) and inserts into `event_store.es_events` with `ON CONFLICT (event_id) DO NOTHING`.
     - Run `PgProjectorRunner` against a shadow schema (`projection_v2`) and verify row counts, stream versions, `projection_audit.event_key` checksums, and Dispo/Soll-Ist report equality.
     - Execute a short write-freeze window (seconds to a few minutes) to drain the final delta deterministically without concurrent writes.
   - **Contract:** After a production soak window (at least one stable release), remove SierraDB containers, the RESP3 `stunnel` sidecar, `.patches/kameo_es`, `sierradb-client`, `reservation-*` reaper code, and `sierradb_event_checkpoints`.
3. **Blue-Green Deployment (VPS Operations):**
   - Run **Blue** (current API + SierraDB + Postgres `public`) and **Green** (new API + `PgEventStore` + verified target projections) behind the HTTPS edge proxy (ADR-025).
   - Validate Green with internal health checks (`/v1/health`), `projection_dead_letter == 0`, and report diff checks before switching traffic.
   - **Honest rollback boundary:** Before Green accepts write traffic, switching back to Blue is instant and lossless. After Green commits new events, rolling back to Blue requires a forward fix or a controlled reverse export, never a blind switch.

---

## Evaluation Matrix

### Stage 1: Knock-Out Gates (Pass / Fail)

A candidate that fails any Knock-Out gate is rejected.

| Gate | Requirement | SierraDB (Status Quo) | PG Custom (1a Stream) | PG Custom (1b DCB) | PG + `cqrs-es` / `es-entity` | KurrentDB (`kurrentdb`) | UmaDB (DCB) | EventSourcingDB |
|---|---|---|---|---|---|---|---|---|
| **K1: License and Self-Hosting** | Compatible with AGPL-3.0 self-hosting, no event count caps | Pass | Pass (PostgreSQL) | Pass (PostgreSQL) | Pass (MIT / Apache-2.0) | Caution (single-node free, cluster commercial) | Pass (MIT / Apache-2.0) | **Fail** (25,000-event free cap, proprietary) |
| **K2: Long-Term Maintenance** | Active production-ready upstream or full local control | **Fail** (no release after `v0.3.1`, not prod-ready) | Pass | Pass | Pass | Pass | Caution (young project) | Caution (vendor lock-in) |
| **K3: Crash Safety** | Durable write (`fsync`/WAL) before ack | Pass | Pass | Pass | Pass | Pass | Pass | Pass |
| **K4: Optimistic Concurrency** | Atomic version or condition check on append | Pass | Pass | Pass | Pass | Pass | Pass | Pass |

### Stage 2: Weighted Evaluation Matrix (Scale `1` to `5`)

Scale: `5` = native fit with minimal overhead; `3` = workable with clear trade-offs; `1` = severe structural weakness.

| # | Criterion | Weight | PG Custom (1a Stream) | PG Custom (1b DCB) | PG + `cqrs-es` / `es-entity` | KurrentDB (`kurrentdb`) | UmaDB (DCB) |
|---|---|---|---|---|---|---|---|
| 1 | **Concurrency and DB Guarantees** (`01/02-howto`: `Serializable`/SSI, multi-row tx, constraints, locks, Write Skew, Read Skew) | **20 %** | **5** | **5** | **4** | **2** | **4** |
| 2 | **Ecosystem Maturity and Maintenance Risk** (bus factor, Rust client quality, production track record) | **15 %** | **5** | **4** | **3** | **4** | **2** |
| 3 | **VPS Operations and Resource Footprint** (ADR-026 Arch VPS, Docker Compose, single backup/PITR, TLS ADR-024) | **15 %** | **5** | **5** | **5** | **2** | **3** |
| 4 | **Read-Model Integration and Causality** (global order, ADR-042, `LISTEN/NOTIFY`, snapshot reads) | **12 %** | **5** | **5** | **4** | **4** | **3** |
| 5 | **Hexagonal Isolation and Migration Effort** (removing `kameo_es` from `core`, 15 aggregates, `jiff`/audit compatibility) | **12 %** | **4** | **3** | **2** | **3** | **2** |
| 6 | **Migration and Deployment Safety** (Parallel Change, Expand-Migrate-Contract, Blue-Green) | **10 %** | **5** | **4** | **3** | **3** | **3** |
| 7 | **Write Latency and Batch Performance** (ADR-016 §6 baseline, AI import ~740 appends) | **6 %** | **5** | **4** | **4** | **4** | **5** |
| 8 | **GDPR Art. 17 Retention and Compaction** (ADR-029) | **5 %** | **4** | **4** | **3** | **5** | **3** |
| 9 | **Testability** (single container, deterministic 2-tx conflict tests) | **5 %** | **5** | **5** | **4** | **3** | **4** |
| | **Weighted Total (Max 5.00)** | **100 %** | **4.78** | **4.46** | **3.62** | **3.05** | **3.13** |

**Selection:** Option **1a (PostgreSQL-native Stream Event Store behind `core::es`)** scores highest (`4.78 / 5.00`). It keeps an additive path to DCB tags (Option 1b) if future domain rules need dynamic boundaries.

---

## Consequences

### Positive

- **One ACID database on the VPS:** Removes SierraDB, the RESP3 `stunnel` sidecar, `sierradb-client`, and `.patches/kameo_es`. One PostgreSQL backup and PITR pipeline covers both events and read models.
- **Real Write Skew and Duplicate guarantees:** `es_uniqueness_claims` and `WrapFinalityGate` execute in the same PostgreSQL transaction as the event append. The 600-second reservation reaper disappears after contract completion.
- **Real Read Skew protection:** Multi-query reports run in `REPEATABLE READ` read-only transactions.
- **Clean Hexagonal Architecture restored:** `crates/core` drops `kameo` and `kameo_es` completely. Query Ports and an `ast-grep` rule stop raw `projection_*` leaks.
- **Faster writes and faster CI:** Append latency drops from `4–41 ms` (`1 + N` fsyncs) to `~0.3–1 ms`. Tier-4 integration tests need one PostgreSQL container instead of two containers.
- **Causal event order:** `global_position BIGSERIAL` gives projectors a single total order.

### Negative

- **Owned infrastructure code:** We maintain about `1,000–2,000` lines of Rust code for `PgEventStore` and `PgProjectorRunner`. This is smaller and simpler than maintaining `.patches/kameo_es` plus the ADR-036 reaper.
- **Append-only discipline must be enforced:** PostgreSQL permits `UPDATE` and `DELETE` by default. We mitigate this with `REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app` and architecture tests.
- **Multi-PR migration work:** Decoupling 15 aggregates, refactoring Query Ports, and migrating data requires a disciplined multi-issue sequence (`ADR-044-refactoring-issues.md`).
- **Large-scale partitioning later:** If event counts exceed tens of millions of rows in future years, `event_store.es_events` will require range partitioning on `global_position` or `recorded_at`.

---

## Alternatives Considered

1. **Keep SierraDB and `kameo_es`:** Rejected because upstream is inactive at `v0.3.1`, warns against production use, forces local fork maintenance, and causes two-database concurrency gaps.
2. **PostgreSQL with `cqrs-es` + `postgres-es`, `es-entity`, or `disintegrate`:** Rejected because third-party frameworks re-introduce domain lock-in in `crates/core` and force invasive rewrites of 15 working aggregates.
3. **KurrentDB (formerly EventStoreDB):** Rejected because it keeps the two-database split (retaining ADR-036 and `WrapFinalityGate` complexity), adds a .NET server to a small Arch Linux VPS, and has commercial clustering terms.
4. **UmaDB:** Rejected because the project is young (similar maintenance risk to SierraDB) and keeps the two-database split for PostgreSQL read models.
5. **EventSourcingDB:** Rejected at Knock-Out Gate K1 because of proprietary licensing and the 25,000-event free limit.
6. **Materialize as a runtime service:** Rejected because of BSL 1.1 licensing and high RAM requirements on a small VPS. Its layered view and watermark ideas are adopted in PostgreSQL instead.

---

## Notes

- **GDPR Art. 17 (ADR-029):** Crypto-shredding in Vault (ADR-027), PII minimization, and `UserErasureRequested` tombstones remain unchanged. Post-retention compaction becomes easier with controlled PostgreSQL stream-copy jobs run under a dedicated maintenance role.
- **ADR-042 (Projection Foreign Keys):** While multiple independent projectors still run asynchronously, ADR-042 remains in force. Do not re-add cross-projector foreign keys unless one single ordered projector owns both tables.
- **Implementation Plan:** Detailed, reviewable refactoring issues in ASD-STE100 live in `docs/architecture/adrs/ADR-044-refactoring-issues.md`.
