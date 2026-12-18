// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Read queries for `ai_import.projection_ai_import_mapping`.
//!
//! `PgAiImportMappingRepository` (`crates/infra/src/ai/mapping.rs`) owns the
//! write path; its two read methods forward here so every `SELECT` against a
//! `projection_*` table stays under `crates/infra/src/queries/` (ADR-044,
//! issue #1138).

use breakdown_core::ai::{AiImportJobId, AiImportMapping, PRIMARY_ORDINAL};
use breakdown_core::error::DomainError;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Find one mapping row by its full primary key.
pub(crate) async fn find_mapping(
    pool: &PgPool,
    preview_id: AiImportJobId,
    draft_ref: &str,
    aggregate_kind: &str,
    ordinal: i32,
) -> Result<Option<AiImportMapping>, DomainError> {
    let row = sqlx::query(
        r#"
        SELECT preview_id, draft_ref, aggregate_kind, ordinal, aggregate_id, aggregate_version
        FROM ai_import.projection_ai_import_mapping
        WHERE preview_id = $1 AND draft_ref = $2
          AND aggregate_kind = $3 AND ordinal = $4
        "#,
    )
    .bind(preview_id.as_uuid())
    .bind(draft_ref)
    .bind(aggregate_kind)
    .bind(ordinal)
    .fetch_optional(pool)
    .await
    .map_err(|error| map_sqlx_error(&error))?;
    row.map(|error| map_mapping(&error)).transpose()
}

/// List every mapping row of one preview in stable order.
pub(crate) async fn list_mappings_by_preview(
    pool: &PgPool,
    preview_id: AiImportJobId,
) -> Result<Vec<AiImportMapping>, DomainError> {
    let rows = sqlx::query(
        r#"
        SELECT preview_id, draft_ref, aggregate_kind, ordinal, aggregate_id, aggregate_version
        FROM ai_import.projection_ai_import_mapping
        WHERE preview_id = $1
        ORDER BY draft_ref, aggregate_kind, ordinal
        "#,
    )
    .bind(preview_id.as_uuid())
    .fetch_all(pool)
    .await
    .map_err(|error| map_sqlx_error(&error))?;
    rows.into_iter().map(|error| map_mapping(&error)).collect()
}

pub(crate) fn map_mapping(row: &sqlx::postgres::PgRow) -> Result<AiImportMapping, DomainError> {
    let preview_id: Uuid = row
        .try_get("preview_id")
        .map_err(|error| map_sqlx_error(&error))?;
    let aggregate_version: i64 = row
        .try_get("aggregate_version")
        .map_err(|error| map_sqlx_error(&error))?;
    if aggregate_version < 0 {
        return Err(DomainError::validation(
            "AI mapping aggregate version cannot be negative",
        ));
    }
    let ordinal: i32 = row
        .try_get("ordinal")
        .map_err(|error| map_sqlx_error(&error))?;
    if ordinal < PRIMARY_ORDINAL {
        // A negative ordinal would be unreadable by every `find` the apply
        // performs, so surface the corruption instead of carrying it.
        return Err(DomainError::validation(
            "AI mapping ordinal cannot be negative",
        ));
    }
    Ok(AiImportMapping {
        preview_id: AiImportJobId::from_uuid(preview_id),
        draft_ref: row
            .try_get("draft_ref")
            .map_err(|error| map_sqlx_error(&error))?,
        aggregate_kind: row
            .try_get("aggregate_kind")
            .map_err(|error| map_sqlx_error(&error))?,
        ordinal,
        aggregate_id: row
            .try_get("aggregate_id")
            .map_err(|error| map_sqlx_error(&error))?,
        aggregate_version: breakdown_core::shared::AggregateVersion(aggregate_version as u64),
    })
}

pub(crate) fn map_sqlx_error(error: &sqlx::Error) -> DomainError {
    // The mapping table is operational state, not business truth; a database
    // failure is always retryable from the caller's point of view.
    tracing::error!(%error, "AI mapping database error");
    DomainError::service_unavailable("AI mapping database error")
}
