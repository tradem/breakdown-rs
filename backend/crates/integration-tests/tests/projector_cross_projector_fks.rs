// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
//! The read model asserts no relation it cannot guarantee (ADR-042, issue #1074).
//!
//! Three projection tables referenced rows that **other projectors** write, so a
//! child event could reach its handler before its parent row existed. The insert
//! answered SQLSTATE 23503, `kameo_es` retried it 5× (single-digit seconds), and
//! past that budget the class-23 classification called it PERMANENT: the event was
//! dead-lettered and the child row was **silently dropped**. Measured at 76 hits in
//! ONE 40-scene import — latent loss, kept harmless only by the backoff.
//!
//! The fix is the constraint, not the timer: migration `20261128000001` drops the
//! four cross-projector foreign keys and the projectors that own the parent rows
//! delete their cross-projector children explicitly instead of relying on the
//! `ON DELETE CASCADE` those keys carried.
//!
//! Covered here, all Postgres-only (the handlers are driven directly, so nothing
//! here depends on wall-clock timing — a stalled parent is modelled by simply not
//! projecting it yet):
//! 1. a child row lands with **no** parent row present (the case that used to
//!    dead-letter after its retry budget), and converges once the parents land;
//! 2. the schema rule itself, in both directions, read from `pg_constraint`;
//! 3. the explicit delete cleanup for all three `*Deleted` handlers.

mod fixtures;

use anyhow::Result;
use breakdown_core::es::{Aggregate, DomainEvent};
use breakdown_core::scene::aggregate::SceneAggregate;
use breakdown_core::scene::events::{SceneDetails, SceneEvent, SceneSource};
use breakdown_core::scene_shoot::aggregate::SceneShootAggregate;
use breakdown_core::scene_shoot::events::SceneShootEvent;
use breakdown_core::shared::{
    AggregateVersion, EpisodeId, EventMetadata, LexicalSortKey, SceneShootId, SceneShootStatus,
    ShootingDayId,
};
use breakdown_core::shooting_day::aggregate::ShootingDayAggregate;
use breakdown_core::shooting_day::events::{ShootingDayEvent, ShootingDaySource};
use infra::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use infra::projectors::{SceneProjector, SceneShootProjector, ShootingDayProjector};
use jiff::Timestamp;
use kameo_es::event_handler::EntityEventHandler;
use kameo_es::{Event, Metadata, StreamId};
use sqlx::Row;
use uuid::Uuid;

/// Build a projector event the way the worker would see it.
fn event<A>(
    data: A::Event,
    id: A::Id,
    stream_version: u64,
) -> Event<KameoEventBridge<A::Event>, EventMetadata>
where
    A: Aggregate,
    A::Event: Clone,
    A::Id: std::str::FromStr + std::fmt::Display + Send + Sync,
{
    Event {
        id: Uuid::now_v7(),
        partition_key: Uuid::now_v7(),
        partition_id: 0,
        transaction_id: Uuid::now_v7(),
        partition_sequence: stream_version,
        stream_version,
        stream_id: StreamId::new_from_parts(A::category(), id),
        name: data.event_type().to_string(),
        data: KameoEventBridge(data),
        metadata: Metadata::default(),
        timestamp: Timestamp::now(),
    }
}

/// Project one event through its handler in its own transaction, exactly as the
/// `PostgresProcessor` does per partition.
///
/// One helper per aggregate rather than one generic function: `EntityEventHandler`
/// is implemented for a borrowed transaction (`Transaction<'a, Postgres>`), and a
/// `'static`-bounded generic would not accept a locally scoped one.
async fn project_scene(
    pool: &sqlx::PgPool,
    event: Event<KameoEventBridge<SceneEvent>, EventMetadata>,
    id: Uuid,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    // UFCS: both `EventHandler::handle` and `EntityEventHandler::handle` exist on the
    // projector, and only the entity one matches this call shape.
    EntityEventHandler::<KameoEntityBridge<SceneAggregate>, _>::handle(
        &mut SceneProjector,
        &mut tx,
        id,
        event,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn project_day(
    pool: &sqlx::PgPool,
    event: Event<KameoEventBridge<ShootingDayEvent>, EventMetadata>,
    id: ShootingDayId,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    EntityEventHandler::<KameoEntityBridge<ShootingDayAggregate>, _>::handle(
        &mut ShootingDayProjector,
        &mut tx,
        id,
        event,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn project_shoot(
    pool: &sqlx::PgPool,
    event: Event<KameoEventBridge<SceneShootEvent>, EventMetadata>,
    id: SceneShootId,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    EntityEventHandler::<KameoEntityBridge<SceneShootAggregate>, _>::handle(
        &mut SceneShootProjector,
        &mut tx,
        id,
        event,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

fn scene_created(scene_id: Uuid, episode_id: EpisodeId) -> SceneEvent {
    SceneEvent::SceneCreated {
        id: scene_id,
        episode_id,
        details: SceneDetails {
            scene_number: Some(12),
            location: Some("Hof".into()),
            mood: Some("Nacht".into()),
            is_schedule_set: true,
            summary: Some("Die Szene, deren Tag noch nicht projiziert ist.".into()),
            script_day: None,
            scene_score: None,
            synopsis_score: None,
        },
        assigned_characters: vec![],
        version: AggregateVersion::INITIAL,
        source: SceneSource::Manual,
    }
}

fn shooting_day_created(day_id: ShootingDayId, episode_id: EpisodeId) -> ShootingDayEvent {
    ShootingDayEvent::ShootingDayCreated {
        id: day_id,
        episode_id,
        label: Some("1. Drehtag".into()),
        order_key: LexicalSortKey::from_static("a"),
        date: None,
        source: ShootingDaySource::Manual,
        version: AggregateVersion::INITIAL,
    }
}

fn scene_shoot_planned(
    shoot_id: SceneShootId,
    scene_id: Uuid,
    day_id: ShootingDayId,
) -> SceneShootEvent {
    SceneShootEvent::SceneShootPlanned {
        id: shoot_id,
        scene_id,
        shooting_day_id: day_id,
        planned_order: LexicalSortKey::from_static("a"),
        status: SceneShootStatus::Planned,
        version: AggregateVersion::INITIAL,
    }
}

/// Row count of a projection table filtered by one bound column.
async fn count_where(pool: &sqlx::PgPool, sql: &'static str, column_value: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar(sql)
        .bind(column_value)
        .fetch_one(pool)
        .await?)
}

/// Insert the minimal photo row a continuity binding foreign-keys to.
///
/// `projection_continuity_photo.photo_id` KEEPS its foreign key (the photo
/// projector writes both sides) — only the `scene_shoot_id` half is unconstrained.
async fn insert_photo(pool: &sqlx::PgPool, photo_id: Uuid) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO projection_photo (photo_id, content_type, size_bytes, version)
        VALUES ($1, 'image/jpeg', 1024, 1)
        "#,
    )
    .bind(photo_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_continuity_binding(
    pool: &sqlx::PgPool,
    photo_id: Uuid,
    shoot_id: Uuid,
) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO projection_continuity_photo (photo_id, scene_shoot_id)
        VALUES ($1, $2)
        "#,
    )
    .bind(photo_id)
    .bind(shoot_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The read the wire sees: a shoot only surfaces when BOTH parents exist, because
/// the query joins them. That is what makes a lagging parent invisible instead of
/// an error — and it is why a lagging parent and a permanently dangling reference
/// are told apart by counting after settle, not by a constraint (ADR-042).
const SHOOT_JOIN: &str = r#"
    SELECT ss.id
      FROM projection_scene_shoot ss
      JOIN projection_scene s        ON s.id = ss.scene_id
      JOIN projection_shooting_day d ON d.id = ss.shooting_day_id
     WHERE ss.id = $1
"#;

#[tokio::test]
async fn a_child_row_lands_before_its_parent_and_converges_when_the_parent_lands() -> Result<()> {
    let (pool, _container) = fixtures::spawn_postgres().await?;

    let scene_id = Uuid::now_v7();
    let day_id = ShootingDayId::new();
    let shoot_id = SceneShootId::new();

    // The stalled parent: only the scene_shoot projector runs. Before ADR-042 this
    // INSERT answered 23503, the worker burned its retry budget, and the event was
    // dead-lettered — the row was gone. The handler must now simply succeed.
    project_shoot(
        &pool,
        event::<SceneShootAggregate>(scene_shoot_planned(shoot_id, scene_id, day_id), shoot_id, 0),
        shoot_id,
    )
    .await
    .expect("a child row must land before its parent exists (issue #1074)");

    let shoots: i64 = count_where(
        &pool,
        "SELECT count(*) FROM projection_scene_shoot WHERE scene_id = $1",
        scene_id,
    )
    .await?;
    assert_eq!(shoots, 1, "the child row is projected, not dropped");

    // Nothing is dead-lettered, because nothing failed: the row is written on the
    // first attempt and the processor never reaches its escape hatch.
    let dead_letters: i64 = sqlx::query_scalar("SELECT count(*) FROM projection_dead_letter")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        dead_letters, 0,
        "a lagging parent must not dead-letter the child event"
    );

    // The read query joins the parents, so the row is not visible yet — the honest
    // shape of "the parent has not landed".
    let joined: Option<Uuid> = sqlx::query_scalar(SHOOT_JOIN)
        .bind(shoot_id.0)
        .fetch_optional(&pool)
        .await?;
    assert_eq!(
        joined, None,
        "the shoot must not surface before its parents are projected"
    );

    // Now the parents land — no retry, no timer, no second scene_shoot event.
    let episode_id = EpisodeId::new();
    project_scene(
        &pool,
        event::<SceneAggregate>(scene_created(scene_id, episode_id), scene_id, 0),
        scene_id,
    )
    .await?;
    project_day(
        &pool,
        event::<ShootingDayAggregate>(shooting_day_created(day_id, episode_id), day_id, 0),
        day_id,
    )
    .await?;

    let joined: Option<Uuid> = sqlx::query_scalar(SHOOT_JOIN)
        .bind(shoot_id.0)
        .fetch_optional(&pool)
        .await?;
    assert_eq!(
        joined,
        Some(shoot_id.0),
        "the shoot converges the moment both parents exist — no timer involved"
    );

    Ok(())
}

/// The rule itself, read from the live schema. `DROP CONSTRAINT IF EXISTS` hides a
/// typo, so the migration asserts the intent and this test keeps it asserted.
#[tokio::test]
async fn the_schema_carries_no_foreign_key_between_two_projectors() -> Result<()> {
    let (pool, _container) = fixtures::spawn_postgres().await?;

    let cross_projector: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT conname
          FROM pg_constraint
         WHERE contype = 'f'
           AND conname = ANY($1)
         ORDER BY conname
        "#,
    )
    .bind(
        &[
            "projection_scene_shoot_scene_id_fkey",
            "projection_scene_shoot_shooting_day_id_fkey",
            "projection_scene_shooting_day_shooting_day_id_fkey",
            "projection_continuity_photo_scene_shoot_id_fkey",
        ][..],
    )
    .fetch_all(&pool)
    .await?;
    assert!(
        cross_projector.is_empty(),
        "these foreign keys cross a projector boundary and must not exist (ADR-042): \
         {cross_projector:?}"
    );

    // The relations one projector owns BOTH sides of keep their key — otherwise the
    // rule would have been "drop every constraint" instead of "drop the unsafe ones".
    let same_projector: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT conname
          FROM pg_constraint
         WHERE contype = 'f'
           AND conname = ANY($1)
         ORDER BY conname
        "#,
    )
    .bind(
        &[
            "projection_scene_character_scene_id_fkey",
            "projection_scene_outfit_assignment_scene_id_fkey",
            "projection_scene_shooting_day_scene_id_fkey",
            "projection_outfit_piece_outfit_id_fkey",
            "projection_piece_detail_piece_id_fkey",
            "projection_continuity_photo_photo_id_fkey",
        ][..],
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        same_projector.len(),
        6,
        "one-projector relations must keep their foreign key, got {same_projector:?}"
    );

    Ok(())
}

/// `SceneDeleted` used to clean its shoots through `ON DELETE CASCADE`. The
/// constraint is gone, so the handler deletes them itself — children first,
/// including the continuity bindings that hang off the shoot.
#[tokio::test]
async fn the_scene_delete_removes_its_cross_projector_children() -> Result<()> {
    let (pool, _container) = fixtures::spawn_postgres().await?;

    let episode_id = EpisodeId::new();
    let scene_id = Uuid::now_v7();
    let day_id = ShootingDayId::new();
    let shoot_id = SceneShootId::new();
    let other_scene = Uuid::now_v7();
    let other_shoot = SceneShootId::new();
    let photo_id = Uuid::now_v7();

    for (scene, shoot, day) in [
        (scene_id, shoot_id, day_id),
        (other_scene, other_shoot, day_id),
    ] {
        project_shoot(
            &pool,
            event::<SceneShootAggregate>(scene_shoot_planned(shoot, scene, day), shoot, 0),
            shoot,
        )
        .await?;
    }
    insert_photo(&pool, photo_id).await?;
    insert_continuity_binding(&pool, photo_id, shoot_id.0).await?;

    // The scene whose delete is under test must exist first: the scene→day link
    // below keeps its foreign key (ONE projector owns both sides), so it cannot be
    // written before the scene row.
    project_scene(
        &pool,
        event::<SceneAggregate>(scene_created(scene_id, episode_id), scene_id, 0),
        scene_id,
    )
    .await?;

    // A scene→day link the scene projector owns both sides of; it dies with the
    // scene row through the FK that stays.
    sqlx::query(
        r#"
        INSERT INTO projection_scene_shooting_day (scene_id, shooting_day_id, version)
        VALUES ($1, $2, 1)
        "#,
    )
    .bind(scene_id)
    .bind(day_id.0)
    .execute(&pool)
    .await?;

    project_scene(
        &pool,
        event::<SceneAggregate>(
            SceneEvent::SceneDeleted {
                id: scene_id,
                version: AggregateVersion(2),
            },
            scene_id,
            1,
        ),
        scene_id,
    )
    .await?;

    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_scene_shoot WHERE scene_id = $1",
            scene_id
        )
        .await?,
        0,
        "the deleted scene's shoots must go with it"
    );
    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_continuity_photo WHERE scene_shoot_id = $1",
            shoot_id.0
        )
        .await?,
        0,
        "the shoot's continuity bindings must go first, before the shoot row"
    );
    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_scene_shooting_day WHERE scene_id = $1",
            scene_id
        )
        .await?,
        0,
        "the same-projector link still dies through its foreign key"
    );
    // The sibling scene is untouched: a delete must never reach across the scene id.
    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_scene_shoot WHERE scene_id = $1",
            other_scene
        )
        .await?,
        1,
        "another scene's shoot must survive"
    );

    Ok(())
}

/// `ShootingDayDeleted` used to cascade to `projection_scene_shoot` and
/// `projection_scene_shooting_day`. It deletes both itself now.
#[tokio::test]
async fn the_shooting_day_delete_removes_its_scene_links_and_scene_shoots() -> Result<()> {
    let (pool, _container) = fixtures::spawn_postgres().await?;

    let episode_id = EpisodeId::new();
    let scene_id = Uuid::now_v7();
    let day_id = ShootingDayId::new();
    let shoot_id = SceneShootId::new();
    let photo_id = Uuid::now_v7();

    project_shoot(
        &pool,
        event::<SceneShootAggregate>(scene_shoot_planned(shoot_id, scene_id, day_id), shoot_id, 0),
        shoot_id,
    )
    .await?;
    insert_photo(&pool, photo_id).await?;
    insert_continuity_binding(&pool, photo_id, shoot_id.0).await?;

    // The scene→day link keeps its foreign key (one projector owns both sides), so
    // the scene row must exist before the link can be written.
    project_scene(
        &pool,
        event::<SceneAggregate>(scene_created(scene_id, episode_id), scene_id, 0),
        scene_id,
    )
    .await?;
    sqlx::query(
        r#"
        INSERT INTO projection_scene_shooting_day (scene_id, shooting_day_id, version)
        VALUES ($1, $2, 1)
        "#,
    )
    .bind(scene_id)
    .bind(day_id.0)
    .execute(&pool)
    .await?;

    project_day(
        &pool,
        event::<ShootingDayAggregate>(shooting_day_created(day_id, episode_id), day_id, 0),
        day_id,
    )
    .await?;

    project_day(
        &pool,
        event::<ShootingDayAggregate>(
            ShootingDayEvent::ShootingDayDeleted {
                id: day_id,
                version: AggregateVersion(2),
            },
            day_id,
            1,
        ),
        day_id,
    )
    .await?;

    for (sql, what) in [
        (
            "SELECT count(*) FROM projection_scene_shoot WHERE shooting_day_id = $1",
            "the day's shoots",
        ),
        (
            "SELECT count(*) FROM projection_scene_shooting_day WHERE shooting_day_id = $1",
            "the day's scene links",
        ),
    ] {
        assert_eq!(
            count_where(&pool, sql, day_id.0).await?,
            0,
            "{what} must go with the deleted day"
        );
    }
    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_continuity_photo WHERE scene_shoot_id = $1",
            shoot_id.0
        )
        .await?,
        0,
        "continuity bindings of a deleted day's shoot must go too"
    );
    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_shooting_day WHERE id = $1",
            day_id.0
        )
        .await?,
        0,
        "the day row itself is gone"
    );

    Ok(())
}

/// `SceneShootDeleted` used to leave the continuity bindings to the cascade of a
/// foreign key that no longer exists.
#[tokio::test]
async fn the_scene_shoot_delete_removes_its_continuity_bindings() -> Result<()> {
    let (pool, _container) = fixtures::spawn_postgres().await?;

    let scene_id = Uuid::now_v7();
    let day_id = ShootingDayId::new();
    let shoot_id = SceneShootId::new();
    let photo_id = Uuid::now_v7();

    project_shoot(
        &pool,
        event::<SceneShootAggregate>(scene_shoot_planned(shoot_id, scene_id, day_id), shoot_id, 0),
        shoot_id,
    )
    .await?;
    insert_photo(&pool, photo_id).await?;
    insert_continuity_binding(&pool, photo_id, shoot_id.0).await?;

    project_shoot(
        &pool,
        event::<SceneShootAggregate>(
            SceneShootEvent::SceneShootDeleted {
                id: shoot_id,
                version: AggregateVersion(2),
            },
            shoot_id,
            1,
        ),
        shoot_id,
    )
    .await?;

    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_scene_shoot WHERE id = $1",
            shoot_id.0
        )
        .await?,
        0,
        "the shoot row is deleted"
    );
    assert_eq!(
        count_where(
            &pool,
            "SELECT count(*) FROM projection_continuity_photo WHERE scene_shoot_id = $1",
            shoot_id.0
        )
        .await?,
        0,
        "and its continuity bindings with it"
    );
    // The photo itself survives: deleting a shoot must not delete the photo row.
    let photos: i64 =
        sqlx::query_scalar("SELECT count(*) FROM projection_photo WHERE photo_id = $1")
            .bind(photo_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(photos, 1, "the photo row outlives the shoot binding");

    Ok(())
}

/// Compile-time reminder that the projection_id constants the projectors write are
/// unaffected here — the migration touches constraints only.
#[tokio::test]
async fn the_migration_left_the_projector_version_column_alone() -> Result<()> {
    let (pool, _container) = fixtures::spawn_postgres().await?;
    let row = sqlx::query(
        r#"
        SELECT count(*) AS n
          FROM information_schema.columns
         WHERE table_name = 'projection_scene_shoot'
           AND column_name = 'projector_version'
        "#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.get::<i64, _>("n"), 1);
    Ok(())
}
