// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! ADR-044 (issue #1146): Tier-4 test for the SierraDB → PostgreSQL event-store
//! backfill and verifier (`migrate_event_store`).
//!
//! The test drives exactly the code the operator binary runs
//! (`infra::event_store_migration::{backfill, verify}`) against a real
//! SierraDB and a real PostgreSQL 16 container:
//!
//! 1. **Seed** six aggregates in SierraDB (`Season` with two events, `Block`,
//!    `Episode`, `Scene`, `ShootingDay`, `SceneShoot`), plus one
//!    `reservation-*` bookkeeping stream that must **not** be copied. The
//!    legacy projectors run so the PostgreSQL read model
//!    (`projection_*`, `projection_audit`) reflects those streams.
//! 2. **Backfill twice** — the first run inserts every event and the four
//!    realized ADR-036 claims, the second run inserts nothing (idempotency).
//! 3. **Verify** — every check passes, the audit `event_key` sets of SierraDB,
//!    `event_store` and `projection_audit` are identical (7 events), and
//!    `es_uniqueness_claims` holds the four derived claims.
//! 4. **Drift detection** — deleting one `projection_audit` row, one
//!    `es_events` row and one claim row each make exactly the matching check
//!    fail (the CLI turns that into exit code `1`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic are the assertion mechanism, AGENTS.md §3"
)]
mod fixtures;

use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use breakdown_core::block::events::BlockEvent;
use breakdown_core::episode::events::EpisodeEvent;
use breakdown_core::scene::events::{SceneDetails, SceneEvent, SceneSource};
use breakdown_core::scene_shoot::events::SceneShootEvent;
use breakdown_core::season::events::SeasonEvent;
use breakdown_core::shared::{
    AggregateVersion, BlockId, EpisodeId, EventMetadata, LexicalSortKey, ProjectId, Provenance,
    SceneShootId, SceneShootStatus, ShootingDayId,
};
use breakdown_core::shooting_day::events::{ShootingDayEvent, ShootingDaySource};
use infra::event_store_migration::sierra::read_stream;
use infra::event_store_migration::{BackfillReport, CheckOutcome, VerifyReport, backfill, verify};
use infra::projectors::supervisor::Supervisor;
use infra::projectors::{
    AuditProjectorHandles, ProjectorFlushConfig, spawn_ai_config_projector,
    spawn_all_audit_projectors, spawn_block_projector, spawn_character_projector,
    spawn_costume_category_projector, spawn_episode_projector, spawn_membership_projector,
    spawn_outfit_projector, spawn_photo_projector, spawn_piece_projector,
    spawn_project_membership_projector, spawn_scene_projector, spawn_scene_shoot_projector,
    spawn_season_projector, spawn_settings_projector, spawn_shooting_day_projector,
};
use infra::reservations::event::ReservationEvent;
use redis::aio::MultiplexedConnection;
use sierradb_client::{AsyncTypedCommands, EAppendOptions};
use sqlx::{PgPool, Row};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt, ReuseDirective};
use testcontainers_modules::postgres::Postgres as PostgresImage;
use uuid::Uuid;

/// Upper bound for the legacy projectors to catch up on the seeded events.
const PROJECTION_DEADLINE: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Starts a PostgreSQL 16 container and applies the real schema.
///
/// Mirrors `pg_event_store_concurrency.rs`: the shared fixture default
/// (`postgres:11-alpine`) cannot run the SQL/JSON `IS JSON OBJECT` predicate of
/// migration `20261217000001`, while CI runs `postgres:16-alpine`.
async fn spawn_postgres_16(
    max_connections: u32,
) -> Result<(PgPool, ContainerAsync<PostgresImage>)> {
    let container = fixtures::build_postgres_container_request()
        .with_tag("16-alpine")
        .with_reuse(ReuseDirective::Never)
        .start()
        .await?;
    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(5432).await?;
    let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&url)
        .await?;
    sqlx::query("SELECT 1").fetch_one(&pool).await?;
    sqlx::migrate!("../infra/migrations").run(&pool).await?;
    Ok((pool, container))
}

/// The ids of every seeded stream/aggregate, so the assertions can name them.
struct Seeded {
    project_id: ProjectId,
    season_id: Uuid,
    block_id: Uuid,
    episode_id: Uuid,
    scene_id: Uuid,
    day_id: ShootingDayId,
    scene_shoot_id: SceneShootId,
}

/// Appends one CBOR event to SierraDB the way `kameo_es` does: payload encoded
/// with `ciborium`, metadata wrapped in `kameo_es::Metadata`.
async fn append_event<T: serde::Serialize>(
    conn: &mut MultiplexedConnection,
    stream_id: &str,
    event_name: &str,
    event: &T,
    timestamp_millis: u64,
    project_id: ProjectId,
    expected: sierradb_client::ExpectedVersion,
) -> Result<()> {
    let mut payload = Vec::new();
    ciborium::into_writer(event, &mut payload).map_err(|e| anyhow!("CBOR payload: {e}"))?;
    let envelope: kameo_es::Metadata<EventMetadata> = kameo_es::Metadata {
        causation_command: None,
        causation_event: None,
        data: Some(EventMetadata {
            actor: None,
            provenance: Provenance::Human,
            project_id: Some(project_id),
        }),
    };
    let mut metadata = Vec::new();
    ciborium::into_writer(&envelope, &mut metadata).map_err(|e| anyhow!("CBOR metadata: {e}"))?;

    let options = EAppendOptions::new()
        .expected_version(expected)
        .payload(payload)
        .metadata(metadata)
        .timestamp(UNIX_EPOCH + Duration::from_millis(timestamp_millis));
    let _info: sierradb_client::AppendInfo = conn
        .eappend(stream_id, event_name, options)
        .await
        .map_err(|e| anyhow!("EAPPEND {stream_id}: {e}"))?;
    Ok(())
}

/// Seeds the six aggregates plus one `reservation-*` stream.
async fn seed_sierra(conn: &mut MultiplexedConnection, base_millis: u64) -> Result<Seeded> {
    let project_id = ProjectId::new();
    let season_id = Uuid::now_v7();
    let block_id = Uuid::now_v7();
    let episode_id = Uuid::now_v7();
    let scene_id = Uuid::now_v7();
    let day_id = ShootingDayId(Uuid::now_v7());
    let scene_shoot_id = SceneShootId(Uuid::now_v7());

    let season_stream = format!("season-{season_id}");
    append_event(
        conn,
        &season_stream,
        "SeasonCreated",
        &SeasonEvent::SeasonCreated {
            id: season_id,
            project_id,
            number: 1,
            title: Some("Staffel 1".into()),
            version: AggregateVersion::INITIAL,
        },
        base_millis,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;
    append_event(
        conn,
        &season_stream,
        "SeasonRenamed",
        &SeasonEvent::SeasonRenamed {
            id: season_id,
            title: Some("Staffel Eins".into()),
            version: AggregateVersion::INITIAL.next(),
        },
        base_millis + 10,
        project_id,
        sierradb_client::ExpectedVersion::Exact(0),
    )
    .await?;

    append_event(
        conn,
        &format!("block-{block_id}"),
        "BlockCreated",
        &BlockEvent::BlockCreated {
            id: block_id,
            season_id: breakdown_core::shared::SeasonId::from_uuid(season_id),
            project_id,
            number: 1,
            start_date: None,
            end_date: None,
            version: AggregateVersion::INITIAL,
        },
        base_millis + 20,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;

    append_event(
        conn,
        &format!("episode-{episode_id}"),
        "EpisodeCreated",
        &EpisodeEvent::EpisodeCreated {
            id: episode_id,
            block_id: BlockId::from_uuid(block_id),
            project_id,
            number: 1,
            name: Some("Episode 1".into()),
            version: AggregateVersion::INITIAL,
        },
        base_millis + 30,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;

    append_event(
        conn,
        &format!("scene-{scene_id}"),
        "SceneCreated",
        &SceneEvent::SceneCreated {
            id: scene_id,
            episode_id: EpisodeId::from_uuid(episode_id),
            details: SceneDetails {
                scene_number: Some(1),
                location: Some("Berlin".into()),
                mood: None,
                is_schedule_set: true,
                summary: None,
                script_day: None,
                scene_score: None,
                synopsis_score: None,
            },
            assigned_characters: vec![],
            source: SceneSource::Manual,
            version: AggregateVersion::INITIAL,
        },
        base_millis + 40,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;

    append_event(
        conn,
        &format!("shooting_day-{}", day_id.0),
        "ShootingDayCreated",
        &ShootingDayEvent::ShootingDayCreated {
            id: day_id,
            episode_id: EpisodeId::from_uuid(episode_id),
            label: Some("Day 1".into()),
            order_key: LexicalSortKey::new("a")?,
            date: None,
            source: ShootingDaySource::Manual,
            version: AggregateVersion::INITIAL,
        },
        base_millis + 50,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;

    append_event(
        conn,
        &format!("scene_shoot-{}", scene_shoot_id.0),
        "SceneShootPlanned",
        &SceneShootEvent::SceneShootPlanned {
            id: scene_shoot_id,
            scene_id,
            shooting_day_id: day_id,
            planned_order: LexicalSortKey::new("a")?,
            status: SceneShootStatus::Planned,
            version: AggregateVersion::INITIAL,
        },
        base_millis + 60,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;

    // A reservation-* bookkeeping stream: the migration must skip it and derive
    // the claim from `SeasonCreated` instead.
    let reservation_stream = format!("reservation-seasnum-{}-1", project_id.0.simple());
    append_event(
        conn,
        &reservation_stream,
        "ReservationReserved",
        &ReservationEvent::Reserved {
            aggregate_id: season_id,
        },
        base_millis + 70,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;

    Ok(Seeded {
        project_id,
        season_id,
        block_id,
        episode_id,
        scene_id,
        day_id,
        scene_shoot_id,
    })
}

/// Polls `count_sql` until it reaches `expected` or the deadline expires.
async fn await_row_count(
    pool: &PgPool,
    what: &str,
    count_sql: &'static str,
    expected: i64,
) -> Result<()> {
    let deadline = Instant::now() + PROJECTION_DEADLINE;
    loop {
        let count: i64 = sqlx::query_scalar(count_sql).fetch_one(pool).await?;
        if count == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("projection lag: {what} holds {count} row(s), expected {expected}");
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Waits until every required projector checkpoint reached the SierraDB
/// partition tails — the same gate `verify`'s `projector catch-up` check
/// asserts. The projectors flush their checkpoints on their own timer
/// (`ProjectorFlushConfig::test_profile`: 500 ms), so the projection rows being
/// visible does not mean the checkpoint rows are written yet; without this wait
/// the first `verify` would race the flush.
async fn await_projector_catch_up(
    pool: &PgPool,
    conn: &mut MultiplexedConnection,
    deadline: Duration,
) -> Result<()> {
    let started = Instant::now();
    let required = infra::event_store_migration::required_projection_ids();
    loop {
        let mut tails: Vec<(u16, u64)> = Vec::new();
        let partitions = infra::event_store_migration::sierra::num_partitions(conn).await?;
        for partition in 0..partitions {
            if let Some(tail) =
                infra::event_store_migration::sierra::partition_tail(conn, partition).await?
            {
                tails.push((partition, tail));
            }
        }

        let rows: Vec<(String, i16, i64)> = sqlx::query_as(
            "SELECT projection_id, partition_id, sequence FROM sierradb_event_checkpoints",
        )
        .fetch_all(pool)
        .await?;
        let mut latest = std::collections::BTreeMap::new();
        for (projection_id, partition_id, sequence) in rows {
            latest.insert((projection_id, partition_id), sequence);
        }

        let caught_up = tails.iter().all(|(partition, tail)| {
            let partition = i16::try_from(*partition).unwrap_or(i16::MAX);
            required.iter().all(|projection| {
                latest
                    .get(&(projection.clone(), partition))
                    .and_then(|sequence| u64::try_from(*sequence).ok())
                    .is_some_and(|sequence| sequence >= *tail)
            })
        });
        if caught_up {
            return Ok(());
        }
        if started.elapsed() > deadline {
            bail!(
                "projector checkpoints did not reach the {partitions} partition tails within {deadline:?}"
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Spawns the legacy projectors for the seeded categories plus their audit
/// projectors, and returns the supervisors for teardown.
/// Spawns the same projector set a production boot runs: every domain
/// projector plus every audit projector. `verify`'s `projector catch-up` gate
/// requires all of them at the source tail (`required_projection_ids`: 15
/// entity + 13 audit projections), so a subset would not be a faithful harness.
async fn spawn_projectors(pool: &PgPool, client: &Arc<redis::Client>) -> Result<Vec<Supervisor>> {
    let config = ProjectorFlushConfig::test_profile();
    let mut supervisors = vec![
        spawn_season_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_block_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_episode_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_scene_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_character_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_piece_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_outfit_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_costume_category_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_shooting_day_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_scene_shoot_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_membership_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_project_membership_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_settings_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_ai_config_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
        spawn_photo_projector(pool.clone(), Arc::clone(client), config)
            .await?
            .into_supervisor(),
    ];
    let mut audit = AuditProjectorHandles::new();
    spawn_all_audit_projectors(pool.clone(), Arc::clone(client), config, &mut audit).await?;
    supervisors.append(&mut audit.into_supervisors());
    Ok(supervisors)
}

/// Looks a named check up in a verification report.
fn check<'a>(report: &'a VerifyReport, name: &str) -> &'a CheckOutcome {
    report
        .checks
        .iter()
        .find(|check| check.name == name)
        .unwrap_or_else(|| panic!("report has no check named {name:?}"))
}

#[tokio::test]
async fn backfill_is_idempotent_and_verify_detects_drift() -> Result<()> {
    let (pool, _pg) = spawn_postgres_16(20).await?;
    let (client, mut conn, _sierra) = fixtures::spawn_sierradb().await?;

    // Start the legacy projectors first so they catch up on the seeded events
    // (they subscribe to the stream notifications).
    let supervisors = spawn_projectors(&pool, &client).await?;

    let base_millis: u64 = 1_780_000_000_000;
    let seeded = seed_sierra(&mut conn, base_millis).await?;

    // Wait until the read model reflects the seeded events: one row per
    // aggregate, 7 audit rows (season has two events), and the scene shoot.
    for (what, sql) in [
        (
            "projection_season",
            "SELECT count(*) FROM projection_season",
        ),
        ("projection_block", "SELECT count(*) FROM projection_block"),
        (
            "projection_episode",
            "SELECT count(*) FROM projection_episode",
        ),
        ("projection_scene", "SELECT count(*) FROM projection_scene"),
        (
            "projection_shooting_day",
            "SELECT count(*) FROM projection_shooting_day",
        ),
        (
            "projection_scene_shoot",
            "SELECT count(*) FROM projection_scene_shoot",
        ),
        ("projection_audit", "SELECT count(*) FROM projection_audit"),
    ] {
        let expected = if what == "projection_audit" { 7 } else { 1 };
        await_row_count(&pool, what, sql, expected).await?;
    }

    // The checkpoints lag the projection rows by one flush timer; wait for them
    // before the first `verify` so the catch-up gate is not racing the timer.
    await_projector_catch_up(&pool, &mut conn, PROJECTION_DEADLINE).await?;

    // --- backfill (first run) ------------------------------------------------
    let mut migration_conn = conn.clone();
    let first = backfill(&mut migration_conn, &pool).await?;
    assert_eq!(first.streams, 6, "six domain streams are enumerated");
    assert_eq!(
        first.events_scanned, 7,
        "seven domain events, reservation excluded"
    );
    assert_eq!(first.events_inserted, 7);
    assert_eq!(first.events_already_present, 0);
    assert_eq!(
        first.claims_inserted, 4,
        "season, block, episode, scene_shoot claim"
    );
    assert_eq!(first.claims_already_present, 0);

    // The reservation-* stream was not copied.
    let reservation_streams: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM event_store.es_streams WHERE stream_id LIKE 'reservation-%'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(reservation_streams, 0);

    // Re-reading one stream through the shared ESCAN helper is the same set the
    // backfill saw (sanity check of the source side).
    let sierra_season =
        read_stream(&mut migration_conn, &format!("season-{}", seeded.season_id)).await?;
    assert_eq!(sierra_season.len(), 2);

    // --- backfill (second run): idempotent -----------------------------------
    let second = backfill(&mut migration_conn, &pool).await?;
    assert_eq!(second.streams, 6);
    assert_eq!(second.events_scanned, 7);
    assert_eq!(second.events_inserted, 0, "a re-run must insert no event");
    assert_eq!(second.events_already_present, 7);
    assert_eq!(second.claims_inserted, 0, "a re-run must insert no claim");
    assert_eq!(second.claims_already_present, 4);

    let (event_store_events, event_store_streams): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event_store.es_events), \
                (SELECT count(*) FROM event_store.es_streams)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(event_store_events, 7);
    assert_eq!(event_store_streams, 6);

    // --- verify: all seven checks pass ---------------------------------------
    let clean = verify(&mut migration_conn, &pool).await?;
    assert!(
        clean.is_clean(),
        "verify must be clean after a successful backfill: {:?}",
        clean
            .checks
            .iter()
            .filter(|check| !check.passed())
            .collect::<Vec<_>>()
    );
    assert_eq!(clean.checks.len(), 7);
    assert!(
        check(&clean, "dependency order").passed(),
        "every cross-aggregate reference points forward: {:?}",
        check(&clean, "dependency order").mismatches
    );
    assert!(
        check(&clean, "projector catch-up").passed(),
        "every domain and audit projector is at the source tail: {:?}",
        check(&clean, "projector catch-up").mismatches
    );
    assert!(
        check(&clean, "audit event_key")
            .summary
            .contains("7 audit event_key(s)"),
        "the audit check compares all 7 keys: {}",
        check(&clean, "audit event_key").summary
    );
    assert_eq!(check(&clean, "uniqueness claims").mismatches.len(), 0);
    assert_eq!(
        check(&clean, "reservation streams excluded")
            .mismatches
            .len(),
        0
    );
    assert_eq!(check(&clean, "projection row counts").mismatches.len(), 0);

    // --- drift 1: a deleted projection_audit row ----------------------------
    let removed_audit = sqlx::query("DELETE FROM projection_audit WHERE entity_type = 'season'")
        .execute(&pool)
        .await?
        .rows_affected();
    assert_eq!(removed_audit, 2, "two season audit rows to remove");
    let after_audit_delete = verify(&mut migration_conn, &pool).await?;
    assert!(!after_audit_delete.is_clean());
    assert!(
        !check(&after_audit_delete, "audit event_key").passed(),
        "the audit check must detect the missing projection_audit rows"
    );
    assert!(
        check(&after_audit_delete, "event-store streams").passed(),
        "the event-store streams are untouched by an audit deletion"
    );

    // --- drift 2: a deleted event row -----------------------------------------
    let season_renamed_event_id: Uuid = sqlx::query_scalar(
        "SELECT event_id FROM event_store.es_events WHERE stream_id = $1 AND event_type = $2",
    )
    .bind(format!("season-{}", seeded.season_id))
    .bind("SeasonRenamed")
    .fetch_one(&pool)
    .await?;
    let removed_event = sqlx::query("DELETE FROM event_store.es_events WHERE event_id = $1")
        .bind(season_renamed_event_id)
        .execute(&pool)
        .await?
        .rows_affected();
    assert_eq!(removed_event, 1, "the seeded SeasonRenamed row to remove");
    let after_event_delete = verify(&mut migration_conn, &pool).await?;
    let streams_check = check(&after_event_delete, "event-store streams");
    assert!(!streams_check.passed(), "a missing event must be detected");
    assert!(
        streams_check
            .mismatches
            .iter()
            .any(|line| line.contains(&format!("season-{}", seeded.season_id))),
        "the mismatch names the affected stream: {:?}",
        streams_check.mismatches
    );

    // --- drift 3: a deleted uniqueness claim ---------------------------------
    let removed_claim = sqlx::query("DELETE FROM event_store.es_uniqueness_claims")
        .execute(&pool)
        .await?
        .rows_affected();
    assert_eq!(removed_claim, 4, "all four claims to remove");
    let after_claim_delete = verify(&mut migration_conn, &pool).await?;
    assert!(
        !check(&after_claim_delete, "uniqueness claims").passed(),
        "a missing claim row must be detected"
    );

    // --- drift 4: a mutated payload (content, not identity) -------------------
    // `ai_config` and `project_membership` have no audit projector, so check 1 is
    // the only place their content is compared. A season event is mutated here to
    // keep the fixture small: same event id, version and type, different content.
    let mutated_event_id: Uuid = sqlx::query_scalar(
        "SELECT event_id FROM event_store.es_events WHERE stream_id = $1 AND event_type = $2",
    )
    .bind(format!("block-{}", seeded.block_id))
    .bind("BlockCreated")
    .fetch_one(&pool)
    .await?;
    let original_payload: Vec<u8> =
        sqlx::query_scalar("SELECT payload FROM event_store.es_events WHERE event_id = $1")
            .bind(mutated_event_id)
            .fetch_one(&pool)
            .await?;
    let mut mutated: serde_json::Value = serde_json::from_slice(&original_payload)?;
    mutated["BlockCreated"]["number"] = serde_json::json!(4242);
    let mutated_payload = serde_json::to_vec(&mutated)?;
    let updated = sqlx::query("UPDATE event_store.es_events SET payload = $1 WHERE event_id = $2")
        .bind(&mutated_payload)
        .bind(mutated_event_id)
        .execute(&pool)
        .await?
        .rows_affected();
    assert_eq!(updated, 1, "one payload row to mutate");
    let after_payload_mutation = verify(&mut migration_conn, &pool).await?;
    let content_check = check(&after_payload_mutation, "event-store streams");
    assert!(
        !content_check.passed(),
        "a changed payload with the same event id must fail the content comparison"
    );
    assert!(
        content_check
            .mismatches
            .iter()
            .any(|line| line.contains("payload content differs")),
        "the mismatch names the content difference: {:?}",
        content_check.mismatches
    );

    // --- drift 5: a lagging projector (incomplete enumeration source) ---------
    let lagged = sqlx::query(
        "UPDATE sierradb_event_checkpoints SET sequence = sequence - 1 \
         WHERE projection_id = 'audit:scene'",
    )
    .execute(&pool)
    .await?
    .rows_affected();
    assert!(
        lagged >= 1,
        "the audit:scene projector holds a checkpoint row"
    );
    let after_lag = verify(&mut migration_conn, &pool).await?;
    let catch_up_check = check(&after_lag, "projector catch-up");
    assert!(
        !catch_up_check.passed(),
        "a projector behind the source tail must fail the catch-up gate"
    );
    assert!(
        catch_up_check
            .mismatches
            .iter()
            .any(|line| line.contains("audit:scene") && line.contains("behind the source tail")),
        "the mismatch names the lagging projection: {:?}",
        catch_up_check.mismatches
    );

    // --- drift 6: a partition no projector has any checkpoint row for ---------
    // The catch-up gate iterates the server's own partition set (`HELLO` →
    // `num_partitions`, `EPSEQ` per partition), not the union of checkpoint rows,
    // so a partition whose rows are gone is still compared and reported.
    let (gone_partition,): (i16,) = sqlx::query_as(
        "SELECT partition_id FROM sierradb_event_checkpoints ORDER BY partition_id LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    let deleted_checkpoints =
        sqlx::query("DELETE FROM sierradb_event_checkpoints WHERE partition_id = $1")
            .bind(gone_partition)
            .execute(&pool)
            .await?
            .rows_affected();
    assert!(
        deleted_checkpoints >= 1,
        "the partition had checkpoint rows to remove"
    );
    let after_partition_delete = verify(&mut migration_conn, &pool).await?;
    let partition_check = check(&after_partition_delete, "projector catch-up");
    assert!(
        !partition_check.passed(),
        "a partition with source events and no checkpoint row must fail the gate"
    );
    assert!(
        partition_check.mismatches.iter().any(|line| {
            line.contains(&format!("partition {gone_partition}"))
                && line.contains("no checkpoint row")
        }),
        "the mismatch names the partition and the missing row: {:?}",
        partition_check.mismatches
    );

    // --- drift 7: inverted dependencies, one row per seeded reference --------
    // A matrix over every cross-aggregate edge the fixture holds, so the check
    // is proven on the real pipeline for each reference kind, not on one
    // example: move the parent's create event behind its dependent child and
    // assert `dependency order` reports that child. Purely a `global_position`
    // change — the check reads `es_events` only, so the checkpoints the earlier
    // drifts touched do not matter.
    let edges = [
        ("season", "SeasonCreated", "block", "BlockCreated"),
        ("block", "BlockCreated", "episode", "EpisodeCreated"),
        ("episode", "EpisodeCreated", "scene", "SceneCreated"),
        (
            "episode",
            "EpisodeCreated",
            "shooting_day",
            "ShootingDayCreated",
        ),
        ("scene", "SceneCreated", "scene_shoot", "SceneShootPlanned"),
        (
            "shooting_day",
            "ShootingDayCreated",
            "scene_shoot",
            "SceneShootPlanned",
        ),
    ];
    let max_position: i64 =
        sqlx::query_scalar("SELECT max(global_position) FROM event_store.es_events")
            .fetch_one(&pool)
            .await?;
    for (parent_category, parent_event, child_category, child_event) in edges {
        let original_position: Option<i64> = sqlx::query_scalar(
            "SELECT global_position FROM event_store.es_events \
             WHERE category = $1 AND event_type = $2",
        )
        .bind(parent_category)
        .bind(parent_event)
        .fetch_optional(&pool)
        .await?;
        let original_position = original_position.unwrap_or_else(|| {
            panic!("the fixture holds one {parent_category}/{parent_event} create event")
        });
        sqlx::query(
            "UPDATE event_store.es_events SET global_position = $1 \
             WHERE category = $2 AND event_type = $3",
        )
        .bind(max_position + 1000)
        .bind(parent_category)
        .bind(parent_event)
        .execute(&pool)
        .await?;

        let after_inversion = verify(&mut migration_conn, &pool).await?;
        let dependency_check = check(&after_inversion, "dependency order");
        assert!(
            !dependency_check.passed(),
            "{child_category}/{child_event} placed before {parent_category}/{parent_event} \
             must fail the check"
        );
        assert!(
            dependency_check
                .mismatches
                .iter()
                .any(|line| line.contains(child_event) && line.contains(parent_category)),
            "the mismatch names the child event and the parent aggregate: {:?}",
            dependency_check.mismatches
        );

        // Put the parent create event back before the next matrix row.
        sqlx::query(
            "UPDATE event_store.es_events SET global_position = $1 \
             WHERE category = $2 AND event_type = $3",
        )
        .bind(original_position)
        .bind(parent_category)
        .bind(parent_event)
        .execute(&pool)
        .await?;
    }

    // The checks keep their summaries in every failure report, so the operator
    // sees what was compared next to what failed.
    let summaries: String = after_claim_delete
        .checks
        .iter()
        .map(|check| check.summary.as_str())
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(summaries.contains("audit event_key(s)"));

    // Keep the seeded ids referenced (they document what the drift checks target).
    assert_ne!(seeded.project_id.0, Uuid::nil());
    assert_ne!(seeded.block_id, seeded.episode_id);
    assert_ne!(seeded.scene_id, seeded.day_id.0);
    assert_ne!(seeded.scene_shoot_id.0, Uuid::nil());

    // Teardown: stop every projector loop this test started.
    for supervisor in supervisors {
        supervisor.stop_and_join().await;
    }
    Ok(())
}

/// The backfill report of a store with no domain streams must be all zeros (and
/// must not fail on an empty deployment).
#[tokio::test]
async fn backfill_of_an_empty_store_is_a_noop() -> Result<()> {
    let (pool, _pg) = spawn_postgres_16(5).await?;
    let (_client, mut conn, _sierra) = fixtures::spawn_sierradb().await?;

    let report: BackfillReport = backfill(&mut conn, &pool).await?;
    assert_eq!(report.streams, 0);
    assert_eq!(report.events_scanned, 0);
    assert_eq!(report.events_inserted, 0);
    assert_eq!(report.claims_inserted, 0);

    let verify_report = verify(&mut conn, &pool)
        .await
        .context("verify an empty store")?;
    assert!(verify_report.is_clean());

    // Nothing was written to `event_store`.
    let streams: i64 = sqlx::query_scalar("SELECT count(*) FROM event_store.es_streams")
        .fetch_one(&pool)
        .await?;
    assert_eq!(streams, 0);
    Ok(())
}

/// `es_streams.current_version` must be written from the source stream, not
/// left at the placeholder value.
#[tokio::test]
async fn es_streams_current_version_matches_the_highest_event() -> Result<()> {
    let (pool, _pg) = spawn_postgres_16(5).await?;
    let (_client, mut conn, _sierra) = fixtures::spawn_sierradb().await?;

    // No projectors here: seed a season stream, write its projection row by
    // hand so the enumeration finds the stream, then backfill.
    let project_id = ProjectId::new();
    let season_id = Uuid::now_v7();
    append_event(
        &mut conn,
        &format!("season-{season_id}"),
        "SeasonCreated",
        &SeasonEvent::SeasonCreated {
            id: season_id,
            project_id,
            number: 1,
            title: None,
            version: AggregateVersion::INITIAL,
        },
        1_780_000_000_000,
        project_id,
        sierradb_client::ExpectedVersion::Empty,
    )
    .await?;
    append_event(
        &mut conn,
        &format!("season-{season_id}"),
        "SeasonRenamed",
        &SeasonEvent::SeasonRenamed {
            id: season_id,
            title: Some("Renamed".into()),
            version: AggregateVersion::INITIAL.next(),
        },
        1_780_000_000_010,
        project_id,
        sierradb_client::ExpectedVersion::Exact(0),
    )
    .await?;

    sqlx::query(
        r#"
        INSERT INTO projection_season
            (id, project_id, number, title, archived, version, projector_version, updated_at)
        VALUES ($1, $2, 1, NULL, false, 2, 1, now())
        "#,
    )
    .bind(season_id)
    .bind(project_id.0)
    .execute(&pool)
    .await?;

    let report = backfill(&mut conn, &pool).await?;
    assert_eq!(report.streams, 1);
    assert_eq!(report.events_inserted, 2);
    assert_eq!(report.claims_inserted, 1);

    let row = sqlx::query(
        "SELECT current_version, category FROM event_store.es_streams WHERE stream_id = $1",
    )
    .bind(format!("season-{season_id}"))
    .fetch_one(&pool)
    .await?;
    let current_version: i64 = row.try_get("current_version")?;
    let category: String = row.try_get("category")?;
    assert_eq!(current_version, 1, "zero-based version of the second event");
    assert_eq!(category, "season");
    Ok(())
}
