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
//! Tier-4 round-trip integration tests against the PostgreSQL event store
//! (ADR-044, issue #1147).
//!
//! The tests drive the full live chain against one ephemeral PostgreSQL
//! container:
//!
//! ```text
//! PgEventStore append / *CommandsImpl::new_postgres → event_store.es_events
//!   → PgProjectorRunner catches up → read via *Repository adapter
//! ```

mod fixtures;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use breakdown_core::error::DomainError;
use breakdown_core::es::ExpectedVersion;
use breakdown_core::scene::commands::{CreateScene, UpdateSceneDetails};
use breakdown_core::scene::events::{SceneDetails, SceneEvent, SceneSource};
use breakdown_core::scene::ports::{SceneCommands as _, SceneRepository as _};
use breakdown_core::shared::{AggregateVersion, EpisodeId, UserId};
use infra::event_store::SceneCommandsImpl;
use infra::queries::SceneRepositoryImpl;
use uuid::Uuid;

const PROJECTION_DEADLINE: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// Wait until `find_by_id` resolves to a projection row, retrying on
/// `NotFound` for [`PROJECTION_DEADLINE`]. Other errors surface immediately.
async fn await_scene_projection(
    repo: &SceneRepositoryImpl,
    scene_id: Uuid,
) -> Result<breakdown_core::scene::views::SceneView> {
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        match repo.find_by_id(scene_id).await {
            Ok(view) => return Ok(view),
            Err(DomainError::NotFound { .. }) if std::time::Instant::now() < deadline => {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            Err(DomainError::NotFound { .. }) => {
                bail!(
                    "projection lag: Scene({scene_id}) not projected within {PROJECTION_DEADLINE:?} \
                     — the PgProjectorRunner did not catch up in time"
                );
            }
            Err(other) => return Err(anyhow!(other.to_string())),
        }
    }
}

/// Poll `find_by_id` until the projection version reaches at least `min_version`.
async fn await_scene_version(
    repo: &SceneRepositoryImpl,
    scene_id: Uuid,
    min_version: AggregateVersion,
) -> Result<breakdown_core::scene::views::SceneView> {
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        match repo.find_by_id(scene_id).await {
            Ok(view) if view.version >= min_version => return Ok(view),
            Ok(_) if std::time::Instant::now() < deadline => {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            Ok(_) => {
                bail!(
                    "projection lag: Scene({scene_id}) version did not reach {min_version:?} \
                     within {PROJECTION_DEADLINE:?}"
                );
            }
            Err(DomainError::NotFound { .. }) if std::time::Instant::now() < deadline => {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            Err(DomainError::NotFound { .. }) => {
                bail!(
                    "projection lag: Scene({scene_id}) disappeared or not yet created \
                     within {PROJECTION_DEADLINE:?}"
                );
            }
            Err(other) => return Err(anyhow!(other.to_string())),
        }
    }
}

fn scene_details() -> SceneDetails {
    SceneDetails {
        scene_score: None,
        synopsis_score: None,
        scene_number: Some(7),
        location: Some("Berlin".into()),
        mood: Some("dark".into()),
        is_schedule_set: true,
        summary: None,
        script_day: None,
    }
}

#[tokio::test]
async fn pg_append_scene_created_round_trips_into_projection() -> Result<()> {
    let (pool, _pg) = crate::fixtures::spawn_postgres().await?;
    let _scene_proj = infra::pg_projectors::spawn_pg_scene_projector(pool.clone())?;

    let repo = SceneRepositoryImpl::new(pool.clone());

    let scene_id = Uuid::now_v7();
    let episode_id = EpisodeId::new();
    let stream_id = format!("scene-{scene_id}");

    let created_event = SceneEvent::SceneCreated {
        id: scene_id,
        episode_id,
        details: scene_details(),
        assigned_characters: vec![],
        version: AggregateVersion::INITIAL,
        source: SceneSource::Manual,
    };

    crate::fixtures::pg_append_event(
        &pool,
        &stream_id,
        "scene",
        ExpectedVersion::Empty,
        "SceneCreated",
        &created_event,
    )
    .await?;

    let view = await_scene_projection(&repo, scene_id).await?;

    assert_eq!(view.id, scene_id);
    assert_eq!(view.episode_id, episode_id);
    assert_eq!(view.scene_number, Some(7));
    assert_eq!(view.location.as_deref(), Some("Berlin"));
    assert_eq!(view.mood.as_deref(), Some("dark"));
    assert!(view.is_schedule_set);
    assert_eq!(view.version, AggregateVersion::INITIAL);
    assert!(view.assigned_characters.is_empty());

    Ok(())
}

/// Verifies projector idempotency under event redelivery (ADR-016 task 4.3).
#[tokio::test]
async fn pg_append_character_assigned_twice_is_idempotent() -> Result<()> {
    let (pool, _pg) = crate::fixtures::spawn_postgres().await?;
    let _scene_proj = infra::pg_projectors::spawn_pg_scene_projector(pool.clone())?;

    let repo = SceneRepositoryImpl::new(pool.clone());

    let scene_id = Uuid::now_v7();
    let episode_id = EpisodeId::new();
    let stream_id = format!("scene-{scene_id}");
    let character_id = Uuid::now_v7();

    let created_event = SceneEvent::SceneCreated {
        id: scene_id,
        episode_id,
        details: scene_details(),
        assigned_characters: vec![],
        version: AggregateVersion::INITIAL,
        source: SceneSource::Manual,
    };
    crate::fixtures::pg_append_event(
        &pool,
        &stream_id,
        "scene",
        ExpectedVersion::Empty,
        "SceneCreated",
        &created_event,
    )
    .await?;

    let view = await_scene_projection(&repo, scene_id).await?;
    assert_eq!(view.id, scene_id);
    assert!(view.assigned_characters.is_empty());

    let assigned_event = SceneEvent::CharacterAssigned {
        id: scene_id,
        character_id,
        version: AggregateVersion(2),
    };
    crate::fixtures::pg_append_event(
        &pool,
        &stream_id,
        "scene",
        ExpectedVersion::Exact(0),
        "CharacterAssigned",
        &assigned_event,
    )
    .await?;

    let view = await_scene_version(&repo, scene_id, AggregateVersion(2)).await?;
    assert_eq!(view.assigned_characters.len(), 1);
    assert_eq!(view.assigned_characters[0], character_id);
    assert_eq!(view.version, AggregateVersion(2));

    crate::fixtures::pg_append_event(
        &pool,
        &stream_id,
        "scene",
        ExpectedVersion::Exact(1),
        "CharacterAssigned",
        &assigned_event,
    )
    .await?;

    let view2 = await_scene_version(&repo, scene_id, AggregateVersion(2)).await?;
    assert_eq!(view2.assigned_characters.len(), 1);
    assert_eq!(view2.assigned_characters[0], character_id);
    assert_eq!(view2.version, view.version);
    assert_eq!(view2.id, view.id);
    assert_eq!(view2.episode_id, view.episode_id);
    assert_eq!(view2.scene_number, view.scene_number);
    assert_eq!(view2.location, view.location);
    assert_eq!(view2.mood, view.mood);
    assert_eq!(view2.is_schedule_set, view.is_schedule_set);

    Ok(())
}

/// Tier-4 round-trip variant driving the production PostgreSQL command adapter
/// and verifying events are persisted in `event_store.es_events`.
#[tokio::test]
async fn command_adapter_create_scene_round_trips_into_event_store() -> Result<()> {
    let (pool, _pg) = crate::fixtures::spawn_postgres().await?;
    let _scene_proj = infra::pg_projectors::spawn_pg_scene_projector(pool.clone())?;

    let repo = SceneRepositoryImpl::new(pool.clone());
    let scenes = SceneCommandsImpl::new_postgres(pool.clone());

    let scene_id = Uuid::now_v7();
    let episode_id = EpisodeId::new();
    let (created_id, created_version) = scenes
        .create(
            UserId::from_sub("tier4-pg-probe"),
            CreateScene {
                id: scene_id,
                episode_id,
                project_id: None,
                details: scene_details(),
                source: SceneSource::Manual,
            },
        )
        .await
        .map_err(|e| anyhow!("CreateScene dispatch failed: {e}"))?;

    assert_eq!(created_id, scene_id);
    assert_eq!(created_version, AggregateVersion::INITIAL);

    let stream_id = format!("scene-{scene_id}");
    let stored = crate::fixtures::pg_read_stream(&pool, &stream_id).await?;
    assert_eq!(stored.len(), 1, "expected exactly SceneCreated");
    assert_eq!(stored[0].event_type, "SceneCreated");
    let persisted: SceneEvent = serde_json::from_slice(&stored[0].payload)?;
    assert!(matches!(persisted, SceneEvent::SceneCreated { .. }));

    let updated_version = scenes
        .update_details(
            UserId::from_sub("tier4-pg-probe"),
            UpdateSceneDetails {
                id: scene_id,
                details: SceneDetails {
                    scene_score: None,
                    synopsis_score: None,
                    scene_number: Some(8),
                    location: Some("Potsdam".into()),
                    mood: Some("bright".into()),
                    is_schedule_set: true,
                    summary: None,
                    script_day: None,
                },
                project_id: None,
                version: created_version,
            },
        )
        .await
        .map_err(|e| anyhow!("UpdateSceneDetails failed: {e}"))?;
    assert_eq!(updated_version, AggregateVersion(2));

    let stored = crate::fixtures::pg_read_stream(&pool, &stream_id).await?;
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[1].event_type, "SceneDetailsUpdated");

    let view = await_scene_version(&repo, scene_id, AggregateVersion(2)).await?;
    assert_eq!(view.scene_number, Some(8));
    assert_eq!(view.location.as_deref(), Some("Potsdam"));

    Ok(())
}
