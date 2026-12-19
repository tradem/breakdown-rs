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
use infra::pg_event_store::PgEventStore;
use infra::pg_projectors::{PgEventHandler, PgProjectorRunner, ProcessOutcome};
use infra::projectors::ProjectorHealthRepository;
use sqlx::error::DatabaseError;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::error::Error as StdError;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres as PostgresImage;
use uuid::Uuid;

const POLL_DEADLINE: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const PROJECTOR_NAME: &str = "pg_runner_test";
const CATEGORIES: &[&str] = &["pg_runner_test"];

/// Starts a PostgreSQL 16 container and applies the real schema.
///
/// Mirrors `pg_event_store_concurrency.rs`: the shared fixture default
/// (`postgres:11-alpine`) cannot run the SQL/JSON `IS JSON OBJECT` predicate
/// of migration `20261217000001`, while CI runs `postgres:16-alpine`.
async fn spawn_postgres_16(
    max_connections: u32,
) -> Result<(PgPool, ContainerAsync<PostgresImage>)> {
    let container = fixtures::build_postgres_container_request()
        .with_tag("16-alpine")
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

/// Handler that records each projected event idempotently.
struct RecordingHandler;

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
        .with_batch_size(10)
        .with_poll_interval(Duration::from_secs(60));
    let (shutdown_tx, shutdown_rx) = shutdown_signal();
    let run_handle = tokio::spawn(async move { runner.run(shutdown_rx).await });

    // Wait until the listener connection is actually subscribed, so the
    // appended event is guaranteed to exercise the NOTIFY wake-up path.
    await_listener_ready(&pool, &app_name).await?;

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
        .with_batch_size(10)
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
