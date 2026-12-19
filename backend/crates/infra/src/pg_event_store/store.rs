// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! `PgEventStore`: the PostgreSQL implementation of
//! [`breakdown_core::es::EventStore`] (ADR-044, issue #1144).
//!
//! Every append runs in **one** PostgreSQL transaction:
//!
//! 1. lock (or, for `ExpectedVersion::Empty`, insert) the stream row in
//!    `event_store.es_streams`,
//! 2. verify the `ExpectedVersion` precondition (Lost Update guard),
//! 3. insert all events with consecutive zero-based `stream_version` values
//!    and `Uuid::now_v7()` event ids,
//! 4. advance `event_store.es_streams.current_version`,
//! 5. `pg_notify('es_events', '{category}:{last_global_position}')`,
//! 6. commit and return [`AppendResult`].
//!
//! `UNIQUE (stream_id, stream_version)` on `event_store.es_events` remains the
//! authoritative Lost Update backstop: the row lock serializes appenders, and
//! a violation of that constraint is still translated to
//! [`DomainError::VersionConflict`].
//!
//! # Version convention
//!
//! `event_store.es_streams.current_version` stores the **zero-based** stream
//! version of the last appended event (the same value as
//! [`StoredEvent::stream_version`] and [`EventStore::stream_version`]). A
//! freshly created stream row carries `-1` until its first events are inserted
//! in the same transaction, so a committed row is always `>= 0`. The canonical
//! one-based domain version of a stream is `current_version + 1` (or `0` when
//! the stream does not exist), matching `core::es`'s `HandleCommand` contract.

use async_trait::async_trait;
use breakdown_core::error::DomainError;
use breakdown_core::es::{AppendResult, EventStore, ExpectedVersion, StoredEvent};
use breakdown_core::shared::{AggregateVersion, EventMetadata};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::db_time::PgRowTimeExt;

/// Stream row placeholder version used while a brand-new stream is still
/// empty inside its creating transaction. It never survives a commit: the
/// same transaction always inserts at least one event and advances the row.
const EMPTY_STREAM_VERSION: i64 = -1;

/// PostgreSQL auto-generated constraint name for
/// `UNIQUE (stream_id, stream_version)` on `event_store.es_events`.
const STREAM_VERSION_UNIQUE_CONSTRAINT: &str = "es_events_stream_id_stream_version_key";

/// Named CHECK constraint guarding the `BYTEA` payload against non-JSON-object
/// bytes (migration `20261217000001`).
const PAYLOAD_JSON_OBJECT_CONSTRAINT: &str = "es_events_payload_is_json_object";

/// Transaction-scoped advisory lock key that serializes `es_events` position
/// allocation and commit across all streams.
///
/// A `BIGSERIAL` value is allocated on `INSERT`, before the transaction
/// commits, so concurrent appends on different streams could otherwise become
/// visible in an order different from their `global_position` order. Holding
/// this lock from before the first event insert until the append commits makes
/// allocation and visibility order identical, which lets a projector advance
/// `last_global_position` without skipping a lower position that commits later
/// (issue #1145). The key is ASCII `ESAPPEND`; it lives in the one-bigint
/// advisory-lock space alongside the per-day lock keys.
pub const APPEND_ORDER_LOCK_KEY: i64 = 0x4553_4150_5045_4e44;

/// Parameters of one transactional stream append.
///
/// Mirrors the [`EventStore::append_to_stream`] arguments so the same append
/// core (`append_in_tx`) serves the plain trait implementation and the
/// guarded executor paths (`executor.rs`), which add a uniqueness claim or a
/// shooting-day wrap guard inside the **same** transaction.
#[derive(Debug, Clone, Copy)]
pub struct AppendRequest<'a> {
    /// Stream that receives the events (canonical form `{category}-{id}`).
    pub stream_id: &'a str,
    /// Aggregate category owning the stream (e.g. `season`).
    pub category: &'a str,
    /// Optimistic-concurrency precondition for the append.
    pub expected: ExpectedVersion,
    /// Events to append as `(event_type, payload_json_bytes)` pairs.
    pub events: &'a [(String, Vec<u8>)],
    /// Audit metadata persisted with every event.
    pub metadata: &'a EventMetadata,
}

/// PostgreSQL-backed event store.
#[derive(Clone, Debug)]
pub struct PgEventStore {
    pool: PgPool,
}

impl PgEventStore {
    /// Creates a store backed by the shared application connection pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Borrows the underlying connection pool.
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl EventStore for PgEventStore {
    async fn read_stream(&self, stream_id: &str) -> Result<Vec<StoredEvent>, DomainError> {
        let rows = sqlx::query(
            r#"
            SELECT global_position, event_id, stream_id, stream_version, category,
                   event_type, payload, metadata, recorded_at
            FROM event_store.es_events
            WHERE stream_id = $1
            ORDER BY stream_version ASC
            "#,
        )
        .bind(stream_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| sql_error("read stream", &error))?;

        rows.into_iter()
            .map(|row| stored_event_from_row(&row))
            .collect()
    }

    async fn append_to_stream(
        &self,
        stream_id: &str,
        category: &str,
        expected: ExpectedVersion,
        events: &[(String, Vec<u8>)],
        metadata: &EventMetadata,
    ) -> Result<AppendResult, DomainError> {
        let mut tx = begin(&self.pool).await?;
        let request = AppendRequest {
            stream_id,
            category,
            expected,
            events,
            metadata,
        };
        let appended = append_in_tx(&mut tx, request).await?;
        commit(tx).await?;
        Ok(appended)
    }

    async fn stream_version(&self, stream_id: &str) -> Result<Option<u64>, DomainError> {
        let current: Option<i64> = sqlx::query_scalar(
            r#"
            SELECT current_version
            FROM event_store.es_streams
            WHERE stream_id = $1
            "#,
        )
        .bind(stream_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| sql_error("read stream version", &error))?;

        current
            .map(|value| to_stream_version(value, "stream_version"))
            .transpose()
    }
}

/// Begins a transaction, mapping a pool error to the retryable
/// `ServiceUnavailable` error surface.
pub(crate) async fn begin(pool: &PgPool) -> Result<Transaction<'_, Postgres>, DomainError> {
    pool.begin()
        .await
        .map_err(|error| sql_error("begin transaction", &error))
}

/// Commits a transaction, mapping a commit error to `ServiceUnavailable`.
pub(crate) async fn commit(tx: Transaction<'_, Postgres>) -> Result<(), DomainError> {
    tx.commit()
        .await
        .map_err(|error| sql_error("commit transaction", &error))
}

/// Appends `request.events` inside the caller's transaction.
///
/// The caller owns the transaction boundary, which is what lets
/// [`crate::pg_event_store::executor`] run a uniqueness claim or a shooting-day
/// wrap guard atomically with the event insert. On any error the transaction
/// is left for the caller to roll back (the normal `Transaction` drop).
pub(crate) async fn append_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    request: AppendRequest<'_>,
) -> Result<AppendResult, DomainError> {
    if request.events.is_empty() {
        return Err(DomainError::validation(
            "event store append requires at least one event",
        ));
    }

    // Serialize position allocation through commit across streams (ADR-044
    // global causal order): `BIGSERIAL` allocates on INSERT, before commit, so
    // without this transaction lock a later append could become visible first
    // and a projector cursor could skip the still-uncommitted lower position.
    // Acquired before any stream-row lock so concurrent append paths cannot
    // deadlock with each other.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(APPEND_ORDER_LOCK_KEY)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_error("acquire event-store append order lock", &error))?;

    let previous_version =
        prepare_stream_row(tx, request.stream_id, request.category, request.expected).await?;

    let metadata_value = serde_json::to_value(request.metadata).map_err(|error| {
        DomainError::internal(format!("pg event store: serialize metadata: {error}"))
    })?;

    let base_version = previous_version + 1;
    let mut last_stream_version = previous_version;
    let mut last_global_position: i64 = 0;

    for (offset, (event_type, payload)) in request.events.iter().enumerate() {
        let offset = i64::try_from(offset).map_err(|_| {
            DomainError::validation("event store append exceeds the supported batch size")
        })?;
        let stream_version = base_version + offset;
        let event_id = Uuid::now_v7();

        let inserted = sqlx::query_scalar::<_, i64>(
            r#"
            INSERT INTO event_store.es_events
                (event_id, stream_id, stream_version, category, event_type, payload, metadata)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING global_position
            "#,
        )
        .bind(event_id)
        .bind(request.stream_id)
        .bind(stream_version)
        .bind(request.category)
        .bind(event_type.as_str())
        .bind(payload.as_slice())
        .bind(&metadata_value)
        .fetch_one(&mut **tx)
        .await;

        match inserted {
            Ok(global_position) => {
                last_stream_version = stream_version;
                last_global_position = global_position;
            }
            Err(error) => {
                return Err(map_event_insert_error(
                    &error,
                    request.expected,
                    previous_version,
                ));
            }
        }
    }

    sqlx::query(
        r#"
        UPDATE event_store.es_streams
        SET current_version = $2, updated_at = now()
        WHERE stream_id = $1
        "#,
    )
    .bind(request.stream_id)
    .bind(last_stream_version)
    .execute(&mut **tx)
    .await
    .map_err(|error| sql_error("update stream version", &error))?;

    let notification = format!("{}:{last_global_position}", request.category);
    sqlx::query("SELECT pg_notify('es_events', $1)")
        .bind(notification)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_error("notify es_events", &error))?;

    Ok(AppendResult {
        new_version: to_stream_version(last_stream_version, "new stream version")?,
        last_global_position,
    })
}

/// Locks or creates the stream row and verifies `expected`.
///
/// Returns the pre-append `current_version` (`-1` for a stream created by
/// this transaction), which is also the source of the `current` value in a
/// `VersionConflict`.
async fn prepare_stream_row(
    tx: &mut Transaction<'_, Postgres>,
    stream_id: &str,
    category: &str,
    expected: ExpectedVersion,
) -> Result<i64, DomainError> {
    match expected {
        ExpectedVersion::Empty => {
            let inserted: Option<String> = sqlx::query_scalar(
                r#"
                INSERT INTO event_store.es_streams (stream_id, category, current_version)
                VALUES ($1, $2, $3)
                ON CONFLICT (stream_id) DO NOTHING
                RETURNING stream_id
                "#,
            )
            .bind(stream_id)
            .bind(category)
            .bind(EMPTY_STREAM_VERSION)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|error| sql_error("create stream row", &error))?;

            if inserted.is_some() {
                return Ok(EMPTY_STREAM_VERSION);
            }

            let current = current_version_for_conflict(tx, stream_id).await?;
            Err(DomainError::VersionConflict {
                expected: AggregateVersion(0),
                current: domain_version(current),
            })
        }
        ExpectedVersion::Any => {
            // Ensure the row exists, then lock it for the append. `ON CONFLICT`
            // waits for a concurrent creator to commit before returning no row,
            // so the follow-up `FOR UPDATE` always sees a committed row.
            let inserted: Option<String> = sqlx::query_scalar(
                r#"
                INSERT INTO event_store.es_streams (stream_id, category, current_version)
                VALUES ($1, $2, $3)
                ON CONFLICT (stream_id) DO NOTHING
                RETURNING stream_id
                "#,
            )
            .bind(stream_id)
            .bind(category)
            .bind(EMPTY_STREAM_VERSION)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|error| sql_error("create stream row", &error))?;

            if inserted.is_some() {
                return Ok(EMPTY_STREAM_VERSION);
            }

            let (current, stored_category) =
                lock_stream_row(tx, stream_id).await?.ok_or_else(|| {
                    DomainError::internal(
                        "pg event store: stream row disappeared after ON CONFLICT miss",
                    )
                })?;
            ensure_stream_category(stream_id, category, &stored_category)?;
            Ok(current)
        }
        ExpectedVersion::Exact(stream_version) => {
            let Some((current, stored_category)) = lock_stream_row(tx, stream_id).await? else {
                return Err(DomainError::VersionConflict {
                    expected: AggregateVersion(stream_version.saturating_add(1)),
                    current: AggregateVersion(0),
                });
            };

            ensure_stream_category(stream_id, category, &stored_category)?;
            if u64::try_from(current).ok() != Some(stream_version) {
                return Err(DomainError::VersionConflict {
                    expected: AggregateVersion(stream_version.saturating_add(1)),
                    current: domain_version(current),
                });
            }
            Ok(current)
        }
    }
}

/// Rejects an append whose `category` differs from the stream row's stored
/// category, so every event and notification on a stream carries its owner.
fn ensure_stream_category(
    stream_id: &str,
    category: &str,
    stored_category: &str,
) -> Result<(), DomainError> {
    if stored_category == category {
        return Ok(());
    }
    Err(DomainError::validation(format!(
        "pg event store: stream `{stream_id}` belongs to category `{stored_category}`, not `{category}`"
    )))
}

/// Locks `stream_id`'s row (`FOR UPDATE`) and returns its `current_version`
/// and stored `category`, or `None` when the stream does not exist.
async fn lock_stream_row(
    tx: &mut Transaction<'_, Postgres>,
    stream_id: &str,
) -> Result<Option<(i64, String)>, DomainError> {
    sqlx::query_as(
        r#"
        SELECT current_version, category
        FROM event_store.es_streams
        WHERE stream_id = $1
        FOR UPDATE
        "#,
    )
    .bind(stream_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_error("lock stream row", &error))
}

/// Reads the current version for a conflict report after an `ON CONFLICT`
/// miss. The row is committed at this point (the conflicting insert waited for
/// it), so a plain `SELECT` suffices.
async fn current_version_for_conflict(
    tx: &mut Transaction<'_, Postgres>,
    stream_id: &str,
) -> Result<i64, DomainError> {
    let current: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT current_version
        FROM event_store.es_streams
        WHERE stream_id = $1
        "#,
    )
    .bind(stream_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_error("read current stream version", &error))?;

    current.ok_or_else(|| {
        DomainError::internal("pg event store: stream row disappeared after ON CONFLICT miss")
    })
}

/// Maps a failed event insert: the authoritative
/// `UNIQUE (stream_id, stream_version)` violation becomes a
/// [`DomainError::VersionConflict`], the `es_events_payload_is_json_object`
/// CHECK violation becomes a [`DomainError::Validation`], and every other
/// storage failure is a retryable `ServiceUnavailable`.
fn map_event_insert_error(
    error: &sqlx::Error,
    expected: ExpectedVersion,
    previous_version: i64,
) -> DomainError {
    if let Some(db) = error.as_database_error() {
        if db.code().as_deref() == Some("23505")
            && db.constraint() == Some(STREAM_VERSION_UNIQUE_CONSTRAINT)
        {
            return DomainError::VersionConflict {
                expected: expected_domain_version(expected),
                current: domain_version(previous_version),
            };
        }
        if db.code().as_deref() == Some("23514")
            && db.constraint() == Some(PAYLOAD_JSON_OBJECT_CONSTRAINT)
        {
            return DomainError::validation("pg event store: event payload must be a JSON object");
        }
    }
    sql_error("append event", error)
}

/// Translates the storage `current_version` into the canonical domain version.
fn domain_version(stream_version: i64) -> AggregateVersion {
    AggregateVersion(u64::try_from(stream_version.saturating_add(1)).unwrap_or(0))
}

/// Expected value for a [`DomainError::VersionConflict`] report.
fn expected_domain_version(expected: ExpectedVersion) -> AggregateVersion {
    match expected {
        ExpectedVersion::Empty => AggregateVersion(0),
        ExpectedVersion::Exact(stream_version) => {
            AggregateVersion(stream_version.saturating_add(1))
        }
        ExpectedVersion::Any => AggregateVersion(0),
    }
}

/// Converts a stored `BIGINT` version into `u64`.
fn to_stream_version(value: i64, field: &str) -> Result<u64, DomainError> {
    u64::try_from(value).map_err(|_| {
        DomainError::service_unavailable(format!("pg event store: negative {field} value {value}"))
    })
}

/// Decodes one `event_store.es_events` row into a [`StoredEvent`].
fn stored_event_from_row(row: &PgRow) -> Result<StoredEvent, DomainError> {
    let global_position: i64 = row
        .try_get("global_position")
        .map_err(|error| decode_error("global_position", &error))?;
    let event_id: Uuid = row
        .try_get("event_id")
        .map_err(|error| decode_error("event_id", &error))?;
    let stream_id: String = row
        .try_get("stream_id")
        .map_err(|error| decode_error("stream_id", &error))?;
    let stream_version_raw: i64 = row
        .try_get("stream_version")
        .map_err(|error| decode_error("stream_version", &error))?;
    let category: String = row
        .try_get("category")
        .map_err(|error| decode_error("category", &error))?;
    let event_type: String = row
        .try_get("event_type")
        .map_err(|error| decode_error("event_type", &error))?;
    let payload: Vec<u8> = row
        .try_get("payload")
        .map_err(|error| decode_error("payload", &error))?;
    let metadata_value: serde_json::Value = row
        .try_get("metadata")
        .map_err(|error| decode_error("metadata", &error))?;
    let metadata: EventMetadata = serde_json::from_value(metadata_value)
        .map_err(|error| decode_error("metadata json", &error))?;
    let recorded_at = row
        .get_ts("recorded_at")
        .map_err(|error| decode_error("recorded_at", &error))?;

    Ok(StoredEvent {
        global_position,
        event_id,
        stream_id,
        stream_version: to_stream_version(stream_version_raw, "stream_version")?,
        category,
        event_type,
        payload,
        metadata,
        recorded_at,
    })
}

/// Maps a SQL failure to the retryable `ServiceUnavailable` surface.
pub(crate) fn sql_error(context: &str, error: &sqlx::Error) -> DomainError {
    DomainError::service_unavailable(format!("pg event store: {context}: {error}"))
}

/// Maps a bad stored row (unreadable column or corrupt metadata) to an
/// internal fault — retrying cannot repair a decode failure.
fn decode_error(context: &str, error: &impl std::fmt::Display) -> DomainError {
    DomainError::internal(format!("pg event store: decode {context}: {error}"))
}
