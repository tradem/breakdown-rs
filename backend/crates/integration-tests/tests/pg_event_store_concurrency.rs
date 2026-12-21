// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! ADR-044 (issue #1144): deterministic two-transaction concurrency tests for
//! the PostgreSQL event store (`PgEventStore` / `PgAggregateExecutor`).
//!
//! Each test starts a fresh PostgreSQL container, applies the real migrations
//! and exercises one concurrency guarantee against the public API:
//!
//!   * **Lost Update** — a stale `ExpectedVersion::Exact` answer is
//!     `DomainError::VersionConflict` and the stream keeps only the winner's
//!     events (`UNIQUE (stream_id, stream_version)` backstop included);
//!   * **Duplicate (all four ADR-036 keys)** — a competing uniqueness claim
//!     waits on the primary-key lock of the uncommitted holder and then
//!     answers the invariant's registered 409 problem code with zero events
//!     written;
//!   * **Write Skew (`WrapShootingDay` vs. `StartSceneShoot`)** — an execution
//!     append parked on the day's advisory lock observes the committed
//!     `ShootingDayWrapped` stream event and answers
//!     `DomainError::ShootingDayWrapped` with zero events written;
//!   * **Batch append** — twenty events commit in one transaction with
//!     consecutive zero-based stream versions, and a failing batch rolls back
//!     completely.
//!
//! **Deterministic waits.** No `sleep`-based race windows are used: the test
//! polls `pg_stat_activity` until PostgreSQL proves the competing backend is
//! blocked on a `Lock` wait event (the same pattern as
//! `ai_concurrency_permit_cancellation.rs`), then commits the holder. The
//! worker pool carries a unique `application_name` so under container reuse no
//! sibling test can satisfy the probe.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic are the assertion mechanism, AGENTS.md §3"
)]
mod fixtures;

use std::time::Duration;

use anyhow::Result;
use breakdown_core::error::DomainError;
use breakdown_core::es::{EventStore, ExpectedVersion};
use breakdown_core::shared::{EventMetadata, ShootingDayId};
use infra::pg_event_store::uniqueness::{
    ReservationKind, block_number_key, episode_number_key, scene_shoot_pair_key, season_number_key,
};
use infra::pg_event_store::{
    AppendRequest, PgAggregateExecutor, PgEventStore, UniquenessClaim, lock_key, stream_id_for,
};
use sqlx::PgPool;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres as PostgresImage;
use uuid::Uuid;

/// Poll bound for observing a database lock wait. Far above expected latency;
/// the deadline only turns a broken probe into a fast failure instead of a hang.
const POLL_DEADLINE: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Starts a PostgreSQL 16 container and migrates the real schema.
///
/// The shared fixture default (`postgres:11-alpine`) cannot execute the
/// SQL/JSON `IS JSON OBJECT` predicate used by the `es_events` payload CHECK
/// (migration `20261217000001`), while CI runs `postgres:16-alpine`. Pinning
/// this binary to 16 keeps `cargo test -p integration-tests --test
/// pg_event_store_concurrency` working locally without `POSTGRES_IMAGE` and
/// keeps the shared fixture default unchanged for other harnesses.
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

/// A pool onto the same database whose connections carry the given
/// `application_name`, so `pg_stat_activity` probes only match this test's
/// backend.
async fn scoped_pool(pool: &PgPool, application_name: &str) -> Result<PgPool> {
    let options = (*pool.connect_options())
        .clone()
        .application_name(application_name);
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?)
}

/// Counts backends that are currently blocked on a PostgreSQL lock and whose
/// current statement contains `query_fragment`.
async fn blocked_backends(pool: &PgPool, application_name: &str, query_fragment: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM pg_stat_activity
        WHERE wait_event_type = 'Lock'
          AND application_name = $1
          AND query LIKE $2
        "#,
    )
    .bind(application_name)
    .bind(format!("%{query_fragment}%"))
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Polls until PostgreSQL reports a blocked backend for this test, proving the
/// competing transaction reached the lock wait before the holder commits.
async fn await_lock_wait(
    pool: &PgPool,
    application_name: &str,
    query_fragment: &str,
    context: &str,
) {
    let deadline = tokio::time::Instant::now() + POLL_DEADLINE;
    loop {
        if blocked_backends(pool, application_name, query_fragment).await > 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{context}: no backend waited on a lock whose statement matched `{query_fragment}`"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// **Lost Update:** two writers observe version `0`; the first appends with
/// `Exact(0)`, the second's stale `Exact(0)` must lose with
/// `DomainError::VersionConflict` and leave the stream at version `1`.
#[tokio::test]
async fn lost_update_on_stale_expected_version() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    let store = PgEventStore::new(pool);
    let metadata = EventMetadata::default();
    // Per-run id keeps repeated runs against a reused container independent.
    let stream_id = format!("season-lost-update-{}", Uuid::now_v7());

    let first = vec![("SeasonCreated".to_string(), br#"{"number":1}"#.to_vec())];
    let created = store
        .append_to_stream(
            &stream_id,
            "season",
            ExpectedVersion::Empty,
            &first,
            &metadata,
        )
        .await?;
    assert_eq!(created.new_version, 0);

    // Both writers observe the stream at zero-based stream version 0.
    assert_eq!(store.stream_version(&stream_id).await?, Some(0));

    let second = vec![("SeasonRenamed".to_string(), br#"{"title":"A"}"#.to_vec())];
    let winner = store
        .append_to_stream(
            &stream_id,
            "season",
            ExpectedVersion::Exact(0),
            &second,
            &metadata,
        )
        .await?;
    assert_eq!(winner.new_version, 1);

    let loser = store
        .append_to_stream(
            &stream_id,
            "season",
            ExpectedVersion::Exact(0),
            &second,
            &metadata,
        )
        .await
        .expect_err("the stale ExpectedVersion::Exact(0) must lose the Lost Update race");
    assert!(
        matches!(loser, DomainError::VersionConflict { .. }),
        "expected VersionConflict, got: {loser}"
    );

    // The stream stays at version 1 and contains exactly the two winning rows.
    assert_eq!(store.stream_version(&stream_id).await?, Some(1));
    let events = store.read_stream(&stream_id).await?;
    assert_eq!(
        events.iter().map(|e| e.stream_version).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(events[0].metadata, metadata);
    assert_eq!(events[1].event_type, "SeasonRenamed");
    assert!(events[1].recorded_at >= events[0].recorded_at);

    // A differently labelled append against the same stream is rejected before
    // inserting any event, so stored rows keep the stream's owning category.
    let mismatch = store
        .append_to_stream(
            &stream_id,
            "block",
            ExpectedVersion::Exact(1),
            &second,
            &metadata,
        )
        .await;
    assert!(
        matches!(&mismatch, Err(DomainError::Validation { .. })),
        "expected Validation for a category mismatch, got: {mismatch:?}"
    );
    assert_eq!(store.stream_version(&stream_id).await?, Some(1));
    assert_eq!(store.read_stream(&stream_id).await?.len(), 2);

    Ok(())
}

/// **Duplicate (all four ADR-036 keys):** the holder inserts the claim row in
/// an uncommitted transaction; the contender's append waits on the
/// primary-key lock, then receives the invariant's registered 409 code after
/// the holder commits and writes zero events.
#[tokio::test]
async fn uniqueness_claim_conflicts_for_all_four_adr036_keys() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(10).await?;
    let application_name = "bd-pg-es-uniqueness-claim";
    let executor = PgAggregateExecutor::new(scoped_pool(&pool, application_name).await?);
    let store = PgEventStore::new(pool.clone());

    let project_id = Uuid::now_v7();
    let scene_id = Uuid::now_v7();
    let shooting_day_id = Uuid::now_v7();

    let cases = [
        (
            season_number_key(project_id, 7),
            ReservationKind::SeasonNumber,
            "season.number-already-exists",
            "season",
        ),
        (
            block_number_key(project_id, 7),
            ReservationKind::BlockNumber,
            "block.number-already-exists",
            "block",
        ),
        (
            episode_number_key(project_id, 7),
            ReservationKind::EpisodeNumber,
            "episode.number-already-exists",
            "episode",
        ),
        (
            scene_shoot_pair_key(scene_id, shooting_day_id),
            ReservationKind::SceneShootPair,
            "scene-shoot.pair-already-exists",
            "scene_shoot",
        ),
    ];

    for (index, (claim_key, kind, expected_code, category)) in cases.into_iter().enumerate() {
        let holder_id = Uuid::now_v7();
        let contender_id = Uuid::now_v7();
        let stream_id = format!("{category}-claim-{index}");

        // tx_a holds the claim row uncommitted.
        let mut tx_a = pool.begin().await?;
        sqlx::query(
            r#"
            INSERT INTO event_store.es_uniqueness_claims (claim_key, claim_kind, aggregate_id)
            VALUES ($1, $2, $3)
            "#,
        )
        .bind(&claim_key)
        .bind(kind.as_str())
        .bind(holder_id)
        .execute(&mut *tx_a)
        .await?;

        let executor_for_task = executor.clone();
        let claim_key_for_task = claim_key.clone();
        let stream_id_for_task = stream_id.clone();
        let task = tokio::spawn(async move {
            let metadata = EventMetadata::default();
            let events = vec![(
                format!("{category}Created"),
                br#"{"duplicate":true}"#.to_vec(),
            )];
            let request = AppendRequest {
                stream_id: &stream_id_for_task,
                category,
                expected: ExpectedVersion::Empty,
                events: &events,
                metadata: &metadata,
            };
            let claim = UniquenessClaim::new(claim_key_for_task, kind, contender_id);
            executor_for_task
                .append_with_uniqueness_claim(request, &claim)
                .await
        });

        await_lock_wait(
            &pool,
            application_name,
            "es_uniqueness_claims",
            &format!("duplicate claim {expected_code}"),
        )
        .await;

        tx_a.commit().await?;

        let result = task.await.expect("claim contender task must not panic");
        let Err(DomainError::Conflict { code, .. }) = result else {
            panic!("expected registered 409 `{expected_code}` for {claim_key}, got: {result:?}");
        };
        assert_eq!(code.code, expected_code);

        // The losing append wrote zero events and no stream row.
        assert_eq!(store.stream_version(&stream_id).await?, None);
        assert!(store.read_stream(&stream_id).await?.is_empty());

        // Idempotent holder retry: the committed holder may still append with
        // the same key and aggregate id.
        let holder_stream_id = format!("{category}-holder-{index}");
        let holder_metadata = EventMetadata::default();
        let holder_events = vec![(format!("{category}Created"), br#"{"holder":true}"#.to_vec())];
        let holder_claim = UniquenessClaim::new(claim_key.clone(), kind, holder_id);
        let holder_request = AppendRequest {
            stream_id: &holder_stream_id,
            category,
            expected: ExpectedVersion::Empty,
            events: &holder_events,
            metadata: &holder_metadata,
        };
        let holder_appended = executor
            .append_with_uniqueness_claim(holder_request, &holder_claim)
            .await?;
        assert_eq!(holder_appended.new_version, 0);
        assert_eq!(store.stream_version(&holder_stream_id).await?, Some(0));
    }

    Ok(())
}

/// **Write Skew (`WrapShootingDay` vs. `StartSceneShoot`):** tx_a holds the
/// day's advisory lock while appending `ShootingDayWrapped` uncommitted; the
/// execution append blocks on the advisory lock, then observes the committed
/// wrap event and answers `DomainError::ShootingDayWrapped` with zero events
/// written.
#[tokio::test]
async fn wrap_shooting_day_blocks_scene_shoot_execution() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(10).await?;
    let application_name = "bd-pg-es-day-wrap-guard";
    let executor = PgAggregateExecutor::new(scoped_pool(&pool, application_name).await?);
    let store = PgEventStore::new(pool.clone());

    let day_id = ShootingDayId::new();
    let day_stream_id = stream_id_for("shooting_day", day_id.0);
    let metadata = EventMetadata::default();

    // Seed the authoritative day stream with a committed creation event.
    let created = vec![(
        "ShootingDayCreated".to_string(),
        br#"{"day":"seed"}"#.to_vec(),
    )];
    store
        .append_to_stream(
            &day_stream_id,
            "shooting_day",
            ExpectedVersion::Empty,
            &created,
            &metadata,
        )
        .await?;

    // tx_a takes the per-day advisory lock and appends ShootingDayWrapped
    // without committing.
    let mut tx_a = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(day_id))
        .execute(&mut *tx_a)
        .await?;
    let wrapped_payload: &[u8] = br#"{"day":"wrapped"}"#;
    sqlx::query(
        r#"
        INSERT INTO event_store.es_events
            (event_id, stream_id, stream_version, category, event_type, payload, metadata)
        VALUES ($1, $2, 1, 'shooting_day', 'ShootingDayWrapped', $3, $4)
        "#,
    )
    .bind(Uuid::now_v7())
    .bind(&day_stream_id)
    .bind(wrapped_payload)
    .bind(serde_json::json!({}))
    .execute(&mut *tx_a)
    .await?;
    sqlx::query(
        "UPDATE event_store.es_streams SET current_version = 1, updated_at = now() WHERE stream_id = $1",
    )
    .bind(&day_stream_id)
    .execute(&mut *tx_a)
    .await?;

    let shoot_stream_id = stream_id_for("scene_shoot", Uuid::now_v7());
    let executor_for_task = executor.clone();
    let shoot_stream_for_task = shoot_stream_id.clone();
    let task = tokio::spawn(async move {
        let metadata = EventMetadata::default();
        // A StartSceneShoot-shaped append: the day is passed as the guard target.
        let events = vec![(
            "SceneShootStarted".to_string(),
            br#"{"started":true}"#.to_vec(),
        )];
        let request = AppendRequest {
            stream_id: &shoot_stream_for_task,
            category: "scene_shoot",
            expected: ExpectedVersion::Empty,
            events: &events,
            metadata: &metadata,
        };
        executor_for_task
            .append_with_day_wrap_guard(request, day_id)
            .await
    });

    await_lock_wait(
        &pool,
        application_name,
        "pg_advisory_xact_lock",
        "scene_shoot execution vs wrap",
    )
    .await;

    tx_a.commit().await?;

    let result = task.await.expect("wrap guard task must not panic");
    let Err(DomainError::ShootingDayWrapped { shooting_day_id }) = result else {
        panic!("expected ShootingDayWrapped, got: {result:?}");
    };
    assert_eq!(shooting_day_id, day_id.0);

    // The losing execution append wrote zero events and no stream row.
    assert_eq!(store.stream_version(&shoot_stream_id).await?, None);
    assert!(store.read_stream(&shoot_stream_id).await?.is_empty());

    // A deleted shooting day is rejected with the legacy deleted-day error
    // (`shooting-day.not-found`) instead of passing the guard.
    let deleted_day_id = ShootingDayId::new();
    let deleted_day_stream = stream_id_for("shooting_day", deleted_day_id.0);
    let deleted_events = vec![
        (
            "ShootingDayCreated".to_string(),
            br#"{"day":"seed"}"#.to_vec(),
        ),
        (
            "ShootingDayDeleted".to_string(),
            br#"{"day":"deleted"}"#.to_vec(),
        ),
    ];
    store
        .append_to_stream(
            &deleted_day_stream,
            "shooting_day",
            ExpectedVersion::Empty,
            &deleted_events,
            &metadata,
        )
        .await?;

    let deleted_shoot_stream_id = stream_id_for("scene_shoot", Uuid::now_v7());
    let deleted_events = vec![(
        "SceneShootStarted".to_string(),
        br#"{"started":true}"#.to_vec(),
    )];
    let deleted_request = AppendRequest {
        stream_id: &deleted_shoot_stream_id,
        category: "scene_shoot",
        expected: ExpectedVersion::Empty,
        events: &deleted_events,
        metadata: &metadata,
    };
    let deleted_result = executor
        .append_with_day_wrap_guard(deleted_request, deleted_day_id)
        .await;
    let Err(DomainError::NotFound { code, resource, id }) = deleted_result else {
        panic!("expected NotFound for a deleted shooting day, got: {deleted_result:?}");
    };
    assert_eq!(code.code, "shooting-day.not-found");
    assert_eq!(resource, "shooting-day");
    assert_eq!(id, deleted_day_id.0);
    assert_eq!(store.stream_version(&deleted_shoot_stream_id).await?, None);
    assert!(
        store
            .read_stream(&deleted_shoot_stream_id)
            .await?
            .is_empty()
    );

    Ok(())
}

/// **Batch append:** twenty events commit cleanly in one transaction with
/// consecutive zero-based stream versions; a batch containing an invalid
/// payload rolls back completely.
#[tokio::test]
async fn batch_append_commits_twenty_consecutive_versions_atomically() -> Result<()> {
    let (pool, _container) = spawn_postgres_16(5).await?;
    let store = PgEventStore::new(pool);
    let metadata = EventMetadata::default();
    let run_id = Uuid::now_v7();
    let stream_id = format!("scene-batch-{run_id}");

    let events: Vec<(String, Vec<u8>)> = (0..20)
        .map(|index| {
            (
                format!("SceneEvent{index}"),
                format!("{{\"index\":{index}}}").into_bytes(),
            )
        })
        .collect();

    let appended = store
        .append_to_stream(
            &stream_id,
            "scene",
            ExpectedVersion::Empty,
            &events,
            &metadata,
        )
        .await?;
    assert_eq!(appended.new_version, 19);
    assert_eq!(store.stream_version(&stream_id).await?, Some(19));

    let stored = store.read_stream(&stream_id).await?;
    assert_eq!(stored.len(), 20);
    assert_eq!(
        stored.iter().map(|e| e.stream_version).collect::<Vec<_>>(),
        (0..20).collect::<Vec<u64>>()
    );
    assert_eq!(
        stored.last().expect("20 stored events").global_position,
        appended.last_global_position
    );
    assert!(
        stored[0].global_position < appended.last_global_position,
        "batch rows must get increasing global positions"
    );

    // Atomicity: the first event of this batch is valid, the second is not
    // JSON — the whole transaction rolls back (no stream row, no events).
    let rollback_stream = format!("scene-batch-rollback-{run_id}");
    let invalid = vec![
        ("GoodEvent".to_string(), br#"{"ok":true}"#.to_vec()),
        ("BadEvent".to_string(), b"not-json".to_vec()),
    ];
    let failed = store
        .append_to_stream(
            &rollback_stream,
            "scene",
            ExpectedVersion::Empty,
            &invalid,
            &metadata,
        )
        .await;
    assert!(
        matches!(&failed, Err(DomainError::Validation { .. })),
        "a non-JSON payload must fail as Validation and roll back, got: {failed:?}"
    );
    assert_eq!(store.stream_version(&rollback_stream).await?, None);
    assert!(store.read_stream(&rollback_stream).await?.is_empty());

    Ok(())
}
