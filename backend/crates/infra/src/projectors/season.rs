// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Season projection handler: `SeasonEvent` -> `projection_season`.

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::season::aggregate::SeasonAggregate;
use breakdown_core::season::events::SeasonEvent;
use breakdown_core::shared::EventMetadata;
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use super::PROJECTOR_VERSION;
use super::invariant_skip::{SEASON_NUMBER_CONSTRAINT, is_unique_violation_on};
use crate::db_time::sql_ts;
/// Idempotent projector for the `SeasonAggregate`.
#[derive(Clone, Default, Debug)]
pub struct SeasonProjector;

impl EventHandler<Transaction<'_, Postgres>> for SeasonProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<SeasonAggregate>, Transaction<'a, Postgres>>
    for SeasonProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: Uuid,
        event: Event<KameoEventBridge<SeasonEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            SeasonEvent::SeasonCreated {
                id,
                project_id,
                number,
                title,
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
                    INSERT INTO projection_season
                        (id, project_id, number, title, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    ON CONFLICT (id) DO UPDATE SET
                        project_id = EXCLUDED.project_id,
                        number = EXCLUDED.number,
                        title = EXCLUDED.title,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(id)
                .bind(project_id.0)
                .bind(number)
                .bind(title)
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut *sp)
                .await
                {
                    Err(e) if is_unique_violation_on(&e, SEASON_NUMBER_CONSTRAINT) => {
                        tracing::warn!(
                            season_id = %id,
                            constraint = SEASON_NUMBER_CONSTRAINT,
                            "skipped SeasonCreated with duplicate series number (issue #404); projection keeps the authoritative row"
                        );
                        sp.rollback().await?;
                    }
                    Ok(_) => sp.commit().await?,
                    Err(e) => return Err(e),
                }
            }
            SeasonEvent::SeasonRenamed { id, title, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_season
                    SET title = $2, version = $3, updated_at = $4
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(title)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            SeasonEvent::SeasonArchived { id, version } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_season
                    SET archived = true, version = $2, updated_at = $3
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }

        Ok(())
    }
}
