// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! SierraDB → PostgreSQL event-store migration (ADR-044 §5, issue #1146).
//!
//! Two operations, both read-only against SierraDB:
//!
//! * [`backfill`] copies every domain stream into `event_store.es_events` /
//!   `event_store.es_streams` (idempotent via `ON CONFLICT (event_id)`) and
//!   derives `event_store.es_uniqueness_claims` from the realized create/plan
//!   events.
//! * [`verify`] compares the two stores and the read model: per-stream event
//!   parity (including payload, metadata and `recorded_at`), the audit
//!   `event_key` sets derived from both representations, the uniqueness claims,
//!   the projector catch-up the enumeration depends on, the `reservation-*`
//!   exclusion, the entity-owned `projection_*` row counts against what the
//!   backfilled events imply, and the parent-before-child `global_position` of
//!   every cross-aggregate reference.
//!
//! **When the copy is authoritative (ADR-044 §5):** the stream id set comes from
//! the read model (SierraDB 0.3.1 cannot list streams), so a pass is only a
//! complete, source-ordered copy (`backfill::order_events`) of the source when
//! it runs over a
//! **quiescent, fully projected** source: no writer running, every projector at
//! the source tail (`verify`'s "projector catch-up" check), and the `event_store`
//! schema freshly emptied (`es_events` is append-only — `UPDATE`/`DELETE` are
//! revoked from the runtime role — so a delta on top of an earlier pass cannot
//! reposition the rows it already copied). `docs/operations/runbooks.md`
//! §"Event Store Migration and Blue-Green Cutover (ADR-044)" spells the
//! procedure out; an online pass is a rehearsal only.
//!
//! Neither operation writes to SierraDB and neither performs an active-active
//! dual write: Blue keeps serving SierraDB while `backfill` runs, and the
//! cutover itself is a write-freeze plus a proxy switch (see
//! `docs/operations/runbooks.md` → "Event Store Migration and Blue-Green
//! Cutover (ADR-044)").
//!
//! The command-line front end is `crates/api/src/bin/migrate_event_store.rs`;
//! the engine lives here so the integration suite drives exactly the code the
//! operator runs.

pub mod backfill;
pub mod sierra;
pub mod verify;

pub use backfill::{BackfillReport, backfill};
pub use verify::{CheckOutcome, VerifyReport, verify};

use anyhow::{Context as _, bail};

use crate::pg_event_store::UniquenessClaim;
use crate::reservations::event::{
    ReservationKind, block_number_key, episode_number_key, scene_shoot_pair_key, season_number_key,
};

/// The aggregate categories whose events the audit projector journals into
/// `projection_audit` (with `entity_type` equal to the category string).
///
/// `ai_config` and `project_membership` are deliberately absent: neither has an
/// audit projector, so neither produces `projection_audit` rows.
pub const AUDITED_CATEGORIES: [&str; 13] = [
    "season",
    "block",
    "episode",
    "scene",
    "scene_shoot",
    "shooting_day",
    "character",
    "piece",
    "outfit",
    "costume_category",
    "photo",
    "membership",
    "settings",
];

/// The four ADR-036 invariants: the only events that realize a uniqueness
/// claim.
const SEASON_CREATED: &str = "SeasonCreated";
const BLOCK_CREATED: &str = "BlockCreated";
const EPISODE_CREATED: &str = "EpisodeCreated";
const SCENE_SHOOT_PLANNED: &str = "SceneShootPlanned";

/// Derives the ADR-036 uniqueness claim a realized domain event establishes.
///
/// The key builders are [`crate::reservations::event`]'s, unchanged, so a
/// claim the migration derives here is the same key the SierraDB-era
/// `reservation-*` stream carried — the two cannot drift. Only the four
/// create/plan events of ADR-036 realize a claim; every other event returns
/// `Ok(None)`.
///
/// `payload` is the JSON object payload as stored in `event_store.es_events`
/// (and, after CBOR → JSON translation, byte-for-byte the same value set).
///
/// # Errors
/// A create/plan event whose payload does not deserialize into its domain
/// event type is an error: an unparsable create event must never be silently
/// turned into "no claim".
pub fn claim_from_event(
    category: &str,
    event_type: &str,
    payload: &[u8],
) -> anyhow::Result<Option<UniquenessClaim>> {
    match (category, event_type) {
        ("season", SEASON_CREATED) => {
            let event: breakdown_core::season::events::SeasonEvent =
                parse(payload, "SeasonCreated")?;
            match event {
                breakdown_core::season::events::SeasonEvent::SeasonCreated {
                    id,
                    project_id,
                    number,
                    ..
                } => Ok(Some(UniquenessClaim::new(
                    season_number_key(project_id.0, number),
                    ReservationKind::SeasonNumber,
                    id,
                ))),
                _ => bail!("event_type {event_type} did not deserialize to its variant"),
            }
        }
        ("block", BLOCK_CREATED) => {
            let event: breakdown_core::block::events::BlockEvent = parse(payload, "BlockCreated")?;
            match event {
                breakdown_core::block::events::BlockEvent::BlockCreated {
                    id,
                    project_id,
                    number,
                    ..
                } => Ok(Some(UniquenessClaim::new(
                    block_number_key(project_id.0, number),
                    ReservationKind::BlockNumber,
                    id,
                ))),
                _ => bail!("event_type {event_type} did not deserialize to its variant"),
            }
        }
        ("episode", EPISODE_CREATED) => {
            let event: breakdown_core::episode::events::EpisodeEvent =
                parse(payload, "EpisodeCreated")?;
            match event {
                breakdown_core::episode::events::EpisodeEvent::EpisodeCreated {
                    id,
                    project_id,
                    number,
                    ..
                } => Ok(Some(UniquenessClaim::new(
                    episode_number_key(project_id.0, number),
                    ReservationKind::EpisodeNumber,
                    id,
                ))),
                _ => bail!("event_type {event_type} did not deserialize to its variant"),
            }
        }
        ("scene_shoot", SCENE_SHOOT_PLANNED) => {
            let event: breakdown_core::scene_shoot::events::SceneShootEvent =
                parse(payload, "SceneShootPlanned")?;
            match event {
                breakdown_core::scene_shoot::events::SceneShootEvent::SceneShootPlanned {
                    id,
                    scene_id,
                    shooting_day_id,
                    ..
                } => Ok(Some(UniquenessClaim::new(
                    scene_shoot_pair_key(scene_id, shooting_day_id.0),
                    ReservationKind::SceneShootPair,
                    id.0,
                ))),
                _ => bail!("event_type {event_type} did not deserialize to its variant"),
            }
        }
        _ => Ok(None),
    }
}

/// Deserializes one stored JSON payload into its domain event type.
fn parse<E: serde::de::DeserializeOwned>(payload: &[u8], label: &str) -> anyhow::Result<E> {
    serde_json::from_slice(payload)
        .with_context(|| format!("payload is not a valid JSON {label} payload"))
}

/// Whether `category` is journaled into `projection_audit`.
pub fn is_audited_category(category: &str) -> bool {
    AUDITED_CATEGORIES.contains(&category)
}

/// Where a stored payload comes from: SierraDB keeps CBOR, the PostgreSQL event
/// store keeps canonical JSON bytes.
#[derive(Debug, Clone, Copy)]
pub enum PayloadSource<'a> {
    /// Compact-CBOR payload bytes as SierraDB stores them.
    Cbor(&'a [u8]),
    /// UTF-8 JSON payload bytes as `event_store.es_events` stores them.
    Json(&'a [u8]),
}

impl PayloadSource<'_> {
    fn decode<E: serde::de::DeserializeOwned>(self, label: &str) -> anyhow::Result<E> {
        match self {
            Self::Cbor(bytes) => ciborium::from_reader(bytes).map_err(|error| {
                anyhow::anyhow!("CBOR payload is not a valid {label} payload: {error}")
            }),
            Self::Json(bytes) => serde_json::from_slice(bytes).map_err(|error| {
                anyhow::anyhow!("JSON payload is not a valid {label} payload: {error}")
            }),
        }
    }
}

/// The `projection_audit.event_key` payload of one event of an audited
/// category, **normalized through its domain event type**.
///
/// The audit projector serializes the *decoded* domain event
/// (`write_audit_row(&event)`), so the key it stores is the serialization of the
/// current domain type — including the fields `serde` fills in from defaults
/// for older payloads (`SceneCreated` gained `source`, `SceneDetails`
/// `scene_score`/`synopsis_score`, each `#[serde(default)]`). Serializing the
/// raw stored map instead would omit those fields and produce a key that no
/// valid audit row can ever carry, blocking the migration of replayable
/// history.
///
/// Both stores are therefore decoded into the same domain event type and
/// re-serialized, which is the *normalization*, deliberately separate from the
/// persisted payload translation ([`sierra::payload_json`], which stays a
/// faithful translation of the stored bytes).
///
/// # Errors
/// An unknown audited category, or a payload that does not decode into its
/// category's domain event type.
pub fn audit_payload_value(
    category: &str,
    source: PayloadSource<'_>,
) -> anyhow::Result<serde_json::Value> {
    /// Decodes `source` into `$ty` and re-serializes it exactly as the audit
    /// projector serializes the event it handles.
    macro_rules! normalize {
        ($ty:path) => {{
            let event: $ty = source.decode(stringify!($ty))?;
            serde_json::to_value(&event)
                .map_err(|error| anyhow::anyhow!("serialize {} as JSON: {error}", stringify!($ty)))
        }};
    }

    use breakdown_core::{
        block::events::BlockEvent, character::events::CharacterEvent,
        costume_category::events::CostumeCategoryEvent, episode::events::EpisodeEvent,
        membership::events::MembershipEvent, outfit::events::OutfitEvent,
        photo::events::PhotoEvent, piece::events::PieceEvent, scene::events::SceneEvent,
        scene_shoot::events::SceneShootEvent, season::events::SeasonEvent,
        settings::events::SettingsEvent, shooting_day::events::ShootingDayEvent,
    };

    match category {
        "season" => normalize!(SeasonEvent),
        "block" => normalize!(BlockEvent),
        "episode" => normalize!(EpisodeEvent),
        "scene" => normalize!(SceneEvent),
        "scene_shoot" => normalize!(SceneShootEvent),
        "shooting_day" => normalize!(ShootingDayEvent),
        "character" => normalize!(CharacterEvent),
        "piece" => normalize!(PieceEvent),
        "outfit" => normalize!(OutfitEvent),
        "costume_category" => normalize!(CostumeCategoryEvent),
        "photo" => normalize!(PhotoEvent),
        "membership" => normalize!(MembershipEvent),
        "settings" => normalize!(SettingsEvent),
        other => bail!("category {other} has no audit projector"),
    }
}

/// The projection ids the stream enumeration depends on: one entity projector
/// per domain category plus, for every audited category, its `audit:<category>`
/// projector.
///
/// The stream ids come from the read model, so the enumeration is only complete
/// once every one of these projections has consumed the whole source log. A new
/// aggregate category is registered in
/// [`crate::queries::event_store_migration::DOMAIN_CATEGORIES`] (and
/// [`AUDITED_CATEGORIES`] when it has an audit projector) and is then covered
/// here without a second list.
pub fn required_projection_ids() -> Vec<String> {
    let mut ids: Vec<String> = crate::queries::event_store_migration::DOMAIN_CATEGORIES
        .iter()
        .map(|category| category.category.to_string())
        .collect();
    ids.extend(
        AUDITED_CATEGORIES
            .iter()
            .map(|category| format!("audit:{category}")),
    );
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use breakdown_core::scene::events::{SceneDetails, SceneEvent, SceneSource};
    use breakdown_core::shared::{AggregateVersion, EpisodeId};
    use uuid::Uuid;

    /// A `SceneCreated` payload as a pre-#517/#834 writer stored it: an older
    /// release omitted `source` and the two score fields, each `#[serde(default)]`
    /// today. The audit projector decodes the event and serializes the current
    /// type, so the audit row carries the defaults — the comparison key must be
    /// derived from that same normalized value, not from the raw map.
    fn historical_scene_created_cbor() -> (Vec<u8>, SceneEvent) {
        let event = SceneEvent::SceneCreated {
            id: Uuid::now_v7(),
            episode_id: EpisodeId::new(),
            details: SceneDetails {
                scene_number: Some(4),
                location: Some("Hof".into()),
                ..SceneDetails::default()
            },
            assigned_characters: Vec::new(),
            source: SceneSource::Manual,
            version: AggregateVersion::INITIAL,
        };
        let mut value = ciborium::Value::serialized(&event).expect("event as CBOR value");
        if let ciborium::Value::Map(entries) = &mut value
            && let Some((_, ciborium::Value::Map(fields))) = entries.last_mut()
        {
            fields.retain(|(key, _)| key.as_text() != Some("source"));
            for (key, field) in fields.iter_mut() {
                if key.as_text() == Some("details")
                    && let ciborium::Value::Map(details) = field
                {
                    details.retain(|(key, _)| {
                        !matches!(key.as_text(), Some("scene_score" | "synopsis_score"))
                    });
                }
            }
        }
        let mut bytes = Vec::new();
        ciborium::into_writer(&value, &mut bytes).expect("CBOR encode");
        (bytes, event)
    }

    #[test]
    fn audit_payload_is_normalized_through_the_domain_event_type() {
        let (cbor, typed) = historical_scene_created_cbor();
        let expected = serde_json::to_value(&typed).expect("serialize typed event");

        let from_cbor =
            audit_payload_value("scene", PayloadSource::Cbor(&cbor)).expect("normalize CBOR");
        assert_eq!(
            from_cbor, expected,
            "the CBOR side fills in the serde defaults of the domain event type"
        );

        let json = crate::event_store_migration::sierra::payload_json(&cbor)
            .expect("translate payload bytes");
        let from_json =
            audit_payload_value("scene", PayloadSource::Json(&json)).expect("normalize JSON");
        assert_eq!(
            from_json, expected,
            "the JSON side normalizes to the identical value"
        );

        // The raw stored map really lacks the fields: the normalization is what
        // makes the key match the live projection_audit row.
        let raw = crate::event_store_migration::sierra::payload_value(&cbor).expect("raw value");
        let raw_event = &raw["SceneCreated"];
        assert!(raw_event.get("source").is_none());
        assert!(raw_event["details"].get("scene_score").is_none());
        assert_eq!(from_cbor["SceneCreated"]["source"], "Manual");
        assert!(from_cbor["SceneCreated"]["details"]["scene_score"].is_null());
    }

    #[test]
    fn an_unknown_audited_category_is_an_error() {
        let error = audit_payload_value("ai_config", PayloadSource::Json(b"{}"))
            .expect_err("ai_config has no audit projector");
        assert!(error.to_string().contains("no audit projector"), "{error}");
    }

    #[test]
    fn the_projection_catch_up_list_covers_every_domain_and_audit_projector() {
        let ids = required_projection_ids();
        let expected = crate::queries::event_store_migration::DOMAIN_CATEGORIES.len()
            + AUDITED_CATEGORIES.len();
        assert_eq!(ids.len(), expected, "15 entity + 13 audit projections");
        assert!(ids.iter().any(|id| id == "scene"));
        assert!(ids.iter().any(|id| id == "audit:scene"));
        assert!(ids.iter().any(|id| id == "audit:settings"));
        assert!(ids.iter().any(|id| id == "project_membership"));
    }
}
