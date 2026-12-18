// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Shared test helpers for unit and integration tests.
//!
//! Provides deterministic test fixtures such as [`replay_events`] for
//! aggregate unit tests and integration round-trips without exposing
//! test-only code through the production API.

// Issue #1045 (4a): the ephemeral container fixtures every test binary shares
// (Postgres, SierraDB, Garage, Vault). Feature-gated — see the module docs and
// `Cargo.toml` for why.
#[cfg(feature = "containers")]
pub mod containers;

use breakdown_core::es::Aggregate;
use breakdown_core::shared::EventMetadata;

/// Replay a batch of events onto an aggregate state.
///
/// Use this after `handle()` to update the aggregate's state from the
/// returned events without repeating the `for evt in events {
///     agg.apply(&evt, &Default::default());
/// }` noise in every test.
pub fn replay_events<E>(agg: &mut E, events: impl IntoIterator<Item = E::Event>)
where
    E: Aggregate,
{
    for event in events {
        agg.apply(&event, &EventMetadata::default());
    }
}
