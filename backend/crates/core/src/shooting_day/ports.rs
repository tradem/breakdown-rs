// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)

//! Ports for the `ShootingDay` aggregate (command dispatch + read model).

use crate::error::DomainError;
use crate::scene::views::SceneView;
use crate::shared::{AggregateVersion, EpisodeId, ShootingDayId, UserId};

use super::commands::{
    ArchiveShootingDay, CreateShootingDay, RenameShootingDay, ReorderShootingDay,
    RescheduleShootingDay, WrapShootingDay,
};
use super::views::ShootingDayView;

/// Async write port for the `ShootingDayAggregate`. Mockable seam used by API handlers.
#[expect(
    async_fn_in_trait,
    reason = "port trait declares `async fn` by design (Poor Man's DI without an `async_trait` dependency); adapters await the returned future"
)]
pub trait ShootingDayCommands: Send + Sync {
    /// Create a new shooting-day aggregate. Returns the id and the initial
    /// aggregate version (`AggregateVersion::INITIAL`).
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateShootingDay,
    ) -> Result<(ShootingDayId, AggregateVersion), DomainError>;

    /// Rename a shooting day.
    async fn rename(
        &self,
        actor: UserId,
        cmd: RenameShootingDay,
    ) -> Result<AggregateVersion, DomainError>;

    /// (Re)schedule a shooting day; `None` unschedules it.
    async fn reschedule(
        &self,
        actor: UserId,
        cmd: RescheduleShootingDay,
    ) -> Result<AggregateVersion, DomainError>;

    /// Reorder a shooting day to a new `order_key`.
    async fn reorder(
        &self,
        actor: UserId,
        cmd: ReorderShootingDay,
    ) -> Result<AggregateVersion, DomainError>;

    /// Soft-archive a shooting day (terminal).
    async fn archive(
        &self,
        actor: UserId,
        cmd: ArchiveShootingDay,
    ) -> Result<AggregateVersion, DomainError>;

    /// Wrap (finalise) a shooting day. Idempotent.
    async fn wrap(
        &self,
        actor: UserId,
        cmd: WrapShootingDay,
    ) -> Result<AggregateVersion, DomainError>;
}

/// Async read port returning flat `ShootingDayView` projections.
#[expect(
    async_fn_in_trait,
    reason = "port trait declares `async fn` by design (Poor Man's DI without an `async_trait` dependency); adapters await the returned future"
)]
pub trait ShootingDayRepository: Send + Sync {
    /// Fetch a single shooting day by id (including archived).
    async fn find_by_id(&self, id: ShootingDayId) -> Result<ShootingDayView, DomainError>;

    /// List the non-archived shooting days of an episode ordered by `order_key ASC`.
    ///
    /// Archived days are intentionally excluded so this query can serve the
    /// scheduling picker without leaking hidden entries.
    async fn list_by_episode(
        &self,
        episode_id: EpisodeId,
    ) -> Result<Vec<ShootingDayView>, DomainError>;

    /// Reverse query: all scenes filming on a given ShootingDay, joined via
    /// `projection_scene_shooting_day`.
    async fn scenes_by_shooting_day(
        &self,
        shooting_day_id: ShootingDayId,
    ) -> Result<Vec<SceneView>, DomainError>;
}
