// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Scene projection handler: `SceneEvent` -> `projection_scene` + `projection_scene_character`.

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::scene::aggregate::SceneAggregate;
use breakdown_core::scene::events::SceneEvent;
use breakdown_core::shared::EventMetadata;
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::PROJECTOR_VERSION;
use crate::db_time::sql_ts;
/// Idempotent projector for the `SceneAggregate`.
#[derive(Clone, Default, Debug)]
pub struct SceneProjector;

impl EventHandler<Transaction<'_, Postgres>> for SceneProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<SceneAggregate>, Transaction<'a, Postgres>>
    for SceneProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: Uuid,
        event: Event<KameoEventBridge<SceneEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            // Issue #770 (dev data reset): the delete removes the projection
            // row. The child tables whose rows one projector owns still hang
            // off it with `ON DELETE CASCADE` (`projection_scene_character`,
            // `projection_scene_outfit_assignment`,
            // `projection_scene_shooting_day`).
            //
            // `projection_scene_shoot` and `projection_continuity_photo` do
            // NOT: their foreign keys are gone (ADR-042 / issue #1074 — the
            // scene_shoot and photo projectors write those tables, so this one
            // cannot guarantee their rows exist and the constraint used to
            // dead-letter a lagging child). The cascade they provided is
            // spelled out here instead, children first. A `SceneDeleted` is a
            // dev-data-reset path, so every removed row is still backed by a
            // real domain event.
            SceneEvent::SceneDeleted { id, .. } => {
                sqlx::query(
                    r#"
                    DELETE FROM projection_continuity_photo cp
                    USING projection_scene_shoot ss
                    WHERE cp.scene_shoot_id = ss.id AND ss.scene_id = $1
                    "#,
                )
                .bind(id)
                .execute(&mut **ctx)
                .await?;
                sqlx::query("DELETE FROM projection_scene_shoot WHERE scene_id = $1")
                    .bind(id)
                    .execute(&mut **ctx)
                    .await?;
                sqlx::query("DELETE FROM projection_scene WHERE id = $1")
                    .bind(id)
                    .execute(&mut **ctx)
                    .await?;
            }
            SceneEvent::SceneCreated {
                id,
                episode_id,
                details,
                assigned_characters,
                source,
                version,
            } => {
                let version = version.0 as i64;
                let source_json =
                    serde_json::to_value(&source).map_err(|_e| sqlx::Error::ColumnDecode {
                        index: "source".to_owned(),
                        source: Box::new(std::io::Error::other(
                            "SceneSource failed to serialize to projection JSON",
                        )),
                    })?;
                sqlx::query(
                    r#"
                    INSERT INTO projection_scene
                        (id, episode_id, scene_number, location, mood, is_schedule_set, summary, script_day, scene_score, synopsis_score, source, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
                    ON CONFLICT (id) DO UPDATE SET
                        episode_id = EXCLUDED.episode_id,
                        scene_number = EXCLUDED.scene_number,
                        location = EXCLUDED.location,
                        mood = EXCLUDED.mood,
                        is_schedule_set = EXCLUDED.is_schedule_set,
                        summary = EXCLUDED.summary,
                        script_day = EXCLUDED.script_day,
                        scene_score = EXCLUDED.scene_score,
                        synopsis_score = EXCLUDED.synopsis_score,
                        source = EXCLUDED.source,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(id)
                .bind(episode_id.0)
                .bind(details.scene_number.map(|n| n as i32))
                .bind(details.location)
                .bind(details.mood)
                .bind(details.is_schedule_set)
                .bind(details.summary)
                .bind(details.script_day)
                // Decision-Model scores (issue #834): written on create,
                // `None` binds as NULL (unscored scene). `double precision`
                // columns; the domain values are `f32` (lossless upcast).
                .bind(details.scene_score.map(f64::from))
                .bind(details.synopsis_score.map(f64::from))
                .bind(source_json)
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;

                for character_id in assigned_characters {
                    sqlx::query(
                        r#"
                        INSERT INTO projection_scene_character (scene_id, character_id, version)
                        VALUES ($1, $2, $3)
                        ON CONFLICT (scene_id, character_id) DO UPDATE SET
                            version = EXCLUDED.version
                        "#,
                    )
                    .bind(id)
                    .bind(character_id)
                    .bind(version)
                    .execute(&mut **ctx)
                    .await?;
                }
            }
            SceneEvent::SceneDetailsUpdated {
                id,
                details,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_scene
                    SET scene_number = $2,
                        location = $3,
                        mood = $4,
                        is_schedule_set = $5,
                        summary = $6,
                        script_day = $7,
                        version = $8,
                        updated_at = $9
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(details.scene_number.map(|n| n as i32))
                .bind(details.location)
                .bind(details.mood)
                .bind(details.is_schedule_set)
                .bind(details.summary)
                .bind(details.script_day)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SceneEvent::CharacterAssigned {
                id,
                character_id,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    INSERT INTO projection_scene_character (scene_id, character_id, version)
                    VALUES ($1, $2, $3)
                    ON CONFLICT (scene_id, character_id) DO UPDATE SET
                        version = EXCLUDED.version
                    "#,
                )
                .bind(id)
                .bind(character_id)
                .bind(version)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::CharacterRemoved {
                id,
                character_id,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    DELETE FROM projection_scene_character
                    WHERE scene_id = $1 AND character_id = $2
                    "#,
                )
                .bind(id)
                .bind(character_id)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::ShootingDayScheduled {
                id,
                shooting_day_id,
                version,
            } => {
                let version = version.0 as i64;
                // ADR-042 (issue #1074): `shooting_day_id` carries no foreign
                // key, because the shooting_day projector writes the parent
                // row with its own checkpoint. The link is valid as soon as
                // that row lands; the read queries join, so a lagging parent
                // is invisible here rather than an error.
                sqlx::query(
                    r#"
                    INSERT INTO projection_scene_shooting_day (scene_id, shooting_day_id, version)
                    VALUES ($1, $2, $3)
                    ON CONFLICT (scene_id, shooting_day_id) DO UPDATE SET
                        version = EXCLUDED.version
                    "#,
                )
                .bind(id)
                .bind(shooting_day_id.0)
                .bind(version)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::ShootingDayUnscheduled {
                id,
                shooting_day_id,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    DELETE FROM projection_scene_shooting_day
                    WHERE scene_id = $1 AND shooting_day_id = $2
                    "#,
                )
                .bind(id)
                .bind(shooting_day_id.0)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::OutfitBeatAdded {
                id,
                character_id,
                outfit_id,
                order,
                note,
                version,
            } => {
                let version = version.0 as i64;
                // Version guard (issue #546, CodeRabbit review): a replayed
                // older add event must not recreate a removed beat — claim
                // the parent version first, skip the mutation when a
                // same-or-newer version is already projected.
                if !Self::guard_parent(ctx, id, version, updated_at).await? {
                    return Ok(());
                }
                sqlx::query(
                    r#"
                    INSERT INTO projection_scene_outfit_assignment
                        (scene_id, character_id, "order", outfit_id, note, version)
                    VALUES ($1, $2, $3, $4, $5, $6)
                    ON CONFLICT (scene_id, character_id, "order") DO UPDATE SET
                        outfit_id = EXCLUDED.outfit_id,
                        note = EXCLUDED.note,
                        version = EXCLUDED.version
                    "#,
                )
                .bind(id)
                .bind(character_id)
                .bind(order as i32)
                .bind(outfit_id)
                .bind(note)
                .bind(version)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::OutfitBeatUpdated {
                id,
                character_id,
                order,
                outfit_id,
                note,
                version,
            } => {
                let version = version.0 as i64;
                if !Self::guard_parent(ctx, id, version, updated_at).await? {
                    return Ok(());
                }
                sqlx::query(
                    r#"
                    UPDATE projection_scene_outfit_assignment
                    SET outfit_id = $3,
                        note = $4,
                        version = $5
                    WHERE scene_id = $1 AND character_id = $2 AND "order" = $6
                    "#,
                )
                .bind(id)
                .bind(character_id)
                .bind(outfit_id)
                .bind(note)
                .bind(version)
                .bind(order as i32)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::OutfitBeatRemoved {
                id,
                character_id,
                order,
                version,
            } => {
                let version = version.0 as i64;
                if !Self::guard_parent(ctx, id, version, updated_at).await? {
                    return Ok(());
                }
                // Exactly one row goes; surviving orders are untouched —
                // denseness is an aggregate fact, not a projection repair job.
                sqlx::query(
                    r#"
                    DELETE FROM projection_scene_outfit_assignment
                    WHERE scene_id = $1 AND character_id = $2 AND "order" = $3
                    "#,
                )
                .bind(id)
                .bind(character_id)
                .bind(order as i32)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
            SceneEvent::OutfitBeatsCleared {
                id,
                character_id,
                version,
            } => {
                let version = version.0 as i64;
                if !Self::guard_parent(ctx, id, version, updated_at).await? {
                    return Ok(());
                }
                sqlx::query(
                    r#"
                    DELETE FROM projection_scene_outfit_assignment
                    WHERE scene_id = $1 AND character_id = $2
                    "#,
                )
                .bind(id)
                .bind(character_id)
                .execute(&mut **ctx)
                .await?;

                Self::touch_parent(ctx, id, version, updated_at).await?;
            }
        }

        Ok(())
    }
}

impl SceneProjector {
    /// Claim the parent scene version for a beat mutation (issue #546,
    /// CodeRabbit review). Returns `true` when the incoming event version is
    /// newer than the projected parent version — the caller may then mutate
    /// the beat rows in the same transaction. `false` means a
    /// same-or-newer version is already projected (at-least-once
    /// redelivery of a stale event): the mutation must be skipped so a
    /// replayed add cannot recreate a removed beat.
    async fn guard_parent(
        ctx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        version: i64,
        updated_at: jiff::Timestamp,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"
            UPDATE projection_scene
            SET version = $2, updated_at = $3
            WHERE id = $1 AND version < $2
            "#,
        )
        .bind(id)
        .bind(version)
        .bind(sql_ts(updated_at))
        .execute(&mut **ctx)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn touch_parent(
        ctx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        version: i64,
        updated_at: jiff::Timestamp,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            UPDATE projection_scene
            SET version = $2, updated_at = $3
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(version)
        .bind(sql_ts(updated_at))
        .execute(&mut **ctx)
        .await?;
        Ok(())
    }
}
