// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Generic transactional command executor for the PostgreSQL event store
//! (ADR-044, issue #1144).
//!
//! The two write-side concurrency controls that used to live beside SierraDB
//! now run inside the **same** PostgreSQL transaction as the event append:
//!
//! - **Cross-aggregate uniqueness claims** (ADR-036 / ADR-044 §2): the claim
//!   row in `event_store.es_uniqueness_claims` is inserted before the events.
//!   A competing claim waits on the primary-key lock, then either sees its own
//!   `aggregate_id` (idempotent holder retry) or receives the invariant's
//!   registered 409 problem code — with **zero** events appended. The
//!   canonical key builders in [`crate::pg_event_store::uniqueness`] are used
//!   unchanged, so the key format stays identical to the SierraDB claims.
//! - **Shooting-day wrap finality** (`WrapFinalityGate` / Write Skew): the
//!   per-day advisory lock is taken inside the transaction with a 5-second
//!   transaction-local `lock_timeout` (same `lock_key` derivation as
//!   [`crate::event_store::WrapFinalityGate`]). A `SceneShoot` execution
//!   append also probes the authoritative `shooting_day-{id}` event stream
//!   inside the transaction and rejects a deleted day with
//!   [`DomainError::NotFound`] (`shooting-day.not-found`) or a wrapped day
//!   with [`DomainError::ShootingDayWrapped`]; `WrapShootingDay` takes the
//!   same lock in its own append transaction.
//!
//! These paths read the event store, never a read-model projection, so the
//! CQRS boundary hard rule is untouched.

use breakdown_core::error::DomainError;
use breakdown_core::error_registry::{
    BLOCK_NUMBER_ALREADY_EXISTS, EPISODE_NUMBER_ALREADY_EXISTS, SCENE_SHOOT_PAIR_ALREADY_EXISTS,
    SEASON_NUMBER_ALREADY_EXISTS, SHOOTING_DAY_NOT_FOUND,
};
use breakdown_core::es::AppendResult;
use breakdown_core::shared::ShootingDayId;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::event_store::lock_key;
use crate::pg_event_store::store::{AppendRequest, append_in_tx, begin, commit, sql_error};
use crate::pg_event_store::stream_id_for;
use crate::pg_event_store::uniqueness::ReservationKind;

/// Shooting-day category name used for the `shooting_day-{id}` stream id.
const SHOOTING_DAY_CATEGORY: &str = "shooting_day";

/// The event type that marks a shooting day as wrapped in its stream.
const SHOOTING_DAY_WRAPPED_EVENT_TYPE: &str = "ShootingDayWrapped";

/// The terminal event type that marks a shooting day as deleted in its stream.
const SHOOTING_DAY_DELETED_EVENT_TYPE: &str = "ShootingDayDeleted";

/// Transaction-local lock wait bound, matching
/// [`crate::event_store::WrapFinalityGate`]. On expiry the append answers
/// the retryable `ServiceUnavailable`.
const DAY_LOCK_TIMEOUT: &str = "SET LOCAL lock_timeout = '5s'";

/// A cross-aggregate uniqueness claim to insert atomically with the append.
///
/// `claim_key` must come from the canonical builders in
/// [`crate::pg_event_store::uniqueness`] (`season_number_key`,
/// `block_number_key`, `episode_number_key`, `scene_shoot_pair_key`) — the
/// key format is shared with the SierraDB-era reservation stream ids and must
/// not change.
#[derive(Debug, Clone)]
pub struct UniquenessClaim {
    /// Opaque claim key (the part after the historical `reservation-` prefix).
    pub claim_key: String,
    /// Which of the four ADR-036 invariants the key protects.
    pub kind: ReservationKind,
    /// Aggregate that owns the claim; a retry by the same holder proceeds.
    pub aggregate_id: Uuid,
}

impl UniquenessClaim {
    /// Builds a claim from a canonical key, its invariant kind and the owning
    /// aggregate id.
    #[must_use]
    pub fn new(claim_key: impl Into<String>, kind: ReservationKind, aggregate_id: Uuid) -> Self {
        Self {
            claim_key: claim_key.into(),
            kind,
            aggregate_id,
        }
    }
}

/// Starts a transaction and runs an optional guard before the append.
enum DayGuard {
    /// `SceneShoot` execution: lock the day and reject if already wrapped or deleted.
    SceneShootExecution,
    /// `WrapShootingDay`: take the same lock inside the wrap append.
    Wrap,
}

/// Generic transactional executor over the PostgreSQL event store.
///
/// Cheap to clone: it holds only the shared application connection pool.
#[derive(Clone, Debug)]
pub struct PgAggregateExecutor {
    pool: sqlx::PgPool,
}

impl PgAggregateExecutor {
    /// Creates an executor backed by the shared application connection pool.
    #[must_use]
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    /// Appends `request` and claims `claim.claim_key` in one transaction.
    ///
    /// The claim is inserted **before** the events. A competing transaction's
    /// claim row makes this insert wait on the primary-key lock until that
    /// transaction commits or rolls back:
    ///
    /// - a committed claim owned by another aggregate rolls this transaction
    ///   back and returns the invariant's registered
    ///   [`DomainError::Conflict`] code (`season.number-already-exists`,
    ///   `block.number-already-exists`, `episode.number-already-exists` or
    ///   `scene-shoot.pair-already-exists`), with **zero** events written;
    /// - a committed claim owned by the same `aggregate_id` lets the append
    ///   proceed (idempotent holder retry).
    pub async fn append_with_uniqueness_claim(
        &self,
        request: AppendRequest<'_>,
        claim: &UniquenessClaim,
    ) -> Result<AppendResult, DomainError> {
        let mut tx = begin(&self.pool).await?;
        ensure_claim(&mut tx, claim).await?;
        let appended = append_in_tx(&mut tx, request).await?;
        commit(tx).await?;
        Ok(appended)
    }

    /// Appends a `SceneShoot` execution command behind the shooting-day wrap
    /// guard.
    ///
    /// Takes the day's advisory lock (`lock_key(day_id)`) inside the append
    /// transaction, then probes the `shooting_day-{day_id}` event stream for
    /// `ShootingDayDeleted` / `ShootingDayWrapped` events. A deleted day answers
    /// [`DomainError::NotFound`] (`shooting-day.not-found`), a wrapped day
    /// answers [`DomainError::ShootingDayWrapped`], and both append nothing.
    ///
    /// The deleted-day check runs first, matching the legacy write-side probe
    /// (`EnsureShootingDayOpen`: `ShootingDayError::Deleted` maps to
    /// `shooting-day.not-found`).
    pub async fn append_with_day_wrap_guard(
        &self,
        request: AppendRequest<'_>,
        day_id: ShootingDayId,
    ) -> Result<AppendResult, DomainError> {
        self.append_guarded_by_day(request, day_id, DayGuard::SceneShootExecution)
            .await
    }

    /// Appends a `WrapShootingDay` command while holding the same per-day
    /// advisory lock a competing execution append must wait for.
    ///
    /// This is the other half of the Write Skew control: the wrap commits
    /// only after every in-flight execution append on that day has finished,
    /// and every execution append that started afterwards observes the
    /// committed `ShootingDayWrapped` event.
    pub async fn append_shooting_day_wrap(
        &self,
        request: AppendRequest<'_>,
        day_id: ShootingDayId,
    ) -> Result<AppendResult, DomainError> {
        self.append_guarded_by_day(request, day_id, DayGuard::Wrap)
            .await
    }

    async fn append_guarded_by_day(
        &self,
        request: AppendRequest<'_>,
        day_id: ShootingDayId,
        guard: DayGuard,
    ) -> Result<AppendResult, DomainError> {
        let mut tx = begin(&self.pool).await?;
        acquire_day_lock(&mut tx, day_id).await?;
        if matches!(guard, DayGuard::SceneShootExecution) {
            ensure_shooting_day_open(&mut tx, day_id).await?;
        }
        let appended = append_in_tx(&mut tx, request).await?;
        commit(tx).await?;
        Ok(appended)
    }

    /// Read-only probe of the shooting day's authoritative event stream.
    ///
    /// Used by the command adapters before local no-op / error returns, which
    /// bypass the append-time guard: a wrapped or deleted day must keep its
    /// stable problem code even when the aggregate turns the command into an
    /// empty or idempotent batch. Non-empty appends still run
    /// [`Self::append_with_day_wrap_guard`] inside their own transaction.
    pub async fn ensure_day_open(&self, day_id: ShootingDayId) -> Result<(), DomainError> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|error| sql_error("acquire shooting day probe connection", &error))?;
        ensure_shooting_day_open_conn(&mut conn, day_id).await
    }
}

/// Inserts the claim row (or verifies an existing holder) inside `tx`.
async fn ensure_claim(
    tx: &mut Transaction<'_, Postgres>,
    claim: &UniquenessClaim,
) -> Result<(), DomainError> {
    // `ON CONFLICT (claim_key) DO NOTHING` is the 23505 path expressed as a
    // non-aborting statement: a concurrent uncommitted holder still makes
    // this statement wait on the primary-key lock, and after that transaction
    // commits the `RETURNING` is empty and the follow-up `SELECT` reads the
    // committed holder without leaving the transaction aborted.
    let inserted: Option<String> = sqlx::query_scalar(
        r#"
        INSERT INTO event_store.es_uniqueness_claims (claim_key, claim_kind, aggregate_id)
        VALUES ($1, $2, $3)
        ON CONFLICT (claim_key) DO NOTHING
        RETURNING claim_key
        "#,
    )
    .bind(&claim.claim_key)
    .bind(claim.kind.as_str())
    .bind(claim.aggregate_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_error("insert uniqueness claim", &error))?;

    if inserted.is_some() {
        return Ok(());
    }

    let holder: Uuid = sqlx::query_scalar(
        r#"
        SELECT aggregate_id
        FROM event_store.es_uniqueness_claims
        WHERE claim_key = $1
        "#,
    )
    .bind(&claim.claim_key)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| sql_error("read uniqueness claim holder", &error))?;

    if holder == claim.aggregate_id {
        Ok(())
    } else {
        Err(claim_conflict(claim.kind))
    }
}

/// Maps the invariant kind to its registered 409 problem code (ADR-031).
fn claim_conflict(kind: ReservationKind) -> DomainError {
    match kind {
        ReservationKind::SeasonNumber => DomainError::Conflict {
            code: &SEASON_NUMBER_ALREADY_EXISTS,
            reason: "season number already taken".into(),
        },
        ReservationKind::BlockNumber => DomainError::Conflict {
            code: &BLOCK_NUMBER_ALREADY_EXISTS,
            reason: "block number already taken".into(),
        },
        ReservationKind::EpisodeNumber => DomainError::Conflict {
            code: &EPISODE_NUMBER_ALREADY_EXISTS,
            reason: "episode number already taken".into(),
        },
        ReservationKind::SceneShootPair => DomainError::Conflict {
            code: &SCENE_SHOOT_PAIR_ALREADY_EXISTS,
            reason: "scene is already scheduled on this shooting day".into(),
        },
    }
}

/// Acquires the per-day wrap-finality advisory lock inside `tx`.
async fn acquire_day_lock(
    tx: &mut Transaction<'_, Postgres>,
    day_id: ShootingDayId,
) -> Result<(), DomainError> {
    sqlx::query(DAY_LOCK_TIMEOUT)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_error("set day wrap lock_timeout", &error))?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(day_id))
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_error("acquire day wrap advisory lock", &error))?;
    Ok(())
}

/// Rejects the transaction when the shooting day's event stream already
/// contains `ShootingDayDeleted` or `ShootingDayWrapped`.
async fn ensure_shooting_day_open(
    tx: &mut Transaction<'_, Postgres>,
    day_id: ShootingDayId,
) -> Result<(), DomainError> {
    ensure_shooting_day_open_conn(&mut *tx, day_id).await
}

async fn ensure_shooting_day_open_conn(
    conn: &mut sqlx::PgConnection,
    day_id: ShootingDayId,
) -> Result<(), DomainError> {
    let stream_id = stream_id_for(SHOOTING_DAY_CATEGORY, day_id.0);
    let deleted: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM event_store.es_events
            WHERE stream_id = $1 AND event_type = $2
        )
        "#,
    )
    .bind(&stream_id)
    .bind(SHOOTING_DAY_DELETED_EVENT_TYPE)
    .fetch_one(&mut *conn)
    .await
    .map_err(|error| sql_error("probe shooting day deleted state", &error))?;

    if deleted {
        return Err(DomainError::NotFound {
            code: &SHOOTING_DAY_NOT_FOUND,
            resource: "shooting-day",
            id: day_id.0,
        });
    }

    let wrapped: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM event_store.es_events
            WHERE stream_id = $1 AND event_type = $2
        )
        "#,
    )
    .bind(&stream_id)
    .bind(SHOOTING_DAY_WRAPPED_EVENT_TYPE)
    .fetch_one(&mut *conn)
    .await
    .map_err(|error| sql_error("probe shooting day wrap state", &error))?;

    if wrapped {
        return Err(DomainError::ShootingDayWrapped {
            shooting_day_id: day_id.0,
        });
    }
    Ok(())
}
