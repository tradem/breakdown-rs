// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)

//! Compatibility re-export of the projector-health read adapter.
//!
//! The `projection_*` SQL lives under `crate::queries` (ADR-044 projection
//! read boundary); the historical module path stays available so callers do
//! not have to change.

pub use crate::queries::ProjectorHealthRepository;
