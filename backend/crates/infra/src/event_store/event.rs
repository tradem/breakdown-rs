// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Framework-free event envelope for projection handlers and event reactors.
//!
//! ADR-044 replaced the legacy external event-store stack; projections and sagas keep
//! consuming their typed domain events through these small local traits, fed
//! from [`breakdown_core::es::StoredEvent`] rows of the PostgreSQL event store.

use std::borrow::Cow;
use std::future::Future;

use breakdown_core::es::Aggregate;
use breakdown_core::shared::EventMetadata;
use uuid::Uuid;

/// Canonical event-store stream id `{category}-{cardinal_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamId(String);

impl StreamId {
    /// Build from a full stream id.
    #[must_use]
    pub fn new(stream_id: impl Into<String>) -> Self {
        Self(stream_id.into())
    }

    /// Build from a category and an aggregate id.
    #[must_use]
    pub fn new_from_parts(category: impl std::fmt::Display, id: impl std::fmt::Display) -> Self {
        Self(format!("{category}-{id}"))
    }

    /// Category part (everything before the first `-`).
    #[must_use]
    pub fn category(&self) -> &str {
        self.0.split_once('-').map_or(&self.0, |(c, _)| c)
    }

    /// Cardinal id part (everything after the first `-`, or the whole id).
    #[must_use]
    pub fn cardinal_id(&self) -> &str {
        self.0.split_once('-').map_or(&self.0, |(_, id)| id)
    }

    /// Full stream id string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for StreamId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for StreamId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for StreamId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Causation coordinates of a projectable event.
#[derive(Debug, Clone, Default)]
pub struct Metadata<T> {
    pub causation_command: Option<Cow<'static, str>>,
    pub causation_event: Option<(Uuid, StreamId, u64)>,
    pub data: Option<T>,
}

impl<T> Metadata<T> {
    /// Whether no metadata coordinate is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.causation_command.is_none() && self.causation_event.is_none() && self.data.is_none()
    }
}

/// One event handed to a projection handler or event reactor.
#[derive(Debug, Clone)]
pub struct Event<E = serde_json::Value, M = EventMetadata> {
    pub id: Uuid,
    pub partition_key: Uuid,
    pub partition_id: u16,
    pub transaction_id: Uuid,
    pub partition_sequence: u64,
    pub stream_version: u64,
    pub stream_id: StreamId,
    pub name: String,
    pub data: E,
    pub metadata: Metadata<M>,
    pub timestamp: jiff::Timestamp,
}

/// Marker trait carrying the error type of a projection handler.
pub trait EventHandler<C>: Send {
    /// Error returned when handling an event fails.
    type Error: Send;
}

/// An event handler for one aggregate category.
pub trait EntityEventHandler<A, C>: EventHandler<C>
where
    A: Aggregate,
{
    /// Handle one decoded event for aggregate `A`.
    fn handle(
        &mut self,
        ctx: &mut C,
        id: A::Id,
        event: Event<A::Event, EventMetadata>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
