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
//!   parity, the audit `event_key` sets derived from both representations, the
//!   uniqueness claims, and the entity-owned `projection_*` row counts against
//!   what the backfilled events imply.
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
