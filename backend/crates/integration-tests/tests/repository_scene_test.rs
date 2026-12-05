// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
use jiff::Timestamp;
mod fixtures;

use anyhow::Result;
use breakdown_core::scene::ports::SceneRepository;
use breakdown_core::shared::{AggregateVersion, EpisodeId};

use infra::db_time::sql_ts;
use infra::queries::SceneRepositoryImpl;
use uuid::Uuid;

#[tokio::test]
async fn scene_repository_returns_view_with_version_and_updated_at() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;

    let episode_id = EpisodeId::new();
    let scene_id = Uuid::now_v7();
    let now = Timestamp::now();
    // PostgreSQL `timestamptz` is microsecond-precision; truncate explicitly so
    // the assertion compares against what the column can hold (ADR-040).
    let updated_at = jiff::Timestamp::from_microsecond(now.as_microsecond())
        .expect("a microsecond-rounded instant is always representable");

    sqlx::query(
        r#"
        INSERT INTO projection_scene
            (id, episode_id, scene_number, location, mood, is_schedule_set, version, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(scene_id)
    .bind(episode_id.0)
    .bind(10_i32)
    .bind("Studio")
    .bind("Neutral")
    .bind(true)
    .bind(7_i64)
    .bind(sql_ts(updated_at))
    .execute(&pool)
    .await?;

    let repo = SceneRepositoryImpl::new(pool);
    let view = repo.find_by_id(scene_id).await?;

    assert_eq!(view.id, scene_id);
    assert_eq!(view.episode_id, episode_id);
    assert_eq!(view.scene_number, Some(10));
    assert_eq!(view.location, Some("Studio".into()));
    assert_eq!(view.mood, Some("Neutral".into()));
    assert!(view.is_schedule_set);
    assert_eq!(view.version, AggregateVersion(7));
    assert_eq!(view.updated_at, updated_at);

    Ok(())
}
