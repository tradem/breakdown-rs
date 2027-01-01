// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "cfg-conditional by design: test code asserts with unwrap/expect/panic, the non-test build keeps them denied (AGENTS.md §3)"
    )
)]
#![cfg_attr(
    test,
    allow(
        clippy::print_stdout,
        clippy::print_stderr,
        clippy::dbg_macro,
        reason = "cfg-conditional by design: test output/eprintln/dbg are debugging aids, the non-test build keeps them denied"
    )
)]
/// The crate's own semantic version, captured at compile time from
/// `CARGO_PKG_VERSION` (issue #656: reported by `GET /v1/meta/versions`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod ai;
pub mod audit;
pub mod block;
pub mod character;
pub mod costume_category;
pub mod episode;
pub mod error;
pub mod error_registry;
pub mod es;
pub mod membership;
pub mod ops;
pub mod outfit;
pub mod photo;
pub mod piece;
pub mod project_membership;
pub mod reporting;
pub mod scene;
pub mod scene_shoot;
pub mod season;
pub mod settings;
pub mod shared;
pub mod shooting_day;

/// Re-export photo shared types for use by infra and api layers.
pub use shared::{PhotoId, PhotoVariant, SceneShootId, SceneShootStatus, VariantStatus};
