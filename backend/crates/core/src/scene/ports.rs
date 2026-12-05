// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Hexagonal ports for the Scene context.
//!
//! `SceneCommands` is the **write** seam (command-in) and `SceneRepository` is the
//! **read** seam (flat views-out). No event-store abstraction leaks into `core`;
//! persistence is owned by the `kameo_es` adapter in `infra`.

use uuid::Uuid;

use crate::error::DomainError;
use crate::shared::{AggregateVersion, EpisodeId, UserId};

use super::commands::{
    AddOutfitBeat, AssignCharacter, CreateScene, RemoveCharacter, RemoveOutfitBeat,
    ScheduleSceneOnShootingDay, UnscheduleSceneFromShootingDay, UpdateOutfitBeat,
    UpdateSceneDetails,
};
use super::views::SceneView;

/// Async write port for the `SceneAggregate`. Mockable seam used by API handlers.
#[expect(
    async_fn_in_trait,
    reason = "port trait declares `async fn` by design (Poor Man's DI without an `async_trait` dependency); adapters await the returned future"
)]
pub trait SceneCommands: Send + Sync {
    /// Create a new scene aggregate. Returns the generated UUIDv7 id and the
    /// initial aggregate version (`AggregateVersion::INITIAL`).
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateScene,
    ) -> Result<(Uuid, AggregateVersion), DomainError>;

    /// Update scene scheduling/location/mood details. The command's `version`
    /// is used for optimistic concurrency.
    async fn update_details(
        &self,
        actor: UserId,
        cmd: UpdateSceneDetails,
    ) -> Result<AggregateVersion, DomainError>;

    /// Assign a character to the scene.
    async fn assign_character(
        &self,
        actor: UserId,
        cmd: AssignCharacter,
    ) -> Result<AggregateVersion, DomainError>;

    /// Remove a character from the scene.
    async fn remove_character(
        &self,
        actor: UserId,
        cmd: RemoveCharacter,
    ) -> Result<AggregateVersion, DomainError>;

    /// Add a outfit beat (order computed by the aggregate, issue #546).
    async fn add_outfit_beat(
        &self,
        actor: UserId,
        cmd: AddOutfitBeat,
    ) -> Result<AggregateVersion, DomainError>;

    /// Update a outfit beat in place at `(character_id, order)`.
    async fn update_outfit_beat(
        &self,
        actor: UserId,
        cmd: UpdateOutfitBeat,
    ) -> Result<AggregateVersion, DomainError>;

    /// Remove one (`Some(order)`) or all (`None`) outfit beats of a
    /// character.
    async fn remove_outfit_beat(
        &self,
        actor: UserId,
        cmd: RemoveOutfitBeat,
    ) -> Result<AggregateVersion, DomainError>;

    /// Link a `ShootingDay` to this scene (scene owns the collection).
    async fn schedule_on_shooting_day(
        &self,
        actor: UserId,
        cmd: ScheduleSceneOnShootingDay,
    ) -> Result<AggregateVersion, DomainError>;

    /// Remove a `ShootingDay` link from this scene.
    async fn unschedule_from_shooting_day(
        &self,
        actor: UserId,
        cmd: UnscheduleSceneFromShootingDay,
    ) -> Result<AggregateVersion, DomainError>;
}

/// Async read port returning flat `SceneView` projections.
#[expect(
    async_fn_in_trait,
    reason = "port trait declares `async fn` by design (Poor Man's DI without an `async_trait` dependency); adapters await the returned future"
)]
pub trait SceneRepository: Send + Sync {
    /// Fetch a single scene by id.
    async fn find_by_id(&self, id: Uuid) -> Result<SceneView, DomainError>;

    /// Paginated list of scenes inside an episode.
    async fn list_by_episode(
        &self,
        episode_id: EpisodeId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SceneView>, DomainError>;

    /// Cross-context convenience read: all scenes that feature a character.
    /// Implemented as a JOIN between `projection_scene_character` and `projection_scene`.
    async fn scenes_by_character(&self, character_id: Uuid) -> Result<Vec<SceneView>, DomainError>;
}
