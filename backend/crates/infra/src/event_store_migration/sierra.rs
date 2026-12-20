// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! SierraDB read side of the event-store migration (ADR-044, issue #1146).
//!
//! SierraDB stores every event as **CBOR** (ciborium) payload and metadata
//! bytes; the PostgreSQL event store of ADR-044 stores `payload` as UTF-8 JSON
//! object bytes and `metadata` as a `JSONB` value. A backfill therefore has to
//! translate, and the translation is the one place where a silent mistake would
//! corrupt history — so every failure is a hard error that names the stream and
//! stream version, never a skipped event.
//!
//! The audit `event_key` (`{entity_type}:{entity_id}:{event_type}:{payload}`)
//! is derived here from *both* representations, which is what [`super::verify`]
//! compares: it is a checksum over the payload, so equal key sets prove the
//! CBOR → JSON translation preserved the value set (and the key order
//! `serde_json::Value` renders objects in).

use std::time::UNIX_EPOCH;

use anyhow::{Context as _, anyhow, bail};
use jiff::Timestamp;
use redis::aio::MultiplexedConnection;
use sierradb_client::{AsyncTypedCommands, SierraError};
use uuid::Uuid;

use breakdown_core::shared::EventMetadata;

/// `ESCAN` page size, matching [`crate::dev_reset::events`].
const SCAN_PAGE_SIZE: u64 = 500;

/// One event as SierraDB stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SierraEvent {
    pub stream_id: String,
    pub event_name: String,
    pub event_id: Uuid,
    pub stream_version: u64,
    /// Server-assigned partition of the stream (derived from the stream id).
    pub partition_id: u16,
    /// Server-assigned monotonic, gapless append sequence **within**
    /// `partition_id`. SierraDB documents it as the total order of a partition,
    /// regardless of which stream an event belongs to, so it is the
    /// source-authoritative order wherever it applies.
    pub partition_sequence: u64,
    pub timestamp_millis: u64,
    /// CBOR payload bytes.
    pub payload: Vec<u8>,
    /// CBOR metadata bytes; empty when the command carried no metadata.
    pub metadata: Vec<u8>,
}

/// Reads one stream verbatim (`ESCAN` in pages, in stream order).
///
/// # Errors
/// Any SierraDB error, or a timestamp before the Unix epoch.
pub async fn read_stream(
    connection: &mut MultiplexedConnection,
    stream_id: &str,
) -> anyhow::Result<Vec<SierraEvent>> {
    let mut events = Vec::new();
    let mut from_version = 0u64;
    loop {
        let batch = connection
            .escan(stream_id, from_version, None, Some(SCAN_PAGE_SIZE))
            .await
            .map_err(SierraError::from)
            .map_err(|error| anyhow!("ESCAN {stream_id}: {error}"))?;
        let last = batch.events.last().map(|event| event.stream_version);
        for event in batch.events {
            let timestamp_millis = event
                .timestamp
                .duration_since(UNIX_EPOCH)
                .map_err(|error| {
                    anyhow!(
                        "ESCAN {stream_id} version {}: timestamp before the Unix epoch: {error}",
                        event.stream_version
                    )
                })?
                .as_millis();
            let timestamp_millis = u64::try_from(timestamp_millis).with_context(|| {
                format!(
                    "ESCAN {stream_id} version {}: timestamp out of range",
                    event.stream_version
                )
            })?;
            events.push(SierraEvent {
                stream_id: event.stream_id,
                event_name: event.event_name,
                event_id: event.event_id,
                stream_version: event.stream_version,
                partition_id: event.partition_id,
                partition_sequence: event.partition_sequence,
                timestamp_millis,
                payload: event.payload,
                metadata: event.metadata,
            });
        }
        if !batch.has_more {
            return Ok(events);
        }
        match last {
            Some(version) => from_version = version + 1,
            None => return Ok(events),
        }
    }
}

/// The number of partitions the SierraDB server was started with (`HELLO`
/// reports `num_partitions`).
///
/// This is the independent partition set the catch-up gate iterates: checkpoint
/// rows alone cannot name a partition whose events no projector has handled yet.
///
/// # Errors
/// Any SierraDB error.
pub async fn num_partitions(connection: &mut MultiplexedConnection) -> anyhow::Result<u16> {
    connection
        .hello(HELLO_PROTOCOL_VERSION)
        .await
        .map_err(SierraError::from)
        .map(|hello| hello.num_partitions)
        .map_err(|error| anyhow!("HELLO: {error}"))
}

/// Protocol version the pinned SierraDB 0.3.1 server expects (`HELLO 3`).
const HELLO_PROTOCOL_VERSION: u32 = 3;

/// The last event sequence of one SierraDB partition (`EPSEQ`), or `None` when
/// the partition holds no event.
///
/// Sequences are 0-based and `sierradb_event_checkpoints.sequence` stores the
/// sequence of the last event a projector **handled**, so a projector is caught
/// up on a partition exactly when its checkpoint is `>=` this tail (the
/// `kameo_es` live transition compares the same two numbers).
///
/// # Errors
/// Any SierraDB error.
pub async fn partition_tail(
    connection: &mut MultiplexedConnection,
    partition_id: u16,
) -> anyhow::Result<Option<u64>> {
    connection
        .epseq_by_id(partition_id)
        .await
        .map_err(SierraError::from)
        .map_err(|error| anyhow!("EPSEQ {partition_id}: {error}"))
}

/// Converts a SierraDB CBOR payload into the JSON object bytes the PostgreSQL
/// event store persists.
///
/// The value is deserialized into a [`serde_json::Value`] and re-serialized,
/// so the stored bytes are canonical JSON (object keys sorted, the same
/// rendering `serde_json::Value` prints inside `projection_audit.event_key`).
pub fn payload_json(payload: &[u8]) -> anyhow::Result<Vec<u8>> {
    let value = payload_value(payload)?;
    serde_json::to_vec(&value).map_err(|error| anyhow!("re-serialize payload as JSON: {error}"))
}

/// The JSON value a SierraDB CBOR payload encodes.
///
/// The value must be a JSON **object** — `event_store.es_events.payload`
/// carries the `es_events_payload_is_json_object` CHECK constraint.
///
/// # Why this is not a plain `ciborium → serde_json::Value` deserialize
///
/// SierraDB payloads are **compact-CBOR** encodings of the domain events, and
/// `serde` only renders a UUID as a string in *human-readable* formats. In CBOR
/// every `Uuid` is therefore a 16-byte CBOR **byte string**, which
/// `serde_json::Value` cannot represent at all (`invalid type: byte array`).
/// The canonical JSON wire form the PostgreSQL event store holds — and the form
/// `projection_audit.event_key` is derived from — has those UUIDs as lowercase
/// hyphenated strings, so [`cbor_to_json`] renders exactly the 16-byte case that
/// way. Every other byte string is rejected: the domain events carry no
/// arbitrary binary payload, so a different length means a new event field type
/// the translation does not understand, and guessing would corrupt history.
pub fn payload_value(payload: &[u8]) -> anyhow::Result<serde_json::Value> {
    let value: ciborium::Value = ciborium::from_reader(payload)
        .map_err(|error| anyhow!("CBOR payload is not decodable: {error}"))?;
    let json = cbor_to_json(&value)?;
    if !json.is_object() {
        bail!("CBOR payload does not encode a JSON object (got {json})");
    }
    Ok(json)
}

/// Recursively renders a CBOR value as the JSON value of the same wire shape.
///
/// Besides the type mapping, the one lossy-looking step is deliberate: a
/// 16-byte byte string is a `serde`-compact UUID and becomes its canonical
/// hyphenated string ([`Uuid::from_slice`]). Any other byte string is an error.
fn cbor_to_json(value: &ciborium::Value) -> anyhow::Result<serde_json::Value> {
    use ciborium::Value as Cbor;
    Ok(match value {
        Cbor::Null => serde_json::Value::Null,
        Cbor::Bool(flag) => serde_json::Value::Bool(*flag),
        Cbor::Integer(integer) => {
            let wide = i128::from(*integer);
            if let Ok(unsigned) = u64::try_from(wide) {
                serde_json::Value::Number(unsigned.into())
            } else if let Ok(signed) = i64::try_from(wide) {
                serde_json::Value::Number(signed.into())
            } else {
                bail!("CBOR integer {wide} is outside the JSON number range");
            }
        }
        Cbor::Float(float) => serde_json::Number::from_f64(*float)
            .map(serde_json::Value::Number)
            .ok_or_else(|| anyhow!("CBOR float {float} has no JSON representation"))?,
        Cbor::Bytes(bytes) => {
            if bytes.len() != 16 {
                bail!(
                    "CBOR byte string of {} byte(s) has no JSON rendering (only 16-byte UUIDs are \
                     known to the event payloads)",
                    bytes.len()
                );
            }
            let uuid = Uuid::from_slice(bytes)
                .map_err(|error| anyhow!("CBOR byte string is not a UUID: {error}"))?;
            serde_json::Value::String(uuid.to_string())
        }
        Cbor::Text(text) => serde_json::Value::String(text.clone()),
        Cbor::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(cbor_to_json)
                .collect::<anyhow::Result<Vec<_>>>()?,
        ),
        Cbor::Map(entries) => {
            let mut object = serde_json::Map::new();
            for (key, value) in entries {
                let Cbor::Text(key) = key else {
                    bail!("CBOR map key {key:?} is not a string");
                };
                object.insert(key.clone(), cbor_to_json(value)?);
            }
            serde_json::Value::Object(object)
        }
        Cbor::Tag(_, inner) => cbor_to_json(inner)?,
        other => bail!("CBOR value {other:?} has no JSON representation"),
    })
}

/// Converts a SierraDB CBOR metadata blob into the JSON value the PostgreSQL
/// event store keeps in `es_events.metadata`.
///
/// `kameo_es` wraps the domain [`EventMetadata`] in its own envelope
/// (`ccmd`/`ceid` causation fields plus `data`), and omits the envelope
/// entirely when the command carried no metadata — an empty blob therefore
/// maps to [`EventMetadata::default`], the same value the legacy projectors
/// read.
pub fn metadata_json(metadata: &[u8]) -> anyhow::Result<serde_json::Value> {
    let domain = if metadata.is_empty() {
        EventMetadata::default()
    } else {
        let envelope: kameo_es::Metadata<EventMetadata> = ciborium::from_reader(metadata)
            .map_err(|error| anyhow!("CBOR metadata is not a kameo_es envelope: {error}"))?;
        envelope.data.unwrap_or_default()
    };
    serde_json::to_value(&domain)
        .map_err(|error| anyhow!("serialize event metadata as JSON: {error}"))
}

/// SierraDB millisecond timestamp as a `jiff` instant.
pub fn recorded_at(timestamp_millis: u64) -> anyhow::Result<Timestamp> {
    let millis = i64::try_from(timestamp_millis)
        .map_err(|_| anyhow!("timestamp {timestamp_millis} ms is out of range"))?;
    Timestamp::from_millisecond(millis)
        .map_err(|error| anyhow!("timestamp {timestamp_millis} ms is not a valid instant: {error}"))
}

/// The canonical stream id `<category>-<uuid>` (`kameo_es` convention, kept by
/// the PostgreSQL event store).
pub fn stream_id(category: &str, entity_id: impl std::fmt::Display) -> String {
    format!("{category}-{entity_id}")
}

/// The aggregate id part of a canonical stream id.
pub fn entity_id<'a>(stream_id: &'a str, category: &str) -> Option<&'a str> {
    stream_id
        .strip_prefix(category)
        .and_then(|rest| rest.strip_prefix('-'))
}

/// The audit idempotency key, byte-identical to the one the audit projector
/// derives (`write_audit_row`: `{entity_type}:{entity_id}:{event_type}:{payload}`).
pub fn audit_event_key(
    entity_type: &str,
    entity_id: &str,
    event_type: &str,
    payload: &serde_json::Value,
) -> String {
    format!("{entity_type}:{entity_id}:{event_type}:{payload}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use breakdown_core::season::events::SeasonEvent;
    use breakdown_core::shared::{AggregateVersion, ProjectId, Provenance};

    fn cbor<T: serde::Serialize>(value: &T) -> Vec<u8> {
        let mut bytes = Vec::new();
        ciborium::into_writer(value, &mut bytes).expect("CBOR encode");
        bytes
    }

    /// The CBOR payload of a domain event travels through the translation and
    /// deserializes back into the identical event — UUIDs included, which are
    /// 16-byte CBOR byte strings on the source side and JSON strings after the
    /// translation.
    #[test]
    fn cbor_payload_round_trips_to_the_identical_domain_event() {
        let event = SeasonEvent::SeasonCreated {
            id: Uuid::now_v7(),
            project_id: ProjectId::new(),
            number: 3,
            title: Some("Staffel 3".into()),
            version: AggregateVersion::INITIAL,
        };
        let json = payload_json(&cbor(&event)).expect("translate payload");
        let back: SeasonEvent = serde_json::from_slice(&json).expect("deserialize as JSON");
        assert_eq!(back, event);

        // The canonical JSON really renders the UUID as a hyphenated string.
        let value: serde_json::Value = serde_json::from_slice(&json).expect("valid JSON");
        assert_eq!(
            value["SeasonCreated"]["id"].as_str(),
            Some(event_id_of(&event).to_string().as_str())
        );
    }

    fn event_id_of(event: &SeasonEvent) -> Uuid {
        match event {
            SeasonEvent::SeasonCreated { id, .. } => *id,
            other => panic!("unexpected event {other:?}"),
        }
    }

    /// A byte string that is not a 16-byte UUID is refused instead of guessed:
    /// the domain events carry no binary payload, so a different length means a
    /// field type the translation does not understand.
    #[test]
    fn non_uuid_byte_strings_are_refused() {
        let mut payload = Vec::new();
        ciborium::into_writer(
            &ciborium::Value::Map(vec![(
                ciborium::Value::Text("blob".into()),
                ciborium::Value::Bytes(vec![1, 2, 3]),
            )]),
            &mut payload,
        )
        .expect("CBOR encode");
        let error = payload_json(&payload).expect_err("arbitrary bytes have no JSON rendering");
        assert!(
            error.to_string().contains("3 byte(s)"),
            "the error names the offending length: {error}"
        );
    }

    /// The metadata envelope is unwrapped into the domain `EventMetadata`; an
    /// empty metadata blob maps to the default, exactly what the legacy
    /// projectors read.
    #[test]
    fn metadata_envelope_maps_to_the_domain_metadata() {
        let meta = EventMetadata {
            actor: None,
            provenance: Provenance::Saga("migration".into()),
            project_id: Some(ProjectId::new()),
        };
        let envelope: kameo_es::Metadata<EventMetadata> = kameo_es::Metadata {
            causation_command: None,
            causation_event: None,
            data: Some(meta.clone()),
        };
        let json = metadata_json(&cbor(&envelope)).expect("translate metadata");
        assert_eq!(json, serde_json::to_value(&meta).expect("serialize"));

        let empty = metadata_json(&[]).expect("empty metadata");
        assert_eq!(
            empty,
            serde_json::to_value(EventMetadata::default()).expect("serialize")
        );
    }

    #[test]
    fn audit_event_key_matches_the_projector_derivation() {
        let value = serde_json::json!({"id": "x", "n": 1});
        assert_eq!(
            audit_event_key("season", "abc", "SeasonCreated", &value),
            format!("season:abc:SeasonCreated:{value}")
        );
    }
}
