// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Write adapters implementing the `core` command ports over the PostgreSQL
//! event store (ADR-044).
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

use breakdown_core::ai::aggregate::AiConfig;
use breakdown_core::ai::commands::{CreateAiConfig, RevokeAiConfig, UpdateAiConfig};
use breakdown_core::ai::ports::AiConfigCommands;
use breakdown_core::block::aggregate::BlockAggregate;
use breakdown_core::block::commands::{CreateBlock, UpdateBlockTimeSpan};
use breakdown_core::block::ports::BlockCommands;
use breakdown_core::character::aggregate::CharacterAggregate;
use breakdown_core::character::commands::{
    CreateCharacter, UpdateCharacterCategory, UpdateContactInfo, UpdateMeasurements,
};
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::costume_category::aggregate::CostumeCategoryAggregate;
use breakdown_core::costume_category::commands::{
    ArchiveCostumeCategory, CreateCostumeCategory, RenameCostumeCategory, ReorderCostumeCategory,
};
use breakdown_core::costume_category::ports::CostumeCategoryCommands;
use breakdown_core::episode::aggregate::EpisodeAggregate;
use breakdown_core::episode::commands::{CreateEpisode, RenameEpisode};
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::es::ExpectedVersion;
use breakdown_core::membership::aggregate::BlockMembership;
use breakdown_core::membership::commands::{
    AcceptInvitation, BootstrapOwner, GrantRole, InviteMember, LeaveBlock, RemoveMember,
};
use breakdown_core::membership::ports::MembershipCommands;
use breakdown_core::outfit::aggregate::OutfitAggregate;
use breakdown_core::outfit::commands::{
    AddPieceToOutfit, CreateOutfit, CreateOutfitVariant, LinkOutfitPhoto, RemovePieceFromOutfit,
    RenameOutfit, UnlinkOutfitPhoto, UpdateOutfitNotes,
};
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::photo::aggregate::PhotoAggregate;
use breakdown_core::photo::commands::{
    DeletePhoto, GenerateVariant, MarkVariantFailed, NormalizeOriginal, UploadPhoto,
};
use breakdown_core::photo::ports::PhotoCommands;
use breakdown_core::piece::aggregate::PieceAggregate;
use breakdown_core::piece::commands::{
    AddPieceDetail, AddPieceToSeason, CreatePiece, LinkPiecePhoto, RemovePieceDetail,
    RemovePieceFromSeason, RenamePiece, SetPieceCategory, UnlinkPiecePhoto, UpdatePieceDetail,
    UpdatePieceNotes,
};
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::project_membership::ProjectMembership;
use breakdown_core::project_membership::commands::BootstrapProjectOwner;
use breakdown_core::scene::aggregate::SceneAggregate;
use breakdown_core::scene::commands::{
    AddOutfitBeat, AssignCharacter, CreateScene, RemoveCharacter, RemoveOutfitBeat,
    ScheduleSceneOnShootingDay, UnscheduleSceneFromShootingDay, UpdateOutfitBeat,
    UpdateSceneDetails,
};
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::aggregate::SceneShootAggregate;
use breakdown_core::scene_shoot::commands::{
    AddSceneShootNote, FinishSceneShoot, LinkContinuityPhoto, PlanSceneShoot, RemoveSceneShootNote,
    ReplanSceneShoot, SetActualOrder, SkipSceneShoot, StartSceneShoot, UnlinkContinuityPhoto,
    UpdateSceneShootNote,
};
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::aggregate::SeasonAggregate;
use breakdown_core::season::commands::{ArchiveSeason, CreateSeason, RenameSeason};
use breakdown_core::season::ports::SeasonCommands;
use breakdown_core::settings::aggregate::SettingsAggregate;
use breakdown_core::settings::commands::{
    CreateCredentialBinding, RevokeCredential, RotateCredentialBinding,
};
use breakdown_core::settings::ports::SettingsCommands;
use breakdown_core::shared::{
    AggregateVersion, EventMetadata, ProjectId, Provenance, SceneShootId, ShootingDayId, UserId,
};
use breakdown_core::shooting_day::aggregate::ShootingDayAggregate;
use breakdown_core::shooting_day::commands::{
    ArchiveShootingDay, CreateShootingDay, RenameShootingDay, ReorderShootingDay,
    RescheduleShootingDay, WrapShootingDay,
};
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use sqlx::PgPool;
use uuid::Uuid;

use crate::pg_event_store::UniquenessClaim;
use crate::pg_event_store::command_backend::{
    BackendExecuteExt as _, CommandBackend, CommandError, CommandOutcome,
};
use crate::pg_event_store::uniqueness::ReservationKind;

use crate::pg_event_store::uniqueness::{
    block_number_key, episode_number_key, scene_shoot_pair_key, season_number_key,
};

// ADR-036: the four migrated invariants share their registered problem codes
// between the API-edge advisory pre-check (handlers) and this atomic
// write-boundary reservation — one stable branch per client code.

use async_trait::async_trait;

/// Command adapter for the Scene aggregate.
#[derive(Clone, Debug)]
pub struct SceneCommandsImpl {
    commands: CommandBackend,
}

impl SceneCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl SceneCommands for SceneCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateScene,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn update_details(
        &self,
        actor: UserId,
        cmd: UpdateSceneDetails,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn assign_character(
        &self,
        actor: UserId,
        cmd: AssignCharacter,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn remove_character(
        &self,
        actor: UserId,
        cmd: RemoveCharacter,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn add_outfit_beat(
        &self,
        actor: UserId,
        cmd: AddOutfitBeat,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn update_outfit_beat(
        &self,
        actor: UserId,
        cmd: UpdateOutfitBeat,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn remove_outfit_beat(
        &self,
        actor: UserId,
        cmd: RemoveOutfitBeat,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn schedule_on_shooting_day(
        &self,
        actor: UserId,
        cmd: ScheduleSceneOnShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn unschedule_from_shooting_day(
        &self,
        actor: UserId,
        cmd: UnscheduleSceneFromShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the `ShootingDay` aggregate.
#[derive(Clone, Debug)]
pub struct ShootingDayCommandsImpl {
    commands: CommandBackend,
}

impl ShootingDayCommandsImpl {
    /// Take the legacy per-day advisory lock only on the SierraDB backend
    /// (the PostgreSQL backend takes the same lock inside the append
    /// transaction via `append_shooting_day_wrap`).
    /// Build the adapter over the PostgreSQL event store (wrap finality is
    /// enforced inside the wrap append transaction).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl ShootingDayCommands for ShootingDayCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateShootingDay,
    ) -> Result<(ShootingDayId, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = ShootingDayAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn rename(
        &self,
        actor: UserId,
        cmd: RenameShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = ShootingDayAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn reschedule(
        &self,
        actor: UserId,
        cmd: RescheduleShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = ShootingDayAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn reorder(
        &self,
        actor: UserId,
        cmd: ReorderShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = ShootingDayAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn archive(
        &self,
        actor: UserId,
        cmd: ArchiveShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = ShootingDayAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn wrap(
        &self,
        actor: UserId,
        cmd: WrapShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize the wrap append against frozen SceneShoot mutations on
        // this day (distributed per-day advisory lock, PR #389 review
        // follow-up): after `wrap` completes, no execution mutation for the
        // day can still be appended.
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = ShootingDayAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .shooting_day_wrap(id)
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the Settings aggregate.
#[derive(Clone, Debug)]
pub struct SettingsCommandsImpl {
    commands: CommandBackend,
}

impl SettingsCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

#[async_trait]
impl SettingsCommands for SettingsCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateCredentialBinding,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let result = SettingsAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: None,
            })
            .await;
        map_executed(id, result)
    }

    async fn rotate(
        &self,
        actor: UserId,
        cmd: RotateCredentialBinding,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let result = SettingsAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: None,
            })
            .await;
        map_version_only(result)
    }

    async fn revoke(
        &self,
        actor: UserId,
        cmd: RevokeCredential,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let result = SettingsAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: None,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the Character aggregate.
#[derive(Clone, Debug)]
pub struct CharacterCommandsImpl {
    commands: CommandBackend,
}

impl CharacterCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl CharacterCommands for CharacterCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateCharacter,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = CharacterAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn update_measurements(
        &self,
        actor: UserId,
        cmd: UpdateMeasurements,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = CharacterAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn update_contact_info(
        &self,
        actor: UserId,
        cmd: UpdateContactInfo,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = CharacterAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn update_category(
        &self,
        actor: UserId,
        cmd: UpdateCharacterCategory,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = CharacterAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the wardrobe context: the **Piece** (fundus) and
/// **Outfit** (character look) aggregates.
///
/// Both aggregates share the same `CommandBackend`, so one adapter struct
/// implements both write ports. Callers that only need the fundus still get a
/// single seam to inject.
#[derive(Clone, Debug)]
pub struct WardrobeCommandsImpl {
    commands: CommandBackend,
}

impl WardrobeCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl PieceCommands for WardrobeCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreatePiece,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        // The project is not a piece attribute — it is audit metadata only,
        // resolved at the API edge from the repertoire season's projection.
        // A piece created without a season carries `None`.
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn rename(
        &self,
        actor: UserId,
        cmd: RenamePiece,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn update_notes(
        &self,
        actor: UserId,
        cmd: UpdatePieceNotes,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn add_to_season(
        &self,
        actor: UserId,
        cmd: AddPieceToSeason,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        // `project_id` is audit metadata resolved at the API edge from the
        // target season's projection (CQRS boundary: no read-model lookup
        // here) and is never allowed to block the command.
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn remove_from_season(
        &self,
        actor: UserId,
        cmd: RemovePieceFromSeason,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn add_detail(
        &self,
        actor: UserId,
        cmd: AddPieceDetail,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn update_detail(
        &self,
        actor: UserId,
        cmd: UpdatePieceDetail,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn remove_detail(
        &self,
        actor: UserId,
        cmd: RemovePieceDetail,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn set_category(
        &self,
        actor: UserId,
        cmd: SetPieceCategory,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        // State-based no-op: the aggregate emits NO event when the target
        map_state_based_noop(result, version)
    }

    async fn link_photo(
        &self,
        actor: UserId,
        cmd: LinkPiecePhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn unlink_photo(
        &self,
        actor: UserId,
        cmd: UnlinkPiecePhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PieceAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Map a possibly-empty executed batch to the caller's unchanged version.
///
/// State-based no-ops (`AddPieceToOutfit` on an already-included piece,
/// `RemovePieceFromOutfit` on an absent one, rename to the identical name,
/// repeated photo links) emit **no** event. the event store reports that as
/// `ExecuteResult::Executed(vec![])` — not as `Idempotent` — which
/// `map_version_only` would turn into a 409. The version fence matched, so the
/// aggregate is exactly at the caller's version: this is a success.
fn map_state_based_noop(
    result: Result<CommandOutcome, CommandError>,
    version: AggregateVersion,
) -> Result<AggregateVersion, DomainError> {
    match result {
        Ok(CommandOutcome::Executed { event_count: 0, .. }) => Ok(version),
        other => map_version_only(other),
    }
}

impl OutfitCommands for WardrobeCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateOutfit,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn create_variant(
        &self,
        actor: UserId,
        cmd: CreateOutfitVariant,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        // The source outfit is resolved at the API edge (the only legitimate
        // read-model consumer per the CQRS boundary) and travels in the
        // command; this adapter never reads the source stream or projection.
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn rename(
        &self,
        actor: UserId,
        cmd: RenameOutfit,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn update_notes(
        &self,
        actor: UserId,
        cmd: UpdateOutfitNotes,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn add_piece(
        &self,
        actor: UserId,
        cmd: AddPieceToOutfit,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn remove_piece(
        &self,
        actor: UserId,
        cmd: RemovePieceFromOutfit,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn link_photo(
        &self,
        actor: UserId,
        cmd: LinkOutfitPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }

    async fn unlink_photo(
        &self,
        actor: UserId,
        cmd: UnlinkOutfitPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = OutfitAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_state_based_noop(result, version)
    }
}

/// Command adapter for the Season aggregate.
#[derive(Clone, Debug)]
pub struct SeasonCommandsImpl {
    commands: CommandBackend,
}

impl SeasonCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-036 claims are
    /// inserted atomically inside the append transaction).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }

    /// Bootstrap the season creator's **project-scoped** `costume_designer`
    /// grant (openspec change `project-scoped-membership`, design D3).
    ///
    /// The project-scope mirror of the block-creation `OwnerBootstrapped`
    /// precedent: a production needs an accountable costume role from its
    /// first season, including a season that never gains a block — otherwise a
    /// block-less season is role-less and every season-scoped check on it is
    /// refused (the `829` D1 upload being the motivating case).
    ///
    /// Deliberate properties:
    ///
    /// - **Projector-independent:** the command path emits the grant; nothing
    ///   here reads a projection (CQRS boundary).
    /// - **Idempotent:** `ExpectedVersion::Any` plus the aggregate's
    ///   `is_state_idempotent` hook makes a second season in the same project,
    ///   or a redelivered event, a no-op instead of a duplicate grant.
    /// - **Best-effort:** a failure is logged and never fails the season
    ///   creation that already succeeded (audit-metadata doctrine: derived
    ///   context must not block command processing).
    async fn bootstrap_project_owner(&self, actor: UserId, project_id: ProjectId) {
        let cmd = BootstrapProjectOwner {
            project_id,
            user_id: actor.clone(),
        };
        let result = ProjectMembership::execute(&self.commands, project_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: Some(project_id),
            })
            .await;
        if let Err(error) = result {
            tracing::warn!(
                %error,
                project_id = %project_id.0,
                "failed to bootstrap the project-scoped owner role (season creator); \
                 the season itself was created"
            );
        }
    }
}

impl SeasonCommands for SeasonCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateSeason,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let claim_key = season_number_key(project_id.0, cmd.number);
        let result = SeasonAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor.clone()),
                provenance: Provenance::Human,
                project_id: Some(project_id),
            })
            .uniqueness_claim(UniquenessClaim::new(
                claim_key,
                ReservationKind::SeasonNumber,
                id,
            ))
            .await;
        let created = map_executed(id, result);
        // design D3: the season creator becomes the project's first
        // project-scoped `costume_designer`. Only after the season exists, and
        // never failing the creation (best-effort).
        if created.is_ok() {
            self.bootstrap_project_owner(actor, project_id).await;
        }
        created
    }

    async fn rename(
        &self,
        actor: UserId,
        cmd: RenameSeason,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SeasonAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn archive(
        &self,
        actor: UserId,
        cmd: ArchiveSeason,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SeasonAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the Block aggregate.
#[derive(Clone, Debug)]
pub struct BlockCommandsImpl {
    commands: CommandBackend,
}

impl BlockCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-036 claims are
    /// inserted atomically inside the append transaction).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl BlockCommands for BlockCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateBlock,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = Some(cmd.project_id);
        let claim_key = block_number_key(cmd.project_id.0, cmd.number);
        let result = BlockAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .uniqueness_claim(UniquenessClaim::new(
                claim_key,
                ReservationKind::BlockNumber,
                id,
            ))
            .await;
        map_executed(id, result)
    }

    async fn update_time_span(
        &self,
        actor: UserId,
        cmd: UpdateBlockTimeSpan,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = BlockAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the Episode aggregate.
#[derive(Clone, Debug)]
pub struct EpisodeCommandsImpl {
    commands: CommandBackend,
}

impl EpisodeCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-036 claims are
    /// inserted atomically inside the append transaction).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl EpisodeCommands for EpisodeCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateEpisode,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = Some(cmd.project_id);
        let claim_key = episode_number_key(cmd.project_id.0, cmd.number);
        let result = EpisodeAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .uniqueness_claim(UniquenessClaim::new(
                claim_key,
                ReservationKind::EpisodeNumber,
                id,
            ))
            .await;
        map_executed(id, result)
    }

    async fn rename(
        &self,
        actor: UserId,
        cmd: RenameEpisode,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = EpisodeAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the membership `BlockMembership` aggregate.
///
/// Every command is dispatched with `ExpectedVersion::Any` (the aggregate
/// enforces invitation/role/membership invariants itself) and carries the
/// authenticated `actor` as command metadata for audit (Decision 6).
/// The `project_id` is resolved from the targeted block's season.
#[derive(Clone, Debug)]
pub struct MembershipCommandsImpl {
    commands: CommandBackend,
}

impl MembershipCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

#[async_trait]
impl MembershipCommands for MembershipCommandsImpl {
    async fn invite(&self, actor: UserId, cmd: InviteMember) -> Result<(), DomainError> {
        let project_id = Some(cmd.project_id);
        let result = BlockMembership::execute(&self.commands, cmd.block_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        let _ = map_executed_result(Uuid::nil(), result)?;
        Ok(())
    }

    async fn accept_invitation(
        &self,
        actor: UserId,
        cmd: AcceptInvitation,
    ) -> Result<(), DomainError> {
        let project_id = Some(cmd.project_id);
        let result = BlockMembership::execute(&self.commands, cmd.block_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        let _ = map_executed_result(Uuid::nil(), result)?;
        Ok(())
    }

    async fn grant_role(&self, actor: UserId, cmd: GrantRole) -> Result<(), DomainError> {
        let project_id = Some(cmd.project_id);
        let result = BlockMembership::execute(&self.commands, cmd.block_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        let _ = map_executed_result(Uuid::nil(), result)?;
        Ok(())
    }

    async fn remove_member(&self, actor: UserId, cmd: RemoveMember) -> Result<(), DomainError> {
        let project_id = Some(cmd.project_id);
        let result = BlockMembership::execute(&self.commands, cmd.block_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        let _ = map_executed_result(Uuid::nil(), result)?;
        Ok(())
    }

    async fn leave_block(&self, actor: UserId, cmd: LeaveBlock) -> Result<(), DomainError> {
        let project_id = Some(cmd.project_id);
        let result = BlockMembership::execute(&self.commands, cmd.block_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        let _ = map_executed_result(Uuid::nil(), result)?;
        Ok(())
    }

    async fn bootstrap_owner(&self, actor: UserId, cmd: BootstrapOwner) -> Result<(), DomainError> {
        let project_id = Some(cmd.project_id);
        let result = BlockMembership::execute(&self.commands, cmd.block_id.0, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        let _ = map_executed_result(Uuid::nil(), result)?;
        Ok(())
    }
}

/// Command adapter for the CostumeCategory aggregate.
#[derive(Clone, Debug)]
pub struct CostumeCategoryCommandsImpl {
    commands: CommandBackend,
}

impl CostumeCategoryCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

impl CostumeCategoryCommands for CostumeCategoryCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        cmd: CreateCostumeCategory,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = CostumeCategoryAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_executed(id, result)
    }

    async fn rename(
        &self,
        actor: UserId,
        cmd: RenameCostumeCategory,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = CostumeCategoryAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn reorder(
        &self,
        actor: UserId,
        cmd: ReorderCostumeCategory,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = CostumeCategoryAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn archive(
        &self,
        actor: UserId,
        cmd: ArchiveCostumeCategory,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = CostumeCategoryAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

/// Command adapter for the Photo aggregate.
#[derive(Clone, Debug)]
pub struct PhotoCommandsImpl {
    commands: CommandBackend,
}

impl PhotoCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

#[async_trait]
impl PhotoCommands for PhotoCommandsImpl {
    async fn upload(
        &self,
        actor: UserId,
        cmd: UploadPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = PhotoAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn normalize_original(
        &self,
        actor: UserId,
        cmd: NormalizeOriginal,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PhotoAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn generate_variant(
        &self,
        actor: UserId,
        cmd: GenerateVariant,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PhotoAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn mark_variant_failed(
        &self,
        actor: UserId,
        cmd: MarkVariantFailed,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PhotoAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn delete(
        &self,
        actor: UserId,
        cmd: DeletePhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = PhotoAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}
/// Command adapter for the SceneShoot aggregate.
#[derive(Clone, Debug)]
pub struct SceneShootCommandsImpl {
    commands: CommandBackend,
}

impl SceneShootCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-036 claims and
    /// day-wrap finality are enforced inside the append transaction).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }

    /// Write-side wrap-finality gate (PR #389 review, issue #376).
    ///
    /// Dispatches the zero-event [`EnsureShootingDayOpen`] command against
    /// the ShootingDay **event stream** — the authoritative write-side
    /// state — so execution transitions are frozen on wrapped days even
    /// while the read-model projection still lags. This is a stream replay
    /// on the command path, **not** a read-model projection query (CQRS
    /// boundary hard rule).
    async fn ensure_day_open(&self, day_id: ShootingDayId) -> Result<(), DomainError> {
        // Probe before local no-op / error returns: the append-time guard
        // still protects every non-empty append in its own transaction.
        self.commands
            .postgres_runtime()
            .executor()
            .ensure_day_open(day_id)
            .await
    }
}

impl SceneShootCommands for SceneShootCommandsImpl {
    async fn plan(
        &self,
        actor: UserId,
        cmd: PlanSceneShoot,
    ) -> Result<(SceneShootId, AggregateVersion), DomainError> {
        let id = cmd.id;
        let project_id = cmd.project_id;
        let claim_key = scene_shoot_pair_key(cmd.scene_id, cmd.shooting_day_id.0);
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .uniqueness_claim(UniquenessClaim::new(
                claim_key,
                ReservationKind::SceneShootPair,
                id.0,
            ))
            .await;
        map_executed(id, result)
    }

    async fn replan(
        &self,
        actor: UserId,
        cmd: ReplanSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn start(
        &self,
        actor: UserId,
        cmd: StartSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn set_actual_order(
        &self,
        actor: UserId,
        cmd: SetActualOrder,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn finish(
        &self,
        actor: UserId,
        cmd: FinishSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn skip(
        &self,
        actor: UserId,
        cmd: SkipSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn add_note(
        &self,
        actor: UserId,
        cmd: AddSceneShootNote,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Any)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn update_note(
        &self,
        actor: UserId,
        cmd: UpdateSceneShootNote,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn remove_note(
        &self,
        actor: UserId,
        cmd: RemoveSceneShootNote,
    ) -> Result<AggregateVersion, DomainError> {
        // Serialize [probe -> append] against the day's wrap transition
        // (distributed per-day advisory lock, PR #389 review follow-up).
        self.ensure_day_open(cmd.shooting_day_id).await?;
        let shooting_day_id = cmd.shooting_day_id;
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .day_wrap_guard(shooting_day_id)
            .await;
        map_version_only(result)
    }

    async fn link_continuity_photo(
        &self,
        actor: UserId,
        cmd: LinkContinuityPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }

    async fn unlink_continuity_photo(
        &self,
        actor: UserId,
        cmd: UnlinkContinuityPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        let id = cmd.id;
        let version = cmd.version;
        check_nonzero_version(version)?;
        let project_id = cmd.project_id;
        let result = SceneShootAggregate::execute(&self.commands, id, cmd)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id,
            })
            .await;
        map_version_only(result)
    }
}

pub fn map_version_only(
    result: Result<CommandOutcome, CommandError>,
) -> Result<AggregateVersion, DomainError> {
    let (id, version) = map_executed_result(Uuid::nil(), result)?;
    let _ = id;
    Ok(version)
}

pub fn map_executed<Id>(
    id: Id,
    result: Result<CommandOutcome, CommandError>,
) -> Result<(Id, AggregateVersion), DomainError> {
    map_executed_result(id, result)
}

/// Translate a SierraDB stream version (0-based) to the canonical domain version (1-based).
/// `domain_version = stream_version + 1`
#[must_use]
pub fn stream_to_domain(stream_version: u64) -> AggregateVersion {
    AggregateVersion(stream_version + 1)
}

/// Translate the canonical domain version (1-based) back to a SierraDB stream version (0-based).
/// Returns `None` for domain version 0 (no events → no stream version).
#[must_use]
pub fn domain_to_stream(domain_version: AggregateVersion) -> Option<u64> {
    if domain_version.0 == 0 {
        None
    } else {
        Some(domain_version.0 - 1)
    }
}

/// Check that a domain version is non-zero and translate it to a SierraDB stream
/// version.  Combines [`check_nonzero_version`] + [`domain_to_stream`] so the
/// invariant (version > 0 ⇒ stream version is `Some`) is enforced by the type
/// system rather than by a comment-driven `expect`.  Returns
/// `DomainError::VersionConflict` for version 0.
pub fn domain_to_stream_checked(version: AggregateVersion) -> Result<u64, DomainError> {
    if version.0 == 0 {
        Err(DomainError::VersionConflict {
            expected: AggregateVersion(0),
            current: AggregateVersion(0),
        })
    } else {
        Ok(version.0 - 1)
    }
}

pub fn map_executed_result<Id>(
    id: Id,
    result: Result<CommandOutcome, CommandError>,
) -> Result<(Id, AggregateVersion), DomainError> {
    match result {
        Ok(CommandOutcome::Executed { event_count: 0, .. }) => {
            Err(DomainError::conflict("command produced no events"))
        }
        Ok(CommandOutcome::Executed {
            version: Some(version),
            ..
        }) => Ok((id, version)),
        Ok(CommandOutcome::Executed { version: None, .. }) => {
            Err(DomainError::conflict("command produced no events"))
        }
        Ok(CommandOutcome::Idempotent { version }) => Ok((id, version)),
        Err(error) => Err(error.into_domain()),
    }
}

/// Check that a domain version is non-zero (valid for update operations).
/// Returns `DomainError::VersionConflict` when `version.0 == 0`.
pub fn check_nonzero_version(version: AggregateVersion) -> Result<(), DomainError> {
    if version.0 == 0 {
        Err(DomainError::VersionConflict {
            expected: AggregateVersion(0),
            current: AggregateVersion(0),
        })
    } else {
        Ok(())
    }
}

/// Command adapter for the dedicated AI configuration aggregate.
#[derive(Clone, Debug)]
pub struct AiConfigCommandsImpl {
    commands: CommandBackend,
}

impl AiConfigCommandsImpl {
    /// Build the adapter over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(pool: PgPool) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
        }
    }
}

#[async_trait]
impl AiConfigCommands for AiConfigCommandsImpl {
    async fn create(
        &self,
        actor: UserId,
        command: CreateAiConfig,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        let id = command.id;
        let result = AiConfig::execute(&self.commands, id, command)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: None,
            })
            .await;
        map_executed(id, result)
    }

    async fn update(
        &self,
        actor: UserId,
        command: UpdateAiConfig,
    ) -> Result<AggregateVersion, DomainError> {
        let id = command.id;
        let version = command.version;
        check_nonzero_version(version)?;
        let result = AiConfig::execute(&self.commands, id, command)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: None,
            })
            .await;
        map_version_only(result)
    }

    async fn revoke(
        &self,
        actor: UserId,
        command: RevokeAiConfig,
    ) -> Result<AggregateVersion, DomainError> {
        let id = command.id;
        let version = command.version;
        check_nonzero_version(version)?;
        let result = AiConfig::execute(&self.commands, id, command)
            .expected_version(ExpectedVersion::Exact(domain_to_stream_checked(version)?))
            .metadata(EventMetadata {
                actor: Some(actor),
                provenance: Provenance::Human,
                project_id: None,
            })
            .await;
        map_version_only(result)
    }
}

#[cfg(test)]
mod tests {
    // Test code lifts the workspace clippy panics/unwrap lints via
    // `#![cfg_attr(test, allow(...))]` in `crates/infra/src/lib.rs`.

    use breakdown_core::shared::AggregateVersion;

    use super::domain_to_stream_checked;

    /// Kills the five `domain_to_stream_checked` mutants: `==`→`!=`,
    /// `Ok(0)`/`Ok(1)`, `-`→`+`/`/`. The function must reject version 0 with
    /// a `VersionConflict` and return `version - 1` for any version > 0.
    #[test]
    fn domain_to_stream_checked_rejects_zero_and_decrements() {
        // Version 0 → Err (kills the ==→!= mutant, which would return Ok).
        let err =
            domain_to_stream_checked(AggregateVersion(0)).expect_err("version 0 must be rejected");
        assert_eq!(
            err,
            breakdown_core::error::DomainError::VersionConflict {
                expected: AggregateVersion(0),
                current: AggregateVersion(0),
            }
        );

        // INITIAL (1) → Ok(0). Kills Ok(1) and the -→+ mutant (which gives 2).
        assert_eq!(
            domain_to_stream_checked(AggregateVersion::INITIAL).expect("INITIAL ok"),
            0
        );

        // Arbitrary version → Ok(version - 1). Kills Ok(0), Ok(1), -→+, -→/.
        assert_eq!(
            domain_to_stream_checked(AggregateVersion(42)).expect("42 ok"),
            41
        );
    }
}
