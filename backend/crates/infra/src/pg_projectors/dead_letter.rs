// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Permanent-error classification and dead-letter persistence for the
//! PostgreSQL projector runner (ADR-044 issue #1145; issue #37).
//!
//! The `#37` contract is unchanged from the SierraDB-era
//! `kameo_es::PostgresProcessor`: a handler error that the event data itself
//! causes (SQLSTATE class `23` integrity constraint or class `22` data
//! exception, or an event deserialization failure) can never succeed on retry.
//! After the runner's retry budget is exhausted such an event is recorded in
//! `projection_dead_letter` and the projector checkpoint advances past it in
//! the **same** transaction, so the projector keeps progressing.
//!
//! The `#404` authoritative uniqueness skip is deliberately **not** classified
//! here: [`crate::projectors::invariant_skip`] owns that classification and the
//! runner checks it first, skipping the event without a dead-letter row.
//!
//! **Namespace contract:** `projection_dead_letter` is shared with the legacy
//! SierraDB-era projectors. The PostgreSQL runner uses fixed `partition_id = 0`
//! and `sequence = global_position`, so a
//! [`crate::pg_projectors::PgEventHandler`] `projector_name` must not reuse a
//! legacy SierraDB projector name while historical rows remain (or those rows
//! must be cleared first): the upsert would merge the new poison event into the
//! historical row and retain its old `stream_id`/`event_name`.

use sqlx::{Postgres, Transaction};

/// Row to upsert into `projection_dead_letter` for one poison event.
///
/// The PostgreSQL runner tracks one `global_position` cursor per projector
/// instead of SierraDB partitions, so it writes the fixed `partition_id = 0`
/// and uses `global_position` as the row's `sequence` — the row identity
/// `(projection_id, partition_id, sequence)` stays unique per poison event and
/// remains readable through [`crate::projectors::ProjectorHealthRepository`].
/// Because legacy SierraDB rows share this table, the PostgreSQL
/// `projection_id` namespace must stay distinct from legacy projector names
/// until those rows are removed (module docs).
#[derive(Debug, Clone, Copy)]
pub struct DeadLetterRecord<'a> {
    /// Projector identity written to `projection_dead_letter.projection_id`.
    pub projection_id: &'a str,
    /// Global position of the poison event (`sequence` column).
    pub global_position: i64,
    /// Stream the event belongs to.
    pub stream_id: &'a str,
    /// Event type name (`event_name` column).
    pub event_name: &'a str,
    /// Handler attempts performed before dead-lettering (`attempts` column).
    pub attempts: i32,
}

impl<'a> DeadLetterRecord<'a> {
    /// Build the dead-letter record for a decoded event.
    #[must_use]
    pub fn from_event(
        projection_id: &'a str,
        event: &'a breakdown_core::es::StoredEvent,
        attempts: i32,
    ) -> Self {
        Self {
            projection_id,
            global_position: event.global_position,
            stream_id: &event.stream_id,
            event_name: &event.event_type,
            attempts,
        }
    }
}

/// Returns `true` when `err` is permanent: the same event can never be
/// projected by retrying.
///
/// Permanent errors are:
/// - Postgres SQLSTATE class `23` (integrity constraint violation, e.g.
///   `23502` not-null, `23503` FK, `23514` check) and class `22` (data
///   exception);
/// - [`sqlx::Error::Decode`], the handler-side payload deserialization error.
///
/// Transient errors (connection failures, serialization failure `40001`,
/// deadlock `40P01`, pool timeouts, and `ColumnDecode` which indicates a
/// schema/deploy mismatch rather than a poison event) return `false` and keep
/// the propagate-and-restart behavior.
#[must_use]
pub fn is_permanent_error(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db
            .code()
            .as_deref()
            .is_some_and(|code| code.starts_with("22") || code.starts_with("23")),
        sqlx::Error::Decode(_) => true,
        _ => false,
    }
}

/// SQLSTATE and constraint name carried by `err`, for dead-letter diagnostics.
#[must_use]
pub fn error_details(err: &sqlx::Error) -> (Option<String>, Option<String>) {
    match err {
        sqlx::Error::Database(db) => (
            db.code().map(|code| code.to_string()),
            db.constraint().map(str::to_owned),
        ),
        _ => (None, None),
    }
}

/// Record a permanently unprocessable event in `projection_dead_letter`
/// inside the caller's batch transaction (issue #37).
///
/// Idempotent under replay: the `(projection_id, partition_id, sequence)` row
/// is upserted and its `attempts` counter accumulates instead of duplicating.
/// Any storage error propagates so the batch transaction rolls back rather than
/// advancing the checkpoint past an unrecorded poison event.
pub async fn record_dead_letter(
    tx: &mut Transaction<'_, Postgres>,
    record: &DeadLetterRecord<'_>,
    error: &sqlx::Error,
) -> Result<(), sqlx::Error> {
    let (sqlstate, constraint) = error_details(error);
    sqlx::query(
        r#"
        INSERT INTO projection_dead_letter
            (projection_id, partition_id, sequence, stream_id, event_name,
             sqlstate, constraint_name, error_message, attempts,
             first_seen_at, last_seen_at)
        VALUES ($1, 0, $2, $3, $4, $5, $6, $7, $8, now(), now())
        ON CONFLICT (projection_id, partition_id, sequence) DO UPDATE SET
            sqlstate = EXCLUDED.sqlstate,
            constraint_name = EXCLUDED.constraint_name,
            error_message = EXCLUDED.error_message,
            attempts = projection_dead_letter.attempts + EXCLUDED.attempts,
            last_seen_at = now()
        "#,
    )
    .bind(record.projection_id)
    .bind(record.global_position)
    .bind(record.stream_id)
    .bind(record.event_name)
    .bind(sqlstate)
    .bind(constraint)
    .bind(error.to_string())
    .bind(record.attempts)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{error_details, is_permanent_error};
    use sqlx::error::DatabaseError;
    use std::error::Error as StdError;

    #[derive(Debug)]
    struct FakeDbError {
        code: String,
        constraint: Option<String>,
    }

    impl std::fmt::Display for FakeDbError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "db error {}", self.code)
        }
    }

    impl std::error::Error for FakeDbError {}

    impl DatabaseError for FakeDbError {
        fn message(&self) -> &'static str {
            "fake database violation"
        }
        fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(std::borrow::Cow::Borrowed(&self.code))
        }
        fn constraint(&self) -> Option<&str> {
            self.constraint.as_deref()
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }
    }

    fn db_error(code: &str, constraint: Option<&str>) -> sqlx::Error {
        sqlx::Error::Database(Box::new(FakeDbError {
            code: code.to_owned(),
            constraint: constraint.map(str::to_owned),
        }))
    }

    #[test]
    fn classifies_integrity_and_data_errors_as_permanent() {
        assert!(is_permanent_error(&db_error("23502", None)));
        assert!(is_permanent_error(&db_error("23503", Some("fk"))));
        assert!(is_permanent_error(&db_error("23514", Some("chk"))));
        assert!(is_permanent_error(&db_error("22P02", None)));
        assert!(is_permanent_error(&db_error("22001", None)));
    }

    #[test]
    fn classifies_transport_and_concurrency_errors_as_transient() {
        assert!(!is_permanent_error(&db_error("40001", None)));
        assert!(!is_permanent_error(&db_error("40P01", None)));
        assert!(!is_permanent_error(&db_error("08006", None)));
        assert!(!is_permanent_error(&sqlx::Error::RowNotFound));
        assert!(!is_permanent_error(&sqlx::Error::PoolTimedOut));
        assert!(!is_permanent_error(&sqlx::Error::Io(
            std::io::Error::other("connection reset")
        )));
    }

    #[test]
    fn classifies_decode_error_as_permanent_deserialization_failure() {
        let decode = sqlx::Error::Decode(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "malformed payload",
        )));
        assert!(is_permanent_error(&decode));
    }

    #[test]
    fn keeps_sqlstate_and_constraint_details() {
        let error = db_error("23514", Some("projection_piece_check"));
        let (sqlstate, constraint) = error_details(&error);
        assert_eq!(sqlstate.as_deref(), Some("23514"));
        assert_eq!(constraint.as_deref(), Some("projection_piece_check"));

        let (sqlstate, constraint) = error_details(&sqlx::Error::RowNotFound);
        assert_eq!(sqlstate, None);
        assert_eq!(constraint, None);
    }
}
