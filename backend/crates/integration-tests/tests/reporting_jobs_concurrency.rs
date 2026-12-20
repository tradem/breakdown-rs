// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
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
use breakdown_core::es::ExpectedVersion;
use breakdown_core::reporting::{
    ArchivalTrigger, EnqueueArchivalRequest, ReportKind, ReportLocale, SnapshotIdentity,
    TEMPLATE_VERSION,
};
use breakdown_core::shared::{AggregateVersion, ShootingDayId};
use breakdown_core::shooting_day::events::ShootingDayEvent;
use infra::reporting::PgReportArchivalQueue;
use jiff::Timestamp;
use uuid::Uuid;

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
