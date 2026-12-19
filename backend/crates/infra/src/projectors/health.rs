// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)

//! Compatibility re-export of the projector-health read adapter.
//!
//! The `projection_*` SQL lives under `crate::queries` (ADR-044 projection
//! read boundary); the historical module path stays available so callers do
//! not have to change. The adapter's inherent
//! [`ProjectorHealthRepository::event_store_checkpoint_progress`] method reads
//! the PostgreSQL runner's `event_store.es_checkpoints` cursors (issue #1145).

pub use crate::queries::ProjectorHealthRepository;
