// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Re-export of the shared container fixtures (issue #1045, 4a).
//!
//! The four ephemeral container helpers (`spawn_postgres`, `spawn_sierradb`,
//! `spawn_garage`, `spawn_vault`) and the fixture structs built on them used to
//! be defined here. They moved to `test_support::containers` so that
//! `crates/api/tests/` can reach the same implementation — `integration-tests`
//! may not depend on `api` (AGENTS.md §4), and the AI-import acceptance harness
//! has to live in the `api` crate while needing the identical Postgres,
//! SierraDB, Garage and Vault fixtures.
//!
//! Every existing `mod fixtures;` + `fixtures::spawn_postgres()` call site keeps
//! working unchanged through this re-export; only the definition moved.

// Shared test-support module: each `integration-tests` binary includes it and
// wires only a subset (several harnesses that `mod fixtures;` do not reference
// any fixture at all). Hoisted to the module rather than a per-item `#[expect]`,
// whose expectation would be unfulfilled in the binaries that DO use them — the
// same shape as `crates/api/tests/common/mod.rs` (issue #1004).
#![allow(
    unused_imports,
    dead_code,
    reason = "shared test-support re-export: a harness that includes this module may use none of it"
)]

pub use test_support::containers::*;

/// Append one JSON-serialized domain event through the production PostgreSQL
/// event store (ADR-044, issue #1147) and return its `global_position`.
pub async fn pg_append_event<E: serde::Serialize>(
    pool: &sqlx::PgPool,
    stream_id: &str,
    category: &str,
    expected: breakdown_core::es::ExpectedVersion,
    event_type: &str,
    event: &E,
) -> anyhow::Result<i64> {
    use breakdown_core::es::EventStore as _;
    let payload = serde_json::to_vec(event)?;
    let store = infra::pg_event_store::PgEventStore::new(pool.clone());
    let appended = store
        .append_to_stream(
            stream_id,
            category,
            expected,
            &[(event_type.to_owned(), payload)],
            &breakdown_core::shared::EventMetadata::default(),
        )
        .await
        .map_err(|error| anyhow::anyhow!("pg append failed: {error}"))?;
    Ok(appended.last_global_position)
}

/// Append one event whose type/expected-version are given in the legacy test
/// notation (`"EMPTY"` or a zero-based version number). The aggregate category
/// is derived from the canonical stream-id prefix (`scene_shoot-<id>`).
pub async fn pg_append_encoded<E: serde::Serialize>(
    pool: &sqlx::PgPool,
    stream_id: &str,
    event_type: &str,
    expected: &str,
    event: &E,
) -> anyhow::Result<i64> {
    let category = stream_id
        .split_once('-')
        .map_or(stream_id, |(category, _)| category);
    let expected =
        if expected.eq_ignore_ascii_case("EMPTY") {
            breakdown_core::es::ExpectedVersion::Empty
        } else {
            breakdown_core::es::ExpectedVersion::Exact(expected.parse::<u64>().map_err(
                |error| anyhow::anyhow!("invalid expected version {expected:?}: {error}"),
            )?)
        };
    pg_append_event(pool, stream_id, category, expected, event_type, event).await
}

/// Append a batch of JSON events atomically through `PgEventStore`.
///
/// Used by tests that need the projector runner to fetch several events in
/// the same batch without a wake-up between appends.
pub async fn pg_append_encoded_batch<E: serde::Serialize>(
    pool: &sqlx::PgPool,
    stream_id: &str,
    expected: &str,
    events: &[(&str, &E)],
) -> anyhow::Result<i64> {
    use breakdown_core::es::EventStore as _;
    let category = stream_id
        .split_once('-')
        .map_or(stream_id, |(category, _)| category);
    let expected =
        if expected.eq_ignore_ascii_case("EMPTY") {
            breakdown_core::es::ExpectedVersion::Empty
        } else {
            breakdown_core::es::ExpectedVersion::Exact(expected.parse::<u64>().map_err(
                |error| anyhow::anyhow!("invalid expected version {expected:?}: {error}"),
            )?)
        };
    let encoded = events
        .iter()
        .map(|(event_type, event)| Ok(((*event_type).to_owned(), serde_json::to_vec(event)?)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let store = infra::pg_event_store::PgEventStore::new(pool.clone());
    let appended = store
        .append_to_stream(
            stream_id,
            category,
            expected,
            &encoded,
            &breakdown_core::shared::EventMetadata::default(),
        )
        .await
        .map_err(|error| anyhow::anyhow!("pg batch append failed: {error}"))?;
    Ok(appended.last_global_position)
}

/// Append one JSON event with explicit audit metadata through `PgEventStore`.
pub async fn pg_append_event_with_metadata<E: serde::Serialize>(
    pool: &sqlx::PgPool,
    stream_id: &str,
    category: &str,
    expected: breakdown_core::es::ExpectedVersion,
    event_type: &str,
    event: &E,
    metadata: &breakdown_core::shared::EventMetadata,
) -> anyhow::Result<i64> {
    use breakdown_core::es::EventStore as _;
    let payload = serde_json::to_vec(event)?;
    let store = infra::pg_event_store::PgEventStore::new(pool.clone());
    let appended = store
        .append_to_stream(
            stream_id,
            category,
            expected,
            &[(event_type.to_owned(), payload)],
            metadata,
        )
        .await
        .map_err(|error| anyhow::anyhow!("pg append failed: {error}"))?;
    Ok(appended.last_global_position)
}

/// Read one stream back from the PostgreSQL event store.
pub async fn pg_read_stream(
    pool: &sqlx::PgPool,
    stream_id: &str,
) -> anyhow::Result<Vec<breakdown_core::es::StoredEvent>> {
    use breakdown_core::es::EventStore as _;
    let store = infra::pg_event_store::PgEventStore::new(pool.clone());
    store
        .read_stream(stream_id)
        .await
        .map_err(|error| anyhow::anyhow!("pg read failed: {error}"))
}
