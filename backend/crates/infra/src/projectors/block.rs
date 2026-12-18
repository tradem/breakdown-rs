// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Block projection handler: `BlockEvent` -> `projection_block`.

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::block::aggregate::BlockAggregate;
use breakdown_core::block::events::BlockEvent;
use breakdown_core::shared::EventMetadata;
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use super::PROJECTOR_VERSION;
use super::invariant_skip::{BLOCK_NUMBER_CONSTRAINT, is_unique_violation_on};
use crate::db_time::{sql_date_opt, sql_ts};
/// Idempotent projector for the `BlockAggregate`.
#[derive(Clone, Default, Debug)]
pub struct BlockProjector;

impl EventHandler<Transaction<'_, Postgres>> for BlockProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<BlockAggregate>, Transaction<'a, Postgres>>
    for BlockProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: Uuid,
        event: Event<KameoEventBridge<BlockEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            BlockEvent::BlockCreated {
                id,
                season_id,
                project_id,
                number,
                start_date,
                end_date,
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
                    INSERT INTO projection_block
                        (id, season_id, project_id, number, start_date, end_date, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                    ON CONFLICT (id) DO UPDATE SET
                        season_id = EXCLUDED.season_id,
                        project_id = EXCLUDED.project_id,
                        number = EXCLUDED.number,
                        start_date = EXCLUDED.start_date,
                        end_date = EXCLUDED.end_date,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(id)
                .bind(season_id.0)
                .bind(project_id.0)
                .bind(number)
                .bind(sql_date_opt(start_date))
                .bind(sql_date_opt(end_date))
                .bind(version)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut *sp)
                .await
                {
                    Err(e) if is_unique_violation_on(&e, BLOCK_NUMBER_CONSTRAINT) => {
                        tracing::warn!(
                            block_id = %id,
                            constraint = BLOCK_NUMBER_CONSTRAINT,
                            "skipped BlockCreated with duplicate series number (issue #404); projection keeps the authoritative row"
                        );
                        sp.rollback().await?;
                    }
                    Ok(_) => sp.commit().await?,
                    Err(e) => return Err(e),
                }
            }
            BlockEvent::BlockTimeSpanUpdated {
                id,
                start_date,
                end_date,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_block
                    SET start_date = $2, end_date = $3, version = $4, updated_at = $5
                    WHERE id = $1
                    "#,
                )
                .bind(id)
                .bind(sql_date_opt(start_date))
                .bind(sql_date_opt(end_date))
                .bind(version)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }

        Ok(())
    }
}
