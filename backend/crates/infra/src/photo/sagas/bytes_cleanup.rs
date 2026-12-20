// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::collections::HashMap;
use std::sync::Arc;

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use anyhow::Result;
use breakdown_core::photo::aggregate::PhotoAggregate;
use breakdown_core::photo::events::PhotoEvent;
use breakdown_core::photo::ports::PhotoStorage;
use breakdown_core::shared::{EventMetadata, PhotoId};
use kameo_es::event_handler::EventHandlerStreamBuilder;
use kameo_es::event_handler::{EntityEventHandler, EventHandler};
use kameo_es::event_handler::{EventHandlerError, EventProcessor};
use kameo_es::{Entity, Event};
use redis::Client as RedisClient;
use sierradb_client::SierraAsyncClientExt;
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
}

impl EventHandler<()> for PhotoBytesCleanupSaga {
    type Error = anyhow::Error;
}

impl EntityEventHandler<KameoEntityBridge<PhotoAggregate>, ()> for PhotoBytesCleanupSaga {
    async fn handle(
        &mut self,
        _ctx: &mut (),
        _id: PhotoId,
        event: Event<KameoEventBridge<PhotoEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        if let PhotoEvent::PhotoDeleted { id, .. } = event.data.0 {
            // Retry transient ServiceUnavailable (Vault recovery, issue #165):
            // a deletion that cannot reach storage must not be dropped.
            retry_transient(|| async {
                self.storage.delete_all(id).await?;
                Ok(())
            })
            .await?;
        }
        Ok(())
    }
}

impl EventProcessor<(KameoEntityBridge<PhotoAggregate>,), PhotoBytesCleanupSaga>
    for PhotoBytesCleanupSaga
{
    type Context = ();
    type Error = anyhow::Error;

    async fn start_from(&self) -> Result<HashMap<u16, u64>, Self::Error> {
        Ok(HashMap::new())
    }

    async fn process_event(
        &mut self,
        event: Event,
    ) -> Result<(), EventHandlerError<Self::Error, <Self as EventHandler<()>>::Error>> {
        if event.stream_id.category() != KameoEntityBridge::<PhotoAggregate>::category() {
            return Ok(());
        }
        let id = event
            .entity_id::<KameoEntityBridge<PhotoAggregate>>()
            .map_err(|_| EventHandlerError::ParseID(event.stream_id.cardinal_id().to_string()))?;
        let event = event
            .as_entity::<KameoEntityBridge<PhotoAggregate>>()
            .map_err(|(event, err)| EventHandlerError::DeserializeEvent {
                entity: KameoEntityBridge::<PhotoAggregate>::category(),
                event: event.name,
                err,
            })?;
        EntityEventHandler::<KameoEntityBridge<PhotoAggregate>, ()>::handle(
            self,
            &mut (),
            id,
            event,
        )
        .await
        .map_err(EventHandlerError::Handler)
    }
}

/// Spawn the bytes-cleanup saga subscription loop (supervised, background).
///
/// Subscribes to the `photo` stream and processes `PhotoDeleted` events.
pub async fn spawn_photo_bytes_cleanup_saga(
    storage: OpenDalPhotoStorage,
    redis_client: Arc<RedisClient>,
) -> Result<supervisor::Supervisor> {
    let saga = PhotoBytesCleanupSaga::new(storage);
    let handle = supervisor::run_with_restart("photo_bytes_cleanup_saga", move || {
        let mut saga = saga.clone();
        let client = Arc::clone(&redis_client);
        async move {
            let mut manager = client.subscription_manager().await?;
            let mut stream = <(KameoEntityBridge<PhotoAggregate>,)>::event_handler_stream(
                &mut manager,
                &mut saga,
            )
            .await?;
            stream
                .run(&mut saga)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            Ok::<_, anyhow::Error>(())
        }
    })?;
    // Returned, never dropped in place: dropping a `Supervisor` aborts its loop,
    // which would stop the saga the moment it was started. The caller owns it and
    // is the only place that can stop *and join* it (issue #1066).
    Ok(handle)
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
        let kameo_event = crate::pg_projectors::to_kameo_event::<PhotoAggregate>(event)?;
        let mut saga = self.saga.clone();
        // Reuse the existing handler logic through the EntityEventHandler trait.
        let id = crate::pg_projectors::entity_id_from_stream::<PhotoAggregate>(event)?;
        <PhotoBytesCleanupSaga as kameo_es::event_handler::EntityEventHandler<
            crate::event_store::kameo_bridge::KameoEntityBridge<PhotoAggregate>,
            (),
        >>::handle(&mut saga, &mut (), id, kameo_event)
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))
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
