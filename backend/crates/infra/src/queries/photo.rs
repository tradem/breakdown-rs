// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: longcat-2.0 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use async_trait::async_trait;
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::PHOTO_NOT_FOUND;
use breakdown_core::photo::binding::PhotoBinding;
use breakdown_core::photo::ports::{PhotoReferenceCountQuery, PhotoRepository};
use breakdown_core::photo::views::{PhotoVariantView, PhotoView};
use breakdown_core::shared::{AggregateVersion, PhotoId, PhotoVariant, VariantStatus};
use jiff::Timestamp;
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

use super::PgPhotoReferenceCountQuery;
/// PostgreSQL read adapter for photo projections.
#[derive(Clone)]
pub struct PhotoRepositoryImpl {
    pool: PgPool,
    reference_counts: Arc<dyn PhotoReferenceCountQuery>,
}

impl fmt::Debug for PhotoRepositoryImpl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhotoRepositoryImpl")
            .field("pool", &self.pool)
            .finish_non_exhaustive()
    }
}

impl PhotoRepositoryImpl {
    pub fn new(pool: PgPool) -> Self {
        let reference_counts: Arc<dyn PhotoReferenceCountQuery> =
            Arc::new(PgPhotoReferenceCountQuery::new(pool.clone()));
        Self {
            pool,
            reference_counts,
        }
    }

    /// Build the adapter with an injected reference-count query port.
    #[must_use]
    pub fn with_reference_counts(
        pool: PgPool,
        reference_counts: Arc<dyn PhotoReferenceCountQuery>,
    ) -> Self {
        Self {
            pool,
            reference_counts,
        }
    }
}

#[async_trait]
impl PhotoRepository for PhotoRepositoryImpl {
    async fn find_by_id(&self, id: PhotoId) -> Result<PhotoView, DomainError> {
        let row = sqlx::query(
            r#"
            SELECT photo_id, content_type, size_bytes, version, created_at, updated_at, binding
            FROM projection_photo
            WHERE photo_id = $1
            "#,
        )
        .bind(id.0)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?
        .ok_or(DomainError::NotFound {
            code: &PHOTO_NOT_FOUND,
            resource: "photo",
            id: id.0,
        })?;

        let photo_id: Uuid = row.try_get("photo_id").map_err(map_err)?;
        let version: i64 = row.try_get("version").map_err(map_err)?;
        let exif_stripped_at: Option<Timestamp> = None; // projected from events

        // Fetch variants
        let variant_rows = sqlx::query(
            r#"
            SELECT photo_id, variant, status, size_bytes, created_at
            FROM projection_photo_variant
            WHERE photo_id = $1
            ORDER BY variant
            "#,
        )
        .bind(photo_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        let variants: Vec<PhotoVariantView> = variant_rows
            .into_iter()
            .map(|r| {
                let variant_str: String = r.try_get("variant").map_err(map_err)?;
                let status_str: String = r.try_get("status").map_err(map_err)?;
                let size_bytes: i64 = r.try_get("size_bytes").map_err(map_err)?;
                Ok(PhotoVariantView {
                    kind: parse_variant(&variant_str)?,
                    status: parse_status(&status_str)?,
                    size_bytes: size_bytes as u64,
                })
            })
            .collect::<Result<Vec<_>, DomainError>>()?;

        let binding: String = row.try_get("binding").map_err(map_err)?;
        let binding = parse_binding(&binding).map_err(DomainError::conflict)?;

        Ok(PhotoView {
            id: PhotoId::from_uuid(photo_id),
            content_type: row.try_get("content_type").map_err(map_err)?,
            size_bytes: row.try_get::<i64, _>("size_bytes").map_err(map_err)? as u64,
            variants,
            exif_stripped_at,
            binding,
            version: AggregateVersion(version as u64),
        })
    }

    async fn list_known_ids(&self) -> Result<Vec<PhotoId>, DomainError> {
        let rows: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT photo_id FROM projection_photo
            ORDER BY photo_id
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DomainError::conflict(e.to_string()))?;

        Ok(rows.into_iter().map(PhotoId::from_uuid).collect())
    }

    /// Reference count across the wardrobe: a photo can be linked directly to
    /// a piece **and** to an outfit containing it (shared fitting photos), so
    /// both tables count.
    async fn count_links(&self, photo_id: PhotoId) -> Result<u64, DomainError> {
        let count = self.reference_counts.count_references(photo_id).await?;
        Ok(u64::try_from(count.max(0)).unwrap_or(0))
    }
}

fn parse_variant(s: &str) -> Result<PhotoVariant, DomainError> {
    match s {
        "original" => Ok(PhotoVariant::Original),
        "thumb" => Ok(PhotoVariant::Thumb),
        "medium" => Ok(PhotoVariant::Medium),
        _ => Err(DomainError::validation(format!(
            "Unknown photo variant: {s}"
        ))),
    }
}

fn parse_status(s: &str) -> Result<VariantStatus, DomainError> {
    match s {
        "pending" => Ok(VariantStatus::Pending),
        "ready" => Ok(VariantStatus::Ready),
        "failed" => Ok(VariantStatus::Failed),
        _ => Err(DomainError::validation(format!(
            "Unknown variant status: {s}"
        ))),
    }
}

fn parse_binding(val: &str) -> Result<PhotoBinding, String> {
    // First try deserializing from JSON (new format).
    if let Ok(b) = serde_json::from_str::<PhotoBinding>(val) {
        return Ok(b);
    }
    // Fall back to legacy string format for backward compatibility.
    match val {
        // Legacy column value from before the piece/outfit split.
        "Costume" | "Piece" => Ok(PhotoBinding::Piece {
            piece_id: Uuid::default(),
        }),
        "Outfit" => Ok(PhotoBinding::Outfit {
            outfit_id: Uuid::default(),
        }),
        _ => Err(format!("Unknown binding: {val}")),
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the sqlx error is consumed to build the `DomainError` message; a reference would push `|e| map_err(&e)` onto ~190 call sites"
)]
fn map_err(e: sqlx::Error) -> DomainError {
    DomainError::conflict(e.to_string())
}

#[cfg(test)]
mod tests {
    // Test code lifts the workspace clippy panics/unwrap lints via
    // `#![cfg_attr(test, allow(...))]` in `crates/infra/src/lib.rs`.

    use super::*;
    use breakdown_core::shared::VariantStatus;

    /// Kills the `delete match arm "…" in parse_variant` mutants: each known
    /// variant string must map to its `PhotoVariant`, and an unknown string
    /// must error rather than silently falling through.
    #[test]
    fn parse_variant_maps_all_three_variants() {
        assert_eq!(
            parse_variant("original").expect("original"),
            PhotoVariant::Original
        );
        assert_eq!(parse_variant("thumb").expect("thumb"), PhotoVariant::Thumb);
        assert_eq!(
            parse_variant("medium").expect("medium"),
            PhotoVariant::Medium
        );
    }

    #[test]
    fn parse_variant_rejects_unknown_string() {
        assert!(parse_variant("originals").is_err());
        assert!(parse_variant("").is_err());
    }

    /// Kills the `delete match arm "…" in parse_status` mutants.
    #[test]
    fn parse_status_maps_all_three_statuses() {
        assert_eq!(
            parse_status("pending").expect("pending"),
            VariantStatus::Pending
        );
        assert_eq!(parse_status("ready").expect("ready"), VariantStatus::Ready);
        assert_eq!(
            parse_status("failed").expect("failed"),
            VariantStatus::Failed
        );
    }

    #[test]
    fn parse_status_rejects_unknown_string() {
        assert!(parse_status("readyy").is_err());
        assert!(parse_status("").is_err());
    }

    /// Kills the `delete match arm "…" in parse_binding` mutants: the legacy
    /// `Costume` string still resolves to a garment binding, `Outfit` to a look
    /// binding.
    #[test]
    fn parse_binding_legacy_strings() {
        let legacy = parse_binding("Costume").expect("legacy Costume string");
        assert!(matches!(legacy, PhotoBinding::Piece { .. }));
        let piece = parse_binding("Piece").expect("Piece string");
        assert!(matches!(piece, PhotoBinding::Piece { .. }));
        let outfit = parse_binding("Outfit").expect("Outfit string");
        assert!(matches!(outfit, PhotoBinding::Outfit { .. }));
    }

    #[test]
    fn parse_binding_rejects_unknown_legacy_string() {
        assert!(parse_binding("Continuity").is_err());
    }
}
