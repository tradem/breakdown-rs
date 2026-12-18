// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: moonshotai/kimi-k3 (openrouter)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! SceneShoot projection handler: `SceneShootEvent` -> `projection_scene_shoot`.

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::scene_shoot::aggregate::SceneShootAggregate;
use breakdown_core::scene_shoot::events::SceneShootEvent;
use breakdown_core::shared::{EventMetadata, SceneShootId};
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Acquire, Postgres, Transaction};

use super::PROJECTOR_VERSION;
use super::invariant_skip::{SCENE_SHOOT_PAIR_CONSTRAINT, is_unique_violation_on};
use crate::db_time::sql_ts;
/// Idempotent projector for the `SceneShootAggregate`.
#[derive(Clone, Default, Debug)]
pub struct SceneShootProjector;

impl EventHandler<Transaction<'_, Postgres>> for SceneShootProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<SceneShootAggregate>, Transaction<'a, Postgres>>
    for SceneShootProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: SceneShootId,
        event: Event<KameoEventBridge<SceneShootEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            // Issue #770 (dev data reset): the delete removes the projection
            // row. `projection_scene_shoot` has no foreign key to the scene or
            // the shooting day it names (ADR-042 / issue #1074), and its own
            // child `projection_continuity_photo` lost the cascade with it, so
            // the binding rows go first — they belong to the photo projector,
            // which is exactly why the constraint could not be kept.
            SceneShootEvent::SceneShootDeleted { id, .. } => {
                sqlx::query("DELETE FROM projection_continuity_photo WHERE scene_shoot_id = $1")
                    .bind(id.0)
                    .execute(&mut **ctx)
                    .await?;
                sqlx::query("DELETE FROM projection_scene_shoot WHERE id = $1")
                    .bind(id.0)
                    .execute(&mut **ctx)
                    .await?;
            }
            SceneShootEvent::SceneShootPlanned {
                id,
                scene_id,
                shooting_day_id,
                planned_order,
                status,
                version,
            } => {
                let version = version.0 as i64;
                // ADR-042 (issue #1074): neither `scene_id` nor
                // `shooting_day_id` carries a foreign key. The scene and
                // shooting_day rows are written by their own projectors with
                // their own checkpoints, so this row is legitimately written
                // first and must become valid when the parent lands — not
                // after a retry budget that ends in a dead letter.
                //
                // #404 projector failure behavior: a permanent 23505 on the
                // authoritative pair-uniqueness constraint is a poison event
                // — it would abort the batch transaction, so the insert is
                // isolated in a SAVEPOINT and the violating event is skipped
                // with a warning instead of panic-killing the worker.
                let mut sp = (&mut *ctx).begin().await?;
                match sqlx::query(
                    r#"
                    INSERT INTO projection_scene_shoot
                        (id, scene_id, shooting_day_id, planned_order, status, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                    ON CONFLICT (id) DO UPDATE SET
                        scene_id = EXCLUDED.scene_id,
                        shooting_day_id = EXCLUDED.shooting_day_id,
                        planned_order = EXCLUDED.planned_order,
                        status = EXCLUDED.status,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    WHERE projection_scene_shoot.version < EXCLUDED.version
                    "#,
                )
                .bind(id.0)
                .bind(scene_id)
                .bind(shooting_day_id.0)
                .bind(planned_order.0)
                .bind(status.as_str())
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut *sp)
                .await
                {
                    Err(e) if is_unique_violation_on(&e, SCENE_SHOOT_PAIR_CONSTRAINT) => {
                        tracing::warn!(
                            scene_shoot_id = %id,
                            constraint = SCENE_SHOOT_PAIR_CONSTRAINT,
                            "skipped SceneShootPlanned with duplicate scene/shooting-day pair (issue #404); projection keeps the authoritative row"
                        );
                        sp.rollback().await?;
                    }
                    Ok(_) => sp.commit().await?,
                    Err(e) => return Err(e),
                }
            }
            SceneShootEvent::SceneShootReplanned {
                id,
                planned_order,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET planned_order = $2, version = $3, updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(planned_order.0)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::SceneShootStarted {
                id,
                start_dt,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET start_dt = $2, status = 'InProgress', version = $3, updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(sql_ts(start_dt))
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::SceneShootActualOrderSet {
                id,
                actual_order,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET actual_order = $2,
                        status = CASE WHEN status = 'Planned' OR status = 'Scheduled'
                            THEN 'InProgress' ELSE status END,
                        version = $3,
                        updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(actual_order.0)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::SceneShootFinished {
                id,
                end_dt,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET end_dt = $2, status = 'Shot', version = $3, updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(sql_ts(end_dt))
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::SceneShootSkipped { id, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET status = 'Skipped', version = $2, updated_at = $3
                    WHERE id = $1 AND version < $2
                    "#,
                )
                .bind(id.0)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::ShootDayNoteAdded {
                id,
                note_id,
                body,
                version,
                ..
            } => {
                let version = version.0 as i64;
                // Append the note to the JSONB notes array.
                // Idempotent: the version guard skips re-delivery (same version).
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET notes = notes || $2::jsonb,
                        version = $3,
                        updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(serde_json::json!([{"id": note_id, "body": body}]).to_string())
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::ShootDayNoteUpdated {
                id,
                note_id,
                body,
                version,
            } => {
                let version = version.0 as i64;
                // Find and replace the note body by note_id in the JSONB array.
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET notes = (
                        SELECT jsonb_agg(
                            CASE
                                WHEN elem->>'id' = $2 THEN jsonb_build_object('id', $2, 'body', $3)
                                ELSE elem
                            END
                        )
                        FROM jsonb_array_elements(notes) AS elem
                    ),
                    version = $4,
                    updated_at = $5
                    WHERE id = $1 AND version < $4
                    "#,
                )
                .bind(id.0)
                .bind(note_id.to_string())
                .bind(&body)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::ShootDayNoteRemoved {
                id,
                note_id,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET notes = (
                        SELECT COALESCE(jsonb_agg(elem), '[]'::jsonb)
                        FROM jsonb_array_elements(notes) AS elem
                        WHERE elem->>'id' != $2
                    ),
                    version = $3,
                    updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(note_id.to_string())
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::ContinuityPhotoLinked {
                id,
                photo_id,
                version,
            } => {
                let version = version.0 as i64;
                // Append photo_id to the continuity_photo_ids array.
                // Idempotent: the version guard skips re-delivery (same version).
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET continuity_photo_ids = array_append(
                            COALESCE(continuity_photo_ids, '{}'),
                            $2
                        ),
                        version = $3,
                        updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(photo_id.0)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneShootEvent::ContinuityPhotoUnlinked {
                id,
                photo_id,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene_shoot
                    SET continuity_photo_ids = array_remove(
                            COALESCE(continuity_photo_ids, '{}'),
                            $2
                        ),
                        version = $3,
                        updated_at = $4
                    WHERE id = $1 AND version < $3
                    "#,
                )
                .bind(id.0)
                .bind(photo_id.0)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }

        Ok(())
    }
}
