// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use breakdown_core::photo::aggregate::PhotoAggregate;
use breakdown_core::photo::binding::PhotoBinding;
use breakdown_core::photo::events::PhotoEvent;
use breakdown_core::shared::{EventMetadata, PhotoId, PhotoVariant, VariantStatus};
use kameo_es::Event;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use sqlx::{Postgres, Transaction};

use crate::db_time::sql_ts;
/// Idempotent projector for the `PhotoAggregate`.
#[derive(Clone, Default, Debug)]
pub struct PhotoProjector;

impl EventHandler<Transaction<'_, Postgres>> for PhotoProjector {
    type Error = sqlx::Error;
}

impl<'a> EntityEventHandler<KameoEntityBridge<PhotoAggregate>, Transaction<'a, Postgres>>
    for PhotoProjector
{
    async fn handle(
        &mut self,
        ctx: &mut Transaction<'a, Postgres>,
        _id: PhotoId,
        event: Event<KameoEventBridge<PhotoEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        let updated_at = event.timestamp;

        match event.data.0 {
            PhotoEvent::PhotoUploaded {
                id,
                content_type,
                size_bytes,
                variant_statuses,
                binding,
                ..
            } => {
                // Insert the photo row.
                // Store binding as JSON so the actual costume_id / scene_shoot_id
                // can be recovered later (e.g. by the photo delete saga).
                let binding_json =
                    serde_json::to_value(&binding).unwrap_or(serde_json::Value::Null);

                sqlx::query(
                    r#"
                    INSERT INTO projection_photo
                        (photo_id, content_type, size_bytes, created_at, updated_at, binding, projector_version)
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    ON CONFLICT (photo_id) DO UPDATE SET
                        content_type = EXCLUDED.content_type,
                        size_bytes = EXCLUDED.size_bytes,
                        updated_at = EXCLUDED.updated_at,
                        binding = EXCLUDED.binding,
                        projector_version = EXCLUDED.projector_version
                    "#,
                )
                .bind(id.0)
                .bind(&content_type)
                .bind(size_bytes as i64)
                .bind(sql_ts(updated_at))
                .bind(sql_ts(updated_at))
                .bind(binding_json)
                .bind(crate::projectors::PROJECTOR_VERSION)
                .execute(&mut **ctx)
                .await?;

                // Insert variant rows (all initially Pending).
                for (variant, status) in variant_statuses {
                    let size = if matches!(variant, PhotoVariant::Original) {
                        size_bytes as i64
                    } else {
                        0
                    };
                    sqlx::query(
                        r#"
                        INSERT INTO projection_photo_variant
                            (photo_id, variant, status, size_bytes, created_at)
                        VALUES ($1, $2, $3, $4, $5)
                        ON CONFLICT (photo_id, variant) DO UPDATE SET
                            status = EXCLUDED.status,
                            size_bytes = EXCLUDED.size_bytes
                        "#,
                    )
                    .bind(id.0)
                    .bind(variant.as_str())
                    .bind(status_as_str(status))
                    .bind(size)
                    .bind(sql_ts(updated_at))
                    .execute(&mut **ctx)
                    .await?;
                }

                // Handle continuity binding: populate projection_continuity_photo.
                // ADR-042 (issue #1074): `scene_shoot_id` carries no foreign
                // key — the scene_shoot projector owns that row with its own
                // checkpoint, so the binding is written first and becomes
                // joinable when the shoot lands. The `photo_id` half keeps its
                // FK: this projector writes both sides of that relation.
                if let PhotoBinding::Continuity {
                    scene_shoot_id,
                    piece_id,
                } = binding
                {
                    sqlx::query(
                        r#"
                        INSERT INTO projection_continuity_photo
                            (photo_id, scene_shoot_id, piece_id)
                        VALUES ($1, $2, $3)
                        ON CONFLICT (photo_id, scene_shoot_id) DO UPDATE SET
                            piece_id = EXCLUDED.piece_id
                        "#,
                    )
                    .bind(id.0)
                    .bind(scene_shoot_id.0)
                    .bind(piece_id)
                    .execute(&mut **ctx)
                    .await?;
                }
            }
            PhotoEvent::OriginalNormalized {
                id,
                new_size,
                version,
                ..
            } => {
                let version = version.0 as i64;
                // Update the original variant to Ready + new size.
                sqlx::query(
                    r#"
                    UPDATE projection_photo_variant
                    SET status = 'ready', size_bytes = $2
                    WHERE photo_id = $1 AND variant = 'original'
                    "#,
                )
                .bind(id.0)
                .bind(new_size as i64)
                .execute(&mut **ctx)
                .await?;

                // Update the photo row with the new size and exif_stripped timestamp.
                sqlx::query(
                    r#"
                    UPDATE projection_photo
                    SET size_bytes = $2, updated_at = $3
                    WHERE photo_id = $1
                    "#,
                )
                .bind(id.0)
                .bind(new_size as i64)
                .bind(sql_ts(updated_at))
                .execute(&mut **ctx)
                .await?;

                Self::touch_photo(ctx, id, version, updated_at).await?;
            }
            PhotoEvent::VariantGenerated {
                id,
                variant,
                size_bytes,
                version,
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_photo_variant
                    SET status = 'ready', size_bytes = $3
                    WHERE photo_id = $1 AND variant = $2
                    "#,
                )
                .bind(id.0)
                .bind(variant.as_str())
                .bind(size_bytes as i64)
                .execute(&mut **ctx)
                .await?;

                Self::touch_photo(ctx, id, version, updated_at).await?;
            }
            PhotoEvent::VariantFailed {
                id,
                variant,
                version,
                ..
            } => {
                let version = version.0 as i64;
                sqlx::query(
                    r#"
                    UPDATE projection_photo_variant
                    SET status = 'failed'
                    WHERE photo_id = $1 AND variant = $2
                    "#,
                )
                .bind(id.0)
                .bind(variant.as_str())
                .execute(&mut **ctx)
                .await?;

                Self::touch_photo(ctx, id, version, updated_at).await?;
            }
            PhotoEvent::PhotoDeleted { id, .. } => {
                // Delete variant rows (ON DELETE CASCADE handles this, but
                // delete explicitly for clarity).
                sqlx::query(
                    r#"
                    DELETE FROM projection_photo_variant
                    WHERE photo_id = $1
                    "#,
                )
                .bind(id.0)
                .execute(&mut **ctx)
                .await?;

                sqlx::query(
                    r#"
                    DELETE FROM projection_photo
                    WHERE photo_id = $1
                    "#,
                )
                .bind(id.0)
                .execute(&mut **ctx)
                .await?;

                // Note: projection_costume_photo rows are removed by the
                // Costume projector on PhotoUnlinked events, not here.
            }
        }

        Ok(())
    }
}

impl PhotoProjector {
    async fn touch_photo(
        ctx: &mut Transaction<'_, Postgres>,
        id: PhotoId,
        version: i64,
        updated_at: jiff::Timestamp,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            UPDATE projection_photo
            SET version = $2, updated_at = $3
            WHERE photo_id = $1
            "#,
        )
        .bind(id.0)
        .bind(version)
        .bind(sql_ts(updated_at))
        .execute(&mut **ctx)
        .await?;
        Ok(())
    }
}

fn status_as_str(status: VariantStatus) -> &'static str {
    match status {
        VariantStatus::Pending => "pending",
        VariantStatus::Ready => "ready",
        VariantStatus::Failed => "failed",
    }
}

#[cfg(test)]
mod tests {
    // Test code lifts the workspace clippy panics/unwrap lints via
    // `#![cfg_attr(test, allow(...))]` in `crates/infra/src/lib.rs`.

    use breakdown_core::shared::VariantStatus;

    use super::status_as_str;

    /// Kills the `replace status_as_str -> &'static str with ""` and `with
    /// "xyzzy"` mutants: each status must map to its exact projection
    /// string, never an empty or arbitrary value.
    #[test]
    fn status_as_str_matches_projection_strings() {
        assert_eq!(status_as_str(VariantStatus::Pending), "pending");
        assert_eq!(status_as_str(VariantStatus::Ready), "ready");
        assert_eq!(status_as_str(VariantStatus::Failed), "failed");
    }
}
