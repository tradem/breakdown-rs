// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// Crate-level lint suppression for this fixture/contract test target
// (justification, AGENTS.md §3): test code is the exempted class for the
// panic-family lints, and this suite deliberately `.expect()`s / `panic!()`s
// when a captured fixture no longer matches the live contract — the panic IS
// the drift signal. `print_stdout`/`print_stderr` back the fixture capture
// tool's `captured …` diagnostics. Narrower per-function allows would not
// change the exempted-class justification, only add noise.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
//! Event-schema contract tests (ADR-020 D4).
//!
//! Captured event fixtures are replayed through the *current* projector
//! binaries against a real Postgres container and the projection (including
//! `projector_version`) is asserted. A captured fixture that no longer
//! deserializes, or a projector that no longer consumes a historical event
//! shape, fails CI instead of surfacing as a silent audit gap in production.
//!
//! Two tests:
//! - `captured_event_fixtures_still_deserialize` — pure serde gate (no
//!   containers): every fixture must deserialize into today's event type.
//! - `replay_captured_chain_through_projectors_round_trips` — Tier-1/2
//!   (Postgres only, no SierraDB): replays the full hierarchy chain through
//!   the projectors in one transaction and asserts each projection row,
//!   including `projector_version` (ADR-020 D4 marker).
//!
//! Fixtures live in `fixtures/events/*.json` and are frozen wire snapshots.
//! Regenerate them deliberately after a *coordinated* contract change by
//! running the ignored capture test:
//!
//! ```text
//! cargo test -p integration-tests --test event_fixture_contract_tests \
//!     capture_event_fixtures -- --ignored --nocapture
//! ```
//!
//! Regenerating is itself a MAJOR-coordination event (bump
//! `PROJECTOR_VERSION` in `crates/infra/src/projectors/mod.rs` in the same
//! change; see release-runbook.md §5).

mod fixtures;

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use breakdown_core::block::events::BlockEvent;
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::character::events::{CharacterEvent, CharacterMeasurements, ContactInfo};
use breakdown_core::costume_category::events::CostumeCategoryEvent;
use breakdown_core::episode::events::EpisodeEvent;
use breakdown_core::piece::events::PieceEvent;
use breakdown_core::scene::events::{SceneDetails, SceneEvent, SceneSource};
use breakdown_core::scene_shoot::events::SceneShootEvent;
use breakdown_core::season::events::SeasonEvent;
use breakdown_core::shared::{
    AggregateVersion, BlockId, EpisodeId, EventMetadata, LexicalSortKey, ProjectId, Provenance,
    SceneShootId, SceneShootStatus, SeasonId, ShootingDayId, UserId,
};
use breakdown_core::shooting_day::events::{ShootingDayEvent, ShootingDaySource};
use infra::db_time::sql_ts;
use infra::event_store::kameo_bridge::KameoEventBridge;
use infra::projectors::{
    BlockProjector, CharacterProjector, CostumeCategoryProjector, EpisodeProjector,
    PROJECTOR_VERSION, PieceProjector, SceneProjector, SceneShootProjector, SeasonProjector,
    ShootingDayProjector,
};
use jiff::Timestamp;
use kameo_es::Event;
use kameo_es::event_handler::EntityEventHandler;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// Directory holding the frozen event fixtures (committed wire snapshots).
const FIXTURES_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/events");

// ─────────────────────────────────────────────────────────────────────────
// Fixture model
// ─────────────────────────────────────────────────────────────────────────

/// A frozen, captured event fixture (ADR-020 D4).
///
/// `event` is the event enum value exactly as serialized on the wire;
/// `aggregate_id` / `timestamp` / `stream_version` are the envelope fields
/// the projector needs; `projector_version` records the projector-binary
/// contract version that produced this capture.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EventFixture {
    event: Value,
    aggregate_id: Uuid,
    timestamp: Timestamp,
    stream_version: u64,
    projector_version: i64,
    /// The event-envelope metadata (actor / provenance / project_id) exactly
    /// as captured — replayed alongside the payload so drift in the metadata
    /// shape is detected too (ADR-020 D4).
    metadata: Value,
}

impl EventFixture {
    fn new<E: Serialize, M: Serialize>(
        event: E,
        aggregate_id: Uuid,
        timestamp: Timestamp,
        metadata: M,
    ) -> Result<Self> {
        Ok(Self {
            event: serde_json::to_value(event)?,
            aggregate_id,
            timestamp,
            stream_version: 1,
            projector_version: PROJECTOR_VERSION,
            metadata: serde_json::to_value(metadata)?,
        })
    }

    fn path(name: &str) -> PathBuf {
        PathBuf::from(FIXTURES_DIR).join(format!("{name}.json"))
    }
}

/// The full production-hierarchy sample chain (Season → … → SceneShoot),
/// with fixed deterministic ids so the captured fixtures are stable.
struct SampleChain {
    season: SeasonEvent,
    block: BlockEvent,
    episode: EpisodeEvent,
    scene: SceneEvent,
    character: CharacterEvent,
    piece: PieceEvent,
    shooting_day: ShootingDayEvent,
    costume_category: CostumeCategoryEvent,
    scene_shoot: SceneShootEvent,
    season_id: Uuid,
    block_id: Uuid,
    episode_id: Uuid,
    scene_id: Uuid,
    character_id: Uuid,
    project_id: Uuid,
    piece_id: Uuid,
    shooting_day_id: Uuid,
    category_id: Uuid,
    scene_shoot_id: Uuid,
    timestamp: Timestamp,
}

/// Deterministic UUIDv7 fixture identifier.
///
/// Stable across runs (no `Uuid::now_v7()` — regeneration must be
/// reproducible) while carrying the RFC 9562 version-7 and RFC 4122 variant
/// bits, so the frozen fixtures use the same identifier class as production
/// entities (UUIDv7 policy, AGENTS.md §3). `tag` seeds the 12-bit `rand_a`
/// and the 62-bit `rand_b` fields.
fn fixed_uuid(tag: u64) -> Uuid {
    // Fixed epoch-ms (2026-05-28T21:46:40Z) so the version field stays valid
    // without a wall-clock dependency.
    const FIXED_TS_MS: u64 = 1_780_000_000_000;
    let rand_a = u128::from(tag & 0x0FFF);
    let rand_b = u128::from(tag) & ((1u128 << 62) - 1);
    let bits = (u128::from(FIXED_TS_MS) << 80)
        | (0x7u128 << 76)
        | (rand_a << 64)
        | (0b10u128 << 62)
        | rand_b;
    Uuid::from_u128(bits)
}

/// The deterministic fixture ids must be genuine UUIDv7 (RFC 9562) values.
#[test]
fn fixed_uuid_produces_uuidv7() {
    for tag in 1..=12u64 {
        let id = fixed_uuid(tag);
        assert_eq!(id.get_version(), Some(uuid::Version::SortRand), "tag {tag}");
        assert_eq!(id.get_variant(), uuid::Variant::RFC4122, "tag {tag}");
    }
}

fn sample_chain() -> SampleChain {
    let timestamp: Timestamp = "2026-08-06T09:00:00Z".parse().expect("fixture instant");
    let season_id = fixed_uuid(1);
    let block_id = fixed_uuid(2);
    let episode_id = fixed_uuid(3);
    let scene_id = fixed_uuid(4);
    let character_id = fixed_uuid(5);
    let piece_id = fixed_uuid(6);
    let shooting_day_id = fixed_uuid(7);
    let category_id = fixed_uuid(8);
    let scene_shoot_id = fixed_uuid(9);
    let project_id = ProjectId(fixed_uuid(10));

    SampleChain {
        season: SeasonEvent::SeasonCreated {
            id: season_id,
            project_id,
            number: 1,
            title: Some("Staffel 1".to_string()),
            version: AggregateVersion(1),
        },
        block: BlockEvent::BlockCreated {
            id: block_id,
            season_id: SeasonId(season_id),
            project_id,
            number: 1,
            start_date: None,
            end_date: None,
            version: AggregateVersion(1),
        },
        episode: EpisodeEvent::EpisodeCreated {
            id: episode_id,
            block_id: BlockId(block_id),
            project_id,
            number: 1,
            name: Some("Block 1 Episode 1".to_string()),
            version: AggregateVersion(1),
        },
        scene: SceneEvent::SceneCreated {
            id: scene_id,
            episode_id: EpisodeId(episode_id),
            details: SceneDetails {
                scene_score: None,
                synopsis_score: None,
                scene_number: Some(1),
                location: Some("Set A".to_string()),
                mood: Some("Tag".to_string()),
                is_schedule_set: false,
                summary: Some("Eröffnungsszene".to_string()),
                script_day: Some("1. Spieltag".to_string()),
            },
            assigned_characters: vec![],
            version: AggregateVersion(1),
            source: SceneSource::Manual,
        },
        character: CharacterEvent::CharacterCreated {
            id: character_id,
            season_id: SeasonId(season_id),
            name: "Hauptrolle".to_string(),
            category: CharacterCategory::MainCast,
            measurements: CharacterMeasurements {
                shoe_size: None,
                hat_size: None,
                height: None,
                weight: None,
                chest: None,
                waist: None,
                hips: None,
            },
            contact_info: ContactInfo {
                phone: Some("+49 000".to_string()),
                email: None,
            },
            version: AggregateVersion(1),
        },
        piece: PieceEvent::PieceCreated {
            id: piece_id,
            name: "Fundus-Piece".to_string(),
            category_id: None,
            season_id: None,
            notes: "Rote Lederjacke".to_string(),
            details: vec![],
            photos: vec![],
            version: AggregateVersion(1),
        },
        shooting_day: ShootingDayEvent::ShootingDayCreated {
            id: ShootingDayId(shooting_day_id),
            episode_id: EpisodeId(episode_id),
            label: Some("Drehtag 1".to_string()),
            order_key: LexicalSortKey::from_static("!a"),
            date: None,
            source: ShootingDaySource::Manual,
            version: AggregateVersion(1),
        },
        costume_category: CostumeCategoryEvent::CostumeCategoryCreated {
            id: category_id,
            season_id: SeasonId(season_id),
            name: "Oberteil".to_string(),
            order_key: LexicalSortKey::from_static("!b"),
            version: AggregateVersion(1),
        },
        scene_shoot: SceneShootEvent::SceneShootPlanned {
            id: SceneShootId(scene_shoot_id),
            scene_id,
            shooting_day_id: ShootingDayId(shooting_day_id),
            planned_order: LexicalSortKey::from_static("!c"),
            status: SceneShootStatus::Planned,
            version: AggregateVersion(1),
        },
        season_id,
        block_id,
        episode_id,
        scene_id,
        character_id,
        project_id: project_id.0,
        piece_id,
        shooting_day_id,
        category_id,
        scene_shoot_id,
        timestamp,
    }
}

fn sample_fixtures(chain: &SampleChain) -> Result<Vec<(&'static str, EventFixture)>> {
    let t = chain.timestamp;
    // The fixture envelope captures the full EventMetadata (actor,
    // provenance, tenant project_id) — the replay deserializes it back and
    // feeds it to the projectors, so metadata drift is a contract failure.
    let metadata = EventMetadata {
        actor: Some(UserId::from_sub("fixture-owner")),
        provenance: Provenance::Human,
        project_id: Some(ProjectId(chain.project_id)),
    };
    Ok(vec![
        (
            "season_created",
            EventFixture::new(chain.season.clone(), chain.season_id, t, metadata.clone())?,
        ),
        (
            "block_created",
            EventFixture::new(chain.block.clone(), chain.block_id, t, metadata.clone())?,
        ),
        (
            "episode_created",
            EventFixture::new(chain.episode.clone(), chain.episode_id, t, metadata.clone())?,
        ),
        (
            "scene_created",
            EventFixture::new(chain.scene.clone(), chain.scene_id, t, metadata.clone())?,
        ),
        (
            "character_created",
            EventFixture::new(
                chain.character.clone(),
                chain.character_id,
                t,
                metadata.clone(),
            )?,
        ),
        (
            "piece_created",
            EventFixture::new(chain.piece.clone(), chain.piece_id, t, metadata.clone())?,
        ),
        (
            "shooting_day_created",
            EventFixture::new(
                chain.shooting_day.clone(),
                chain.shooting_day_id,
                t,
                metadata.clone(),
            )?,
        ),
        (
            "costume_category_created",
            EventFixture::new(
                chain.costume_category.clone(),
                chain.category_id,
                t,
                metadata.clone(),
            )?,
        ),
        (
            "scene_shoot_planned",
            EventFixture::new(chain.scene_shoot.clone(), chain.scene_shoot_id, t, metadata)?,
        ),
    ])
}

// ─────────────────────────────────────────────────────────────────────────
// Capture (ignored): regenerate the frozen fixtures on purpose
// ─────────────────────────────────────────────────────────────────────────

/// Regenerate `fixtures/events/*.json` from the current event types.
///
/// This is a deliberate, coordinated act (ADR-020 D4 / release-runbook §5):
/// bump `PROJECTOR_VERSION` in the same change and ship the projector
/// redeploy before old event shapes are retired.
#[test]
#[ignore = "fixture regeneration is a deliberate MAJOR-coordination act"]
fn capture_event_fixtures() {
    let chain = sample_chain();
    let fixtures = sample_fixtures(&chain).expect("sample fixtures serialize");
    std::fs::create_dir_all(FIXTURES_DIR).expect("fixture dir must be creatable");
    for (name, fixture) in fixtures {
        let json = serde_json::to_string_pretty(&fixture).expect("fixture must serialize");
        let path = EventFixture::path(name);
        std::fs::write(&path, json).expect("fixture must be writable");
        println!("captured {}", path.display());
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Part A: pure serde gate — captured fixtures must still deserialize
// ─────────────────────────────────────────────────────────────────────────

/// Every captured fixture must deserialize into today's event type. A removed
/// field, retyped variant, or renamed enum variant fails here (MAJOR,
/// ADR-020 D4) — the signal that the event contract has drifted.
#[test]
fn captured_event_fixtures_still_deserialize() {
    let chain = sample_chain();
    let fixtures = sample_fixtures(&chain).expect("sample fixtures serialize");
    assert!(
        !fixtures.is_empty(),
        "fixture set must not be empty — the contract gate would be vacuous"
    );

    for (name, _) in &fixtures {
        let path = EventFixture::path(name);
        let on_disk: EventFixture =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| {
                panic!(
                    "missing fixture {}: {e} — run `capture_event_fixtures`",
                    path.display()
                )
            }))
            .expect("fixture must parse");
        // The current projector binary must support every archived fixture
        // version (ADR-020 D4): a fixture captured by a NEWER projector
        // (version > current) would be unreadable by the deployed binary —
        // a deploy-order failure.
        assert!(
            on_disk.projector_version <= PROJECTOR_VERSION,
            "{name}: fixture was captured by projector_version {} but the \
             current binary only supports {PROJECTOR_VERSION} — deploy-order \
             drift (release-runbook §5)",
            on_disk.projector_version
        );
        // The serde gate: deserialize the wire snapshot (payload AND envelope
        // metadata) into the current types. Drift in the event enum or in
        // EventMetadata (actor / provenance / project_id) fails here.
        serde_json::from_value::<EventMetadata>(on_disk.metadata.clone())
            .expect("EventMetadata must deserialize");
        let _: () = match *name {
            "season_created" => {
                serde_json::from_value::<SeasonEvent>(on_disk.event).expect("SeasonEvent");
            }
            "block_created" => {
                serde_json::from_value::<BlockEvent>(on_disk.event).expect("BlockEvent");
            }
            "episode_created" => {
                serde_json::from_value::<EpisodeEvent>(on_disk.event).expect("EpisodeEvent");
            }
            "scene_created" => {
                serde_json::from_value::<SceneEvent>(on_disk.event).expect("SceneEvent");
            }
            "character_created" => {
                serde_json::from_value::<CharacterEvent>(on_disk.event).expect("CharacterEvent");
            }
            "piece_created" => {
                serde_json::from_value::<PieceEvent>(on_disk.event).expect("PieceEvent");
            }
            "shooting_day_created" => {
                serde_json::from_value::<ShootingDayEvent>(on_disk.event)
                    .expect("ShootingDayEvent");
            }
            "costume_category_created" => {
                serde_json::from_value::<CostumeCategoryEvent>(on_disk.event)
                    .expect("CostumeCategoryEvent");
            }
            "scene_shoot_planned" => {
                serde_json::from_value::<SceneShootEvent>(on_disk.event).expect("SceneShootEvent");
            }
            other => panic!("unhandled fixture {other}"),
        };
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Part A2: timestamp wire compatibility across the chrono → jiff migration
// (issue #929 / ADR-040)
// ─────────────────────────────────────────────────────────────────────────

/// The pre-migration renderings every persisted event instant has on disk.
///
/// `chrono`'s `DateTime<Utc>` serde impl wrote RFC 3339 with `SecondsFormat::
/// AutoSi` and a `Z` suffix, i.e. **exactly these five shapes** — no fraction
/// for a whole second, otherwise 3, 6 or 9 digits depending on the value, and
/// nothing in between. `jiff`'s `Timestamp` writer reproduces them, which is
/// what makes the migration replay-safe in *both* directions: the read side
/// must accept them, and the write side must re-emit them unchanged, because
/// `projection_audit.event_key` is derived from the **re-serialized** payload
/// (ADR-035 layer 2, AGENTS.md §domain model).
const PRE_MIGRATION_INSTANTS: [&str; 6] = [
    // whole second (AutoSi: no fractional part)
    "2026-11-17T12:49:25Z",
    // millisecond precision
    "2026-11-17T12:49:25.123Z",
    // microsecond precision — what a `timestamptz` column can hold
    "2026-11-17T12:49:25.123456Z",
    // nanosecond precision — what `Utc::now()` produced on Linux
    "2026-11-17T12:49:25.123456789Z",
    // pre-epoch (negative instants must not gain or lose digits)
    "1969-12-31T23:59:59.999999999Z",
    // a leap-day instant, so no date arithmetic shortcut can pass the test
    "2028-02-29T00:00:00.000000001Z",
];

/// A pre-migration payload must replay into today's event type and be
/// re-serialized **byte for byte**. This is the regression gate the migration
/// (and every future time-library change) has to pass: a serializer that
/// normalizes `.123` to `.123000000`, or drops the fraction, would silently
/// rewrite every replayed audit key.
#[test]
fn pre_migration_timestamps_round_trip_byte_identically() {
    for instant in PRE_MIGRATION_INSTANTS {
        // The literal payload a pre-migration binary wrote for
        // `ShootingDayWrapped`: enum shape, field order and the instant's
        // exact spelling — nothing here is produced by today's code.
        let frozen = format!(
            r#"{{"ShootingDayWrapped":{{"id":"019e7044-8800-7007-8000-000000000007","wrapped_at":"{instant}","version":2}}}}"#
        );

        let event: ShootingDayEvent =
            serde_json::from_str(&frozen).unwrap_or_else(|e| panic!("{instant} must replay: {e}"));

        // Write side, JSON: identical bytes out.
        let rewritten = serde_json::to_string(&event).expect("event serializes");
        assert_eq!(
            rewritten, frozen,
            "the RFC 3339 rendering of {instant} changed — a replayed audit key              would no longer match its pre-migration row (issue #929, ADR-040)"
        );

        // Write side, CBOR: the event store's actual payload format
        // (`ciborium`, see kameo_es) carries the same string, and a decode of
        // those bytes reproduces the instant exactly.
        let mut payload = Vec::new();
        ciborium::into_writer(&event, &mut payload).expect("event encodes to CBOR");
        assert!(
            payload
                .windows(instant.len())
                .any(|w| w == instant.as_bytes()),
            "the CBOR payload of {instant} must carry the identical RFC 3339 text"
        );
        let replayed: ShootingDayEvent =
            ciborium::from_reader(payload.as_slice()).expect("event decodes from CBOR");
        assert_eq!(
            replayed, event,
            "{instant} must survive a CBOR round trip unchanged"
        );
    }
}

/// The read side must also accept the two spellings a *pre-migration* payload
/// could carry that today's writer never emits, so an old stream still replays:
/// an explicit `+00:00` offset (older RFC 3339 emitters, and what a naive
/// `format!` produces) and a lower-case `z`.
#[test]
fn legacy_offset_spellings_still_replay() {
    for instant in ["2026-11-17T12:49:25+00:00", "2026-11-17T12:49:25z"] {
        let frozen = format!(
            r#"{{"ShootingDayWrapped":{{"id":"019e7044-8800-7007-8000-000000000007","wrapped_at":"{instant}","version":2}}}}"#
        );
        let event: ShootingDayEvent = serde_json::from_str(&frozen)
            .unwrap_or_else(|e| panic!("the legacy spelling {instant} must replay: {e}"));

        // Both are the same instant, and the writer normalizes them to the
        // canonical `Z` form — reading stays lenient, writing stays canonical.
        let canonical = serde_json::to_string(&event).expect("event serializes");
        assert!(
            canonical.contains(r#""wrapped_at":"2026-11-17T12:49:25Z""#),
            "expected canonical Z rendering for {instant}, got {canonical}"
        );
    }
}

/// Calendar dates (`chrono::NaiveDate` → `jiff::civil::Date`) sit inside
/// persisted `Block` and `ShootingDay` events too, so their `"YYYY-MM-DD"`
/// rendering must likewise round-trip byte-for-byte through JSON and CBOR.
/// Same gate, same reason: `projection_audit.event_key` is derived from the
/// re-serialized payload (issue #929, ADR-040).
#[test]
fn pre_migration_dates_round_trip_byte_identically() {
    for date in ["2026-08-06", "2028-02-29"] {
        // The literal payload a pre-migration binary wrote for
        // `ShootingDayRescheduled`; `2028-02-29` is a leap day, so no date
        // arithmetic shortcut can pass this test.
        let frozen = format!(
            r#"{{"ShootingDayRescheduled":{{"id":"019e7044-8800-7007-8000-000000000007","date":"{date}","version":2}}}}"#
        );

        let event: ShootingDayEvent =
            serde_json::from_str(&frozen).unwrap_or_else(|e| panic!("{date} must replay: {e}"));

        let rewritten = serde_json::to_string(&event).expect("event serializes");
        assert_eq!(
            rewritten, frozen,
            "the ISO 8601 date rendering of {date} changed — replayed audit keys would drift"
        );

        let mut payload = Vec::new();
        ciborium::into_writer(&event, &mut payload).expect("event encodes to CBOR");
        assert!(
            payload.windows(date.len()).any(|w| w == date.as_bytes()),
            "the CBOR payload of {date} must carry the identical YYYY-MM-DD text"
        );
        let replayed: ShootingDayEvent =
            ciborium::from_reader(payload.as_slice()).expect("event decodes from CBOR");
        assert_eq!(replayed, event, "{date} must survive a CBOR round trip");
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Part B: projector replay (Postgres-only tier) — the current projector
// binary still consumes the captured fixtures and stamps projector_version
// ─────────────────────────────────────────────────────────────────────────

fn event_of<E, M>(fixture: &EventFixture) -> Event<KameoEventBridge<E>, M>
where
    E: serde::de::DeserializeOwned,
    M: serde::de::DeserializeOwned,
{
    let data: E = serde_json::from_value(fixture.event.clone()).expect("event must deserialize");
    let metadata: M =
        serde_json::from_value(fixture.metadata.clone()).expect("event metadata must deserialize");
    Event {
        id: Uuid::now_v7(),
        partition_key: Uuid::now_v7(),
        partition_id: 0,
        transaction_id: Uuid::now_v7(),
        partition_sequence: fixture.stream_version,
        stream_version: fixture.stream_version,
        stream_id: kameo_es::StreamId::new(format!("fixture-{}", fixture.aggregate_id)),
        name: "captured-fixture".to_string(),
        data: KameoEventBridge(data),
        metadata: kameo_es::Metadata {
            causation_command: None,
            causation_event: None,
            data: Some(metadata),
        },
        timestamp: fixture.timestamp,
    }
}

/// Replay the whole captured chain through the current projectors in one
/// transaction (FK parents first), then assert every projection row — with
/// the `projector_version` marker (ADR-020 D4).
#[tokio::test]
async fn replay_captured_chain_through_projectors_round_trips() -> Result<()> {
    let (pool, _pg) = fixtures::spawn_postgres().await?;
    let chain = sample_chain();
    // Replay the ARCHIVED on-disk fixtures — never freshly serialized
    // sample_chain() events — so the projectors are exercised against the
    // historical wire payloads exactly as captured.
    let by_name = |n: &str| -> EventFixture {
        let path = EventFixture::path(n);
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "missing fixture {}: {e} — run `capture_event_fixtures`",
                path.display()
            )
        }))
        .expect("fixture must parse")
    };

    // Load every archived fixture ONCE; the envelope's aggregate_id and
    // metadata drive each projector invocation below (never sample_chain()
    // values), so drift in either is detected by the replay.
    let season_fx = by_name("season_created");
    let block_fx = by_name("block_created");
    let episode_fx = by_name("episode_created");
    let scene_fx = by_name("scene_created");
    let character_fx = by_name("character_created");
    let piece_fx = by_name("piece_created");
    let shooting_day_fx = by_name("shooting_day_created");
    let category_fx = by_name("costume_category_created");
    let scene_shoot_fx = by_name("scene_shoot_planned");

    let mut tx = pool.begin().await?;

    // Dependency order: season → block → episode → scene → character →
    // piece → shooting_day → costume_category → scene_shoot (FK chain).
    let mut season = SeasonProjector;
    season
        .handle(
            &mut tx,
            season_fx.aggregate_id,
            event_of::<SeasonEvent, EventMetadata>(&season_fx),
        )
        .await?;
    let mut block = BlockProjector;
    block
        .handle(
            &mut tx,
            block_fx.aggregate_id,
            event_of::<BlockEvent, EventMetadata>(&block_fx),
        )
        .await?;
    let mut episode = EpisodeProjector;
    episode
        .handle(
            &mut tx,
            episode_fx.aggregate_id,
            event_of::<EpisodeEvent, EventMetadata>(&episode_fx),
        )
        .await?;
    let mut scene = SceneProjector;
    scene
        .handle(
            &mut tx,
            scene_fx.aggregate_id,
            event_of::<SceneEvent, EventMetadata>(&scene_fx),
        )
        .await?;
    let mut character = CharacterProjector;
    character
        .handle(
            &mut tx,
            character_fx.aggregate_id,
            event_of::<CharacterEvent, EventMetadata>(&character_fx),
        )
        .await?;
    let mut piece = PieceProjector;
    piece
        .handle(
            &mut tx,
            piece_fx.aggregate_id,
            event_of::<PieceEvent, EventMetadata>(&piece_fx),
        )
        .await?;
    let mut shooting_day = ShootingDayProjector;
    shooting_day
        .handle(
            &mut tx,
            ShootingDayId(shooting_day_fx.aggregate_id),
            event_of::<ShootingDayEvent, EventMetadata>(&shooting_day_fx),
        )
        .await?;
    let mut costume_category = CostumeCategoryProjector;
    costume_category
        .handle(
            &mut tx,
            category_fx.aggregate_id,
            event_of::<CostumeCategoryEvent, EventMetadata>(&category_fx),
        )
        .await?;
    let mut scene_shoot = SceneShootProjector;
    scene_shoot
        .handle(
            &mut tx,
            SceneShootId(scene_shoot_fx.aggregate_id),
            event_of::<SceneShootEvent, EventMetadata>(&scene_shoot_fx),
        )
        .await?;

    tx.commit().await?;

    // Assertions (ADR-020 D4 contract): every projection row must equal the
    // fixture-derived expected state — the complete projected row as JSON
    // (timestamptz columns excluded; compared separately with bound typed
    // values, timezone-safe) plus the `projector_version` marker. Each SQL
    // statement below is a static literal (static-SQL rule, AGENTS.md).
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_season) - 'updated_at' FROM projection_season WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_season WHERE id = $2",
        season_fx.aggregate_id,
        json!({
            "id": season_fx.aggregate_id,
            "project_id": chain.project_id,
            "number": 1,
            "title": "Staffel 1",
            // #533 lifecycle flag: a fresh chain replays to `false`.
            "archived": false,
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_block) - 'updated_at' FROM projection_block WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_block WHERE id = $2",
        block_fx.aggregate_id,
        json!({
            "id": block_fx.aggregate_id,
            "season_id": season_fx.aggregate_id,
            "project_id": chain.project_id,
            "number": 1,
            "start_date": null,
            "end_date": null,
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_episode) - 'updated_at' FROM projection_episode WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_episode WHERE id = $2",
        episode_fx.aggregate_id,
        json!({
            "id": episode_fx.aggregate_id,
            "block_id": block_fx.aggregate_id,
            "project_id": chain.project_id,
            "number": 1,
            "name": "Block 1 Episode 1",
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_scene) - 'updated_at' FROM projection_scene WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_scene WHERE id = $2",
        scene_fx.aggregate_id,
        json!({
            "id": scene_fx.aggregate_id,
            "episode_id": episode_fx.aggregate_id,
            "scene_number": 1,
            "location": "Set A",
            "mood": "Tag",
            "is_schedule_set": false,
            "summary": "Eröffnungsszene",
            "script_day": "1. Spieltag",
            // Migrations 20261107000001: the score provenance columns exist
            // on every row; a legacy fixture carries no score -> null.
            "scene_score": null,
            "synopsis_score": null,
            // #517: legacy SceneCreated fixtures carry no `source`; serde
            // replay defaults it to `Manual` — the projection mirrors that.
            "source": "Manual",
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_character) - 'updated_at' FROM projection_character WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_character WHERE id = $2",
        character_fx.aggregate_id,
        json!({
            "id": character_fx.aggregate_id,
            "season_id": season_fx.aggregate_id,
            "name": "Hauptrolle",
            "category": "main_cast",
            "measurements": {
                "chest": null, "hat_size": null, "height": null, "hips": null,
                "shoe_size": null, "waist": null, "weight": null,
            },
            "contact": { "phone": "+49 000", "email": null },
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_piece) - 'updated_at' FROM projection_piece WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_piece WHERE id = $2",
        piece_fx.aggregate_id,
        json!({
            "id": piece_fx.aggregate_id,
            // A piece is character-free: the character binding lives on the
            // outfit. `name` is required by the clean-cut model.
            "name": "Fundus-Piece",
            "category_id": null,
            "category_name": null,
            "notes": "Rote Lederjacke",
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_shooting_day) - 'updated_at' - 'wrapped_at' \
         FROM projection_shooting_day WHERE id = $1",
        "SELECT (updated_at = $1 AND wrapped_at IS NULL) \
         FROM projection_shooting_day WHERE id = $2",
        shooting_day_fx.aggregate_id,
        json!({
            "id": shooting_day_fx.aggregate_id,
            "episode_id": episode_fx.aggregate_id,
            "label": "Drehtag 1",
            "order_key": "!a",
            "date": null,
            "source": "Manual",
            "archived": false,
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_costume_category) - 'updated_at' \
         FROM projection_costume_category WHERE id = $1",
        "SELECT (updated_at = $1) FROM projection_costume_category WHERE id = $2",
        category_fx.aggregate_id,
        json!({
            "id": category_fx.aggregate_id,
            "season_id": season_fx.aggregate_id,
            "name": "Oberteil",
            "order_key": "!b",
            "archived": false,
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;
    assert_projected(
        &pool,
        "SELECT to_jsonb(projection_scene_shoot) - 'updated_at' - 'start_dt' - 'end_dt' - 'created_at' \
         FROM projection_scene_shoot WHERE id = $1",
        "SELECT (updated_at = $1 AND start_dt IS NULL AND end_dt IS NULL) \
         FROM projection_scene_shoot WHERE id = $2",
        scene_shoot_fx.aggregate_id,
        json!({
            "id": scene_shoot_fx.aggregate_id,
            "scene_id": scene_fx.aggregate_id,
            "shooting_day_id": shooting_day_fx.aggregate_id,
            "planned_order": "!c",
            "actual_order": null,
            "status": "Planned",
            "notes": [],
            "continuity_photo_ids": [],
            "version": 1,
            "projector_version": PROJECTOR_VERSION,
        }),
        chain.timestamp,
    )
    .await?;

    Ok(())
}

/// Assert that a projection row equals the fixture-derived expected state.
///
/// `row_query` is a static SQL literal returning the row as `to_jsonb(...)`
/// with the timestamptz columns removed (their representation depends on the
/// session timezone); `tz_query` is a static SQL literal asserting the
/// timestamptz columns against the bound fixture timestamp (timezone-safe).
/// Every projected domain column is compared — a dropped or mis-mapped field
/// fails the contract test, not just the marker.
async fn assert_projected(
    pool: &PgPool,
    row_query: &'static str,
    tz_query: &'static str,
    id: Uuid,
    expected: Value,
    timestamp: Timestamp,
) -> Result<()> {
    let row: sqlx::types::Json<Value> = sqlx::query_scalar(row_query)
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|e| anyhow!("projection row for {row_query:?} missing: {e}"))?;
    if row.0 != expected {
        bail!(
            "projection row for {row_query:?} no longer matches the fixture:\n  got:      {}\n  expected: {}",
            serde_json::to_string_pretty(&row.0).unwrap_or_else(|_| "<unprintable>".to_string()),
            serde_json::to_string_pretty(&expected).unwrap_or_else(|_| "<unprintable>".to_string()),
        );
    }
    let timestamps_ok: bool = sqlx::query_scalar(tz_query)
        .bind(sql_ts(timestamp))
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|e| anyhow!("timestamptz check for {tz_query:?} failed: {e}"))?;
    if !timestamps_ok {
        bail!(
            "timestamptz columns of the row for {row_query:?} do not match the fixture \
             timestamp {timestamp:?}"
        );
    }
    Ok(())
}
