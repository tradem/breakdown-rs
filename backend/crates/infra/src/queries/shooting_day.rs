// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! `sqlx`-backed implementation of the `ShootingDayRepository` port.

use breakdown_core::error::DomainError;
use breakdown_core::error_registry::SHOOTING_DAY_NOT_FOUND;
use breakdown_core::scene::events::SceneSource;
use breakdown_core::scene::views::{SceneOutfitBeatView, SceneView};
use breakdown_core::shared::{AggregateVersion, EpisodeId, LexicalSortKey, ShootingDayId};
use breakdown_core::shooting_day::events::ShootingDaySource;
use breakdown_core::shooting_day::ports::ShootingDayRepository;
use breakdown_core::shooting_day::views::ShootingDayView;
use jiff::Timestamp;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::db_time::PgRowTimeExt;
/// PostgreSQL read adapter for shooting-day projections.
#[derive(Clone, Debug)]
pub struct ShootingDayRepositoryImpl {
    pool: PgPool,
}

impl ShootingDayRepositoryImpl {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl ShootingDayRepository for ShootingDayRepositoryImpl {
    async fn find_by_id(&self, id: ShootingDayId) -> Result<ShootingDayView, DomainError> {
        let row = sqlx::query(
            r#"
            SELECT id, episode_id, label, order_key, date, source, archived, wrapped_at, version, updated_at
            FROM projection_shooting_day
            WHERE id = $1
            "#,
        )
        .bind(id.0)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?
        .ok_or(DomainError::NotFound { code: &SHOOTING_DAY_NOT_FOUND, resource: "shooting-day", id: id.0 })?;

        map_shooting_day_row(&row)
    }

    async fn list_by_episode(
        &self,
        episode_id: EpisodeId,
    ) -> Result<Vec<ShootingDayView>, DomainError> {
        let rows = sqlx::query(
            r#"
            SELECT id, episode_id, label, order_key, date, source, archived, wrapped_at, version, updated_at
            FROM projection_shooting_day
            WHERE episode_id = $1 AND archived = false
            ORDER BY order_key ASC
            "#,
        )
        .bind(episode_id.0)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        rows.into_iter()
            .map(|row| map_shooting_day_row(&row))
            .collect()
    }

    async fn scenes_by_shooting_day(
        &self,
        shooting_day_id: ShootingDayId,
    ) -> Result<Vec<SceneView>, DomainError> {
        // Issue #550: the `link` join was previously fanned out against the
        // character and shooting-day pivots with plain `array_agg`, so every
        // scene reported one duplicate element per joined row. The list reads
        // now go through correlated scalar subqueries (no join multiplication,
        // no GROUP BY) and the day filter is a fan-out-free EXISTS.
        let rows = sqlx::query(
            r#"
            SELECT
                s.id,
                s.episode_id,
                s.scene_number,
                s.location,
                s.mood,
                s.is_schedule_set,
                s.summary,
                s.script_day,
                s.scene_score,
                s.synopsis_score,
                s.source,
                s.version,
                s.updated_at,
                COALESCE((
                    SELECT array_agg(psc.character_id ORDER BY psc.character_id)
                    FROM projection_scene_character psc
                    WHERE psc.scene_id = s.id
                ), ARRAY[]::uuid[]) AS assigned_characters,
                COALESCE((
                    SELECT jsonb_agg(
                        jsonb_build_object(
                            'character_id', psoa.character_id,
                            'character_name', ch.name,
                            'outfit_id', psoa.outfit_id,
                            'outfit_name', o.name,
                            'variant_of', o.variant_of,
                            'order', psoa."order",
                            'note', psoa.note
                        ) ORDER BY psoa.character_id, psoa."order"
                    )
                    FROM projection_scene_outfit_assignment psoa
                    LEFT JOIN projection_character ch ON ch.id = psoa.character_id
                    LEFT JOIN projection_outfit o ON o.id = psoa.outfit_id
                    WHERE psoa.scene_id = s.id
                ), '[]'::jsonb) AS outfit_beats,
                COALESCE((
                    SELECT array_agg(pssd.shooting_day_id ORDER BY pssd.shooting_day_id)
                    FROM projection_scene_shooting_day pssd
                    WHERE pssd.scene_id = s.id
                ), ARRAY[]::uuid[]) AS shooting_day_ids
            FROM projection_scene s
            WHERE EXISTS (
                SELECT 1 FROM projection_scene_shooting_day link
                WHERE link.scene_id = s.id AND link.shooting_day_id = $1
            )
            ORDER BY s.scene_number, s.updated_at DESC
            "#,
        )
        .bind(shooting_day_id.0)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        rows.into_iter()
            .map(|row| map_scene_view_row(&row))
            .collect()
    }
}

fn map_shooting_day_row(row: &sqlx::postgres::PgRow) -> Result<ShootingDayView, DomainError> {
    let id: Uuid = row.try_get("id").map_err(map_err)?;
    let episode_id: Uuid = row.try_get("episode_id").map_err(map_err)?;
    let label: Option<String> = row.try_get("label").map_err(map_err)?;
    let order_key: String = row.try_get("order_key").map_err(map_err)?;
    let date: Option<jiff::civil::Date> = row.get_date_opt("date").map_err(map_err)?;
    let source_json: serde_json::Value = row.try_get("source").map_err(map_err)?;
    let archived: bool = row.try_get("archived").map_err(map_err)?;
    let wrapped_at: Option<Timestamp> = row.get_ts_opt("wrapped_at").map_err(map_err)?;
    let version: i64 = row.try_get("version").map_err(map_err)?;
    let updated_at: Timestamp = row.get_ts("updated_at").map_err(map_err)?;

    let order_key =
        LexicalSortKey::new(order_key).map_err(|e| DomainError::conflict(e.to_string()))?;
    let source = serde_json::from_value::<ShootingDaySource>(source_json)
        .map_err(|e| DomainError::conflict(e.to_string()))?;

    Ok(ShootingDayView {
        id: ShootingDayId(id),
        episode_id: EpisodeId(episode_id),
        label,
        order_key,
        date,
        source,
        archived,
        wrapped_at,
        version: AggregateVersion(version as u64),
        updated_at,
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the sqlx error is consumed to build the `DomainError` message; a reference would push `|e| map_err(&e)` onto ~190 call sites"
)]
fn map_err(e: sqlx::Error) -> DomainError {
    DomainError::conflict(e.to_string())
}

/// Map a `projection_scene` row (joined via the scheduling link table) to a
/// `SceneView`. Mirrors `SceneRepositoryImpl`'s mapper.
fn map_scene_view_row(row: &sqlx::postgres::PgRow) -> Result<SceneView, DomainError> {
    let outfit_beats_json: serde_json::Value = row.try_get("outfit_beats").map_err(map_err)?;
    let outfit_beats: Vec<SceneOutfitBeatView> = serde_json::from_value(outfit_beats_json.clone())
        .map_err(|e| {
            map_err(sqlx::Error::ColumnDecode {
                index: "outfit_beats".to_owned(),
                source: Box::new(std::io::Error::other(format!(
                    "failed to deserialize scene outfit beats json={outfit_beats_json}: {e}"
                ))),
            })
        })?;
    let scene_number: Option<i32> = row.try_get("scene_number").map_err(map_err)?;
    let summary: Option<String> = row.try_get("summary").map_err(map_err)?;
    let script_day: Option<String> = row.try_get("script_day").map_err(map_err)?;
    let shooting_day_ids: Vec<Uuid> = row.try_get("shooting_day_ids").map_err(map_err)?;
    // `double precision` columns decode as f64; the domain values are f32
    // (upcast at write time is lossless, downcast back is exact).
    let scene_score: Option<f64> = row.try_get("scene_score").map_err(map_err)?;
    let synopsis_score: Option<f64> = row.try_get("synopsis_score").map_err(map_err)?;
    let source_json: serde_json::Value = row.try_get("source").map_err(map_err)?;
    let source = serde_json::from_value::<SceneSource>(source_json.clone()).map_err(|e| {
        map_err(sqlx::Error::ColumnDecode {
            index: "source".to_owned(),
            source: Box::new(std::io::Error::other(format!(
                "failed to deserialize scene provenance json={source_json}: {e}"
            ))),
        })
    })?;
    Ok(SceneView {
        id: row.try_get("id").map_err(map_err)?,
        episode_id: EpisodeId(row.try_get("episode_id").map_err(map_err)?),
        scene_number: scene_number.map(|n| n as u32),
        location: row.try_get("location").map_err(map_err)?,
        mood: row.try_get("mood").map_err(map_err)?,
        is_schedule_set: row.try_get("is_schedule_set").map_err(map_err)?,
        summary,
        script_day,
        scene_score: scene_score.map(|v| v as f32),
        synopsis_score: synopsis_score.map(|v| v as f32),
        shooting_day_ids: shooting_day_ids.into_iter().map(ShootingDayId).collect(),
        assigned_characters: row.try_get("assigned_characters").map_err(map_err)?,
        outfit_beats,
        source: Some(source),
        version: AggregateVersion(row.try_get::<i64, _>("version").map_err(map_err)? as u64),
        updated_at: row.get_ts("updated_at").map_err(map_err)?,
    })
}
