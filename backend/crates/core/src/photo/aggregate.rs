// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: longcat-2.0 (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::es::{Aggregate, HandleCommand};
use jiff::Timestamp;

use super::commands::{
    DeletePhoto, GenerateVariant, MarkVariantFailed, NormalizeOriginal, UploadPhoto,
};
use super::error::PhotoError;
use super::events::PhotoEvent;
use crate::photo::binding::PhotoBinding;
use crate::shared::{AggregateVersion, EventMetadata, PhotoId, PhotoVariant, VariantStatus};
/// A record of a single variant's generation state (internal aggregate state).
#[derive(Debug, Clone)]
pub struct PhotoVariantRecord {
    pub kind: PhotoVariant,
    pub status: VariantStatus,
    pub size_bytes: u64,
}

/// State of the Photo aggregate.
///
/// Tracks lifecycle: upload → normalisation → variant generation → deletion.
#[derive(Debug, Clone, Default)]
pub struct PhotoAggregate {
    pub id: PhotoId,
    pub content_type: String,
    pub size_bytes: u64,
    pub variants: Vec<PhotoVariantRecord>,
    /// When the EXIF-stripped original was stored, if normalization completed.
    pub exif_stripped_at: Option<Timestamp>,
    /// When the photo was soft-deleted. `None` means active.
    pub deleted_at: Option<Timestamp>,
    /// What this photo is attached to (Costume or Continuity).
    pub binding: PhotoBinding,
    pub version: AggregateVersion,
}

impl PhotoAggregate {
    fn check_not_deleted(&self) -> Result<(), PhotoError> {
        if self.deleted_at.is_some() {
            return Err(PhotoError::AlreadyDeleted);
        }
        Ok(())
    }

    fn check_version(&self, expected: AggregateVersion) -> Result<(), PhotoError> {
        if expected != self.version {
            return Err(PhotoError::VersionMismatch {
                expected,
                actual: self.version,
            });
        }
        Ok(())
    }
}

impl Aggregate for PhotoAggregate {
    type Id = PhotoId;
    type Event = PhotoEvent;

    fn category() -> &'static str {
        "photo"
    }

    fn apply(&mut self, event: &Self::Event, _meta: &EventMetadata) {
        match event {
            PhotoEvent::PhotoUploaded {
                id,
                content_type,
                size_bytes,
                variant_statuses,
                binding,
                version,
            } => {
                self.id = *id;
                self.content_type.clone_from(content_type);
                self.size_bytes = *size_bytes;
                self.variants = variant_statuses
                    .iter()
                    .map(|&(kind, status)| PhotoVariantRecord {
                        kind,
                        status,
                        size_bytes: 0,
                    })
                    .collect();
                self.binding.clone_from(binding);
                self.version = *version;
            }
            PhotoEvent::OriginalNormalized {
                new_size, version, ..
            } => {
                // Update the original variant's size
                if let Some(original) = self
                    .variants
                    .iter_mut()
                    .find(|v| v.kind == PhotoVariant::Original)
                {
                    original.size_bytes = *new_size;
                    original.status = VariantStatus::Ready;
                }
                self.size_bytes = *new_size;
                self.exif_stripped_at = Some(Timestamp::now());
                self.version = *version;
            }
            PhotoEvent::VariantGenerated {
                variant,
                size_bytes,
                version,
                ..
            } => {
                if let Some(rec) = self.variants.iter_mut().find(|v| v.kind == *variant) {
                    rec.status = VariantStatus::Ready;
                    rec.size_bytes = *size_bytes;
                }
                self.version = *version;
            }
            PhotoEvent::VariantFailed {
                variant, version, ..
            } => {
                if let Some(rec) = self.variants.iter_mut().find(|v| v.kind == *variant) {
                    rec.status = VariantStatus::Failed;
                }
                self.version = *version;
            }
            PhotoEvent::PhotoDeleted { version, .. } => {
                self.deleted_at = Some(Timestamp::now());
                self.version = *version;
            }
        }
    }
}

impl HandleCommand<UploadPhoto> for PhotoAggregate {
    type Error = PhotoError;

    fn handle(&self, cmd: UploadPhoto, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        // If this is a new aggregate (initial state), any upload is valid.
        // If the aggregate already exists, it must be the initial replay.
        Ok(vec![PhotoEvent::PhotoUploaded {
            id: cmd.id,
            content_type: cmd.content_type,
            size_bytes: cmd.size_bytes,
            variant_statuses: vec![
                (PhotoVariant::Original, VariantStatus::Pending),
                (PhotoVariant::Thumb, VariantStatus::Pending),
                (PhotoVariant::Medium, VariantStatus::Pending),
            ],
            binding: cmd.binding,
            version: AggregateVersion::INITIAL,
        }])
    }
}

impl HandleCommand<NormalizeOriginal> for PhotoAggregate {
    type Error = PhotoError;

    fn handle(
        &self,
        cmd: NormalizeOriginal,
        _version: u64,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        self.check_not_deleted()?;
        // Idempotency for saga redelivery (issue #515): the thumbnail saga
        // may replay `PhotoUploaded` after the aggregate has already advanced,
        // so re-normalizing an already `Ready` original is a no-op rather than
        // a version conflict. The `cmd.version` field is advisory for this
        // saga-only command — the emitted event version is always derived from
        // the aggregate's own state (`self.version.next()`).
        if self
            .variants
            .iter()
            .any(|v| v.kind == PhotoVariant::Original && v.status == VariantStatus::Ready)
        {
            return Ok(vec![]);
        }
        Ok(vec![PhotoEvent::OriginalNormalized {
            id: self.id,
            new_size: cmd.new_size,
            rotated: cmd.rotated,
            version: self.version.next(),
        }])
    }
}

impl HandleCommand<GenerateVariant> for PhotoAggregate {
    type Error = PhotoError;

    fn handle(&self, cmd: GenerateVariant, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        self.check_not_deleted()?;
        // Idempotency for saga redelivery (issue #515): the thumbnail saga may
        // replay `PhotoUploaded` after the variant was already generated (the
        // aggregate has advanced past the caller's stale expected version), so
        // regenerating an already `Ready` variant is a no-op rather than an
        // error. The `cmd.version` field is advisory for this saga-only
        // command — the emitted event version is always derived from the
        // aggregate's own state (`self.version.next()`).
        if self
            .variants
            .iter()
            .any(|v| v.kind == cmd.variant && v.status == VariantStatus::Ready)
        {
            return Ok(vec![]);
        }
        Ok(vec![PhotoEvent::VariantGenerated {
            id: self.id,
            variant: cmd.variant,
            size_bytes: cmd.size_bytes,
            version: self.version.next(),
        }])
    }
}

impl HandleCommand<MarkVariantFailed> for PhotoAggregate {
    type Error = PhotoError;

    fn handle(
        &self,
        cmd: MarkVariantFailed,
        _version: u64,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        self.check_not_deleted()?;
        self.check_version(cmd.version)?;
        Ok(vec![PhotoEvent::VariantFailed {
            id: self.id,
            variant: cmd.variant,
            error: cmd.error,
            version: self.version.next(),
        }])
    }
}

impl HandleCommand<DeletePhoto> for PhotoAggregate {
    type Error = PhotoError;

    fn handle(&self, cmd: DeletePhoto, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        self.check_not_deleted()?;
        self.check_version(cmd.version)?;
        Ok(vec![PhotoEvent::PhotoDeleted {
            id: self.id,
            version: self.version.next(),
        }])
    }
}

#[cfg(test)]
mod tests {
    // Test code lifts the workspace clippy panics/unwrap lints via
    // `#![cfg_attr(test, allow(...))]` in `crates/core/src/lib.rs`.

    use super::*;

    fn sample_photo() -> PhotoAggregate {
        PhotoAggregate {
            id: PhotoId::new(),
            content_type: "image/jpeg".to_string(),
            size_bytes: 1024,
            variants: vec![
                PhotoVariantRecord {
                    kind: PhotoVariant::Original,
                    status: VariantStatus::Ready,
                    size_bytes: 1024,
                },
                PhotoVariantRecord {
                    kind: PhotoVariant::Thumb,
                    status: VariantStatus::Pending,
                    size_bytes: 0,
                },
                PhotoVariantRecord {
                    kind: PhotoVariant::Medium,
                    status: VariantStatus::Pending,
                    size_bytes: 0,
                },
            ],
            exif_stripped_at: None,
            deleted_at: None,
            binding: PhotoBinding::Piece {
                piece_id: uuid::Uuid::now_v7(),
            },
            version: AggregateVersion::INITIAL,
        }
    }

    /// Kills `replace PhotoAggregate::check_not_deleted -> Result<(), PhotoError>
    /// with Ok(())`: a soft-deleted photo must reject a `DeletePhoto` command
    /// with `AlreadyDeleted`, not silently succeed.
    #[test]
    fn delete_photo_on_deleted_aggregate_is_rejected() {
        let mut photo = sample_photo();
        photo.deleted_at = Some(Timestamp::now());

        let cmd = DeletePhoto {
            id: photo.id,
            project_id: None,
            version: AggregateVersion::INITIAL,
        };

        let err = photo
            .handle(cmd, 0)
            .expect_err("DeletePhoto on a deleted aggregate must fail with AlreadyDeleted");
        assert_eq!(err, PhotoError::AlreadyDeleted);
    }

    /// Kills `replace == with !=` in the `GenerateVariant` idempotency guard
    /// (issue #515): regenerating a variant that is *already* `Ready` must be
    /// a **no-op** (no duplicate event), not the inverse.
    #[test]
    fn generate_variant_is_idempotent_when_already_ready() {
        let photo = sample_photo();
        // Original is Ready in the sample — regenerating it must not emit.
        let cmd = GenerateVariant {
            id: photo.id,
            variant: PhotoVariant::Original,
            size_bytes: 0,
            project_id: None,
            version: AggregateVersion::INITIAL,
        };

        let events = photo
            .handle(cmd, 0)
            .expect("Regenerating a Ready variant must not fail");
        assert!(
            events.is_empty(),
            "no duplicate event for an already-Ready variant"
        );
    }

    /// Kills `replace == with !=` in the `NormalizeOriginal` idempotency guard
    /// (issue #515): re-normalizing an already-normalized (`Ready`) original
    /// must be a **no-op**, not the inverse.
    #[test]
    fn normalize_original_is_idempotent_when_already_ready() {
        let photo = sample_photo();
        // Original is Ready in the sample — re-normalizing it must not emit.
        let cmd = NormalizeOriginal {
            id: photo.id,
            new_size: 2048,
            rotated: false,
            project_id: None,
            version: AggregateVersion::INITIAL,
        };

        let events = photo
            .handle(cmd, 0)
            .expect("Re-normalizing a Ready original must not fail");
        assert!(
            events.is_empty(),
            "no duplicate event for an already-normalized original"
        );
    }

    /// Complements the above: generating a `Pending` variant succeeds and
    /// emits `VariantGenerated`, proving the guard distinguishes Ready from
    /// Pending (the `==`→`!=` mutant would invert this).
    #[test]
    fn generate_variant_succeeds_for_pending_variant() {
        let photo = sample_photo();
        let cmd = GenerateVariant {
            id: photo.id,
            variant: PhotoVariant::Thumb,
            size_bytes: 0,
            project_id: None,
            version: AggregateVersion::INITIAL,
        };

        let events = photo
            .handle(cmd, 0)
            .expect("Generating a Pending variant must succeed");
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            PhotoEvent::VariantGenerated {
                variant: PhotoVariant::Thumb,
                ..
            }
        ));
    }
}
