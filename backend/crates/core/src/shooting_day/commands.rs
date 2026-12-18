// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Commands for the `ShootingDay` aggregate.

use jiff::civil::Date;

use super::events::ShootingDaySource;
use crate::shared::{AggregateVersion, EpisodeId, LexicalSortKey, ProjectId, ShootingDayId};
/// Create a shooting day within an episode.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// episode projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct CreateShootingDay {
    pub id: ShootingDayId,
    pub episode_id: EpisodeId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub label: Option<String>,
    pub order_key: LexicalSortKey,
    pub date: Option<Date>,
    pub source: ShootingDaySource,
}

/// Rename a shooting day.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// shooting-day projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct RenameShootingDay {
    pub id: ShootingDayId,
    /// New free-form label. `None` clears the label.
    pub label: Option<String>,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Reschedule a shooting day.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// shooting-day projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct RescheduleShootingDay {
    pub id: ShootingDayId,
    /// New calendar date. `None` unschedules the day (planning only).
    pub date: Option<Date>,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Reorder a shooting day.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// shooting-day projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct ReorderShootingDay {
    pub id: ShootingDayId,
    /// New canonical ordering key. Computed by the caller (e.g. midpoint of
    /// two sibling keys); the aggregate validates its format only.
    pub order_key: LexicalSortKey,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Archive a shooting day.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// shooting-day projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct ArchiveShootingDay {
    pub id: ShootingDayId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

impl crate::es::CommandName for CreateShootingDay {
    fn command_name() -> &'static str {
        "CreateShootingDay"
    }
}
impl crate::es::CommandName for RenameShootingDay {
    fn command_name() -> &'static str {
        "RenameShootingDay"
    }
}
impl crate::es::CommandName for RescheduleShootingDay {
    fn command_name() -> &'static str {
        "RescheduleShootingDay"
    }
}
impl crate::es::CommandName for ReorderShootingDay {
    fn command_name() -> &'static str {
        "ReorderShootingDay"
    }
}
impl crate::es::CommandName for ArchiveShootingDay {
    fn command_name() -> &'static str {
        "ArchiveShootingDay"
    }
}

/// Wrap (finalise) a shooting day.
///
/// Idempotent: re-dispatching on an already-wrapped day emits no event.
/// Wrapping does not prevent archiving.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// shooting-day projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct WrapShootingDay {
    pub id: ShootingDayId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

impl crate::es::CommandName for WrapShootingDay {
    fn command_name() -> &'static str {
        "WrapShootingDay"
    }
}

/// Write-side wrap-finality probe (PR #389 review, issue #376).
///
/// A zero-event command the SceneShoot command adapter dispatches against the
/// ShootingDay **event stream** so wrap finality is enforced against
/// authoritative write-side state — never against a read-model projection
/// (CQRS boundary hard rule). Rejected with [`ShootingDayError::Wrapped`]
/// when the day is wrapped; succeeds without emitting events otherwise.
///
/// This is an internal dispatch primitive, not an HTTP command: it never
/// appears in the API surface or the OpenAPI contract.
#[derive(Debug, Clone)]
pub struct EnsureShootingDayOpen {
    pub id: ShootingDayId,
}

impl crate::es::CommandName for EnsureShootingDayOpen {
    fn command_name() -> &'static str {
        "EnsureShootingDayOpen"
    }
}

/// Delete a ShootingDay (issue #770 — dev data reset).
///
/// The undo path for an AI script import: the reset tooling removes the
/// aggregates an import created through **real domain commands** instead of
/// truncating projections behind the event store's back (AGENTS.md §1).
///
/// There is deliberately **no HTTP route** and no port method (issue #770: a
/// delete endpoint is a footgun); the `reset-dev-data` maintenance binary is
/// the only dispatcher, and it deletes children first — a delete does not
/// cascade across aggregates, because a projection-side cascade would leave the
/// child streams without their own deleted event.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct DeleteShootingDay {
    pub id: ShootingDayId,
}

impl crate::es::CommandName for DeleteShootingDay {
    fn command_name() -> &'static str {
        "DeleteShootingDay"
    }
}
