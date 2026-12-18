// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::ai::aggregate::AiConfig;
use breakdown_core::ai::events::AiConfigEvent;
use breakdown_core::shared::EventMetadata;
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::PROJECTOR_VERSION;
use crate::db_time::sql_ts;
#[derive(Clone, Default, Debug)]
pub struct AiConfigProjector;

impl EventHandler<Transaction<'_, Postgres>> for AiConfigProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<AiConfig>, Transaction<'a, Postgres>>
    for AiConfigProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: Uuid,
        event: Event<KameoEventBridge<AiConfigEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;
        match event.data.0 {
            AiConfigEvent::Created {
                id,
                user_id,
                provider,
                assistant_model,
                image_model,
                prompts,
                vault_key_id,
                cost_display_preference,
                decision_provider,
                decision_model,
                decision_vault_key_id,
                vision_provider,
                vision_model,
                vision_vault_key_id,
                vision_zdr_attested,
                reasoning_effort,
                zdr_attested,
                version,
            } => {
                let prompts = serde_json::to_value(prompts).map_err(|error| {
                    sqlx::Error::Protocol(format!("cannot serialize AI prompts: {error}"))
                })?;
                sqlx::query(
                    r#"
                    INSERT INTO ai_import.projection_ai_config
                        (id, user_id, provider, assistant_model, image_model,
                         prompts, vault_key_id, cost_display_preference,
                         decision_provider, decision_model, decision_vault_key_id,
                         vision_provider, vision_model, vision_vault_key_id,
                         vision_zdr_attested,
                         reasoning_effort, zdr_attested,
                         revoked, version, projector_version, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                            $12, $13, $14, $15, $16, $17, FALSE, $18, $19, $20)
                    ON CONFLICT (id) DO UPDATE SET
                        user_id = EXCLUDED.user_id,
                        provider = EXCLUDED.provider,
                        assistant_model = EXCLUDED.assistant_model,
                        image_model = EXCLUDED.image_model,
                        prompts = EXCLUDED.prompts,
                        vault_key_id = EXCLUDED.vault_key_id,
                        cost_display_preference = EXCLUDED.cost_display_preference,
                        decision_provider = EXCLUDED.decision_provider,
                        decision_model = EXCLUDED.decision_model,
                        decision_vault_key_id = EXCLUDED.decision_vault_key_id,
                        vision_provider = EXCLUDED.vision_provider,
                        vision_model = EXCLUDED.vision_model,
                        vision_vault_key_id = EXCLUDED.vision_vault_key_id,
                        vision_zdr_attested = EXCLUDED.vision_zdr_attested,
                        reasoning_effort = EXCLUDED.reasoning_effort,
                        zdr_attested = EXCLUDED.zdr_attested,
                        revoked = EXCLUDED.revoked,
                        version = EXCLUDED.version,
                        projector_version = EXCLUDED.projector_version,
                        updated_at = EXCLUDED.updated_at
                    WHERE ai_import.projection_ai_config.version < EXCLUDED.version
                    "#,
                )
                .bind(id)
                .bind(user_id.as_str())
                .bind(provider.as_str())
                .bind(assistant_model)
                .bind(image_model)
                .bind(prompts)
                .bind(vault_key_id)
                .bind(cost_display_preference.as_str())
                // Decision Model slot (issue #722): all three are nullable;
                // a pre-#722 event replays to NULL/NULL/NULL.
                .bind(decision_provider.map(|p| p.as_str().to_owned()))
                .bind(decision_model)
                .bind(decision_vault_key_id)
                // Vision slot (issue #1013): NULL/NULL/NULL + FALSE is the
                // "use the assistant pair" state of every pre-#1013 event.
                .bind(vision_provider.map(|p| p.as_str().to_owned()))
                .bind(vision_model)
                .bind(vision_vault_key_id)
                .bind(vision_zdr_attested)
                // NULL = `Auto` = "send no field", not "missing".
                .bind(
                    reasoning_effort
                        .effort()
                        .map(breakdown_core::ai::ReasoningEffort::as_str),
                )
                // Issue #968: the operator's ZDR attestation is plain config
                // state (not a secret) — the vault holds only key material.
                .bind(zdr_attested)
                .bind(i64::try_from(version.0).map_err(|error| {
                    sqlx::Error::Protocol(format!(
                        "AI config aggregate version exceeds database range: {error}"
                    ))
                })?)
                .bind(PROJECTOR_VERSION)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            AiConfigEvent::Updated {
                id,
                provider,
                assistant_model,
                image_model,
                prompts,
                vault_key_id,
                cost_display_preference,
                decision_provider,
                decision_model,
                decision_vault_key_id,
                vision_provider,
                vision_model,
                vision_vault_key_id,
                vision_zdr_attested,
                reasoning_effort,
                zdr_attested,
                version,
            } => {
                let prompts = serde_json::to_value(prompts).map_err(|error| {
                    sqlx::Error::Protocol(format!("cannot serialize AI prompts: {error}"))
                })?;
                sqlx::query(
                    r#"
                    UPDATE ai_import.projection_ai_config
                    SET provider = $2, assistant_model = $3, image_model = $4,
                        prompts = $5, vault_key_id = $6,
                        cost_display_preference = COALESCE($7, cost_display_preference),
                        decision_provider = $8, decision_model = $9,
                        decision_vault_key_id = $10,
                        vision_provider = $11, vision_model = $12,
                        vision_vault_key_id = $13,
                        vision_zdr_attested = $14,
                        reasoning_effort = $15,
                        zdr_attested = COALESCE($16, zdr_attested),
                        revoked = FALSE,
                        version = $17, updated_at = $18
                    WHERE id = $1 AND version < $17
                    "#,
                )
                .bind(id)
                .bind(provider.as_str())
                .bind(assistant_model)
                .bind(image_model)
                .bind(prompts)
                .bind(vault_key_id)
                // `None` = the update did not touch the preference — keep the
                // currently projected value instead of overwriting it.
                .bind(
                    cost_display_preference
                        .as_ref()
                        .map(|preference| preference.as_str()),
                )
                // Decision Model slot (issue #722): the aggregate emits the
                // whole resolved triple, so the projection simply assigns it
                // (NULLs included — the slot was cleared).
                .bind(decision_provider.map(|p| p.as_str().to_owned()))
                .bind(decision_model)
                .bind(decision_vault_key_id)
                // Vision slot (issue #1013): the aggregate emits the whole
                // RESOLVED slot, so the projection assigns it (NULLs included —
                // the slot was cleared).
                .bind(vision_provider.map(|p| p.as_str().to_owned()))
                .bind(vision_model)
                .bind(vision_vault_key_id)
                .bind(vision_zdr_attested)
                // The aggregate emits the RESOLVED choice, so the projection
                // assigns it directly — `Auto` nulls the column.
                .bind(
                    reasoning_effort
                        .effort()
                        .map(breakdown_core::ai::ReasoningEffort::as_str),
                )
                // `None` = the update did not touch the attestation — keep the
                // projected value (issue #968).
                .bind(zdr_attested)
                .bind(i64::try_from(version.0).map_err(|error| {
                    sqlx::Error::Protocol(format!(
                        "AI config aggregate version exceeds database range: {error}"
                    ))
                })?)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
            AiConfigEvent::Revoked { id, version } => {
                sqlx::query(
                    r#"
                    UPDATE ai_import.projection_ai_config
                    SET revoked = TRUE, version = $2, updated_at = $3
                    WHERE id = $1 AND version < $2
                    "#,
                )
                .bind(id)
                .bind(i64::try_from(version.0).map_err(|error| {
                    sqlx::Error::Protocol(format!(
                        "AI config aggregate version exceeds database range: {error}"
                    ))
                })?)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;
            }
        }
        Ok(())
    }
}
