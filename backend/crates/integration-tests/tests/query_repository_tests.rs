// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: glm-5.3-flash (opencode-go)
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
//! Category D: Query-Repository integration tests.
//!
//! Exercise the read-model query implementations for Scene, Character, Piece,
//! Season, Block and Episode across an empty → populated projection cycle.

mod fixtures;

use std::time::Duration;

use anyhow::Result;
use breakdown_core::block::commands::CreateBlock;
use breakdown_core::block::ports::{BlockCommands, BlockRepository};
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::character::commands::{CreateCharacter, UpdateMeasurements};
use breakdown_core::character::events::CharacterMeasurements;
use breakdown_core::character::ports::{CharacterCommands, CharacterRepository};
use breakdown_core::episode::commands::CreateEpisode;
use breakdown_core::episode::ports::{EpisodeCommands, EpisodeRepository};
use breakdown_core::piece::commands::{AddPieceDetail, AddPieceToSeason, CreatePiece};
use breakdown_core::piece::events::PieceDetail;
use breakdown_core::piece::ports::{PieceCommands, PieceRepository};
use breakdown_core::scene::commands::CreateScene;
use breakdown_core::scene::events::{SceneDetails, SceneSource};
use breakdown_core::scene::ports::{SceneCommands, SceneRepository};
use breakdown_core::season::commands::{ArchiveSeason, CreateSeason};
use breakdown_core::season::ports::{SeasonCommands, SeasonRepository};
use breakdown_core::shared::{BlockId, EpisodeId, ProjectId, SeasonId};
use infra::event_store::{
    BlockCommandsImpl, CharacterCommandsImpl, EpisodeCommandsImpl, SceneCommandsImpl,
    SeasonCommandsImpl, WardrobeCommandsImpl,
};
use infra::projectors::{
    spawn_block_projector, spawn_character_projector, spawn_episode_projector,
    spawn_piece_projector, spawn_scene_projector, spawn_season_projector,
};
use infra::queries::{
    BlockRepositoryImpl, CharacterRepositoryImpl, EpisodeRepositoryImpl, PieceRepositoryImpl,
    SceneRepositoryImpl, SeasonRepositoryImpl,
};
use kameo_es::command_service::CommandService;
use rust_decimal::Decimal;
use uuid::Uuid;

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

/// Spin up: postgres + sierradb + all projectors.
///
/// The first element owns the projector loops (issue #1066): each spawner
/// returns the `Supervisor` its loop runs on, and only the holder keeps it alive,
/// so the set travels back to the case instead of dying with this function.
async fn init() -> Result<(
    Projectors,
    sqlx::PgPool,
    CommandService,
    testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    testcontainers::ContainerAsync<fixtures::SierraDbImage>,
)> {
    let (pool, pg_guard) = fixtures::spawn_postgres().await?;
    let (sierra_client, _sierra_conn, sierra_guard) = fixtures::spawn_sierradb().await?;

    // Each spawner hands back the `Supervisor` of its loop, and that value is what
    // keeps the loop alive — so the set is returned to the case instead of being
    // dropped here (issue #1066).
    let projectors: Projectors = vec![
        spawn_season_projector(
            pool.clone(),
            std::sync::Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
        spawn_block_projector(
            pool.clone(),
            std::sync::Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
        spawn_episode_projector(
            pool.clone(),
            std::sync::Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
        spawn_scene_projector(
            pool.clone(),
            std::sync::Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
        spawn_character_projector(
            pool.clone(),
            std::sync::Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
        spawn_piece_projector(
            pool.clone(),
            std::sync::Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
    ];

    // Give the supervisor background tasks a chance to enter their epoch loop
    // (tokio::spawn + first backoff + Redis subscription). In slow CI environments
    // the projector subscriptions may not be ready immediately.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let cmd_service = CommandService::new(sierra_client.get_multiplexed_async_connection().await?);

    Ok((projectors, pool, cmd_service, pg_guard, sierra_guard))
}

/// The projectors `init` starts, owned by the caller for the case's duration
/// (issue #1066).
type Projectors = Vec<infra::projectors::supervisor::Supervisor>;

/// Test user for commands that require actor identification.
fn test_user() -> breakdown_core::shared::UserId {
    breakdown_core::shared::UserId("test-user".into())
}

// ---------------------------------------------------------------------------
// Query tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn scenes_by_episode_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let episode_id = EpisodeId::new();
    let scene_repo = SceneRepositoryImpl::new(pool.clone());
    let scene_cmd = SceneCommandsImpl::new(cmd_svc);

    let scene_id = Uuid::now_v7();

    let cmd = CreateScene {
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
    scene_cmd.create(test_user(), cmd).await?;

    await_proj(&pool, "projection_scene", scene_id).await;

    let scenes = scene_repo.list_by_episode(episode_id, 100, 0).await?;

    assert!(
        !scenes.is_empty(),
        "expected at least 1 scene, got {}",
        scenes.len()
    );

    assert!(scenes.iter().any(|s| s.id == scene_id));

    Ok(())
}

#[tokio::test]
async fn characters_by_season_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let season_id = SeasonId::new();
    let char_repo = CharacterRepositoryImpl::new(pool.clone());
    let char_cmd = CharacterCommandsImpl::new(cmd_svc);

    let char_id = Uuid::now_v7();

    let cmd = CreateCharacter {
        id: char_id,
        season_id,
        project_id: Some(ProjectId::new()),
        name: "Heroin".into(),
        category: CharacterCategory::MainCast,
    };
    char_cmd.create(test_user(), cmd).await?;

    await_proj(&pool, "projection_character", char_id).await;

    let chars = char_repo.list_by_season(season_id, 100, 0).await?;

    assert!(
        !chars.is_empty(),
        "expected at least 1 character, got {}",
        chars.len()
    );

    assert!(chars.iter().any(|c| c.id == char_id));

    Ok(())
}

#[tokio::test]
async fn pieces_by_season_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let season_id = SeasonId::new();
    let char_cmd = CharacterCommandsImpl::new(cmd_svc.clone());
    let piece_cmd = WardrobeCommandsImpl::new(cmd_svc);
    let piece_repo = PieceRepositoryImpl::new(pool.clone());

    // A piece is visible via `list_by_season` through its season repertoire
    // (`projection_piece_season`) — a piece has no character binding.
    let char_id = Uuid::now_v7();
    char_cmd
        .create(
            test_user(),
            CreateCharacter {
                id: char_id,
                season_id,
                project_id: Some(ProjectId::new()),
                name: "Wearer".into(),
                category: CharacterCategory::MainCast,
            },
        )
        .await?;
    await_proj(&pool, "projection_character", char_id).await;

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
    await_proj(&pool, "projection_piece", piece_id).await;

    // A piece reaches a season through its repertoire (the character binding
    // moved to the outfit); the season-scoped list answers from there.
    piece_cmd
        .add_to_season(
            test_user(),
            AddPieceToSeason {
                id: piece_id,
                season_id,
                project_id: None,
                version: ver,
            },
        )
        .await?;
    await_proj_version(&pool, "projection_piece", piece_id, ver.0 + 1).await;

    let pieces = piece_repo.list_by_season(season_id, 100, 0).await?;

    assert!(
        !pieces.is_empty(),
        "expected at least 1 piece, got {}",
        pieces.len()
    );
    assert!(pieces.iter().any(|c| c.id == piece_id));

    Ok(())
}

#[tokio::test]
async fn pieces_with_details_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let piece_repo = PieceRepositoryImpl::new(pool.clone());
    let piece_cmd = WardrobeCommandsImpl::new(cmd_svc);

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

    // Add a detail
    let detail_id = Uuid::now_v7();
    let ver2 = piece_cmd
        .add_detail(
            test_user(),
            AddPieceDetail {
                id: piece_id,
                detail: PieceDetail {
                    id: detail_id,
                    subject: None,
                    text: "Sleeve".into(),
                },
                project_id: None,
                version: ver,
            },
        )
        .await?;

    await_proj_version(&pool, "projection_piece", piece_id, ver2.0 as u64).await;
    await_proj_version(&pool, "projection_piece_detail", piece_id, 0).await;

    // Issue #295: `enrich` must populate `details` on the view — a deleted
    // field would fall back to an empty vec.
    let view = piece_repo.find_by_id(piece_id).await?;
    assert_eq!(view.details.len(), 1, "enrich must load piece details");
    assert_eq!(view.details[0].id, detail_id);
    assert_eq!(view.details[0].text, "Sleeve");

    // Seed one photo row directly (the photo projector is not running in
    // this test) and verify `enrich` populates `photos` with its metadata.
    let photo_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projection_photo (photo_id, content_type, size_bytes) VALUES ($1, $2, $3)",
    )
    .bind(photo_id)
    .bind("image/jpeg")
    .bind(1234_i64)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO projection_piece_photo (piece_id, photo_id) VALUES ($1, $2)")
        .bind(piece_id)
        .bind(photo_id)
        .execute(&pool)
        .await?;

    let view = piece_repo.find_by_id(piece_id).await?;
    assert_eq!(view.photos.len(), 1, "enrich must load piece photos");
    assert_eq!(view.photos[0].id, photo_id);
    assert_eq!(view.photos[0].content_type, "image/jpeg");
    assert_eq!(view.photos[0].size_bytes, 1234);

    Ok(())
}

#[tokio::test]
async fn seasons_by_project_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let project_id = ProjectId::new();
    let season_repo = SeasonRepositoryImpl::new(pool.clone());
    let season_cmd = SeasonCommandsImpl::new(cmd_svc);

    let season_id = Uuid::now_v7();
    season_cmd
        .create(
            test_user(),
            CreateSeason {
                id: season_id,
                project_id,
                number: 2,
                title: Some("S2".into()),
            },
        )
        .await?;
    await_proj(&pool, "projection_season", season_id).await;

    let seasons = season_repo
        .list_by_project(project_id, false, 100, 0)
        .await?;
    assert!(seasons.iter().any(|s| s.id == season_id));
    assert!(seasons.iter().all(|s| !s.archived));

    let found = season_repo
        .find_by_project_and_number(project_id, 2)
        .await?;
    assert_eq!(found.map(|s| s.id), Some(season_id));
    Ok(())
}

/// Tier-4 season lifecycle (issue #533): `ArchiveSeason` via the production
/// `SeasonCommandsImpl` adapter → `SeasonArchived` in SierraDB → projector
/// catch-up sets `archived = true` in `projection_season`. The read model
/// filters the row out of `list_all`/`list_by_project` by default and returns
/// it with the explicit opt-in; the number-uniqueness lookup is untouched
/// (an archived season still blocks its number). Redelivery of the archive
/// command is an idempotent-reject (409 `season.archived`).
#[tokio::test]
async fn season_archive_round_trip_projects_flag_and_filters_list() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let project_id = ProjectId::new();
    let season_repo = SeasonRepositoryImpl::new(pool.clone());
    let season_cmd = SeasonCommandsImpl::new(cmd_svc);

    let season_id = Uuid::now_v7();
    let (_, created_version) = season_cmd
        .create(
            test_user(),
            CreateSeason {
                id: season_id,
                project_id,
                number: 3,
                title: Some("Archivable".into()),
            },
        )
        .await?;
    await_proj(&pool, "projection_season", season_id).await;

    let version = season_cmd
        .archive(
            test_user(),
            ArchiveSeason {
                id: season_id,
                project_id: Some(project_id),
                version: created_version,
            },
        )
        .await?;
    assert_eq!(
        version.0,
        created_version.0 + 1,
        "archive bumps the version"
    );

    // Projector catch-up: archived flag flips to true (poll to v2).
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let view = loop {
        let view = season_repo.find_by_id(season_id).await?;
        if view.archived || std::time::Instant::now() >= deadline {
            break view;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        view.archived,
        "SeasonArchived must project the archived flag"
    );
    assert_eq!(view.version.0, 2);

    // list_all/list_by_project: default excludes, explicit opt-in includes.
    let default_list = season_repo
        .list_by_project(project_id, false, 100, 0)
        .await?;
    assert!(
        !default_list.iter().any(|s| s.id == season_id),
        "archived season hidden by default"
    );
    let opt_in = season_repo
        .list_by_project(project_id, true, 100, 0)
        .await?;
    assert!(opt_in.iter().any(|s| s.id == season_id));
    let all = season_repo.list_all(false, 100, 0).await?;
    assert!(!all.iter().any(|s| s.id == season_id));
    let all_opt_in = season_repo.list_all(true, 100, 0).await?;
    assert!(all_opt_in.iter().any(|s| s.id == season_id));

    // Number uniqueness stays untouched (issue-#533 recorded decision):
    // the uniqueness pre-check lookup still finds the archived season.
    let found = season_repo
        .find_by_project_and_number(project_id, 3)
        .await?;
    assert_eq!(found.map(|s| s.id), Some(season_id));

    // Idempotent-reject (issue #533): a repeat ArchiveSeason with the CURRENT
    // version passes the stream-version guard and hits the aggregate's
    // archived guard — the same `season.archived` conflict the wire renders.
    let result = season_cmd
        .archive(
            test_user(),
            ArchiveSeason {
                id: season_id,
                project_id: Some(project_id),
                version,
            },
        )
        .await;
    assert!(matches!(
        result,
        Err(breakdown_core::error::DomainError::Conflict { code, .. })
            if code.code == "season.archived"
    ));
    Ok(())
}

#[tokio::test]
async fn blocks_by_season_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let season_id = SeasonId::new();
    let project_id = ProjectId::new();
    let block_repo = BlockRepositoryImpl::new(pool.clone());
    let block_cmd = BlockCommandsImpl::new(cmd_svc);

    let block_id = Uuid::now_v7();
    block_cmd
        .create(
            test_user(),
            CreateBlock {
                id: block_id,
                season_id,
                project_id,
                number: 4,
                start_date: None,
                end_date: None,
            },
        )
        .await?;
    await_proj(&pool, "projection_block", block_id).await;

    let blocks = block_repo.list_by_season(season_id, 100, 0).await?;
    assert!(blocks.iter().any(|b| b.id == block_id));
    Ok(())
}

#[tokio::test]
async fn episodes_by_project_returns_data() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let block_id = BlockId::new();
    let project_id = ProjectId::new();
    let episode_repo = EpisodeRepositoryImpl::new(pool.clone());
    let episode_cmd = EpisodeCommandsImpl::new(cmd_svc);

    let episode_id = Uuid::now_v7();
    episode_cmd
        .create(
            test_user(),
            CreateEpisode {
                id: episode_id,
                block_id,
                project_id,
                number: 9,
                name: Some("E9".into()),
            },
        )
        .await?;
    await_proj(&pool, "projection_episode", episode_id).await;

    let episodes = episode_repo.list_by_project(project_id, 100, 0).await?;
    assert!(episodes.iter().any(|e| e.id == episode_id));

    let found = episode_repo
        .find_by_project_and_number(project_id, 9)
        .await?;
    assert_eq!(found.map(|e| e.id), Some(episode_id));
    Ok(())
}

#[tokio::test]
async fn character_measurements_persist() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg_guard, _sierra_guard) = init().await?;
    let season_id = SeasonId::new();
    let char_cmd = CharacterCommandsImpl::new(cmd_svc);
    let char_repo = CharacterRepositoryImpl::new(pool.clone());

    let char_id = Uuid::now_v7();
    let (_id, ver) = char_cmd
        .create(
            test_user(),
            CreateCharacter {
                id: char_id,
                season_id,
                project_id: Some(ProjectId::new()),
                name: "Measured".into(),
                category: CharacterCategory::Guest,
            },
        )
        .await?;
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
    assert_eq!(
        char_repo.find_by_id(char_id).await?.measurements.height,
        Some(Decimal::from(180))
    );
    Ok(())
}
