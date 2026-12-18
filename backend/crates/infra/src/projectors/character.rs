// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Character projection handler: `CharacterEvent` -> `projection_character`.

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::character::aggregate::CharacterAggregate;
use breakdown_core::character::events::CharacterEvent;
use breakdown_core::shared::EventMetadata;
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::PROJECTOR_VERSION;
use crate::db_time::sql_ts;
/// Idempotent projector for the `CharacterAggregate`.
#[derive(Clone, Default, Debug)]
pub struct CharacterProjector;

impl EventHandler<Transaction<'_, Postgres>> for CharacterProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<CharacterAggregate>, Transaction<'a, Postgres>>
    for CharacterProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: Uuid,
        event: Event<KameoEventBridge<CharacterEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            // Issue #770 (dev data reset): the delete removes the projection
            // row. Child tables hang off it with `ON DELETE CASCADE`, so a
            // single statement cleans the aggregate's own read-model surface;
            // no cross-aggregate cascade happens here on purpose (the reset
            // tool deletes children first, so every removed row is backed by a
            // real domain event).
            CharacterEvent::CharacterDeleted { id, .. } => {
                sqlx::query("DELETE FROM projection_character WHERE id = $1")
                    .bind(id)
                    .execute(&mut **ctx)
                    .await?;
            }
            CharacterEvent::CharacterCreated {
                id,
                season_id,
                name,
                category,
                measurements,
                contact_info,
                version,
            } => {
                let measurements_json = serde_json::to_value(&measurements).unwrap_or_default();
                let contact_json = serde_json::to_value(&contact_info).unwrap_or_default();
                let category_json = serde_json::to_value(category).unwrap_or_default();
                let version = version.0 as i64;

                sqlx::query(
                    r#"
                    INSERT INTO projection_character
                        (id, season_id, name, category, measurements, contact, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                    ON CONFLICT (id) DO UPDATE SET
                        season_id = EXCLUDED.season_id,
                        name = EXCLUDED.name,
                        category = EXCLUDED.category,
                        measurements = EXCLUDED.measurements,
                        contact = EXCLUDED.contact,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(id)
                .bind(season_id.0)
                .bind(name)
                .bind(category_json)
                .bind(measurements_json)
                .bind(contact_json)
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            CharacterEvent::MeasurementsUpdated {
                id,
                measurements,
                version,
            } => {
                let measurements_json = serde_json::to_value(&measurements).unwrap_or_default();
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_character
                    SET measurements = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(measurements_json)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            CharacterEvent::CategoryChanged {
                id,
                category,
                version,
            } => {
                // Issue #678: the role type changed — the same shaped UPDATE
                // as the sibling detail events (version guard by the caller's
                // at-least-once idempotency).
                let category_json = serde_json::to_value(category).unwrap_or_default();
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_character
                    SET category = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(category_json)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            CharacterEvent::ContactInfoUpdated {
                id,
                contact_info,
                version,
            } => {
                let contact_json = serde_json::to_value(&contact_info).unwrap_or_default();
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_character
                    SET contact = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(contact_json)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }

        Ok(())
    }
}
