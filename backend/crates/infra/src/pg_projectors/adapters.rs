// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Bridges the existing SQL projection handlers onto [`PgProjectorRunner`]
//! (ADR-044 Wave 4.2, issue #1147).
//!
//! The projection SQL lives in the existing projector structs
//! (`infra::projectors::*` and `infra::photo::Projector`). Rather than
//! duplicating that SQL, [`PgBridgeHandler`] wraps one such handler and
//! adapts each `event_store.es_events` row to the `kameo_es::Event` shape the
//! handler already consumes. It reuses the handler's transaction so the
//! runner's batch/checkpoint semantics stay intact.

use std::fmt::Display;
use std::marker::PhantomData;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use breakdown_core::es::{Aggregate, DomainEvent, StoredEvent};
use breakdown_core::shared::EventMetadata;
use kameo_es::event_handler::EntityEventHandler;
use kameo_es::{Event, Metadata, StreamId};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use crate::pg_projectors::PgEventHandler;
use crate::pg_projectors::runner::PgProjectorRunner;
use crate::projectors::supervisor;

/// Rebuild the `kameo_es::Event` envelope an existing projection handler
/// expects from one PostgreSQL event-store row.
///
/// The payload is decoded from the canonical JSON wire form (ADR-044 §1).
/// A payload that cannot be decoded becomes [`sqlx::Error::Decode`] so the
/// runner classifies it as a permanent `#37` deserialization failure.
pub fn to_kameo_event<A: Aggregate>(
    stored: &StoredEvent,
) -> Result<Event<KameoEventBridge<A::Event>, EventMetadata>, sqlx::Error> {
    let data: A::Event = serde_json::from_slice(&stored.payload)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let stream_id = StreamId::new(stored.stream_id.clone());
    Ok(Event {
        id: stored.event_id,
        partition_key: Uuid::nil(),
        partition_id: 0,
        transaction_id: Uuid::nil(),
        partition_sequence: u64::try_from(stored.global_position).unwrap_or(0),
        stream_version: stored.stream_version,
        stream_id,
        name: stored.event_type.clone(),
        data: KameoEventBridge(data),
        metadata: Metadata {
            causation_command: None,
            causation_event: None,
            data: Some(stored.metadata.clone()),
        },
        timestamp: stored.recorded_at,
    })
}

/// Parse the aggregate id out of a stored stream id (`{category}-{id}`).
pub fn entity_id_from_stream<A: Aggregate>(stored: &StoredEvent) -> Result<A::Id, sqlx::Error>
where
    A::Id: FromStr,
{
    let stream_id = StreamId::new(stored.stream_id.clone());
    stream_id.cardinal_id().parse::<A::Id>().map_err(|_| {
        sqlx::Error::Decode(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "cannot parse aggregate id '{}' from stream '{}'",
                stream_id.cardinal_id(),
                stored.stream_id
            ),
        )))
    })
}

/// Adapts one existing `EntityEventHandler`-based projector onto the
/// PostgreSQL projector runner.
///
/// The inner handler is held behind an async mutex because [`PgEventHandler`]
/// takes `&self` while the legacy handler interface takes `&mut self`.
pub struct PgBridgeHandler<A, P> {
    inner: Mutex<P>,
    projector_name: &'static str,
    categories: &'static [&'static str],
    _marker: PhantomData<fn() -> A>,
}

impl<A, P> PgBridgeHandler<A, P> {
    /// Wrap `inner` under a PostgreSQL projector namespace and its consumed
    /// categories.
    #[must_use]
    pub fn new(
        projector_name: &'static str,
        categories: &'static [&'static str],
        inner: P,
    ) -> Self {
        Self {
            inner: Mutex::new(inner),
            projector_name,
            categories,
            _marker: PhantomData,
        }
    }
}

#[async_trait]
impl<A, P> PgEventHandler for PgBridgeHandler<A, P>
where
    A: Aggregate + Send + Sync + 'static,
    A::Id: FromStr + Display + Send + Sync,
    A::Event: DomainEvent + Clone,
    P: for<'a> EntityEventHandler<
            KameoEntityBridge<A>,
            Transaction<'a, Postgres>,
            Error = sqlx::Error,
        > + Send
        + 'static,
{
    fn projector_name(&self) -> &'static str {
        self.projector_name
    }

    fn categories(&self) -> &'static [&'static str] {
        self.categories
    }

    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> Result<(), sqlx::Error> {
        let kameo_event = to_kameo_event::<A>(event)?;
        let id = entity_id_from_stream::<A>(event)?;
        let mut inner = self.inner.lock().await;
        EntityEventHandler::<KameoEntityBridge<A>, Transaction<'_, Postgres>>::handle(
            &mut *inner,
            tx,
            id,
            kameo_event,
        )
        .await
    }
}

/// Spawn a supervised PostgreSQL projector runner loop.
///
/// The returned [`supervisor::Supervisor`] owns the loop; dropping it aborts
/// the loop and stopping it joins the epoch.
pub fn spawn_supervised_handler(
    pool: PgPool,
    handler: Arc<dyn PgEventHandler>,
    category: &'static str,
) -> anyhow::Result<supervisor::Supervisor> {
    let runner = PgProjectorRunner::new(pool, handler);
    supervisor::run_with_restart(category, move || {
        let runner = runner.clone();
        async move {
            let (_keep_sender, shutdown) = crate::ai::worker_loop::shutdown_signal();
            runner
                .run(shutdown)
                .await
                .map_err(|error| anyhow::anyhow!("pg projector {category} stopped: {error}"))
        }
    })
}
