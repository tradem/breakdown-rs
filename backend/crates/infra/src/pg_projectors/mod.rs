// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! PostgreSQL-native projector pipeline (ADR-044, issue #1145).
//!
//! [`runner::PgProjectorRunner`] reads `event_store.es_events` in strict
//! `global_position` order for one projector, wakes on `pg_notify('es_events')`
//! with a bounded polling fallback, and turns per-event handler failures into
//! the `#404` savepoint-skip or the `#37` dead-letter path without stalling the
//! projector. The existing `kameo_es::PostgresProcessor` projectors stay in
//! place until ADR-044 Wave 4 switches the composition root.

pub mod adapters;
pub mod dead_letter;
pub mod runner;
pub mod spawn;

pub use adapters::{
    PgBridgeHandler, entity_id_from_stream, spawn_supervised_handler, to_kameo_event,
};
pub use dead_letter::{DeadLetterRecord, error_details, is_permanent_error, record_dead_letter};
pub use runner::{
    DEFAULT_BATCH_SIZE, DEFAULT_POLL_INTERVAL, ES_EVENTS_CHANNEL, PgEventHandler,
    PgProjectorRunner, ProcessOutcome, TEST_POLL_INTERVAL,
};

pub use spawn::*;
