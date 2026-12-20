// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! `migrate_event_store verify` — the parity verifier (ADR-044 §5, issue #1146).
//!
//! Five checks, all read-only:
//!
//! 1. **event-store streams** — for every domain stream, SierraDB (`ESCAN`) and
//!    `event_store.es_events` carry the same event count, the same
//!    `stream_version` sequence, the same `event_id` per version and the same
//!    event type per version, and `event_store.es_streams.current_version`
//!    matches the highest stored version.
//! 2. **audit event_key** — the `projection_audit.event_key` sets derived from
//!    the SierraDB CBOR payloads, derived from the `event_store` JSON payloads,
//!    and stored in the live `projection_audit` table are equal per audited
//!    category. The key embeds the re-serialized payload, so this is a
//!    checksum over the CBOR → JSON translation *and* over the read model.
//! 3. **uniqueness claims** — the ADR-036 claims derived from the realized
//!    create/plan events in `event_store.es_events` equal the rows of
//!    `event_store.es_uniqueness_claims` (exact key, kind and aggregate id).
//! 4. **reservation streams excluded** — no `reservation-*` stream or event
//!    was copied into `event_store`.
//! 5. **projection row counts** — each entity-owned `projection_*` table holds
//!    exactly the rows the backfilled events imply (one live entity per stream
//!    that carries its create event and no delete event; the spelled-out
//!    `SceneShoot` cascades included). The two membership tables are
//!    deliberately **not** compared: they hold one row per membership/grant,
//!    not one row per stream.
//!
//! Any mismatch is reported with a bounded sample and makes
//! [`VerifyReport::is_clean`] false; the CLI turns that into exit code `1`.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context as _;
use redis::aio::MultiplexedConnection;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::event_store_migration::sierra::{
    SierraEvent, audit_event_key, entity_id, payload_value, read_stream,
};
use crate::event_store_migration::{AUDITED_CATEGORIES, claim_from_event};
use crate::queries::event_store_migration::{
    DOMAIN_CATEGORIES, audit_event_keys, domain_stream_ids, projection_row_count,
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
struct PgEvent {
    event_id: Uuid,
    stream_id: String,
    stream_version: u64,
    category: String,
    event_type: String,
    payload: Vec<u8>,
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

/// Runs all five checks against the live stores.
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
        check_stream_parity(&stream_ids, &sierra_events, &pg_streams, &pg_events),
        check_audit_event_keys(pool, &sierra_events, &pg_events).await?,
        check_uniqueness_claims(pool, &pg_events).await?,
        check_reservation_excluded(pool).await?,
        check_projection_rows(pool, &pg_events).await?,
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
        SELECT event_id, stream_id, stream_version, category, event_type, payload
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
            event_id: row.try_get("event_id")?,
            stream_id: row.try_get("stream_id")?,
            stream_version,
            category: row.try_get("category")?,
            event_type: row.try_get("event_type")?,
            payload: row.try_get("payload")?,
        });
    }
    Ok(events)
}

/// Check 1: per-stream event parity between SierraDB and `event_store`.
fn check_stream_parity(
    stream_ids: &BTreeSet<String>,
    sierra_events: &BTreeMap<String, Vec<SierraEvent>>,
    pg_streams: &BTreeMap<String, PgStream>,
    pg_events: &[PgEvent],
) -> CheckOutcome {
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

    let summary = format!("{compared} domain stream(s) compared event by event");
    CheckOutcome::new("event-store streams", summary, mismatches)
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
        let live_keys: BTreeSet<String> = audit_event_keys(pool, category)
            .await
            .context("read projection_audit.event_key")?
            .into_iter()
            .collect();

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
    let value = payload_value(&event.payload).with_context(|| {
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
    let value: serde_json::Value = serde_json::from_slice(&event.payload).with_context(|| {
        format!(
            "decode payload of {} version {}",
            event.stream_id, event.stream_version
        )
    })?;
    Ok(audit_event_key(category, entity, &event.event_type, &value))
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
