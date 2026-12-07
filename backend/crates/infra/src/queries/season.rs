// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors

//! `sqlx`-backed implementation of the `SeasonRepository` port.

use breakdown_core::error::DomainError;
use breakdown_core::error_registry::SEASON_NOT_FOUND;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::season::views::SeasonView;
use breakdown_core::shared::{AggregateVersion, ProjectId};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::db_time::PgRowTimeExt;
/// PostgreSQL read adapter for season projections.
#[derive(Clone, Debug)]
pub struct SeasonRepositoryImpl {
    pool: PgPool,
}

impl SeasonRepositoryImpl {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl SeasonRepository for SeasonRepositoryImpl {
    async fn find_by_id(&self, id: Uuid) -> Result<SeasonView, DomainError> {
        let row = sqlx::query(
            r#"
            SELECT id, project_id, number, title, version, archived, updated_at
            FROM projection_season
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?
        .ok_or(DomainError::NotFound {
            code: &SEASON_NOT_FOUND,
            resource: "season",
            id,
        })?;

        map_season_row(&row)
    }

    async fn list_all(
        &self,
        include_archived: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SeasonView>, DomainError> {
        let rows = sqlx::query(
            r#"
            SELECT id, project_id, number, title, version, archived, updated_at
            FROM projection_season
            WHERE $1 OR NOT archived
            ORDER BY number, id
            LIMIT $2 OFFSET $3
            "#,
        )
        .bind(include_archived)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        rows.into_iter().map(|row| map_season_row(&row)).collect()
    }

    async fn list_by_project(
        &self,
        project_id: ProjectId,
        include_archived: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SeasonView>, DomainError> {
        let rows = sqlx::query(
            r#"
            SELECT id, project_id, number, title, version, archived, updated_at
            FROM projection_season
            WHERE project_id = $1 AND ($2 OR NOT archived)
            ORDER BY number
            LIMIT $3 OFFSET $4
            "#,
        )
        .bind(project_id.0)
        .bind(include_archived)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        rows.into_iter().map(|row| map_season_row(&row)).collect()
    }

    async fn find_by_project_and_number(
        &self,
        project_id: ProjectId,
        number: i32,
    ) -> Result<Option<SeasonView>, DomainError> {
        let row = sqlx::query(
            r#"
            SELECT id, project_id, number, title, version, archived, updated_at
            FROM projection_season
            WHERE project_id = $1 AND number = $2
            LIMIT 1
            "#,
        )
        .bind(project_id.0)
        .bind(number)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        match row {
            Some(row) => Ok(Some(map_season_row(&row)?)),
            None => Ok(None),
        }
    }
}

fn map_season_row(row: &sqlx::postgres::PgRow) -> Result<SeasonView, DomainError> {
    Ok(SeasonView {
        id: row.try_get("id").map_err(map_err)?,
        project_id: ProjectId(row.try_get("project_id").map_err(map_err)?),
        number: row.try_get("number").map_err(map_err)?,
        title: row.try_get("title").map_err(map_err)?,
        archived: row.try_get("archived").map_err(map_err)?,
        version: AggregateVersion(row.try_get::<i64, _>("version").map_err(map_err)? as u64),
        updated_at: row.get_ts("updated_at").map_err(map_err)?,
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the sqlx error is consumed to build the `DomainError` message; a reference would push `|e| map_err(&e)` onto ~190 call sites"
)]
fn map_err(e: sqlx::Error) -> DomainError {
    DomainError::conflict(e.to_string())
}
