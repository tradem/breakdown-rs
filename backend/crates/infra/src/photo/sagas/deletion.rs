// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::sync::Arc;

use crate::pg_event_store::CommandBackend;
use crate::pg_event_store::command_backend::BackendExecuteExt as _;
use anyhow::Result;
use breakdown_core::es::ExpectedVersion;
use breakdown_core::outfit::events::OutfitEvent;
use breakdown_core::photo::aggregate::PhotoAggregate;
use breakdown_core::photo::commands::DeletePhoto;
use breakdown_core::photo::ports::PhotoRepository;
use breakdown_core::piece::events::PieceEvent;
use breakdown_core::shared::{EventMetadata, PhotoId, Provenance};
use sqlx::PgPool;
use uuid::Uuid;

use crate::event_store::map_version_only;
use crate::photo::repository::PhotoRepositoryImpl;
use crate::projectors::supervisor;

/// Saga that reacts to `PhotoUnlinked` events on the `piece` and `outfit`
/// streams. When the combined refcount reaches zero, dispatches `DeletePhoto`
/// on the `Photo` aggregate directly via `Aggregate::execute` with
/// `Provenance::Saga`.
///
/// Refcounts are tracked **in-memory** (`refcounts` map), NOT by querying the
/// projection. This avoids a race with the piece/outfit projectors, which write
/// `projection_piece_photo` / `projection_outfit_photo` asynchronously. Since
/// `start_from()` returns an empty checkpoint, the saga replays all past events
/// on every start and builds accurate state from scratch.
///
/// A photo can be linked both directly to a piece and to an outfit containing
/// it (shared fitting photos), so the count spans **both** streams: only a
/// combined count of zero deletes the photo.
#[derive(Clone, Debug)]
pub struct PhotoDeletionSaga {
    commands: CommandBackend,
    repo: PhotoRepositoryImpl,
}

impl PhotoDeletionSaga {
    /// Build the saga over the PostgreSQL event store (ADR-044).
    #[must_use]
    pub fn new_postgres(pool: PgPool, repo: PhotoRepositoryImpl) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
            repo,
        }
    }

    /// Dispatch `DeletePhoto` once the saga has established that no reference
    /// remains. Shared by the in-memory SierraDB path and the event-store
    /// replay path used by the PostgreSQL runner.
    async fn dispatch_photo_delete(
        &self,
        photo_id: Uuid,
        project_id: Option<breakdown_core::shared::ProjectId>,
    ) -> Result<(), anyhow::Error> {
        // Fetch the current version to dispatch delete with the correct
        // expected version. This read-model lookup is a concurrency guard
        // (ExpectedVersion::Exact for DeletePhoto), NOT audit-context
        // resolution — `project_id` comes from the event data.
        let photo_id = PhotoId::from_uuid(photo_id);
        // Concurrency guard only (see the paragraph above): no audit context is
        // derived from this read.
        let Some(photo_view) = self
            .repo
            .find_by_id(photo_id) // ast-grep-ignore: cqrs-boundary
            .await
            .ok()
        else {
            // Photo not found in projections — already deleted or not there.
            return Ok(());
        };
        let version = photo_view.version;
        // CQRS boundary: audit context comes from the event data (populated by
        // the link/unlink command at the API edge), never from a read-model
        // projection. Missing metadata yields None — same tolerant best-effort
        // path.
        let stream_version = crate::event_store::domain_to_stream(version).ok_or_else(|| {
            anyhow::anyhow!("photo {photo_id} has version 0 — cannot determine stream version")
        })?;
        let result = PhotoAggregate::execute(
            &self.commands,
            photo_id,
            DeletePhoto {
                id: photo_id,
                project_id,
                version,
            },
        )
        .expected_version(ExpectedVersion::Exact(stream_version))
        .metadata(EventMetadata {
            actor: None,
            provenance: Provenance::Saga("PhotoDeletionSaga".to_string()),
            project_id,
        })
        .await;
        map_version_only(result).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(())
    }
}

/// PostgreSQL projector handler for the photo deletion saga.
///
/// Refcounts are recomputed from `event_store.es_events` inside the runner's
/// transaction on every unlink instead of being stored in memory: a rolled
/// back batch therefore cannot leave a mutated map behind, and resuming from a
/// persistent checkpoint rebuilds the exact reference count from history.
struct PgPhotoDeletionHandler {
    saga: PhotoDeletionSaga,
}

fn decode_photo_link_delta(
    category: &str,
    event_type: &str,
    payload: &[u8],
) -> Result<Option<(Uuid, i64)>, sqlx::Error> {
    let (photo_id, delta) = match category {
        "piece" => match serde_json::from_slice::<PieceEvent>(payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
        {
            PieceEvent::PiecePhotoLinked { photo_id, .. } => (photo_id, 1),
            PieceEvent::PiecePhotoUnlinked { photo_id, .. } => (photo_id, -1),
            _ => return Ok(None),
        },
        "outfit" => match serde_json::from_slice::<OutfitEvent>(payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
        {
            OutfitEvent::OutfitPhotoLinked { photo_id, .. } => (photo_id, 1),
            OutfitEvent::OutfitPhotoUnlinked { photo_id, .. } => (photo_id, -1),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let _ = event_type;
    Ok(Some((photo_id, delta)))
}

#[async_trait::async_trait]
impl crate::pg_projectors::PgEventHandler for PgPhotoDeletionHandler {
    fn projector_name(&self) -> &'static str {
        "pg_photo_deletion_saga"
    }

    fn categories(&self) -> &'static [&'static str] {
        &["piece", "outfit"]
    }

    async fn handle(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        event: &breakdown_core::es::StoredEvent,
    ) -> Result<(), sqlx::Error> {
        let photo_id = match event.category.as_str() {
            "piece" => match serde_json::from_slice::<PieceEvent>(&event.payload)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
            {
                PieceEvent::PiecePhotoLinked { .. } => return Ok(()),
                PieceEvent::PiecePhotoUnlinked { photo_id, .. } => photo_id,
                _ => return Ok(()),
            },
            "outfit" => match serde_json::from_slice::<OutfitEvent>(&event.payload)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
            {
                OutfitEvent::OutfitPhotoLinked { .. } => return Ok(()),
                OutfitEvent::OutfitPhotoUnlinked { photo_id, .. } => photo_id,
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };

        let refcount = super::replay_photo_refcount(
            tx,
            &["piece", "outfit"],
            &[
                "PiecePhotoLinked",
                "PiecePhotoUnlinked",
                "OutfitPhotoLinked",
                "OutfitPhotoUnlinked",
            ],
            event.global_position,
            photo_id,
            decode_photo_link_delta,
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

/// Spawn the photo deletion saga on the PostgreSQL event store.
///
/// `runner_pool` is reserved for the projector runner's batch transaction;
/// `app_pool` serves the saga's nested repository reads and command dispatch,
/// so a one-connection application pool cannot deadlock against the runner.
pub async fn spawn_photo_deletion_saga_postgres(
    runner_pool: PgPool,
    app_pool: PgPool,
    repo: PhotoRepositoryImpl,
) -> Result<supervisor::Supervisor> {
    let saga = PhotoDeletionSaga::new_postgres(app_pool, repo);
    let handler = PgPhotoDeletionHandler { saga };
    crate::pg_projectors::spawn_supervised_handler(
        runner_pool,
        Arc::new(handler),
        "pg_photo_deletion_saga",
    )
}
