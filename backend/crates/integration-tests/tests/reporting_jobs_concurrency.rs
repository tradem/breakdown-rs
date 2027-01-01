// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Deterministic PostgreSQL concurrency tests for `PgReportArchivalQueue`
//! (ADR-044, issue #1137).
//!
//! Two guarantees are pinned without `tokio::join!` or `yield_now()` loops:
//!
//!   * the dedup key is an insert-or-return-existing boundary — a second
//!     enqueue for the same report snapshot returns the first job id and
//!     leaves the table at exactly one row;
//!   * `claim_next` honours `FOR UPDATE SKIP LOCKED` — a pending job whose row
//!     is locked by an open transaction is skipped, and the same claim
//!     succeeds once that transaction is rolled back.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

mod fixtures;

use std::time::{Duration, Instant};

use anyhow::Result;
use breakdown_core::es::{Aggregate, ExpectedVersion};
use breakdown_core::reporting::{
    ArchivalTrigger, EnqueueArchivalRequest, ReportArchivalError, ReportKind, ReportLocale,
    SnapshotIdentity, TEMPLATE_VERSION,
};
use breakdown_core::shared::{AggregateVersion, EventMetadata, ShootingDayId};
use breakdown_core::shooting_day::aggregate::ShootingDayAggregate;
use breakdown_core::shooting_day::events::ShootingDayEvent;
use infra::event_store::{EntityEventHandler, Event, Metadata, StreamId};
use infra::projectors::ShootingDayProjector;
use infra::reporting::PgReportArchivalQueue;
use jiff::Timestamp;
use uuid::Uuid;

/// Build the `ShootingDayDeleted` event the projector worker would see.
fn shooting_day_deleted_event(day_id: ShootingDayId) -> Event<ShootingDayEvent, EventMetadata> {
    let data = ShootingDayEvent::ShootingDayDeleted {
        id: day_id,
        version: AggregateVersion(2),
    };
    Event {
        id: Uuid::now_v7(),
        partition_key: Uuid::now_v7(),
        partition_id: 0,
        transaction_id: Uuid::now_v7(),
        partition_sequence: 1,
        stream_version: 1,
        stream_id: StreamId::new_from_parts(ShootingDayAggregate::category(), day_id),
        name: "ShootingDayDeleted".to_string(),
        data,
        metadata: Metadata::default(),
        timestamp: Timestamp::now(),
    }
}

/// Unique `application_name` stamped on this test's lock-waiter connections.
/// The `pg_stat_activity` probe is scoped to it, so under
/// `TESTCONTAINERS_REUSE=1` (sibling tests sharing a PostgreSQL database) a
/// waiting backend from another test cannot satisfy the barrier.
const LOCK_WAIT_APP_NAME: &str = "bd-report-archival-shooting-day-lock";

/// A pool onto the same database whose connections carry [LOCK_WAIT_APP_NAME],
/// giving the lock-wait probe a session filter no other test can match.
async fn scoped_pool(pool: &sqlx::PgPool) -> Result<sqlx::PgPool> {
    let options = (*pool.connect_options())
        .clone()
        .application_name(LOCK_WAIT_APP_NAME);
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?)
}

/// Wait deterministically until a backend of this test (identified by
/// [LOCK_WAIT_APP_NAME]) is blocked on a lock (`wait_event_type = 'Lock'` in
/// `pg_stat_activity`) **while running `expected_sql`** — a fragment of the
/// parent-lock statement the test expects to block. Matching both the session
/// and the statement text pins the explicit lock query: a lock wait inside the
/// enqueue's `INSERT` (FK check) or the projector's `DELETE` would mean the
/// lock statement is gone and must not satisfy the barrier. The loop only
/// yields to the runtime until PostgreSQL reports the blocked lock acquisition;
/// the deadline is a safety bound, never the race trigger.
async fn await_blocked_lock_waiter(pool: &sqlx::PgPool, expected_sql: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM pg_stat_activity
            WHERE application_name = $1
              AND wait_event_type = 'Lock'
              AND query LIKE '%' || $2 || '%'
            "#,
        )
        .bind(LOCK_WAIT_APP_NAME)
        .bind(expected_sql)
        .fetch_one(pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "no backend of {LOCK_WAIT_APP_NAME} ever blocked on a lock while running `{expected_sql}`"
            );
        }
        tokio::task::yield_now().await;
    }
}

async fn count_rows(pool: &sqlx::PgPool, sql: &'static str) -> Result<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Seed the `projection_shooting_day` row that `report_ops.report_job`
/// references through `report_job_shooting_day_fk` (`ON DELETE RESTRICT`).
async fn seed_shooting_day(pool: &sqlx::PgPool, day_id: ShootingDayId) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO projection_shooting_day
            (id, episode_id, label, order_key, date, source, archived, version, updated_at)
        VALUES ($1, $2, NULL, $3, CURRENT_DATE, '{"Manual":null}'::jsonb, false, 1, now())
        "#,
    )
    .bind(day_id.0)
    .bind(Uuid::now_v7())
    .bind(day_id.0.simple().to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// One archival request per shooting day; the dedup key is derived from
/// `(kind, shooting_day_id, snapshot_identity, locale, template_version)`.
fn archival_request(day_id: ShootingDayId) -> EnqueueArchivalRequest {
    EnqueueArchivalRequest {
        kind: ReportKind::ShootDay,
        shooting_day_id: day_id,
        locale: ReportLocale::de_de(),
        template_version: TEMPLATE_VERSION.to_string(),
        snapshot_identity: SnapshotIdentity::current(),
        trigger: ArchivalTrigger::Manual,
    }
}

#[tokio::test]
async fn enqueue_dedup_key_returns_existing_job_id() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgReportArchivalQueue::new(pool.clone());
    let day_id = ShootingDayId::new();
    seed_shooting_day(&pool, day_id).await?;

    let first = queue.enqueue_job(archival_request(day_id)).await?;
    assert!(!first.already_enqueued, "the first enqueue must insert");

    let second = queue.enqueue_job(archival_request(day_id)).await?;
    assert!(
        second.already_enqueued,
        "a duplicate dedup key must hit the existing row"
    );
    assert_eq!(
        second.job_id, first.job_id,
        "the duplicate enqueue must return the original job id"
    );

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM report_ops.report_job")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 1, "the dedup key must leave exactly one job row");

    Ok(())
}

/// Review finding (issue #1147): the `ShootingDayWrapped` reaction now has a
/// PostgreSQL handler, so a wrapped day enqueues the three archival kinds on
/// the active backend.
#[tokio::test]
async fn pg_wrap_archival_handler_enqueues_jobs_on_wrapped_event() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgReportArchivalQueue::new(pool.clone());
    let day_id = ShootingDayId::new();
    seed_shooting_day(&pool, day_id).await?;

    let _saga = infra::reporting::spawn_wrap_archival_saga_postgres(pool.clone(), queue).await?;

    let stream = format!("shooting_day-{}", day_id.0);
    crate::fixtures::pg_append_event(
        &pool,
        &stream,
        "shooting_day",
        ExpectedVersion::Empty,
        "ShootingDayWrapped",
        &ShootingDayEvent::ShootingDayWrapped {
            id: day_id,
            wrapped_at: Timestamp::now(),
            version: AggregateVersion(1),
        },
    )
    .await?;

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let jobs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM report_ops.report_job WHERE shooting_day_id = $1",
        )
        .bind(day_id.0)
        .fetch_one(&pool)
        .await?;
        if jobs == 3 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!("expected 3 archival jobs after ShootingDayWrapped, saw {jobs}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn claim_next_skips_row_locked_in_open_transaction() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgReportArchivalQueue::new(pool.clone());
    let day_id = ShootingDayId::new();
    seed_shooting_day(&pool, day_id).await?;

    let enqueued = queue.enqueue_job(archival_request(day_id)).await?;

    // Transaction A holds the row lock for the whole claim attempt.
    let mut tx_a = pool.begin().await?;
    sqlx::query("SELECT id FROM report_ops.report_job WHERE id = $1 FOR UPDATE")
        .bind(enqueued.job_id.0)
        .fetch_one(&mut *tx_a)
        .await?;

    let skipped = queue.claim_next("worker-b").await?;
    assert!(
        skipped.is_none(),
        "a row locked by an open transaction must be skipped (FOR UPDATE SKIP LOCKED)"
    );

    tx_a.rollback().await?;

    let claimed = queue
        .claim_next("worker-b")
        .await?
        .expect("claim must succeed once the lock is released");
    assert_eq!(claimed.id, enqueued.job_id);

    Ok(())
}

/// Issue #1179, ordering A: the `ShootingDayDeleted` projector takes the row
/// lock first. A concurrent `enqueue_job` blocks on `FOR KEY SHARE` and, once
/// the delete commits, answers the clean `ShootingDayNotFound` — never a
/// SQLSTATE 23503 and never a dead-lettered event.
#[tokio::test]
async fn shooting_day_delete_committed_first_makes_enqueue_wait_and_not_found() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let scoped = scoped_pool(&pool).await?;
    let queue = PgReportArchivalQueue::new(scoped.clone());
    let day_id = ShootingDayId::new();
    seed_shooting_day(&pool, day_id).await?;

    // The projector transaction locks the day row and stages its deletes; the
    // commit is held back until the enqueue is provably blocked behind it.
    let mut projector_tx = pool.begin().await?;
    EntityEventHandler::<ShootingDayAggregate, _>::handle(
        &mut ShootingDayProjector,
        &mut projector_tx,
        day_id,
        shooting_day_deleted_event(day_id),
    )
    .await?;

    let enqueue_task = tokio::spawn({
        let queue = queue.clone();
        async move { queue.enqueue_job(archival_request(day_id)).await }
    });

    await_blocked_lock_waiter(&pool, "projection_shooting_day WHERE id = $1 FOR KEY SHARE").await?;
    projector_tx.commit().await?;

    let outcome = enqueue_task.await?;
    assert!(
        matches!(outcome, Err(ReportArchivalError::ShootingDayNotFound)),
        "a concurrent enqueue behind the day delete must answer ShootingDayNotFound, got {outcome:?}"
    );

    assert_eq!(
        count_rows(&pool, "SELECT COUNT(*) FROM report_ops.report_job").await?,
        0,
        "no job row may survive the day delete"
    );
    assert_eq!(
        count_rows(&pool, "SELECT COUNT(*) FROM projection_dead_letter").await?,
        0,
        "the race must never produce a dead-letter row"
    );

    Ok(())
}

/// Issue #1179, ordering B: an in-flight enqueue holds `FOR KEY SHARE` and
/// commits its `report_job` row while the `ShootingDayDeleted` projector is
/// blocked on `FOR UPDATE`; the projector then deletes the freshly created job
/// before deleting the day — no SQLSTATE 23503, no dead-letter row.
#[tokio::test]
async fn enqueue_committed_first_is_deleted_by_the_blocked_day_delete() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let scoped = scoped_pool(&pool).await?;
    let day_id = ShootingDayId::new();
    seed_shooting_day(&pool, day_id).await?;

    // The enqueue transaction: row-share lock first, exactly like
    // `PgReportArchivalQueue::enqueue_job`.
    let mut enqueue_tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM projection_shooting_day WHERE id = $1 FOR KEY SHARE")
        .bind(day_id.0)
        .fetch_one(&mut *enqueue_tx)
        .await?;

    let projector_task = tokio::spawn({
        let pool = scoped.clone();
        async move {
            let mut tx = pool.begin().await?;
            EntityEventHandler::<ShootingDayAggregate, _>::handle(
                &mut ShootingDayProjector,
                &mut tx,
                day_id,
                shooting_day_deleted_event(day_id),
            )
            .await?;
            tx.commit().await?;
            Ok::<(), anyhow::Error>(())
        }
    });

    await_blocked_lock_waiter(&pool, "projection_shooting_day WHERE id = $1 FOR UPDATE").await?;

    // Commit the job row the projector is waiting on — same INSERT shape as
    // `enqueue_job`.
    let job_id = Uuid::now_v7();
    let req = archival_request(day_id);
    sqlx::query(
        r#"
        INSERT INTO report_ops.report_job (
            id, dedup_key, kind, shooting_day_id, locale, template_version,
            snapshot_identity, trigger_source, retries, max_retries, status,
            next_attempt_at, created_at, updated_at
        ) VALUES (
            $1, $2, $3, $4, $5, $6,
            $7, $8, 0, 5, 'pending',
            now(), now(), now()
        )
        "#,
    )
    .bind(job_id)
    .bind(req.dedup_key())
    .bind(req.kind.to_string())
    .bind(day_id.0)
    .bind(req.locale.as_str())
    .bind(&req.template_version)
    .bind(req.snapshot_identity.as_str())
    .bind(req.trigger.as_str())
    .execute(&mut *enqueue_tx)
    .await?;
    enqueue_tx.commit().await?;

    projector_task.await??;

    assert_eq!(
        count_rows(&pool, "SELECT COUNT(*) FROM report_ops.report_job").await?,
        0,
        "the day delete must remove the job committed while it was blocked"
    );
    assert_eq!(
        count_rows(&pool, "SELECT COUNT(*) FROM projection_shooting_day").await?,
        0,
        "the day row itself must be gone"
    );
    assert_eq!(
        count_rows(&pool, "SELECT COUNT(*) FROM projection_dead_letter").await?,
        0,
        "the race must never produce a dead-letter row"
    );

    Ok(())
}
