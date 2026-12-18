// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Commands for the `SceneShoot` aggregate.

use jiff::Timestamp;
use uuid::Uuid;

use crate::shared::{
    AggregateVersion, LexicalSortKey, PhotoId, ProjectId, SceneShootId, ShootingDayId, UserId,
};

/// Plan a new `SceneShoot` for the given (scene, shooting_day) pair.
///
/// The pair uniqueness invariant is enforced at the aggregate level: a second
/// `PlanSceneShoot` for an existing non-empty `(scene_id, shooting_day_id)`
/// pair is rejected with `PairAlreadyExists`.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct PlanSceneShoot {
    pub id: SceneShootId,
    pub scene_id: Uuid,
    pub shooting_day_id: ShootingDayId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub planned_order: LexicalSortKey,
}

/// Replan an existing `SceneShoot` with a new `planned_order`.
///
/// Rejected with `PlannedOrderFrozen` if execution data has been recorded
/// (`actual_order` or `start_dt` is set).
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct ReplanSceneShoot {
    pub id: SceneShootId,
    pub planned_order: LexicalSortKey,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Start execution of this scene shoot. Records the start timestamp.
///
/// Idempotent: re-dispatching with the same `start_dt` is a no-op.
/// Rejected with `AlreadyStarted` if already started with a different value.
///
/// This is an **execution transition** (frozen on a wrapped shooting day):
/// the command adapter enforces wrap finality against the authoritative
/// write-side day state (PR #389 review), keyed on `shooting_day_id`, and
/// the aggregate rejects a `shooting_day_id` that does not match its own
/// association.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct StartSceneShoot {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    pub start_dt: Timestamp,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Set (or replace) the actual (Ist) execution order for this scene shoot.
///
/// Setting `actual_order` also freezes `planned_order` and transitions
/// status to `InProgress` if it was `Planned`/`Scheduled`.
///
/// This is an **execution transition** (frozen on a wrapped shooting day):
/// see [`StartSceneShoot`] for the write-side enforcement contract.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct SetActualOrder {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    pub actual_order: LexicalSortKey,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Finish this scene shoot. Records the end timestamp and transitions to `Shot`.
///
/// This is an **execution transition** (frozen on a wrapped shooting day):
/// see [`StartSceneShoot`] for the write-side enforcement contract.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct FinishSceneShoot {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    pub end_dt: Timestamp,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Skip this scene shoot. Transitions to `Skipped`.
///
/// This is an **execution transition** (frozen on a wrapped shooting day):
/// see [`StartSceneShoot`] for the write-side enforcement contract.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct SkipSceneShoot {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Add an audited note to this scene shoot.
///
/// This is an **execution-context mutation** (frozen on a wrapped shooting
/// day): see [`StartSceneShoot`] for the write-side enforcement contract.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct AddSceneShootNote {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    pub note_id: Uuid,
    pub body: String,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub author: Option<UserId>,
}

/// Update the body of an existing note on this scene shoot.
///
/// This is an **execution-context mutation** (frozen on a wrapped shooting
/// day): see [`StartSceneShoot`] for the write-side enforcement contract.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct UpdateSceneShootNote {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    pub note_id: Uuid,
    pub body: String,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Remove a note from this scene shoot.
///
/// This is an **execution-context mutation** (frozen on a wrapped shooting
/// day): see [`StartSceneShoot`] for the write-side enforcement contract.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct RemoveSceneShootNote {
    pub id: SceneShootId,
    pub shooting_day_id: ShootingDayId,
    pub note_id: Uuid,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Link a continuity photo to this scene shoot.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct LinkContinuityPhoto {
    pub id: SceneShootId,
    pub photo_id: PhotoId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

/// Unlink a continuity photo from this scene shoot.
///
/// `project_id` is carried for the `EventMetadata` audit trail (the audit
/// projector keys on `project_id`); it is resolved at the API edge from the
/// scene-shoot projection, never queried again by the command adapter.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct UnlinkContinuityPhoto {
    pub id: SceneShootId,
    pub photo_id: PhotoId,
    // wire name pinned: layer 3 (OpenAPI field rename) is a breaking ADR-021 change, deferred
    pub project_id: Option<ProjectId>,
    pub version: AggregateVersion,
}

impl crate::es::CommandName for PlanSceneShoot {
    fn command_name() -> &'static str {
        "PlanSceneShoot"
    }
}
impl crate::es::CommandName for ReplanSceneShoot {
    fn command_name() -> &'static str {
        "ReplanSceneShoot"
    }
}
impl crate::es::CommandName for StartSceneShoot {
    fn command_name() -> &'static str {
        "StartSceneShoot"
    }
}
impl crate::es::CommandName for SetActualOrder {
    fn command_name() -> &'static str {
        "SetActualOrder"
    }
}
impl crate::es::CommandName for FinishSceneShoot {
    fn command_name() -> &'static str {
        "FinishSceneShoot"
    }
}
impl crate::es::CommandName for SkipSceneShoot {
    fn command_name() -> &'static str {
        "SkipSceneShoot"
    }
}
impl crate::es::CommandName for AddSceneShootNote {
    fn command_name() -> &'static str {
        "AddSceneShootNote"
    }
}
impl crate::es::CommandName for UpdateSceneShootNote {
    fn command_name() -> &'static str {
        "UpdateSceneShootNote"
    }
}
impl crate::es::CommandName for RemoveSceneShootNote {
    fn command_name() -> &'static str {
        "RemoveSceneShootNote"
    }
}
impl crate::es::CommandName for LinkContinuityPhoto {
    fn command_name() -> &'static str {
        "LinkContinuityPhoto"
    }
}
impl crate::es::CommandName for UnlinkContinuityPhoto {
    fn command_name() -> &'static str {
        "UnlinkContinuityPhoto"
    }
}

/// Delete a SceneShoot (issue #770 — dev data reset).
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
pub struct DeleteSceneShoot {
    pub id: SceneShootId,
}

impl crate::es::CommandName for DeleteSceneShoot {
    fn command_name() -> &'static str {
        "DeleteSceneShoot"
    }
}
