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
    reason = "shared test-support re-export: a harness that includes this module may use none of it"
)]

pub use test_support::containers::*;
