// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Internal read queries that do not belong to a single aggregate repository.
//!
//! `crates/infra/src/queries/` is the one module allowed to spell
//! `projection_*` SQL in a read path (ADR-044). These adapters keep the
//! cross-cutting internal consumers (AI-import applied-episode summaries,
//! report-archival candidates, photo reference counts, reservation-reaper
//! candidates, database health) behind small typed query ports instead of
//! inline SQL in their owning worker or repository.

use std::collections::HashMap;

use async_trait::async_trait;
use breakdown_core::ai::ports::AppliedEpisodeSummaryQuery;
use breakdown_core::ai::views::{AiImportJobId, AppliedEpisode};
use breakdown_core::error::DomainError;
use breakdown_core::photo::ports::PhotoReferenceCountQuery;
use breakdown_core::shared::{PhotoId, ShootingDayId};
use breakdown_core::shooting_day::ports::ArchivalCandidateQueries;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::db_time::sql_ts;

/// PostgreSQL adapter for the AI-import applied-episode summary (#864).
#[derive(Clone, Debug)]
pub struct PgAppliedEpisodeSummaryQuery {
    pool: PgPool,
}

impl PgAppliedEpisodeSummaryQuery {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AppliedEpisodeSummaryQuery for PgAppliedEpisodeSummaryQuery {
    async fn summarize_for_jobs(
        &self,
        job_ids: &[AiImportJobId],
    ) -> Result<HashMap<AiImportJobId, Vec<AppliedEpisode>>, DomainError> {
        if job_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let jobs: Vec<Uuid> = job_ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query(
            r#"
            SELECT mapping.preview_id                AS job_id,
                   scene.episode_id                  AS episode_id,
                   episode.number                    AS episode_number,
                   episode.name                      AS episode_name,
                   count(*)                          AS applied_count
            FROM ai_import.projection_ai_import_mapping AS mapping
            JOIN projection_scene AS scene ON scene.id = mapping.aggregate_id
            LEFT JOIN projection_episode AS episode ON episode.id = scene.episode_id
            WHERE mapping.aggregate_kind = $1
              AND mapping.preview_id = ANY($2)
            GROUP BY mapping.preview_id, scene.episode_id, episode.number, episode.name
            ORDER BY mapping.preview_id, episode.number NULLS LAST, scene.episode_id
            "#,
        )
        .bind(breakdown_core::ai::mapping_kind::SCENE)
        .bind(&jobs)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::internal(e.to_string()))?;

        let mut derived: HashMap<AiImportJobId, Vec<AppliedEpisode>> = HashMap::new();
        for row in rows {
            let Ok(job_id) = row.try_get::<Uuid, _>("job_id") else {
                continue;
            };
            let (Ok(episode_id), Ok(applied_count)) = (
                row.try_get::<Uuid, _>("episode_id"),
                row.try_get::<i64, _>("applied_count"),
            ) else {
                continue;
            };
            let job_id = AiImportJobId::from_uuid(job_id);
            derived.entry(job_id).or_default().push(AppliedEpisode {
                id: episode_id,
                number: row.try_get("episode_number").ok().flatten(),
                name: row.try_get("episode_name").ok().flatten(),
                applied_count: u32::try_from(applied_count).unwrap_or(u32::MAX),
            });
        }
        Ok(derived)
    }
}

/// PostgreSQL adapter for report-archival candidate selection.
#[derive(Clone, Debug)]
pub struct PgArchivalCandidateQueries {
    pool: PgPool,
}

impl PgArchivalCandidateQueries {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ArchivalCandidateQueries for PgArchivalCandidateQueries {
    async fn list_unarchived_wrapped_days(
        &self,
        template_version: &str,
        limit: i64,
    ) -> Result<Vec<ShootingDayId>, DomainError> {
        let rows: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT d.id
            FROM projection_shooting_day d
            WHERE d.wrapped_at IS NOT NULL
              AND d.archived = false
              AND NOT EXISTS (
                  SELECT 1
                  FROM report_ops.report_job j
                  WHERE j.shooting_day_id = d.id
                    AND j.kind = 'dispo'
                    AND j.template_version = $1
                    AND j.status = 'succeeded'
              )
            ORDER BY d.wrapped_at ASC
            LIMIT $2
            "#,
        )
        .bind(template_version)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::internal(e.to_string()))?;
        Ok(rows.into_iter().map(ShootingDayId::from_uuid).collect())
    }
}

/// PostgreSQL adapter for the wardrobe photo reference count.
#[derive(Clone, Debug)]
pub struct PgPhotoReferenceCountQuery {
    pool: PgPool,
}

impl PgPhotoReferenceCountQuery {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl PhotoReferenceCountQuery for PgPhotoReferenceCountQuery {
    async fn count_references(&self, photo_id: PhotoId) -> Result<i64, DomainError> {
        let count: Option<i64> = sqlx::query_scalar(
            r#"
            SELECT
                (SELECT COUNT(*) FROM projection_piece_photo WHERE photo_id = $1)
              + (SELECT COUNT(*) FROM projection_outfit_photo WHERE photo_id = $1)
            "#,
        )
        .bind(photo_id.0)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DomainError::internal(e.to_string()))?;
        Ok(count.unwrap_or(0))
    }
}

/// Candidate-selection query for the ADR-036 reservation reaper.
///
/// Returns `(reservation_key, aggregate_id)` rows in claim order. A candidate
/// is only a hint: the reaper resolves it against the authoritative event store
/// (`ReservationStore::last_state`), never against the projection.
#[async_trait]
pub trait ReservationCandidateQuery: Send + Sync {
    /// Reserved claims older than `cutoff`, oldest first, bounded to `limit`.
    async fn list_reserved_candidates(
        &self,
        cutoff: jiff::Timestamp,
        limit: i64,
    ) -> Result<Vec<(String, Uuid)>, DomainError>;
}

/// PostgreSQL adapter for reservation-reaper candidate selection.
#[derive(Clone, Debug)]
pub struct PgReservationCandidateQuery {
    pool: PgPool,
}

impl PgReservationCandidateQuery {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ReservationCandidateQuery for PgReservationCandidateQuery {
    async fn list_reserved_candidates(
        &self,
        cutoff: jiff::Timestamp,
        limit: i64,
    ) -> Result<Vec<(String, Uuid)>, DomainError> {
        sqlx::query_as::<_, (String, Uuid)>(
            r#"
            SELECT reservation_key, aggregate_id
            FROM projection_number_reservation
            WHERE state = 'reserved'
                AND reserved_at < $1
            ORDER BY reserved_at
            LIMIT $2
            "#,
        )
        .bind(sql_ts(cutoff))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::internal(e.to_string()))
    }
}

/// PostgreSQL reachability probe (`SELECT 1`), owned by `infra` so the API's
/// health layer carries no SQL.
#[derive(Clone, Debug)]
pub struct PgDatabaseHealthCheck {
    pool: PgPool,
}

impl PgDatabaseHealthCheck {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Run a trivial query against the application pool.
    pub async fn check(&self) -> Result<(), DomainError> {
        sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| DomainError::service_unavailable(e.to_string()))?;
        Ok(())
    }
}
