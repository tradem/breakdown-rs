// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3 (neuralwatt)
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
//! Tier-4: the level-`business` keep-list round trip (issue #810).
//!
//! Export -> wipe the PostgreSQL event store -> replay restores the keep-list
//! on the same stream ids, and an export of an already-emptied store refuses
//! unless `--allow-empty-keep-list` is passed.

mod fixtures;

use anyhow::Result;
use breakdown_core::es::{EventStore as _, ExpectedVersion};
use breakdown_core::shared::EventMetadata;
use infra::dev_reset::events;
use infra::pg_event_store::PgEventStore;
use sqlx::PgPool;
use uuid::Uuid;

const DATABASE_TARGET: &str = "localhost/breakdown";

/// Appends one JSON event to a keep stream, reproducing the stream's versions.
async fn append_keep_event(
    pool: &PgPool,
    stream: &str,
    category: &str,
    event_name: &str,
    stream_version: u64,
) -> Result<()> {
    let expected = match stream_version {
        0 => ExpectedVersion::Empty,
        version => ExpectedVersion::Exact(version - 1),
    };
    let store = PgEventStore::new(pool.clone());
    store
        .append_to_stream(
            stream,
            category,
            expected,
            &[(event_name.to_owned(), b"{}".to_vec())],
            &EventMetadata::default(),
        )
        .await
        .map_err(|error| anyhow::anyhow!("append {stream}: {error}"))?;
    Ok(())
}

/// Seeds the keep projections — the export resolves its stream ids from them.
async fn seed_keep_projections(
    pool: &PgPool,
    ai_config_id: Uuid,
    settings_id: Uuid,
    block_id: Uuid,
) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO ai_import.projection_ai_config
            (id, user_id, provider, assistant_model, vault_key_id, version)
        VALUES ($1, 'dev-user', 'openrouter', 'assistant-x', 'vault-key-ai-config', 1)
        "#,
    )
    .bind(ai_config_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO projection_settings
            (id, provider, vault_key_id, vault_version, binding_state, version, updated_at)
        VALUES ($1, 'openrouter', 'vault-key-settings', 1, 'active', 1, now())
        "#,
    )
    .bind(settings_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO projection_membership
            (block_id, user_id, role, state, joined_at, updated_at)
        VALUES ($1, 'dev-user', 'Kostümbildner', 'active', now(), now())
        "#,
    )
    .bind(block_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Tier-4: export -> wipe event store -> replay restores the keep-list.
#[tokio::test]
async fn keep_list_export_survives_a_fresh_event_store_and_replays_back() -> Result<()> {
    let (pool, _postgres) = crate::fixtures::spawn_postgres().await?;

    let ai_config_id = Uuid::now_v7();
    let settings_id = Uuid::now_v7();
    let block_id = Uuid::now_v7();
    seed_keep_projections(&pool, ai_config_id, settings_id, block_id).await?;

    let ai_config_stream =
        events::stream_id(infra::dev_reset::AggregateCategory::AiConfig, ai_config_id);
    let settings_stream =
        events::stream_id(infra::dev_reset::AggregateCategory::Settings, settings_id);
    let membership_stream =
        events::stream_id(infra::dev_reset::AggregateCategory::Membership, block_id);
    append_keep_event(&pool, &ai_config_stream, "ai_config", "AiConfigCreated", 0).await?;
    append_keep_event(&pool, &ai_config_stream, "ai_config", "AiConfigUpdated", 1).await?;
    append_keep_event(&pool, &settings_stream, "settings", "SettingsBound", 0).await?;
    append_keep_event(&pool, &membership_stream, "membership", "MemberInvited", 0).await?;

    // 1. Export against the store that still holds the configuration.
    let export = events::export_keep_list(&pool, DATABASE_TARGET, false).await?;
    assert_eq!(export.streams.len(), 3, "one stream per keep aggregate");
    assert_eq!(export.event_count(), 4);
    assert!(
        export
            .streams
            .iter()
            .any(|stream| stream.stream_id == membership_stream),
        "the membership stream keeps its block-id naming"
    );

    // 2. Simulate the wipe of the event store.
    sqlx::query("DELETE FROM event_store.es_events")
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM event_store.es_streams")
        .execute(&pool)
        .await?;

    let probes = events::current_keep_streams(&pool).await?;
    assert_eq!(
        probes.len(),
        3,
        "the projections name all three keep streams"
    );
    assert!(
        probes.contains(&membership_stream),
        "current_keep_streams resolves membership through its block id"
    );

    // 3. Replay into the empty store and re-read every stream.
    let appended = events::replay_keep_list(&pool, &export).await?;
    assert_eq!(appended, export.event_count());
    for stream in &export.streams {
        let replayed = events::read_stream(&pool, &stream.stream_id).await?;
        assert_eq!(
            replayed.len(),
            stream.events.len(),
            "stream {} must be replayed completely",
            stream.stream_id
        );
        for (replayed_event, original) in replayed.iter().zip(&stream.events) {
            assert_eq!(replayed_event.event_name, original.event_name);
            assert_eq!(replayed_event.stream_version, original.stream_version);
            assert_eq!(replayed_event.payload_hex, original.payload_hex);
            assert_eq!(replayed_event.metadata_hex, original.metadata_hex);
        }
    }

    // 4. Strict versioning: a second replay into a non-empty store is refused.
    assert!(
        events::replay_keep_list(&pool, &export).await.is_err(),
        "replaying into a non-empty store must fail loudly"
    );
    Ok(())
}

/// Defect 1 of issue #810: an export taken *after* the store was lost must abort
/// before the wipe, and the override is explicit.
#[tokio::test]
async fn an_export_of_an_already_emptied_store_is_refused() -> Result<()> {
    let (pool, _postgres) = crate::fixtures::spawn_postgres().await?;

    let ai_config_id = Uuid::now_v7();
    let settings_id = Uuid::now_v7();
    let block_id = Uuid::now_v7();
    seed_keep_projections(&pool, ai_config_id, settings_id, block_id).await?;

    let error = events::export_keep_list(&pool, DATABASE_TARGET, false)
        .await
        .expect_err("an export with rows but no events must be refused");
    let message = error.to_string();
    assert!(message.contains("refusing to export"), "{message}");
    assert!(message.contains("--allow-empty-keep-list"), "{message}");

    let export = events::export_keep_list(&pool, DATABASE_TARGET, true).await?;
    assert_eq!(export.streams.len(), 3);
    assert_eq!(export.event_count(), 0);
    let counts = export.category_counts();
    assert!(
        counts.iter().all(|count| count.events == 0),
        "the summary must expose the zero: {counts:?}"
    );
    Ok(())
}
