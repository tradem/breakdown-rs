// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! EventStore adapters for the command ports (ADR-044).
//!
//! ADR-044 replaced the legacy actor/RESP stack with [`crate::pg_event_store`].
//! The `*CommandsImpl` adapters keep their call shape and dispatch commands
//! through [`CommandBackend`] over the framework-free `core::es` traits.
//!
//! Adapters are write-side only: they never query read-model projections.
//! The `project_id` for the `EventMetadata` audit trail (the audit projector
//! keys on `project_id`) is carried directly on each command struct and
//! resolved at the API edge by the handlers (the read-model boundary).
//!
//! ## Provenance conventions
//!
//! - **Human**: All dispatches from `*CommandsImpl` adapters use
//!   `Provenance::Human` with `actor: Some(user_id)`.
//! - **Saga**: Named sagas dispatch directly via `Aggregate::execute(...)`
//!   with `Provenance::Saga("<StableName>")` and `actor: None`.
//! - **System**: Any future system-initiated dispatch (neither human nor named
//!   saga) must use `Provenance::System` with `actor: None`.

mod command_adapters;
pub mod event;
mod wrap_finality;

pub use command_adapters::{
    AiConfigCommandsImpl, BlockCommandsImpl, CharacterCommandsImpl, CostumeCategoryCommandsImpl,
    EpisodeCommandsImpl, MembershipCommandsImpl, PhotoCommandsImpl, SceneCommandsImpl,
    SceneShootCommandsImpl, SeasonCommandsImpl, SettingsCommandsImpl, ShootingDayCommandsImpl,
    WardrobeCommandsImpl, check_nonzero_version, domain_to_stream, map_executed,
    map_executed_result, map_version_only, stream_to_domain,
};
pub use event::{EntityEventHandler, Event, EventHandler, Metadata, StreamId};
pub use wrap_finality::{WrapDayLockGuard, WrapFinalityGate, lock_key};
