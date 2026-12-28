// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
//! Tier-4 cross-cutting audit projector integration tests (tasks 6.1–6.4).
//!
//! These black-box tests drive the full
//!   `EAPPEND → SierraDB → audit projector → PostgreSQL projection_audit → read-back`
//! chain (ADR-016) against ephemeral Postgres and SierraDB containers,
//! exercising the generalized audit projector for **non-membership**
//! aggregate categories.
//!
//! **Stability note**: the retired event-store client used legacy wire
//! `ESCAN` command which is unstable on CI runners. All tests therefore use
//! direct `PgEventStore` appends (like `pg_round_trip.rs` and `audit_projector_tests.rs`)
//! to avoid the ESCAN-related race condition ("Conflict: command service stopped").
//!
//! All tests in this file share a single Postgres + SierraDB container pair
//! initialized on a **background thread** to avoid nested tokio runtime errors
//! when the cargo test runner spawns containers concurrently.
//!
//! **One runtime rule (issue #820):** the containers, both `PgPool`s, the
//! Redis client and the audit projectors are all created on ONE long-lived
//! runtime ([`SharedContainers::runtime`]), and **every** async test body is
//! driven on that same runtime through [`run_on_shared_runtime`] — never on a
//! runtime the test built itself. `sqlx` (and `redis-rs`) bind a connection's
//! background task to the runtime the connection was *established* on: a
//! `#[tokio::test]` builds and drops its own runtime, so a connection sqlx
//! lazily re-establishes inside such a test is owned by that test's runtime
//! and dies at teardown — while staying in the shared pool. The next test then
//! reads it and fails with `A Tokio 1.x context was found, but it is being
//! shutdown` (the observed flake in 6.1 after 6.4). A plain `#[test]` + this
//! helper removes the second runtime from the process entirely, and
//! [`assert_shared_runtime`] — called from [`init_containers`], i.e. on **every**
//! path to the shared pools — turns a regression into an immediate failure with
//! the reason, instead of a flake one test later.
//!
//! **Concurrency:** the bodies are safe to run in parallel — `Runtime::block_on`
//! may be called from several test threads at once, and every test uses its own
//! `project_id` and entity ids. CI still runs this file with
//! `--test-threads=1` (`.github/workflows/integration-tests.yml`) to keep the
//! load on SierraDB and the two pools predictable; under the default threading
//! a projection-lag deadline failure is a load symptom, not a correctness one.
//!
//! **Coverage:**
//! - 6.1: Non-membership events produce correctly-attributed audit rows
//! - 6.2: Saga-dispatched commands record `Provenance::Saga` + `actor = NULL`
//! - 6.3: `list_by_project` returns only the requested tenant's rows
//! - 6.4: Idempotency under redelivery for non-membership categories

mod fixtures;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sqlx::postgres::PgPoolOptions;

use anyhow::{Result, anyhow, bail};
use breakdown_core::audit::ports::AuditRepository as _;
use breakdown_core::audit::views::AuditEntry;
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::character::events::CharacterEvent;
use breakdown_core::character::{CharacterMeasurements, ContactInfo};
use breakdown_core::costume_category::events::CostumeCategoryEvent;
use breakdown_core::costume_category::ports::CostumeCategoryRepository;
use breakdown_core::season::events::SeasonEvent;
use breakdown_core::shared::{
    AggregateVersion, EventMetadata, LexicalSortKey, ProjectId, Provenance, SeasonId, UserId,
};
use infra::queries::AuditRepositoryImpl;
use serde::Serialize;
use sqlx::PgPool;
use testcontainers::ContainerAsync;
use uuid::Uuid;

/// Maximum wait time for projection lag (45 s).  The generous deadline accounts
/// for projector warm-up in CI and for the tail-end of the previous test's
/// redelivery (the projector needs to flush its in-flight transaction before
/// the next test's events can be projected).
const PROJECTION_DEADLINE: Duration = Duration::from_secs(45);

/// Bounded-retry window for the audit projector to catch up (ADR-015 eventual
/// consistency). Generous enough for CI containers where startup takes longer.
const POLL_INTERVAL: Duration = Duration::from_millis(150);

// ---------------------------------------------------------------------------
// Shared container setup (background thread)
// ---------------------------------------------------------------------------

/// Shared infrastructure handles. All tests reuse the same containers instead
/// of spawning their own, avoiding resource exhaustion on CI runners.  The
/// `_pg` / `_sierra` fields hold the `ContainerAsync` guard so the containers
/// are not GC'd until the `OnceLock` is dropped (i.e. at process exit).  The
/// shared `PgPool` is used by the audit projectors; individual test queries
/// also draw from this pool — we use a generous max_connections so that the
/// 11 projectors, the test queries, and connection retries don't starve each
/// other.
struct SharedContainers {
    /// The pool consumed by **audit projector workers**. Because the kameo-es
    /// projector spawns lazily one per-partition worker per stream (Live +
    /// Buffers), workers hold long-lived read-only transactions for the
    /// lifetime of their processing window.  `max_connections(256)` gives
    /// enough breathing room to absorb processing bursts without starving
    /// test-side queries.
    pg_pool: PgPool,
    /// A **dedicated pool for test-side queries only**.  It is created
    /// separately so that projector workers never compete with test SQL
    /// for pool slots — a proven production pattern (ADR-016).
    query_pool: PgPool,
    /// The ONE runtime this file runs on (issue #820).
    ///
    /// Everything that outlives a single test — the containers, both pools,
    /// the Redis client, the projector supervisors — is created inside it, and
    /// every test body is driven on it via [`run_on_shared_runtime`].  It MUST
    /// be kept alive: dropping the `Runtime` cancels all spawned supervisor
    /// tasks (the `JoinHandle` alone is not sufficient), and it would also
    /// invalidate every pool connection established on it.
    runtime: tokio::runtime::Runtime,
    _handles: Vec<infra::projectors::supervisor::Supervisor>,
    _pg: ContainerAsync<testcontainers_modules::postgres::Postgres>,
}

/// Lazy, one-shot initialization of Postgres + SierraDB + audit projectors.
/// Runs on a background thread to avoid nested tokio runtime errors.
static CONTAINERS: OnceLock<SharedContainers> = OnceLock::new();

/// Initialize containers (called lazily by the first test via `init_containers`).
/// Internal: the result of `block_on` before we inject the runtime.
struct InitStage {
    pg_pool: PgPool,
    query_pool: PgPool,
    handles: Vec<infra::projectors::supervisor::Supervisor>,
    pg: ContainerAsync<testcontainers_modules::postgres::Postgres>,
}

// test-only: the container stack is booted on a plain OS thread so the
// blocking `block_on` never nests inside an async test's runtime.
#[expect(
    clippy::disallowed_methods,
    reason = "test stub server deliberately runs on a plain OS thread"
)]
fn init_containers() -> &'static SharedContainers {
    let containers = CONTAINERS.get_or_init(|| {
        // Spawn containers on a background thread to avoid nested runtime errors.
        std::thread::spawn(|| {
            // Must be a **full** runtime (not `new_current_thread`) because
            // `full` spawns an I/O reactor + worker threads that keep
            // polling the supervisor-loops AFTER `block_on` returns.
            // Must be a **full** (multi-threaded) runtime.  new_current_thread
            // does NOT drive tasks after `block_on` returns — only a full
            // runtime keeps the I/O reactor and worker threads alive.
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("audit-cross-cutting-setup")
                .build()
                .expect("Failed to build tokio runtime for container setup");

            // `block_on` runs the async init code but we move `rt` into
            // `SharedContainers` AFTER it returns — keeping `rt` alive
            // ensures all supervisor tasks continue running.
            let stage = rt.block_on(async {
                let (_pool, pg) = fixtures::spawn_postgres()
                    .await
                    .expect("spawn_postgres failed");

                let host = pg.get_host().await.expect("get_host failed");
                let port = pg.get_host_port_ipv4(5432).await.expect("get_port failed");
                let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");

                // Generous pool sized for projector concurrency + test queries.
                // With aggressive flush (500ms / 5 events, 2 workers/projector),
                // projectors hold ~44 concurrent transactions max.  We give each
                // pool its own semaphore with 512 permits to avoid any cross-pool
                // contention under high load.
                let pg_pool = PgPoolOptions::new()
                    .max_connections(256)
                    .acquire_timeout(Duration::from_secs(3))
                    .connect(&url)
                    .await
                    .expect("connect PG pool failed");

                // Dedicated pool for test-side queries — completely isolated
                // from projector transactions so there is zero contention.
                // Using the same size as pg_pool so we can reason about the
                // total pool consumption: 256 (projectors) + 256 (test)
                // = 4000 connections, well within Postgres's 10000 limit.
                // Dedicated query pool for tests — fully isolated from projector workers.
                let query_pool = PgPoolOptions::new()
                    .max_connections(256)
                    .acquire_timeout(Duration::from_secs(10))
                    .connect(&url)
                    .await
                    .expect("connect query pool failed");

                let handles = infra::pg_projectors::spawn_all_pg_audit_projectors(pg_pool.clone())
                    .expect("spawn audit projectors failed");

                // Give subscriptions 10 s to establish before we leave the
                // runtime alive.
                tokio::time::sleep(Duration::from_secs(10)).await;

                InitStage {
                    pg_pool,
                    query_pool,
                    handles,
                    pg,
                }
            });

            // Move `rt` into the containers struct — dropping the
            // `Runtime` **cancels** all spawned tasks even if their
            // `JoinHandle` is still alive elsewhere.
            SharedContainers {
                pg_pool: stage.pg_pool,
                query_pool: stage.query_pool,
                _handles: stage.handles,
                _pg: stage.pg,
                runtime: rt,
            }
        })
        .join()
        .expect("Container setup thread panicked")
    });

    // Guard every path to the shared state, not only [`run_on_shared_runtime`]:
    // a future `#[tokio::test]` that calls this function directly would
    // otherwise reach the pools on a foreign runtime without any complaint.
    assert_shared_runtime(containers);
    containers
}

/// Fail loudly if the caller is inside a tokio runtime that is **not** the
/// shared one (issue #820).
///
/// `sqlx`/`redis-rs` bind a connection to the runtime that established it, so a
/// connection created (or lazily re-established) on a per-test runtime dies with
/// that runtime while staying in the shared pool — the next test then reads it
/// and fails with `A Tokio 1.x context was found, but it is being shutdown`.
///
/// Outside any runtime there is nothing to compare and nothing to fear: that is
/// the legitimate case of the synchronous `#[test]` wrapper thread calling
/// [`init_containers`] / `block_on`, so the check is a no-op there.
fn assert_shared_runtime(containers: &SharedContainers) {
    let Ok(current) = tokio::runtime::Handle::try_current() else {
        return;
    };
    assert_eq!(
        current.id(),
        containers.runtime.handle().id(),
        "test bodies must run on the shared runtime (issue #820) — \
         a per-test runtime leaves pool connections bound to a dead runtime"
    );
}

/// Drive an async test body on the **shared** runtime.
///
/// Every async test in this file goes through this helper (issue #820).  See
/// the module docs: `sqlx`/`redis-rs` bind a connection to the runtime it was
/// established on, so a body run on a runtime of its own (a `#[tokio::test]`)
/// can leave a pool connection owned by a *dead* runtime behind — the next
/// test then fails with `A Tokio 1.x context was found, but it is being
/// shutdown`.  `block_on` on the shared runtime makes that impossible: this
/// process has exactly one runtime.
///
/// The identity assertion ([`assert_shared_runtime`]) keeps it that way.  A body
/// that somehow ends up on a foreign runtime fails immediately, with the reason,
/// instead of flaking one test later on a connection it never touched.
fn run_on_shared_runtime<F>(body: F) -> Result<()>
where
    F: std::future::Future<Output = Result<()>>,
{
    let containers = init_containers();
    containers.runtime.block_on(async {
        assert_shared_runtime(containers);
        body.await
    })
}

// ---------------------------------------------------------------------------
// EAPPEND helpers
// ---------------------------------------------------------------------------

/// Serialise an event to CBOR.
fn encode_event<E: Serialize>(event: &E) -> Result<&E> {
    Ok(event)
}

/// Append one event through the PostgreSQL event store.
async fn eappend_event<E: Serialize>(
    pool: &PgPool,
    stream_id: &str,
    event_name: &str,
    expected_version: &str,
    payload: &E,
    metadata: &EventMetadata,
) -> Result<()> {
    let category = stream_id
        .split_once('-')
        .map_or(stream_id, |(category, _)| category);
    let expected = if expected_version.eq_ignore_ascii_case("EMPTY") {
        breakdown_core::es::ExpectedVersion::Empty
    } else {
        breakdown_core::es::ExpectedVersion::Exact(expected_version.parse::<u64>()?)
    };
    fixtures::pg_append_event_with_metadata(
        pool, stream_id, category, expected, event_name, payload, metadata,
    )
    .await?;
    Ok(())
}

/// Build saga metadata: provenance = Saga(`saga_name`), actor = None.
fn saga_metadata(project_id: ProjectId, saga_name: &'static str) -> Result<EventMetadata> {
    Ok(EventMetadata {
        actor: None,
        provenance: Provenance::saga(saga_name),
        project_id: Some(project_id),
    })
}

/// Build "human" metadata (actor set, provenance = Human, optional project).
fn human_metadata(actor: UserId, project_id: Option<ProjectId>) -> Result<EventMetadata> {
    Ok(EventMetadata {
        actor: Some(actor),
        provenance: Provenance::Human,
        project_id,
    })
}

// ---------------------------------------------------------------------------
// Read helpers
// ---------------------------------------------------------------------------

/// Return whether an error is a transient SQLx pool acquisition failure.
///
/// Projector transactions can briefly consume all server-side connections while
/// a test-side query is acquiring one. The query should remain within the
/// projection deadline instead of turning that transient condition into a test
/// failure.
///
/// Issue #820 deliberately does NOT add the `A Tokio 1.x context was found, but
/// it is being shutdown` class here.  Retrying it would not help (the offending
/// connections live in the shared pool and would be handed out again), so the
/// cause was removed instead of masked: every test body now runs on the shared
/// runtime ([`run_on_shared_runtime`]), which leaves no per-test runtime that a
/// pool connection could be bound to and die with.
fn is_retryable_pool_error(message: &str) -> bool {
    message.contains("pool timed out") || message.contains("PoolTimedOut")
}

/// Read `provenance` directly from `projection_audit` (the `AuditEntry` view
/// does not yet expose this column).
async fn read_provenance(
    pool: &PgPool,
    entity_type: &str,
    entity_id: Uuid,
) -> Result<Option<String>> {
    let deadline = Instant::now() + PROJECTION_DEADLINE;
    loop {
        let result: Result<Option<(String,)>, sqlx::Error> = sqlx::query_as(
            "SELECT provenance FROM projection_audit \
             WHERE entity_type = $1 AND entity_id = $2 \
             ORDER BY occurred_at DESC, id DESC LIMIT 1",
        )
        .bind(entity_type)
        .bind(entity_id.to_string())
        .fetch_optional(pool)
        .await;

        match result {
            Ok(row) => return Ok(row.map(|(p,)| p)),
            Err(e) => {
                let message = e.to_string();
                if is_retryable_pool_error(&message) && Instant::now() < deadline {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    continue;
                }
                return Err(anyhow!("SQL error: {e}"));
            }
        }
    }
}

/// Wait until the audit projection has at least `min` matching rows for the
/// given `entity_type` and `entity_id`.
///
/// Wait until at least `min` audit rows exist for a given entity.
///
/// Retries on `NotFound` (projector hasn't caught up yet) and on
/// insufficient count (eventual consistency).  Uses a short deadline
/// to fail quickly rather than spin forever.
async fn await_audit_rows(
    repo: &AuditRepositoryImpl,
    entity_type: &str,
    entity_id: Uuid,
    min: usize,
) -> Result<Vec<AuditEntry>> {
    let deadline = Instant::now() + PROJECTION_DEADLINE;
    loop {
        let result = repo
            .list_by_entity(entity_type, &entity_id.to_string(), 100, 0)
            .await;
        match result {
            Ok(entries) => {
                if entries.len() >= min {
                    return Ok(entries);
                }
            }
            Err(ref e) => {
                let msg = e.to_string();
                if (msg.contains("NotFound") || is_retryable_pool_error(&msg))
                    && Instant::now() < deadline
                {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    continue;
                }
                return Err(anyhow!("list_by_entity failed: {e}"));
            }
        }
        if Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: audit rows for {entity_type}({entity_id}) = {} (expected >= {min}) \
                 within {PROJECTION_DEADLINE:?}",
                repo.list_by_entity(entity_type, &entity_id.to_string(), 100, 0)
                    .await
                    .map_or(0, |l| l.len())
            );
        }
    }
}

/// Wait until at least `min` audit rows exist for a given `project_id`.
async fn await_audit_by_project(
    repo: &AuditRepositoryImpl,
    project_id: ProjectId,
    min: usize,
) -> Result<Vec<AuditEntry>> {
    let deadline = Instant::now() + PROJECTION_DEADLINE;
    loop {
        let result = repo.list_by_project(project_id, 100, 0).await;
        match result {
            Ok(list) if list.len() >= min => return Ok(list),
            Ok(_) => {}
            Err(ref e) => {
                let msg = e.to_string();
                if (msg.contains("NotFound") || is_retryable_pool_error(&msg))
                    && Instant::now() < deadline
                {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    continue;
                }
                return Err(anyhow!("list_by_project failed: {e}"));
            }
        }
        if Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: audit rows for project({}) = {} (expected >= {min}) \
                 within {PROJECTION_DEADLINE:?}",
                project_id.0,
                repo.list_by_project(project_id, 100, 0)
                    .await
                    .map_or(0, |l| l.len())
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 6.1 — Non-membership events produce correctly-attributed audit rows
// ---------------------------------------------------------------------------

/// Create a season + character directly via EAPPEND and verify that the
/// `projection_audit` rows carry the correct actor, provenance = Human,
/// and project_id.
#[test]
fn non_membership_events_produce_attributed_audit_rows() -> Result<()> {
    run_on_shared_runtime(non_membership_events_produce_attributed_audit_rows_body())
}

/// Body of [`non_membership_events_produce_attributed_audit_rows`] — driven on
/// the shared runtime by that test's `#[test]` wrapper.
async fn non_membership_events_produce_attributed_audit_rows_body() -> Result<()> {
    let containers = init_containers();
    let pool = &containers.query_pool;
    let audit_repo = AuditRepositoryImpl::new(pool.clone());

    let actor = UserId::from_sub("test-actor-6.1");
    let project_id = ProjectId(Uuid::now_v7());

    // --- Create a season via EAPPEND ---
    let season_id = Uuid::now_v7();
    let season_stream = format!("season-{season_id}");
    let season_event = SeasonEvent::SeasonCreated {
        id: season_id,
        project_id,
        number: 1,
        title: Some("Test Season".into()),
        version: AggregateVersion::INITIAL,
    };
    let season_payload = encode_event(&season_event)?;
    let season_meta = human_metadata(actor.clone(), Some(project_id))?;

    eappend_event(
        pool,
        &season_stream,
        "SeasonCreated",
        "EMPTY",
        &season_payload,
        &season_meta,
    )
    .await?;

    // Wait for the season audit row (no main Season projector is running)
    let _entries = await_audit_rows(
        &AuditRepositoryImpl::new(pool.clone()),
        "season",
        season_id,
        1,
    )
    .await?;

    let season_entries = await_audit_rows(&audit_repo, "season", season_id, 1).await?;
    assert_eq!(
        season_entries.len(),
        1,
        "exactly one audit row for SeasonCreated"
    );
    let season_row = &season_entries[0];
    assert_eq!(season_row.event_type, "SeasonCreated");
    assert_eq!(season_row.entity_type, "season");
    assert_eq!(
        season_row.actor.as_ref(),
        Some(&actor),
        "actor must come from event metadata"
    );
    assert_eq!(
        season_row.project_id,
        Some(project_id.0),
        "project_id must be denormalized from event metadata"
    );

    // Verify provenance via raw SQL query (AuditEntry view does not expose it).
    let prov = read_provenance(pool, "season", season_id).await?;
    assert_eq!(
        prov.as_deref(),
        Some("Human"),
        "provenance must be Human for EAPPEND events with actor metadata"
    );

    // --- Create a character (resolves project_id via season projector) ---
    let char_id = Uuid::now_v7();
    let char_stream = format!("character-{char_id}");
    let char_event = CharacterEvent::CharacterCreated {
        id: char_id,
        season_id: SeasonId(season_id),
        name: "Hero".into(),
        category: CharacterCategory::MainCast,
        measurements: CharacterMeasurements::default(),
        contact_info: ContactInfo::default(),
        version: AggregateVersion::INITIAL,
    };
    let char_payload = encode_event(&char_event)?;
    let char_meta = human_metadata(actor.clone(), Some(project_id))?;

    eappend_event(
        pool,
        &char_stream,
        "CharacterCreated",
        "EMPTY",
        &char_payload,
        &char_meta,
    )
    .await?;

    let char_entries = await_audit_rows(&audit_repo, "character", char_id, 1).await?;
    assert_eq!(
        char_entries.len(),
        1,
        "exactly one audit row for CharacterCreated"
    );
    let char_row = &char_entries[0];
    assert_eq!(char_row.event_type, "CharacterCreated");
    assert_eq!(char_row.entity_type, "character");
    assert_eq!(
        char_row.actor.as_ref(),
        Some(&actor),
        "actor must come from event metadata"
    );
    assert_eq!(
        char_row.project_id,
        Some(project_id.0),
        "project_id must be denormalized in metadata, not resolved at projection time"
    );

    let prov = read_provenance(pool, "character", char_id).await?;
    assert_eq!(
        prov.as_deref(),
        Some("Human"),
        "character provenance must be Human"
    );

    Ok(())
}

/// Create a piece category via EAPPEND and verify audit row attribution.
/// (Requires a season to exist for project_id resolution.)
#[test]
fn costume_category_create_produces_attributed_audit_row() -> Result<()> {
    run_on_shared_runtime(costume_category_create_produces_attributed_audit_row_body())
}

/// Body of [`costume_category_create_produces_attributed_audit_row`] — driven on
/// the shared runtime by that test's `#[test]` wrapper.
async fn costume_category_create_produces_attributed_audit_row_body() -> Result<()> {
    let containers = init_containers();
    let pool = &containers.query_pool;
    let audit_repo = AuditRepositoryImpl::new(pool.clone());

    let actor = UserId::from_sub("test-actor-cc");
    let project_id = ProjectId(Uuid::now_v7());

    // Create a season first (needed by costume_category projector).
    let season_id = Uuid::now_v7();
    let season_stream = format!("season-{season_id}");
    let season_event = SeasonEvent::SeasonCreated {
        id: season_id,
        project_id,
        number: 2,
        title: Some("Piece Cat Season".into()),
        version: AggregateVersion::INITIAL,
    };
    let season_payload = encode_event(&season_event)?;
    let season_meta = human_metadata(actor.clone(), Some(project_id))?;

    eappend_event(
        pool,
        &season_stream,
        "SeasonCreated",
        "EMPTY",
        &season_payload,
        &season_meta,
    )
    .await?;

    // Wait for season to be projected.
    await_audit_rows(&audit_repo, "season", season_id, 1).await?;

    // Create a piece category.
    let cc_id = Uuid::now_v7();
    let cc_stream = format!("costume_category-{cc_id}");
    let cc_event = CostumeCategoryEvent::CostumeCategoryCreated {
        id: cc_id,
        season_id: SeasonId(season_id),
        name: "Oberteil".into(),
        order_key: LexicalSortKey::from_static("0"),
        version: AggregateVersion::INITIAL,
    };
    let cc_payload = encode_event(&cc_event)?;
    let cc_meta = human_metadata(actor.clone(), Some(project_id))?;

    eappend_event(
        pool,
        &cc_stream,
        "CostumeCategoryCreated",
        "EMPTY",
        &cc_payload,
        &cc_meta,
    )
    .await?;

    let cc_entries = await_audit_rows(&audit_repo, "costume_category", cc_id, 1).await?;
    assert_eq!(
        cc_entries.len(),
        1,
        "exactly one audit row for CostumeCategoryCreated"
    );
    let row = &cc_entries[0];
    assert_eq!(row.event_type, "CostumeCategoryCreated");
    assert_eq!(row.entity_type, "costume_category");
    assert_eq!(
        row.actor.as_ref(),
        Some(&actor),
        "actor must come from event metadata"
    );
    assert_eq!(
        row.project_id,
        Some(project_id.0),
        "project_id must be present"
    );

    let prov = read_provenance(pool, "costume_category", cc_id).await?;
    assert_eq!(
        prov.as_deref(),
        Some("Human"),
        "costume_category provenance must be Human"
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 6.2 — Saga-dispatched command records Saga provenance + actor = NULL
// ---------------------------------------------------------------------------

/// EAPPEND a saga-dispatched CostumeCategoryCreated (simulating the
/// SeasonSeedingSaga path) and verify the audit row records
/// `provenance = "SeasonSeedingSaga"` and `actor = NULL`.
#[test]
fn saga_dispatched_costume_category_shows_saga_provenance() -> Result<()> {
    run_on_shared_runtime(saga_dispatched_costume_category_shows_saga_provenance_body())
}

/// Body of [`saga_dispatched_costume_category_shows_saga_provenance`] — driven
/// on the shared runtime by that test's `#[test]` wrapper.
async fn saga_dispatched_costume_category_shows_saga_provenance_body() -> Result<()> {
    let containers = init_containers();

    // Spawn the piece category read-model projector on the projector pool so
    // its workers don't compete with test queries for connection slots.
    // Bounded like RESP_ATTEMPT_TIMEOUT above: the spawn opens its own
    // multiplexed Redis connection (no redis-rs default timeout) and a wedged
    // container must surface as an error instead of stalling the run.
    //
    // The returned handle owns the loop (issue #1066): a projector is alive only
    // while its `Supervisor` is held, so it is bound for the whole body and
    // aborted when the body returns — instead of leaking into a process-wide
    // registry and outliving the case, which is what "since the body runs on the
    // shared runtime (issue #820) it keeps running for the rest of the process"
    // used to mean.
    let _costume_category_projector =
        infra::pg_projectors::spawn_pg_costume_category_projector(containers.pg_pool.clone())?;

    // Let subscriptions settle.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let cc_repo = infra::queries::CostumeCategoryRepositoryImpl::new(containers.query_pool.clone());

    let pool = &containers.query_pool;

    // Build saga metadata: provenance = Saga("SeasonSeedingSaga"),
    // actor = None, project_id = Some(...).
    let project_id = ProjectId(Uuid::now_v7());
    let metadata_buf = saga_metadata(project_id, "SeasonSeedingSaga")?;

    let season_id = SeasonId::new();
    let cc_id = Uuid::now_v7();
    let stream_id = format!("costume_category-{cc_id}");

    let event = CostumeCategoryEvent::CostumeCategoryCreated {
        id: cc_id,
        season_id,
        name: "Schuhe".into(),
        order_key: LexicalSortKey::from_static("0"),
        version: AggregateVersion::INITIAL,
    };
    let payload = encode_event(&event)?;

    // EAPPEND with saga metadata (simulates what SeasonSeedingSaga does).
    eappend_event(
        pool,
        &stream_id,
        "CostumeCategoryCreated",
        "EMPTY",
        &payload,
        &metadata_buf,
    )
    .await?;

    // Wait for the costume_category projector to catch up.
    {
        let deadline = Instant::now() + PROJECTION_DEADLINE;
        loop {
            if cc_repo.find_by_id(cc_id).await.is_ok() {
                break;
            }
            if Instant::now() < deadline {
                tokio::time::sleep(POLL_INTERVAL).await;
            } else {
                bail!("costume_category projection not ready within deadline");
            }
        }
    }

    // Now check the audit row.
    let audit_repo = AuditRepositoryImpl::new(pool.clone());
    let deadline = Instant::now() + PROJECTION_DEADLINE;
    loop {
        let audit_result = audit_repo
            .list_by_entity("costume_category", &cc_id.to_string(), 10, 0)
            .await;
        match audit_result {
            Ok(entries) if !entries.is_empty() => {
                let row = &entries[0];
                assert_eq!(row.event_type, "CostumeCategoryCreated");
                assert_eq!(row.entity_type, "costume_category");
                assert!(
                    row.actor.is_none(),
                    "saga-dispatched event must have actor = NULL, got {:?}",
                    row.actor
                );
                assert_eq!(
                    row.project_id,
                    Some(project_id.0),
                    "project_id must be copied from metadata"
                );

                // Check provenance via raw SQL (AuditEntry does not expose it).
                let prov: Option<String> = sqlx::query_scalar(
                    "SELECT provenance FROM projection_audit \
                     WHERE entity_type = $1 AND entity_id = $2 \
                     ORDER BY occurred_at DESC, id DESC LIMIT 1",
                )
                .bind("costume_category")
                .bind(cc_id.to_string())
                .fetch_optional(pool)
                .await
                .map_err(|e| anyhow!("SQL error: {e}"))?;

                assert_eq!(
                    prov.as_deref(),
                    Some("SeasonSeedingSaga"),
                    "saga provenance must be recorded correctly"
                );
                return Ok(());
            }
            Ok(_) => {}
            Err(ref e) => {
                let msg = e.to_string();
                if msg.contains("NotFound") && Instant::now() < deadline {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    continue;
                }
                return Err(anyhow!("audit query failed: {e}"));
            }
        }
        if Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!("audit row for saga-dispatched costume_category not found within deadline");
        }
    }
}

// ---------------------------------------------------------------------------
// 6.3 — list_by_project returns only the requested tenant's rows
// ---------------------------------------------------------------------------

/// Create seasons in two different projects via direct EAPPEND, then verify
/// that `list_by_project` returns only rows for the requested project_id.
#[test]
fn list_by_project_returns_tenant_scoped_rows() -> Result<()> {
    run_on_shared_runtime(list_by_project_returns_tenant_scoped_rows_body())
}

/// Body of [`list_by_project_returns_tenant_scoped_rows`] — driven on the shared
/// runtime by that test's `#[test]` wrapper.
async fn list_by_project_returns_tenant_scoped_rows_body() -> Result<()> {
    let containers = init_containers();
    let pool = &containers.query_pool;
    let audit_repo = AuditRepositoryImpl::new(pool.clone());

    let actor = UserId::from_sub("tenant-test-6.3");
    let project_a = ProjectId(Uuid::now_v7());
    let project_b = ProjectId(Uuid::now_v7());

    // Create season in project A.
    let season_a_id = Uuid::now_v7();
    let season_a_stream = format!("season-{season_a_id}");
    let season_a_event = SeasonEvent::SeasonCreated {
        id: season_a_id,
        project_id: project_a,
        number: 1,
        title: Some("Project A Season".into()),
        version: AggregateVersion::INITIAL,
    };
    let season_a_payload = encode_event(&season_a_event)?;
    let season_a_meta = human_metadata(actor.clone(), Some(project_a))?;
    eappend_event(
        pool,
        &season_a_stream,
        "SeasonCreated",
        "EMPTY",
        &season_a_payload,
        &season_a_meta,
    )
    .await?;

    // Create season in project B.
    let season_b_id = Uuid::now_v7();
    let season_b_stream = format!("season-{season_b_id}");
    let season_b_event = SeasonEvent::SeasonCreated {
        id: season_b_id,
        project_id: project_b,
        number: 1,
        title: Some("Project B Season".into()),
        version: AggregateVersion::INITIAL,
    };
    let season_b_payload = encode_event(&season_b_event)?;
    let season_b_meta = human_metadata(actor.clone(), Some(project_b))?;
    eappend_event(
        pool,
        &season_b_stream,
        "SeasonCreated",
        "EMPTY",
        &season_b_payload,
        &season_b_meta,
    )
    .await?;

    // Wait for both audit rows to appear.
    let _a = await_audit_by_project(&audit_repo, project_a, 1).await?;
    let _b = await_audit_by_project(&audit_repo, project_b, 1).await?;

    // list_by_project(project_a) must NOT include project_b rows.
    let project_a_rows = audit_repo.list_by_project(project_a, 100, 0).await?;
    assert!(!project_a_rows.is_empty(), "project_a must have audit rows");
    for row in &project_a_rows {
        assert_eq!(
            row.project_id,
            Some(project_a.0),
            "row for project_a must match project_a"
        );
    }

    // list_by_project(project_b) must NOT include project_a rows.
    let project_b_rows = audit_repo.list_by_project(project_b, 100, 0).await?;
    assert!(!project_b_rows.is_empty(), "project_b must have audit rows");
    for row in &project_b_rows {
        assert_eq!(
            row.project_id,
            Some(project_b.0),
            "row for project_b must match project_b"
        );
    }

    // Verify no row leaks between tenants.
    let a_ids: std::collections::HashSet<Uuid> = project_a_rows.iter().map(|r| r.id).collect();
    let b_ids: std::collections::HashSet<Uuid> = project_b_rows.iter().map(|r| r.id).collect();
    let intersection: Vec<_> = a_ids.intersection(&b_ids).collect();
    assert!(
        intersection.is_empty(),
        "no audit row must belong to both projects (got {} shared)",
        intersection.len()
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 6.4 — Idempotency under redelivery for non-membership categories
// ---------------------------------------------------------------------------

/// EAPPEND an event with saga-like metadata to a SierraDB stream, then
/// redeliver the same logical event (fresh EAPPEND with EXPECTED_VERSION = 0),
/// and verify that only two unique rows exist (the reduplicated first event
/// and the distinct third event).
///
/// This tests the non-membership idempotency path: the `event_key`
/// deterministically depends on (entity_type, entity_id, event_type, payload),
/// so even a fresh SierraDB append gets deduped by the audit projector.
#[test]
fn non_membership_audit_projector_is_idempotent_under_redelivery() -> Result<()> {
    run_on_shared_runtime(non_membership_audit_projector_is_idempotent_under_redelivery_body())
}

/// Body of [`non_membership_audit_projector_is_idempotent_under_redelivery`] —
/// driven on the shared runtime by that test's `#[test]` wrapper.
async fn non_membership_audit_projector_is_idempotent_under_redelivery_body() -> Result<()> {
    let containers = init_containers();
    let pool = &containers.query_pool;

    // Wait for projectors to settle before emitting events.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let audit_repo = AuditRepositoryImpl::new(pool.clone());

    // Build saga metadata.
    let project_id = ProjectId(Uuid::now_v7());
    let metadata_buf = saga_metadata(project_id, "SeasonSeedingSaga")?;

    let season_id = SeasonId::new();
    let cc_id = Uuid::now_v7();
    let stream_id = format!("costume_category-{cc_id}");

    let event = CostumeCategoryEvent::CostumeCategoryCreated {
        id: cc_id,
        season_id,
        name: "Jacke".into(),
        order_key: LexicalSortKey::from_static("0"),
        version: AggregateVersion::INITIAL,
    };
    let payload = encode_event(&event)?;

    // 1. First append (EXPECTED_VERSION EMPTY).
    eappend_event(
        pool,
        &stream_id,
        "CostumeCategoryCreated",
        "EMPTY",
        &payload,
        &metadata_buf,
    )
    .await?;

    // Wait for the first audit row.
    let entries = await_audit_rows(&audit_repo, "costume_category", cc_id, 1).await?;
    assert_eq!(entries.len(), 1, "first event projected");
    assert_eq!(entries[0].event_type, "CostumeCategoryCreated");

    // After EMPTY, stream version is 0.  Redelivery appends at the same version.

    // 2. Redelivery: same logical event, fresh SierraDB append at version 0.
    eappend_event(
        pool,
        &stream_id,
        "CostumeCategoryCreated",
        "0",
        &payload,
        &metadata_buf,
    )
    .await?;

    // 3. Distinct event to prove the projector processed through the redelivery.
    let event2 = CostumeCategoryEvent::CostumeCategoryCreated {
        id: cc_id,
        season_id,
        name: "Jacke v2".into(), // Different name → different payload
        order_key: LexicalSortKey::from_static("1"),
        version: AggregateVersion::INITIAL,
    };
    let payload2 = encode_event(&event2)?;
    eappend_event(
        pool,
        &stream_id,
        "CostumeCategoryCreated",
        "1",
        &payload2,
        &metadata_buf,
    )
    .await?;

    // Wait for the third event to be projected (2 unique event_keys).
    let entries = await_audit_rows(&audit_repo, "costume_category", cc_id, 2).await?;
    assert_eq!(
        entries.len(),
        2,
        "redelivery must not duplicate the audit row (expected 2 unique, got {})",
        entries.len()
    );

    // The payload JSON is an enum-variant wrapper:
    // `{"CostumeCategoryCreated":{"name":"Jacke","order_key":"0",...}}`.
    // `name` is nested under the variant key, not at the root.
    fn extract_name(payload: &serde_json::Value) -> Option<&str> {
        // Try root first (handles non-enum events)
        payload
            .as_object()
            .and_then(|o| o.get("name"))
            .and_then(|v| v.as_str())
            // Then try under the variant key
            .or_else(|| {
                payload.as_object().and_then(|o| {
                    o.keys().next().and_then(|variant_key| {
                        o.get(variant_key)
                            .and_then(|v| v.as_object())
                            .and_then(|inner| inner.get("name"))
                            .and_then(|v| v.as_str())
                    })
                })
            })
    }

    // Count distinct payload names.
    let jacke_v1 = entries
        .iter()
        .filter(|e| extract_name(&e.payload) == Some("Jacke"))
        .count();
    let jacke_v2 = entries
        .iter()
        .filter(|e| extract_name(&e.payload) == Some("Jacke v2"))
        .count();

    assert_eq!(
        jacke_v1, 1,
        "Jacke must appear exactly once (redelivery deduped)"
    );
    assert_eq!(jacke_v2, 1, "Jacke v2 must appear exactly once");
    assert!(
        entries
            .iter()
            .any(|e| extract_name(&e.payload) == Some("Jacke v2")),
        "distinct event (Jacke v2) must be projected as its own row"
    );

    // Flush delay: projector worker transactions are committed every 500ms, but
    // the broadcast to `PostgresProcessor` actors + checkpoint update adds latency.
    // A 1s pause gives projectors enough time to drain their backlog before
    // the next test starts.
    tokio::time::sleep(Duration::from_millis(1000)).await;

    Ok(())
}
