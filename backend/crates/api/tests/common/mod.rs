// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// Shared fake ports for every `api` integration-test binary: each harness
// includes this module and wires only the fakes it needs, so `dead_code`
// fires for the rest. Hoisted to the module (issue #1004) instead of ~65
// per-item `#[expect(dead_code)]`, whose expectations would be unfulfilled in
// the binaries that DO use the item.
#![allow(
    dead_code,
    reason = "shared test-support module: each api test binary includes it and wires only a subset of the fakes"
)]

use breakdown_core::block::commands::{CreateBlock, UpdateBlockTimeSpan};
use breakdown_core::block::ports::{BlockCommands, BlockRepository};
use breakdown_core::block::views::BlockView;
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::character::commands::{
    CreateCharacter, UpdateCharacterCategory, UpdateContactInfo, UpdateMeasurements,
};
use breakdown_core::character::ports::{CharacterCommands, CharacterRepository};
use breakdown_core::character::views::{CharacterAppearanceView, CharacterView};
use breakdown_core::costume_category::commands::{
    ArchiveCostumeCategory, CreateCostumeCategory, RenameCostumeCategory, ReorderCostumeCategory,
};
use breakdown_core::costume_category::ports::{CostumeCategoryCommands, CostumeCategoryRepository};
use breakdown_core::costume_category::views::CostumeCategoryView;
use breakdown_core::episode::commands::{CreateEpisode, RenameEpisode};
use breakdown_core::episode::ports::{EpisodeCommands, EpisodeRepository};
use breakdown_core::episode::views::EpisodeView;
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::SCENE_NOT_FOUND;
use breakdown_core::outfit::commands::{
    AddPieceToOutfit, CreateOutfit, CreateOutfitVariant, LinkOutfitPhoto, RemovePieceFromOutfit,
    RenameOutfit, UnlinkOutfitPhoto, UpdateOutfitNotes,
};
use breakdown_core::outfit::ports::{OutfitCommands, OutfitRepository};
use breakdown_core::outfit::views::OutfitView;
use breakdown_core::photo::commands::{
    DeletePhoto, GenerateVariant, MarkVariantFailed, NormalizeOriginal, UploadPhoto,
};
use breakdown_core::photo::ports::{PhotoCommands, PhotoRepository, PhotoStorage};
use breakdown_core::photo::views::{PhotoBytes, PhotoView};
use breakdown_core::piece::commands::{
    AddPieceDetail, AddPieceToSeason, CreatePiece, LinkPiecePhoto, RemovePieceDetail,
    RemovePieceFromSeason, RenamePiece, SetPieceCategory, UnlinkPiecePhoto, UpdatePieceDetail,
    UpdatePieceNotes,
};
use breakdown_core::piece::ports::{PieceCommands, PieceRepository};
use breakdown_core::piece::views::PieceView;
use breakdown_core::reporting::{
    EnqueueArchivalRequest, EnqueueArchivalResult, ReportArchivalError, ReportArchivalQueue,
    ReportJobId, ReportJobStatus,
};
use breakdown_core::scene::commands::{
    AddOutfitBeat, AssignCharacter, CreateScene, RemoveCharacter, RemoveOutfitBeat,
    ScheduleSceneOnShootingDay, UnscheduleSceneFromShootingDay, UpdateOutfitBeat,
    UpdateSceneDetails,
};
use breakdown_core::scene::ports::{SceneCommands, SceneRepository};
use breakdown_core::scene::views::SceneView;
use breakdown_core::scene_shoot::commands::{
    AddSceneShootNote, FinishSceneShoot, LinkContinuityPhoto, PlanSceneShoot, RemoveSceneShootNote,
    ReplanSceneShoot, SetActualOrder, SkipSceneShoot, StartSceneShoot, UnlinkContinuityPhoto,
    UpdateSceneShootNote,
};
use breakdown_core::scene_shoot::ports::{
    SceneShootCommands, SceneShootReportRepository, SceneShootRepository,
};
use breakdown_core::scene_shoot::views::{
    AggregateSollIstReport, DispoRow, SceneShootView, ShootDayRow, SollIstReport,
};
use breakdown_core::season::commands::{ArchiveSeason, CreateSeason, RenameSeason};
use breakdown_core::season::ports::{SeasonCommands, SeasonRepository};
use breakdown_core::season::views::SeasonView;
use breakdown_core::settings::commands::{
    CreateCredentialBinding, RevokeCredential, RotateCredentialBinding,
};
use breakdown_core::settings::ports::{
    CredentialVault, SecretValue, SettingsCommands, SettingsRepository,
};
use breakdown_core::settings::views::{CredentialBindingState, SettingsView};
use breakdown_core::shared::{
    AggregateVersion, BlockId, EpisodeId, PhotoId, PhotoVariant, ProjectId, SceneShootId, SeasonId,
    ShootingDayId, UserId,
};
use breakdown_core::shooting_day::commands::WrapShootingDay;
use breakdown_core::shooting_day::commands::{
    ArchiveShootingDay, CreateShootingDay, RenameShootingDay, ReorderShootingDay,
    RescheduleShootingDay,
};
use breakdown_core::shooting_day::ports::{ShootingDayCommands, ShootingDayRepository};
use breakdown_core::shooting_day::views::ShootingDayView;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

use async_trait::async_trait;
use breakdown_core::audit::{AuditEntry, AuditRepository};
use breakdown_core::membership::commands::{
    AcceptInvitation, BootstrapOwner, GrantRole, InviteMember, LeaveBlock, RemoveMember,
};
use breakdown_core::membership::ports::{MembershipCommands, MembershipRepository};
use breakdown_core::membership::{MembershipStateKind, MembershipView, Role};
use jiff::Timestamp;
use std::collections::HashSet;

use api::state::Ports;
use breakdown_core::ai::{
    AiConfigCommands, AiConfigError, AiConfigRepository, AiConfigView, AiImportEnqueueRequest,
    AiImportEnqueueResult, AiImportJob, AiImportJobId, AiImportMapping, AiImportMappingRepository,
    AiImportProgress, AiImportQueue, CreateAiConfig, DocumentKind, JobStatus, LlmProvider,
    ReasoningEffortChoice, RevokeAiConfig, Telemetry, UpdateAiConfig, extraction_model_acceptable,
    supports_reasoning_effort,
};
use infra::ai::MemoryAiPreviewStore;

#[derive(Clone, Default)]
pub struct FakeSceneCommands {
    /// Failure injection for the piece-beat command paths (issue #546
    /// handler tests): the next beat command fails with this error.
    fail_next_beat: Arc<Mutex<Option<DomainError>>>,
}

// Failure injection is used only by the beat-route test binaries; other
// test binaries sharing `common` never call it (dead_code there).
impl FakeSceneCommands {
    pub async fn fail_next_beat(&self, err: DomainError) {
        *self.fail_next_beat.lock().await = Some(err);
    }

    async fn take_beat_failure(&self) -> Option<DomainError> {
        self.fail_next_beat.lock().await.take()
    }
}

impl SceneCommands for FakeSceneCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateScene,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn update_details(
        &self,
        _actor: UserId,
        _cmd: UpdateSceneDetails,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn assign_character(
        &self,
        _actor: UserId,
        _cmd: AssignCharacter,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn remove_character(
        &self,
        _actor: UserId,
        _cmd: RemoveCharacter,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn add_outfit_beat(
        &self,
        _actor: UserId,
        _cmd: AddOutfitBeat,
    ) -> Result<AggregateVersion, DomainError> {
        if let Some(err) = self.take_beat_failure().await {
            return Err(err);
        }
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn update_outfit_beat(
        &self,
        _actor: UserId,
        _cmd: UpdateOutfitBeat,
    ) -> Result<AggregateVersion, DomainError> {
        if let Some(err) = self.take_beat_failure().await {
            return Err(err);
        }
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn remove_outfit_beat(
        &self,
        _actor: UserId,
        _cmd: RemoveOutfitBeat,
    ) -> Result<AggregateVersion, DomainError> {
        if let Some(err) = self.take_beat_failure().await {
            return Err(err);
        }
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn schedule_on_shooting_day(
        &self,
        _actor: UserId,
        _cmd: ScheduleSceneOnShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn unschedule_from_shooting_day(
        &self,
        _actor: UserId,
        _cmd: UnscheduleSceneFromShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

#[derive(Clone, Default)]
pub struct FakeCharacterCommands;

impl CharacterCommands for FakeCharacterCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateCharacter,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn update_measurements(
        &self,
        _actor: UserId,
        _cmd: UpdateMeasurements,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn update_contact_info(
        &self,
        _actor: UserId,
        _cmd: UpdateContactInfo,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }

    async fn update_category(
        &self,
        _actor: UserId,
        _cmd: UpdateCharacterCategory,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

/// A `Detail` command outcome, keyed by [`DetailCommandKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DetailCommandKind {
    Update,
    Remove,
}

#[derive(Clone, Default)]
pub struct FakePieceCommands {
    /// Issue #544: programmable outcome for the detail edit/delete commands so
    /// a handler test can exercise the 404 `piece-detail.not-found` and the
    /// 409 version fence without a live event store. Absent = the default
    /// success (one version bump).
    pub detail_result: Arc<Mutex<HashMap<DetailCommandKind, DomainError>>>,
    /// Issue #544: the `detail_id`s the handler actually dispatched, so a test
    /// can assert the body/path id agreement and that a denied caller sends
    /// nothing at all.
    pub detail_calls: Arc<Mutex<Vec<(DetailCommandKind, Uuid)>>>,
    /// CR-001: programmable outcome for the photo-link dispatches (piece and
    /// outfit alike), so a handler test can prove the compensating storage
    /// delete runs when the link is refused. Absent = success.
    pub link_photo_result: Arc<Mutex<Option<DomainError>>>,
    /// CR-001: the `photo_id`s whose link the handler actually dispatched.
    pub link_photo_calls: Arc<Mutex<Vec<Uuid>>>,
}

// This `mod common` is compiled into EVERY api test binary, but the #544
// helpers are only used by `handler_piece_detail` — the same reason the
// struct itself carries `#[allow(dead_code)]`.
impl FakePieceCommands {
    /// Force the next outcome of a detail command (e.g. a 404 or a 409).
    pub async fn fail_detail(&self, kind: DetailCommandKind, err: DomainError) {
        self.detail_result.lock().await.insert(kind, err);
    }

    /// The `detail_id`s dispatched so far, in order.
    pub async fn detail_ids(&self) -> Vec<(DetailCommandKind, Uuid)> {
        self.detail_calls.lock().await.clone()
    }

    /// CR-001: make every following photo link fail (e.g. with a version
    /// conflict) so the handler's compensation path runs.
    pub async fn fail_link_photo(&self, err: DomainError) {
        self.link_photo_result.lock().await.replace(err);
    }

    /// CR-001: the `photo_id`s whose link was dispatched, in order.
    pub async fn link_photo_ids(&self) -> Vec<Uuid> {
        self.link_photo_calls.lock().await.clone()
    }

    async fn record_link_photo(&self, photo_id: Uuid) -> Result<AggregateVersion, DomainError> {
        self.link_photo_calls.lock().await.push(photo_id);
        match self.link_photo_result.lock().await.clone() {
            Some(err) => Err(err),
            None => Ok(AggregateVersion::INITIAL.next()),
        }
    }

    async fn record_detail(
        &self,
        kind: DetailCommandKind,
        detail_id: Uuid,
    ) -> Result<AggregateVersion, DomainError> {
        self.detail_calls.lock().await.push((kind, detail_id));
        match self.detail_result.lock().await.get(&kind) {
            Some(err) => Err(err.clone()),
            None => Ok(AggregateVersion::INITIAL.next()),
        }
    }
}

impl PieceCommands for FakePieceCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreatePiece,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn rename(
        &self,
        _actor: UserId,
        _cmd: RenamePiece,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn update_notes(
        &self,
        _actor: UserId,
        _cmd: UpdatePieceNotes,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn add_to_season(
        &self,
        _actor: UserId,
        _cmd: AddPieceToSeason,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn remove_from_season(
        &self,
        _actor: UserId,
        _cmd: RemovePieceFromSeason,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn add_detail(
        &self,
        _actor: UserId,
        _cmd: AddPieceDetail,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn update_detail(
        &self,
        _actor: UserId,
        cmd: UpdatePieceDetail,
    ) -> Result<AggregateVersion, DomainError> {
        self.record_detail(DetailCommandKind::Update, cmd.detail.id)
            .await
    }
    async fn remove_detail(
        &self,
        _actor: UserId,
        cmd: RemovePieceDetail,
    ) -> Result<AggregateVersion, DomainError> {
        self.record_detail(DetailCommandKind::Remove, cmd.detail_id)
            .await
    }
    async fn set_category(
        &self,
        _actor: UserId,
        _cmd: SetPieceCategory,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn link_photo(
        &self,
        _actor: UserId,
        cmd: LinkPiecePhoto,
    ) -> Result<AggregateVersion, DomainError> {
        self.record_link_photo(cmd.photo_id).await
    }
    async fn unlink_photo(
        &self,
        _actor: UserId,
        _cmd: UnlinkPiecePhoto,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

impl OutfitCommands for FakePieceCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateOutfit,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn create_variant(
        &self,
        _actor: UserId,
        cmd: CreateOutfitVariant,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn rename(
        &self,
        _actor: UserId,
        _cmd: RenameOutfit,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn update_notes(
        &self,
        _actor: UserId,
        _cmd: UpdateOutfitNotes,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn add_piece(
        &self,
        _actor: UserId,
        _cmd: AddPieceToOutfit,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn remove_piece(
        &self,
        _actor: UserId,
        _cmd: RemovePieceFromOutfit,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn link_photo(
        &self,
        _actor: UserId,
        cmd: LinkOutfitPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        self.record_link_photo(cmd.photo_id).await
    }
    async fn unlink_photo(
        &self,
        _actor: UserId,
        _cmd: UnlinkOutfitPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

#[derive(Clone, Default)]
pub struct FakeCostumeCategoryCommands;

impl CostumeCategoryCommands for FakeCostumeCategoryCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateCostumeCategory,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn rename(
        &self,
        _actor: UserId,
        _cmd: RenameCostumeCategory,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn reorder(
        &self,
        _actor: UserId,
        _cmd: ReorderCostumeCategory,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn archive(
        &self,
        _actor: UserId,
        _cmd: ArchiveCostumeCategory,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

#[derive(Clone, Default)]
pub struct FakeSeasonCommands;

impl SeasonCommands for FakeSeasonCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateSeason,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn rename(
        &self,
        _actor: UserId,
        _cmd: RenameSeason,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn archive(
        &self,
        _actor: UserId,
        _cmd: ArchiveSeason,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

#[derive(Clone, Default)]
pub struct FakeBlockCommands;

impl BlockCommands for FakeBlockCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateBlock,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn update_time_span(
        &self,
        _actor: UserId,
        _cmd: UpdateBlockTimeSpan,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

#[derive(Clone, Default)]
pub struct FakeEpisodeCommands {
    /// `CreateEpisode` commands the apply dispatched (issue #581).
    pub created: Arc<Mutex<Vec<CreateEpisode>>>,
}

impl EpisodeCommands for FakeEpisodeCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateEpisode,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        self.created.lock().await.push(cmd.clone());
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn rename(
        &self,
        _actor: UserId,
        _cmd: RenameEpisode,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

// ---- Membership fakes (Section 6.4) ----

/// In-memory membership command adapter that records the last dispatched
/// command per method so handler tests can assert actor/target mapping.
#[derive(Clone, Default)]
pub struct FakeMembershipCommands {
    pub last_invite: Arc<Mutex<Option<(UserId, InviteMember)>>>,
    pub last_accept: Arc<Mutex<Option<(UserId, AcceptInvitation)>>>,
    pub last_grant: Arc<Mutex<Option<(UserId, GrantRole)>>>,
    pub last_remove: Arc<Mutex<Option<(UserId, RemoveMember)>>>,
    pub last_leave: Arc<Mutex<Option<(UserId, LeaveBlock)>>>,
    pub last_bootstrap: Arc<Mutex<Option<(UserId, BootstrapOwner)>>>,
}

#[async_trait]
impl MembershipCommands for FakeMembershipCommands {
    async fn invite(&self, actor: UserId, cmd: InviteMember) -> Result<(), DomainError> {
        *self.last_invite.lock().await = Some((actor, cmd));
        Ok(())
    }
    async fn accept_invitation(
        &self,
        actor: UserId,
        cmd: AcceptInvitation,
    ) -> Result<(), DomainError> {
        *self.last_accept.lock().await = Some((actor, cmd));
        Ok(())
    }
    async fn grant_role(&self, actor: UserId, cmd: GrantRole) -> Result<(), DomainError> {
        *self.last_grant.lock().await = Some((actor, cmd));
        Ok(())
    }
    async fn remove_member(&self, actor: UserId, cmd: RemoveMember) -> Result<(), DomainError> {
        *self.last_remove.lock().await = Some((actor, cmd));
        Ok(())
    }
    async fn leave_block(&self, actor: UserId, cmd: LeaveBlock) -> Result<(), DomainError> {
        *self.last_leave.lock().await = Some((actor, cmd));
        Ok(())
    }
    async fn bootstrap_owner(&self, actor: UserId, cmd: BootstrapOwner) -> Result<(), DomainError> {
        *self.last_bootstrap.lock().await = Some((actor, cmd));
        Ok(())
    }
}

/// Seeded membership rows: `(block_id, user_id) → (role, state)` backing
/// `FakeMembershipRepo::detailed` (issue #348).
type DetailedMembers = HashMap<(BlockId, UserId), (Role, MembershipStateKind)>;

/// In-memory membership repository whose predicates resolve from seeded data
/// (issue #348) instead of hardcoding `Ok(true)`.
///
/// Two seed collections feed every method:
///
/// - `members`: `(block_id, user_id)` pairs, meaning an *active*
///   `CostumeAssistant` (the historical shorthand kept for
///   `is_active_member`-style tests).
/// - `detailed`: `(block_id, user_id) → (role, state)` rows for
///   role/state-distinct seeds (designers, pending invitees, …).
/// - `scopes`: `block_id → (season_id, project_id)` attribution so the
///   season/series-scoped predicates know which block belongs where.
///
/// The explicit `*_override` knobs keep precedence over the seeded data, so
/// error-injection (`Err`) and pinned allow/deny tests keep working. With no
/// override and no matching seed row the predicates fail closed (`Ok(false)`)
/// — like the production SQL, which matches no row — so these fakes can no
/// longer mask a broken predicate. The Tier-4 tests in
/// `crates/integration-tests/tests/membership_round_trip.rs` pin the same
/// truth tables against real SQL.
#[derive(Clone, Default)]
pub struct FakeMembershipRepo {
    pub members: Arc<Mutex<HashSet<(BlockId, UserId)>>>,
    /// Role/state-distinct membership rows (see the struct docs).
    pub detailed: Arc<Mutex<DetailedMembers>>,
    /// Block → (season, series) scope attribution (see the struct docs).
    pub scopes: Arc<Mutex<HashMap<BlockId, (SeasonId, ProjectId)>>>,
    /// Configurable outcome of `has_active_credential_role` — lets handler
    /// tests exercise the allow/deny/error branches of the AI import
    /// credential gate deterministically. `None` = resolve from seeded data.
    pub credential_role_override: Arc<Mutex<Option<Result<bool, DomainError>>>>,
    /// Configurable outcome of `has_active_ops_role` — lets tests exercise
    /// the ops gate (issue #409) deterministically. `None` = resolve from
    /// seeded data.
    pub ops_role_override: Arc<Mutex<Option<Result<bool, DomainError>>>>,
    /// Configurable outcome of `has_active_costume_role_in_season` — lets handler
    /// tests exercise the allow/deny branches of handler-internal authz gates.
    /// `None` = resolve from seeded data.
    pub piece_role_override: Arc<Mutex<Option<Result<bool, DomainError>>>>,
    /// Per-season outcome for `has_active_costume_role_in_season`
    /// (issue #532): `season_id → Result`. Consulted **before**
    /// [Self::piece_role_override], so a test can deny the character's
    /// season while allowing a repertoire season (the ANY semantics of the
    /// piece scope resolution) and — via an `Err` entry — simulate a
    /// database failure for one season only. Seasons absent from the map fall
    /// through to the next source.
    pub piece_role_by_season: Arc<Mutex<HashMap<Uuid, Result<bool, DomainError>>>>,
    /// Configurable outcome of `has_active_report_archive_role_in_season` — lets handler
    /// tests exercise the allow/deny branches of report-archive authz gates.
    /// `None` = resolve from seeded data.
    pub report_archive_role_override: Arc<Mutex<Option<Result<bool, DomainError>>>>,
    /// Configurable outcome of `has_active_membership_in_project` — lets handler
    /// tests exercise the allow/deny branches of the series-scoped audit gate
    /// (issue #342). `None` = resolve from seeded data.
    pub series_membership_override: Arc<Mutex<Option<Result<bool, DomainError>>>>,
    /// Configurable outcome of `has_active_costume_role_in_project` — lets
    /// handler tests exercise the allow/deny/error branches of the series-scoped
    /// photo gate (issue #535). `None` = resolve from seeded data.
    pub series_piece_role_override: Arc<Mutex<Option<Result<bool, DomainError>>>>,
    /// **Project-scoped** grants (openspec change `project-scoped-membership`):
    /// `(project_id, user_id) → role`, the in-memory mirror of
    /// `projection_project_membership`. Deliberately separate from `detailed`
    /// (which is block-scoped): the two scopes coexist and the effective
    /// resolution reads both, block first.
    pub project_roles: Arc<Mutex<HashMap<(ProjectId, UserId), Role>>>,
    /// Season → project attribution, mirroring `projection_season.project_id`.
    /// The project fallback resolves the project *from the season*, never from
    /// the request; a season absent from this map cannot fall back (fail
    /// closed), exactly like a missing season projection row.
    pub season_projects: Arc<Mutex<HashMap<Uuid, ProjectId>>>,
}

impl FakeMembershipRepo {
    /// Seed an *active* membership with an explicit role in a known
    /// season/series scope (block → season/series attribution included).
    pub async fn seed_active(
        &self,
        block_id: BlockId,
        user_id: UserId,
        role: Role,
        season_id: SeasonId,
        project_id: ProjectId,
    ) {
        self.seed_with_state(
            block_id,
            user_id,
            role,
            MembershipStateKind::Active,
            season_id,
            project_id,
        )
        .await;
    }

    /// Seed a membership in any state (e.g. a pending invitee) in a known
    /// season/series scope.
    pub async fn seed_with_state(
        &self,
        block_id: BlockId,
        user_id: UserId,
        role: Role,
        state: MembershipStateKind,
        season_id: SeasonId,
        project_id: ProjectId,
    ) {
        self.detailed
            .lock()
            .await
            .insert((block_id, user_id), (role, state));
        self.scopes
            .lock()
            .await
            .insert(block_id, (season_id, project_id));
        self.season_projects
            .lock()
            .await
            .insert(season_id.0, project_id);
    }

    /// Seed an active **project-scoped** costume grant — the in-memory mirror
    /// of a `projection_project_membership` row.
    ///
    /// Use it for the block-less cases: a season without blocks is role-less in
    /// the block scope, so only a project grant can authorize it.
    pub async fn seed_project_role(&self, project_id: ProjectId, user_id: UserId, role: Role) {
        self.project_roles
            .lock()
            .await
            .insert((project_id, user_id), role);
    }

    /// The project a seeded season belongs to, if any block was attributed to
    /// it through [`Self::seed_active`] / [`Self::seed_with_state`].
    async fn project_of_season(&self, season_id: &SeasonId) -> Option<ProjectId> {
        if let Some(project) = self.season_projects.lock().await.get(&season_id.0) {
            return Some(*project);
        }
        // Fall back to the block attribution: `scopes` is what the seeding
        // helpers always populate.
        self.scopes
            .lock()
            .await
            .values()
            .find(|(season, _)| season == season_id)
            .map(|(_, project)| *project)
    }

    /// Seed an active credential-role membership (designer) for `user_id`
    /// in a fresh scope. Convenience for credential-gate allow-path tests
    /// (ADR-027); the predicate is global, so the scope is arbitrary.
    pub async fn seed_credential_designer(&self, block_id: BlockId, user_id: UserId) {
        self.seed_active(
            block_id,
            user_id,
            Role::CostumeDesigner,
            SeasonId::new(),
            ProjectId::new(),
        )
        .await;
    }

    /// Every known row as `(block_id, user_id, role, state)`: the `members`
    /// shorthand (active assistant) unioned with the `detailed` rows, which
    /// win on key conflict.
    async fn rows(&self) -> Vec<(BlockId, UserId, Role, MembershipStateKind)> {
        let members = self.members.lock().await;
        let detailed = self.detailed.lock().await;
        let mut rows: DetailedMembers = members
            .iter()
            .map(|key| {
                (
                    key.clone(),
                    (Role::CostumeAssistant, MembershipStateKind::Active),
                )
            })
            .collect();
        rows.extend(detailed.iter().map(|(k, v)| (k.clone(), *v)));
        rows.into_iter()
            .map(|((block_id, user_id), (role, state))| (block_id, user_id, role, state))
            .collect()
    }

    /// Season-scoped allowlist check over the seeded rows: some *active* row
    /// for `user_id` whose role is in `allowed` and whose block is attributed
    /// to `season_id`. Unknown blocks never match (fail closed).
    async fn has_seeded_role_in_season(
        &self,
        season_id: &SeasonId,
        user_id: &UserId,
        allowed: &[Role],
    ) -> bool {
        let rows = self.rows().await;
        let scopes = self.scopes.lock().await;
        rows.iter().any(|(block_id, row_user, role, state)| {
            row_user == user_id
                && *state == MembershipStateKind::Active
                && allowed.contains(role)
                && scopes
                    .get(block_id)
                    .is_some_and(|(season, _)| season == season_id)
        })
    }
}

#[async_trait]
impl MembershipRepository for FakeMembershipRepo {
    async fn find(
        &self,
        block_id: BlockId,
        user_id: UserId,
    ) -> Result<Option<MembershipView>, DomainError> {
        if let Some((role, state)) = self.detailed.lock().await.get(&(block_id, user_id.clone())) {
            return Ok(Some(MembershipView {
                block_id,
                user_id,
                role: *role,
                state: *state,
                joined_at: Timestamp::now(),
            }));
        }
        if self
            .members
            .lock()
            .await
            .contains(&(block_id, user_id.clone()))
        {
            Ok(Some(MembershipView {
                block_id,
                user_id,
                role: Role::CostumeAssistant,
                state: MembershipStateKind::Active,
                joined_at: Timestamp::now(),
            }))
        } else {
            Ok(None)
        }
    }
    async fn list_by_block(
        &self,
        block_id: BlockId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<MembershipView>, DomainError> {
        let members = self.members.lock().await;
        let detailed = self.detailed.lock().await;
        let mut rows: DetailedMembers = members
            .iter()
            .filter(|(b, _)| *b == block_id)
            .map(|key| {
                (
                    key.clone(),
                    (Role::CostumeAssistant, MembershipStateKind::Active),
                )
            })
            .collect();
        rows.extend(
            detailed
                .iter()
                .filter(|((b, _), _)| *b == block_id)
                .map(|(k, v)| (k.clone(), *v)),
        );
        Ok(rows
            .into_iter()
            .map(|((b, u), (role, state))| MembershipView {
                block_id: b,
                user_id: u,
                role,
                state,
                joined_at: Timestamp::now(),
            })
            .collect())
    }
    async fn is_active_member(
        &self,
        block_id: BlockId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        if let Some((_, state)) = self.detailed.lock().await.get(&(block_id, user_id.clone())) {
            return Ok(*state == MembershipStateKind::Active);
        }
        Ok(self.members.lock().await.contains(&(block_id, user_id)))
    }

    async fn has_active_membership_in_project(
        &self,
        project_id: ProjectId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        if let Some(result) = self.series_membership_override.lock().await.clone() {
            return result;
        }
        // Role-agnostic (issue #342): any *active* row whose block is
        // attributed to the series grants access. Unscoped rows never match.
        let rows = self.rows().await;
        let scopes = self.scopes.lock().await;
        Ok(rows.iter().any(|(block_id, row_user, _, state)| {
            row_user == &user_id
                && *state == MembershipStateKind::Active
                && scopes
                    .get(block_id)
                    .is_some_and(|(_, series)| series == &project_id)
        }))
    }

    async fn has_active_costume_role_in_project(
        &self,
        project_id: ProjectId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        if let Some(result) = self.series_piece_role_override.lock().await.clone() {
            return result;
        }
        // Series-scoped piece-role allowlist over the seeded rows (issue
        // #535): the photo-gate predicate. Unscoped rows never match.
        let rows = self.rows().await;
        let scopes = self.scopes.lock().await;
        Ok(rows.iter().any(|(block_id, row_user, role, state)| {
            row_user == &user_id
                && *state == MembershipStateKind::Active
                && matches!(
                    role,
                    Role::CostumeDesigner | Role::WardrobeSupervisor | Role::CostumeAssistant
                )
                && scopes
                    .get(block_id)
                    .is_some_and(|(_, series)| series == &project_id)
        }))
    }

    async fn has_active_costume_role_in_season(
        &self,
        season_id: SeasonId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        if let Some(result) = self.piece_role_by_season.lock().await.get(&season_id.0) {
            return result.clone();
        }
        if let Some(result) = self.piece_role_override.lock().await.clone() {
            return result;
        }
        Ok(self
            .has_seeded_role_in_season(
                &season_id,
                &user_id,
                &[
                    Role::CostumeDesigner,
                    Role::WardrobeSupervisor,
                    Role::CostumeAssistant,
                ],
            )
            .await)
    }

    async fn effective_costume_role_in_season(
        &self,
        season_id: SeasonId,
        user_id: UserId,
    ) -> Result<Option<Role>, DomainError> {
        // Scope 1 — the block-scoped predicate, unchanged (its overrides and
        // seeded rows still decide). The winning ROLE is re-derived from the
        // seeded rows so tests can observe the precedence, not just a verdict.
        if self
            .has_active_costume_role_in_season(season_id, user_id.clone())
            .await?
        {
            let rows = self.rows().await;
            let scopes = self.scopes.lock().await;
            let block_role = rows
                .into_iter()
                .find(|(block_id, row_user, role, state)| {
                    row_user == &user_id
                        && *state == MembershipStateKind::Active
                        && matches!(
                            role,
                            Role::CostumeDesigner
                                | Role::WardrobeSupervisor
                                | Role::CostumeAssistant
                        )
                        && scopes
                            .get(block_id)
                            .is_some_and(|(season, _)| season == &season_id)
                })
                .map(|(_, _, role, _)| role);
            if block_role.is_some() {
                return Ok(block_role);
            }
            // The block scope said "allow" through an override without a
            // matching seeded row (allow-injection tests): answer with a
            // representative role rather than a bogus deny.
            return Ok(Some(Role::CostumeDesigner));
        }
        // Scope 2 — a project-scoped grant on the project this season belongs
        // to. An unattributed season cannot fall back (fail closed).
        let Some(project_id) = self.project_of_season(&season_id).await else {
            return Ok(None);
        };
        Ok(self
            .project_roles
            .lock()
            .await
            .iter()
            .find(|((project, user), role)| {
                *project == project_id
                    && user == &user_id
                    && matches!(
                        role,
                        Role::CostumeDesigner | Role::WardrobeSupervisor | Role::CostumeAssistant
                    )
            })
            .map(|(_, role)| *role))
    }

    async fn has_active_report_archive_role_in_season(
        &self,
        season_id: SeasonId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        if let Some(result) = self.report_archive_role_override.lock().await.clone() {
            return result;
        }
        // `piece_assistant` is deliberately excluded (manual archival is a
        // deliberate remediation action) — mirroring the SQL allowlist.
        Ok(self
            .has_seeded_role_in_season(
                &season_id,
                &user_id,
                &[Role::CostumeDesigner, Role::WardrobeSupervisor],
            )
            .await)
    }

    async fn has_active_credential_role(&self, user_id: UserId) -> Result<bool, DomainError> {
        if let Some(result) = self.credential_role_override.lock().await.clone() {
            return result;
        }
        // ADR-027: designer + assistant only, global scope (any block).
        // `wardrobe_supervisor` is excluded even when actively seeded.
        Ok(self.rows().await.iter().any(|(_, row_user, role, state)| {
            row_user == &user_id
                && *state == MembershipStateKind::Active
                && matches!(role, Role::CostumeDesigner | Role::CostumeAssistant)
        }))
    }

    async fn has_active_ops_role(&self, user_id: UserId) -> Result<bool, DomainError> {
        if let Some(result) = self.ops_role_override.lock().await.clone() {
            return result;
        }
        // Deployment-scoped ops capability (issue #409): any active
        // `ops_admin` row in any block.
        Ok(self.rows().await.iter().any(|(_, row_user, role, state)| {
            row_user == &user_id && *state == MembershipStateKind::Active && *role == Role::OpsAdmin
        }))
    }
}

#[derive(Clone)]
pub struct FakeSceneRepo {
    pub scenes: Arc<Mutex<HashMap<Uuid, SceneView>>>,
}

impl Default for FakeSceneRepo {
    fn default() -> Self {
        Self {
            scenes: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl SceneRepository for FakeSceneRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<SceneView, DomainError> {
        self.scenes
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::NotFound {
                code: &SCENE_NOT_FOUND,
                resource: "scene",
                id: Uuid::nil(),
            })
    }
    async fn list_by_episode(
        &self,
        _episode_id: EpisodeId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<SceneView>, DomainError> {
        Ok(Vec::new())
    }
    async fn scenes_by_character(
        &self,
        _character_id: Uuid,
    ) -> Result<Vec<SceneView>, DomainError> {
        Ok(Vec::new())
    }
}

#[derive(Clone, Default)]
pub struct FakeCharacterRepo {
    pub characters: Arc<Mutex<HashMap<Uuid, CharacterView>>>,
    /// Issue #621: seeded per-character appearances.
    pub appearances: Arc<Mutex<HashMap<Uuid, Vec<CharacterAppearanceView>>>>,
}

impl CharacterRepository for FakeCharacterRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<CharacterView, DomainError> {
        self.characters
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::not_found("character"))
    }
    async fn list_by_season(
        &self,
        _season_id: SeasonId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<CharacterView>, DomainError> {
        Ok(Vec::new())
    }
    async fn list_by_season_and_category(
        &self,
        _season_id: SeasonId,
        _category: CharacterCategory,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<CharacterView>, DomainError> {
        Ok(Vec::new())
    }
    async fn character_appearances(
        &self,
        character_id: Uuid,
    ) -> Result<Vec<CharacterAppearanceView>, DomainError> {
        Ok(self
            .appearances
            .lock()
            .await
            .get(&character_id)
            .cloned()
            .unwrap_or_default())
    }
}

#[derive(Clone, Default)]
pub struct FakePieceRepo {
    pub pieces: Arc<Mutex<HashMap<Uuid, PieceView>>>,
    /// Piece → repertoire seasons (`projection_piece_season`, issue #453;
    /// read by issue #532). Unseeded pieces have an empty repertoire, which
    /// is the pre-repertoire / no-scope case.
    pub repertoire: Arc<Mutex<HashMap<Uuid, Vec<SeasonId>>>>,
    /// When `Some`, `repertoire_seasons` returns this error (issue #535
    /// review): the strict photo-gate resolver must propagate it as a 500,
    /// never as a 422 `piece.container-unresolved`.
    pub repertoire_error: Arc<Mutex<Option<DomainError>>>,
}

impl PieceRepository for FakePieceRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<PieceView, DomainError> {
        self.pieces
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::NotFound {
                code: &breakdown_core::error_registry::PIECE_NOT_FOUND,
                resource: "piece",
                id,
            })
    }
    async fn list_by_season(
        &self,
        _season_id: SeasonId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<PieceView>, DomainError> {
        Ok(Vec::new())
    }
    async fn piece_with_details_photos(&self, _id: Uuid) -> Result<PieceView, DomainError> {
        Err(DomainError::not_found("piece"))
    }
    async fn repertoire_seasons(&self, piece_id: Uuid) -> Result<Vec<SeasonId>, DomainError> {
        if let Some(err) = self.repertoire_error.lock().await.clone() {
            return Err(err);
        }
        Ok(self
            .repertoire
            .lock()
            .await
            .get(&piece_id)
            .cloned()
            .unwrap_or_default())
    }
}

/// Outfit read port fake: seedable outfits plus the per-character listing the
/// handler tests exercise.
#[derive(Clone, Default)]
pub struct FakeOutfitRepo {
    pub outfits: Arc<Mutex<HashMap<Uuid, OutfitView>>>,
}

impl OutfitRepository for FakeOutfitRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<OutfitView, DomainError> {
        self.outfits
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::NotFound {
                code: &breakdown_core::error_registry::OUTFIT_NOT_FOUND,
                resource: "outfit",
                id,
            })
    }

    async fn list_by_character(&self, character_id: Uuid) -> Result<Vec<OutfitView>, DomainError> {
        let outfits = self.outfits.lock().await;
        let mut views: Vec<OutfitView> = outfits
            .values()
            .filter(|outfit| outfit.character_id == character_id)
            .cloned()
            .collect();
        views.sort_by_key(|outfit| outfit.id);
        Ok(views)
    }
}

#[derive(Clone, Default)]
pub struct FakeCostumeCategoryRepo {
    /// Seedable `projection_costume_category` rows (issue #543): the
    /// set-category handler pre-checks existence, `archived`, and the
    /// category's season against the piece's scopes.
    pub categories: Arc<Mutex<HashMap<Uuid, CostumeCategoryView>>>,
}

impl CostumeCategoryRepository for FakeCostumeCategoryRepo {
    async fn list_by_season(
        &self,
        _season_id: SeasonId,
    ) -> Result<Vec<CostumeCategoryView>, DomainError> {
        Ok(Vec::new())
    }
    async fn count_for_season(&self, _season_id: SeasonId) -> Result<i64, DomainError> {
        Ok(0)
    }
    async fn find_by_id(&self, id: Uuid) -> Result<CostumeCategoryView, DomainError> {
        self.categories
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::NotFound {
                code: &breakdown_core::error_registry::COSTUME_CATEGORY_NOT_FOUND,
                resource: "piece-category",
                id,
            })
    }
}

#[derive(Clone)]
pub struct FakeSeasonRepo {
    /// When `false`, `find_by_id` returns a not-found error (the
    /// `season.not-found` problem). Lets handler tests cover the 404 path
    /// without a real projection. Defaults to `true` (season exists).
    pub season_exists: bool,
    pub seasons: Arc<Mutex<HashMap<Uuid, SeasonView>>>,
}

impl Default for FakeSeasonRepo {
    fn default() -> Self {
        Self {
            season_exists: true,
            seasons: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// Materialize and sort seasons like the production repository (`ORDER BY
/// number`, `id` as deterministic tiebreak): `HashMap::values()` has no
/// stable order, so paginating the raw iterator would return different
/// seasons for the same scope, offset, and limit.
fn sort_paginate_seasons(
    rows: impl Iterator<Item = SeasonView>,
    limit: i64,
    offset: i64,
) -> Vec<SeasonView> {
    let mut views: Vec<SeasonView> = rows.collect();
    views.sort_by(|a, b| a.number.cmp(&b.number).then(a.id.cmp(&b.id)));
    views
        .into_iter()
        .skip(offset.max(0) as usize)
        .take(limit.max(0) as usize)
        .collect()
}

impl SeasonRepository for FakeSeasonRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<SeasonView, DomainError> {
        // A seeded season (the `seasons` map, #534: includes archived states)
        // wins over the stub so handler tests can control `archived`.
        if let Ok(seasons) = self.seasons.try_lock()
            && let Some(view) = seasons.get(&id)
        {
            return Ok(view.clone());
        }
        if self.season_exists {
            // Return a stub SeasonView so handlers can resolve project_id
            // for EventMetadata without a real projection.
            Ok(SeasonView {
                id,
                project_id: ProjectId::from_uuid(Uuid::now_v7()),
                number: 1,
                title: None,
                archived: false,
                version: AggregateVersion::INITIAL,
                updated_at: jiff::Timestamp::now(),
            })
        } else {
            Err(DomainError::NotFound {
                code: &breakdown_core::error_registry::SEASON_NOT_FOUND,
                resource: "season",
                id,
            })
        }
    }
    async fn list_all(
        &self,
        include_archived: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SeasonView>, DomainError> {
        let all = self.seasons.lock().await;
        Ok(sort_paginate_seasons(
            all.values()
                .filter(|s| include_archived || !s.archived)
                .cloned(),
            limit,
            offset,
        ))
    }
    async fn list_by_project(
        &self,
        project_id: ProjectId,
        include_archived: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SeasonView>, DomainError> {
        let all = self.seasons.lock().await;
        Ok(sort_paginate_seasons(
            all.values()
                .filter(|s| s.project_id == project_id && (include_archived || !s.archived))
                .cloned(),
            limit,
            offset,
        ))
    }
    async fn find_by_project_and_number(
        &self,
        project_id: ProjectId,
        number: i32,
    ) -> Result<Option<SeasonView>, DomainError> {
        // Backs the #404 numbering pre-check: scan the fake store like the
        // production repository would; None = free.
        Ok(self
            .seasons
            .lock()
            .await
            .values()
            .find(|s| s.project_id == project_id && s.number == number)
            .cloned())
    }
}

#[derive(Clone, Default)]
pub struct FakeBlockRepo {
    pub blocks: Arc<Mutex<HashMap<Uuid, BlockView>>>,
}

impl BlockRepository for FakeBlockRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<BlockView, DomainError> {
        if let Some(block) = self.blocks.lock().await.get(&id).cloned() {
            return Ok(block);
        }
        // Fallback: return a stub BlockView so membership handlers can resolve
        // project_id for EventMetadata without a real projection.
        Ok(BlockView {
            id,
            season_id: SeasonId::from_uuid(Uuid::now_v7()),
            project_id: ProjectId::from_uuid(Uuid::now_v7()),
            number: 1,
            start_date: None,
            end_date: None,
            version: AggregateVersion::INITIAL,
            updated_at: jiff::Timestamp::now(),
        })
    }
    async fn list_by_season(
        &self,
        _season_id: SeasonId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<BlockView>, DomainError> {
        Ok(Vec::new())
    }
    async fn find_by_project_and_number(
        &self,
        project_id: ProjectId,
        number: i32,
    ) -> Result<Option<BlockView>, DomainError> {
        // Backs the #404 numbering pre-check: scan the fake store like the
        // production repository would; None = free.
        Ok(self
            .blocks
            .lock()
            .await
            .values()
            .find(|b| b.project_id == project_id && b.number == number)
            .cloned())
    }
}

#[derive(Clone, Default)]
pub struct FakeEpisodeRepo {
    pub episodes: Arc<Mutex<HashMap<Uuid, EpisodeView>>>,
    /// Block the stub episode reports as its parent. `None` (default) mints a
    /// fresh id per call; set it to pin the episode into a known block so a
    /// test can drive the cross-block IDOR gate in `apply_ai_import` either
    /// way (issue #176).
    pub block_id_override: Arc<Mutex<Option<BlockId>>>,
}

impl EpisodeRepository for FakeEpisodeRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<EpisodeView, DomainError> {
        if let Some(ep) = self.episodes.lock().await.get(&id).cloned() {
            return Ok(ep);
        }
        // Fallback: return a stub EpisodeView so handlers can resolve project_id
        // for EventMetadata without a real projection.
        let block_id = self
            .block_id_override
            .lock()
            .await
            .unwrap_or_else(|| BlockId::from_uuid(Uuid::now_v7()));
        Ok(EpisodeView {
            id,
            block_id,
            project_id: ProjectId::from_uuid(Uuid::now_v7()),
            number: 1,
            name: None,
            version: AggregateVersion::INITIAL,
            updated_at: jiff::Timestamp::now(),
        })
    }
    async fn list_by_block(
        &self,
        block_id: BlockId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<EpisodeView>, DomainError> {
        let all = self.episodes.lock().await;
        // Materialize and sort like the production repository (`ORDER BY
        // number`, `id` as deterministic tiebreak): `HashMap::values()` has
        // no stable order, so paginating the raw iterator would return
        // different episodes for the same scope, offset, and limit.
        let mut views: Vec<EpisodeView> = all
            .values()
            .filter(|e| e.block_id == block_id)
            .cloned()
            .collect();
        views.sort_by(|a, b| a.number.cmp(&b.number).then(a.id.cmp(&b.id)));
        Ok(views
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .collect())
    }
    async fn list_by_project(
        &self,
        project_id: ProjectId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<EpisodeView>, DomainError> {
        let all = self.episodes.lock().await;
        // Materialize and sort like the production repository (`ORDER BY
        // number`, `id` as deterministic tiebreak): `HashMap::values()` has
        // no stable order, so paginating the raw iterator would return
        // different episodes for the same scope, offset, and limit.
        let mut views: Vec<EpisodeView> = all
            .values()
            .filter(|e| e.project_id == project_id)
            .cloned()
            .collect();
        views.sort_by(|a, b| a.number.cmp(&b.number).then(a.id.cmp(&b.id)));
        Ok(views
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .collect())
    }
    async fn find_by_project_and_number(
        &self,
        project_id: ProjectId,
        number: i32,
    ) -> Result<Option<EpisodeView>, DomainError> {
        // Backs the #404 numbering pre-check: scan the fake store like the
        // production repository would; None = free.
        Ok(self
            .episodes
            .lock()
            .await
            .values()
            .find(|e| e.project_id == project_id && e.number == number)
            .cloned())
    }
}

#[derive(Clone, Default)]
pub struct FakeAuditRepo {
    pub entries: Arc<Mutex<Vec<AuditEntry>>>,
}

#[async_trait]
impl AuditRepository for FakeAuditRepo {
    async fn list_by_block(
        &self,
        block_id: BlockId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AuditEntry>, DomainError> {
        let all = self.entries.lock().await;
        Ok(all
            .iter()
            .filter(|e| e.block_id == Some(block_id))
            .skip(offset as usize)
            .take(limit as usize)
            .cloned()
            .collect())
    }
    async fn list_by_actor(
        &self,
        _actor: UserId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<AuditEntry>, DomainError> {
        Ok(Vec::new())
    }
    async fn list_by_time_range(
        &self,
        _from: Timestamp,
        _to: Timestamp,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<AuditEntry>, DomainError> {
        Ok(Vec::new())
    }
    async fn list_by_entity(
        &self,
        _entity_type: &str,
        _entity_id: &str,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<AuditEntry>, DomainError> {
        Ok(Vec::new())
    }
    async fn list_by_project(
        &self,
        project_id: ProjectId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AuditEntry>, DomainError> {
        // Filter on the tenant dimension (mirrors the Postgres adapter) so a
        // handler that drops the `project_id` filter is observable in tests.
        let all = self.entries.lock().await;
        Ok(all
            .iter()
            .filter(|e| e.project_id == Some(project_id.0))
            .skip(offset as usize)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

#[derive(Clone, Default)]
pub struct FakeShootingDayCommands {
    pub last_reschedule: Arc<Mutex<Option<RescheduleShootingDay>>>,
    pub last_rename: Arc<Mutex<Option<RenameShootingDay>>>,
    pub last_reorder: Arc<Mutex<Option<ReorderShootingDay>>>,
}

impl ShootingDayCommands for FakeShootingDayCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateShootingDay,
    ) -> Result<(ShootingDayId, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL))
    }
    async fn rename(
        &self,
        _actor: UserId,
        cmd: RenameShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        *self.last_rename.lock().await = Some(cmd);
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn reschedule(
        &self,
        _actor: UserId,
        cmd: RescheduleShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        *self.last_reschedule.lock().await = Some(cmd);
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn reorder(
        &self,
        _actor: UserId,
        cmd: ReorderShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        *self.last_reorder.lock().await = Some(cmd);
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn archive(
        &self,
        _actor: UserId,
        _cmd: ArchiveShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }

    async fn wrap(
        &self,
        _actor: UserId,
        _cmd: WrapShootingDay,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
}

#[derive(Clone, Default)]
pub struct FakeShootingDayRepo {
    pub days: Arc<Mutex<HashMap<ShootingDayId, ShootingDayView>>>,
}

impl ShootingDayRepository for FakeShootingDayRepo {
    async fn find_by_id(&self, id: ShootingDayId) -> Result<ShootingDayView, DomainError> {
        self.days
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::not_found("shooting-day"))
    }
    async fn list_by_episode(
        &self,
        _episode_id: EpisodeId,
    ) -> Result<Vec<ShootingDayView>, DomainError> {
        Ok(Vec::new())
    }
    async fn scenes_by_shooting_day(
        &self,
        _shooting_day_id: ShootingDayId,
    ) -> Result<Vec<SceneView>, DomainError> {
        Ok(Vec::new())
    }
}

/// Seeded photo objects of [FakePhotoStorage], keyed by
/// `(photo_id, variant)` → `(bytes, content_type)`.
pub type FakePhotoObjects = Arc<Mutex<HashMap<(Uuid, PhotoVariant), (Vec<u8>, String)>>>;

/// Photo storage for tests — serves only the objects a test seeded.
#[derive(Clone, Default)]
pub struct FakePhotoStorage {
    /// Seeded object bytes, keyed by `(photo_id, variant)`. Empty by default,
    /// so `fetch` keeps the production-shaped not-found behaviour unless a
    /// test seeds the object (issue #532: the piece-photo bytes handler
    /// needs a 2xx path to prove the scope gate passed).
    pub objects: FakePhotoObjects,
}

/// Placeholder photo commands for tests — records dispatched commands and
/// echoes a fixed initial version (issue #514 regression: the upload handler
/// must build its 201 response from this command output, never from a
/// synchronous projection read-back).
#[derive(Clone, Default)]
pub struct FakePhotoCommands {
    /// Recorded `UploadPhoto` dispatches, in order.
    pub uploads: Arc<Mutex<Vec<UploadPhoto>>>,
}

/// Placeholder photo repo for tests — panics if called.
#[derive(Clone, Default)]
pub struct FakePhotoRepo;

#[async_trait]
impl PhotoStorage for FakePhotoStorage {
    async fn store(
        &self,
        id: PhotoId,
        variant: PhotoVariant,
        bytes: Vec<u8>,
        content_type: String,
    ) -> Result<(), DomainError> {
        self.objects
            .lock()
            .await
            .insert((id.0, variant), (bytes, content_type));
        Ok(())
    }
    async fn fetch(&self, id: PhotoId, variant: PhotoVariant) -> Result<PhotoBytes, DomainError> {
        let stored = self.objects.lock().await.get(&(id.0, variant)).cloned();
        match stored {
            Some((bytes, content_type)) => {
                let size_bytes = bytes.len() as u64;
                Ok(PhotoBytes {
                    bytes,
                    content_type,
                    size_bytes,
                    etag: None,
                })
            }
            None => Err(DomainError::not_found("photo")),
        }
    }
    async fn delete_all(&self, id: PhotoId) -> Result<(), DomainError> {
        self.objects
            .lock()
            .await
            .retain(|(photo_id, _), _| *photo_id != id.0);
        Ok(())
    }
    async fn list(&self) -> Result<Vec<PhotoId>, DomainError> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl PhotoCommands for FakePhotoCommands {
    async fn upload(
        &self,
        _actor: UserId,
        cmd: UploadPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        self.uploads.lock().await.push(cmd);
        Ok(AggregateVersion::INITIAL)
    }
    async fn normalize_original(
        &self,
        _actor: UserId,
        _cmd: NormalizeOriginal,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL)
    }
    async fn generate_variant(
        &self,
        _actor: UserId,
        _cmd: GenerateVariant,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL)
    }
    async fn mark_variant_failed(
        &self,
        _actor: UserId,
        _cmd: MarkVariantFailed,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL)
    }
    async fn delete(
        &self,
        _actor: UserId,
        _cmd: DeletePhoto,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL)
    }
}

#[async_trait]
impl PhotoRepository for FakePhotoRepo {
    async fn find_by_id(&self, _id: PhotoId) -> Result<PhotoView, DomainError> {
        Err(DomainError::not_found("photo"))
    }
    async fn list_known_ids(&self) -> Result<Vec<PhotoId>, DomainError> {
        Ok(Vec::new())
    }
    async fn count_links(&self, _photo_id: PhotoId) -> Result<u64, DomainError> {
        Ok(0)
    }
}

// ─── Fake SceneShootCommands ───────────────────────────────────────

#[derive(Clone, Default)]
pub struct FakeSceneShootCommands;

impl SceneShootCommands for FakeSceneShootCommands {
    // Planning methods succeed (instead of `unreachable!`) so the
    // wrap-semantics tests (issue #376) can drive the plan/replan handlers
    // against a wrapped day — planning (Soll) stays supported post-wrap.
    async fn plan(
        &self,
        _actor: UserId,
        cmd: PlanSceneShoot,
    ) -> Result<(SceneShootId, AggregateVersion), DomainError> {
        Ok((cmd.id, AggregateVersion::INITIAL.next()))
    }
    async fn replan(
        &self,
        _actor: UserId,
        _cmd: ReplanSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        Ok(AggregateVersion::INITIAL.next())
    }
    async fn start(
        &self,
        _actor: UserId,
        _cmd: StartSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn set_actual_order(
        &self,
        _actor: UserId,
        _cmd: SetActualOrder,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn finish(
        &self,
        _actor: UserId,
        _cmd: FinishSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn skip(
        &self,
        _actor: UserId,
        _cmd: SkipSceneShoot,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn add_note(
        &self,
        _actor: UserId,
        _cmd: AddSceneShootNote,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn update_note(
        &self,
        _actor: UserId,
        _cmd: UpdateSceneShootNote,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn remove_note(
        &self,
        _actor: UserId,
        _cmd: RemoveSceneShootNote,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn link_continuity_photo(
        &self,
        _actor: UserId,
        _cmd: LinkContinuityPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn unlink_continuity_photo(
        &self,
        _actor: UserId,
        _cmd: UnlinkContinuityPhoto,
    ) -> Result<AggregateVersion, DomainError> {
        unreachable!("not used in authz tests")
    }
}

// ─── Fake SceneShootRepository ─────────────────────────────────────

#[derive(Clone)]
pub struct FakeSceneShootRepo {
    pub shoots: Arc<Mutex<HashMap<SceneShootId, SceneShootView>>>,
}

impl Default for FakeSceneShootRepo {
    fn default() -> Self {
        Self {
            shoots: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl SceneShootRepository for FakeSceneShootRepo {
    // `find_by_id` returns not-found (instead of `unreachable!`) so handlers
    // that legitimately look up a scene shoot after an upstream gate (e.g. the
    // wrap-finality gate, issue #376) fail with a clean 404 rather than
    // panicking in tests that do not seed the projection.
    async fn find_by_id(&self, id: SceneShootId) -> Result<SceneShootView, DomainError> {
        self.shoots
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DomainError::not_found("scene-shoot"))
    }
    async fn list_by_shooting_day(
        &self,
        _shooting_day_id: ShootingDayId,
    ) -> Result<Vec<SceneShootView>, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn find_by_scene_and_day(
        &self,
        scene_id: Uuid,
        shooting_day_id: ShootingDayId,
    ) -> Result<SceneShootView, DomainError> {
        // Backs the #404 pair-uniqueness pre-check: scan the fake store for a
        // matching (scene_id, shooting_day_id) pair; not-found = free.
        self.shoots
            .lock()
            .await
            .values()
            .find(|s| s.scene_id == scene_id && s.shooting_day_id == shooting_day_id)
            .cloned()
            .ok_or(DomainError::not_found("scene-shoot"))
    }
    async fn list_by_scene(&self, _scene_id: Uuid) -> Result<Vec<SceneShootView>, DomainError> {
        unreachable!("not used in authz tests")
    }
}

// ─── Fake SceneShootReportRepository ───────────────────────────────

#[derive(Clone, Default)]
pub struct FakeSceneShootReportRepo {
    /// Rows returned by `dispo_report` (empty by default).
    pub dispo_rows: Arc<Mutex<Vec<DispoRow>>>,
    /// Rows returned by `shoot_day_report` (empty by default).
    pub shoot_day_rows: Arc<Mutex<Vec<ShootDayRow>>>,
}

impl SceneShootReportRepository for FakeSceneShootReportRepo {
    async fn dispo_report(
        &self,
        _shooting_day_id: ShootingDayId,
    ) -> Result<Vec<DispoRow>, DomainError> {
        Ok(self.dispo_rows.lock().await.clone())
    }
    async fn shoot_day_report(
        &self,
        _shooting_day_id: ShootingDayId,
    ) -> Result<Vec<ShootDayRow>, DomainError> {
        Ok(self.shoot_day_rows.lock().await.clone())
    }
    async fn soll_ist_report(
        &self,
        _shooting_day_id: ShootingDayId,
    ) -> Result<SollIstReport, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn season_soll_ist_report(
        &self,
        _season_id: SeasonId,
    ) -> Result<AggregateSollIstReport, DomainError> {
        unreachable!("not used in authz tests")
    }
    async fn episode_soll_ist_report(
        &self,
        _episode_id: EpisodeId,
    ) -> Result<AggregateSollIstReport, DomainError> {
        unreachable!("not used in authz tests")
    }
}

/// A fake renderer that returns empty PDF bytes for handler tests.
#[derive(Debug)]
pub struct FakeReportRenderer;

#[async_trait::async_trait]
impl breakdown_core::reporting::ReportRenderer for FakeReportRenderer {
    async fn render(
        &self,
        _req: breakdown_core::reporting::ReportRenderRequest,
    ) -> std::result::Result<
        breakdown_core::reporting::ReportBytes,
        breakdown_core::reporting::ReportRenderError,
    > {
        Ok(breakdown_core::reporting::ReportBytes {
            kind: _req.kind,
            locale: _req.context.locale,
            pdf_bytes: Vec::new(),
            page_count: 0,
            content_type: "application/pdf",
            filename: format!("{}.pdf", _req.kind),
        })
    }
}

/// A fake renderer that records the last render request's kind and data
/// payload so handler tests can assert the exact shape handed to the
/// renderer (the `data.rows` envelope contract of the Typst templates).
// Issue #631 harness grouping: not every [[test]] harness renders PDFs, so
// the capture seam is legitimately unused in some of them.
#[derive(Clone, Debug, Default)]
pub struct CapturingReportRenderer {
    pub last: Arc<Mutex<Option<(breakdown_core::reporting::ReportKind, serde_json::Value)>>>,
}

#[async_trait::async_trait]
impl breakdown_core::reporting::ReportRenderer for CapturingReportRenderer {
    async fn render(
        &self,
        req: breakdown_core::reporting::ReportRenderRequest,
    ) -> std::result::Result<
        breakdown_core::reporting::ReportBytes,
        breakdown_core::reporting::ReportRenderError,
    > {
        // req.data is already a serde_json::Value — clone it directly. A
        // serialization round-trip cannot fail here, and the old
        // `to_value(...).unwrap_or(Value::Null)` would have hidden a real
        // failure as a missing `rows` key in the captured payload.
        let data = req.data.clone();
        *self.last.lock().await = Some((req.kind, data));
        Ok(breakdown_core::reporting::ReportBytes {
            kind: req.kind,
            locale: req.context.locale,
            pdf_bytes: Vec::new(),
            page_count: 0,
            content_type: "application/pdf",
            filename: format!("{}.pdf", req.kind),
        })
    }
}

/// In-memory archival queue for handler tests (dedup by key).
#[derive(Clone, Default)]
pub struct FakeReportArchivalQueue {
    pub jobs: Arc<tokio::sync::Mutex<HashMap<String, EnqueueArchivalResult>>>,
}

#[async_trait::async_trait]
impl ReportArchivalQueue for FakeReportArchivalQueue {
    async fn enqueue(
        &self,
        req: EnqueueArchivalRequest,
    ) -> Result<EnqueueArchivalResult, ReportArchivalError> {
        let key = req.dedup_key();
        let mut guard = self.jobs.lock().await;
        if let Some(existing) = guard.get(&key) {
            return Ok(EnqueueArchivalResult {
                job_id: existing.job_id,
                already_enqueued: true,
                status: existing.status,
            });
        }
        let result = EnqueueArchivalResult {
            job_id: ReportJobId::new(),
            already_enqueued: false,
            status: ReportJobStatus::Pending,
        };
        guard.insert(key, result.clone());
        Ok(result)
    }

    async fn get(
        &self,
        job_id: ReportJobId,
    ) -> Result<Option<EnqueueArchivalResult>, ReportArchivalError> {
        let guard = self.jobs.lock().await;
        Ok(guard.values().find(|r| r.job_id == job_id).cloned())
    }
}

type SettingsCreateResult = Arc<Mutex<Option<Result<(Uuid, AggregateVersion), DomainError>>>>;
type SettingsRotateResult = Arc<Mutex<Option<Result<AggregateVersion, DomainError>>>>;
type SettingsRevokeResult = Arc<Mutex<Option<Result<AggregateVersion, DomainError>>>>;

#[derive(Clone, Debug)]
pub struct FakeSettingsCommands {
    pub create_result: SettingsCreateResult,
    pub rotate_result: SettingsRotateResult,
    pub last_rotate: Arc<Mutex<Option<RotateCredentialBinding>>>,
    pub revoke_result: SettingsRevokeResult,
    /// Every dispatched revoke — lets a test assert that an ownership denial
    /// (issue #555) never reached the command port.
    pub revokes: Arc<Mutex<Vec<RevokeCredential>>>,
}

impl Default for FakeSettingsCommands {
    fn default() -> Self {
        Self {
            create_result: Arc::new(Mutex::new(None)),
            rotate_result: Arc::new(Mutex::new(None)),
            last_rotate: Arc::new(Mutex::new(None)),
            revoke_result: Arc::new(Mutex::new(None)),
            revokes: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl SettingsCommands for FakeSettingsCommands {
    async fn create(
        &self,
        _actor: UserId,
        cmd: CreateCredentialBinding,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        self.create_result.lock().await.take().unwrap_or_else(|| {
            Err(DomainError::service_unavailable(format!(
                "fake settings command for {}",
                cmd.id
            )))
        })
    }

    async fn rotate(
        &self,
        _actor: UserId,
        cmd: RotateCredentialBinding,
    ) -> Result<AggregateVersion, DomainError> {
        *self.last_rotate.lock().await = Some(cmd);
        self.rotate_result
            .lock()
            .await
            .take()
            .unwrap_or_else(|| Err(DomainError::service_unavailable("fake settings rotation")))
    }

    async fn revoke(
        &self,
        _actor: UserId,
        cmd: RevokeCredential,
    ) -> Result<AggregateVersion, DomainError> {
        self.revokes.lock().await.push(cmd);
        self.revoke_result
            .lock()
            .await
            .take()
            .unwrap_or_else(|| Err(DomainError::service_unavailable("fake settings command")))
    }
}

#[derive(Clone, Debug)]
pub struct FakeSettingsRepo {
    pub view: Arc<Mutex<Option<SettingsView>>>,
    /// Credential references keyed by their opaque `vault_key_id` — backs the
    /// API-edge provider-binding pre-check of issue #528. Unseeded keys read
    /// as unknown, exactly like a real projection miss.
    pub by_vault_key: Arc<Mutex<HashMap<String, SettingsView>>>,
}

impl Default for FakeSettingsRepo {
    fn default() -> Self {
        Self {
            view: Arc::new(Mutex::new(None)),
            by_vault_key: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

// Each test binary that includes this shared module compiles it separately, so
// a helper only some binaries call (here: the AI-config provider-binding
// pre-check) is dead code in the rest — same reason the struct above is
// annotated.
impl FakeSettingsRepo {
    /// Register an active credential reference for `vault_key_id`, owned by
    /// `owner` (issue #552: the AI-config ownership pre-check resolves the
    /// binding's owner; pass another user's id to exercise the foreign-key
    /// denial).
    pub async fn bind_vault_key(&self, vault_key_id: &str, provider: &str, owner: &str) {
        self.by_vault_key.lock().await.insert(
            vault_key_id.to_owned(),
            SettingsView {
                id: Uuid::now_v7(),
                provider: provider.to_owned(),
                vault_key_id: vault_key_id.to_owned(),
                vault_version: 1,
                binding_state: CredentialBindingState::Active,
                version: AggregateVersion::INITIAL,
                owner: Some(UserId::from_sub(owner)),
            },
        );
    }

    /// Seed the `find_by_id` read model with one binding row (issue #555:
    /// the settings handlers owner-scope `GET`/`PATCH`/`DELETE /settings/{id}`).
    /// `owner` mirrors the projected `projection_settings.owner` — pass another
    /// user's id for the foreign-binding denial, `None` for a legacy row that
    /// predates the owner column (must fail closed).
    pub async fn seed_view(&self, view: SettingsView) {
        *self.view.lock().await = Some(view);
    }

    /// Convenience wrapper around [`Self::seed_view`] for an active GDrive
    /// binding owned by `owner` (`None` = legacy unknown owner).
    pub async fn seed_gdrive_view(&self, id: Uuid, owner: Option<&str>) {
        self.seed_view(SettingsView {
            id,
            provider: "gdrive".to_owned(),
            vault_key_id: "settings/vault/key".to_owned(),
            vault_version: 1,
            binding_state: CredentialBindingState::Active,
            version: AggregateVersion(1),
            owner: owner.map(UserId::from_sub),
        })
        .await;
    }
}

#[async_trait]
impl SettingsRepository for FakeSettingsRepo {
    async fn find_by_id(&self, _id: Uuid) -> Result<SettingsView, DomainError> {
        self.view
            .lock()
            .await
            .clone()
            .ok_or_else(|| DomainError::not_found("settings"))
    }

    async fn find_by_vault_key(
        &self,
        vault_key_id: &str,
    ) -> Result<Option<SettingsView>, DomainError> {
        Ok(self.by_vault_key.lock().await.get(vault_key_id).cloned())
    }
}

#[derive(Clone, Debug)]
pub struct FakeCredentialVault {
    /// `false` by default so Vault-unavailable handler tests remain explicit.
    pub available: Arc<Mutex<bool>>,
    pub binding: Arc<Mutex<Option<breakdown_core::settings::ports::VaultBinding>>>,
    pub secret: Arc<Mutex<Option<String>>>,
}

impl Default for FakeCredentialVault {
    fn default() -> Self {
        Self {
            available: Arc::new(Mutex::new(false)),
            binding: Arc::new(Mutex::new(None)),
            secret: Arc::new(Mutex::new(None)),
        }
    }
}

#[async_trait]
impl CredentialVault for FakeCredentialVault {
    async fn store(
        &self,
        _settings_id: Uuid,
        _provider: &str,
        _secret: SecretValue,
    ) -> Result<breakdown_core::settings::ports::VaultBinding, DomainError> {
        if !*self.available.lock().await {
            return Err(DomainError::service_unavailable("fake vault"));
        }
        self.binding
            .lock()
            .await
            .clone()
            .ok_or_else(|| DomainError::service_unavailable("fake vault binding not configured"))
    }

    async fn fetch(
        &self,
        _settings_id: Uuid,
        _vault_key_id: &str,
    ) -> Result<SecretValue, DomainError> {
        if !*self.available.lock().await {
            return Err(DomainError::service_unavailable("fake vault"));
        }
        self.secret
            .lock()
            .await
            .clone()
            .map(SecretValue::new)
            .ok_or_else(|| DomainError::service_unavailable("fake vault secret not configured"))
    }

    async fn destroy(&self, _settings_id: Uuid, _vault_key_id: &str) -> Result<(), DomainError> {
        if !*self.available.lock().await {
            return Err(DomainError::service_unavailable("fake vault"));
        }
        *self.binding.lock().await = None;
        *self.secret.lock().await = None;
        Ok(())
    }

    async fn check(&self) -> Result<(), DomainError> {
        if *self.available.lock().await {
            Ok(())
        } else {
            Err(DomainError::service_unavailable("fake vault"))
        }
    }
}

// --- AI import fakes (issue #176) ------------------------------------------
// The AI import dependencies are reachable through the `Ports` seam, so these
// in-memory doubles let handler tests exercise the AI routes without any
// PostgreSQL-backed adapter.

#[derive(Clone, Default)]
pub struct FakeAiConfigCommands {
    pub created: Arc<Mutex<Vec<CreateAiConfig>>>,
    pub updated: Arc<Mutex<Vec<UpdateAiConfig>>>,
    pub revoked: Arc<Mutex<Vec<RevokeAiConfig>>>,
    /// When set, `update`/`revoke` return `DomainError::VersionConflict`
    /// (the optimistic-lock mismatch the production adapter surfaces on a
    /// stale version) so the handler's scoped `ai-config.version-mismatch`
    /// translation is exercised (issue #481).
    pub version_conflict: Arc<Mutex<bool>>,
}

/// The aggregate's save-time `reasoning_effort` rule, mirrored for the fake
/// command port (review finding 7).
///
/// The port fake cannot run the event-sourced aggregate, and a handler test that
/// never sees a rejection cannot prove the registered 422 reaches the client. So
/// the fake applies the SAME rule with the SAME core capability table and the
/// SAME `AiConfigError -> DomainError` conversion the production adapter uses —
/// no duplicated allowlist, no hardcoded "reject" switch.
fn rejected_reasoning_effort(
    provider: LlmProvider,
    assistant_model: &str,
    choice: ReasoningEffortChoice,
) -> Option<DomainError> {
    let effort = choice.effort()?;
    if supports_reasoning_effort(provider, assistant_model, effort) {
        return None;
    }
    Some(AiConfigError::ReasoningEffortUnsupported.into())
}

/// The aggregate's extraction-band save rule (issue #1089, lever 5), mirrored for
/// the fake command port for the same reason as [`rejected_reasoning_effort`]: a
/// handler test that never sees a rejection cannot prove the registered 422
/// reaches the client. It reads the SAME core table and uses the SAME
/// `AiConfigError -> DomainError` conversion the production adapter uses, so the
/// fake can never disagree with the aggregate about which model is refused.
fn rejected_extraction_model(provider: LlmProvider, assistant_model: &str) -> Option<DomainError> {
    if extraction_model_acceptable(provider, assistant_model) {
        return None;
    }
    Some(AiConfigError::ExtractionModelOutOfBand.into())
}

#[async_trait]
impl AiConfigCommands for FakeAiConfigCommands {
    async fn create(
        &self,
        _actor: UserId,
        command: CreateAiConfig,
    ) -> Result<(Uuid, AggregateVersion), DomainError> {
        if let Some(error) = rejected_reasoning_effort(
            command.provider,
            &command.assistant_model,
            command.reasoning_effort,
        ) {
            return Err(error);
        }
        // A CREATE always introduces its pair, so the extraction-band rule runs
        // unconditionally here (the aggregate does the same, issue #1089).
        if let Some(error) = rejected_extraction_model(command.provider, &command.assistant_model) {
            return Err(error);
        }
        let id = command.id;
        self.created.lock().await.push(command);
        Ok((id, AggregateVersion::INITIAL))
    }

    async fn update(
        &self,
        _actor: UserId,
        command: UpdateAiConfig,
    ) -> Result<AggregateVersion, DomainError> {
        if *self.version_conflict.lock().await {
            return Err(DomainError::VersionConflict {
                expected: command.version,
                current: AggregateVersion(command.version.0 + 1),
            });
        }
        // Only an EXPLICIT level is checked: the fake cannot see the stored
        // state, so it cannot reproduce the aggregate's "unchanged triple skips
        // re-validation" rule (catalogue-rotation safety). An omitted field
        // therefore passes here, exactly as the aggregate lets an unrelated
        // prompt-only edit through.
        if let Some(choice) = command.reasoning_effort
            && let Some(error) =
                rejected_reasoning_effort(command.provider, &command.assistant_model, choice)
        {
            return Err(error);
        }
        // The fake cannot see the stored pair, so it applies the band rule to
        // every update — stricter than the aggregate's "only a CHANGED pair is
        // revalidated" rule, never laxer, so a handler test can still prove the
        // refusal reaches the wire.
        if let Some(error) = rejected_extraction_model(command.provider, &command.assistant_model) {
            return Err(error);
        }
        let version = AggregateVersion(command.version.0 + 1);
        self.updated.lock().await.push(command);
        Ok(version)
    }

    async fn revoke(
        &self,
        _actor: UserId,
        command: RevokeAiConfig,
    ) -> Result<AggregateVersion, DomainError> {
        if *self.version_conflict.lock().await {
            return Err(DomainError::VersionConflict {
                expected: command.version,
                current: AggregateVersion(command.version.0 + 1),
            });
        }
        let version = AggregateVersion(command.version.0 + 1);
        self.revoked.lock().await.push(command);
        Ok(version)
    }
}

#[derive(Clone, Default)]
pub struct FakeAiConfigRepo {
    pub views: Arc<Mutex<HashMap<Uuid, AiConfigView>>>,
}

#[async_trait]
impl AiConfigRepository for FakeAiConfigRepo {
    async fn find_by_id(&self, id: Uuid) -> Result<AiConfigView, DomainError> {
        self.views
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| DomainError::not_found("ai-config"))
    }

    async fn list_for_user(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AiConfigView>, DomainError> {
        let limit = limit.clamp(1, 100) as usize;
        let offset = offset.max(0) as usize;
        let guard = self.views.lock().await;
        let mut views: Vec<AiConfigView> = guard
            .values()
            .filter(|view| view.user_id == *user_id)
            .cloned()
            .collect();
        // `AiConfigView` carries no timestamp; id order (UUIDv7) is the
        // creation order, mirroring production's newest-first.
        views.sort_by_key(|view| view.id);
        views.reverse();
        Ok(views.into_iter().skip(offset).take(limit).collect())
    }
}

/// Lock a test-only `std::sync::Mutex` without `expect`/`unwrap`: the workspace
/// denies `clippy::expect_used` in test code too, and a poisoned lock here only
/// means another test panicked — the bookkeeping it guards is still readable.
fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One `restamp_user_breaker_pair` call the fake observed (issue #1190).
pub type FakeRestampCall = (
    UserId,
    breakdown_core::ai::LlmProvider,
    String,
    Option<Option<(breakdown_core::ai::LlmProvider, String)>>,
);

#[derive(Clone, Default)]
pub struct FakeAiImportQueue {
    pub jobs: Arc<Mutex<HashMap<Uuid, AiImportJob>>>,
    /// Dedup index (`dedup_key` → job id), mirroring the Postgres unique index.
    pub dedup: Arc<Mutex<HashMap<String, AiImportJobId>>>,
    pub telemetry: Arc<Mutex<Vec<(AiImportJobId, Telemetry)>>>,
    /// In-process job-event fan-out (issue #664): SSE handler tests subscribe
    /// through the port and publish updates via `publish`.
    pub hub: infra::ai::AiJobEventHub,
    /// Apply-run slot per job (issue #800): the owning run and the monotonic run
    /// counter the apply stream classifies by. Kept beside `jobs` because it is
    /// deliberately not part of the job DTO — the production columns
    /// (`apply_run_id`, `apply_run_seq`) travel on their own read.
    pub apply_runs: Arc<Mutex<HashMap<Uuid, FakeApplyRun>>>,
    /// The order of the slot/subscription reads this fake served (issue #800
    /// review): the apply stream must read the run baseline BEFORE it
    /// subscribes, or a run that claims and clears inside that window is
    /// absorbed into the baseline and its end frame is never emitted.
    pub call_log: Arc<std::sync::Mutex<Vec<&'static str>>>,
    /// A whole apply run to perform right after the NEXT `apply_run_state` read
    /// (issue #800 review): reproduces a run that claims and clears inside the
    /// subscribe-to-read window, deterministically.
    pub run_inside_window: Arc<std::sync::Mutex<Option<breakdown_core::ai::ApplyRunId>>>,
    /// The persisted apply request per job (issue #899) — the in-memory analogue
    /// of the `apply_request` JSONB column. `POST /apply` only writes this; the
    /// run is executed by [`run_dispatched_apply`], exactly like production.
    pub apply_requests: Arc<Mutex<HashMap<Uuid, breakdown_core::ai::ApplyRunRequest>>>,
    /// Make [`AiImportQueue::record_run_telemetry`] fail (review of #899).
    ///
    /// A storage error there must never turn a run whose rows are committed into
    /// a persisted `failed` outcome, and a test needs to be able to make it fail
    /// on demand.
    pub fail_run_telemetry: Arc<std::sync::Mutex<bool>>,
    /// Calls to `restamp_user_breaker_pair` this fake observed (issue #1190).
    pub restamp_calls: Arc<Mutex<Vec<FakeRestampCall>>>,
}

/// The apply-run slot of one fake job (issue #800).
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeApplyRun {
    pub owner: Option<breakdown_core::ai::ApplyRunId>,
    pub seq: i64,
    /// When the current owner was last heard from (issues #863, #911), the
    /// in-memory analogue of `apply_claim_at`: stamped by the claim and by the
    /// owner's lease renewal. A later run-scoped write (progress, telemetry,
    /// summary) deliberately does not touch it, which is the property the
    /// review asked for.
    pub claimed_at: Option<jiff::Timestamp>,
}

impl FakeAiImportQueue {
    /// Seed a job row directly, bypassing `enqueue` — lets a test place a job
    /// in any lifecycle state (e.g. `Succeeded` with a preview handle).
    pub async fn seed(&self, job: AiImportJob) {
        self.jobs.lock().await.insert(job.id.as_uuid(), job);
    }

    /// Owner-fenced terminal transition (issue #899): a displaced run must not
    /// overwrite the new owner's outcome, exactly like the conditional
    /// `UPDATE ... WHERE apply_run_id = $2` in production.
    async fn finish_fake_run(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        state: breakdown_core::ai::ApplyState,
        outcome: breakdown_core::ai::ApplyRunOutcome,
    ) -> Result<(), DomainError> {
        let mut runs = self.apply_runs.lock().await;
        if !runs
            .get(&id.as_uuid())
            .is_some_and(|slot| slot.owner == Some(run_id))
        {
            return Err(DomainError::conflict(
                "this apply run no longer owns the job's progress slot",
            ));
        }
        if let Some(slot) = runs.get_mut(&id.as_uuid()) {
            slot.owner = None;
        }
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(&id.as_uuid()) {
            job.apply_state = state;
            job.apply_result = Some(outcome);
            job.apply_progress = None;
            job.updated_at = Timestamp::now();
        }
        drop(jobs);
        drop(runs);
        self.hub.notify(id);
        Ok(())
    }

    /// Overwrite a stored job and publish a wake-up for it (issue #664) —
    /// the in-memory analogue of the queue's fenced-write notifications.
    pub async fn update_and_notify(&self, job: AiImportJob) {
        self.jobs.lock().await.insert(job.id.as_uuid(), job.clone());
        self.hub.notify(job.id);
    }
}

#[async_trait]
impl AiImportQueue for FakeAiImportQueue {
    async fn enqueue(
        &self,
        request: AiImportEnqueueRequest,
    ) -> Result<AiImportEnqueueResult, DomainError> {
        let mut dedup = self.dedup.lock().await;
        if let Some(existing) = dedup.get(&request.dedup_key) {
            return Ok(AiImportEnqueueResult::Existing(*existing));
        }
        dedup.insert(request.dedup_key.clone(), request.id);
        let now = Timestamp::now();
        self.jobs.lock().await.insert(
            request.id.as_uuid(),
            AiImportJob {
                // Issue #871: the fake mirrors the production queue, which
                // stores the request's resolved pair — a handler test can then
                // assert the response contract instead of seeing `None` for a job
                // that really has a breaker key.
                provider: request.provider,
                model: request.model.clone(),
                provider_hold: None,
                id: request.id,
                user_id: request.user_id,
                document_kind: request.document_kind,
                source_format: request.source_format,
                block_id: request.block_id,
                dedup_key: request.dedup_key,
                document_digest: request.document_digest,
                source_handle: request.source_handle,
                status: JobStatus::Pending,
                preview_handle: None,
                last_error: None,
                retries: 0,
                progress: None,
                next_attempt_at: None,
                attempts: Vec::new(),
                max_retries: 5,
                created_at: now,
                updated_at: now,
                telemetry: None,
                cost: None,
                source_file_name: request.source_file_name,
                target: request.target,
                // The summary is derived at the read edge (issue #864); this
                // fake serves the job row it was seeded with, so it stays empty.
                applied_episodes: Vec::new(),
                // No Decision Model outcome recorded by a test fixture (issue #767).
                decision_telemetry: None,
                apply_progress: None,
                applied: false,
                // Issue #899: a freshly stored job has never been applied.
                apply_state: breakdown_core::ai::ApplyState::Idle,
                apply_run_id: None,
                apply_result: None,
            },
        );
        Ok(AiImportEnqueueResult::Enqueued(request.id))
    }

    async fn claim_next(&self, _worker_id: &str) -> Result<Option<AiImportJob>, DomainError> {
        Ok(None)
    }

    async fn claim_next_kind(
        &self,
        _worker_id: &str,
        _kind: DocumentKind,
    ) -> Result<Option<AiImportJob>, DomainError> {
        Ok(None)
    }

    async fn get(&self, id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError> {
        Ok(self.jobs.lock().await.get(&id.as_uuid()).cloned())
    }

    async fn list_for_user(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AiImportJob>, DomainError> {
        let limit = limit.clamp(1, 100) as usize;
        let offset = offset.max(0) as usize;
        let guard = self.jobs.lock().await;
        let mut jobs: Vec<AiImportJob> = guard
            .values()
            .filter(|job| job.user_id == *user_id)
            .cloned()
            .collect();
        jobs.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.as_uuid().cmp(&a.id.as_uuid()))
        });
        Ok(jobs.into_iter().skip(offset).take(limit).collect())
    }

    /// Mirrors the Postgres adapter: only terminal rows are removed, and the
    /// dedup index entry is released with the row (issue #671).
    /// Set-once target attach (issue #829), mirroring the production adapter's
    /// one-statement contract: attach-only, refused once an apply landed, a
    /// repeat of the same block is an idempotent no-op.
    async fn set_target_once(
        &self,
        id: AiImportJobId,
        block_id: breakdown_core::shared::BlockId,
        block_number: i32,
    ) -> Result<breakdown_core::ai::TargetAttachOutcome, DomainError> {
        let mut jobs = self.jobs.lock().await;
        let Some(job) = jobs.get_mut(&id.as_uuid()) else {
            return Ok(breakdown_core::ai::TargetAttachOutcome::NotFound);
        };
        // Same block first: an idempotent repeat stays a success even after an
        // apply, mirroring the production adapter's ordering (review of #829).
        if job.block_id == Some(block_id) {
            return Ok(breakdown_core::ai::TargetAttachOutcome::Unchanged);
        }
        if job.applied {
            return Ok(breakdown_core::ai::TargetAttachOutcome::AlreadyApplied);
        }
        if job.target.is_none() {
            return Ok(breakdown_core::ai::TargetAttachOutcome::NoTargetSeason);
        }
        if let Some(existing) = job.block_id {
            Ok(breakdown_core::ai::TargetAttachOutcome::AlreadySet {
                existing_block_id: existing,
            })
        } else {
            job.block_id = Some(block_id);
            if let Some(target) = job.target.as_mut() {
                target.block_number = Some(block_number);
            }
            job.updated_at = Timestamp::now();
            Ok(breakdown_core::ai::TargetAttachOutcome::Attached)
        }
    }

    async fn delete_terminal(&self, id: AiImportJobId) -> Result<bool, DomainError> {
        let terminal = matches!(
            self.jobs.lock().await.get(&id.as_uuid()),
            Some(job) if job.status.is_terminal()
        );
        if !terminal {
            return Ok(false);
        }
        self.jobs.lock().await.remove(&id.as_uuid());
        self.dedup
            .lock()
            .await
            .retain(|_, existing| *existing != id);
        Ok(true)
    }

    async fn mark_running(&self, id: AiImportJobId, _worker_id: &str) -> Result<(), DomainError> {
        if let Some(job) = self.jobs.lock().await.get_mut(&id.as_uuid()) {
            job.status = JobStatus::Running;
            job.updated_at = Timestamp::now();
        }
        self.hub.notify(id);
        Ok(())
    }

    async fn mark_succeeded(
        &self,
        id: AiImportJobId,
        _worker_id: &str,
        preview_handle: &str,
    ) -> Result<(), DomainError> {
        if let Some(job) = self.jobs.lock().await.get_mut(&id.as_uuid()) {
            job.status = JobStatus::Succeeded;
            job.preview_handle = Some(preview_handle.to_owned());
            job.updated_at = Timestamp::now();
        }
        self.hub.notify(id);
        Ok(())
    }

    /// Mirrors the Postgres adapter's test-support `seed_succeeded` (issue
    /// #748): the row lands directly in the terminal `succeeded` state, so no
    /// claim exists and the fixture can never leak a runnable job.
    #[cfg(feature = "test-support")]
    async fn seed_succeeded(
        &self,
        request: AiImportEnqueueRequest,
        preview_handle: &str,
    ) -> Result<(), DomainError> {
        let now = Timestamp::now();
        self.dedup
            .lock()
            .await
            .insert(request.dedup_key.clone(), request.id);
        self.jobs.lock().await.insert(
            request.id.as_uuid(),
            AiImportJob {
                // Issue #871: pre-#871 row — no provider snapshot, no hold.
                provider: None,
                model: None,
                provider_hold: None,
                id: request.id,
                user_id: request.user_id,
                document_kind: request.document_kind,
                source_format: request.source_format,
                block_id: request.block_id,
                dedup_key: request.dedup_key,
                document_digest: request.document_digest,
                source_handle: request.source_handle,
                status: JobStatus::Succeeded,
                preview_handle: Some(preview_handle.to_owned()),
                last_error: None,
                retries: 0,
                progress: None,
                next_attempt_at: None,
                attempts: Vec::new(),
                max_retries: 5,
                created_at: now,
                updated_at: now,
                telemetry: None,
                cost: None,
                // Mirrors the real adapter, which persists the sanitized file name
                // and the target snapshot the caller resolved (issues #763/#771).
                // Hardcoding `None` here made the fake drift from production: a
                // fixture that names a target was readable as target-less.
                source_file_name: request.source_file_name,
                target: request.target,
                applied_episodes: Vec::new(),
                // No Decision Model outcome recorded by a test fixture (issue #767).
                decision_telemetry: None,
                apply_progress: None,
                applied: false,
                // Issue #899: a freshly stored job has never been applied.
                apply_state: breakdown_core::ai::ApplyState::Idle,
                apply_run_id: None,
                apply_result: None,
            },
        );
        self.hub.notify(request.id);
        Ok(())
    }

    async fn mark_failed(
        &self,
        id: AiImportJobId,
        _worker_id: &str,
        error_summary: &str,
        _error_code: Option<&str>,
        _retryable: bool,
        _retry_after: Option<std::time::Duration>,
    ) -> Result<(), DomainError> {
        if let Some(job) = self.jobs.lock().await.get_mut(&id.as_uuid()) {
            job.status = JobStatus::Failed;
            job.last_error = Some(error_summary.to_owned());
            job.updated_at = Timestamp::now();
        }
        self.hub.notify(id);
        Ok(())
    }

    /// Records progress and wakes the hub, mirroring the production queue.
    async fn mark_progress(
        &self,
        id: AiImportJobId,
        _worker_id: &str,
        progress: &AiImportProgress,
    ) -> Result<(), DomainError> {
        if let Some(job) = self.jobs.lock().await.get_mut(&id.as_uuid()) {
            job.progress = Some(progress.clone());
            job.updated_at = Timestamp::now();
        }
        self.hub.notify(id);
        Ok(())
    }

    /// Mirror the Postgres adapter's apply-progress write (issue #762): the
    /// payload is stored only while the job is `succeeded`, and every write
    /// wakes the stream.
    /// Mirror the Postgres adapter's single-flight claim (issue #800): the slot
    /// is won when it is free, a live owner keeps it, and only a `succeeded` job
    /// has a slot at all. The winning claim stamps the owner-scoped claim instant
    /// (issue #863) and bumps the row's `updated_at`, exactly like the
    /// production `UPDATE`.
    async fn claim_apply_run(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
    ) -> Result<bool, DomainError> {
        // Slot before row, the same order `mark_apply_progress` takes them, so
        // the two cannot lock each other out.
        let mut runs = self.apply_runs.lock().await;
        let slot = runs.entry(id.as_uuid()).or_default();
        if slot.owner.is_some() {
            return Ok(false);
        }
        let mut jobs = self.jobs.lock().await;
        let Some(job) = jobs.get_mut(&id.as_uuid()) else {
            return Ok(false);
        };
        if job.status != JobStatus::Succeeded {
            return Ok(false);
        }
        let now = Timestamp::now();
        slot.owner = Some(run_id);
        slot.seq += 1;
        slot.claimed_at = Some(now);
        job.updated_at = now;
        drop(jobs);
        drop(runs);
        self.hub.notify(id);
        Ok(true)
    }

    /// Mirror the adapter's apply-run read (issue #800).
    async fn apply_run_state(
        &self,
        id: AiImportJobId,
    ) -> Result<Option<breakdown_core::ai::ApplyRunState>, DomainError> {
        // A `std::sync::Mutex`: the log is also written from the non-async
        // `subscribe`, and it is never held across an await.
        locked(&self.call_log).push("apply_run_state");
        let (progress, job_state, job_result) = match self.jobs.lock().await.get(&id.as_uuid()) {
            Some(job) => (
                job.apply_progress.clone(),
                job.apply_state,
                job.apply_result.clone(),
            ),
            None => return Ok(None),
        };
        let slot = self
            .apply_runs
            .lock()
            .await
            .get(&id.as_uuid())
            .copied()
            .unwrap_or_default();
        let state = breakdown_core::ai::ApplyRunState {
            owner: slot.owner,
            result_run_id: None,
            seq: slot.seq,
            progress,
            // The slot's OWN claim instant, never the row's `updated_at` — a
            // late summary write must not be able to move it (issue #863).
            owner_claimed_at: slot.claimed_at,
            // The durable slot (issue #899), read off the fake job row exactly
            // as the Postgres adapter reads the two columns.
            state: job_state,
            result: job_result,
        };
        // Scripted window mutation (issue #800 review): one whole run lands
        // AFTER this read, i.e. before the stream's next read. A baseline taken
        // after the subscription would swallow it.
        let scripted = locked(&self.run_inside_window).take();
        if let Some(run_id) = scripted {
            assert!(
                self.claim_apply_run(id, run_id).await?,
                "the scripted run claims a free slot"
            );
            self.mark_apply_progress(id, run_id, None).await?;
        }
        Ok(Some(state))
    }

    /// Mirror the Postgres adapter's run-scoped apply-progress write
    /// (issues #762, #800): the payload lands only while the run owns the slot
    /// of a `succeeded` job, and every write wakes the stream.
    /// Mirror the adapter's dispatch write (issue #899): claim the slot, then
    /// persist the request and mark it `requested`. The two steps are separate
    /// in this fake only because the claim helper is shared with the #800
    /// tests; production does them in one statement.
    async fn request_apply_run(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        request: &breakdown_core::ai::ApplyRunRequest,
    ) -> Result<bool, DomainError> {
        locked(&self.call_log).push("request_apply_run");
        if !self.claim_apply_run(id, run_id).await? {
            return Ok(false);
        }
        self.apply_requests
            .lock()
            .await
            .insert(id.as_uuid(), request.clone());
        if let Some(job) = self.jobs.lock().await.get_mut(&id.as_uuid()) {
            job.apply_state = breakdown_core::ai::ApplyState::Requested;
            // The row names its new owner, exactly like the adapter's
            // `apply_run_id = $2`: a client compares it against the run id its
            // `202` returned (#899 review).
            job.apply_run_id = Some(run_id);
            // A new run never inherits the previous run's outcome (#899).
            job.apply_result = None;
            job.updated_at = Timestamp::now();
        }
        self.hub.notify(id);
        Ok(true)
    }

    /// Mirror the adapter's `requested` → `running` adoption (issue #899).
    ///
    /// The adoption predicate is part of what the fake must model, or a test
    /// cannot detect a duplicate adoption: **only a `requested` slot is
    /// adoptable** (the production statement's `WHERE apply_state =
    /// 'requested' OR stale-running`). Without the check a second
    /// `begin_apply_run` would return the same running run, and a call after
    /// completion would even turn `done` back into `running`.
    ///
    /// The state check, the run-id decision and the transition happen under one
    /// lock: reading the state and writing it in two steps would let two
    /// concurrent adopters both win, which is exactly what the single statement
    /// in `queue.rs` prevents.
    ///
    /// No crash-recovery takeover path: a test that wants one drives
    /// `claim_apply_run` + `mark_apply_progress(None)` itself.
    async fn begin_apply_run(
        &self,
        id: AiImportJobId,
        takeover_run_id: breakdown_core::ai::ApplyRunId,
    ) -> Result<Option<breakdown_core::ai::ClaimedApplyRun>, DomainError> {
        locked(&self.call_log).push("begin_apply_run");
        let request = self.apply_requests.lock().await.get(&id.as_uuid()).cloned();
        let Some(request) = request else {
            return Ok(None);
        };
        // Lock order: slot FIRST, then the job row — the order every other
        // method here takes them (`claim_apply_run`, `finish_fake_run`). Taking
        // them the other way round deadlocks against a concurrent claim, even
        // for different jobs (review of #899).
        let mut runs = self.apply_runs.lock().await;
        let mut jobs = self.jobs.lock().await;
        let Some(job) = jobs.get_mut(&id.as_uuid()) else {
            return Ok(None);
        };
        // The adoption predicate: anything but `requested` is not adoptable.
        // Read and written under both locks, so no concurrent adopter can win
        // the same run.
        if job.apply_state != breakdown_core::ai::ApplyState::Requested {
            return Ok(None);
        }
        let run_id = {
            let slot = runs.entry(id.as_uuid()).or_default();
            let run_id = slot.owner.unwrap_or(takeover_run_id);
            slot.owner = Some(run_id);
            run_id
        };
        job.apply_state = breakdown_core::ai::ApplyState::Running;
        job.apply_run_id = Some(run_id);
        job.updated_at = Timestamp::now();
        drop(jobs);
        drop(runs);
        self.hub.notify(id);
        Ok(Some(breakdown_core::ai::ClaimedApplyRun {
            job_id: id,
            run_id,
            request,
        }))
    }

    async fn complete_apply_run(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        summary: &breakdown_core::ai::ApplyImportSummary,
    ) -> Result<(), DomainError> {
        locked(&self.call_log).push("complete_apply_run");
        self.finish_fake_run(
            id,
            run_id,
            breakdown_core::ai::ApplyState::Done,
            breakdown_core::ai::ApplyRunOutcome::Succeeded(Box::new(summary.clone())),
        )
        .await
    }

    async fn fail_apply_run(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        code: &str,
    ) -> Result<(), DomainError> {
        locked(&self.call_log).push("fail_apply_run");
        self.finish_fake_run(
            id,
            run_id,
            breakdown_core::ai::ApplyState::Failed,
            breakdown_core::ai::ApplyRunOutcome::Failed {
                code: code.to_owned(),
            },
        )
        .await
    }

    async fn requested_apply_runs(&self, limit: i64) -> Result<Vec<AiImportJobId>, DomainError> {
        let jobs = self.jobs.lock().await;
        let mut ids: Vec<(jiff::Timestamp, AiImportJobId)> = jobs
            .values()
            .filter(|job| job.apply_state == breakdown_core::ai::ApplyState::Requested)
            .map(|job| (job.updated_at, job.id))
            .collect();
        ids.sort_by_key(|(updated_at, _)| *updated_at);
        Ok(ids
            .into_iter()
            .take(usize::try_from(limit.clamp(1, 100)).unwrap_or(1))
            .map(|(_, id)| id)
            .collect())
    }

    async fn mark_apply_progress(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        progress: Option<&breakdown_core::ai::ApplyProgress>,
    ) -> Result<(), DomainError> {
        let mut runs = self.apply_runs.lock().await;
        if !runs
            .get(&id.as_uuid())
            .is_some_and(|slot| slot.owner == Some(run_id))
        {
            // Run-scoped fence: a run that does not own the slot is a no-op,
            // exactly like the conditional `UPDATE` in production.
            return Ok(());
        }
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(&id.as_uuid())
            && job.status == JobStatus::Succeeded
        {
            job.apply_progress = progress.cloned();
            job.updated_at = Timestamp::now();
            if progress.is_none()
                && let Some(slot) = runs.get_mut(&id.as_uuid())
            {
                // The run ended: it releases the OWNERSHIP but keeps the run
                // counter — that counter is what proves the run to the stream
                // after its payload is gone (issue #800 #2).
                slot.owner = None;
            }
        }
        drop(jobs);
        drop(runs);
        self.hub.notify(id);
        Ok(())
    }

    /// Push wake-ups through the same in-process hub the SSE handler reads.
    fn subscribe(
        &self,
        id: AiImportJobId,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiImportJobId> + Send>> {
        // Recorded for the ordering assertion (issue #800 review): this cannot
        // await inside the non-async port method, hence the sync lock.
        locked(&self.call_log).push("subscribe");
        self.hub.subscribe(id)
    }

    async fn record_worker_telemetry(
        &self,
        id: AiImportJobId,
        _worker_id: &str,
        telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        // Same sink as the unfenced write: this fake has no claim to fence on.
        self.telemetry.lock().await.push((id, telemetry));
        Ok(())
    }

    async fn record_telemetry(
        &self,
        id: AiImportJobId,
        telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        self.telemetry.lock().await.push((id, telemetry));
        Ok(())
    }

    /// The run-fenced twin (issue #899 review): the write only lands while
    /// `run_id` still owns the slot, exactly like the adapter's
    /// `WHERE id = $1 AND apply_run_id = $2`. Recording the call means a test
    /// can assert that a run's telemetry landed **under the fence** rather than
    /// through the unfenced API-path method.
    async fn record_run_telemetry(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
        telemetry: Telemetry,
    ) -> Result<bool, DomainError> {
        locked(&self.call_log).push("record_run_telemetry");
        if *locked(&self.fail_run_telemetry) {
            return Err(DomainError::ServiceUnavailable {
                code: &breakdown_core::error_registry::DOMAIN_SERVICE_UNAVAILABLE,
                reason: "the telemetry write failed (test switch)".to_owned(),
                retry_after: None,
                usage: None,
            });
        }
        let owns = self
            .apply_runs
            .lock()
            .await
            .get(&id.as_uuid())
            .is_some_and(|slot| slot.owner == Some(run_id));
        if !owns {
            return Ok(false);
        }
        self.record_telemetry(id, telemetry).await?;
        Ok(true)
    }

    /// The run-fenced lease renewal (issue #911), fenced exactly like
    /// [`Self::record_run_telemetry`]: the write only lands while `run_id` still
    /// owns the slot (`WHERE id = $1 AND apply_run_id = $2`), so a displaced run
    /// answers `false` and the runner stops renewing.
    async fn renew_apply_run(
        &self,
        id: AiImportJobId,
        run_id: breakdown_core::ai::ApplyRunId,
    ) -> Result<bool, DomainError> {
        locked(&self.call_log).push("renew_apply_run");
        let mut runs = self.apply_runs.lock().await;
        let Some(slot) = runs.get_mut(&id.as_uuid()) else {
            return Ok(false);
        };
        if slot.owner != Some(run_id) {
            return Ok(false);
        }
        // Only the owner-scoped stamp moves (the adapter writes nothing else):
        // not the payload, not the run counter.
        slot.claimed_at = Some(Timestamp::now());
        Ok(true)
    }

    async fn restamp_user_breaker_pair(
        &self,
        user_id: &UserId,
        provider: breakdown_core::ai::LlmProvider,
        model: &str,
        vision: Option<Option<(breakdown_core::ai::LlmProvider, &str)>>,
    ) -> Result<u64, DomainError> {
        self.restamp_calls.lock().await.push((
            user_id.clone(),
            provider,
            model.to_owned(),
            vision.map(|slot| slot.map(|(provider, model)| (provider, model.to_owned()))),
        ));
        Ok(0)
    }
}

#[derive(Clone, Default)]
pub struct FakeAiImportMappingRepo {
    pub mappings: Arc<Mutex<Vec<AiImportMapping>>>,
    /// One-shot gate on the FIRST confirmed `scene` mapping (issue #864 review).
    ///
    /// The row above is stored for real, then `insert` never returns — which lets
    /// a handler test cancel a future that is provably IN FLIGHT (a completed
    /// apply would make its assertion vacuous). `None`, the default, leaves the
    /// fake unblocked; a test arms it with
    /// [`Self::arm_confirm_gate`].
    pub confirm_gate: Arc<Mutex<Option<tokio::sync::mpsc::Sender<()>>>>,
}

impl FakeAiImportMappingRepo {
    /// Arms the gate: the next confirmed `scene` mapping signals the returned
    /// receiver and then parks the apply there forever.
    // Test-support module shared across harnesses; only the apply-cancellation
    // test arms it.
    pub async fn arm_confirm_gate(&self) -> tokio::sync::mpsc::Receiver<()> {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        *self.confirm_gate.lock().await = Some(tx);
        rx
    }
}

/// In-memory fake of the `ai_model_pricing` read model (issue #675). Empty
/// by default — models resolve to `pricing: null`, which is exactly the
/// honest "unknown price" degradation the API contract requires. Tests seed
/// rows via [`FakeAiModelPricingRepo::seed`].
#[derive(Clone, Default)]
pub struct FakeAiModelPricingRepo {
    pub rows: std::sync::Arc<std::sync::Mutex<Vec<breakdown_core::ai::ModelPricingRow>>>,
}

impl FakeAiModelPricingRepo {
    /// Seed pricing rows the way the refresh worker would have upserted them.
    // Test-support module shared across harnesses; some don't seed pricing.
    #[expect(
        clippy::expect_used,
        reason = "test-only fake; a poisoned test mutex cannot be recovered meaningfully"
    )]
    pub fn seed(&self, rows: Vec<breakdown_core::ai::ModelPricingRow>) {
        self.rows.lock().expect("test mutex").extend(rows);
    }
}

#[async_trait::async_trait]
impl breakdown_core::ai::AiModelPricingRepository for FakeAiModelPricingRepo {
    async fn find_for_model(
        &self,
        provider: breakdown_core::ai::LlmProvider,
        model: &str,
    ) -> Result<Option<breakdown_core::ai::ModelPricing>, breakdown_core::error::DomainError> {
        #[expect(
            clippy::expect_used,
            reason = "test-only fake: a poisoned test mutex cannot be recovered meaningfully"
        )]
        // test-only fake; a poisoned test mutex cannot be recovered meaningfully
        Ok(self
            .rows
            .lock()
            .expect("test mutex")
            .iter()
            .find(|row| row.provider == provider && row.model == model)
            .map(|row| row.pricing.clone()))
    }

    async fn list_for_provider(
        &self,
        provider: breakdown_core::ai::LlmProvider,
    ) -> Result<Vec<breakdown_core::ai::ModelPricingRow>, breakdown_core::error::DomainError> {
        #[expect(
            clippy::expect_used,
            reason = "test-only fake: a poisoned test mutex cannot be recovered meaningfully"
        )]
        // test-only fake; a poisoned test mutex cannot be recovered meaningfully
        Ok(self
            .rows
            .lock()
            .expect("test mutex")
            .iter()
            .filter(|row| row.provider == provider)
            .cloned()
            .collect())
    }

    async fn upsert_batch(
        &self,
        entries: Vec<breakdown_core::ai::ModelPricingRow>,
    ) -> Result<(), breakdown_core::error::DomainError> {
        #[expect(
            clippy::expect_used,
            reason = "test-only fake: a poisoned test mutex cannot be recovered meaningfully"
        )]
        // test-only fake; a poisoned test mutex cannot be recovered meaningfully
        self.rows.lock().expect("test mutex").extend(entries);
        Ok(())
    }
}

/// The full mapping row key. A draft scene and its first piece share a
/// `draft_ref`, so matching on the reference alone would hand one row's
/// aggregate id to a different row — the fake must address rows the way the
/// production primary key does.
fn same_mapping_key(existing: &AiImportMapping, wanted: &AiImportMapping) -> bool {
    existing.preview_id == wanted.preview_id
        && existing.draft_ref == wanted.draft_ref
        && existing.aggregate_kind == wanted.aggregate_kind
        && existing.ordinal == wanted.ordinal
}

#[async_trait]
impl AiImportMappingRepository for FakeAiImportMappingRepo {
    async fn find(
        &self,
        preview_id: AiImportJobId,
        draft_ref: &str,
        aggregate_kind: &str,
        ordinal: i32,
    ) -> Result<Option<AiImportMapping>, DomainError> {
        Ok(self
            .mappings
            .lock()
            .await
            .iter()
            .find(|m| {
                m.preview_id == preview_id
                    && m.draft_ref == draft_ref
                    && m.aggregate_kind == aggregate_kind
                    && m.ordinal == ordinal
            })
            .cloned())
    }

    async fn reserve(&self, mapping: AiImportMapping) -> Result<AiImportMapping, DomainError> {
        // Mirrors the production insert-if-absent: an existing row (reserved or
        // already confirmed) wins so retries converge on one aggregate id.
        let mut guard = self.mappings.lock().await;
        if let Some(existing) = guard.iter().find(|m| same_mapping_key(m, &mapping)) {
            Ok(existing.clone())
        } else {
            guard.push(mapping.clone());
            Ok(mapping)
        }
    }

    async fn insert(&self, mapping: AiImportMapping) -> Result<(), DomainError> {
        let is_scene = mapping.aggregate_kind == breakdown_core::ai::mapping_kind::SCENE;
        {
            let mut guard = self.mappings.lock().await;
            if let Some(existing) = guard.iter_mut().find(|m| same_mapping_key(m, &mapping)) {
                // Mirror the production upsert's monotonic version guard.
                if existing.aggregate_version.0 < mapping.aggregate_version.0 {
                    *existing = mapping;
                }
            } else {
                guard.push(mapping);
            }
        }
        if is_scene {
            // The confirmed row is stored; now park the caller so a test can
            // cancel it mid-run (see the field doc).
            let gate = self.confirm_gate.lock().await.take();
            if let Some(signal) = gate {
                let _ = signal.send(()).await;
                std::future::pending::<()>().await;
            }
        }
        Ok(())
    }

    async fn list_by_preview(
        &self,
        preview_id: AiImportJobId,
    ) -> Result<Vec<AiImportMapping>, DomainError> {
        Ok(self
            .mappings
            .lock()
            .await
            .iter()
            .filter(|m| m.preview_id == preview_id)
            .cloned()
            .collect())
    }
}

/// Fake projector-health adapter (issue #409): returns a configurable
/// snapshot; defaults to the empty (healthy) signal. `error` simulates a
/// read-model failure for the 500 branches.
#[derive(Clone, Default)]
pub struct FakeProjectorHealthRepo {
    pub snapshot: Arc<Mutex<Option<breakdown_core::ops::ProjectorHealthSnapshot>>>,
    pub error: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl breakdown_core::ops::ProjectorHealthRepository for FakeProjectorHealthRepo {
    async fn list_dead_letters(
        &self,
        _limit: i64,
    ) -> Result<Vec<breakdown_core::ops::DeadLetterEntry>, DomainError> {
        if let Some(err) = self.error.lock().await.clone() {
            return Err(DomainError::internal(err));
        }
        Ok(self
            .snapshot
            .lock()
            .await
            .as_ref()
            .map_or_default(|s| s.dead_letters.clone()))
    }

    async fn dead_letter_count(&self) -> Result<i64, DomainError> {
        if let Some(err) = self.error.lock().await.clone() {
            return Err(DomainError::internal(err));
        }
        Ok(self
            .snapshot
            .lock()
            .await
            .as_ref()
            .map_or(0, |s| s.dead_letter_count))
    }

    async fn checkpoint_progress(
        &self,
    ) -> Result<Vec<breakdown_core::ops::CheckpointProgress>, DomainError> {
        if let Some(err) = self.error.lock().await.clone() {
            return Err(DomainError::internal(err));
        }
        Ok(self
            .snapshot
            .lock()
            .await
            .as_ref()
            .map_or_default(|s| s.checkpoints.clone()))
    }
}

/// Issue #899: `POST /apply` is a **dispatch** now.
///
/// Await the handler future and unwrap its `202 ApplyRunAccepted`, failing the
/// test on any other outcome. Kept in the shared harness so the tests keep
/// reading as "apply this preview" while the wire contract is the new one.
#[expect(
    clippy::expect_used,
    reason = "test harness: a malformed answer must fail the test, not return a Result"
)]
pub async fn dispatch_apply(
    result: Result<axum::response::Response, api::problems::ApiError>,
) -> (axum::http::StatusCode, breakdown_core::ai::ApplyRunAccepted) {
    use axum::body::to_bytes;
    let response = result.expect("the apply handler should answer");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the apply answer body should be readable");
    let accepted: breakdown_core::ai::ApplyRunAccepted =
        serde_json::from_slice(&bytes).expect("the apply answer should be an ApplyRunAccepted");
    (status, accepted)
}

/// Issue #899: run the slot the handler just dispatched, through the SAME
/// runner production uses (`api::apply_runner::ApplyRunner`).
///
/// This keeps the pre-#899 coverage intact: the handler's job is now to
/// validate + persist + dispatch, and the run's job is to apply the rows — the
/// test drives both halves end to end.
#[expect(
    clippy::expect_used,
    reason = "test harness: the run helper must fail the test, not return a Result"
)]
#[expect(
    clippy::panic,
    reason = "…and a failed run has to surface its code as a test failure"
)]
pub async fn run_dispatched_apply(ports: &FakePorts) -> breakdown_core::ai::ApplyImportSummary {
    let queue = ports.ai_import_queue.clone();
    let job_id = {
        let jobs = queue.jobs.lock().await;
        jobs.values()
            .find(|job| job.apply_state == breakdown_core::ai::ApplyState::Requested)
            .map(|job| job.id)
            .expect("the apply handler should have dispatched a requested run")
    };
    let claimed = queue
        .begin_apply_run(job_id, breakdown_core::ai::ApplyRunId::new())
        .await
        .expect("the dispatched run should be claimable")
        .expect("the dispatched run should still be requested");
    let state = api::state::AppState::with_ai_import(ports.clone(), true, 4096, Vec::new());
    let outcome = api::apply_runner::ApplyRunner::new(state)
        .run_claimed(claimed)
        .await
        .expect("the dispatched run should report an outcome");
    match outcome {
        breakdown_core::ai::ApplyRunOutcome::Succeeded(summary) => *summary,
        breakdown_core::ai::ApplyRunOutcome::Failed { code } => {
            panic!("the dispatched apply run failed with code {code}")
        }
    }
}

#[derive(Clone)]
pub struct FakePorts {
    pub scene_commands: FakeSceneCommands,
    pub scene_repo: FakeSceneRepo,
    pub character_commands: FakeCharacterCommands,
    pub character_repo: FakeCharacterRepo,
    pub piece_commands: FakePieceCommands,
    pub piece_repo: FakePieceRepo,
    pub outfit_repo: FakeOutfitRepo,
    pub costume_category_commands: FakeCostumeCategoryCommands,
    pub costume_category_repo: FakeCostumeCategoryRepo,
    pub season_commands: FakeSeasonCommands,
    pub season_repo: FakeSeasonRepo,
    pub block_commands: FakeBlockCommands,
    pub block_repo: FakeBlockRepo,
    pub episode_commands: FakeEpisodeCommands,
    pub episode_repo: FakeEpisodeRepo,
    pub membership_commands: FakeMembershipCommands,
    pub membership_repo: FakeMembershipRepo,
    pub settings_commands: FakeSettingsCommands,
    pub settings_repo: FakeSettingsRepo,
    pub credential_vault: FakeCredentialVault,
    pub audit_repo: FakeAuditRepo,
    pub shooting_day_commands: FakeShootingDayCommands,
    pub shooting_day_repo: FakeShootingDayRepo,
    pub photo_storage: FakePhotoStorage,
    pub scene_shoot_commands: FakeSceneShootCommands,
    pub scene_shoot_repo: FakeSceneShootRepo,
    pub scene_shoot_report_repo: FakeSceneShootReportRepo,
    pub photo_commands: FakePhotoCommands,
    pub photo_repo: FakePhotoRepo,
    pub report_archival_queue: FakeReportArchivalQueue,
    pub report_renderer: Arc<dyn breakdown_core::reporting::ReportRenderer>,
    pub ai_config_commands: FakeAiConfigCommands,
    pub ai_config_repo: FakeAiConfigRepo,
    pub ai_import_queue: FakeAiImportQueue,
    pub ai_import_mapping: FakeAiImportMappingRepo,
    pub ai_model_pricing: FakeAiModelPricingRepo,
    /// One `MemoryAiPreviewStore` backs all three AI payload ports, matching
    /// production where a single adapter implements preview + document store
    /// + document source.
    pub ai_payload_store: MemoryAiPreviewStore,
    pub projector_health_repo: FakeProjectorHealthRepo,
    /// Breaker read model behind `GET /ai-import/providers/{provider}/health`
    /// (issue #942 W4).
    pub ai_provider_health: FakeProviderHealth,
    /// Account probe behind the same route (issue #942 W4).
    pub ai_provider_account_probe: FakeAccountProbe,
}

impl Default for FakePorts {
    fn default() -> Self {
        Self {
            scene_commands: FakeSceneCommands::default(),
            scene_repo: FakeSceneRepo::default(),
            character_commands: FakeCharacterCommands,
            character_repo: FakeCharacterRepo::default(),
            piece_commands: FakePieceCommands::default(),
            piece_repo: FakePieceRepo::default(),
            outfit_repo: FakeOutfitRepo::default(),
            costume_category_commands: FakeCostumeCategoryCommands,
            costume_category_repo: FakeCostumeCategoryRepo::default(),
            season_commands: FakeSeasonCommands,
            season_repo: FakeSeasonRepo::default(),
            block_commands: FakeBlockCommands,
            block_repo: FakeBlockRepo::default(),
            episode_commands: FakeEpisodeCommands::default(),
            episode_repo: FakeEpisodeRepo::default(),
            membership_commands: FakeMembershipCommands::default(),
            membership_repo: FakeMembershipRepo::default(),
            settings_commands: FakeSettingsCommands::default(),
            settings_repo: FakeSettingsRepo::default(),
            credential_vault: FakeCredentialVault::default(),
            audit_repo: FakeAuditRepo::default(),
            shooting_day_commands: FakeShootingDayCommands::default(),
            shooting_day_repo: FakeShootingDayRepo::default(),
            photo_storage: FakePhotoStorage::default(),
            scene_shoot_commands: FakeSceneShootCommands,
            scene_shoot_repo: FakeSceneShootRepo::default(),
            scene_shoot_report_repo: FakeSceneShootReportRepo::default(),
            photo_commands: FakePhotoCommands::default(),
            photo_repo: FakePhotoRepo,
            report_archival_queue: FakeReportArchivalQueue::default(),
            report_renderer: Arc::new(FakeReportRenderer),
            ai_config_commands: FakeAiConfigCommands::default(),
            ai_config_repo: FakeAiConfigRepo::default(),
            ai_import_queue: FakeAiImportQueue::default(),
            ai_import_mapping: FakeAiImportMappingRepo::default(),
            ai_model_pricing: FakeAiModelPricingRepo::default(),
            ai_payload_store: MemoryAiPreviewStore::default(),
            projector_health_repo: FakeProjectorHealthRepo::default(),
            ai_provider_health: FakeProviderHealth::default(),
            ai_provider_account_probe: FakeAccountProbe::default(),
        }
    }
}

/// Fake breaker read model (issue #942 W4).
///
/// The read path only ever *reads*: `state` for a pair and `open_breakers` for
/// the non-closed rows. Every transition method therefore answers an error — a
/// fake that silently accepted one would hide a handler that tried to move a
/// breaker from an HTTP request.
#[derive(Clone, Default)]
pub struct FakeProviderHealth {
    /// Seeded per-pair snapshots, keyed `(provider wire key, model)`.
    pub snapshots:
        Arc<Mutex<HashMap<(String, String), breakdown_core::ai::ProviderBreakerSnapshot>>>,
    /// The rows `open_breakers` answers, in selection order.
    pub open: Arc<Mutex<Vec<breakdown_core::ai::OpenBreaker>>>,
    /// Make the read fail (the 503 branch).
    pub error: Arc<Mutex<Option<String>>>,
}

// Each test binary that includes this shared module compiles it separately, so
// a helper only some binaries call (here: the #942 W4 health-read seeds) is dead
// code in the rest — same reason `FakeSettingsRepo` is annotated.
impl FakeProviderHealth {
    /// Seed one pair's breaker row.
    pub async fn seed(
        &self,
        provider: breakdown_core::ai::LlmProvider,
        model: &str,
        snapshot: breakdown_core::ai::ProviderBreakerSnapshot,
    ) {
        self.snapshots
            .lock()
            .await
            .insert((provider.as_str().to_owned(), model.to_owned()), snapshot);
    }
}

#[async_trait]
impl breakdown_core::ai::ProviderHealth for FakeProviderHealth {
    async fn state(
        &self,
        provider: breakdown_core::ai::LlmProvider,
        model: &str,
    ) -> Result<breakdown_core::ai::ProviderBreakerSnapshot, DomainError> {
        if let Some(err) = self.error.lock().await.clone() {
            return Err(DomainError::internal(err));
        }
        Ok(self
            .snapshots
            .lock()
            .await
            .get(&(provider.as_str().to_owned(), model.to_owned()))
            .copied()
            .unwrap_or_else(breakdown_core::ai::ProviderBreakerSnapshot::closed))
    }

    async fn record_failure(
        &self,
        _provider: breakdown_core::ai::LlmProvider,
        _model: &str,
        _threshold: u32,
        _retry_after: Option<std::time::Duration>,
    ) -> Result<breakdown_core::ai::BreakerDecision, DomainError> {
        Err(DomainError::internal(
            "fake provider health: the health read must never transition a breaker",
        ))
    }

    async fn record_success(
        &self,
        _provider: breakdown_core::ai::LlmProvider,
        _model: &str,
    ) -> Result<breakdown_core::ai::BreakerDecision, DomainError> {
        Err(DomainError::internal(
            "fake provider health: the health read must never transition a breaker",
        ))
    }

    async fn try_begin_probe(
        &self,
        _provider: breakdown_core::ai::LlmProvider,
        _model: &str,
        _owner: &str,
    ) -> Result<Option<breakdown_core::ai::ProbeLease>, DomainError> {
        Err(DomainError::internal(
            "fake provider health: the health read must never take a probe lease",
        ))
    }

    async fn finish_probe(
        &self,
        _lease: &breakdown_core::ai::ProbeLease,
        _outcome: breakdown_core::ai::ProbeOutcome,
    ) -> Result<breakdown_core::ai::BreakerDecision, DomainError> {
        Err(DomainError::internal(
            "fake provider health: the health read must never write a probe result",
        ))
    }

    async fn open_breakers(
        &self,
        _limit: i64,
    ) -> Result<Vec<breakdown_core::ai::OpenBreaker>, DomainError> {
        if let Some(err) = self.error.lock().await.clone() {
            return Err(DomainError::internal(err));
        }
        Ok(self.open.lock().await.clone())
    }
}

/// One account probe the route performed (issue #942 W4).
///
/// Recorded instead of merely answered: the security property this route must
/// hold is *which* credential it read, and only the request can show that.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedAccountProbe {
    pub user_id: String,
    pub provider: breakdown_core::ai::LlmProvider,
    pub vault_key_id: String,
    pub key: Option<String>,
}

/// Fake account probe (issue #942 W4): records every request, answers a seeded
/// snapshot (default: `unknown`).
///
/// [`Self::by_vault_key`] answers per CREDENTIAL: since #1013 a provider can be
/// paid by several of the caller's accounts (assistant, decision, vision), and a
/// test that seeds one account-level snapshot cannot tell which one a read
/// measured (issue #1013 review).
#[derive(Clone, Default)]
pub struct FakeAccountProbe {
    pub snapshot: Arc<Mutex<breakdown_core::ai::AccountProbeSnapshot>>,
    /// Per-`vault_key_id` answers, consulted before [`Self::snapshot`].
    pub by_vault_key:
        Arc<Mutex<std::collections::HashMap<String, breakdown_core::ai::AccountProbeSnapshot>>>,
    pub requests: Arc<Mutex<Vec<RecordedAccountProbe>>>,
}

impl FakeAccountProbe {
    /// The requests this fake served, in call order.
    pub async fn recorded(&self) -> Vec<RecordedAccountProbe> {
        self.requests.lock().await.clone()
    }

    /// Answer `vault_key_id` with its own snapshot.
    pub async fn answer_key(
        &self,
        vault_key_id: &str,
        snapshot: breakdown_core::ai::AccountProbeSnapshot,
    ) {
        self.by_vault_key
            .lock()
            .await
            .insert(vault_key_id.to_owned(), snapshot);
    }
}

#[async_trait]
impl breakdown_core::ai::ProviderAccountProbe for FakeAccountProbe {
    async fn probe_account(
        &self,
        request: breakdown_core::ai::AccountProbeRequest<'_>,
    ) -> breakdown_core::ai::AccountProbeSnapshot {
        self.requests.lock().await.push(RecordedAccountProbe {
            user_id: request.user_id.as_str().to_owned(),
            provider: request.provider,
            vault_key_id: request.vault_key_id.to_owned(),
            key: request.key.map(str::to_owned),
        });
        if let Some(snapshot) = self
            .by_vault_key
            .lock()
            .await
            .get(request.vault_key_id)
            .copied()
        {
            return snapshot;
        }
        *self.snapshot.lock().await
    }
}

impl Ports for FakePorts {
    type SceneCommands = FakeSceneCommands;
    type SceneRepo = FakeSceneRepo;
    type CharacterCommands = FakeCharacterCommands;
    type CharacterRepo = FakeCharacterRepo;
    type WardrobeCommands = FakePieceCommands;
    type PieceRepo = FakePieceRepo;
    type OutfitRepo = FakeOutfitRepo;
    type CostumeCategoryCommands = FakeCostumeCategoryCommands;
    type CostumeCategoryRepo = FakeCostumeCategoryRepo;
    type SeasonCommands = FakeSeasonCommands;
    type SeasonRepo = FakeSeasonRepo;
    type BlockCommands = FakeBlockCommands;
    type BlockRepo = FakeBlockRepo;
    type EpisodeCommands = FakeEpisodeCommands;
    type EpisodeRepo = FakeEpisodeRepo;
    type MembershipCommands = FakeMembershipCommands;
    type MembershipRepo = FakeMembershipRepo;
    type SettingsCommands = FakeSettingsCommands;
    type SettingsRepo = FakeSettingsRepo;
    type CredentialVault = FakeCredentialVault;
    type AuditRepo = FakeAuditRepo;
    type ShootingDayCommands = FakeShootingDayCommands;
    type ShootingDayRepo = FakeShootingDayRepo;
    type PhotoStorage = FakePhotoStorage;
    type PhotoCommands = FakePhotoCommands;
    type PhotoRepo = FakePhotoRepo;
    type SceneShootCommands = FakeSceneShootCommands;
    type SceneShootRepo = FakeSceneShootRepo;
    type SceneShootReportRepo = FakeSceneShootReportRepo;
    type ReportArchivalQueue = FakeReportArchivalQueue;
    type ReportRenderer = Arc<dyn breakdown_core::reporting::ReportRenderer>;
    type AiConfigCommands = FakeAiConfigCommands;
    type AiConfigRepo = FakeAiConfigRepo;
    type AiImportQueue = FakeAiImportQueue;
    type AiImportMappingRepo = FakeAiImportMappingRepo;
    type AiModelPricingRepo = FakeAiModelPricingRepo;
    type AiPreviewStore = MemoryAiPreviewStore;
    type AiDocumentStore = MemoryAiPreviewStore;
    type AiDocumentSource = MemoryAiPreviewStore;
    type ProjectorHealthRepo = FakeProjectorHealthRepo;
    type AiProviderHealth = FakeProviderHealth;
    type AiProviderAccountProbe = FakeAccountProbe;

    fn scene_commands(&self) -> &Self::SceneCommands {
        &self.scene_commands
    }
    fn scene_repo(&self) -> &Self::SceneRepo {
        &self.scene_repo
    }
    fn character_commands(&self) -> &Self::CharacterCommands {
        &self.character_commands
    }
    fn character_repo(&self) -> &Self::CharacterRepo {
        &self.character_repo
    }
    fn wardrobe_commands(&self) -> &Self::WardrobeCommands {
        &self.piece_commands
    }
    fn piece_repo(&self) -> &Self::PieceRepo {
        &self.piece_repo
    }
    fn outfit_repo(&self) -> &Self::OutfitRepo {
        &self.outfit_repo
    }
    fn costume_category_commands(&self) -> &Self::CostumeCategoryCommands {
        &self.costume_category_commands
    }
    fn costume_category_repo(&self) -> &Self::CostumeCategoryRepo {
        &self.costume_category_repo
    }
    fn season_commands(&self) -> &Self::SeasonCommands {
        &self.season_commands
    }
    fn season_repo(&self) -> &Self::SeasonRepo {
        &self.season_repo
    }
    fn block_commands(&self) -> &Self::BlockCommands {
        &self.block_commands
    }
    fn block_repo(&self) -> &Self::BlockRepo {
        &self.block_repo
    }
    fn episode_commands(&self) -> &Self::EpisodeCommands {
        &self.episode_commands
    }
    fn episode_repo(&self) -> &Self::EpisodeRepo {
        &self.episode_repo
    }
    fn membership_commands(&self) -> &Self::MembershipCommands {
        &self.membership_commands
    }
    fn membership_repo(&self) -> &Self::MembershipRepo {
        &self.membership_repo
    }
    fn settings_commands(&self) -> &Self::SettingsCommands {
        &self.settings_commands
    }
    fn settings_repo(&self) -> &Self::SettingsRepo {
        &self.settings_repo
    }
    fn credential_vault(&self) -> &Self::CredentialVault {
        &self.credential_vault
    }
    fn audit_repo(&self) -> &Self::AuditRepo {
        &self.audit_repo
    }
    fn shooting_day_commands(&self) -> &Self::ShootingDayCommands {
        &self.shooting_day_commands
    }
    fn shooting_day_repo(&self) -> &Self::ShootingDayRepo {
        &self.shooting_day_repo
    }
    fn photo_storage(&self) -> &Self::PhotoStorage {
        &self.photo_storage
    }
    fn photo_commands(&self) -> &Self::PhotoCommands {
        &self.photo_commands
    }
    fn photo_repo(&self) -> &Self::PhotoRepo {
        &self.photo_repo
    }
    fn scene_shoot_commands(&self) -> &Self::SceneShootCommands {
        &self.scene_shoot_commands
    }
    fn scene_shoot_repo(&self) -> &Self::SceneShootRepo {
        &self.scene_shoot_repo
    }
    fn scene_shoot_report_repo(&self) -> &Self::SceneShootReportRepo {
        &self.scene_shoot_report_repo
    }
    fn report_archival_queue(&self) -> &Self::ReportArchivalQueue {
        &self.report_archival_queue
    }
    fn report_renderer(&self) -> &Self::ReportRenderer {
        &self.report_renderer
    }
    fn report_renderer_ref(&self) -> &dyn breakdown_core::reporting::ReportRenderer {
        &*self.report_renderer
    }
    fn ai_config_commands(&self) -> &Self::AiConfigCommands {
        &self.ai_config_commands
    }
    fn ai_config_repo(&self) -> &Self::AiConfigRepo {
        &self.ai_config_repo
    }
    fn ai_import_queue(&self) -> &Self::AiImportQueue {
        &self.ai_import_queue
    }
    fn ai_import_mapping(&self) -> &Self::AiImportMappingRepo {
        &self.ai_import_mapping
    }
    fn ai_model_pricing_repo(&self) -> &Self::AiModelPricingRepo {
        &self.ai_model_pricing
    }
    fn ai_preview_store(&self) -> &Self::AiPreviewStore {
        &self.ai_payload_store
    }
    fn ai_document_store(&self) -> &Self::AiDocumentStore {
        &self.ai_payload_store
    }
    fn ai_document_source(&self) -> &Self::AiDocumentSource {
        &self.ai_payload_store
    }
    fn projector_health_repo(&self) -> &Self::ProjectorHealthRepo {
        &self.projector_health_repo
    }
    fn ai_provider_health(&self) -> &Self::AiProviderHealth {
        &self.ai_provider_health
    }
    fn ai_provider_account_probe(&self) -> &Self::AiProviderAccountProbe {
        &self.ai_provider_account_probe
    }
}
