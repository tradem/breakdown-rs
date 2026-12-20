// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! `migrate_event_store backfill` — the idempotent SierraDB → PostgreSQL event
//! copy (ADR-044 §5, issue #1146).
//!
//! What one run does, in order:
//!
//! 1. **Enumerate the domain streams** from the read model
//!    ([`crate::queries::event_store_migration::domain_stream_ids`]): the
//!    category projection tables plus `projection_audit`, which is where the
//!    ids of deleted aggregates survive. `reservation-*` bookkeeping streams are
//!    never in that set and are therefore never copied.
//! 2. **Read every stream verbatim** with `ESCAN` and translate each event:
//!    CBOR payload → canonical JSON object bytes, CBOR metadata → the
//!    `event_store.es_events.metadata` JSON value. A translation failure aborts
//!    the run with the stream id and version — no event is skipped.
//! 3. **Insert the events in causal order** — sorted by the SierraDB timestamp,
//!    ties broken by stream id and stream version — into
//!    `event_store.es_streams` / `event_store.es_events` with
//!    `ON CONFLICT (event_id) DO NOTHING`, in **one** transaction. A second run
//!    over an unchanged store inserts nothing, and a later run copies only the
//!    events appended since (ADR-044's "final delta" in the freeze window).
//! 4. **Derive the uniqueness claims** from the realized domain events
//!    (`SeasonCreated`, `BlockCreated`, `EpisodeCreated`,
//!    `SceneShootPlanned`) with the canonical ADR-036 key builders — never from
//!    the SierraDB reservation streams — and insert them into
//!    `event_store.es_uniqueness_claims` with `ON CONFLICT DO NOTHING`.
//!
//! No HTTP, S3 or Vault client is called, and nothing is written to SierraDB:
//! the tool is read-only against the source store and safe to run while Blue
//! serves traffic on it.

use anyhow::{Context as _, bail};
use redis::aio::MultiplexedConnection;
use sqlx::PgPool;
use uuid::Uuid;

use crate::db_time::sql_ts;
use crate::event_store_migration::claim_from_event;
use crate::event_store_migration::sierra::{
    SierraEvent, entity_id, metadata_json, payload_json, read_stream, recorded_at,
};
use crate::pg_event_store::UniquenessClaim;
use crate::queries::event_store_migration::domain_stream_ids;

/// Report of one backfill run. The whole copy runs in **one** transaction, so a
/// crash leaves either the previous run or the complete copy — never a
/// half-copied stream.
pub struct BackfillReport {
    /// Domain streams enumerated from the read model.
    pub streams: usize,
    /// Events read from SierraDB.
    pub events_scanned: u64,
    /// Events newly inserted into `event_store.es_events`.
    pub events_inserted: u64,
    /// Events already present (same `event_id`) and therefore left untouched.
    pub events_already_present: u64,
    /// Uniqueness-claim rows newly inserted.
    pub claims_inserted: u64,
    /// Claim keys already present.
    pub claims_already_present: u64,
}

/// One event ready for the `event_store` insert.
struct PreparedEvent {
    stream_id: String,
    category: &'static str,
    event_type: String,
    event_id: Uuid,
    stream_version: u64,
    timestamp_millis: u64,
    payload: Vec<u8>,
    metadata: serde_json::Value,
}

/// Copies every domain stream from SierraDB into `event_store`.
///
/// Idempotent: re-running over an unchanged source inserts nothing (the
/// `event_id` conflict target is the event identity, ADR-004), and a later run
/// copies only the events appended since the previous one.
///
/// # Errors
/// - the stream enumeration or any `ESCAN` fails,
/// - a payload or metadata blob cannot be translated to JSON,
/// - the transaction fails (for example a `stream_version` already occupied by
///   a **different** `event_id`, which means the two stores have diverged —
///   reported, never papered over).
pub async fn backfill(
    connection: &mut MultiplexedConnection,
    pool: &PgPool,
) -> anyhow::Result<BackfillReport> {
    let streams = domain_stream_ids(pool)
        .await
        .context("enumerate domain streams from the read model")?;

    let mut prepared: Vec<PreparedEvent> = Vec::new();
    let mut events_scanned: u64 = 0;
    let mut stream_versions: Vec<(&'static str, String, u64)> = Vec::new();

    for stream in &streams {
        let events = read_stream(connection, &stream.stream_id)
            .await
            .with_context(|| format!("read SierraDB stream {}", stream.stream_id))?;
        if events.is_empty() {
            // Enumerated from the read model but absent in SierraDB: nothing to
            // copy, and an empty stream row would be a phantom.
            continue;
        }
        let max_version = events
            .iter()
            .map(|event| event.stream_version)
            .max()
            .unwrap_or_default();
        stream_versions.push((stream.category, stream.stream_id.clone(), max_version));

        for event in events {
            let prepared_event = prepare_event(stream.category, &stream.stream_id, &event)
                .with_context(|| {
                    format!(
                        "translate {} version {}",
                        event.stream_id, event.stream_version
                    )
                })?;
            events_scanned += 1;
            prepared.push(prepared_event);
        }
    }

    // Causal insert order: the SierraDB timestamp orders the streams the way
    // the writers created them, so the `global_position` sequence a projector
    // consumes never places a child event before its parent (for example a
    // `SceneShootPlanned` before its `SceneCreated`). Ties break on the stream
    // id and the stream version, which makes the order deterministic.
    prepared.sort_by(|left, right| {
        (left.timestamp_millis, &left.stream_id, left.stream_version).cmp(&(
            right.timestamp_millis,
            &right.stream_id,
            right.stream_version,
        ))
    });

    let mut claims: Vec<UniquenessClaim> = Vec::new();
    for event in &prepared {
        if let Some(claim) = claim_from_event(event.category, &event.event_type, &event.payload)
            .with_context(|| {
                format!(
                    "derive uniqueness claim from {} version {}",
                    event.stream_id, event.stream_version
                )
            })?
        {
            claims.push(claim);
        }
    }

    let mut tx = pool.begin().await.context("begin backfill transaction")?;

    for (category, stream_id, current_version) in &stream_versions {
        let current_version =
            i64::try_from(*current_version).context("stream version exceeds the BIGINT range")?;
        sqlx::query(
            r#"
            INSERT INTO event_store.es_streams (stream_id, category, current_version)
            VALUES ($1, $2, $3)
            ON CONFLICT (stream_id) DO UPDATE SET
                current_version = GREATEST(
                    event_store.es_streams.current_version,
                    EXCLUDED.current_version
                ),
                updated_at = now()
            "#,
        )
        .bind(stream_id)
        .bind(*category)
        .bind(current_version)
        .execute(&mut *tx)
        .await
        .with_context(|| format!("upsert stream row {stream_id}"))?;
    }

    let mut events_inserted: u64 = 0;
    let mut events_already_present: u64 = 0;
    for event in &prepared {
        let stream_version = i64::try_from(event.stream_version)
            .context("stream version exceeds the BIGINT range")?;
        let recorded_at = recorded_at(event.timestamp_millis)?;
        let inserted: Option<Uuid> = sqlx::query_scalar(
            r#"
            INSERT INTO event_store.es_events
                (event_id, stream_id, stream_version, category, event_type, payload, metadata, recorded_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (event_id) DO NOTHING
            RETURNING event_id
            "#,
        )
        .bind(event.event_id)
        .bind(&event.stream_id)
        .bind(stream_version)
        .bind(event.category)
        .bind(&event.event_type)
        .bind(event.payload.as_slice())
        .bind(&event.metadata)
        .bind(sql_ts(recorded_at))
        .fetch_optional(&mut *tx)
        .await
        .with_context(|| {
            format!(
                "insert event {} ({} version {})",
                event.event_id, event.stream_id, event.stream_version
            )
        })?;
        if inserted.is_some() {
            events_inserted += 1;
        } else {
            events_already_present += 1;
        }
    }

    let mut claims_inserted: u64 = 0;
    let mut claims_already_present: u64 = 0;
    for claim in &claims {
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
        .fetch_optional(&mut *tx)
        .await
        .with_context(|| format!("insert uniqueness claim {}", claim.claim_key))?;
        if inserted.is_some() {
            claims_inserted += 1;
        } else {
            claims_already_present += 1;
        }
    }

    if events_inserted > 0 {
        // Wake any projector subscribed to `es_events` instead of letting it
        // wait for its poll fallback. The runner ignores the payload; the
        // notification is only a wake-up (ADR-044 §2).
        sqlx::query("SELECT pg_notify('es_events', $1)")
            .bind(format!("backfill:{events_inserted}"))
            .execute(&mut *tx)
            .await
            .context("notify es_events")?;
    }

    tx.commit().await.context("commit backfill transaction")?;

    Ok(BackfillReport {
        streams: streams.len(),
        events_scanned,
        events_inserted,
        events_already_present,
        claims_inserted,
        claims_already_present,
    })
}

/// Translates one SierraDB event into the `event_store` row shape.
fn prepare_event(
    category: &'static str,
    stream_id: &str,
    event: &SierraEvent,
) -> anyhow::Result<PreparedEvent> {
    // The event's own stream id must be the one the enumeration resolved; a
    // mismatch means the store returned another stream's history.
    if event.stream_id != stream_id {
        bail!(
            "SierraDB returned stream {} while reading {stream_id}",
            event.stream_id
        );
    }
    if entity_id(stream_id, category).is_none() {
        bail!("stream id {stream_id} does not carry the {category} category prefix");
    }
    let metadata = metadata_json(&event.metadata)?;
    let prepared = PreparedEvent {
        stream_id: event.stream_id.clone(),
        category,
        event_type: event.event_name.clone(),
        event_id: event.event_id,
        stream_version: event.stream_version,
        timestamp_millis: event.timestamp_millis,
        payload: payload_json(&event.payload)?,
        metadata,
    };
    Ok(prepared)
}
