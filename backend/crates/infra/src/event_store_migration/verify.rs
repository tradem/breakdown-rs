// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! `migrate_event_store verify` — the parity verifier (ADR-044 §5, issue #1146).
//!
//! Seven checks, all read-only:
//!
//! 1. **event-store streams** — for every domain stream, SierraDB (`ESCAN`) and
//!    `event_store.es_events` carry the same event count, the same
//!    `stream_version` sequence, the same `event_id` per version, the same event
//!    type per version, the **same payload content** (the translated CBOR vs the
//!    stored bytes), the **same metadata** and the **same `recorded_at`**, and
//!    `event_store.es_streams.current_version` matches the highest stored
//!    version. Every category is compared event by event — including the ones
//!    the audit check does not cover (`ai_config`, `project_membership`).
//! 2. **audit event_key** — the `projection_audit.event_key` sets derived from
//!    the SierraDB CBOR payloads, derived from the `event_store` JSON payloads,
//!    and stored in the live `projection_audit` table are equal per audited
//!    category. All three sides — the SierraDB CBOR, the `event_store` JSON and
//!    the stored `projection_audit.event_key` payload — are decoded into the
//!    category's domain event type and re-serialized
//!    ([`crate::event_store_migration::audit_payload_value`]), exactly what the
//!    audit projector keys, so the key is a checksum over the payload value set
//!    *and* over the read model, with `serde` defaults for historical payloads
//!    applied on every side alike. A category whose stored rows collapse onto
//!    fewer distinct keys than there are rows (duplicates) is reported too.
//! 3. **uniqueness claims** — the ADR-036 claims derived from the realized
//!    create/plan events in `event_store.es_events` equal the rows of
//!    `event_store.es_uniqueness_claims` (exact key, kind and aggregate id).
//! 4. **projector catch-up** — every domain and audit projector's checkpoint in
//!    `sierradb_event_checkpoints` reached the SierraDB partition tail (`EPSEQ`)
//!    for every partition the server reports (`HELLO` → `num_partitions`). The
//!    stream enumeration reads the read model, so a lagging projector means the
//!    enumeration is incomplete: this check is the gate that makes the
//!    projection-derived id set a complete source id set.
//! 5. **reservation streams excluded** — no `reservation-*` stream or event
//!    was copied into `event_store`.
//! 6. **projection row counts** — each entity-owned `projection_*` table holds
//!    exactly the rows the backfilled events imply (one live entity per stream
//!    that carries its create event and no delete event; the spelled-out
//!    `SceneShoot` cascades included). The two membership tables are
//!    deliberately **not** compared: they hold one row per membership/grant,
//!    not one row per stream.
//! 7. **dependency order** — every event whose payload names a parent aggregate
//!    present in the copy holds a **later** `global_position` than the parent's
//!    create event. SierraDB records no cross-partition total order, so this
//!    check is what refuses an inverted history before the cutover instead of
//!    letting a projector reconcile it silently.
//!
//! Any mismatch is reported with a bounded sample and makes
//! [`VerifyReport::is_clean`] false; the CLI turns that into exit code `1`.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context as _;
use redis::aio::MultiplexedConnection;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::db_time::PgRowTimeExt as _;
use crate::event_store_migration::sierra::{
    SierraEvent, audit_event_key, entity_id, metadata_json, num_partitions, partition_tail,
    payload_json, read_stream, recorded_at,
};
use crate::event_store_migration::{
    AUDITED_CATEGORIES, PayloadSource, audit_payload_value, claim_from_event,
    required_projection_ids,
};
use crate::queries::event_store_migration::{
    DOMAIN_CATEGORIES, audit_event_keys, domain_stream_ids, projection_checkpoints,
    projection_row_count,
};

/// How many offending keys/ids a mismatch line names before it truncates.
const SAMPLE_LIMIT: usize = 5;

/// Stream id prefix of the ADR-036 reservation bookkeeping streams.
const RESERVATION_PREFIX: &str = "reservation-";

/// Outcome of one verification check.
#[derive(Debug, Clone)]
pub struct CheckOutcome {
    /// Stable check name, rendered by the CLI.
    pub name: &'static str,
    /// One-line human description of what was compared.
    pub summary: String,
    /// One entry per mismatch; empty means the check passed.
    pub mismatches: Vec<String>,
}

impl CheckOutcome {
    /// Whether the check found no mismatch.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.mismatches.is_empty()
    }

    fn new(name: &'static str, summary: String, mismatches: Vec<String>) -> Self {
        Self {
            name,
            summary,
            mismatches,
        }
    }
}

/// The full verification report.
#[derive(Debug, Clone, Default)]
pub struct VerifyReport {
    pub checks: Vec<CheckOutcome>,
}

impl VerifyReport {
    /// True when every check passed.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.checks.iter().all(CheckOutcome::passed)
    }

    /// How many checks found at least one mismatch.
    #[must_use]
    pub fn failures(&self) -> usize {
        self.checks.iter().filter(|check| !check.passed()).count()
    }
}

/// One event row of `event_store.es_events`.
#[derive(Clone)]
struct PgEvent {
    global_position: i64,
    event_id: Uuid,
    stream_id: String,
    stream_version: u64,
    category: String,
    event_type: String,
    payload: Vec<u8>,
    metadata: serde_json::Value,
    recorded_at: jiff::Timestamp,
}

/// One row of `event_store.es_streams`.
struct PgStream {
    current_version: i64,
}

/// What the read model stores per entity-owned projection table: a row exists
/// exactly while the entity's stream carries its create event and no delete
/// event.
///
/// The `*Deleted` handlers of `episode`, `scene`, `shooting_day`, `character`,
/// `piece`, `outfit` and `photo` delete their projection row (issue #770);
/// `season`, `block`, `costume_category`, `settings` and `ai_config` keep it
/// (an archived/revoked entity stays a row).
struct EntityRule {
    category: &'static str,
    create_event_types: &'static [&'static str],
    delete_event_types: &'static [&'static str],
}

/// The entity-per-stream projection tables, with their create and delete
/// event types. `scene_shoot` additionally needs the spelled-out cascades of
/// its parents and is handled separately in [`expected_entity_counts`].
const ENTITY_RULES: [EntityRule; 13] = [
    EntityRule {
        category: "ai_config",
        create_event_types: &["AiConfigCreated"],
        delete_event_types: &[],
    },
    EntityRule {
        category: "settings",
        create_event_types: &["CredentialBound"],
        delete_event_types: &[],
    },
    EntityRule {
        category: "season",
        create_event_types: &["SeasonCreated"],
        delete_event_types: &[],
    },
    EntityRule {
        category: "block",
        create_event_types: &["BlockCreated"],
        delete_event_types: &[],
    },
    EntityRule {
        category: "episode",
        create_event_types: &["EpisodeCreated"],
        delete_event_types: &["EpisodeDeleted"],
    },
    EntityRule {
        category: "scene",
        create_event_types: &["SceneCreated"],
        delete_event_types: &["SceneDeleted"],
    },
    EntityRule {
        category: "scene_shoot",
        create_event_types: &["SceneShootPlanned"],
        delete_event_types: &["SceneShootDeleted"],
    },
    EntityRule {
        category: "shooting_day",
        create_event_types: &["ShootingDayCreated"],
        delete_event_types: &["ShootingDayDeleted"],
    },
    EntityRule {
        category: "character",
        create_event_types: &["CharacterCreated"],
        delete_event_types: &["CharacterDeleted"],
    },
    EntityRule {
        category: "piece",
        create_event_types: &["PieceCreated"],
        delete_event_types: &["PieceDeleted"],
    },
    EntityRule {
        category: "outfit",
        create_event_types: &["OutfitCreated", "OutfitVariantCreated"],
        delete_event_types: &["OutfitDeleted"],
    },
    EntityRule {
        category: "costume_category",
        create_event_types: &["CostumeCategoryCreated"],
        delete_event_types: &[],
    },
    EntityRule {
        category: "photo",
        create_event_types: &["PhotoUploaded"],
        delete_event_types: &["PhotoDeleted"],
    },
];

/// Categories whose projection table is **not** one row per entity stream.
const NOT_ROW_PER_STREAM: [&str; 2] = ["membership", "project_membership"];

/// Runs all seven checks against the live stores.
///
/// # Errors
/// Any infrastructure failure (a broken `ESCAN`, an unreadable `event_store`
/// row, a payload that is not valid JSON). A *data* mismatch is not an error
/// here: it lands in [`VerifyReport::checks`] so the CLI can print every
/// finding before exiting non-zero.
pub async fn verify(
    connection: &mut MultiplexedConnection,
    pool: &PgPool,
) -> anyhow::Result<VerifyReport> {
    let enumerated = domain_stream_ids(pool)
        .await
        .context("enumerate domain streams from the read model")?;
    let pg_streams = load_streams(pool)
        .await
        .context("read event_store.es_streams")?;
    let pg_events = load_pg_events(pool)
        .await
        .context("read event_store.es_events")?;

    // Every enumerated domain stream plus every non-reservation stream the
    // PostgreSQL store already knows. A stream that exists in `event_store`
    // but in no projection is a real finding (a write that reached Green before
    // the cutover), so it is compared — and fails with zero SierraDB events.
    let mut stream_ids: BTreeSet<String> = enumerated
        .iter()
        .map(|stream| stream.stream_id.clone())
        .collect();
    for stream_id in pg_streams.keys() {
        if !stream_id.starts_with(RESERVATION_PREFIX) {
            stream_ids.insert(stream_id.clone());
        }
    }

    let mut sierra_events: BTreeMap<String, Vec<SierraEvent>> = BTreeMap::new();
    for stream_id in &stream_ids {
        let events = read_stream(connection, stream_id)
            .await
            .with_context(|| format!("read SierraDB stream {stream_id}"))?;
        sierra_events.insert(stream_id.clone(), events);
    }

    let checks = vec![
        check_stream_parity(&stream_ids, &sierra_events, &pg_streams, &pg_events)?,
        check_audit_event_keys(pool, &sierra_events, &pg_events).await?,
        check_uniqueness_claims(pool, &pg_events).await?,
        check_projector_catch_up(connection, pool).await?,
        check_reservation_excluded(pool).await?,
        check_projection_rows(pool, &pg_events).await?,
        check_dependency_order(&pg_events),
    ];

    Ok(VerifyReport { checks })
}

/// Loads `event_store.es_streams`.
async fn load_streams(pool: &PgPool) -> Result<BTreeMap<String, PgStream>, sqlx::Error> {
    let rows = sqlx::query("SELECT stream_id, current_version FROM event_store.es_streams")
        .fetch_all(pool)
        .await?;
    let mut streams = BTreeMap::new();
    for row in rows {
        let stream_id: String = row.try_get("stream_id")?;
        let current_version: i64 = row.try_get("current_version")?;
        streams.insert(stream_id, PgStream { current_version });
    }
    Ok(streams)
}

/// Loads every event of `event_store.es_events` in `global_position` order.
async fn load_pg_events(pool: &PgPool) -> Result<Vec<PgEvent>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT global_position, event_id, stream_id, stream_version, category, event_type,
               payload, metadata, recorded_at
        FROM event_store.es_events
        ORDER BY global_position ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    let mut events = Vec::with_capacity(rows.len());
    for row in rows {
        let stream_version: i64 = row.try_get("stream_version")?;
        let stream_version = u64::try_from(stream_version).map_err(|_| {
            sqlx::Error::Decode(Box::new(std::io::Error::other(format!(
                "negative stream_version {stream_version} in event_store.es_events"
            ))))
        })?;
        events.push(PgEvent {
            global_position: row.try_get("global_position")?,
            event_id: row.try_get("event_id")?,
            stream_id: row.try_get("stream_id")?,
            stream_version,
            category: row.try_get("category")?,
            event_type: row.try_get("event_type")?,
            payload: row.try_get("payload")?,
            metadata: row.try_get("metadata")?,
            recorded_at: row.get_ts("recorded_at")?,
        });
    }
    Ok(events)
}

/// Check 1: per-stream event parity between SierraDB and `event_store` —
/// identity *and* content (payload bytes, metadata, `recorded_at`).
fn check_stream_parity(
    stream_ids: &BTreeSet<String>,
    sierra_events: &BTreeMap<String, Vec<SierraEvent>>,
    pg_streams: &BTreeMap<String, PgStream>,
    pg_events: &[PgEvent],
) -> anyhow::Result<CheckOutcome> {
    let mut pg_by_stream: BTreeMap<&str, Vec<&PgEvent>> = BTreeMap::new();
    for event in pg_events {
        if event.stream_id.starts_with(RESERVATION_PREFIX) {
            continue;
        }
        pg_by_stream
            .entry(event.stream_id.as_str())
            .or_default()
            .push(event);
    }

    let mut mismatches = Vec::new();
    let mut compared = 0usize;
    for stream_id in stream_ids {
        compared += 1;
        let sierra: &[SierraEvent] = match sierra_events.get(stream_id) {
            Some(events) => events.as_slice(),
            None => &[],
        };
        let postgres: &[&PgEvent] = match pg_by_stream.get(stream_id.as_str()) {
            Some(events) => events.as_slice(),
            None => &[],
        };

        if sierra.len() != postgres.len() {
            mismatches.push(format!(
                "{stream_id}: SierraDB holds {} event(s), event_store.es_events holds {}",
                sierra.len(),
                postgres.len()
            ));
        }
        for (sierra_event, pg_event) in sierra.iter().zip(postgres.iter()) {
            if sierra_event.stream_version != pg_event.stream_version
                || sierra_event.event_id != pg_event.event_id
                || sierra_event.event_name != pg_event.event_type
            {
                mismatches.push(format!(
                    "{stream_id}: version {} differs (SierraDB {} {:?}, event_store {} {:?} {})",
                    sierra_event.stream_version,
                    sierra_event.event_id,
                    sierra_event.event_name,
                    pg_event.stream_version,
                    pg_event.event_id,
                    pg_event.event_type
                ));
                continue;
            }
            // Same event: the content the projectors replay must be identical.
            let translated = payload_json(&sierra_event.payload).with_context(|| {
                format!(
                    "translate payload of {} version {}",
                    sierra_event.stream_id, sierra_event.stream_version
                )
            })?;
            if translated != pg_event.payload {
                mismatches.push(format!(
                    "{stream_id}: version {} payload content differs\
                     (SierraDB CBOR translates to {} byte(s), event_store holds {} byte(s))",
                    sierra_event.stream_version,
                    translated.len(),
                    pg_event.payload.len()
                ));
            }
            if metadata_json(&sierra_event.metadata)? != pg_event.metadata {
                mismatches.push(format!(
                    "{stream_id}: version {} metadata differs",
                    sierra_event.stream_version
                ));
            }
            if recorded_at(sierra_event.timestamp_millis)? != pg_event.recorded_at {
                mismatches.push(format!(
                    "{stream_id}: version {} recorded_at differs (SierraDB {}, event_store {})",
                    sierra_event.stream_version,
                    recorded_at(sierra_event.timestamp_millis)?,
                    pg_event.recorded_at
                ));
            }
        }

        let highest = postgres
            .iter()
            .map(|event| event.stream_version)
            .max()
            .and_then(|version| i64::try_from(version).ok());
        match (highest, pg_streams.get(stream_id)) {
            (Some(highest), Some(stream)) if stream.current_version != highest => {
                mismatches.push(format!(
                    "{stream_id}: es_streams.current_version={} but the highest stored version is {highest}",
                    stream.current_version
                ));
            }
            (Some(highest), None) => {
                mismatches.push(format!(
                    "{stream_id}: {highest} version(s) stored without an es_streams row"
                ));
            }
            (None, Some(stream)) if stream.current_version >= 0 => {
                mismatches.push(format!(
                    "{stream_id}: es_streams row says current_version={} but holds no event",
                    stream.current_version
                ));
            }
            _ => {}
        }
    }

    let summary = format!(
        "{compared} domain stream(s) compared event by event (identity, payload, metadata, recorded_at)"
    );
    Ok(CheckOutcome::new(
        "event-store streams",
        summary,
        mismatches,
    ))
}

/// Check 2: `projection_audit.event_key` parity across all three sources.
async fn check_audit_event_keys(
    pool: &PgPool,
    sierra_events: &BTreeMap<String, Vec<SierraEvent>>,
    pg_events: &[PgEvent],
) -> anyhow::Result<CheckOutcome> {
    let mut mismatches = Vec::new();
    let mut compared_keys = 0usize;

    for category in AUDITED_CATEGORIES {
        let mut sierra_keys = BTreeSet::new();
        for (stream_id, events) in sierra_events {
            if stream_category(stream_id) != Some(category) {
                continue;
            }
            for event in events {
                sierra_keys.insert(audit_key_from_sierra(stream_id, category, event)?);
            }
        }
        let mut store_keys = BTreeSet::new();
        for event in pg_events.iter().filter(|event| event.category == category) {
            store_keys.insert(audit_key_from_pg(event, category)?);
        }
        // The live rows are normalized through the same domain event type as the
        // copied keys: an audit row written by an earlier projector build keeps
        // its old key (the writer uses ON CONFLICT DO NOTHING and the runtime
        // role can neither update nor delete the row), so a historical
        // `SceneCreated` key legitimately lacks the fields `serde` fills in
        // today. Normalizing both sides is what keeps such a row comparable.
        let live_raw = audit_event_keys(pool, category)
            .await
            .context("read projection_audit.event_key")?;
        let live_rows = live_raw.len();
        let mut live_keys: BTreeSet<String> = BTreeSet::new();
        for key in &live_raw {
            live_keys.insert(
                normalize_live_audit_key(category, key)
                    .with_context(|| format!("normalize projection_audit.event_key {key}"))?,
            );
        }
        if live_keys.len() != live_rows {
            mismatches.push(format!(
                "{category}: {live_rows} projection_audit row(s) normalize to only {} key(s) — \
                 duplicate audit rows for one event",
                live_keys.len()
            ));
        }

        compared_keys += store_keys.len();
        report_set_diff(
            &mut mismatches,
            &format!("{category}: SierraDB vs event_store"),
            &sierra_keys,
            &store_keys,
        );
        report_set_diff(
            &mut mismatches,
            &format!("{category}: event_store vs projection_audit"),
            &store_keys,
            &live_keys,
        );
    }

    let summary = format!(
        "{compared_keys} audit event_key(s) compared across {} audited categories",
        AUDITED_CATEGORIES.len()
    );
    Ok(CheckOutcome::new("audit event_key", summary, mismatches))
}

/// The `projection_audit.event_key` of one SierraDB event (derived from the
/// CBOR payload, exactly as the audit projector derives it from the decoded
/// event).
fn audit_key_from_sierra(
    stream_id: &str,
    category: &str,
    event: &SierraEvent,
) -> anyhow::Result<String> {
    let entity = entity_id(stream_id, category).ok_or_else(|| {
        anyhow::anyhow!("stream id {stream_id} does not carry the {category} prefix")
    })?;
    let value =
        audit_payload_value(category, PayloadSource::Cbor(&event.payload)).with_context(|| {
            format!(
                "decode {} version {}",
                event.stream_id, event.stream_version
            )
        })?;
    Ok(audit_event_key(category, entity, &event.event_name, &value))
}

/// The `projection_audit.event_key` of one stored event (derived from the JSON
/// payload bytes).
fn audit_key_from_pg(event: &PgEvent, category: &str) -> anyhow::Result<String> {
    let entity = entity_id(&event.stream_id, category).ok_or_else(|| {
        anyhow::anyhow!(
            "stream id {} does not carry the {category} prefix",
            event.stream_id
        )
    })?;
    let value =
        audit_payload_value(category, PayloadSource::Json(&event.payload)).with_context(|| {
            format!(
                "decode payload of {} version {}",
                event.stream_id, event.stream_version
            )
        })?;
    Ok(audit_event_key(category, entity, &event.event_type, &value))
}

/// Check 4: every domain and audit projector consumed the whole source log.
///
/// The stream ids are enumerated from the read model, so a projector that lags
/// behind the source means the enumeration is incomplete — the backfill would
/// copy a set of streams that is missing the ones its projection has not seen
/// yet, and the parity checks cannot notice because they enumerate the same
/// way. `sierradb_event_checkpoints.sequence` is the 0-based partition sequence
/// of the last event a projector handled, and `EPSEQ <partition>` is the
/// partition's current tail, so "caught up on that partition" is
/// `sequence >= tail`.
///
/// The partition set is the server's own (`HELLO` reports `num_partitions`), not
/// the union of the checkpoint rows: a partition no projector has handled yet
/// has no row, and deriving the set from rows would skip exactly the case this
/// check exists for. Every partition that holds an event must have a checkpoint
/// at or beyond its tail for every required projection.
async fn check_projector_catch_up(
    connection: &mut MultiplexedConnection,
    pool: &PgPool,
) -> anyhow::Result<CheckOutcome> {
    let checkpoints = projection_checkpoints(pool)
        .await
        .context("read sierradb_event_checkpoints")?;

    let mut by_projection: BTreeMap<(String, u16), i64> = BTreeMap::new();
    for (projection_id, partition_id, sequence) in checkpoints {
        let partition = u16::try_from(partition_id).with_context(|| {
            format!("sierradb_event_checkpoints holds partition id {partition_id}")
        })?;
        by_projection.insert((projection_id, partition), sequence);
    }

    let num_partitions = num_partitions(connection).await?;
    let mut tails: Vec<(u16, u64)> = Vec::new();
    for partition in 0..num_partitions {
        // `None` = the partition holds no event at all; nothing to catch up to.
        if let Some(tail) = partition_tail(connection, partition).await? {
            tails.push((partition, tail));
        }
    }

    let required = required_projection_ids();
    let mut mismatches = Vec::new();
    let mut compared = 0usize;
    let mut lagging = 0usize;
    for (partition, tail) in &tails {
        for projection_id in &required {
            compared += 1;
            let state = match by_projection.get(&(projection_id.clone(), *partition)) {
                Some(sequence) if u64::try_from(*sequence).is_ok_and(|s| s >= *tail) => Ok(()),
                Some(sequence) => Err(format!(
                    "projection {projection_id} partition {partition}: checkpoint sequence \
                     {sequence} is behind the source tail {tail}"
                )),
                None => Err(format!(
                    "projection {projection_id} partition {partition}: no checkpoint row \
                     (source tail {tail})"
                )),
            };
            if let Err(line) = state {
                lagging += 1;
                if mismatches.len() < SAMPLE_LIMIT {
                    mismatches.push(line);
                }
            }
        }
    }
    if lagging > mismatches.len() {
        mismatches.push(format!(
            "… and {} more lagging (projection, partition) pair(s)",
            lagging - mismatches.len()
        ));
    }

    let summary = format!(
        "{compared} checkpoint(s) of {} required projection(s) compared with {num_partitions} \
         SierraDB partition(s) ({} holding events)",
        required.len(),
        tails.len()
    );
    Ok(CheckOutcome::new("projector catch-up", summary, mismatches))
}

/// Normalizes one stored `projection_audit.event_key`
/// (`{entity_type}:{entity_id}:{event_type}:{payload}`) through the category's
/// domain event type, the same way [`audit_key_from_pg`] normalizes a copied
/// payload.
///
/// Keeps the stored `entity_type` / `entity_id` / `event_type` parts verbatim
/// and replaces only the payload with its normalized rendering. The payload is
/// the fourth field, so the split is on the first three colons (`splitn(4,
/// ':')`) — a payload may itself contain colons.
fn normalize_live_audit_key(category: &str, key: &str) -> anyhow::Result<String> {
    let mut parts = key.splitn(4, ':');
    let (Some(entity_type), Some(entity_id), Some(event_type), Some(payload)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        anyhow::bail!("event_key does not have four ':'-separated parts");
    };
    let value = audit_payload_value(category, PayloadSource::Json(payload.as_bytes()))?;
    Ok(audit_event_key(entity_type, entity_id, event_type, &value))
}

/// Check 3: the derived ADR-036 claims equal the stored claim rows.
async fn check_uniqueness_claims(
    pool: &PgPool,
    pg_events: &[PgEvent],
) -> anyhow::Result<CheckOutcome> {
    let mut derived: BTreeSet<String> = BTreeSet::new();
    for event in pg_events {
        if let Some(claim) = claim_from_event(&event.category, &event.event_type, &event.payload)
            .with_context(|| {
                format!(
                    "derive uniqueness claim from {} version {}",
                    event.stream_id, event.stream_version
                )
            })?
        {
            derived.insert(claim_triple(
                &claim.claim_key,
                claim.kind.as_str(),
                claim.aggregate_id,
            ));
        }
    }

    let rows = sqlx::query(
        r#"
        SELECT claim_key, claim_kind, aggregate_id
        FROM event_store.es_uniqueness_claims
        "#,
    )
    .fetch_all(pool)
    .await
    .context("read event_store.es_uniqueness_claims")?;
    let mut stored: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        let claim_key: String = row.try_get("claim_key")?;
        let claim_kind: String = row.try_get("claim_kind")?;
        let aggregate_id: Uuid = row.try_get("aggregate_id")?;
        stored.insert(claim_triple(&claim_key, &claim_kind, aggregate_id));
    }

    let mut mismatches = Vec::new();
    report_set_diff(
        &mut mismatches,
        "derived vs event_store.es_uniqueness_claims",
        &derived,
        &stored,
    );
    let summary = format!(
        "{} realized claim(s) derived from the event store, {} row(s) stored",
        derived.len(),
        stored.len()
    );
    Ok(CheckOutcome::new("uniqueness claims", summary, mismatches))
}

/// Check 4: no `reservation-*` stream or event exists in `event_store`.
async fn check_reservation_excluded(pool: &PgPool) -> anyhow::Result<CheckOutcome> {
    let streams: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM event_store.es_streams WHERE stream_id LIKE 'reservation-%'",
    )
    .fetch_one(pool)
    .await
    .context("count reservation streams")?;
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM event_store.es_events WHERE stream_id LIKE 'reservation-%'",
    )
    .fetch_one(pool)
    .await
    .context("count reservation events")?;

    let mut mismatches = Vec::new();
    if streams > 0 || events > 0 {
        mismatches.push(format!(
            "event_store holds {streams} reservation stream(s) and {events} reservation event(s); \
             reservation-* bookkeeping streams must never be copied (es_uniqueness_claims is \
             derived from the realized domain events instead)"
        ));
    }
    Ok(CheckOutcome::new(
        "reservation streams excluded",
        "0 reservation-* streams and events expected".to_string(),
        mismatches,
    ))
}

/// Check 5: `projection_*` row counts against the entities the backfilled
/// events imply.
async fn check_projection_rows(
    pool: &PgPool,
    pg_events: &[PgEvent],
) -> anyhow::Result<CheckOutcome> {
    let expected = expected_entity_counts(pg_events)?;
    let mut mismatches = Vec::new();
    let mut compared = 0usize;
    let mut skipped = Vec::new();

    for entry in &DOMAIN_CATEGORIES {
        if NOT_ROW_PER_STREAM.contains(&entry.category) {
            skipped.push(entry.category);
            continue;
        }
        let expected_rows = expected.get(entry.category).copied().unwrap_or_default();
        let actual_rows = projection_row_count(pool, entry.count_sql)
            .await
            .with_context(|| format!("count {}", entry.projection_table))?;
        compared += 1;
        if expected_rows != actual_rows {
            mismatches.push(format!(
                "{}: {actual_rows} row(s), but the event store implies {expected_rows} live \
                 entity row(s)",
                entry.projection_table
            ));
        }
    }

    let summary = format!(
        "{compared} entity-owned projection table(s) compared; not compared: {} (one row per \
         membership/grant, not per stream)",
        skipped.join(", ")
    );
    Ok(CheckOutcome::new(
        "projection row counts",
        summary,
        mismatches,
    ))
}

/// Live entity rows per category implied by the stored events.
///
/// A stream is a live entity when it carries one of its create events and none
/// of its delete events. `scene_shoot` additionally honours the cascades its
/// parent projectors spell out (issue #770 / ADR-042): a `SceneDeleted` or
/// `ShootingDayDeleted` removes the scene shoot rows of that scene / day.
fn expected_entity_counts(pg_events: &[PgEvent]) -> anyhow::Result<BTreeMap<&'static str, i64>> {
    let mut by_stream: BTreeMap<&str, Vec<&PgEvent>> = BTreeMap::new();
    for event in pg_events {
        if event.stream_id.starts_with(RESERVATION_PREFIX) {
            continue;
        }
        by_stream
            .entry(event.stream_id.as_str())
            .or_default()
            .push(event);
    }

    let mut alive_streams: BTreeSet<&str> = BTreeSet::new();
    let mut counts: BTreeMap<&'static str, i64> = BTreeMap::new();

    for rule in &ENTITY_RULES {
        if rule.category == "scene_shoot" {
            continue;
        }
        for (stream_id, events) in &by_stream {
            if stream_category(stream_id) != Some(rule.category) {
                continue;
            }
            if entity_alive(events, rule) {
                alive_streams.insert(*stream_id);
                *counts.entry(rule.category).or_default() += 1;
            }
        }
    }

    // `scene_shoot` after its parents, because the cascade needs their state.
    let scene_shoot_rule = ENTITY_RULES
        .iter()
        .find(|rule| rule.category == "scene_shoot")
        .ok_or_else(|| anyhow::anyhow!("entity rule table lost scene_shoot"))?;
    for (stream_id, events) in &by_stream {
        if stream_category(stream_id) != Some("scene_shoot") {
            continue;
        }
        if !entity_alive(events, scene_shoot_rule) {
            continue;
        }
        let Some(planned) = events
            .iter()
            .find(|event| event.event_type == "SceneShootPlanned")
        else {
            continue;
        };
        let (scene_id, shooting_day_id) = planned_target(planned)?;
        let scene_stream = format!("scene-{scene_id}");
        let day_stream = format!("shooting_day-{shooting_day_id}");
        if alive_streams.contains(scene_stream.as_str())
            && alive_streams.contains(day_stream.as_str())
        {
            *counts.entry("scene_shoot").or_default() += 1;
        }
    }

    Ok(counts)
}

/// Whether a stream currently represents a live entity.
fn entity_alive(events: &[&PgEvent], rule: &EntityRule) -> bool {
    let created = events
        .iter()
        .any(|event| rule.create_event_types.contains(&event.event_type.as_str()));
    let deleted = events
        .iter()
        .any(|event| rule.delete_event_types.contains(&event.event_type.as_str()));
    created && !deleted
}

/// The `(scene_id, shooting_day_id)` a `SceneShootPlanned` event names.
fn planned_target(event: &PgEvent) -> anyhow::Result<(Uuid, Uuid)> {
    let parsed: breakdown_core::scene_shoot::events::SceneShootEvent =
        serde_json::from_slice(&event.payload).with_context(|| {
            format!(
                "decode SceneShootPlanned of {} version {}",
                event.stream_id, event.stream_version
            )
        })?;
    match parsed {
        breakdown_core::scene_shoot::events::SceneShootEvent::SceneShootPlanned {
            scene_id,
            shooting_day_id,
            ..
        } => Ok((scene_id, shooting_day_id.0)),
        _ => anyhow::bail!(
            "{} version {} is not a SceneShootPlanned payload",
            event.stream_id,
            event.stream_version
        ),
    }
}

/// The domain category a canonical stream id belongs to, if any.
fn stream_category(stream_id: &str) -> Option<&'static str> {
    DOMAIN_CATEGORIES
        .iter()
        .map(|entry| entry.category)
        .find(|category| entity_id(stream_id, category).is_some())
}

/// One claim as a comparable `key|kind|aggregate` line.
fn claim_triple(claim_key: &str, claim_kind: &str, aggregate_id: Uuid) -> String {
    format!("{claim_key}|{claim_kind}|{aggregate_id}")
}

/// Records the symmetric difference of two sets, bounded to
/// [`SAMPLE_LIMIT`] samples per side.
fn report_set_diff(
    mismatches: &mut Vec<String>,
    label: &str,
    left: &BTreeSet<String>,
    right: &BTreeSet<String>,
) {
    let only_left: Vec<&String> = left.difference(right).collect();
    let only_right: Vec<&String> = right.difference(left).collect();
    if only_left.is_empty() && only_right.is_empty() {
        return;
    }
    mismatches.push(format!(
        "{label}: {} entr(y/ies) only on the left, {} only on the right ({} vs {} total)",
        only_left.len(),
        only_right.len(),
        left.len(),
        right.len()
    ));
    for entry in only_left.iter().take(SAMPLE_LIMIT) {
        mismatches.push(format!("{label}: left-only {}", sample(entry)));
    }
    if only_left.len() > SAMPLE_LIMIT {
        mismatches.push(format!(
            "{label}: … and {} more left-only entr(y/ies)",
            only_left.len() - SAMPLE_LIMIT
        ));
    }
    for entry in only_right.iter().take(SAMPLE_LIMIT) {
        mismatches.push(format!("{label}: right-only {}", sample(entry)));
    }
    if only_right.len() > SAMPLE_LIMIT {
        mismatches.push(format!(
            "{label}: … and {} more right-only entr(y/ies)",
            only_right.len() - SAMPLE_LIMIT
        ));
    }
}

/// Truncates a sample line so one event_key with a large payload cannot swamp
/// the report.
fn sample(entry: &str) -> String {
    const MAX_CHARS: usize = 120;
    if entry.chars().count() <= MAX_CHARS {
        return entry.to_string();
    }
    let head: String = entry.chars().take(MAX_CHARS).collect();
    format!("{head}…")
}

/// The aggregate a domain event depends on: the parent category and the parent
/// aggregate id the payload names.
///
/// Only references a payload actually carries are returned — the source records
/// no causation edges (`kameo_es`'s `caused_by` is never populated by the append
/// path), so the dependency knowledge comes from the domain's own foreign ids.
struct ParentRef {
    category: &'static str,
    id: String,
}

/// Extracts the parent aggregates one stored event references.
///
/// Returns an empty list for an event type without a known parent reference or
/// a payload that does not carry the field; the check then has nothing to
/// assert for that event.
fn parent_refs(event: &PgEvent) -> Vec<ParentRef> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&event.payload) else {
        return Vec::new();
    };
    // Domain events serialize as an externally tagged enum: `{ "<EventType>": {...} }`.
    let body = value.get(&event.event_type).unwrap_or(&value);
    let mut refs = Vec::new();
    let mut push = |category: &'static str, key: &str| {
        if let Some(id) = body.get(key).and_then(serde_json::Value::as_str) {
            refs.push(ParentRef {
                category,
                id: id.to_string(),
            });
        }
    };
    match (event.category.as_str(), event.event_type.as_str()) {
        ("block", "BlockCreated") => push("season", "season_id"),
        ("episode", "EpisodeCreated") => push("block", "block_id"),
        ("shooting_day", "ShootingDayCreated") => push("episode", "episode_id"),
        ("scene", "SceneCreated") => push("episode", "episode_id"),
        ("scene", "CharacterAssigned" | "CharacterRemoved") => push("character", "character_id"),
        ("scene", "ShootingDayScheduled" | "ShootingDayUnscheduled") => {
            push("shooting_day", "shooting_day_id");
        }
        ("scene", "OutfitBeatAdded" | "OutfitBeatUpdated") => {
            push("character", "character_id");
            push("outfit", "outfit_id");
        }
        ("scene", "OutfitBeatRemoved" | "OutfitBeatsCleared") => push("character", "character_id"),
        ("character", "CharacterCreated") => push("season", "season_id"),
        ("piece", "PieceCreated") => {
            push("season", "season_id");
            push("costume_category", "category_id");
        }
        ("piece", "PieceAddedToSeason" | "PieceRemovedFromSeason") => push("season", "season_id"),
        ("piece", "PieceCategorySet") => push("costume_category", "category_id"),
        ("piece", "PiecePhotoLinked" | "PiecePhotoUnlinked") => push("photo", "photo_id"),
        ("outfit", "OutfitCreated") => push("character", "character_id"),
        ("outfit", "OutfitVariantCreated") => {
            push("character", "character_id");
            push("outfit", "source_outfit_id");
        }
        ("outfit", "OutfitPieceAdded" | "OutfitPieceRemoved") => push("piece", "piece_id"),
        ("outfit", "OutfitPhotoLinked" | "OutfitPhotoUnlinked") => push("photo", "photo_id"),
        ("costume_category", "CostumeCategoryCreated") => push("season", "season_id"),
        ("scene_shoot", "SceneShootPlanned") => {
            push("scene", "scene_id");
            push("shooting_day", "shooting_day_id");
        }
        ("scene_shoot", "ContinuityPhotoLinked" | "ContinuityPhotoUnlinked") => {
            push("photo", "photo_id");
        }
        _ => {}
    }
    refs
}

/// Check 7: every cross-aggregate reference points forward in `global_position`.
///
/// SierraDB offers no cross-partition total order (see
/// [`crate::event_store_migration::backfill`]'s ordering docs), so the ordering
/// the backfill derives is a best effort: per-stream version order, the event
/// timestamp, and the per-partition append sequence. A frozen source cannot make
/// a *same-millisecond cross-partition* pair causally ordered — the source has
/// no order to preserve for it. What the verifier can do is refuse to call such
/// a copy clean: for every event whose payload names a parent aggregate that is
/// itself in `event_store`, the parent's create event must hold an **earlier**
/// `global_position` than the referencing event. A mismatch rejects an
/// inverted history before the cutover instead of letting the projectors
/// reconcile it silently.
fn check_dependency_order(pg_events: &[PgEvent]) -> CheckOutcome {
    let mut create_positions: BTreeMap<(&'static str, String), i64> = BTreeMap::new();
    for event in pg_events {
        for rule in &ENTITY_RULES {
            if rule.category != event.category
                || !rule.create_event_types.contains(&event.event_type.as_str())
            {
                continue;
            }
            let Some(id) = entity_id(&event.stream_id, rule.category) else {
                continue;
            };
            create_positions
                .entry((rule.category, id.to_string()))
                .or_insert(event.global_position);
        }
    }

    let mut mismatches = Vec::new();
    let mut compared = 0usize;
    for event in pg_events {
        for parent in parent_refs(event) {
            let Some(&parent_position) =
                create_positions.get(&(parent.category, parent.id.clone()))
            else {
                // The parent aggregate is not in the copy (a dangling reference,
                // which the parity check would already report if a stream
                // existed); nothing to compare.
                continue;
            };
            compared += 1;
            if parent_position > event.global_position {
                mismatches.push(format!(
                    "{} version {} ({}) references {} {} whose create event has \
                     global_position {parent_position}, later than this event's \
                     global_position {}",
                    event.stream_id,
                    event.stream_version,
                    event.event_type,
                    parent.category,
                    parent.id,
                    event.global_position
                ));
            }
        }
    }

    let summary = format!(
        "{compared} cross-aggregate reference(s) checked for parent-before-child global_position"
    );
    CheckOutcome::new("dependency order", summary, mismatches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg_event(
        global_position: i64,
        stream_id: &str,
        category: &str,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> PgEvent {
        PgEvent {
            global_position,
            event_id: Uuid::now_v7(),
            stream_id: stream_id.to_string(),
            stream_version: 1,
            category: category.to_string(),
            event_type: event_type.to_string(),
            payload: serde_json::to_vec(payload).expect("payload JSON"),
            metadata: serde_json::Value::Null,
            recorded_at: jiff::Timestamp::from_second(0).expect("epoch"),
        }
    }

    /// One row of the cross-aggregate reference matrix: the child event with
    /// the payload field that names the parent, the parent's category and the
    /// parent's create event type.
    struct ReferenceRow {
        category: &'static str,
        event_type: &'static str,
        field: &'static str,
        parent_category: &'static str,
        parent_create: &'static str,
    }

    /// Every reference [`parent_refs`] knows about, so the matrix cannot drift
    /// from the match arms.
    const REFERENCE_MATRIX: &[ReferenceRow] = &[
        ReferenceRow {
            category: "block",
            event_type: "BlockCreated",
            field: "season_id",
            parent_category: "season",
            parent_create: "SeasonCreated",
        },
        ReferenceRow {
            category: "episode",
            event_type: "EpisodeCreated",
            field: "block_id",
            parent_category: "block",
            parent_create: "BlockCreated",
        },
        ReferenceRow {
            category: "shooting_day",
            event_type: "ShootingDayCreated",
            field: "episode_id",
            parent_category: "episode",
            parent_create: "EpisodeCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "SceneCreated",
            field: "episode_id",
            parent_category: "episode",
            parent_create: "EpisodeCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "CharacterAssigned",
            field: "character_id",
            parent_category: "character",
            parent_create: "CharacterCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "CharacterRemoved",
            field: "character_id",
            parent_category: "character",
            parent_create: "CharacterCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "ShootingDayScheduled",
            field: "shooting_day_id",
            parent_category: "shooting_day",
            parent_create: "ShootingDayCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "ShootingDayUnscheduled",
            field: "shooting_day_id",
            parent_category: "shooting_day",
            parent_create: "ShootingDayCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "OutfitBeatAdded",
            field: "outfit_id",
            parent_category: "outfit",
            parent_create: "OutfitCreated",
        },
        ReferenceRow {
            category: "scene",
            event_type: "OutfitBeatRemoved",
            field: "character_id",
            parent_category: "character",
            parent_create: "CharacterCreated",
        },
        ReferenceRow {
            category: "character",
            event_type: "CharacterCreated",
            field: "season_id",
            parent_category: "season",
            parent_create: "SeasonCreated",
        },
        ReferenceRow {
            category: "piece",
            event_type: "PieceAddedToSeason",
            field: "season_id",
            parent_category: "season",
            parent_create: "SeasonCreated",
        },
        ReferenceRow {
            category: "piece",
            event_type: "PiecePhotoLinked",
            field: "photo_id",
            parent_category: "photo",
            parent_create: "PhotoUploaded",
        },
        ReferenceRow {
            category: "outfit",
            event_type: "OutfitCreated",
            field: "character_id",
            parent_category: "character",
            parent_create: "CharacterCreated",
        },
        ReferenceRow {
            category: "outfit",
            event_type: "OutfitPieceAdded",
            field: "piece_id",
            parent_category: "piece",
            parent_create: "PieceCreated",
        },
        ReferenceRow {
            category: "outfit",
            event_type: "OutfitPhotoLinked",
            field: "photo_id",
            parent_category: "photo",
            parent_create: "PhotoUploaded",
        },
        ReferenceRow {
            category: "costume_category",
            event_type: "CostumeCategoryCreated",
            field: "season_id",
            parent_category: "season",
            parent_create: "SeasonCreated",
        },
        ReferenceRow {
            category: "scene_shoot",
            event_type: "SceneShootPlanned",
            field: "scene_id",
            parent_category: "scene",
            parent_create: "SceneCreated",
        },
        ReferenceRow {
            category: "scene_shoot",
            event_type: "ContinuityPhotoLinked",
            field: "photo_id",
            parent_category: "photo",
            parent_create: "PhotoUploaded",
        },
    ];

    /// A live `projection_audit.event_key` written by an earlier projector
    /// build lacks the fields a current `serde` serialization adds; normalizing
    /// it through the domain event type makes it equal to the key derived from
    /// the copied payload.
    #[test]
    fn a_stored_audit_key_is_normalized_through_the_domain_event_type() {
        // Historical SceneCreated payload: no `source`, no `scene_score` /
        // `synopsis_score`, exactly what an old projector serialized.
        let stored_payload = serde_json::json!({
            "SceneCreated": {
                "id": Uuid::now_v7(),
                "episode_id": Uuid::now_v7(),
                "details": { "scene_number": 1, "is_schedule_set": false },
                "assigned_characters": [],
                "version": 0
            }
        });
        let stored_key = format!("scene:entity-id:SceneCreated:{stored_payload}");
        let normalized =
            normalize_live_audit_key("scene", &stored_key).expect("normalize a stored key");
        assert!(
            normalized.contains("\"source\":\"Manual\""),
            "the normalized key carries the serde default: {normalized}"
        );
        assert!(
            normalized.contains("\"scene_score\":null"),
            "the normalized key carries the score default: {normalized}"
        );
        assert!(
            normalized.starts_with("scene:entity-id:SceneCreated:"),
            "the stored identity parts are kept verbatim: {normalized}"
        );

        let event = pg_event(
            1,
            "scene-entity-id",
            "scene",
            "SceneCreated",
            &stored_payload,
        );
        assert_eq!(
            normalized,
            audit_key_from_pg(&event, "scene").expect("derive the copied key"),
            "the live key and the copied key normalize to the same value"
        );

        let error = normalize_live_audit_key("scene", "not-a-key")
            .expect_err("a key without four parts is refused");
        assert!(error.to_string().contains("four"), "{error}");
    }

    /// The matrix is the invariant: for every known reference a parent create
    /// event that lands **after** the referencing event must be reported, and
    /// the forward order must pass.
    #[test]
    fn every_known_reference_is_reported_when_it_is_inverted() {
        let parent_id = Uuid::now_v7();
        for row in REFERENCE_MATRIX {
            let parent_payload = serde_json::json!({ row.parent_create: { "id": parent_id } });
            let parent = pg_event(
                20,
                &format!("{}-{parent_id}", row.parent_category),
                row.parent_category,
                row.parent_create,
                &parent_payload,
            );
            let child_payload = serde_json::json!({ row.event_type: { row.field: parent_id } });
            let child = pg_event(
                10,
                &format!("{}-{}", row.category, Uuid::now_v7()),
                row.category,
                row.event_type,
                &child_payload,
            );

            let inverted = check_dependency_order(&[parent, child.clone()]);
            assert!(
                !inverted.passed(),
                "{}/{} referencing {} must fail when the parent create event is later",
                row.category,
                row.event_type,
                row.parent_category
            );
            assert!(
                inverted
                    .mismatches
                    .iter()
                    .any(|line| line.contains(row.event_type)),
                "the mismatch names the referencing event: {:?}",
                inverted.mismatches
            );

            let earlier_parent = pg_event(
                5,
                &format!("{}-{parent_id}", row.parent_category),
                row.parent_category,
                row.parent_create,
                &parent_payload,
            );
            let forward = check_dependency_order(&[child, earlier_parent]);
            assert!(
                forward.passed(),
                "{}/{} must pass in parent-before-child order: {:?}",
                row.category,
                row.event_type,
                forward.mismatches
            );
        }
    }
}
