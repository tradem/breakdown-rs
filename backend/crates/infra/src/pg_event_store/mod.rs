// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! PostgreSQL-native event store (ADR-044, issue #1144).
//!
//! Implements [`breakdown_core::es::EventStore`] on the `event_store` schema
//! created by migration `20261217000001_postgresql_event_store` and exposes
//! the transactional write controls that replace the SierraDB-era workarounds:
//!
//! - **Lost Update** ([`PgEventStore`]): the `es_streams` row lock plus the
//!   `ExpectedVersion` check and the `UNIQUE (stream_id, stream_version)`
//!   backstop, all inside one PostgreSQL transaction.
//! - **Duplicate / cross-aggregate uniqueness** ([`PgAggregateExecutor`]):
//!   `es_uniqueness_claims` is written in the same transaction as the event
//!   append; a duplicate maps to the registered 409 problem code and appends
//!   zero events.
//! - **Write Skew / wrap finality** ([`PgAggregateExecutor`]): the per-day
//!   advisory lock (`pg_advisory_xact_lock` on the same `lock_key` derivation
//!   as [`crate::event_store::WrapFinalityGate`]) plus an authoritative
//!   `ShootingDayWrapped` stream probe inside the append transaction.
//! - **Causal position visibility** ([`APPEND_ORDER_LOCK_KEY`]): every append
//!   holds one global transaction advisory lock until commit, so position
//!   allocation and visibility order match across streams and a projector
//!   cursor cannot advance past an uncommitted lower position (issue #1145).
//!
//! `composition.rs` still composes the SierraDB backend; switching it over is
//! ADR-044 Wave 4 (issue #1146/#1147). No HTTP/S3/Vault client is called
//! inside any of these transactions, and all time handling stays on
//! [`crate::db_time`] / `jiff::Timestamp`.

pub mod command_backend;
pub mod executor;
pub mod store;

pub use crate::event_store::lock_key;
pub use command_backend::{
    BackendExecute, BackendExecuteExt, CommandBackend, CommandError, CommandOutcome,
    PgCommandRuntime,
};
pub use executor::{PgAggregateExecutor, UniquenessClaim};
pub use store::{APPEND_ORDER_LOCK_KEY, AppendRequest, PgEventStore};

/// Canonical event-store stream id `{category}-{id}`.
///
/// Matches the legacy `kameo_es::StreamId` convention (`category-id`) so a
/// PostgreSQL stream carries the same identity as its SierraDB predecessor
/// (for example `shooting_day-<uuid>` or `reservation-<key>`).
#[must_use]
pub fn stream_id_for(category: &str, id: impl std::fmt::Display) -> String {
    format!("{category}-{id}")
}
