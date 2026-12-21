// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3 (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Keep-list export and replay (issue #770, level `business`).
//!
//! The reset tooling wipes the PostgreSQL event store together with the
//! projections, so the configuration streams must survive the wipe:
//!
//! * the stream ids of the keep categories come from their projections,
//! * each stream is read back from `event_store.es_events` and captured as
//!   payload/metadata bytes plus the event name and version,
//! * after the wipe the events are appended again on the same stream id, in
//!   order, so a replayed history carries the same sequence and payloads.

use breakdown_core::es::{EventStore as _, ExpectedVersion, StoredEvent};
use breakdown_core::shared::EventMetadata;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::pg_event_store::PgEventStore;

use super::classification::{AggregateCategory, AggregateClass};

/// Format version of the export document — bump when the shape changes.
pub const EXPORT_FORMAT_VERSION: u32 = 1;

/// One event, captured verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedEvent {
    /// The event-store stream (`<category>-<uuid>`).
    pub stream_id: String,
    /// The store's event name (`SceneCreated`, `AiConfigCreated`, …).
    pub event_name: String,
    pub event_id: Uuid,
    pub stream_version: u64,
    /// Unix milliseconds of the event timestamp.
    pub timestamp_millis: u64,
    /// Canonical JSON payload bytes, hex-encoded so the document stays plain JSON.
    pub payload_hex: String,
    /// JSON metadata bytes, hex-encoded.
    pub metadata_hex: String,
}

/// All events of one keep-list stream, in stream order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedStream {
    pub stream_id: String,
    pub category: String,
    pub events: Vec<ExportedEvent>,
}

/// The keep-list export written to `<backup>/keep-list.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepListExport {
    pub format_version: u32,
    pub created_at: Timestamp,
    pub database_target: String,
    pub streams: Vec<ExportedStream>,
}

impl KeepListExport {
    pub fn event_count(&self) -> usize {
        self.streams.iter().map(|stream| stream.events.len()).sum()
    }

    /// Per-category stream/event counts, in registry order (issue #810).
    #[must_use]
    pub fn category_counts(&self) -> Vec<CategoryEventCount> {
        let mut counts = Vec::new();
        for category in keep_categories() {
            let streams: Vec<&ExportedStream> = self
                .streams
                .iter()
                .filter(|stream| stream.category == category.as_str())
                .collect();
            if streams.is_empty() {
                continue;
            }
            counts.push(CategoryEventCount {
                category,
                streams: streams.len(),
                events: streams.iter().map(|stream| stream.events.len()).sum(),
            });
        }
        counts
    }
}

/// One keep category's share of an export (issue #810).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategoryEventCount {
    pub category: AggregateCategory,
    pub streams: usize,
    pub events: usize,
}

/// Keep categories, in registry order.
pub fn keep_categories() -> impl Iterator<Item = AggregateCategory> {
    AggregateCategory::ALL
        .into_iter()
        .filter(|category| category.class() == AggregateClass::Keep)
}

/// Static `SELECT <entity id>` statement for a keep category's projection
/// table.
///
/// The selected column must be the aggregate's **entity id**, because the
/// stream id is `<category>-<entity id>` — not necessarily a column called `id`:
/// the `membership` aggregate is keyed by its **block id**
/// (`projection_membership` has the composite PK `(block_id, user_id)` and no
/// `id` column at all), so it selects the distinct block ids.
pub const fn keep_id_sql(category: AggregateCategory) -> Option<&'static str> {
    match category {
        AggregateCategory::AiConfig => Some("SELECT id FROM ai_import.projection_ai_config"),
        AggregateCategory::Settings => Some("SELECT id FROM projection_settings"),
        AggregateCategory::Membership => {
            Some("SELECT DISTINCT block_id FROM projection_membership")
        }
        AggregateCategory::ProjectMembership => {
            Some("SELECT DISTINCT project_id FROM projection_project_membership")
        }
        _ => None,
    }
}

/// Builds the canonical stream id (`category-id`).
#[must_use]
pub fn stream_id(category: AggregateCategory, id: Uuid) -> String {
    format!("{}-{}", category.as_str(), id)
}

/// Refuses an export that would silently drop a non-empty keep category.
pub fn ensure_streams_resolved(
    category: AggregateCategory,
    projection_rows: i64,
    resolved_streams: usize,
) -> Result<(), anyhow::Error> {
    if projection_rows > 0 && resolved_streams == 0 {
        return Err(anyhow::anyhow!(
            "refusing to export the keep list: {} holds {} row(s) but no event stream could be \
             resolved from {} — fix `keep_id_sql` before wiping",
            category.projection_table(),
            projection_rows,
            category.as_str()
        ));
    }
    Ok(())
}

/// Refuses an export in which a keep **category** holds projection rows but its
/// streams carry **no events** (issue #810).
pub fn ensure_events_exported(
    export: &KeepListExport,
    keep_rows: &[(AggregateCategory, i64)],
    allow_empty_keep_list: bool,
) -> Result<(), anyhow::Error> {
    if allow_empty_keep_list {
        return Ok(());
    }
    let mut eventless = Vec::new();
    for (category, rows) in keep_rows {
        if *rows <= 0 {
            continue;
        }
        let events: usize = export
            .streams
            .iter()
            .filter(|stream| stream.category == category.as_str())
            .map(|stream| stream.events.len())
            .sum();
        if events == 0 {
            eventless.push(format!("{}: {rows} row(s) / 0 events", category.as_str()));
        }
    }
    if eventless.is_empty() {
        return Ok(());
    }
    Err(anyhow::anyhow!(
        "refusing to export the keep list: the event store returned no events for keep \
         categor(y/ies) that still hold projection rows ({}). The event store is already empty \
         and the configuration exists in the read model only — exporting it and replaying it later \
         would silently destroy the configuration. Re-create the configuration, restore an earlier \
         backups/reset-*/keep-list.json into a fresh store, or pass --allow-empty-keep-list if the \
         configuration is meant to be gone",
        eventless.join(", ")
    ))
}

/// Reads every keep-list stream into an export document.
pub async fn export_keep_list(
    pool: &PgPool,
    database_target: &str,
    allow_empty_keep_list: bool,
) -> Result<KeepListExport, anyhow::Error> {
    let mut streams = Vec::new();
    let mut keep_rows: Vec<(AggregateCategory, i64)> = Vec::new();
    for category in keep_categories() {
        let sql = keep_id_sql(category).ok_or_else(|| {
            anyhow::anyhow!("keep category {} has no id query", category.as_str())
        })?;
        let ids: Vec<Uuid> = sqlx::query_scalar(sql).fetch_all(pool).await?;
        let rows: i64 = sqlx::query_scalar(category.count_sql())
            .fetch_one(pool)
            .await?;
        ensure_streams_resolved(category, rows, ids.len())?;
        keep_rows.push((category, rows));
        for id in ids {
            let stream = stream_id(category, id);
            let events = read_stream(pool, &stream).await?;
            tracing::info!(
                category = category.as_str(),
                stream = %stream,
                events = events.len(),
                "exported keep-list stream"
            );
            streams.push(ExportedStream {
                stream_id: stream,
                category: category.as_str().to_string(),
                events,
            });
        }
    }
    let export = KeepListExport {
        format_version: EXPORT_FORMAT_VERSION,
        created_at: Timestamp::now(),
        database_target: database_target.to_string(),
        streams,
    };
    ensure_events_exported(&export, &keep_rows, allow_empty_keep_list)?;
    Ok(export)
}

/// The keep stream ids the projections currently resolve to (issue #810).
pub async fn current_keep_streams(pool: &PgPool) -> Result<Vec<String>, anyhow::Error> {
    let mut streams = Vec::new();
    for category in keep_categories() {
        let sql = keep_id_sql(category).ok_or_else(|| {
            anyhow::anyhow!("keep category {} has no id query", category.as_str())
        })?;
        let ids: Vec<Uuid> = sqlx::query_scalar(sql).fetch_all(pool).await?;
        for id in ids {
            streams.push(stream_id(category, id));
        }
    }
    Ok(streams)
}

/// Reads one stream in stream order.
pub async fn read_stream(
    pool: &PgPool,
    stream_id: &str,
) -> Result<Vec<ExportedEvent>, anyhow::Error> {
    let store = PgEventStore::new(pool.clone());
    let stored = store
        .read_stream(stream_id)
        .await
        .map_err(|error| anyhow::anyhow!("read stream {stream_id}: {error}"))?;
    stored
        .into_iter()
        .map(|event| exported_event_from_stored(&event))
        .collect()
}

fn exported_event_from_stored(event: &StoredEvent) -> Result<ExportedEvent, anyhow::Error> {
    let metadata = serde_json::to_vec(&event.metadata)
        .map_err(|error| anyhow::anyhow!("serialize metadata for {}: {error}", event.stream_id))?;
    Ok(ExportedEvent {
        stream_id: event.stream_id.clone(),
        event_name: event.event_type.clone(),
        event_id: event.event_id,
        stream_version: event.stream_version,
        timestamp_millis: u64::try_from(event.recorded_at.as_millisecond()).unwrap_or(0),
        payload_hex: to_hex(&event.payload),
        metadata_hex: to_hex(&metadata),
    })
}

/// Replays an export into the event store, one event at a time.
///
/// Returns the number of appended events. Expected versions are derived from
/// the exported stream version, so a replay into a store that is **not** empty
/// fails loudly with a version conflict instead of silently duplicating
/// history.
pub async fn replay_keep_list(
    pool: &PgPool,
    export: &KeepListExport,
) -> Result<usize, anyhow::Error> {
    if export.format_version != EXPORT_FORMAT_VERSION {
        return Err(anyhow::anyhow!(
            "keep-list export has format version {} but this binary replays version {}",
            export.format_version,
            EXPORT_FORMAT_VERSION
        ));
    }
    let store = PgEventStore::new(pool.clone());
    let mut appended = 0usize;
    for stream in &export.streams {
        if stream.events.is_empty() {
            continue;
        }
        for event in &stream.events {
            let payload = from_hex(&event.payload_hex)?;
            let metadata = if event.metadata_hex.is_empty() {
                EventMetadata::default()
            } else {
                let bytes = from_hex(&event.metadata_hex)?;
                serde_json::from_slice::<EventMetadata>(&bytes).map_err(|error| {
                    anyhow::anyhow!(
                        "decode metadata of {}/{}: {error}",
                        stream.stream_id,
                        event.stream_version
                    )
                })?
            };
            let expected = match event.stream_version {
                0 => ExpectedVersion::Empty,
                version => ExpectedVersion::Exact(version - 1),
            };
            store
                .append_to_stream(
                    &stream.stream_id,
                    &stream.category,
                    expected,
                    &[(event.event_name.clone(), payload)],
                    &metadata,
                )
                .await
                .map_err(|error| {
                    anyhow::anyhow!(
                        "append {} v{} failed: {error} — the replay needs an EMPTY event store \
                         (version conflicts reject a stream that already has events)",
                        stream.stream_id,
                        event.stream_version
                    )
                })?;
            appended += 1;
        }
        tracing::info!(
            stream = %stream.stream_id,
            events = stream.events.len(),
            "replayed keep-list stream"
        );
    }
    Ok(appended)
}

/// `ai_model_pricing` rows as JSON — exported for the backup, deliberately not
/// deleted (the cost snapshot depends on them).
pub async fn export_pricing(pool: &PgPool) -> Result<Vec<serde_json::Value>, anyhow::Error> {
    let rows: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT to_jsonb(t) FROM ai_import.ai_model_pricing t")
            .fetch_all(pool)
            .await?;
    Ok(rows)
}

/// Restores pricing rows from a backup (only used when the table came up empty).
pub async fn restore_pricing(
    pool: &PgPool,
    rows: &[serde_json::Value],
) -> Result<u64, anyhow::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let document = serde_json::Value::Array(rows.to_vec());
    let restored = sqlx::query(
        r#"
        INSERT INTO ai_import.ai_model_pricing
        SELECT * FROM jsonb_populate_recordset(NULL::ai_import.ai_model_pricing, $1::jsonb)
        ON CONFLICT DO NOTHING
        "#,
    )
    .bind(document)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(restored)
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn from_hex(text: &str) -> Result<Vec<u8>, anyhow::Error> {
    if !text.len().is_multiple_of(2) {
        return Err(anyhow::anyhow!("hex payload has an odd length"));
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let raw = text.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        let high = hex_digit(raw[index])?;
        let low = hex_digit(raw[index + 1])?;
        bytes.push(high * 16 + low);
        index += 2;
    }
    Ok(bytes)
}

fn hex_digit(byte: u8) -> Result<u8, anyhow::Error> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        other => Err(anyhow::anyhow!(
            "invalid hex digit {:?} in payload",
            other as char
        )),
    }
}

/// Wall-clock helper shared with the backup manifest.
#[must_use]
pub fn unix_millis(instant: SystemTime) -> u64 {
    instant
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Unix milliseconds from a duration since the epoch (kept for callers that
/// restore exported timestamps).
#[must_use]
pub fn millis_since_epoch(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_payloads() {
        for bytes in [
            Vec::new(),
            vec![0u8],
            vec![0, 255, 16, 127],
            (0u8..=255).collect::<Vec<_>>(),
        ] {
            let encoded = to_hex(&bytes);
            assert_eq!(from_hex(&encoded).unwrap(), bytes);
        }
    }

    #[test]
    fn hex_rejects_malformed_input() {
        assert!(from_hex("abc").is_err());
        assert!(from_hex("zz").is_err());
    }

    #[test]
    fn keep_categories_are_the_configuration_set() {
        let categories: Vec<&str> = keep_categories()
            .map(super::super::classification::AggregateCategory::as_str)
            .collect();
        assert_eq!(
            categories,
            vec!["ai_config", "settings", "membership", "project_membership"]
        );
    }

    #[test]
    fn only_keep_categories_have_id_queries() {
        for category in AggregateCategory::ALL {
            match category.class() {
                AggregateClass::Keep => {
                    assert!(keep_id_sql(category).is_some());
                }
                AggregateClass::Reset => {
                    assert!(keep_id_sql(category).is_none());
                }
            }
        }
    }

    #[test]
    fn membership_keep_ids_are_block_ids() {
        let sql =
            keep_id_sql(AggregateCategory::Membership).expect("membership is a keep category");
        assert!(sql.contains("block_id"));
        assert!(sql.contains("DISTINCT"));
        assert!(!sql.contains("SELECT id "));
    }

    #[test]
    fn project_membership_keep_ids_are_project_ids() {
        let sql = keep_id_sql(AggregateCategory::ProjectMembership)
            .expect("project_membership is a keep category");
        assert!(sql.contains("project_id"));
        assert!(sql.contains("DISTINCT"));
        assert!(!sql.contains("SELECT id "));
    }

    #[test]
    fn a_keep_category_with_rows_but_no_streams_refuses() {
        let error =
            ensure_streams_resolved(AggregateCategory::Settings, 1, 0).expect_err("must refuse");
        let message = error.to_string();
        assert!(message.contains("refusing to export"));
        assert!(message.contains("projection_settings"));
        assert!(ensure_streams_resolved(AggregateCategory::Settings, 1, 1).is_ok());
        assert!(ensure_streams_resolved(AggregateCategory::Settings, 0, 0).is_ok());
    }

    const EMPTY_KEEP_LIST_FIXTURE: &str = include_str!("fixtures/keep-list-empty-events.json");

    fn export_with_streams(streams: Vec<ExportedStream>) -> KeepListExport {
        KeepListExport {
            format_version: EXPORT_FORMAT_VERSION,
            created_at: Timestamp::now(),
            database_target: "localhost/breakdown".to_string(),
            streams,
        }
    }

    fn single_event_stream(category: AggregateCategory) -> ExportedStream {
        let id = Uuid::now_v7();
        ExportedStream {
            stream_id: stream_id(category, id),
            category: category.as_str().to_string(),
            events: vec![ExportedEvent {
                stream_id: stream_id(category, id),
                event_name: "KeepEvent".to_string(),
                event_id: Uuid::now_v7(),
                stream_version: 0,
                timestamp_millis: 1_700_000_000_000,
                payload_hex: String::new(),
                metadata_hex: String::new(),
            }],
        }
    }

    #[test]
    fn an_export_without_events_refuses_while_the_projections_hold_rows() {
        let export = export_with_streams(vec![ExportedStream {
            stream_id: "ai_config-0199a0c0-0000-7000-8000-000000000000".to_string(),
            category: "ai_config".to_string(),
            events: Vec::new(),
        }]);
        assert_eq!(export.event_count(), 0);

        let ai_config = [(AggregateCategory::AiConfig, 1)];
        let error = ensure_events_exported(&export, &ai_config, false).expect_err("must refuse");
        let message = error.to_string();
        assert!(message.contains("refusing to export"), "{message}");
        assert!(
            message.contains("ai_config: 1 row(s) / 0 events"),
            "{message}"
        );
        assert!(message.contains("--allow-empty-keep-list"), "{message}");
        assert!(ensure_events_exported(&export, &ai_config, true).is_ok());
        assert!(
            ensure_events_exported(&export, &[(AggregateCategory::AiConfig, 0)], false).is_ok()
        );
        let real = export_with_streams(vec![single_event_stream(AggregateCategory::Settings)]);
        assert!(ensure_events_exported(&real, &[(AggregateCategory::Settings, 1)], false).is_ok());
    }

    #[test]
    fn an_eventless_keep_category_is_refused_even_when_another_one_has_events() {
        let export = export_with_streams(vec![single_event_stream(AggregateCategory::Settings)]);
        assert_eq!(export.event_count(), 1);
        let keep = [
            (AggregateCategory::AiConfig, 1),
            (AggregateCategory::Settings, 1),
        ];

        let error = ensure_events_exported(&export, &keep, false).expect_err("must refuse");
        let message = error.to_string();
        assert!(
            message.contains("ai_config: 1 row(s) / 0 events"),
            "{message}"
        );
        assert!(!message.contains("settings:"), "{message}");

        let healthy = export_with_streams(vec![
            single_event_stream(AggregateCategory::AiConfig),
            single_event_stream(AggregateCategory::Settings),
        ]);
        assert!(ensure_events_exported(&healthy, &keep, false).is_ok());
    }

    #[test]
    fn the_historical_empty_export_is_refused() {
        let export: KeepListExport =
            serde_json::from_str(EMPTY_KEEP_LIST_FIXTURE).expect("fixture parses");
        assert_eq!(export.streams.len(), 10);
        assert_eq!(export.event_count(), 0);
        assert!(
            ensure_events_exported(&export, &[(AggregateCategory::AiConfig, 1)], false).is_err()
        );
        assert!(ensure_events_exported(&export, &[(AggregateCategory::AiConfig, 1)], true).is_ok());

        let counts = export.category_counts();
        let ai_config = counts
            .iter()
            .find(|count| count.category == AggregateCategory::AiConfig)
            .expect("ai_config is in the fixture");
        assert_eq!(ai_config.streams, 1);
        assert_eq!(ai_config.events, 0);
        let membership = counts
            .iter()
            .find(|count| count.category == AggregateCategory::Membership)
            .expect("membership is in the fixture");
        assert_eq!(membership.streams, 8);
    }

    #[test]
    fn category_counts_summarize_streams_and_events_in_registry_order() {
        let export = export_with_streams(vec![
            single_event_stream(AggregateCategory::Settings),
            single_event_stream(AggregateCategory::Membership),
            single_event_stream(AggregateCategory::Membership),
        ]);
        let counts = export.category_counts();
        let rendered: Vec<(&str, usize, usize)> = counts
            .iter()
            .map(|count| (count.category.as_str(), count.streams, count.events))
            .collect();
        assert_eq!(
            rendered,
            vec![("settings", 1, 1), ("membership", 2, 2)],
            "registry order, one entry per present category"
        );
    }

    #[test]
    fn stream_id_follows_the_entity_convention() {
        let id = Uuid::now_v7();
        assert_eq!(
            stream_id(AggregateCategory::AiConfig, id),
            format!("ai_config-{id}")
        );
        assert_eq!(
            stream_id(AggregateCategory::Membership, id),
            format!("membership-{id}")
        );
    }

    #[test]
    fn export_document_round_trips_through_json() {
        let export = KeepListExport {
            format_version: EXPORT_FORMAT_VERSION,
            created_at: Timestamp::now(),
            database_target: "localhost/breakdown".to_string(),
            streams: vec![ExportedStream {
                stream_id: "ai_config-0199a0c0-0000-7000-8000-000000000000".to_string(),
                category: "ai_config".to_string(),
                events: vec![ExportedEvent {
                    stream_id: "ai_config-0199a0c0-0000-7000-8000-000000000000".to_string(),
                    event_name: "AiConfigCreated".to_string(),
                    event_id: Uuid::now_v7(),
                    stream_version: 0,
                    timestamp_millis: 1_700_000_000_000,
                    payload_hex: "deadbeef".to_string(),
                    metadata_hex: String::new(),
                }],
            }],
        };
        let json = serde_json::to_string(&export).unwrap();
        let parsed: KeepListExport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, export);
        assert_eq!(parsed.event_count(), 1);
    }
}
