// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Read-only `REPEATABLE READ` snapshot helper for multi-query read models
//! (ADR-044 §3, issue #1139).

use breakdown_core::error::DomainError;
use sqlx::{PgPool, Postgres, Transaction};

/// Start a `REPEATABLE READ READ ONLY` transaction so every `SELECT` of one
/// multi-query read model observes the same snapshot (no Read Skew).
pub(crate) async fn begin_read_snapshot(
    pool: &PgPool,
) -> Result<Transaction<'_, Postgres>, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DomainError::internal(e.to_string()))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|e| DomainError::internal(e.to_string()))?;
    Ok(tx)
}
