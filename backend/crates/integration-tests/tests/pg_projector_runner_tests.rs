// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! ADR-044 (issue #1145): integration tests for the PostgreSQL projector
//! runner (`PgProjectorRunner`).
//!
//! Covered against a real PostgreSQL 16 container with the real migrations:
//!
//!   * **Live catch-up** — a long poll interval is set (`60 s`) and the runner
//!     is proven to wake on `pg_notify('es_events')` from the event store's
//!     append transaction instead of waiting for the poll timer.
//!   * **Idempotent replay** — resetting `event_store.es_checkpoints` to `0`
//!     replays the whole batch without duplicating projection rows, and the
//!     `ProjectorHealthRepository::event_store_checkpoint_progress` adapter
//!     reports the PostgreSQL cursor.
//!   * **`#404` savepoint-skip** — a 23505 on an authoritative ADR-036
//!     constraint rolls back the event's partial writes, advances the
//!     checkpoint, and records **no** dead-letter row.
//!   * **`#37` dead-letter** — a permanently failing event (SQLSTATE `23502`
//!     from a real NOT NULL violation) is retried, recorded in
//!     `projection_dead_letter`, and the checkpoint advances so the following
//!     event is still projected.
//!   * **Graceful shutdown** — `run` flushes a pending partial batch before
//!     returning `Ok(())`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic are the assertion mechanism, AGENTS.md §3"
)]
mod fixtures;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use async_trait::async_trait;
use breakdown_core::es::{EventStore, ExpectedVersion, StoredEvent};
// Trait methods (list_dead_letters/dead_letter_count) on the concrete adapter.
use breakdown_core::ops::ProjectorHealthRepository as _;
use breakdown_core::shared::EventMetadata;
use infra::ai::worker_loop::shutdown_signal;
use infra::pg_event_store::{APPEND_ORDER_LOCK_KEY, PgEventStore};
use infra::pg_projectors::{PgEventHandler, PgProjectorRunner, ProcessOutcome, TEST_POLL_INTERVAL};
use infra::projectors::ProjectorHealthRepository;
use sqlx::error::DatabaseError;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::error::Error as StdError;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt, ReuseDirective};
use testcontainers_modules::postgres::Postgres as PostgresImage;
use tokio::sync::Notify;
use uuid::Uuid;

const POLL_DEADLINE: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const PROJECTOR_NAME: &str = "pg_runner_test";
const CATEGORIES: &[&str] = &["pg_runner_test"];
const SECOND_CATEGORIES: &[&str] = &["pg_runner_test_second"];

/// Starts a PostgreSQL 16 container and applies the real schema.
///
/// Mirrors `pg_event_store_concurrency.rs`: the shared fixture default
/// (`postgres:11-alpine`) cannot run the SQL/JSON `IS JSON OBJECT` predicate
/// of migration `20261217000001`, while CI runs `postgres:16-alpine`.
///
/// Container reuse is disabled for this suite: every test creates fixed
/// tables, checkpoints and dead-letter rows, so a reused container would keep
/// stale state (and parallel tests would collide on the same fixed names).
async fn spawn_postgres_16(
    max_connections: u32,
) -> Result<(PgPool, ContainerAsync<PostgresImage>)> {
    let container = fixtures::build_postgres_container_request()
        .with_tag("16-alpine")
        .with_reuse(ReuseDirective::Never)
        .start()
        .await?;
    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(5432).await?;
    let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&url)
        .await?;
    sqlx::query("SELECT 1").fetch_one(&pool).await?;
    sqlx::migrate!("../infra/migrations").run(&pool).await?;
    Ok((pool, container))
}

/// A second pool on the same database with a unique `application_name`, so
/// `pg_stat_activity` probes match only this test's listener connections.
async fn scoped_pool(pool: &PgPool, application_name: &str) -> Result<PgPool> {
    let options = (*pool.connect_options())
        .clone()
        .application_name(application_name);
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?)
}

/// A pool whose connections default to `REPEATABLE READ`, so a batch paused by
/// a competing row lock keeps the pre-lock snapshot after the lock is released.
async fn scoped_repeatable_read_pool(pool: &PgPool, application_name: &str) -> Result<PgPool> {
    let options = (*pool.connect_options())
        .clone()
        .application_name(application_name)
        .options([("default_transaction_isolation", "repeatable read")]);
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?)
}

async fn create_test_tables(pool: &PgPool) -> Result<()> {
    sqlx::query(
        r#"
        CREATE TABLE pg_runner_projection (
            global_position BIGINT PRIMARY KEY,
            event_type TEXT NOT NULL,
            stream_id TEXT NOT NULL
        )
        "#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"
        CREATE TABLE pg_runner_invariant_partial (
            global_position BIGINT PRIMARY KEY
        )
        "#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"
        CREATE TABLE pg_runner_poison (
            global_position BIGINT PRIMARY KEY,
            required TEXT NOT NULL
        )
        "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn append_test_event(store: &PgEventStore, stream_id: &str, event_type: &str) -> Result<i64> {
    let appended = store
        .append_to_stream(
            stream_id,
            "pg_runner_test",
            ExpectedVersion::Any,
            &[(event_type.to_owned(), br#"{"test":true}"#.to_vec())],
            &EventMetadata::default(),
        )
        .await?;
    Ok(appended.last_global_position)
}

async fn projection_row_count(pool: &PgPool) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM pg_runner_projection")
            .fetch_one(pool)
            .await?,
    )
}

async fn checkpoint_for(pool: &PgPool, projector: &str) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        r#"
        SELECT last_global_position
        FROM event_store.es_checkpoints
        WHERE projector_name = $1
        "#,
    )
    .bind(projector)
    .fetch_optional(pool)
    .await?)
}

async fn dead_letter_count(pool: &PgPool) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM projection_dead_letter")
            .fetch_one(pool)
            .await?,
    )
}

/// Polls until `pg_runner_projection` holds `expected` rows.
async fn await_projection_rows(pool: &PgPool, expected: i64, context: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + POLL_DEADLINE;
    loop {
        let count = projection_row_count(pool).await?;
        if count == expected {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("{context}: expected {expected} projected rows, got {count}");
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Polls until the runner's initial empty batch has committed its checkpoint
/// row, proving startup catch-up finished before a test appends its event.
async fn await_initial_checkpoint(pool: &PgPool, projector: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + POLL_DEADLINE;
    loop {
        if checkpoint_for(pool, projector).await?.is_some() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "projector `{projector}` did not commit its initial checkpoint within {POLL_DEADLINE:?}"
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Polls `pg_stat_activity` until the runner's pooled listener connection has
/// executed `LISTEN` on the `es_events` channel.
async fn await_listener_ready(pool: &PgPool, application_name: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + POLL_DEADLINE;
    loop {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT count(*) FROM pg_stat_activity
            WHERE application_name = $1 AND query ILIKE 'LISTEN%'
            "#,
        )
        .bind(application_name)
        .fetch_one(pool)
        .await?;
        if count > 0 {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "projector listener for `{application_name}` did not run LISTEN within {POLL_DEADLINE:?}"
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Polls `pg_stat_activity` until the backend for `application_name` is
/// blocked on a PostgreSQL lock whose statement contains `query_fragment`.
async fn await_backend_lock_wait(
    pool: &PgPool,
    application_name: &str,
    query_fragment: &str,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + POLL_DEADLINE;
    loop {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT count(*) FROM pg_stat_activity
            WHERE wait_event_type = 'Lock'
              AND application_name = $1
              AND query LIKE $2
            "#,
        )
        .bind(application_name)
        .bind(format!("%{query_fragment}%"))
        .fetch_one(pool)
        .await?;
        if count > 0 {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "backend `{application_name}` did not block on `{query_fragment}` within {POLL_DEADLINE:?}"
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Handler that records each projected event idempotently.
struct RecordingHandler;

/// Handler with an explicit projector name and category set, recording each
/// handled event idempotently in the shared projection table.
struct NamedRecordingHandler {
    projector_name: &'static str,
    categories: &'static [&'static str],
}

#[async_trait]
impl PgEventHandler for NamedRecordingHandler {
    fn projector_name(&self) -> &'static str {
        self.projector_name
    }

    fn categories(&self) -> &'static [&'static str] {
        self.categories
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

/// Handler that records the `global_position` of every handled event, so a
/// test can assert the exact processing order.
struct OrderRecordingHandler {
    handled_positions: Arc<Mutex<Vec<i64>>>,
}

#[async_trait]
impl PgEventHandler for OrderRecordingHandler {
    fn projector_name(&self) -> &'static str {
        PROJECTOR_NAME
    }

    fn categories(&self) -> &'static [&'static str] {
        CATEGORIES
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        self.handled_positions
            .lock()
            .unwrap()
            .push(event.global_position);
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl PgEventHandler for RecordingHandler {
    fn projector_name(&self) -> &'static str {
        PROJECTOR_NAME
    }

    fn categories(&self) -> &'static [&'static str] {
        CATEGORIES
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

/// Handler that simulates a `#404` authoritative uniqueness violation after a
/// partial write, proving the savepoint rollback drops the partial row.
struct InvariantSkipHandler;

#[async_trait]
impl PgEventHandler for InvariantSkipHandler {
    fn projector_name(&self) -> &'static str {
        "pg_runner_invariant_skip"
    }

    fn categories(&self) -> &'static [&'static str] {
        CATEGORIES
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        if event.event_type == "InvariantConflict" {
            sqlx::query("INSERT INTO pg_runner_invariant_partial (global_position) VALUES ($1)")
                .bind(event.global_position)
                .execute(&mut **tx)
                .await?;
            return Err(authoritative_unique_violation());
        }
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

/// Handler that trips a real NOT NULL violation (SQLSTATE `23502`, class 23)
/// for `PoisonEvent` and projects other events normally.
struct PermanentErrorHandler;

#[async_trait]
impl PgEventHandler for PermanentErrorHandler {
    fn projector_name(&self) -> &'static str {
        PROJECTOR_NAME
    }

    fn categories(&self) -> &'static [&'static str] {
        CATEGORIES
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        if event.event_type == "PoisonEvent" {
            sqlx::query("INSERT INTO pg_runner_poison (global_position, required) VALUES ($1, $2)")
                .bind(event.global_position)
                .bind(Option::<String>::None)
                .execute(&mut **tx)
                .await?;
        }
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

/// Minimal stand-in for a Postgres 23505 `DatabaseError` on the authoritative
/// `uq_projection_scene_shoot_pair` constraint.
#[derive(Debug)]
struct FakeUniqueViolation {
    code: String,
    constraint: Option<String>,
}

impl std::fmt::Display for FakeUniqueViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "duplicate key value violates unique constraint")
    }
}

impl StdError for FakeUniqueViolation {}

impl DatabaseError for FakeUniqueViolation {
    fn message(&self) -> &'static str {
        "duplicate key value violates unique constraint"
    }
    fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
        Some(std::borrow::Cow::Borrowed(&self.code))
    }
    fn constraint(&self) -> Option<&str> {
        self.constraint.as_deref()
    }
    fn kind(&self) -> sqlx::error::ErrorKind {
        sqlx::error::ErrorKind::UniqueViolation
    }
    fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
        self
    }
    fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
        self
    }
    fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
        self
    }
}

fn authoritative_unique_violation() -> sqlx::Error {
    sqlx::Error::Database(Box::new(FakeUniqueViolation {
        code: "23505".to_owned(),
        constraint: Some("uq_projection_scene_shoot_pair".to_owned()),
    }))
}

/// Live catch-up: with a 60 s poll interval the runner can only project the
/// newly appended event promptly because `pg_notify('es_events')` wakes it.
#[tokio::test]
async fn run_wakes_on_pg_notify_and_projects_live_event() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let app_name = format!("pg_runner_notify_{}", Uuid::now_v7());
    let listener_pool = scoped_pool(&pool, &app_name).await?;

    let runner = PgProjectorRunner::new(listener_pool.clone(), Arc::new(RecordingHandler))
        .with_batch_size(10)?
        .with_poll_interval(Duration::from_secs(60));
    let (shutdown_tx, shutdown_rx) = shutdown_signal();
    let run_handle = tokio::spawn(async move { runner.run(shutdown_rx).await });

    // Wait until the listener connection is actually subscribed and the initial
    // empty batch has committed, so the appended event cannot be consumed by
    // startup catch-up and must wake the 60 s poll loop through NOTIFY.
    await_listener_ready(&pool, &app_name).await?;
    await_initial_checkpoint(&pool, PROJECTOR_NAME).await?;

    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());
    append_test_event(&store, &stream_id, "LiveEvent").await?;

    await_projection_rows(&pool, 1, "NOTIFY wake-up catch-up").await?;

    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(10), run_handle).await???;
    assert_eq!(projection_row_count(&pool).await?, 1);
    Ok(())
}

/// Replaying from a reset checkpoint re-invokes the handler without
/// duplicating rows, and the health adapter reports the PostgreSQL cursor.
#[tokio::test]
async fn replay_from_reset_checkpoint_is_idempotent_and_health_reports_cursor() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let runner = PgProjectorRunner::new(pool.clone(), Arc::new(RecordingHandler));
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());

    let first = append_test_event(&store, &stream_id, "FirstEvent").await?;
    let second = append_test_event(&store, &stream_id, "SecondEvent").await?;
    assert!(second > first);

    let outcome = runner.process_once().await?;
    assert_eq!(
        outcome,
        ProcessOutcome {
            fetched: 2,
            processed: 2,
            skipped: 0,
            dead_lettered: 0,
            last_global_position: second,
        }
    );
    assert_eq!(projection_row_count(&pool).await?, 2);
    assert_eq!(checkpoint_for(&pool, PROJECTOR_NAME).await?, Some(second));

    // Reset the cursor to zero and replay: the handler runs again but its
    // ON CONFLICT guard keeps the projection idempotent.
    sqlx::query(
        "UPDATE event_store.es_checkpoints SET last_global_position = 0 WHERE projector_name = $1",
    )
    .bind(PROJECTOR_NAME)
    .execute(&pool)
    .await?;
    let replay = runner.process_once().await?;
    assert_eq!(replay.processed, 2);
    assert_eq!(replay.last_global_position, second);
    assert_eq!(projection_row_count(&pool).await?, 2);
    assert_eq!(checkpoint_for(&pool, PROJECTOR_NAME).await?, Some(second));

    // The PostgreSQL health branch of ProjectorHealthRepository reads the
    // event_store cursor and maps it to partition 0.
    let health = ProjectorHealthRepository::new(pool.clone());
    let progress = health.event_store_checkpoint_progress().await?;
    let entry = progress
        .iter()
        .find(|entry| entry.projection_id == PROJECTOR_NAME)
        .expect("health progress must include the runner's checkpoint");
    assert_eq!(entry.partition_id, 0);
    assert_eq!(entry.sequence, second);
    Ok(())
}

/// A 23505 on an authoritative ADR-036 constraint skips the event through the
/// savepoint, rolls back its partial write, advances the checkpoint, and
/// writes no dead-letter row.
#[tokio::test]
async fn authoritative_uniqueness_violation_skips_and_advances_checkpoint() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let runner = PgProjectorRunner::new(pool.clone(), Arc::new(InvariantSkipHandler));
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());

    let conflict_position = append_test_event(&store, &stream_id, "InvariantConflict").await?;
    let ok_position = append_test_event(&store, &stream_id, "OkEvent").await?;

    let outcome = runner.process_once().await?;
    assert_eq!(outcome.fetched, 2);
    assert_eq!(outcome.skipped, 1);
    assert_eq!(outcome.processed, 1);
    assert_eq!(outcome.dead_lettered, 0);
    assert_eq!(outcome.last_global_position, ok_position);

    // The partial write inside the savepoint must be rolled back.
    let partial: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_runner_invariant_partial WHERE global_position = $1",
    )
    .bind(conflict_position)
    .fetch_one(&pool)
    .await?;
    assert_eq!(partial, 0, "savepoint rollback must drop the partial write");

    // Only the non-conflicting event produced a projection row.
    let projected: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_runner_projection WHERE global_position = $1")
            .bind(ok_position)
            .fetch_one(&pool)
            .await?;
    assert_eq!(projected, 1);

    assert_eq!(
        checkpoint_for(&pool, "pg_runner_invariant_skip").await?,
        Some(ok_position)
    );
    assert_eq!(
        dead_letter_count(&pool).await?,
        0,
        "a #404 savepoint-skip must not be dead-lettered"
    );
    Ok(())
}

/// A permanent SQLSTATE 23 failure is dead-lettered after the retry budget and
/// the checkpoint advances so the following event is still projected.
#[tokio::test]
async fn permanent_sqlstate_23_error_dead_letters_and_advances_checkpoint() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let runner = PgProjectorRunner::new(pool.clone(), Arc::new(PermanentErrorHandler));
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());

    let poison_position = append_test_event(&store, &stream_id, "PoisonEvent").await?;
    let ok_position = append_test_event(&store, &stream_id, "GoodEvent").await?;

    let outcome = runner.process_once().await?;
    assert_eq!(outcome.fetched, 2);
    assert_eq!(outcome.dead_lettered, 1);
    assert_eq!(outcome.processed, 1);
    assert_eq!(outcome.last_global_position, ok_position);

    // The poison event is recorded once with its SQLSTATE and attempt count.
    let row = sqlx::query(
        r#"
        SELECT partition_id, sequence, stream_id, event_name, sqlstate, attempts, error_message
        FROM projection_dead_letter
        WHERE projection_id = $1
        "#,
    )
    .bind(PROJECTOR_NAME)
    .fetch_one(&pool)
    .await?;
    let partition_id: i16 = row.try_get("partition_id")?;
    let sequence: i64 = row.try_get("sequence")?;
    let stream: String = row.try_get("stream_id")?;
    let event_name: String = row.try_get("event_name")?;
    let sqlstate: Option<String> = row.try_get("sqlstate")?;
    let attempts: i32 = row.try_get("attempts")?;
    let error_message: String = row.try_get("error_message")?;
    assert_eq!(partition_id, 0);
    assert_eq!(sequence, poison_position);
    assert_eq!(stream, stream_id);
    assert_eq!(event_name, "PoisonEvent");
    assert_eq!(sqlstate.as_deref(), Some("23502"));
    assert_eq!(attempts, 5);
    assert!(!error_message.is_empty());

    // The following event was still projected and the checkpoint advanced past
    // the dead-lettered position.
    let projected: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_runner_projection WHERE global_position = $1")
            .bind(ok_position)
            .fetch_one(&pool)
            .await?;
    assert_eq!(projected, 1);
    let poisoned_projected: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_runner_projection WHERE global_position = $1")
            .bind(poison_position)
            .fetch_one(&pool)
            .await?;
    assert_eq!(poisoned_projected, 0);
    assert_eq!(
        checkpoint_for(&pool, PROJECTOR_NAME).await?,
        Some(ok_position)
    );

    // The dead-letter is visible through the existing health port as well.
    let health = ProjectorHealthRepository::new(pool.clone());
    assert_eq!(health.dead_letter_count().await?, 1);
    let entries = health.list_dead_letters(10).await?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].projection_id, PROJECTOR_NAME);
    assert_eq!(entries[0].sequence, poison_position);
    Ok(())
}

/// A pre-set shutdown signal still drains the pending partial batch before
/// `run` returns `Ok(())`.
#[tokio::test]
async fn graceful_shutdown_flushes_partial_batch_before_exit() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let runner = PgProjectorRunner::new(pool.clone(), Arc::new(RecordingHandler))
        .with_batch_size(10)?
        .with_poll_interval(Duration::from_secs(60));
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());

    let mut last_position = 0;
    for index in 0..3 {
        last_position = append_test_event(&store, &stream_id, &format!("Event{index}")).await?;
    }

    let (shutdown_tx, shutdown_rx) = shutdown_signal();
    shutdown_tx.send(true).unwrap();

    tokio::time::timeout(Duration::from_secs(10), runner.run(shutdown_rx)).await??;

    assert_eq!(
        projection_row_count(&pool).await?,
        3,
        "shutdown must flush the pending partial batch before returning"
    );
    assert_eq!(
        checkpoint_for(&pool, PROJECTOR_NAME).await?,
        Some(last_position)
    );
    Ok(())
}

/// `with_batch_size` rejects zero and negative limits instead of silently
/// fetching zero rows and leaving the backlog unprocessed forever.
#[tokio::test]
async fn with_batch_size_rejects_non_positive_values() -> Result<()> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://postgres:postgres@localhost/postgres")?;
    let handler: Arc<dyn PgEventHandler> = Arc::new(RecordingHandler);
    assert!(
        PgProjectorRunner::new(pool.clone(), Arc::clone(&handler))
            .with_batch_size(0)
            .is_err()
    );
    assert!(
        PgProjectorRunner::new(pool, handler)
            .with_batch_size(-1)
            .is_err()
    );
    Ok(())
}

/// Handler tripping a transient SQLSTATE `40P01` deadlock on `TransientEvent`
/// and recording how many times the runner invoked it.
struct TransientErrorHandler {
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl PgEventHandler for TransientErrorHandler {
    fn projector_name(&self) -> &'static str {
        "pg_runner_transient"
    }

    fn categories(&self) -> &'static [&'static str] {
        CATEGORIES
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        if event.event_type == "TransientEvent" {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            return Err(transient_deadlock());
        }
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

#[derive(Debug)]
struct FakeTransientFailure;

impl std::fmt::Display for FakeTransientFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "deadlock detected")
    }
}

impl StdError for FakeTransientFailure {}

impl DatabaseError for FakeTransientFailure {
    fn message(&self) -> &'static str {
        "deadlock detected"
    }
    fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
        Some(std::borrow::Cow::Borrowed("40P01"))
    }
    fn constraint(&self) -> Option<&str> {
        None
    }
    fn kind(&self) -> sqlx::error::ErrorKind {
        sqlx::error::ErrorKind::Other
    }
    fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
        self
    }
    fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
        self
    }
    fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
        self
    }
}

fn transient_deadlock() -> sqlx::Error {
    sqlx::Error::Database(Box::new(FakeTransientFailure))
}

/// A transient handler error propagates immediately (no in-batch retry) and
/// rolls back earlier events' writes and the checkpoint update.
#[tokio::test]
async fn transient_error_rolls_back_batch_without_retry() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let attempts = Arc::new(AtomicUsize::new(0));
    let runner = PgProjectorRunner::new(
        pool.clone(),
        Arc::new(TransientErrorHandler {
            attempts: Arc::clone(&attempts),
        }),
    );
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());

    append_test_event(&store, &stream_id, "NormalEvent").await?;
    append_test_event(&store, &stream_id, "TransientEvent").await?;

    let error = runner
        .process_once()
        .await
        .expect_err("transient 40P01 must propagate to the supervisor");
    assert!(
        matches!(error, sqlx::Error::Database(_)),
        "expected a database error, got {error:?}"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a transient error must not consume the permanent-error retry budget"
    );
    assert_eq!(
        projection_row_count(&pool).await?,
        0,
        "rolling back the batch must drop writes from earlier events"
    );
    assert_eq!(checkpoint_for(&pool, "pg_runner_transient").await?, None);
    assert_eq!(dead_letter_count(&pool).await?, 0);
    Ok(())
}

/// Pauses on the first event until released, so a test can append another
/// event while the runner is mid-batch.
struct PausingOnceHandler {
    started: Arc<Notify>,
    release: Arc<Notify>,
    paused: AtomicBool,
}

#[async_trait]
impl PgEventHandler for PausingOnceHandler {
    fn projector_name(&self) -> &'static str {
        PROJECTOR_NAME
    }

    fn categories(&self) -> &'static [&'static str] {
        CATEGORIES
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> std::result::Result<(), sqlx::Error> {
        if !self.paused.swap(true, Ordering::SeqCst) {
            self.started.notify_one();
            self.release.notified().await;
        }
        sqlx::query(
            r#"
            INSERT INTO pg_runner_projection (global_position, event_type, stream_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (global_position) DO NOTHING
            "#,
        )
        .bind(event.global_position)
        .bind(&event.event_type)
        .bind(&event.stream_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

/// The shutdown drain is bounded to the events pending when shutdown was
/// observed: an event appended while the drain is mid-batch stays unprojected
/// until the next wake-up instead of keeping `run` alive.
#[tokio::test]
async fn shutdown_drain_is_bounded_to_events_pending_at_shutdown() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let handler = Arc::new(PausingOnceHandler {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        paused: AtomicBool::new(false),
    });
    let runner = PgProjectorRunner::new(pool.clone(), handler)
        .with_batch_size(10)?
        .with_poll_interval(Duration::from_secs(60));
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());
    let first_position = append_test_event(&store, &stream_id, "PendingAtShutdown").await?;

    let (shutdown_tx, shutdown_rx) = shutdown_signal();
    shutdown_tx.send(true).unwrap();
    let runner_for_task = runner.clone();
    let run_handle = tokio::spawn(async move { runner_for_task.run(shutdown_rx).await });

    tokio::time::timeout(POLL_DEADLINE, started.notified()).await?;

    let late_position = append_test_event(&store, &stream_id, "LateEvent").await?;
    assert!(late_position > first_position);

    release.notify_one();
    tokio::time::timeout(POLL_DEADLINE, run_handle).await???;

    assert_eq!(projection_row_count(&pool).await?, 1);
    let late_projected: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_runner_projection WHERE global_position = $1")
            .bind(late_position)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        late_projected, 0,
        "the bounded shutdown drain must not chase an event appended after shutdown"
    );
    assert_eq!(
        checkpoint_for(&pool, PROJECTOR_NAME).await?,
        Some(first_position)
    );

    // The next wake-up/process_once handles the late event.
    let outcome = runner.process_once().await?;
    assert_eq!(outcome.processed, 1);
    assert_eq!(outcome.last_global_position, late_position);
    assert_eq!(projection_row_count(&pool).await?, 2);
    Ok(())
}

/// With a single-connection pool, `run` disables the listener (which would
/// retain the only connection) and still projects events through the polling
/// fallback instead of timing out on pool acquisition.
#[tokio::test]
async fn run_with_single_connection_pool_uses_polling_fallback() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(1).await?;
    create_test_tables(&pool).await?;
    let runner = PgProjectorRunner::new(pool.clone(), Arc::new(RecordingHandler))
        .with_batch_size(10)?
        .with_poll_interval(TEST_POLL_INTERVAL);
    let (shutdown_tx, shutdown_rx) = shutdown_signal();
    let run_handle = tokio::spawn(async move { runner.run(shutdown_rx).await });

    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());
    append_test_event(&store, &stream_id, "SingleConnectionEvent").await?;

    await_projection_rows(&pool, 1, "single-connection polling fallback").await?;

    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(POLL_DEADLINE, run_handle).await???;
    Ok(())
}

/// Two runners sharing a two-connection batch pool each get their listener from
/// a dedicated connection instead of consuming both shared slots, so both keep
/// processing batches and shut down cleanly.
#[tokio::test]
async fn two_runners_sharing_two_connection_pool_stay_projecting() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(2).await?;
    create_test_tables(&pool).await?;
    let runner_one = PgProjectorRunner::new(
        pool.clone(),
        Arc::new(NamedRecordingHandler {
            projector_name: PROJECTOR_NAME,
            categories: CATEGORIES,
        }),
    )
    .with_batch_size(10)?
    .with_poll_interval(TEST_POLL_INTERVAL);
    let runner_two = PgProjectorRunner::new(
        pool.clone(),
        Arc::new(NamedRecordingHandler {
            projector_name: "pg_runner_test_second",
            categories: SECOND_CATEGORIES,
        }),
    )
    .with_batch_size(10)?
    .with_poll_interval(TEST_POLL_INTERVAL);
    let (shutdown_one, rx_one) = shutdown_signal();
    let (shutdown_two, rx_two) = shutdown_signal();
    let handle_one = tokio::spawn(async move { runner_one.run(rx_one).await });
    let handle_two = tokio::spawn(async move { runner_two.run(rx_two).await });

    // Each runner owns a distinct category, so two projection rows prove that
    // *both* runners acquired a shared-pool batch connection and projected
    // their own event instead of one listener starving the other runner.
    let store = PgEventStore::new(pool.clone());
    let metadata = EventMetadata::default();
    let events = vec![("SharedPoolEvent".to_owned(), br#"{"test":true}"#.to_vec())];
    let stream_one = format!("pg_runner_test-{}", Uuid::now_v7());
    let stream_two = format!("pg_runner_test_second-{}", Uuid::now_v7());
    let position_one = store
        .append_to_stream(
            &stream_one,
            "pg_runner_test",
            ExpectedVersion::Empty,
            &events,
            &metadata,
        )
        .await?
        .last_global_position;
    let position_two = store
        .append_to_stream(
            &stream_two,
            "pg_runner_test_second",
            ExpectedVersion::Empty,
            &events,
            &metadata,
        )
        .await?
        .last_global_position;
    await_projection_rows(&pool, 2, "two runners on a shared two-connection pool").await?;

    shutdown_one.send(true).unwrap();
    shutdown_two.send(true).unwrap();
    tokio::time::timeout(POLL_DEADLINE, handle_one).await???;
    tokio::time::timeout(POLL_DEADLINE, handle_two).await???;
    assert_eq!(
        checkpoint_for(&pool, PROJECTOR_NAME).await?,
        Some(position_one)
    );
    assert_eq!(
        checkpoint_for(&pool, "pg_runner_test_second").await?,
        Some(position_two)
    );
    Ok(())
}

/// Concurrent appends across streams are serialized from position allocation
/// through commit: while append A's transaction holds the event-store append
/// order lock, append B cannot commit a higher position first, so the runner
/// never advances its checkpoint past A's still-uncommitted lower position.
#[tokio::test]
async fn append_order_lock_prevents_visibility_gap_before_projector_checkpoint() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    create_test_tables(&pool).await?;
    let app_name = format!("pg_runner_append_order_{}", Uuid::now_v7());
    let store = PgEventStore::new(scoped_pool(&pool, &app_name).await?);
    let handled_positions = Arc::new(Mutex::new(Vec::new()));
    let runner = PgProjectorRunner::new(
        pool.clone(),
        Arc::new(OrderRecordingHandler {
            handled_positions: Arc::clone(&handled_positions),
        }),
    );

    // Simulate an in-flight append A: holding the append order lock and an
    // uncommitted row at position 1, exactly like append_in_tx between its
    // first INSERT and its commit.
    let stream_a = format!("pg_runner_test-{}", Uuid::now_v7());
    let mut tx_a = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(APPEND_ORDER_LOCK_KEY)
        .execute(&mut *tx_a)
        .await?;
    sqlx::query(
        "INSERT INTO event_store.es_streams (stream_id, category, current_version) VALUES ($1, $2, 0)",
    )
    .bind(&stream_a)
    .bind("pg_runner_test")
    .execute(&mut *tx_a)
    .await?;
    let event_payload: &[u8] = br#"{"test":true}"#;
    let metadata = serde_json::to_value(EventMetadata::default())?;
    let position_a: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO event_store.es_events
            (event_id, stream_id, stream_version, category, event_type, payload, metadata)
        VALUES ($1, $2, 0, $3, 'EventA', $4, $5)
        RETURNING global_position
        "#,
    )
    .bind(Uuid::now_v7())
    .bind(&stream_a)
    .bind("pg_runner_test")
    .bind(event_payload)
    .bind(&metadata)
    .fetch_one(&mut *tx_a)
    .await?;

    // Append B must block on the append order lock before allocating or
    // committing position 2; otherwise the runner could see position 2 while A
    // is still uncommitted and advance its checkpoint past position 1.
    let stream_b = format!("pg_runner_test-{}", Uuid::now_v7());
    let stream_b_for_task = stream_b.clone();
    let task = tokio::spawn(async move {
        let metadata = EventMetadata::default();
        let events = vec![("EventB".to_owned(), br#"{"test":true}"#.to_vec())];
        store
            .append_to_stream(
                &stream_b_for_task,
                "pg_runner_test",
                ExpectedVersion::Empty,
                &events,
                &metadata,
            )
            .await
    });

    await_backend_lock_wait(&pool, &app_name, "pg_advisory_xact_lock").await?;

    tx_a.commit().await?;
    let appended_b = task.await.expect("append task must not panic")?;
    assert!(
        appended_b.last_global_position > position_a,
        "B must commit after A's lower position"
    );

    let outcome = runner.process_once().await?;
    assert_eq!(outcome.fetched, 2);
    assert_eq!(outcome.processed, 2);
    assert_eq!(
        outcome.last_global_position,
        appended_b.last_global_position
    );
    assert_eq!(projection_row_count(&pool).await?, 2);
    assert_eq!(
        handled_positions.lock().unwrap().as_slice(),
        &[position_a, appended_b.last_global_position],
        "handler must receive the events in strict global_position order"
    );
    Ok(())
}

/// Shutdown first observed after an empty unbounded batch still drains the
/// event that committed after that batch's snapshot: the drain loop must
/// capture the watermark and run one bounded pass instead of returning with
/// the pending event unprocessed.
#[tokio::test]
async fn shutdown_after_empty_unbounded_batch_still_drains_pending_event() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(10).await?;
    create_test_tables(&pool).await?;
    let app_name = format!("pg_runner_empty_batch_{}", Uuid::now_v7());
    let runner_pool = scoped_repeatable_read_pool(&pool, &app_name).await?;
    let runner = PgProjectorRunner::new(runner_pool, Arc::new(RecordingHandler))
        .with_batch_size(10)?
        .with_poll_interval(Duration::from_secs(60));

    // Pre-create the checkpoint row and hold its row lock, so the runner's
    // first (unbounded) batch blocks on the INSERT ... ON CONFLICT statement
    // with its REPEATABLE READ snapshot already taken.
    sqlx::query(
        "INSERT INTO event_store.es_checkpoints (projector_name, last_global_position) VALUES ($1, 0)",
    )
    .bind(PROJECTOR_NAME)
    .execute(&pool)
    .await?;
    let mut tx_a = pool.begin().await?;
    sqlx::query(
        "SELECT last_global_position FROM event_store.es_checkpoints WHERE projector_name = $1 FOR UPDATE",
    )
    .bind(PROJECTOR_NAME)
    .execute(&mut *tx_a)
    .await?;

    let (shutdown_tx, shutdown_rx) = shutdown_signal();
    let run_handle = tokio::spawn(async move { runner.run(shutdown_rx).await });
    await_backend_lock_wait(&pool, &app_name, "es_checkpoints").await?;

    // Commit an event and request shutdown while the unbounded batch is paused;
    // its snapshot predates both. Releasing the row lock lets the batch finish
    // empty with shutdown now requested.
    let store = PgEventStore::new(pool.clone());
    let stream_id = format!("pg_runner_test-{}", Uuid::now_v7());
    let position = append_test_event(&store, &stream_id, "PendingDuringEmptyBatch").await?;
    shutdown_tx.send(true).unwrap();
    tx_a.commit().await?;

    tokio::time::timeout(POLL_DEADLINE, run_handle).await???;
    assert_eq!(
        projection_row_count(&pool).await?,
        1,
        "the event committed before shutdown must be drained after the empty unbounded batch"
    );
    assert_eq!(checkpoint_for(&pool, PROJECTOR_NAME).await?, Some(position));
    Ok(())
}
