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
//! 3. **Insert the events in the source order** — each partition in the
//!    server's own `partition_sequence` order, the partitions merged by the
//!    event timestamp; see [`order_events`] for what that does and does not
//!    guarantee — into `event_store.es_streams` / `event_store.es_events`
//!    with `ON CONFLICT (event_id) DO NOTHING`, in **one** transaction. A second
//!    run over an unchanged store inserts nothing, and a later run copies only
//!    the events appended since (ADR-044's "final delta" in the freeze window).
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

/// Orders the prepared events so the `global_position` sequence they receive
/// follows the source order SierraDB actually records.
///
/// Two levels, each authoritative where the source is:
///
/// 1. **Within a partition the server's own sequence is absolute.** SierraDB
///    assigns every append a gapless `partition_sequence` — "the total ordering
///    of events within a partition" regardless of which stream an event belongs
///    to — so each partition's events are sorted by it. A stream lives in
///    exactly one partition (`kameo_es` derives the partition key from the
///    stream id), so this also preserves per-stream version order; a source that
///    violates it is refused by [`ensure_stream_versions_ascend`] rather than
///    copied out of order.
/// 2. **Across partitions the client-supplied event timestamp** (one process
///    clock stamps each append) merges the per-partition sequences, with
///    `partition_id` and then the `event_id` as the deterministic tie-break. The
///    `event_id` is *not* an order claim: the append path uses `EMAPPEND`
///    without an `EVENT_ID`, so the server mints it (millisecond bits plus
///    random bits).
///
/// Residual limit, stated rather than papered over: two causally dependent
/// appends in **different** partitions that share one millisecond (or whose
/// timestamps were stamped in the wrong order) have no source order to preserve
/// — a per-partition sequence is not comparable across partitions, and a global
/// comparator that preferred it over the timestamp would not be transitive. The
/// order there is deterministic only; `verify`'s "dependency order" check is
/// what rejects a copy in which a known cross-aggregate reference ended up
/// inverted.
fn order_events(events: Vec<PreparedEvent>) -> Vec<PreparedEvent> {
    use std::cmp::Reverse;
    use std::collections::{BTreeMap, BinaryHeap};

    // Partition → the events in the server's own total order for that partition.
    let mut by_partition: BTreeMap<u16, Vec<PreparedEvent>> = BTreeMap::new();
    for event in events {
        by_partition
            .entry(event.partition_id)
            .or_default()
            .push(event);
    }
    let mut partitions = Vec::with_capacity(by_partition.len());
    for (_, mut events) in by_partition {
        events.sort_by(|left, right| {
            (left.partition_sequence, left.event_id)
                .cmp(&(right.partition_sequence, right.event_id))
        });
        partitions.push(events.into_iter());
    }

    let total: usize = partitions.iter().map(ExactSizeIterator::len).sum();
    let mut current: Vec<Option<PreparedEvent>> =
        partitions.iter_mut().map(Iterator::next).collect();
    let mut heap: BinaryHeap<Reverse<OrderKey>> = BinaryHeap::new();
    for (index, head) in current.iter().enumerate() {
        if let Some(event) = head {
            heap.push(Reverse(heap_key(event, index)));
        }
    }

    let mut ordered: Vec<PreparedEvent> = Vec::with_capacity(total);
    while let Some(Reverse((_, _, _, _, index))) = heap.pop() {
        if let Some(event) = current[index].take() {
            ordered.push(event);
        }
        if let Some(next) = partitions[index].next() {
            heap.push(Reverse(heap_key(&next, index)));
            current[index] = Some(next);
        }
    }
    ordered
}

/// Heap key of one partition head: the cross-partition timestamp, then the
/// deterministic tie-breaks (partition id, partition sequence, event id), then
/// the partition slot.
type OrderKey = (u64, u16, u64, Uuid, usize);

/// Builds the [`OrderKey`] of one partition head.
fn heap_key(event: &PreparedEvent, partition_index: usize) -> OrderKey {
    (
        event.timestamp_millis,
        event.partition_id,
        event.partition_sequence,
        event.event_id,
        partition_index,
    )
}

/// Refuses a source whose partition sequences would reorder a stream's own
/// versions (a stream lives in exactly one partition, so its versions must
/// ascend with the partition sequence). Such a history is reported instead of
/// copied out of order.
fn ensure_stream_versions_ascend(ordered: &[PreparedEvent]) -> anyhow::Result<()> {
    let mut highest: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
    for event in ordered {
        let previous = highest.insert(event.stream_id.as_str(), event.stream_version);
        if let Some(previous) = previous
            && event.stream_version <= previous
        {
            anyhow::bail!(
                "stream {} version {} would be inserted before version {previous} \
                 (partition sequences reorder the stream)",
                event.stream_id,
                event.stream_version
            );
        }
    }
    Ok(())
}

/// One event ready for the `event_store` insert.
struct PreparedEvent {
    stream_id: String,
    category: &'static str,
    event_type: String,
    event_id: Uuid,
    stream_version: u64,
    partition_id: u16,
    partition_sequence: u64,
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
/// **A pass is only an authoritative copy of the source when it runs over a
/// quiescent, fully projected source** — no writer running, every projector at
/// the source tail (`verify`'s "projector catch-up" check), and an emptied
/// `event_store` schema. The stream ids come from the read model, so a stream
/// whose projection had not caught up yet is invisible to this pass, and the
/// append-only `es_events` (`UPDATE`/`DELETE` are revoked from the runtime role)
/// means an event copied by an earlier, racing pass keeps the `global_position`
/// it received then. An online pass over a moving source is a rehearsal; the
/// runbook (§"Event Store Migration and Blue-Green Cutover (ADR-044)") makes the
/// cleared-store single pass the cutover step.
///
/// The order the pass assigns is the best the source supports, not a claim of
/// universal causal order: [`order_events`] documents exactly which order
/// SierraDB records and which cross-partition cases it cannot, and `verify`'s
/// "dependency order" check rejects a copy whose known cross-aggregate
/// references ended up inverted.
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

    let prepared = order_events(prepared);
    ensure_stream_versions_ascend(&prepared)?;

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
        partition_id: event.partition_id,
        partition_sequence: event.partition_sequence,
        timestamp_millis: event.timestamp_millis,
        payload: payload_json(&event.payload)?,
        metadata,
    };
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(
        stream_id: &str,
        version: u64,
        timestamp_millis: u64,
        event_id: Uuid,
    ) -> PreparedEvent {
        PreparedEvent {
            stream_id: stream_id.to_string(),
            category: "season",
            event_type: "SeasonRenamed".to_string(),
            event_id,
            stream_version: version,
            partition_id: 0,
            partition_sequence: version,
            timestamp_millis,
            payload: Vec::new(),
            metadata: serde_json::Value::Null,
        }
    }

    /// Two events of the same partition that share a millisecond keep the order
    /// the server appended them in (`partition_sequence`), even when the
    /// SierraDB-minted event ids sort the other way round — the production
    /// append path uses `EMAPPEND` without `EVENT_ID`, so the id is millisecond
    /// bits plus random bits and carries no within-millisecond order. The
    /// stream-id tie-break the first version used inverted them as well, because
    /// `stream_id` starts with the category.
    #[test]
    fn a_same_millisecond_tie_follows_the_partition_sequence_not_the_event_id() {
        let parent_id = Uuid::from_u128(0xffff_ffff_ffff_ffff_ffff_ffff_ffff_ffff);
        let child_id = Uuid::from_u128(1);
        assert!(
            child_id < parent_id,
            "the ids sort opposite to the append order"
        );
        assert!(
            "block-x" < "season-x",
            "the old stream-id tie-break would have put the block first"
        );

        let mut parent = event("season-a", 1, 1_000, parent_id);
        parent.partition_id = 7;
        parent.partition_sequence = 40;
        let mut child = event("block-b", 1, 1_000, child_id);
        child.partition_id = 7;
        child.partition_sequence = 41;

        let ordered = order_events(vec![child, parent]);
        assert_eq!(ordered[0].stream_id, "season-a");
        assert_eq!(ordered[1].stream_id, "block-b");
    }

    /// Across partitions the sequence is not comparable: the timestamp orders,
    /// and a same-millisecond cross-partition tie falls back to the partition id
    /// and then the event id, deterministically.
    #[test]
    fn cross_partition_ties_are_deterministic() {
        let mut first = event("season-a", 1, 1_000, Uuid::from_u128(1));
        first.partition_id = 3;
        first.partition_sequence = 900;
        let mut second = event("block-b", 1, 1_000, Uuid::from_u128(2));
        second.partition_id = 9;
        second.partition_sequence = 5;

        let ordered = order_events(vec![second, first]);
        assert_eq!(ordered[0].partition_id, 3);
        assert_eq!(ordered[1].partition_id, 9);
    }

    /// A stream's own history keeps its version order even when a clock anomaly
    /// stamped the later version earlier: the merge only ever exposes the next
    /// version of a stream.
    #[test]
    fn stream_version_order_survives_an_earlier_wall_clock_stamp() {
        let v1 = Uuid::now_v7();
        let v2 = Uuid::now_v7();
        let other = Uuid::now_v7();

        let mut block = event("block-b", 1, 150, other);
        block.partition_id = 1;
        let ordered = order_events(vec![
            event("season-a", 2, 100, v2),
            block,
            event("season-a", 1, 200, v1),
        ]);
        assert_eq!(ordered[0].stream_id, "block-b");
        assert_eq!(
            ordered
                .iter()
                .filter(|event| event.stream_id == "season-a")
                .map(|event| event.stream_version)
                .collect::<Vec<_>>(),
            vec![1, 2],
            "version 1 precedes version 2 of the same stream"
        );
    }

    /// Within one partition the server's sequence wins over a clock reversal,
    /// even across two streams: the events are emitted in the order SierraDB
    /// appended them.
    #[test]
    fn a_same_partition_clock_reversal_cannot_override_the_partition_sequence() {
        let mut first = event("season-a", 1, 5_000, Uuid::from_u128(2));
        first.partition_id = 5;
        first.partition_sequence = 10;
        let mut second = event("block-b", 1, 1_000, Uuid::from_u128(1));
        second.partition_id = 5;
        second.partition_sequence = 11;

        let ordered = order_events(vec![second, first]);
        assert_eq!(ordered[0].stream_id, "season-a", "sequence 10 comes first");
        assert_eq!(ordered[1].stream_id, "block-b", "sequence 11 follows");
    }

    /// A source whose sequences would reorder a stream's own versions is
    /// refused instead of copied out of order (a stream must live in exactly
    /// one partition; a timestamp that pulled version 2 ahead of version 1 is a
    /// broken source).
    #[test]
    fn a_stream_reordered_across_partitions_is_refused() {
        let mut version_1 = event("season-a", 1, 100, Uuid::from_u128(10));
        version_1.partition_id = 0;
        let mut version_2 = event("season-a", 2, 50, Uuid::from_u128(11));
        version_2.partition_id = 1;

        let ordered = order_events(vec![version_1, version_2]);
        assert_eq!(
            ordered
                .iter()
                .map(|event| event.stream_version)
                .collect::<Vec<_>>(),
            vec![2, 1],
            "the timestamp pulled version 2 into partition order first"
        );
        let error = ensure_stream_versions_ascend(&ordered).expect_err("must be refused");
        assert!(
            error
                .to_string()
                .contains("version 1 would be inserted before version 2"),
            "{error}"
        );
    }

    #[test]
    fn ordering_is_deterministic_and_lossless() {
        let events: Vec<PreparedEvent> = (0..6u64)
            .map(|index| {
                event(
                    if index % 2 == 0 {
                        "season-a"
                    } else {
                        "block-b"
                    },
                    index / 2 + 1,
                    1_000 + index % 3,
                    Uuid::now_v7(),
                )
            })
            .collect();
        let count = events.len();
        let ordered = order_events(events);
        assert_eq!(ordered.len(), count);
        let mut ids: Vec<Uuid> = ordered.iter().map(|event| event.event_id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "every event is emitted once");
    }
}
