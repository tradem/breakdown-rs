// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! ShootingDay projection handler: `ShootingDayEvent` -> `projection_shooting_day`.

use crate::event_store::{EntityEventHandler, Event, EventHandler};
use breakdown_core::shared::{EventMetadata, ShootingDayId};
use breakdown_core::shooting_day::aggregate::ShootingDayAggregate;
use breakdown_core::shooting_day::events::ShootingDayEvent;
use sqlx::{Postgres, Transaction};

use super::PROJECTOR_VERSION;
use crate::db_time::{sql_date_opt, sql_ts};
/// Idempotent projector for the `ShootingDayAggregate`.
#[derive(Clone, Default, Debug)]
pub struct ShootingDayProjector;

impl EventHandler<Transaction<'_, Postgres>> for ShootingDayProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<ShootingDayAggregate, Transaction<'a, Postgres>>
    for ShootingDayProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: ShootingDayId,
        event: Event<ShootingDayEvent, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data {
            // Issue #770 (dev data reset): the delete removes the projection
            // row. `projection_scene_shooting_day` and `projection_scene_shoot`
            // name this day WITHOUT a foreign key (ADR-042 / issue #1074): the
            // scene and scene_shoot projectors own those rows, so this
            // projector cannot guarantee them and the constraint used to
            // dead-letter a link that arrived before the day. Their cascade is
            // spelled out below, children first.
            ShootingDayEvent::ShootingDayDeleted { id, .. } => {
                // Row-exclusive lock on the day being deleted (issue #1179):
                // `PgReportArchivalQueue::enqueue_job` takes `FOR KEY SHARE` on
                // the same row, so a concurrent enqueue either commits its
                // `report_job` row before this handler's job cleanup (and is
                // deleted below) or blocks until this transaction commits (and
                // then reports `ShootingDayNotFound`). Without the lock a job
                // could land between the cleanup and the row delete, answering
                // SQLSTATE 23503 on `report_job_shooting_day_fk` and
                // dead-lettering this event. The FK stays in place (ADR-042).
                // Lock acquisition only (no read-model data is consumed): this
                // projector owns the row, so the read-boundary exception is a
                // row lock against the concurrent enqueue, not a cross-
                // projector read.
                sqlx::query("SELECT 1 FROM projection_shooting_day WHERE id = $1 FOR UPDATE") // ast-grep-ignore: projection-read-boundary
                    .bind(id.0)
                    .fetch_optional(&mut **ctx)
                    .await?;
                // `report_ops.report_job` references the day with
                // ON DELETE RESTRICT: a report job for a deleted day can never
                // render again, so it goes first. Without this the delete would
                // be a permanent FK failure and dead-letter the projector (#37).
                sqlx::query("DELETE FROM report_ops.report_job WHERE shooting_day_id = $1")
                    .bind(id.0)
                    .execute(&mut **ctx)
                    .await?;
                sqlx::query(
                    r#"
                    DELETE FROM projection_continuity_photo cp
                    USING projection_scene_shoot ss
                    WHERE cp.scene_shoot_id = ss.id AND ss.shooting_day_id = $1
                    "#,
                )
                .bind(id.0)
                .execute(&mut **ctx)
                .await?;
                sqlx::query("DELETE FROM projection_scene_shoot WHERE shooting_day_id = $1")
                    .bind(id.0)
                    .execute(&mut **ctx)
                    .await?;
                sqlx::query("DELETE FROM projection_scene_shooting_day WHERE shooting_day_id = $1")
                    .bind(id.0)
                    .execute(&mut **ctx)
                    .await?;
                sqlx::query("DELETE FROM projection_shooting_day WHERE id = $1")
                    .bind(id.0)
                    .execute(&mut **ctx)
                    .await?;
            }
            ShootingDayEvent::ShootingDayCreated {
                id,
                episode_id,
                label,
                order_key,
                date,
                source,
                version,
            } => {
                let version = version.0 as i64;
                let source_json = serde_json::to_value(&source).unwrap_or(serde_json::Value::Null);
                sqlx::query(
                    r#"
                    INSERT INTO projection_shooting_day
                        (id, episode_id, label, order_key, date, source, archived, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8, $9)
                    ON CONFLICT (id) DO UPDATE SET
                        episode_id = EXCLUDED.episode_id,
                        label = EXCLUDED.label,
                        order_key = EXCLUDED.order_key,
                        date = EXCLUDED.date,
                        source = EXCLUDED.source,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(id.0)
                .bind(episode_id.0)
                .bind(label)
                .bind(order_key.as_str())
                .bind(sql_date_opt(date))
                .bind(source_json)
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            ShootingDayEvent::ShootingDayRenamed { id, label, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_shooting_day
                    SET label = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id.0)
                .bind(label)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            ShootingDayEvent::ShootingDayRescheduled { id, date, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_shooting_day
                    SET date = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id.0)
                .bind(sql_date_opt(date))
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            ShootingDayEvent::ShootingDayReordered {
                id,
                order_key,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_shooting_day
                    SET order_key = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id.0)
                .bind(order_key.as_str())
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            ShootingDayEvent::ShootingDayArchived { id, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_shooting_day
                    SET archived = true, version = $2, updated_at = $3
                    WHERE id = $1
                    "#,
                )
                .bind(id.0)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            ShootingDayEvent::ShootingDayWrapped {
                id,
                wrapped_at,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_shooting_day
                    SET wrapped_at = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id.0)
                .bind(sql_ts(wrapped_at))
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }

        Ok(())
    }
}
