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
//! Deterministic Read-Skew test for the `REPEATABLE READ READ ONLY` snapshot
//! contract of multi-query read models (ADR-044 §3, issue #1139).
//!
//! A snapshot transaction reads table 1, a second connection commits an update
//! to table 2, and the snapshot transaction must still observe table 2's
//! pre-commit state. After the snapshot ends, a fresh read sees the update.

mod fixtures;

use anyhow::Result;
use breakdown_core::shared::{SceneShootId, ShootingDayId};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

async fn seed_rows(pool: &PgPool, scene_id: Uuid, day_id: ShootingDayId) -> Result<SceneShootId> {
    let episode_id = Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO projection_scene
            (id, episode_id, scene_number, location, mood, is_schedule_set, summary, script_day, version, updated_at)
        VALUES ($1, $2, 1, 'loc', 'mood', false, NULL, NULL, 1, now())
        ON CONFLICT (id) DO NOTHING
        "#,
    )
    .bind(scene_id)
    .bind(episode_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO projection_shooting_day
            (id, episode_id, label, order_key, date, source, archived, wrapped_at, version, updated_at)
        VALUES ($1, $2, 'Day 1', 'a', NULL, '{"Manual":null}'::jsonb, false, NULL, 1, now())
        ON CONFLICT (id) DO NOTHING
        "#,
    )
    .bind(day_id.0)
    .bind(episode_id)
    .execute(pool)
    .await?;

    let scene_shoot_id = SceneShootId::new();
    let notes = json!([{"id": Uuid::now_v7().to_string(), "body": "test note"}]);
    let continuity_ids: Vec<Uuid> = vec![];
    sqlx::query(
        r#"
        INSERT INTO projection_scene_shoot
            (id, scene_id, shooting_day_id, planned_order, actual_order, start_dt, end_dt,
             status, notes, continuity_photo_ids, version, created_at, updated_at)
        VALUES ($1, $2, $3, '001', NULL, NULL, NULL, 'Planned', $4, $5, 1, now(), now())
        "#,
    )
    .bind(scene_shoot_id.0)
    .bind(scene_id)
    .bind(day_id.0)
    .bind(notes)
    .bind(&continuity_ids)
    .execute(pool)
    .await?;

    Ok(scene_shoot_id)
}

#[tokio::test]
async fn repeatable_read_snapshot_prevents_read_skew_across_tables() -> Result<()> {
    let (pool, _pg_guard) = fixtures::spawn_postgres().await?;
    let scene_id = Uuid::now_v7();
    let day_id = ShootingDayId::new();
    let scene_shoot_id = seed_rows(&pool, scene_id, day_id).await?;

    // Transaction A: read-only REPEATABLE READ snapshot. The first SELECT
    // establishes the snapshot.
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let label: String =
        sqlx::query_scalar("SELECT label FROM projection_shooting_day WHERE id = $1")
            .bind(day_id.0)
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(label, "Day 1");

    // Connection B commits an update to table 2 after A's snapshot was taken.
    let mut conn_b = pool.acquire().await?;
    sqlx::query(
        r#"
        UPDATE projection_scene_shoot
        SET planned_order = $1, version = version + 1, updated_at = now()
        WHERE id = $2
        "#,
    )
    .bind("999")
    .bind(scene_shoot_id.0)
    .execute(&mut *conn_b)
    .await?;
    drop(conn_b);

    // A must still observe the pre-commit state of table 2: no Read Skew.
    let observed_inside_snapshot: String =
        sqlx::query_scalar("SELECT planned_order FROM projection_scene_shoot WHERE id = $1")
            .bind(scene_shoot_id.0)
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(
        observed_inside_snapshot, "001",
        "the REPEATABLE READ snapshot must not observe another connection's commit made \
         after its first read (Read Skew)"
    );

    tx.commit().await?;

    // A fresh read after the snapshot ends observes B's committed update.
    let observed_after_snapshot: String =
        sqlx::query_scalar("SELECT planned_order FROM projection_scene_shoot WHERE id = $1")
            .bind(scene_shoot_id.0)
            .fetch_one(&pool)
            .await?;
    assert_eq!(observed_after_snapshot, "999");

    Ok(())
}
