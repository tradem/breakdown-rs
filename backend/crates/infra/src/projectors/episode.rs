// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Episode projection handler: `EpisodeEvent` -> `projection_episode`.

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::episode::aggregate::EpisodeAggregate;
use breakdown_core::episode::events::EpisodeEvent;
use breakdown_core::shared::EventMetadata;
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use super::PROJECTOR_VERSION;
use super::invariant_skip::{EPISODE_NUMBER_CONSTRAINT, is_unique_violation_on};
use crate::db_time::sql_ts;
/// Idempotent projector for the `EpisodeAggregate`.
#[derive(Clone, Default, Debug)]
pub struct EpisodeProjector;

impl EventHandler<Transaction<'_, Postgres>> for EpisodeProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<EpisodeAggregate>, Transaction<'a, Postgres>>
    for EpisodeProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: Uuid,
        event: Event<KameoEventBridge<EpisodeEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            // Issue #770 (dev data reset): the delete removes the projection
            // row. Child tables hang off it with `ON DELETE CASCADE`, so a
            // single statement cleans the aggregate's own read-model surface;
            // no cross-aggregate cascade happens here on purpose (the reset
            // tool deletes children first, so every removed row is backed by a
            // real domain event).
            EpisodeEvent::EpisodeDeleted { id, .. } => {
                sqlx::query("DELETE FROM projection_episode WHERE id = $1")
                    .bind(id)
                    .execute(&mut **ctx)
                    .await?;
            }
            EpisodeEvent::EpisodeCreated {
                id,
                block_id,
                project_id,
                number,
                name,
                version,
            } => {
                let version = version.0 as i64;
                // #404 projector failure behavior: a permanent 23505 on the
                // authoritative numbering constraint is a poison event — it
                // would abort the batch transaction, so the insert is
                // isolated in a SAVEPOINT and the violating event is skipped
                // with a warning instead of panic-killing the worker.
                let mut sp = (&mut *ctx).begin().await?;
                match sqlx::query(
                    r#"
                    INSERT INTO projection_episode
                        (id, block_id, project_id, number, name, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                    ON CONFLICT (id) DO UPDATE SET
                        block_id = EXCLUDED.block_id,
                        project_id = EXCLUDED.project_id,
                        number = EXCLUDED.number,
                        name = EXCLUDED.name,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(id)
                .bind(block_id.0)
                .bind(project_id.0)
                .bind(number)
                .bind(name)
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut *sp)
                .await
                {
                    Err(e) if is_unique_violation_on(&e, EPISODE_NUMBER_CONSTRAINT) => {
                        tracing::warn!(
                            episode_id = %id,
                            constraint = EPISODE_NUMBER_CONSTRAINT,
                            "skipped EpisodeCreated with duplicate series number (issue #404); projection keeps the authoritative row"
                        );
                        sp.rollback().await?;
                    }
                    Ok(_) => sp.commit().await?,
                    Err(e) => return Err(e),
                }
            }
            EpisodeEvent::EpisodeRenamed { id, name, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_episode
                    SET name = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(name)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }

        Ok(())
    }
}
