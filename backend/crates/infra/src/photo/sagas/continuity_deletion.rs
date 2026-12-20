// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Saga that reacts to `ContinuityPhotoUnlinked` events on the `scene_shoot`
//! stream. Checks refcount via `projection_continuity_photo` and dispatches
//! `DeletePhoto` when zero.

use std::sync::Arc;

use crate::pg_event_store::CommandBackend;
use crate::pg_event_store::command_backend::BackendExecuteExt as _;
use anyhow::Result;
use breakdown_core::es::ExpectedVersion;
use breakdown_core::photo::aggregate::PhotoAggregate;
use breakdown_core::photo::commands::DeletePhoto;
use breakdown_core::photo::ports::PhotoRepository;
use breakdown_core::scene_shoot::events::SceneShootEvent;
use breakdown_core::shared::{EventMetadata, PhotoId, Provenance};
use sqlx::PgPool;
use uuid::Uuid;

use crate::event_store::map_version_only;
use crate::photo::repository::PhotoRepositoryImpl;
use crate::projectors::supervisor;

/// Saga that dispatches `DeletePhoto` when a continuity photo's refcount
/// reaches zero, directly via `Aggregate::execute` with `Provenance::Saga`.
///
/// Tracks `ContinuityPhotoLinked` / `ContinuityPhotoUnlinked` events on the
/// `scene_shoot` stream. When a `ContinuityPhotoUnlinked` event brings the
/// in-memory refcount to zero, the saga also counts the wardrobe-side
/// references (`projection_piece_photo` + `projection_outfit_photo`) before
/// dispatching delete.
#[derive(Clone, Debug)]
pub struct ContinuityDeletionSaga {
    commands: CommandBackend,
    repo: PhotoRepositoryImpl,
}

impl ContinuityDeletionSaga {
    /// Build the saga over the PostgreSQL event store (ADR-044).
    #[must_use]
    pub fn new_postgres(pool: PgPool, repo: PhotoRepositoryImpl) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
            repo,
        }
    }
}

impl ContinuityDeletionSaga {
    /// Delete the photo when neither continuity nor wardrobe references remain.
    /// Shared by the in-memory SierraDB path and the event-store replay path
    /// used by the PostgreSQL runner.
    async fn dispatch_photo_delete(
        &self,
        photo_id: PhotoId,
        project_id: Option<breakdown_core::shared::ProjectId>,
    ) -> Result<(), anyhow::Error> {
        // Also check the wardrobe-side refcounts before deleting.
        match self.repo.count_links(photo_id).await {
            Ok(wardrobe_refs) if wardrobe_refs > 0 => {
                // Still referenced by a piece or outfit — don't delete.
                return Ok(());
            }
            Ok(_) => {
                // No remaining references — proceed with delete.
            }
            Err(_) => {
                // Photo not found in projections — skip.
                return Ok(());
            }
        }

        // Fetch the current version to dispatch delete with the correct
        // expected version. This read-model lookup is a concurrency guard
        // (ExpectedVersion::Exact for DeletePhoto), NOT audit-context
        // resolution — project_id comes from the event data. (Suppression
        // directive on the find_by_id line below.)
        let photo_view = self
            .repo
            .find_by_id(photo_id) // ast-grep-ignore: cqrs-boundary
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let stream_version =
            crate::event_store::domain_to_stream(photo_view.version).ok_or_else(|| {
                anyhow::anyhow!("photo {photo_id} has version 0 — cannot determine stream version")
            })?;
        let result = PhotoAggregate::execute(
            &self.commands,
            photo_id,
            DeletePhoto {
                id: photo_id,
                project_id,
                version: photo_view.version,
            },
        )
        .expected_version(ExpectedVersion::Exact(stream_version))
        .metadata(EventMetadata {
            actor: None,
            provenance: Provenance::Saga("ContinuityDeletionSaga".to_string()),
            project_id,
        })
        .await;
        map_version_only(result).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(())
    }
}

/// PostgreSQL projector handler for the continuity-deletion saga.
///
/// The continuity refcount is recomputed from `event_store.es_events` inside
/// the runner transaction (up to the current event), so batch rollbacks and
/// checkpoint resumes cannot desynchronize it.
struct PgContinuityDeletionHandler {
    saga: ContinuityDeletionSaga,
}

fn decode_continuity_link_delta(
    category: &str,
    _event_type: &str,
    payload: &[u8],
) -> Result<Option<(Uuid, i64)>, sqlx::Error> {
    if category != "scene_shoot" {
        return Ok(None);
    }
    match serde_json::from_slice::<SceneShootEvent>(payload)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
    {
        SceneShootEvent::ContinuityPhotoLinked { photo_id, .. } => Ok(Some((photo_id.0, 1))),
        SceneShootEvent::ContinuityPhotoUnlinked { photo_id, .. } => Ok(Some((photo_id.0, -1))),
        _ => Ok(None),
    }
}

#[async_trait::async_trait]
impl crate::pg_projectors::PgEventHandler for PgContinuityDeletionHandler {
    fn projector_name(&self) -> &'static str {
        "pg_continuity_deletion_saga"
    }

    fn categories(&self) -> &'static [&'static str] {
        &["scene_shoot"]
    }

    async fn handle(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        event: &breakdown_core::es::StoredEvent,
    ) -> Result<(), sqlx::Error> {
        let photo_id = match serde_json::from_slice::<SceneShootEvent>(&event.payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
        {
            SceneShootEvent::ContinuityPhotoLinked { .. } => return Ok(()),
            SceneShootEvent::ContinuityPhotoUnlinked { photo_id, .. } => photo_id,
            _ => return Ok(()),
        };

        let refcount = super::replay_photo_refcount(
            tx,
            &["scene_shoot"],
            &["ContinuityPhotoLinked", "ContinuityPhotoUnlinked"],
            event.global_position,
            photo_id.0,
            decode_continuity_link_delta,
        )
        .await?;

        if refcount == 0 {
            self.saga
                .dispatch_photo_delete(photo_id, event.metadata.project_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        }
        Ok(())
    }
}

/// Spawn the continuity-deletion saga on the PostgreSQL event store.
///
/// `runner_pool` serves the runner's batch transaction; `app_pool` serves the
/// saga's repository reads and command dispatch.
pub async fn spawn_continuity_deletion_saga_postgres(
    runner_pool: PgPool,
    app_pool: PgPool,
    repo: PhotoRepositoryImpl,
) -> Result<supervisor::Supervisor> {
    let saga = ContinuityDeletionSaga::new_postgres(app_pool, repo);
    let handler = PgContinuityDeletionHandler { saga };
    crate::pg_projectors::spawn_supervised_handler(
        runner_pool,
        Arc::new(handler),
        "pg_continuity_deletion_saga",
    )
}
