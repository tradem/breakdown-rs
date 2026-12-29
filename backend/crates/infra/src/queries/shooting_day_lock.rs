// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Row-lock statements on `projection_shooting_day` (issue #1179).
//!
//! The `ShootingDayDeleted` projector (job cleanup + projection delete) and
//! `PgReportArchivalQueue::enqueue_job` (`report_ops.report_job` insert) must
//! serialize through a row lock on the parent shooting-day projection row: the
//! projector takes `FOR UPDATE`, the enqueue takes `FOR KEY SHARE`.
//!
//! Both statements only acquire a lock and consume no read-model data, but
//! they name a `projection_*` table, so they live here in `infra::queries` —
//! the one module allowed to spell that SQL (ADR-044 §4, issue #1138) —
//! instead of inline in the projector or the queue with a boundary
//! suppression. They take the caller's connection rather than opening a pool
//! query of their own on purpose: a PostgreSQL row lock exists only for the
//! lifetime of the transaction that took it, and both callers own that
//! transaction (`crate::projectors::shooting_day::ShootingDayProjector::handle`,
//! `crate::reporting::jobs::PgReportArchivalQueue::enqueue_job`).

use breakdown_core::shared::ShootingDayId;
use sqlx::PgConnection;

/// Take the row-exclusive lock (`FOR UPDATE`) on the shooting day being
/// deleted. Blocks until every concurrent `enqueue_job` transaction has
/// committed, so no `report_ops.report_job` row can land between the
/// `ShootingDayDeleted` handler's job cleanup and its day delete.
///
/// # Errors
/// Returns the underlying `sqlx` error if the lock statement fails.
pub(crate) async fn lock_for_delete(
    conn: &mut PgConnection,
    id: ShootingDayId,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1 FROM projection_shooting_day WHERE id = $1 FOR UPDATE")
        .bind(id.0)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(())
}

/// Take the row-share lock (`FOR KEY SHARE`) on the parent shooting day inside
/// the enqueue transaction. Returns `false` when no parent row exists (the day
/// was deleted or never projected), so the caller answers the clean
/// `ShootingDayNotFound` instead of a 23503 on `report_job_shooting_day_fk`.
///
/// # Errors
/// Returns the underlying `sqlx` error if the lock statement fails.
pub(crate) async fn lock_for_enqueue(
    conn: &mut PgConnection,
    id: ShootingDayId,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT 1 FROM projection_shooting_day WHERE id = $1 FOR KEY SHARE")
        .bind(id.0)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.is_some())
}
