// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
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
//! Category A + B: Command-adapter integration tests.
//!
//! Full path: command → SierraDB → projector → Postgres projection.
//! Mutants killed = assert return value ≠ nil + projection row exists.

mod fixtures;

use std::time::Duration;

use anyhow::Result;
use breakdown_core::block::commands::CreateBlock;
use breakdown_core::block::ports::{BlockCommands, BlockRepository};
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::character::commands::{CreateCharacter, UpdateContactInfo, UpdateMeasurements};
use breakdown_core::character::events::{CharacterMeasurements, ContactInfo};
use breakdown_core::character::ports::{CharacterCommands, CharacterRepository};
use breakdown_core::episode::commands::CreateEpisode;
use breakdown_core::episode::ports::{EpisodeCommands, EpisodeRepository};
use breakdown_core::error::DomainError;
use breakdown_core::photo::commands::{NormalizeOriginal, UploadPhoto};
use breakdown_core::photo::ports::PhotoCommands;
use breakdown_core::piece::commands::{CreatePiece, SetPieceCategory};
use breakdown_core::piece::events::PieceDetail;
use breakdown_core::piece::ports::{PieceCommands, PieceRepository};
use breakdown_core::scene::commands::{AssignCharacter, CreateScene};
use breakdown_core::scene::events::{SceneDetails, SceneSource};
use breakdown_core::scene::ports::{SceneCommands, SceneRepository};
use breakdown_core::scene_shoot::commands::{PlanSceneShoot, StartSceneShoot};
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::commands::CreateSeason;
use breakdown_core::season::ports::{SeasonCommands, SeasonRepository};
use breakdown_core::shared::{
    AggregateVersion, BlockId, CostumeCategoryId, EpisodeId, LexicalSortKey, PhotoId, ProjectId,
    SceneShootId, SeasonId, ShootingDayId,
};
use breakdown_core::shooting_day::commands::{CreateShootingDay, WrapShootingDay};
use breakdown_core::shooting_day::events::ShootingDaySource;
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use rust_decimal::Decimal;
use uuid::Uuid;

fn test_user() -> breakdown_core::shared::UserId {
    breakdown_core::shared::UserId("test-user".into())
}

/// Seed a fresh season (and, if needed, an episode) into the projectors,
/// returning the generated ids.  Must be called BEFORE any command that
/// references season_id / episode_id.
async fn seed_season(pool: &sqlx::PgPool) -> (uuid::Uuid, uuid::Uuid) {
    // Create a season.
    let project_id = uuid::Uuid::now_v7();
    let season_id = uuid::Uuid::now_v7();
    {
        let season_cmd = infra::event_store::SeasonCommandsImpl::new_postgres(pool.clone());
        let cmd = CreateSeason {
            id: season_id,
            project_id: ProjectId(project_id),
            number: 1,
            title: Some("Test Season".into()),
        };
        season_cmd
            .create(test_user(), cmd)
            .await
            .expect("season_create");
    }
    await_proj(pool, "projection_season", season_id).await;
    (season_id, project_id)
}

/// Seed a season + episode hierarchy, returning (season_id, episode_id).
async fn seed_season_and_episode(pool: &sqlx::PgPool) -> (uuid::Uuid, uuid::Uuid) {
    let (season_id, project_id) = seed_season(pool).await;
    // Create an episode.  The episode command stores block_id + project_id
    // directly — no cross-reference validation is performed by the command
    // adapter.
    let episode_id = uuid::Uuid::now_v7();
    {
        let ep_cmd = infra::event_store::EpisodeCommandsImpl::new_postgres(pool.clone());
        let cmd = CreateEpisode {
            id: episode_id,
            block_id: BlockId(season_id),
            project_id: ProjectId(project_id),
            number: 1,
            name: Some("Test Episode".into()),
        };
        ep_cmd
            .create(test_user(), cmd)
            .await
            .expect("episode_create");
    }
    await_proj(pool, "projection_episode", episode_id).await;
    (season_id, episode_id)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Determine the primary-key column used in a projection table.
fn pk_column_for(table: &str) -> &str {
    match table {
        "projection_scene_character" => "scene_id",
        "projection_piece_detail" | "projection_piece_photo" => "piece_id",
        // All other major projection tables use `id` as primary key.
        _ => "id",
    }
}

/// Wait for a projection row (up to 15 s for eventual consistency),
/// verifying the `version` column is at least `min_version`.
async fn await_proj(pool: &sqlx::PgPool, table: &str, id: Uuid) {
    await_proj_version(pool, table, id, 1).await;
}

/// Wait for a projection row whose `version` >= `min_version`.
/// If `min_version` is 0, this falls back to existence-only checking
/// (useful for child-table joins like projection_scene_character).
async fn await_proj_version(pool: &sqlx::PgPool, table: &str, id: Uuid, min_version: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let col = pk_column_for(table);
    let query = if min_version > 0 {
        format!(r#"SELECT version FROM "{table}" WHERE {col} = $1"#)
    } else {
        format!(r#"SELECT EXISTS(SELECT 1 FROM "{table}" WHERE {col} = $1)"#)
    };
    let mut interval = tokio::time::interval(Duration::from_millis(150));
    loop {
        interval.tick().await;
        assert!(
            std::time::Instant::now() <= deadline,
            "{table}({}) not projected{}",
            id,
            if min_version > 0 {
                format!(" (expected version >= {min_version})")
            } else {
                String::new()
            }
        );
        let result = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id)
            .fetch_optional(pool)
            .await
            .unwrap();

        if min_version > 0 {
            // Check that the row exists AND version >= min_version
            if let Some(row) = result {
                let version: i64 = sqlx::Row::try_get(&row, 0).unwrap();
                if version >= min_version as i64 {
                    return;
                }
            }
        } else {
            // Existence-only check: EXISTS() always returns one row
            let exists: bool = sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(query.as_str()))
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap();
            if exists {
                return;
            }
        }
    }
}

/// The projectors `init` starts, owned by the caller for the case's duration.
///
/// They used to be pushed into a process-wide registry inside `infra`, which is
/// why this helper could return just the pools. Since issue #1066 a projector is
/// only alive while its owner holds the `Supervisor`, so `init` hands the set
/// back and every case binds it — dropping it at the end of the case stops the
/// loops it started (and nothing else).
type Projectors = Vec<infra::projectors::supervisor::Supervisor>;

/// Spin up: one postgres container + all PostgreSQL projectors
/// (ADR-044, issue #1147).
async fn init() -> Result<(
    Projectors,
    sqlx::PgPool,
    testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
)> {
    let (pool, pg_guard) = fixtures::spawn_postgres().await?;
    let projectors = infra::pg_projectors::spawn_all_pg_domain_projectors(&pool)?;
    Ok((projectors, pool, pg_guard))
}

// ---------------------------------------------------------------------------
// Scene
// ---------------------------------------------------------------------------

#[tokio::test]
async fn scene_create() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (_season_id, episode_id) = seed_season_and_episode(&pool).await;
    let scene_cmd = infra::event_store::SceneCommandsImpl::new_postgres(pool.clone());
    let scene_repo = infra::queries::SceneRepositoryImpl::new(pool.clone());

    let scene_id = Uuid::now_v7();
    let episode_id = EpisodeId(episode_id);

    let cmd = breakdown_core::scene::commands::CreateScene {
        id: scene_id,
        episode_id,
        project_id: Some(ProjectId::new()),
        details: SceneDetails {
            scene_score: None,
            synopsis_score: None,
            scene_number: Some(42),
            location: Some("Berlin".into()),
            mood: Some("dark".into()),
            is_schedule_set: true,
            summary: None,
            script_day: None,
        },
        source: SceneSource::Manual,
    };

    let (rid, rv) = scene_cmd.create(test_user(), cmd).await?;
    assert_ne!(rid, Uuid::nil());
    assert_eq!(rid, scene_id);
    assert!(rv.0 >= 1, "version {}", rv.0);

    await_proj(&pool, "projection_scene", scene_id).await;
    let v = scene_repo.find_by_id(scene_id).await?;
    assert_eq!(v.scene_number, Some(42));
    assert_eq!(v.location, Some("Berlin".into()));
    Ok(())
}

#[tokio::test]
async fn scene_update_details() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (_season_id, episode_id) = seed_season_and_episode(&pool).await;
    let scene_cmd = infra::event_store::SceneCommandsImpl::new_postgres(pool.clone());
    let scene_repo = infra::queries::SceneRepositoryImpl::new(pool.clone());

    let scene_id = Uuid::now_v7();

    let episode_id = EpisodeId(episode_id);
    let cmd = breakdown_core::scene::commands::CreateScene {
        id: scene_id,
        episode_id,
        project_id: Some(ProjectId::new()),
        details: SceneDetails {
            scene_score: None,
            synopsis_score: None,
            scene_number: Some(1),
            location: Some("A".into()),
            mood: Some("A".into()),
            is_schedule_set: false,
            summary: None,
            script_day: None,
        },
        source: SceneSource::Manual,
    };
    let (_id, ver) = scene_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_scene", scene_id).await;

    let ver2 = scene_cmd
        .update_details(
            test_user(),
            breakdown_core::scene::commands::UpdateSceneDetails {
                id: scene_id,
                details: SceneDetails {
                    scene_score: None,
                    synopsis_score: None,
                    scene_number: Some(99),
                    location: Some("Updated".into()),
                    mood: Some("bright".into()),
                    is_schedule_set: true,
                    summary: None,
                    script_day: None,
                },
                project_id: Some(ProjectId::new()),
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    // Wait for the *update* to be projected, not just the create (min_version 1
    // would return immediately on the stale create row).
    await_proj_version(&pool, "projection_scene", scene_id, ver2.0 as u64).await;
    assert_eq!(
        scene_repo.find_by_id(scene_id).await?.scene_number,
        Some(99)
    );
    Ok(())
}

#[tokio::test]
async fn scene_assign_remove_character() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (_season_id, episode_id) = seed_season_and_episode(&pool).await;
    let scene_cmd = infra::event_store::SceneCommandsImpl::new_postgres(pool.clone());
    let scene_repo = infra::queries::SceneRepositoryImpl::new(pool.clone());

    let scene_id = Uuid::now_v7();
    let episode_id = EpisodeId(episode_id);
    let char_id = Uuid::now_v7();

    let cmd = breakdown_core::scene::commands::CreateScene {
        id: scene_id,
        episode_id,
        project_id: Some(ProjectId::new()),
        details: SceneDetails {
            scene_score: None,
            synopsis_score: None,
            scene_number: Some(1),
            location: None,
            mood: None,
            is_schedule_set: false,
            summary: None,
            script_day: None,
        },
        source: SceneSource::Manual,
    };
    let (_id, ver) = scene_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_scene", scene_id).await;

    let ver2 = scene_cmd
        .assign_character(
            test_user(),
            AssignCharacter {
                id: scene_id,
                character_id: char_id,
                project_id: Some(ProjectId::new()),
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    await_proj_version(&pool, "projection_scene", scene_id, ver2.0 as u64).await;
    await_proj_version(&pool, "projection_scene_character", scene_id, 0).await;
    let v = scene_repo.find_by_id(scene_id).await?;
    assert_eq!(v.assigned_characters.len(), 1);

    let ver3 = scene_cmd
        .remove_character(
            test_user(),
            breakdown_core::scene::commands::RemoveCharacter {
                id: scene_id,
                character_id: char_id,
                project_id: Some(ProjectId::new()),
                version: ver2,
            },
        )
        .await?;
    assert!(ver3.0 > ver2.0);

    await_proj_version(&pool, "projection_scene", scene_id, ver3.0 as u64).await;
    let v = scene_repo.find_by_id(scene_id).await?;
    assert!(v.assigned_characters.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// Character
// ---------------------------------------------------------------------------

#[tokio::test]
async fn character_create() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (season_id, _project_id) = seed_season(&pool).await;
    let char_cmd = infra::event_store::CharacterCommandsImpl::new_postgres(pool.clone());
    let char_repo = infra::queries::CharacterRepositoryImpl::new(pool.clone());

    let char_id = Uuid::now_v7();

    let cmd = CreateCharacter {
        id: char_id,
        season_id: SeasonId(season_id),
        project_id: Some(ProjectId::new()),
        name: "Hero".into(),
        category: CharacterCategory::MainCast,
    };

    let (rid, rv) = char_cmd.create(test_user(), cmd).await?;
    assert_ne!(rid, Uuid::nil());
    assert_eq!(rid, char_id);
    assert!(rv.0 >= 1);

    await_proj(&pool, "projection_character", char_id).await;
    let v = char_repo.find_by_id(char_id).await?;
    assert_eq!(v.name, "Hero");
    Ok(())
}

#[tokio::test]
async fn character_update_measurements() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (season_id, _project_id) = seed_season(&pool).await;
    let char_cmd = infra::event_store::CharacterCommandsImpl::new_postgres(pool.clone());
    let char_repo = infra::queries::CharacterRepositoryImpl::new(pool.clone());

    let char_id = Uuid::now_v7();

    let cmd = CreateCharacter {
        id: char_id,
        season_id: SeasonId(season_id),
        project_id: Some(ProjectId::new()),
        name: "Test".into(),
        category: CharacterCategory::Guest,
    };
    let (_id, ver) = char_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_character", char_id).await;

    let ver2 = char_cmd
        .update_measurements(
            test_user(),
            UpdateMeasurements {
                id: char_id,
                measurements: CharacterMeasurements {
                    height: Some(Decimal::from(180)),
                    weight: Some(Decimal::from(75)),
                    ..Default::default()
                },
                project_id: Some(ProjectId::new()),
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    await_proj_version(&pool, "projection_character", char_id, ver2.0 as u64).await;
    let v = char_repo.find_by_id(char_id).await?;
    assert_eq!(v.measurements.height, Some(Decimal::from(180)));
    Ok(())
}

#[tokio::test]
async fn character_update_contact_info() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (season_id, _project_id) = seed_season(&pool).await;
    let char_cmd = infra::event_store::CharacterCommandsImpl::new_postgres(pool.clone());
    let char_repo = infra::queries::CharacterRepositoryImpl::new(pool.clone());

    let char_id = Uuid::now_v7();

    let cmd = CreateCharacter {
        id: char_id,
        season_id: SeasonId(season_id),
        project_id: Some(ProjectId::new()),
        name: "Test".into(),
        category: CharacterCategory::Guest,
    };
    let (_id, ver) = char_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_character", char_id).await;

    let ver2 = char_cmd
        .update_contact_info(
            test_user(),
            UpdateContactInfo {
                id: char_id,
                contact_info: ContactInfo {
                    email: Some("test@example.com".into()),
                    phone: Some("+49-123".into()),
                },
                project_id: Some(ProjectId::new()),
                version: ver,
            },
        )
        .await?;

    await_proj_version(&pool, "projection_character", char_id, ver2.0 as u64).await;
    let v = char_repo.find_by_id(char_id).await?;
    assert_eq!(v.contact.email, Some("test@example.com".into()));
    Ok(())
}

// ---------------------------------------------------------------------------
// Piece
// ---------------------------------------------------------------------------

#[tokio::test]
async fn piece_create() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();

    let cmd = CreatePiece {
        id: piece_id,
        name: "Fundus-Piece".to_string(),
        category_id: None,
        season_id: None,
        project_id: None,
    };

    let (rid, rv) = piece_cmd.create(test_user(), cmd).await?;
    assert_ne!(rid, Uuid::nil());
    assert_eq!(rid, piece_id);
    assert!(rv.0 >= 1);

    await_proj(&pool, "projection_piece", piece_id).await;
    let v = piece_repo.find_by_id(piece_id).await?;
    assert!(v.details.is_empty());
    assert!(v.photos.is_empty());
    Ok(())
}

#[tokio::test]
async fn piece_notes() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();

    let cmd = CreatePiece {
        id: piece_id,
        name: "Fundus-Piece".to_string(),
        category_id: None,
        season_id: None,
        project_id: None,
    };
    let (_id, ver) = piece_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_piece", piece_id).await;

    let ver2 = piece_cmd
        .update_notes(
            test_user(),
            breakdown_core::piece::commands::UpdatePieceNotes {
                id: piece_id,
                notes: "Blue dress".into(),
                project_id: None,
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver2.0 as u64).await;
    assert_eq!(piece_repo.find_by_id(piece_id).await?.notes, "Blue dress");
    Ok(())
}

#[tokio::test]
async fn piece_set_category_noop_redelivery_succeeds() -> Result<()> {
    // Issue #543 state-based no-op, through the PRODUCTION adapter
    // (CodeRabbit review): re-setting the category the piece already
    // carries emits no event; the adapter must return Ok with the unchanged
    // version, never a 409 "command produced no events".
    let (_projectors, pool, _pg) = init().await?;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();
    let category_id = CostumeCategoryId::new();
    let (_id, ver) = piece_cmd
        .create(
            test_user(),
            CreatePiece {
                id: piece_id,
                name: "Fundus-Piece".to_string(),
                category_id: None,
                season_id: None,
                project_id: None,
            },
        )
        .await?;

    let ver2 = piece_cmd
        .set_category(
            test_user(),
            SetPieceCategory {
                id: piece_id,
                category_id: Some(category_id),
                project_id: None,
                version: ver,
            },
        )
        .await?;
    assert_eq!(ver2, ver.next());

    // Re-set the SAME category with the fence the previous ack returned —
    // the aggregate is a no-op; the adapter must surface a success.
    let ver3 = piece_cmd
        .set_category(
            test_user(),
            SetPieceCategory {
                id: piece_id,
                category_id: Some(category_id),
                project_id: None,
                version: ver2,
            },
        )
        .await?;
    assert_eq!(ver3, ver2, "no-op returns the unchanged version");

    // The projection still carries the category, unchanged.
    await_proj_version(&pool, "projection_piece", piece_id, ver2.0 as u64).await;
    let view = piece_repo.find_by_id(piece_id).await?;
    assert_eq!(view.category_id, Some(category_id));
    Ok(())
}

#[tokio::test]
async fn piece_set_category_clear_empty_succeeds() -> Result<()> {
    // Issue #543: clearing an already-uncategorised piece is likewise a
    // state-based no-op and must succeed through the production adapter.
    let (_projectors, pool, _pg) = init().await?;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();
    let (_id, ver) = piece_cmd
        .create(
            test_user(),
            CreatePiece {
                id: piece_id,
                name: "Fundus-Piece".to_string(),
                category_id: None,
                season_id: None,
                project_id: None,
            },
        )
        .await?;

    let ver2 = piece_cmd
        .set_category(
            test_user(),
            SetPieceCategory {
                id: piece_id,
                category_id: None,
                project_id: None,
                version: ver,
            },
        )
        .await?;
    assert_eq!(
        ver2, ver,
        "clearing an empty category is an unchanged no-op"
    );

    await_proj_version(&pool, "projection_piece", piece_id, ver.0).await;
    let view = piece_repo.find_by_id(piece_id).await?;
    assert_eq!(view.category_id, None);
    Ok(())
}

#[tokio::test]
async fn piece_assign_unassign() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (season_id, _project_id) = seed_season(&pool).await;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let char_cmd = infra::event_store::CharacterCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();
    let char_id = Uuid::now_v7();

    // `projection_piece.character_id` has a FOREIGN KEY to
    // `projection_character(id)` (see migration 20250623000001). Assigning a
    // piece to a non-existent character makes the projector's UPDATE fail
    // with an FK violation, which kills the projector epoch and restarts it
    // in a loop — the projection never advances past the create. Create the
    // character first and wait for its projection so the FK is satisfied.
    char_cmd
        .create(
            test_user(),
            CreateCharacter {
                id: char_id,
                season_id: SeasonId(season_id),
                project_id: Some(ProjectId::new()),
                name: "Wearer".into(),
                category: CharacterCategory::Guest,
            },
        )
        .await?;
    await_proj(&pool, "projection_character", char_id).await;

    let cmd = CreatePiece {
        id: piece_id,
        name: "Fundus-Piece".to_string(),
        category_id: None,
        season_id: None,
        project_id: None,
    };
    let (_id, ver) = piece_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_piece", piece_id).await;

    let season = breakdown_core::shared::SeasonId::new();
    let ver2 = piece_cmd
        .add_to_season(
            test_user(),
            breakdown_core::piece::commands::AddPieceToSeason {
                id: piece_id,
                season_id: season,
                project_id: None,
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver2.0 as u64).await;
    assert_eq!(
        piece_repo.find_by_id(piece_id).await?.season_ids,
        vec![season.0]
    );

    let ver3 = piece_cmd
        .remove_from_season(
            test_user(),
            breakdown_core::piece::commands::RemovePieceFromSeason {
                id: piece_id,
                season_id: season,
                project_id: None,
                version: ver2,
            },
        )
        .await?;
    assert!(ver3.0 > ver2.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver3.0 as u64).await;
    assert!(piece_repo.find_by_id(piece_id).await?.season_ids.is_empty());
    Ok(())
}

#[tokio::test]
async fn piece_detail_add_remove() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();
    let detail_id = Uuid::now_v7();

    let cmd = CreatePiece {
        id: piece_id,
        name: "Fundus-Piece".to_string(),
        category_id: None,
        season_id: None,
        project_id: None,
    };
    let (_id, ver) = piece_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_piece", piece_id).await;

    let ver2 = piece_cmd
        .add_detail(
            test_user(),
            breakdown_core::piece::commands::AddPieceDetail {
                id: piece_id,
                detail: PieceDetail {
                    id: detail_id,
                    subject: None,
                    text: "Red lining".into(),
                },
                project_id: None,
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver2.0 as u64).await;
    await_proj_version(&pool, "projection_piece_detail", piece_id, 0).await;
    assert_eq!(piece_repo.find_by_id(piece_id).await?.details.len(), 1);

    let ver3 = piece_cmd
        .remove_detail(
            test_user(),
            breakdown_core::piece::commands::RemovePieceDetail {
                id: piece_id,
                detail_id,
                project_id: None,
                version: ver2,
            },
        )
        .await?;
    assert!(ver3.0 > ver2.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver3.0 as u64).await;
    assert!(piece_repo.find_by_id(piece_id).await?.details.is_empty());
    Ok(())
}

#[tokio::test]
async fn piece_photo_link_unlink() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let piece_cmd = infra::event_store::WardrobeCommandsImpl::new_postgres(pool.clone());
    let piece_repo = infra::queries::PieceRepositoryImpl::new(pool.clone());

    let piece_id = Uuid::now_v7();
    let photo_id = Uuid::now_v7();

    let cmd = CreatePiece {
        id: piece_id,
        name: "Fundus-Piece".to_string(),
        category_id: None,
        season_id: None,
        project_id: None,
    };
    let (_id, ver) = piece_cmd.create(test_user(), cmd).await?;
    await_proj(&pool, "projection_piece", piece_id).await;

    let ver2 = piece_cmd
        .link_photo(
            test_user(),
            breakdown_core::piece::commands::LinkPiecePhoto {
                id: piece_id,
                photo_id,
                project_id: None,
                version: ver,
            },
        )
        .await?;
    assert!(ver2.0 > ver.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver2.0 as u64).await;
    await_proj_version(&pool, "projection_piece_photo", piece_id, 0).await;
    assert_eq!(piece_repo.find_by_id(piece_id).await?.photos.len(), 1);

    let ver3 = piece_cmd
        .unlink_photo(
            test_user(),
            breakdown_core::piece::commands::UnlinkPiecePhoto {
                id: piece_id,
                photo_id,
                project_id: None,
                version: ver2,
            },
        )
        .await?;
    assert!(ver3.0 > ver2.0);

    await_proj_version(&pool, "projection_piece", piece_id, ver3.0 as u64).await;
    assert!(piece_repo.find_by_id(piece_id).await?.photos.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// Production hierarchy (Project > Season > Block > Episode)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn season_create() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let season_cmd = infra::event_store::SeasonCommandsImpl::new_postgres(pool.clone());
    let season_repo = infra::queries::SeasonRepositoryImpl::new(pool.clone());

    let season_id = Uuid::now_v7();
    let project_id = ProjectId::new();
    let cmd = CreateSeason {
        id: season_id,
        project_id,
        number: 1,
        title: Some("Season One".into()),
    };

    let (rid, rv) = season_cmd.create(test_user(), cmd).await?;
    assert_ne!(rid, Uuid::nil());
    assert_eq!(rid, season_id);
    assert!(rv.0 >= 1);

    await_proj(&pool, "projection_season", season_id).await;
    let v = season_repo.find_by_id(season_id).await?;
    assert_eq!(v.number, 1);
    assert_eq!(v.title, Some("Season One".into()));
    Ok(())
}

#[tokio::test]
async fn block_create() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let block_cmd = infra::event_store::BlockCommandsImpl::new_postgres(pool.clone());
    let block_repo = infra::queries::BlockRepositoryImpl::new(pool.clone());

    let block_id = Uuid::now_v7();
    let season_id = SeasonId::new();
    let project_id = ProjectId::new();
    let cmd = CreateBlock {
        id: block_id,
        season_id,
        project_id,
        number: 3,
        start_date: None,
        end_date: None,
    };

    let (rid, rv) = block_cmd.create(test_user(), cmd).await?;
    assert_eq!(rid, block_id);
    assert!(rv.0 >= 1);

    await_proj(&pool, "projection_block", block_id).await;
    let v = block_repo.find_by_id(block_id).await?;
    assert_eq!(v.number, 3);
    Ok(())
}

#[tokio::test]
async fn episode_create() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let episode_cmd = infra::event_store::EpisodeCommandsImpl::new_postgres(pool.clone());
    let episode_repo = infra::queries::EpisodeRepositoryImpl::new(pool.clone());

    let episode_id = Uuid::now_v7();
    let block_id = BlockId::new();
    let project_id = ProjectId::new();
    let cmd = CreateEpisode {
        id: episode_id,
        block_id,
        project_id,
        number: 7,
        name: Some("Pilot".into()),
    };

    let (rid, rv) = episode_cmd.create(test_user(), cmd).await?;
    assert_eq!(rid, episode_id);
    assert!(rv.0 >= 1);

    await_proj(&pool, "projection_episode", episode_id).await;
    let v = episode_repo.find_by_id(episode_id).await?;
    assert_eq!(v.number, 7);
    assert_eq!(v.name, Some("Pilot".into()));
    Ok(())
}

// ---------------------------------------------------------------------------
// SceneShoot wrap finality (PR #389 review): write-side enforcement
// ---------------------------------------------------------------------------

/// The SceneShoot command adapter enforces wrap finality against the
/// ShootingDay **event stream** (authoritative write-side state): after
/// `wrap` — independent of the read-model projection catching up — a
/// `StartSceneShoot` on the wrapped day is rejected with
/// `ShootingDayWrapped`.
#[tokio::test]
async fn scene_shoot_start_rejected_on_wrapped_day_write_side() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (_season_id, episode_id) = seed_season_and_episode(&pool).await;
    let episode_id = EpisodeId(episode_id);

    // Open scene.
    let scene_cmd = infra::event_store::SceneCommandsImpl::new_postgres(pool.clone());
    let scene_id = Uuid::now_v7();
    scene_cmd
        .create(
            test_user(),
            CreateScene {
                id: scene_id,
                episode_id,
                project_id: Some(ProjectId::new()),
                details: SceneDetails {
                    scene_score: None,
                    synopsis_score: None,
                    scene_number: Some(1),
                    location: None,
                    mood: None,
                    is_schedule_set: false,
                    summary: None,
                    script_day: None,
                },
                source: SceneSource::Manual,
            },
        )
        .await?;

    // Open shooting day.
    let day_cmd = infra::event_store::ShootingDayCommandsImpl::new_postgres(pool.clone());
    let day_id = ShootingDayId::new();
    let (_, day_version) = day_cmd
        .create(
            test_user(),
            CreateShootingDay {
                id: day_id,
                episode_id,
                project_id: Some(ProjectId::new()),
                label: Some("Day 1".into()),
                order_key: LexicalSortKey::new("a")?,
                date: None,
                source: ShootingDaySource::Manual,
            },
        )
        .await?;

    // Plan the scene shoot onto the open day.
    let shoot_cmd = infra::event_store::SceneShootCommandsImpl::new_postgres(pool.clone());
    let shoot_id = SceneShootId::new();
    let (_, shoot_version) = shoot_cmd
        .plan(
            test_user(),
            PlanSceneShoot {
                id: shoot_id,
                scene_id,
                shooting_day_id: day_id,
                project_id: Some(ProjectId::new()),
                planned_order: LexicalSortKey::new("a")?,
            },
        )
        .await?;

    // Wrap the day through the write side.
    day_cmd
        .wrap(
            test_user(),
            WrapShootingDay {
                id: day_id,
                project_id: Some(ProjectId::new()),
                version: day_version,
            },
        )
        .await?;

    // Write-side enforcement: the adapter rejects execution on the wrapped
    // day from its event stream — no read-model projection consulted.
    let err = shoot_cmd
        .start(
            test_user(),
            StartSceneShoot {
                id: shoot_id,
                shooting_day_id: day_id,
                start_dt: jiff::Timestamp::now(),
                project_id: Some(ProjectId::new()),
                version: shoot_version,
            },
        )
        .await
        .expect_err("start must be frozen on a wrapped day (write side)");
    assert!(
        matches!(err, DomainError::ShootingDayWrapped { .. }),
        "unexpected error: {err:?}"
    );
    Ok(())
}

/// Review finding (issue #1147): the day-open probe runs before local no-op
/// returns, so repeating an already-started shoot on a wrapped day keeps
/// `ShootingDayWrapped` instead of collapsing to a generic conflict.
#[tokio::test]
async fn scene_shoot_idempotent_start_on_wrapped_day_keeps_wrapped_code() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let (_season_id, episode_id) = seed_season_and_episode(&pool).await;
    let episode_id = EpisodeId(episode_id);

    let scene_cmd = infra::event_store::SceneCommandsImpl::new_postgres(pool.clone());
    let scene_id = Uuid::now_v7();
    scene_cmd
        .create(
            test_user(),
            CreateScene {
                id: scene_id,
                episode_id,
                project_id: Some(ProjectId::new()),
                details: SceneDetails {
                    scene_score: None,
                    synopsis_score: None,
                    scene_number: Some(1),
                    location: None,
                    mood: None,
                    is_schedule_set: false,
                    summary: None,
                    script_day: None,
                },
                source: SceneSource::Manual,
            },
        )
        .await?;

    let day_cmd = infra::event_store::ShootingDayCommandsImpl::new_postgres(pool.clone());
    let day_id = ShootingDayId::new();
    let (_, day_version) = day_cmd
        .create(
            test_user(),
            CreateShootingDay {
                id: day_id,
                episode_id,
                project_id: Some(ProjectId::new()),
                label: Some("Day 1".into()),
                order_key: LexicalSortKey::new("a")?,
                date: None,
                source: ShootingDaySource::Manual,
            },
        )
        .await?;

    let shoot_cmd = infra::event_store::SceneShootCommandsImpl::new_postgres(pool.clone());
    let shoot_id = SceneShootId::new();
    let (_, shoot_version) = shoot_cmd
        .plan(
            test_user(),
            PlanSceneShoot {
                id: shoot_id,
                scene_id,
                shooting_day_id: day_id,
                project_id: Some(ProjectId::new()),
                planned_order: LexicalSortKey::new("a")?,
            },
        )
        .await?;

    let start_dt = jiff::Timestamp::now();
    let started_version = shoot_cmd
        .start(
            test_user(),
            StartSceneShoot {
                id: shoot_id,
                shooting_day_id: day_id,
                start_dt,
                project_id: Some(ProjectId::new()),
                version: shoot_version,
            },
        )
        .await?;

    day_cmd
        .wrap(
            test_user(),
            WrapShootingDay {
                id: day_id,
                project_id: Some(ProjectId::new()),
                version: day_version,
            },
        )
        .await?;

    let err = shoot_cmd
        .start(
            test_user(),
            StartSceneShoot {
                id: shoot_id,
                shooting_day_id: day_id,
                start_dt,
                project_id: Some(ProjectId::new()),
                version: started_version,
            },
        )
        .await
        .expect_err("repeated start on wrapped day must answer ShootingDayWrapped");
    assert!(
        matches!(err, DomainError::ShootingDayWrapped { .. }),
        "unexpected error: {err:?}"
    );
    Ok(())
}

/// Review finding (issue #1147): the caller's `ExpectedVersion` is checked
/// against the replayed stream before idempotent/empty handling, matching the
/// SierraDB builder's `concurrency.version-mismatch`.
#[tokio::test]
async fn photo_normalize_original_stale_version_returns_version_conflict() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let photo_cmd = infra::event_store::PhotoCommandsImpl::new_postgres(pool.clone());
    let photo_id = PhotoId::new();

    photo_cmd
        .upload(
            test_user(),
            UploadPhoto {
                id: photo_id,
                content_type: "image/jpeg".into(),
                size_bytes: 42,
                binding: breakdown_core::photo::binding::PhotoBinding::Piece {
                    piece_id: Uuid::now_v7(),
                },
                project_id: Some(ProjectId::new()),
            },
        )
        .await?;

    let ready_version = photo_cmd
        .normalize_original(
            test_user(),
            NormalizeOriginal {
                id: photo_id,
                new_size: 40,
                rotated: false,
                project_id: Some(ProjectId::new()),
                version: AggregateVersion(1),
            },
        )
        .await?;

    // A redelivery with a stale version must fail the caller precondition even
    // though the aggregate would treat normalization of a Ready original as an
    // empty idempotent batch.
    let err = photo_cmd
        .normalize_original(
            test_user(),
            NormalizeOriginal {
                id: photo_id,
                new_size: 40,
                rotated: false,
                project_id: Some(ProjectId::new()),
                version: AggregateVersion(1),
            },
        )
        .await
        .expect_err("stale expected version must not be masked as an empty batch");
    assert!(
        matches!(err, DomainError::VersionConflict { .. }),
        "expected VersionConflict (ready at {ready_version:?}), got {err:?}"
    );
    Ok(())
}

/// Bound for the advisory-lock-wait probe. The gate's own `lock_timeout` is
/// 5 s, so a shorter test deadline reports the missing wait as a test failure
/// instead of letting the holder time out first.
const LOCK_WAIT_DEADLINE: Duration = Duration::from_secs(4);
const LOCK_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Unique `application_name` stamped on this test's lock connections. The
/// `pg_stat_activity` probe filters on it, so under `TESTCONTAINERS_REUSE=1`
/// (sibling tests in one binary sharing a PostgreSQL server and database) a
/// waiter from another test cannot satisfy the probe.
const LOCK_WAIT_APP_NAME: &str = "bd-wrap-finality-lock-wait";

/// A pool onto the same database whose connections carry [LOCK_WAIT_APP_NAME],
/// giving the probe a session filter that no other test can match.
async fn scoped_pool(pool: &sqlx::PgPool) -> Result<sqlx::PgPool> {
    let options = (*pool.connect_options())
        .clone()
        .application_name(LOCK_WAIT_APP_NAME);
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?)
}

/// Wait until PostgreSQL reports a backend blocked on the wrap-finality
/// advisory lock (`pg_stat_activity`), the deterministic synchronisation
/// point used instead of a bounded `yield_now()` loop: the lock wait is
/// observable database state, not a scheduling guess.
async fn await_wrap_advisory_lock_wait(pool: &sqlx::PgPool, context: &str) {
    let deadline = tokio::time::Instant::now() + LOCK_WAIT_DEADLINE;
    loop {
        let waiting: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM pg_stat_activity
            WHERE wait_event_type = 'Lock'
              AND application_name = $1
              AND query LIKE '%pg_advisory_xact_lock%'
            "#,
        )
        .bind(LOCK_WAIT_APP_NAME)
        .fetch_one(pool)
        .await
        .expect("pg_stat_activity probe must succeed");
        if waiting > 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{context}: no backend ever waited on the wrap-finality advisory lock"
        );
        tokio::time::sleep(LOCK_WAIT_POLL_INTERVAL).await;
    }
}

/// The wrap-finality gate serializes per day: a second acquisition of the
/// same day's advisory lock blocks until the first guard drops, while a
/// different day's lock is independent. Handshake-based, with the lock wait
/// proved by `pg_stat_activity` instead of a bounded `yield_now()` loop.
#[tokio::test]
async fn wrap_finality_gate_serializes_per_day() -> Result<()> {
    let (_projectors, pool, _pg) = init().await?;
    let lock_pool = scoped_pool(&pool).await?;
    let gate = infra::event_store::WrapFinalityGate::new(lock_pool.clone());
    let day_a = ShootingDayId::new();
    let day_b = ShootingDayId::new();

    let first = gate.lock_day(day_a).await?;

    // A different day's lock is independent of day_a's.
    let other_day = gate.lock_day(day_b).await?;
    drop(other_day);

    // Same-day acquisition blocks until `first` drops: signal handshake.
    let gate_for_task = gate.clone();
    let (acquired_tx, mut acquired_rx) = tokio::sync::mpsc::unbounded_channel();
    let holder = tokio::spawn(async move {
        let guard = gate_for_task
            .lock_day(day_a)
            .await
            .expect("same-day lock must be acquirable after release");
        acquired_tx
            .send(())
            .expect("receiver alive (held by main task)");
        guard // hold the lock until the task is dropped
    });

    // PostgreSQL proves the second acquisition reached the lock wait. Only
    // then is "the blocked task did not signal" a meaningful assertion.
    await_wrap_advisory_lock_wait(&lock_pool, "same-day wrap lock").await;
    assert!(
        acquired_rx.try_recv().is_err(),
        "same-day lock must stay blocked while the first guard is held"
    );

    drop(first);
    holder.await.expect("lock task must not panic");
    acquired_rx
        .recv()
        .await
        .expect("lock must be acquirable after release");
    Ok(())
}
