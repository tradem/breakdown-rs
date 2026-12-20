// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::sync::Arc;

use anyhow::Result;
use breakdown_core::photo::events::PhotoEvent;
use breakdown_core::photo::ports::PhotoStorage;
use breakdown_core::shared::PhotoId;
use sqlx::PgPool;

use crate::photo::sagas::retry_transient;
use crate::photo::storage::OpenDalPhotoStorage;
use crate::projectors::supervisor;

/// Saga that reacts to `PhotoDeleted` events and removes the actual bytes
/// from the S3-compatible storage (Garage). Idempotent under redelivery.
#[derive(Clone, Debug)]
pub struct PhotoBytesCleanupSaga {
    storage: OpenDalPhotoStorage,
}

impl PhotoBytesCleanupSaga {
    pub fn new(storage: OpenDalPhotoStorage) -> Self {
        Self { storage }
    }

    /// Remove all stored variants of `id` with transient retry (issue #165).
    async fn delete_photo_bytes(&self, id: PhotoId) -> Result<()> {
        retry_transient(|| async {
            self.storage.delete_all(id).await?;
            Ok(())
        })
        .await
    }
}

/// PostgreSQL projector handler for the bytes-cleanup saga.
struct PgPhotoBytesCleanupHandler {
    saga: PhotoBytesCleanupSaga,
}

#[async_trait::async_trait]
impl crate::pg_projectors::PgEventHandler for PgPhotoBytesCleanupHandler {
    fn projector_name(&self) -> &'static str {
        "pg_photo_bytes_cleanup_saga"
    }

    fn categories(&self) -> &'static [&'static str] {
        &["photo"]
    }

    async fn handle(
        &self,
        _tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        event: &breakdown_core::es::StoredEvent,
    ) -> Result<(), sqlx::Error> {
        let photo_event: PhotoEvent = serde_json::from_slice(&event.payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        if let PhotoEvent::PhotoDeleted { id, .. } = photo_event {
            self.saga
                .delete_photo_bytes(id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        }
        Ok(())
    }
}

/// Spawn the bytes-cleanup saga on the PostgreSQL event store.
pub async fn spawn_photo_bytes_cleanup_saga_postgres(
    pool: PgPool,
    storage: OpenDalPhotoStorage,
) -> Result<supervisor::Supervisor> {
    let saga = PhotoBytesCleanupSaga::new(storage);
    let handler = PgPhotoBytesCleanupHandler { saga };
    crate::pg_projectors::spawn_supervised_handler(
        pool,
        Arc::new(handler),
        "pg_photo_bytes_cleanup_saga",
    )
}
