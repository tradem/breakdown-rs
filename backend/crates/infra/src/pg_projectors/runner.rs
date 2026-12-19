// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Supervised PostgreSQL projector runner (ADR-044, issue #1145).
//!
//! One [`PgProjectorRunner`] drives one [`PgEventHandler`] over
//! `event_store.es_events`:
//!
//! 1. `process_once` opens a transaction, creates/locks the projector's
//!    `event_store.es_checkpoints` row (`FOR UPDATE`, so two runners of the
//!    same projector cannot interleave), fetches up to `batch_size` events of
//!    the handler's categories with `global_position > checkpoint` in strict
//!    `global_position` order, and runs the handler on each event inside a
//!    `SAVEPOINT sp_event`.
//! 2. A `#404` authoritative uniqueness violation (23505 on one of the four
//!    projection constraints in [`crate::projectors::invariant_skip`]) rolls
//!    back the savepoint, logs `warn!` and skips the event without a
//!    dead-letter row.
//! 3. Any other permanent `#37` error (SQLSTATE `22*`/`23*` or a decode
//!    failure, see [`super::dead_letter`]) is retried up to
//!    [`MAX_EVENT_ATTEMPTS`] times, then the savepoint rolls back, the event is
//!    inserted into `projection_dead_letter` and logged at `error!` with the
//!    `#37` marker — the batch keeps going and the checkpoint advances past
//!    it. A transient error rolls the whole batch back and propagates to the
//!    caller/supervisor.
//! 4. After the batch the checkpoint is advanced and committed atomically
//!    with the successful handler writes and any dead-letter rows.
//!
//! `run` wraps `process_once` in a wake-up loop: a [`sqlx::postgres::PgListener`]
//! on channel [`ES_EVENTS_CHANNEL`] (`es_events`, notified by the event
//! store's append transaction) wakes the runner as soon as a new event
//! commits, and a bounded polling interval (`2 s` production default,
//! [`TEST_POLL_INTERVAL`] for tests) covers missed notifications and listener
//! outages. A pool with only one connection disables the listener (it would
//! retain the batch's only connection) and uses the polling fallback. A
//! [`ShutdownSignal`] drains the batches pending when shutdown was observed
//! before `run` returns `Ok(())`; events appended afterwards are left for the
//! next wake-up.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use breakdown_core::es::StoredEvent;
use breakdown_core::shared::EventMetadata;
use sqlx::postgres::{PgListener, PgRow};
use sqlx::{PgPool, Postgres, Row, Transaction};
use tracing::{debug, error, warn};

use crate::ai::worker_loop::{ShutdownSignal, stop_requested};
use crate::db_time::PgRowTimeExt;
use crate::pg_projectors::dead_letter::{self, DeadLetterRecord};
use crate::projectors::invariant_skip;

/// PostgreSQL notify channel emitted by the event store after each append.
pub const ES_EVENTS_CHANNEL: &str = "es_events";

/// Maximum events fetched by one [`PgProjectorRunner::process_once`] batch.
pub const DEFAULT_BATCH_SIZE: i64 = 500;

/// Production polling fallback interval when no notification arrives.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Fast polling interval for integration tests (never use in production).
pub const TEST_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How many times the runner invokes the handler on one event before
/// dead-lettering a permanent error. Transient errors roll back the batch on
/// the first failure without consuming this retry budget.
pub const MAX_EVENT_ATTEMPTS: usize = 5;

/// One projector event handler consuming PostgreSQL event-store rows.
///
/// The handler runs inside the runner's batch transaction and must be
/// idempotent under replay (for example `ON CONFLICT DO NOTHING` or version
/// guards): an aborted batch or a checkpoint reset re-delivers already
/// projected events. Return `Err(sqlx::Error::Decode(..))` for a payload
/// deserialization failure so it is classified as permanent (`#37`); `Err`
/// carrying SQLSTATE class `22`/`23` is permanent too. Every other `Err` is
/// transient: it rolls the batch back and propagates immediately.
#[async_trait]
pub trait PgEventHandler: Send + Sync {
    /// Stable projector identity written to `event_store.es_checkpoints`
    /// (`projector_name`) and `projection_dead_letter` (`projection_id`).
    ///
    /// Must be a PostgreSQL-specific namespace distinct from every legacy
    /// SierraDB projector name: `projection_dead_letter` is shared between
    /// both backends and the runner uses fixed `partition_id = 0` with
    /// `sequence = global_position`, so reusing a legacy name with retained
    /// rows would upsert into a historical row and keep its old
    /// `stream_id`/`event_name`.
    fn projector_name(&self) -> &'static str;

    /// Aggregate categories this projector consumes (`event_store.es_events.category`).
    fn categories(&self) -> &'static [&'static str];

    /// Project one event inside the runner's transaction.
    async fn handle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
    ) -> Result<(), sqlx::Error>;
}

/// Outcome of one [`PgProjectorRunner::process_once`] batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessOutcome {
    /// Events fetched from `event_store.es_events` in this batch.
    pub fetched: usize,
    /// Events whose handler returned `Ok(())`.
    pub processed: usize,
    /// Events skipped by the `#404` authoritative-uniqueness path.
    pub skipped: usize,
    /// Events recorded in `projection_dead_letter` via the `#37` path.
    pub dead_lettered: usize,
    /// `last_global_position` after the batch (`checkpoint` when empty).
    pub last_global_position: i64,
}

/// Deferred `#37` dead-letter log fields; emitted only after the batch commits
/// so an operator never sees a dead-letter error whose row was rolled back by a
/// later transient failure in the same batch.
#[derive(Debug)]
struct DeadLetterDiagnostic {
    kind: &'static str,
    global_position: i64,
    stream_id: String,
    event_name: String,
    attempts: usize,
    sqlstate: Option<String>,
    constraint_name: Option<String>,
    error: String,
}

/// Supervised PostgreSQL projector runner.
///
/// Holds the shared connection pool plus the handler as a Poor Man's DI trait
/// object (`Arc<dyn PgEventHandler>`) wired at the composition root, matching
/// the [`super::super::event_store`] adapters' pool ownership.
#[derive(Clone)]
pub struct PgProjectorRunner {
    pool: PgPool,
    handler: Arc<dyn PgEventHandler>,
    batch_size: i64,
    poll_interval: Duration,
}

impl PgProjectorRunner {
    /// Create a runner with production defaults ([`DEFAULT_BATCH_SIZE`],
    /// [`DEFAULT_POLL_INTERVAL`]).
    #[must_use]
    pub fn new(pool: PgPool, handler: Arc<dyn PgEventHandler>) -> Self {
        Self {
            pool,
            handler,
            batch_size: DEFAULT_BATCH_SIZE,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    /// Override the maximum number of events fetched per batch.
    ///
    /// Returns an error when `batch_size < 1`; a zero limit would make every
    /// batch fetch zero rows and leave the backlog unprocessed forever.
    pub fn with_batch_size(mut self, batch_size: i64) -> Result<Self, sqlx::Error> {
        if batch_size < 1 {
            return Err(sqlx::Error::Protocol(format!(
                "pg projector runner batch_size must be >= 1, got {batch_size}"
            )));
        }
        self.batch_size = batch_size;
        Ok(self)
    }

    /// Override the fallback polling interval (tests use [`TEST_POLL_INTERVAL`]).
    #[must_use]
    pub fn with_poll_interval(mut self, poll_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self
    }

    /// Process at most one batch of events for this projector.
    ///
    /// Events are fetched in strict `global_position` order above the stored
    /// checkpoint. Handler successes, `#404` skips and `#37` dead-letters are
    /// committed together with the checkpoint advance in one transaction. A
    /// transient handler failure rolls the batch transaction back and returns
    /// the error so a supervisor can retry after backoff.
    pub async fn process_once(&self) -> Result<ProcessOutcome, sqlx::Error> {
        self.process_batch(None).await
    }

    /// Process at most one batch, optionally bounded at `upper_bound`
    /// (`global_position <= upper_bound`) so a shutdown drain cannot chase
    /// events appended after shutdown was observed.
    async fn process_batch(&self, upper_bound: Option<i64>) -> Result<ProcessOutcome, sqlx::Error> {
        let projector = self.handler.projector_name();
        let mut tx = self.pool.begin().await?;

        sqlx::query(
            r#"
            INSERT INTO event_store.es_checkpoints (projector_name, last_global_position)
            VALUES ($1, 0)
            ON CONFLICT (projector_name) DO NOTHING
            "#,
        )
        .bind(projector)
        .execute(&mut *tx)
        .await?;

        let checkpoint: i64 = sqlx::query_scalar(
            r#"
            SELECT last_global_position
            FROM event_store.es_checkpoints
            WHERE projector_name = $1
            FOR UPDATE
            "#,
        )
        .bind(projector)
        .fetch_one(&mut *tx)
        .await?;

        let categories: Vec<String> = self
            .handler
            .categories()
            .iter()
            .map(|category| (*category).to_owned())
            .collect();
        let rows = sqlx::query(
            r#"
            SELECT global_position, event_id, stream_id, stream_version, category,
                   event_type, payload, metadata, recorded_at
            FROM event_store.es_events
            WHERE category = ANY($1) AND global_position > $2
              AND ($4::bigint IS NULL OR global_position <= $4)
            ORDER BY global_position ASC
            LIMIT $3
            "#,
        )
        .bind(&categories)
        .bind(checkpoint)
        .bind(self.batch_size)
        .bind(upper_bound)
        .fetch_all(&mut *tx)
        .await?;

        let mut outcome = ProcessOutcome {
            fetched: rows.len(),
            last_global_position: checkpoint,
            ..ProcessOutcome::default()
        };
        let mut advanced_to = checkpoint;
        let mut pending_dead_letters: Vec<DeadLetterDiagnostic> = Vec::new();

        for row in rows {
            let global_position: i64 = row.try_get("global_position")?;
            match stored_event_from_row(&row) {
                Ok(event) => {
                    sqlx::query("SAVEPOINT sp_event").execute(&mut *tx).await?;
                    if let Err(error) = self
                        .apply_event_with_savepoint(
                            &mut tx,
                            &event,
                            &mut outcome,
                            &mut pending_dead_letters,
                        )
                        .await
                    {
                        // Transient handler failure (or a savepoint/dead-letter
                        // storage failure): roll the whole batch back so no
                        // partial projection or checkpoint survives, then hand
                        // the error to the supervisor.
                        if let Err(rollback_error) = tx.rollback().await {
                            warn!(
                                projector,
                                error = %rollback_error,
                                "failed to roll back projector batch after handler error"
                            );
                        }
                        return Err(error);
                    }
                }
                Err(decode_error) => {
                    // A row whose payload/metadata cannot be decoded is a
                    // permanent deserialization failure (#37): dead-letter it
                    // and advance the checkpoint past it instead of looping.
                    let stream_id = row
                        .try_get::<String, _>("stream_id")
                        .unwrap_or_else(|_| "<undecodable>".to_owned());
                    let event_name = row
                        .try_get::<String, _>("event_type")
                        .unwrap_or_else(|_| "<undecodable>".to_owned());
                    let record = DeadLetterRecord {
                        projection_id: projector,
                        global_position,
                        stream_id: &stream_id,
                        event_name: &event_name,
                        attempts: 1,
                    };
                    dead_letter::record_dead_letter(&mut tx, &record, &decode_error).await?;
                    let (sqlstate, constraint_name) = dead_letter::error_details(&decode_error);
                    pending_dead_letters.push(DeadLetterDiagnostic {
                        kind: "undecodable event",
                        global_position,
                        stream_id,
                        event_name,
                        attempts: 1,
                        sqlstate,
                        constraint_name,
                        error: decode_error.to_string(),
                    });
                    outcome.dead_lettered += 1;
                }
            }
            advanced_to = global_position;
        }

        if advanced_to > checkpoint {
            sqlx::query(
                r#"
                UPDATE event_store.es_checkpoints
                SET last_global_position = $2, updated_at = now()
                WHERE projector_name = $1
                "#,
            )
            .bind(projector)
            .bind(advanced_to)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        for diagnostic in &pending_dead_letters {
            error!(
                projector,
                global_position = diagnostic.global_position,
                stream_id = %diagnostic.stream_id,
                event_name = %diagnostic.event_name,
                attempts = diagnostic.attempts,
                sqlstate = diagnostic.sqlstate.as_deref().unwrap_or("-"),
                constraint = diagnostic.constraint_name.as_deref().unwrap_or("-"),
                error = %diagnostic.error,
                kind = diagnostic.kind,
                "projector #37 dead-lettered event"
            );
        }
        outcome.last_global_position = advanced_to;
        Ok(outcome)
    }

    /// Run one event through the handler inside `tx` behind the current
    /// `SAVEPOINT sp_event` (created by the caller), update `outcome`, and
    /// collect any `#37` dead-letter diagnostics for post-commit logging.
    async fn apply_event_with_savepoint(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &StoredEvent,
        outcome: &mut ProcessOutcome,
        pending_dead_letters: &mut Vec<DeadLetterDiagnostic>,
    ) -> Result<(), sqlx::Error> {
        let projector = self.handler.projector_name();
        let mut attempts = 0usize;

        loop {
            attempts += 1;
            match self.handler.handle(tx, event).await {
                Ok(()) => {
                    sqlx::query("RELEASE SAVEPOINT sp_event")
                        .execute(&mut **tx)
                        .await?;
                    outcome.processed += 1;
                    return Ok(());
                }
                Err(error) => {
                    let authoritative =
                        invariant_skip::is_authoritative_invariant_violation(&error);
                    if !authoritative && !dead_letter::is_permanent_error(&error) {
                        // Transient failure (connection, 40001, 40P01, pool
                        // timeout): classify before touching the savepoint so a
                        // dead connection returns the original handler error,
                        // not a savepoint-cleanup error. The caller rolls the
                        // whole batch back and returns it to the supervisor.
                        debug!(
                            projector,
                            global_position = event.global_position,
                            attempt = attempts,
                            error = %error,
                            "transient event handler failure; rolling back projector batch"
                        );
                        return Err(error);
                    }

                    // The transaction is still needed (retry, skip or
                    // dead-letter), so undo any handler statement state first.
                    sqlx::query("ROLLBACK TO SAVEPOINT sp_event")
                        .execute(&mut **tx)
                        .await?;

                    if authoritative {
                        sqlx::query("RELEASE SAVEPOINT sp_event")
                            .execute(&mut **tx)
                            .await?;
                        warn!(
                            projector,
                            global_position = event.global_position,
                            stream_id = %event.stream_id,
                            event_type = %event.event_type,
                            error = %error,
                            "skipped #404 invariant-violating event"
                        );
                        outcome.skipped += 1;
                        return Ok(());
                    }

                    if attempts < MAX_EVENT_ATTEMPTS {
                        debug!(
                            projector,
                            global_position = event.global_position,
                            attempt = attempts,
                            error = %error,
                            "permanent event handler failure; retrying"
                        );
                        continue;
                    }

                    sqlx::query("RELEASE SAVEPOINT sp_event")
                        .execute(&mut **tx)
                        .await?;
                    let attempts_i32 = i32::try_from(attempts).unwrap_or(i32::MAX);
                    let record = DeadLetterRecord::from_event(projector, event, attempts_i32);
                    dead_letter::record_dead_letter(tx, &record, &error).await?;
                    let (sqlstate, constraint_name) = dead_letter::error_details(&error);
                    pending_dead_letters.push(DeadLetterDiagnostic {
                        kind: "permanently failing event",
                        global_position: event.global_position,
                        stream_id: event.stream_id.clone(),
                        event_name: event.event_type.clone(),
                        attempts,
                        sqlstate,
                        constraint_name,
                        error: error.to_string(),
                    });
                    outcome.dead_lettered += 1;
                    return Ok(());
                }
            }
        }
    }

    /// Run the projector until `shutdown` is requested.
    ///
    /// Connects a [`PgListener`] to [`ES_EVENTS_CHANNEL`] before draining so a
    /// notification for a commit during the initial catch-up is not missed. A
    /// pool limited to one connection disables the listener (it would retain
    /// the batch's only connection) and relies on the polling fallback. Each
    /// iteration drains every pending batch, then waits for a notification, the
    /// fallback poll timer, or shutdown. When shutdown is requested (including a
    /// pre-set signal), the batches pending at that point are drained before
    /// returning `Ok(())`; events appended later are left for the next wake-up.
    pub async fn run(&self, mut shutdown: ShutdownSignal) -> Result<(), sqlx::Error> {
        let projector = self.handler.projector_name();
        let mut listener: Option<PgListener> = None;
        let listener_supported = self.pool.options().get_max_connections() > 1;
        if !listener_supported {
            debug!(
                projector,
                "connection pool allows only one connection; projector listener disabled, using polling fallback"
            );
        }

        loop {
            if listener.is_none() && listener_supported && !stop_requested(&shutdown) {
                listener = self.connect_listener(projector).await;
            }

            if self.drain_pending(&shutdown).await? {
                return Ok(());
            }

            let wake = match listener.as_mut() {
                Some(listener) => {
                    tokio::select! {
                        biased;
                        _ = shutdown.changed() => Wake::Shutdown,
                        notification = listener.recv() => match notification {
                            Ok(_) => Wake::Notification,
                            Err(error) => {
                                warn!(
                                    projector,
                                    error = %error,
                                    "PostgreSQL projector listener dropped; reconnecting"
                                );
                                Wake::ListenerLost
                            }
                        },
                        () = tokio::time::sleep(self.poll_interval) => Wake::Poll,
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        _ = shutdown.changed() => Wake::Shutdown,
                        () = tokio::time::sleep(self.poll_interval) => Wake::Poll,
                    }
                }
            };

            if matches!(wake, Wake::ListenerLost) {
                listener = None;
            }
        }
    }

    /// Drain currently available batches, stopping when one yields no rows.
    ///
    /// Normal operation drains continuously until the queue is empty. Once
    /// `shutdown` is observed, the drain captures the current maximum committed
    /// `global_position` and only processes events up to that watermark, so a
    /// continuous producer cannot keep `run` from returning. Returns `true` when
    /// shutdown was observed and the bounded drain completed.
    async fn drain_pending(&self, shutdown: &ShutdownSignal) -> Result<bool, sqlx::Error> {
        let mut drain_bound: Option<i64> = None;
        loop {
            if stop_requested(shutdown) && drain_bound.is_none() {
                drain_bound = Some(self.current_max_global_position().await?);
            }
            let outcome = self.process_batch(drain_bound).await?;
            if outcome.fetched == 0 {
                if drain_bound.is_none() && stop_requested(shutdown) {
                    // Shutdown was requested while this unbounded batch was in
                    // flight (after its query snapshot): continue once to
                    // capture the watermark and drain the events pending at
                    // shutdown instead of returning with them unprocessed.
                    continue;
                }
                return Ok(drain_bound.is_some());
            }
        }
    }

    /// Highest committed `global_position` visible right now (`0` when empty),
    /// used as the bound for a shutdown drain.
    async fn current_max_global_position(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r#"
            SELECT COALESCE(MAX(global_position), 0)
            FROM event_store.es_events
            "#,
        )
        .fetch_one(&self.pool)
        .await
    }

    /// Connect and subscribe a `PgListener`; on failure return `None` so the
    /// runner continues on the polling fallback (notifications only make
    /// catch-up faster, the poll loop keeps correctness).
    ///
    /// The listener gets its own one-connection pool built from the shared
    /// pool's connect options: it retains its connection for the listener's
    /// lifetime, so borrowing it from the shared batch pool would let two
    /// runners exhaust a two-connection pool just by listening and then block
    /// every batch transaction.
    async fn connect_listener(&self, projector: &'static str) -> Option<PgListener> {
        let listener_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .max_lifetime(None)
            .idle_timeout(None)
            .acquire_timeout(self.pool.options().get_acquire_timeout())
            .connect_lazy_with((*self.pool.connect_options()).clone());
        match PgListener::connect_with(&listener_pool).await {
            Ok(mut listener) => match listener.listen(ES_EVENTS_CHANNEL).await {
                Ok(()) => {
                    debug!(
                        projector,
                        channel = ES_EVENTS_CHANNEL,
                        "projector listener connected"
                    );
                    Some(listener)
                }
                Err(error) => {
                    warn!(
                        projector,
                        channel = ES_EVENTS_CHANNEL,
                        error = %error,
                        "failed to listen on the projector notify channel; using polling fallback"
                    );
                    None
                }
            },
            Err(error) => {
                warn!(
                    projector,
                    channel = ES_EVENTS_CHANNEL,
                    error = %error,
                    "failed to connect the projector notify listener; using polling fallback"
                );
                None
            }
        }
    }
}

/// What woke the runner's wait arm.
enum Wake {
    Notification,
    Poll,
    Shutdown,
    ListenerLost,
}

/// Decode one `event_store.es_events` row into a [`StoredEvent`].
///
/// Mirrors `pg_event_store::store::stored_event_from_row`, mapping both a bad
/// column and a metadata JSON deserialization failure to [`sqlx::Error::Decode`]
/// so the runner can dead-letter the row as a permanent `#37` error.
fn stored_event_from_row(row: &PgRow) -> Result<StoredEvent, sqlx::Error> {
    let global_position: i64 = row.try_get("global_position")?;
    let event_id: uuid::Uuid = row.try_get("event_id")?;
    let stream_id: String = row.try_get("stream_id")?;
    let stream_version_raw: i64 = row.try_get("stream_version")?;
    let category: String = row.try_get("category")?;
    let event_type: String = row.try_get("event_type")?;
    let payload: Vec<u8> = row.try_get("payload")?;
    let metadata_value: serde_json::Value = row.try_get("metadata")?;
    let metadata: EventMetadata = serde_json::from_value(metadata_value)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let recorded_at = row.get_ts("recorded_at")?;
    let stream_version = u64::try_from(stream_version_raw).map_err(|_| {
        sqlx::Error::Decode(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("negative stream_version {stream_version_raw}"),
        )))
    })?;

    Ok(StoredEvent {
        global_position,
        event_id,
        stream_id,
        stream_version,
        category,
        event_type,
        payload,
        metadata,
        recorded_at,
    })
}
