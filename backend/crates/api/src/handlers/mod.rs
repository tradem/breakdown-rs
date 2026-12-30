// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Axum-Handler (Request → Command / Query)

// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: hy4-preview (opencode-go)

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use breakdown_core::ai::{
    AiConfigCommands, AiConfigError, AiConfigRepository, AiConfigView, AiImportEnqueueRequest,
    AiImportEnqueueResult, AiImportJobId, AiImportPreviewResponse, AiImportQueue,
    AiImportTargetRequest, AiModelPricingRepository as _, AiPreviewPayload, ApplyGateError,
    ApplyMapping, CostDisplayPreference, CreateAiConfig, DocumentKind, EpisodeGroupPlan,
    EpisodeTarget, LlmProvider, MergedPreview, ModelInfo, OutfitContinuitySelection,
    ReasoningEffortChoice, RevokeAiConfig, ScriptContext, ShootingDayPlan, ShootingSchedule,
    SourceFormat, Telemetry, TelemetryApplyState, Uncertainty, UncertaintyAcknowledgement,
    UpdateAiConfig, ensure_script_applyable, episode_group_refs, shooting_day_group_refs,
};
use breakdown_core::audit::{AuditEntry, AuditRepository};
use breakdown_core::block::commands::{CreateBlock, UpdateBlockTimeSpan};
use breakdown_core::block::ports::{BlockCommands, BlockRepository};
use breakdown_core::block::views::BlockView;
use breakdown_core::character::category::CharacterCategory;
use breakdown_core::character::commands::{
    CreateCharacter, UpdateCharacterCategory, UpdateContactInfo, UpdateMeasurements,
};
use breakdown_core::character::events::{CharacterMeasurements, ContactInfo};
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
use breakdown_core::error_registry::{
    AI_CONFIG_EXTRACTION_MODEL_OUT_OF_BAND, AI_IMPORT_APPLY_CONTRADICTORY_OUTCOME,
    AI_IMPORT_APPLY_DUPLICATE_CREATE_NUMBER, AI_IMPORT_APPLY_DUPLICATE_EPISODE_GROUP,
    AI_IMPORT_APPLY_DUPLICATE_MAPPING, AI_IMPORT_APPLY_DUPLICATE_SHOOTING_DAY_GROUP,
    AI_IMPORT_APPLY_EPISODE_GROUP_COUNT_EXCEEDED, AI_IMPORT_APPLY_MAPPING_COUNT_EXCEEDED,
    AI_IMPORT_APPLY_OUTFIT_DECISION_COUNT_EXCEEDED,
    AI_IMPORT_APPLY_SHOOTING_DAY_GROUP_COUNT_EXCEEDED, AI_IMPORT_APPLY_UNKNOWN_ACKNOWLEDGEMENT,
    AI_IMPORT_APPLY_UNKNOWN_EPISODE_GROUP, AI_IMPORT_APPLY_UNKNOWN_SHOOTING_DAY_GROUP,
    BLOCK_NUMBER_ALREADY_EXISTS, COSTUME_CATEGORY_ARCHIVED, MEMBERSHIP_NOT_FOUND,
    PIECE_CONTAINER_UNRESOLVED, SCENE_SHOOT_PAIR_ALREADY_EXISTS, SEASON_ARCHIVED, SEASON_NOT_FOUND,
    SEASON_NUMBER_ALREADY_EXISTS, SHOOTING_DAY_EPISODE_MISMATCH,
};
use breakdown_core::membership::policy::{Action, PolicyDecision, SeasonAuthContext};
use breakdown_core::membership::views::MembershipView;
use breakdown_core::membership::{
    AcceptInvitation, BootstrapOwner, GrantRole, InviteMember, LeaveBlock, MembershipCommands,
    MembershipRepository, RemoveMember, Role,
};
use breakdown_core::ops::ProjectorHealthSnapshot;
use breakdown_core::outfit::commands::{
    AddPieceToOutfit, CreateOutfit, CreateOutfitVariant, LinkOutfitPhoto, RemovePieceFromOutfit,
    RenameOutfit, UnlinkOutfitPhoto, UpdateOutfitNotes,
};
use breakdown_core::outfit::ports::{OutfitCommands, OutfitRepository};
use breakdown_core::outfit::views::OutfitView;
use breakdown_core::piece::commands::{
    AddPieceDetail, AddPieceToSeason, CreatePiece, LinkPiecePhoto, RemovePieceDetail,
    RemovePieceFromSeason, RenamePiece, SetPieceCategory, UnlinkPiecePhoto, UpdatePieceDetail,
    UpdatePieceNotes,
};
use breakdown_core::piece::events::PieceDetail;
use breakdown_core::piece::ports::{PieceCommands, PieceRepository};
use breakdown_core::piece::views::PieceView;
use futures::StreamExt;
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use crate::problems::{ApiError, Bytes, Json, Path, ProblemDetails, Query};
// Trait method scope for the ops handler (`dead_letter_count` etc.).
use breakdown_core::ops::ProjectorHealthRepository as _;
use breakdown_core::photo::binding::PhotoBinding;
use breakdown_core::photo::commands::UploadPhoto as UploadPhotoCmd;
use breakdown_core::photo::ports::{PhotoCommands, PhotoStorage};
use breakdown_core::photo::views::{PhotoVariantView, PhotoView};
use breakdown_core::reporting::{
    ArchivalTrigger, EnqueueArchivalRequest, EnqueueArchivalResult, RenderPresentationContext,
    ReportArchivalQueue, ReportKind, ReportLocale, ReportRenderRequest, SnapshotIdentity,
    TEMPLATE_VERSION,
};
use breakdown_core::scene::commands::{
    AddOutfitBeat, AssignCharacter, CreateScene, RemoveCharacter, RemoveOutfitBeat,
    ScheduleSceneOnShootingDay, UnscheduleSceneFromShootingDay, UpdateOutfitBeat,
    UpdateSceneDetails,
};
use breakdown_core::scene::events::{SceneDetails, SceneSource};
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
    CredentialVault, GDriveCredentialBundle, SecretValue, SettingsCommands, SettingsRepository,
};
use breakdown_core::settings::views::{CredentialBindingState, SettingsView};
use breakdown_core::shared::{
    AggregateVersion, BlockId, CostumeCategoryId, EpisodeId, LexicalSortKey, PhotoId, PhotoVariant,
    ProjectId, SceneShootId, SeasonId, ShootingDayId, UserId, VariantStatus,
};
use breakdown_core::shooting_day::commands::{
    ArchiveShootingDay, CreateShootingDay, RenameShootingDay, ReorderShootingDay,
    RescheduleShootingDay,
};
use breakdown_core::shooting_day::events::ShootingDaySource;
use breakdown_core::shooting_day::ports::{ShootingDayCommands, ShootingDayRepository};
use breakdown_core::shooting_day::views::ShootingDayView;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

// The `AiDocumentStore` / `AiPreviewStore` traits are imported for method
// resolution on the generic `P::AiDocumentStore` / `P::AiPreviewStore`
// associated types (issue #176).
use breakdown_core::ai::{AiDocumentStore, AiPreviewStore};
use infra::ai::AppliedEpisodeIdentity;

use crate::auth::{ActiveBlock, CurrentUser};

use crate::state::{AppState, Ports, ProductionPorts};

/// Response for aggregate creation endpoints.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct IdVersionResponse {
    pub id: Uuid,
    pub version: AggregateVersion,
}

/// Query parameters for paginated list endpoints.
///
/// `episode_id` scopes Scene lists; `season_id` scopes Character/Block/Episode/Piece lists;
/// `project_id` scopes Episode lists (seasons take the dedicated
/// `SeasonListParams` below, issue #377 review).
#[derive(Debug, Clone, Deserialize, IntoParams)]
pub struct ListParams {
    #[param(default = 50)]
    pub limit: Option<i64>,
    #[param(default = 0)]
    pub offset: Option<i64>,
    pub episode_id: Option<EpisodeId>,
    pub season_id: Option<SeasonId>,
    pub project_id: Option<ProjectId>,
}

/// Query parameters for the seasons list (issue #377 review).
///
/// Dedicated type (like `EpisodeListParams`, issue #335) so the contract
/// advertises only the filter the handler honors: the sibling scopes
/// (`episode_id`, `season_id`) are silently ignored by `list_seasons` and
/// must not appear in its parameters.
#[derive(Debug, Clone, Deserialize, IntoParams)]
pub struct SeasonListParams {
    #[param(default = 50, minimum = 0)]
    pub limit: Option<i64>,
    #[param(default = 0, minimum = 0)]
    pub offset: Option<i64>,
    pub project_id: Option<ProjectId>,
    /// Issue #533: archived seasons are hidden by default; the explicit
    /// opt-in returns them (read-only, still locked for writes).
    #[param(default = false)]
    pub include_archived: Option<bool>,
}

// ---------------------------------------------------------------------------
// Request DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateSceneRequest {
    pub episode_id: EpisodeId,
    pub details: SceneDetails,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateCharacterRequest {
    pub season_id: SeasonId,
    pub name: String,
    pub category: CharacterCategory,
}

/// Create-piece payload.
///
/// `name` is required (a fundus garment without a name is unreachable for the
/// wardrobe crew). `category_id` is the optional single category — the API edge
/// pre-checks the season invariant (`category.season_id ∈ piece.seasons`).
/// `season_id` is the optional initial repertoire season; the API edge resolves
/// the `project_id` audit metadata from the season projection (404 on an
/// unknown season).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreatePieceRequest {
    pub name: String,
    pub category_id: Option<Uuid>,
    pub season_id: Option<SeasonId>,
}

/// Rename a piece. Names are not unique within a season.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RenamePieceRequest {
    pub name: String,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateCostumeCategoryRequest {
    pub season_id: SeasonId,
    pub name: String,
    pub order_key: LexicalSortKey,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateCostumeCategoryRequest {
    pub version: AggregateVersion,
    pub name: Option<String>,
    pub order_key: Option<LexicalSortKey>,
}

/// Wire payload for a piece detail (issue #543): pure description —
/// `subject` + `text`. The category is no longer part of the detail wire
/// contract; it is set on the piece via `POST /pieces/{id}/category`.
/// New details deserialize with `category_id: None` in the domain event.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PieceDetailRequest {
    pub id: Uuid,
    pub subject: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AddPieceDetailRequest {
    pub detail: PieceDetailRequest,
    pub version: AggregateVersion,
}

/// Replace an existing piece detail in full (issue #544).
///
/// The body carries the **whole** detail, not a patch: a patch-merge would
/// leave the field merging to the client and make an emptied `subject`
/// ambiguous (cleared on purpose vs. lost). `detail.id` must equal the
/// `detail_id` path parameter — the aggregate validates the id against its
/// state and answers 404 `piece-detail.not-found` without emitting an
/// event when the detail is unknown.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdatePieceDetailRequest {
    pub detail: PieceDetailRequest,
    pub version: AggregateVersion,
}

/// Set (or clear) the piece's single category (issue #543). `category_id:
/// None` clears the binding.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct SetPieceCategoryRequest {
    pub category_id: Option<Uuid>,
    pub version: AggregateVersion,
}

/// Add a piece to a season's repertoire (issue #534). Idempotent: a season
/// already in the repertoire is a no-op success with the unchanged version.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AddPieceToSeasonRequest {
    pub season_id: Uuid,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateSeasonRequest {
    pub project_id: ProjectId,
    pub number: i32,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateBlockRequest {
    pub season_id: SeasonId,
    pub project_id: ProjectId,
    pub number: i32,
    pub start_date: Option<jiff::civil::Date>,
    pub end_date: Option<jiff::civil::Date>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateEpisodeRequest {
    pub block_id: BlockId,
    pub project_id: ProjectId,
    pub number: i32,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateSceneDetailsRequest {
    pub details: SceneDetails,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateMeasurementsRequest {
    pub measurements: CharacterMeasurements,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateContactInfoRequest {
    pub contact_info: ContactInfo,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateCharacterCategoryRequest {
    pub category: breakdown_core::character::category::CharacterCategory,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdatePieceNotesRequest {
    pub notes: String,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RenameSeasonRequest {
    pub title: Option<String>,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RenameEpisodeRequest {
    pub name: Option<String>,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateBlockTimeSpanRequest {
    pub start_date: Option<jiff::civil::Date>,
    pub end_date: Option<jiff::civil::Date>,
    pub version: AggregateVersion,
}

// `IntoParams` so handlers that take it as a `Query` extractor (rather than a
// JSON body) document the `version` query parameter — utoipa only infers query
// parameters for `IntoParams` types, and a silently undocumented parameter
// means the generated client would never send the optimistic-locking version.
#[derive(Debug, Clone, Deserialize, ToSchema, IntoParams)]
pub struct VersionRequest {
    pub version: AggregateVersion,
}

/// Generic credential submission kept for non-GDrive providers. GDrive uses
/// the typed write-only request below so its complete bundle is stored as one
/// Vault binding.
#[derive(Clone, Deserialize, ToSchema)]
pub struct CreateCredentialRequest {
    pub provider: String,
    pub secret: String,
}

/// Write-only GDrive credentials. This type intentionally does not implement
/// `Debug` or `Serialize`; it is converted immediately at the API edge into a
/// non-serializable `GDriveCredentialBundle`.
#[derive(Deserialize, ToSchema)]
pub struct GDriveCredentialRequest {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
    pub root_folder_id: Option<String>,
}

impl GDriveCredentialRequest {
    fn into_bundle(self) -> Result<GDriveCredentialBundle, DomainError> {
        GDriveCredentialBundle::try_new(
            self.client_id,
            self.client_secret,
            self.refresh_token,
            self.root_folder_id,
        )
    }
}

/// Request body for creating a `ShootingDay` (a Drehtag) inside an Episode.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateShootingDayRequest {
    pub episode_id: EpisodeId,
    /// Free-form display label (e.g. "1. Tag").
    pub label: Option<String>,
    /// Canonical ordering key within the Episode (lexicographically sortable).
    pub order_key: LexicalSortKey,
    /// Calendar date; `None` while planning.
    pub date: Option<jiff::civil::Date>,
    /// Import provenance (`Manual` or `AiExtracted`).
    pub source: ShootingDaySource,
}

/// Deserialize a presence-tracked nullable field (`Option<Option<T>>`).
///
/// With plain `Option<T>`, serde maps an explicit JSON `null` and an absent
/// field identically to `None`, so "clear this value" is inexpressible.
/// Combined with `#[serde(default)]`, this helper preserves the distinction:
/// absent → `None` (no update), explicit `null` → `Some(None)` (clear),
/// value → `Some(Some(v))` (set). Used by `UpdateShootingDayRequest`
/// for `date` (unschedule) and `label` (rename-to-null) — see issue #372.
fn deserialize_optional_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// Request body for mutating a `ShootingDay`.
///
/// Exactly one of `order_key` / `date` / `label` should be set; the handler
/// dispatches the matching command (reorder > reschedule > rename). `date`
/// and `label` are presence-tracked (`Option<Option<..>>`): an absent field
/// means "no update", an explicit JSON `null` (`Some(None)`) clears the
/// value (unschedule / rename-to-null), and a value (`Some(Some(v))`) sets it.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateShootingDayRequest {
    pub version: AggregateVersion,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub label: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub date: Option<Option<jiff::civil::Date>>,
    pub order_key: Option<LexicalSortKey>,
}

/// Request body for linking a `Scene` to a `ShootingDay`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ScheduleSceneRequest {
    pub shooting_day_id: ShootingDayId,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AssignCharacterRequest {
    pub character_id: Uuid,
    pub version: AggregateVersion,
}

/// Request body for adding a outfit beat (issue #546). The `order` is
/// deliberately absent — the aggregate computes it (`max + 1` per character);
/// a client-chosen order would be a race.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AddSceneOutfitBeatRequest {
    pub character_id: Uuid,
    pub outfit_id: Uuid,
    /// Optional free-text cue for the wardrobe crew ("nach dem Telefonat").
    pub note: Option<String>,
    pub version: AggregateVersion,
}

/// Request body for updating a outfit beat in place at the path-addressed
/// `(character_id, order)` (issue #546).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateSceneOutfitBeatRequest {
    pub outfit_id: Uuid,
    pub note: Option<String>,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AssignPieceRequest {
    pub character_id: Uuid,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct InviteMemberRequest {
    /// OIDC `sub` of the user to invite to the block.
    pub user_id: String,
    /// Proposed role for the invited user (pending until they accept).
    pub role: Role,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct GrantRoleRequest {
    /// New role for the active member (their prior role is replaced).
    pub role: Role,
}

type ApiResult<T> = Result<(StatusCode, Json<T>), ApiError>;

/// Required `episode_id` query parameter (ADR-031 D3: missing/invalid query
/// params are `http.bad-query-param`, 400).
fn require_episode(params: &ListParams) -> Result<EpisodeId, ApiError> {
    params
        .episode_id
        .ok_or(ApiError::BadQueryParam("episode_id is required"))
}

/// Required `season_id` query parameter (`http.bad-query-param`, 400).
fn require_season(params: &ListParams) -> Result<SeasonId, ApiError> {
    params
        .season_id
        .ok_or(ApiError::BadQueryParam("season_id is required"))
}

/// Required `project_id` query parameter (`http.bad-query-param`, 400).
fn require_project(project_id: Option<ProjectId>) -> Result<ProjectId, ApiError> {
    project_id.ok_or(ApiError::BadQueryParam("project_id is required"))
}

/// Resolve the `project_id` for a scene at the API edge (scene → episode → series).
///
/// Handlers are the legitimate read-model boundary: the `project_id` is carried
/// into the command for the `EventMetadata` audit trail and must never be
/// re-queried by the command adapter (CQRS, issue #147). A missing parent
/// projection is a genuine 404 — the entity cannot exist without it.
async fn project_id_for_scene<P: Ports>(
    state: &AppState<P>,
    scene_id: Uuid,
) -> Result<ProjectId, ApiError> {
    let scene = state.ports.scene_repo().find_by_id(scene_id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(scene.episode_id.0)
        .await?;
    Ok(episode.project_id)
}

/// Resolve the `project_id` for a shooting day (shooting_day → episode → series).
async fn project_id_for_shooting_day<P: Ports>(
    state: &AppState<P>,
    day_id: ShootingDayId,
) -> Result<ProjectId, ApiError> {
    let day = state.ports.shooting_day_repo().find_by_id(day_id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(day.episode_id.0)
        .await?;
    Ok(episode.project_id)
}

/// Resolve the `project_id` for a character (character → season → series).
async fn project_id_for_character<P: Ports>(
    state: &AppState<P>,
    character_id: Uuid,
) -> Result<ProjectId, ApiError> {
    let ch = state
        .ports
        .character_repo()
        .find_by_id(character_id)
        .await?;
    let season = state.ports.season_repo().find_by_id(ch.season_id.0).await?;
    Ok(season.project_id)
}

/// Resolve the `project_id` for a piece category (category → season → series).
async fn project_id_for_costume_category<P: Ports>(
    state: &AppState<P>,
    category_id: Uuid,
) -> Result<ProjectId, ApiError> {
    let cc = state
        .ports
        .costume_category_repo()
        .find_by_id(category_id)
        .await?;
    let season = state.ports.season_repo().find_by_id(cc.season_id.0).await?;
    Ok(season.project_id)
}

/// Load the scene-shoot projection at the API edge, validate that the route
/// `day_id` matches the scene shoot's stored `shooting_day_id` association,
/// and resolve the owning `project_id` (scene_shoot → scene → episode → series).
///
/// The association check (PR #389 review): the seven execution handlers gate
/// the route `day_id`, then dispatch commands by the globally unique
/// `shoot_id` — without this check a caller could bypass the wrap freeze by
/// addressing a wrapped-day scene shoot through an unrelated open day (and
/// receive a spurious 409 the other way around). A mismatched day is a
/// routing error → 404 `domain.not-found` (deliberately not revealing which
/// day the shoot actually belongs to).
async fn scene_shoot_context<P: Ports>(
    state: &AppState<P>,
    day_id: ShootingDayId,
    shoot_id: SceneShootId,
) -> Result<ProjectId, ApiError> {
    let ss = state.ports.scene_shoot_repo().find_by_id(shoot_id).await?;
    if ss.shooting_day_id != day_id {
        return Err(ApiError::NotFound(
            "scene shoot not associated with this shooting day",
        ));
    }
    let scene = state.ports.scene_repo().find_by_id(ss.scene_id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(scene.episode_id.0)
        .await?;
    Ok(episode.project_id)
}

/// Wrap-finality gate (issue #376): execution transitions on a wrapped
/// shooting day are frozen with 409 `scene-shoot.shooting-day-wrapped`,
/// while planning (Soll: plan / replan / continuity photos) stays supported.
///
/// This projection read at the API edge is the **fast path** only (the API
/// edge is the legitimate read-model consumer per the CQRS boundary hard
/// rule). The authoritative enforcement is write-side: the SceneShoot
/// command adapter dispatches a zero-event probe against the ShootingDay
/// **event stream** before every frozen command, so a wrapped day is
/// rejected even while this projection lags (PR #389 review). The edge gate
/// remains for a fast 409 without the extra stream replay; a residual
/// ms-scale interleave window between the two event-store appends is
/// documented on the adapter (`SceneShootCommandsImpl::ensure_day_open`).
async fn ensure_execution_open<P: Ports>(
    state: &AppState<P>,
    day_id: ShootingDayId,
) -> Result<(), ApiError> {
    let day = state.ports.shooting_day_repo().find_by_id(day_id).await?;
    if day.wrapped_at.is_some() {
        return Err(ApiError::Domain(DomainError::ShootingDayWrapped {
            shooting_day_id: day_id.0,
        }));
    }
    Ok(())
}

/// Resolve the (optional) `project_id` for a piece: its season repertoire is
/// the only scope relation (a piece has no character binding any more).
///
/// `Ok(None)` when the piece stands in no season's repertoire (mirrors the
/// pre-migration adapter semantics); hard-404 when the piece itself is missing.
/// Piece → series resolution, **strict** (issue #535 review): repertoire
/// and season lookup failures propagate with `?` instead of collapsing to
/// `Ok(None)`. The photo AUTHZ-GATE uses this variant so a database outage
/// answers 500 — never the misleading 422 `piece.container-unresolved`
/// (issue #537 doctrine: infrastructure failures must not surface as
/// domain/permission answers). The best-effort [`project_id_for_piece`]
/// wrapper keeps this for audit metadata, where the hard rule is the
/// opposite: metadata must never block command processing.
async fn project_id_for_piece_strict<P: Ports>(
    state: &AppState<P>,
    piece_id: Uuid,
) -> Result<Option<ProjectId>, ApiError> {
    // The repertoire is the piece's only scope relation (issue #453/#534):
    // the season resolves the series. The binding is m:n, so the *first*
    // season in the repository's deterministic order is used (mirrored by the
    // client gate, issue #535 review).
    state.ports.piece_repo().find_by_id(piece_id).await?;
    let seasons = state
        .ports
        .piece_repo()
        .repertoire_seasons(piece_id)
        .await?;
    let Some(season_id) = seasons.into_iter().next() else {
        return Ok(None);
    };
    let season = state.ports.season_repo().find_by_id(season_id.0).await?;
    Ok(Some(season.project_id))
}

/// Best-effort piece → series resolution for **audit metadata** (the
/// command `project_id` field): identical to [`project_id_for_piece_strict`]
/// but a lookup failure narrows to `Ok(None)` instead of failing the
/// request — audit metadata must never block command processing (hard
/// rule). The photo gate uses the strict variant directly.
async fn project_id_for_piece<P: Ports>(
    state: &AppState<P>,
    piece_id: Uuid,
) -> Result<Option<ProjectId>, ApiError> {
    match project_id_for_piece_strict(state, piece_id).await {
        Ok(project_id) => Ok(project_id),
        Err(err) => {
            tracing::warn!(
                error = ?err,
                piece_id = %piece_id,
                "project lookup failed; continuing without project_id (best-effort audit metadata, issue #532)"
            );
            Ok(None)
        }
    }
}

/// Season scopes of a piece: exactly its season repertoire. A piece has no
/// character binding any more (the character lives on the outfit), so the
/// repertoire is the whole scope set.
///
/// Best-effort projection reads at the API edge — the only legitimate
/// read-model consumer per the CQRS boundary hard rule.
async fn piece_season_scopes<P: Ports>(state: &AppState<P>, piece: &PieceView) -> Vec<SeasonId> {
    let mut scopes: Vec<SeasonId> = Vec::new();
    match state.ports.piece_repo().repertoire_seasons(piece.id).await {
        Ok(seasons) => {
            for season_id in seasons {
                if !scopes.contains(&season_id) {
                    scopes.push(season_id);
                }
            }
        }
        Err(err) => tracing::warn!(
            error = %err,
            piece_id = %piece.id,
            "repertoire scope lookup failed; continuing with no scope (issue #532)"
        ),
    }
    scopes
}

/// AUTHZ-GATE helper — fail-closed with an honest error surface (issue #537).
///
/// Every handler-internal membership gate is a predicate lookup against the
/// membership projection. The predicate result has three shapes, each with a
/// deliberate outcome:
///
/// - `Ok(true)` → the caller is authorized; the gate passes.
/// - `Ok(false)` → a genuine deny: 403 with the caller-supplied denial
///   reason (the helper does not change the denial policy).
/// - `Err(_)` → the predicate itself failed (production source: a projection
///   store outage surfacing as `DomainError::Internal`). The gate still
///   grants **nothing** — fail-closed is intentional — but the reason must
///   not masquerade as a permission problem: the error is logged and
///   propagated via `From<DomainError>` so it renders as 500, never as a 403
///   the caller cannot explain.
///
/// One shared helper instead of N hand-rolled `.unwrap_or(false)` patterns
/// keeps the error behavior reviewable and changeable in a single place. The
/// `// AUTHZ-GATE:` marker stays at each call site (reviewers grep for it);
/// the mechanism behind it is homogeneous. The ast-grep rule
/// `backend/rules/membership-gate.yml` forbids the swallowed-error pattern
/// from creeping back in. Multi-scope gates use [`membership_gate_any`].
async fn membership_gate<Fut, D>(lookup: Fut, denial: D) -> Result<(), ApiError>
where
    Fut: Future<Output = Result<bool, DomainError>>,
    D: FnOnce() -> ApiError,
{
    match lookup.await {
        Ok(true) => Ok(()),
        Ok(false) => Err(denial()),
        Err(err) => {
            tracing::error!(
                error = %err,
                "authz predicate lookup failed; failing closed with a server error (issue #537)"
            );
            Err(err.into()) // 500 — never 403
        }
    }
}

/// ANY-semantics counterpart of [`membership_gate`] over N season scopes
/// (issue #537): authorize the caller against **any** of the scopes and
/// return the season that granted access.
///
/// A failed scope lookup does **not** deny — the remaining scopes may still
/// authorize — but if no scope authorizes and at least one lookup failed, the
/// last error is propagated as a 500 instead of a 403: a database outage must
/// not masquerade as a permission problem. Fail-closed is intentional; an
/// error never grants access. Backs [`authorize_piece_scoped`].
async fn membership_gate_any<P: Ports>(
    state: &AppState<P>,
    scopes: Vec<SeasonId>,
    user_id: UserId,
    denial: &'static str,
) -> Result<SeasonId, ApiError> {
    let mut last_lookup_error: Option<DomainError> = None;
    for season_id in scopes {
        match state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(season_id, user_id.clone())
            .await
        {
            Ok(true) => return Ok(season_id),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    season_id = %season_id.0,
                    "piece-role lookup failed; continuing with the remaining scopes"
                );
                last_lookup_error = Some(err);
            }
        }
    }
    match last_lookup_error {
        // Fail closed, but report the real reason: the predicate's only
        // production error is `DomainError::Internal` (a database failure), so
        // this renders as 500 — never as a 403 the caller cannot explain.
        Some(err) => {
            tracing::error!(
                error = %err,
                "authorization predicate failed for every scope; denying with a server error (issue #537)"
            );
            Err(err.into())
        }
        None => Err(ApiError::Forbidden(denial)),
    }
}

/// AUTHZ-GATE seam for piece handlers performing privileged, season-scoped
/// actions on a piece the middleware alone cannot scope (issue #543).
/// Authorize the caller against **any** season scope the piece belongs to,
/// and return that season.
///
/// Before issue #532 the photo handlers only ever looked at the character's
/// season, so a piece that carries a repertoire season (which the client
/// always sets, issue #453) was rejected as "unassigned" even though the
/// server already knew the season — a lookup omission, not a feature.
/// As of issue #535 (ADR-035 B2/S2) the **photo** path no longer routes
/// through this helper: those three handlers gate series-wide via
/// [`authorize_piece_in_project`]. What remains here are the genuinely
/// season-scoped piece operations — detail editing (#543/#544),
/// `set_piece_category` (season-match invariant) and the repertoire
/// commands' **target-season** gate (#534, #533 terminal semantics).
///
/// The ANY semantics are required because the repertoire binding is m:n: a
/// piece may stand in several seasons' repertoires, and holding the piece
/// role in *any* of them is what authorizes the photo operation. This helper
/// is the single seam the 0.4.x series extends (issues #534/#535) — keep it
/// container-neutral.
///
/// Errors:
/// - 422 `domain.validation` when the piece has **no** scope at all (no
///   character and no repertoire) — nothing to authorize against,
/// - 403 `domain.forbidden` ([denial]) when every scope lookup **succeeded**
///   and none authorizes,
/// - 500 when a scope lookup **failed** (see below — fail *closed*, but do not
///   let an outage masquerade as a permission error).
///
/// Lookup failures are tracked instead of being collapsed into a denial; with
/// N scopes a swallowed error would silently turn a database outage into a 403
/// that no operator can trace. Since issue #537 the error behavior lives in
/// the shared [`membership_gate_any`] helper — this function only resolves
/// the piece's season scopes and delegates.
async fn authorize_piece_scoped<P: Ports>(
    state: &AppState<P>,
    piece: &PieceView,
    user_id: UserId,
    denial: &'static str,
) -> Result<SeasonId, ApiError> {
    let scopes = piece_season_scopes(state, piece).await;
    if scopes.is_empty() {
        return Err(ApiError::Validation(
            "piece has no assigned character and no season repertoire — cannot determine season",
        ));
    }
    membership_gate_any(state, scopes, user_id, denial).await
}

/// AUTHZ-GATE seam for the three piece-photo handlers
/// (`upload_piece_photo`, `get_piece_photo_bytes`, `delete_piece_photo`)
/// as of issue #535 (ADR-035 B2/S2): resolve the **series** that owns
/// `piece` and require a piece-department role in any active block of
/// that series.
///
/// This is the documented authorization-boundary **widening** (deliberate,
/// reviewed in the issue): whoever holds a piece-dept role anywhere in the
/// series can afterwards read/write the photos of all pieces in that
/// series — not only those of their own season. The piece department is
/// institutionally a cross-season domain (the `any active block` semantics of
/// the existing predicates), and a carried-over piece would otherwise be
/// unmanageable for the wardrobe team that brought it into its new season.
/// The season union (`piece_season_scopes`) must **not** be re-introduced
/// here as an authorization input.
///
/// The series resolution is the **strict** [`project_id_for_piece_strict`]
/// lookup at the API edge (the only legitimate read-model consumer per the
/// CQRS boundary hard rule): repertoire/season lookup *failures* propagate
/// as 500 (issue #537 doctrine — an infrastructure outage must not surface
/// as a domain answer), while a piece with neither a character nor a
/// repertoire season genuinely cannot name a container at all → 422
/// `piece.container-unresolved` (registered problem code, issue #535).
/// The resolved [`ProjectId`] is returned so the photo handlers can carry
/// it into the command's audit metadata — one resolution, shared by gate
/// and command.
///
/// Error behavior follows the issue #537 doctrine: `Ok(true)` passes,
/// `Ok(false)` is a genuine 403 ([denial]), and a failed predicate lookup
/// fails closed as a 500 — never a masquerading 403 ([`membership_gate`]).
async fn authorize_piece_in_project<P: Ports>(
    state: &AppState<P>,
    piece: &PieceView,
    user_id: UserId,
    denial: &'static str,
) -> Result<ProjectId, ApiError> {
    let Some(project_id) = project_id_for_piece_strict(state, piece.id).await? else {
        return Err(ApiError::Domain(DomainError::Validation {
            code: &PIECE_CONTAINER_UNRESOLVED,
            reason: "piece has no assigned character and no season repertoire — cannot determine its series".into(),
                usage: None,
        }));
    };
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_project(project_id, user_id),
        || ApiError::Forbidden(denial),
    )
    .await?;
    Ok(project_id)
}

#[utoipa::path(
    get,
    path = "/audit",
    description = "Audit journal entries of a series, newest first. Requires the project_id query parameter (400 otherwise).",
    params(ListParams),
    responses(
        (status = 200, body = Vec<AuditEntry>, description = "Audit journal entries of the series, newest first"),
        (status = 400, body = ProblemDetails, description = "Missing project_id query parameter"),
        (status = 403, body = ProblemDetails, description = "Caller holds no active membership in any block of the queried series"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
    ),
)]
pub async fn get_audit_history<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<AuditEntry>> {
    let project_id = require_project(params.project_id)?;

    // AUTHZ-GATE: the journal is filtered by the `project_id` **query
    // parameter**, so the route is series-scoped data, not block-scoped data:
    // `requirement_for` classifies `/audit` as `Authenticated` and the
    // membership check happens here (issue #342). Any *active* membership in
    // any block of the series grants access — the journal is an operational
    // record of the whole production, not a piece-department artefact, so
    // the predicate is deliberately role-agnostic. Fails closed: a repository
    // error surfaces as a 500, never as a 403 (issue #537).
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_membership_in_project(project_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to read the audit journal of this series"),
    )
    .await?;

    let entries = state
        .ports
        .audit_repo()
        .list_by_project(
            project_id,
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(entries)))
}

// ---------------------------------------------------------------------------
// Season handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/seasons",
    request_body = CreateSeasonRequest,
    responses(
        (status = 201, description = "Season created", body = IdVersionResponse),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn create_season<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateSeasonRequest>,
) -> ApiResult<IdVersionResponse> {
    // #404 invariant pre-check (advisory): (project_id, number) uniqueness is
    // enforced authoritatively by idx_projection_season_project_number; this
    // handler-side read-model lookup — the only legitimate CQRS consumer —
    // turns a violation into a clean 409 before dispatch instead of a 2xx
    // plus a poison event for the projector.
    if state
        .ports
        .season_repo()
        .find_by_project_and_number(req.project_id, req.number)
        .await?
        .is_some()
    {
        return Err(ApiError::Domain(DomainError::Conflict {
            code: &SEASON_NUMBER_ALREADY_EXISTS,
            reason: "season number already taken".into(),
        }));
    }
    let id = Uuid::now_v7();
    let cmd = CreateSeason {
        id,
        project_id: req.project_id,
        number: req.number,
        title: req.title,
    };
    let (id, version) = state
        .ports
        .season_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/seasons/{id}",
    params(("id" = Uuid, Path, description = "Season id")),
    responses((status = 200, body = SeasonView), (status = 404, body = ProblemDetails)),
)]
pub async fn get_season<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
) -> ApiResult<SeasonView> {
    let view = state.ports.season_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    get,
    path = "/seasons",
    description = "Lists seasons, optionally narrowed to one series via project_id. The table stays small, so — unlike the episode/scene lists — no scope parameter is required.",
    params(SeasonListParams),
    responses(
        (status = 200, body = Vec<SeasonView>),
        (status = 400, body = ProblemDetails, description = "Negative limit or offset"),
        (status = 409, body = ProblemDetails, description = "Projection store failure"),
    ),
)]
pub async fn list_seasons<P: Ports>(
    State(state): State<AppState<P>>,
    Query(params): Query<SeasonListParams>,
) -> ApiResult<Vec<SeasonView>> {
    let limit = params.limit.unwrap_or(50);
    let offset = params.offset.unwrap_or(0);
    if limit < 0 || offset < 0 {
        return Err(ApiError::BadQueryParam(
            "limit and offset must be non-negative",
        ));
    }
    let views = match params.project_id {
        Some(project_id) => {
            state
                .ports
                .season_repo()
                .list_by_project(
                    project_id,
                    params.include_archived.unwrap_or(false),
                    limit,
                    offset,
                )
                .await?
        }
        None => {
            state
                .ports
                .season_repo()
                .list_all(params.include_archived.unwrap_or(false), limit, offset)
                .await?
        }
    };
    Ok((StatusCode::OK, Json(views)))
}

/// Season membership DTO — the single source of truth for the client-side
/// AUTHZ-GATE (D2 of the `wire-flutter-oidc-auth` change).
///
/// `has_active_costume_role_in_season` is the backend-computed predicate the
/// client must NOT re-implement (CQRS-boundary rule). `capabilities` is derived
/// server-side from the caller's active piece-dept role; the client consumes
/// it with strict parsing (unknown entries reject the DTO).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SeasonMembershipDto {
    pub season_id: Uuid,
    pub has_active_costume_role_in_season: bool,
    #[schema(value_type = Vec<String>)]
    pub capabilities: Vec<String>,
}

/// Derive the caller's season-scoped capabilities from their active piece-dept
/// role.
///
/// v1 maps a single boolean (`has_active_costume_role_in_season`) to the full
/// capability set: a piecer with any active piece-dept role in the season
/// can both upload continuity photos and assign pieces. Future role-distinct
/// policies can split this without changing the DTO surface.
fn derive_capabilities(has_active_costume_role_in_season: bool) -> Vec<String> {
    if has_active_costume_role_in_season {
        vec![
            "upload_continuity_photos".to_string(),
            "assign_costumes".to_string(),
        ]
    } else {
        Vec::new()
    }
}

/// Series membership DTO — the series-level counterpart of
/// [`SeasonMembershipDto`] for the client-side AUTHZ-GATE mirror of the
/// piece-photo policy (issue #535, ADR-035 B2/S2: photos authorize
/// series-wide, so the client needs a series-level, backend-computed signal).
///
/// `has_active_costume_role_in_project` is the backend-computed predicate the
/// client must NOT re-implement (CQRS-boundary rule). `capabilities` reuses
/// the same v1 mapping; the photo gates read the predicate field directly.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SeriesMembershipDto {
    pub project_id: Uuid,
    // The Rust field follows the renamed predicate (ADR-035 S2,
    // `has_active_costume_role_in_series` → `..._in_project`), but the wire
    // flag stays put: renaming it would break the generated Flutter client for
    // no gain, and layer 3 is the only change allowed to move wire fields.
    #[schema(rename = "has_active_costume_role_in_series")]
    pub has_active_costume_role_in_project: bool,
    #[schema(value_type = Vec<String>)]
    pub capabilities: Vec<String>,
}

#[utoipa::path(
    get,
    path = "/series/{id}/membership",
    params(("id" = Uuid, Path, description = "Series id")),
    responses(
        (status = 200, body = SeriesMembershipDto, description = "Membership of the authenticated caller in the series"),
        (status = 401, body = ProblemDetails, description = "Authentication required"),
    ),
)]
pub async fn get_series_membership<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<SeriesMembershipDto> {
    // No existence check by design: `ProjectId` is an opaque UUIDv7 tenancy
    // seam with no aggregate and no projection of its own (ADR-035 D1/B5) —
    // the membership predicate itself is the only queryable fact. An unknown
    // series yields `false`, which the client gate treats identically to a
    // denial by the server (which stays authoritative).

    // Backend-computed membership predicate — the single source of truth for
    // the client-side AUTHZ-GATE (issue #535).
    let has_role = state
        .ports
        .membership_repo()
        .has_active_costume_role_in_project(ProjectId::from_uuid(id), current_user.sub.clone())
        .await?;

    Ok((
        StatusCode::OK,
        Json(SeriesMembershipDto {
            project_id: id,
            has_active_costume_role_in_project: has_role,
            capabilities: derive_capabilities(has_role),
        }),
    ))
}

#[utoipa::path(
    get,
    path = "/seasons/{id}/membership",
    params(("id" = Uuid, Path, description = "Season id")),
    responses(
        (status = 200, body = SeasonMembershipDto, description = "Membership of the authenticated caller in the season"),
        (status = 401, body = ProblemDetails, description = "Authentication required"),
        (status = 404, body = ProblemDetails, description = "Season not found"),
    ),
)]
pub async fn get_season_membership<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<SeasonMembershipDto> {
    // Verify the season exists — returns `season.not-found` (404) on miss. The
    // API edge is the only legitimate consumer of this read-model query
    // (CQRS-boundary rule).
    let season = state.ports.season_repo().find_by_id(id).await?;

    // Backend-computed membership predicate — the single source of truth for
    // the client-side AUTHZ-GATE.
    let has_role = state
        .ports
        .membership_repo()
        .has_active_costume_role_in_season(SeasonId::from_uuid(season.id), current_user.sub.clone())
        .await?;

    Ok((
        StatusCode::OK,
        Json(SeasonMembershipDto {
            season_id: id,
            has_active_costume_role_in_season: has_role,
            capabilities: derive_capabilities(has_role),
        }),
    ))
}

#[utoipa::path(
    patch,
    path = "/seasons/{id}/name",
    request_body = RenameSeasonRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Season not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn rename_season<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<RenameSeasonRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(state.ports.season_repo().find_by_id(id).await?.project_id);
    let cmd = RenameSeason {
        id,
        title: req.title,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .season_commands()
        .rename(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    post,
    path = "/seasons/{id}/archive",
    params(("id" = Uuid, Path, description = "Season id")),
    request_body = VersionRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Caller has no active piece-dept role in the season"),
        (status = 404, body = ProblemDetails, description = "Season not found"),
        (status = 409, body = ProblemDetails, description = "Season already archived (idempotent-reject) or concurrency conflict"),
    ),
)]
pub async fn archive_season<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let season = state.ports.season_repo().find_by_id(id).await?;

    // AUTHZ-GATE: the route is middleware-classified `Authenticated` (it sits
    // under the `/seasons` prefix), so the season-scoped membership is
    // enforced HERE — the existing `has_active_costume_role_in_season`
    // predicate, no new ADR-035-B2-disallowed `*_in_season` variant.
    match state
        .ports
        .membership_repo()
        .has_active_costume_role_in_season(SeasonId::from_uuid(season.id), current_user.sub.clone())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(ApiError::Forbidden(
                "no active piece-dept role in the season",
            ));
        }
        Err(e) => return Err(e.into()),
    }

    let cmd = ArchiveSeason {
        id,
        project_id: Some(season.project_id),
        version: req.version,
    };
    let version = state
        .ports
        .season_commands()
        .archive(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Block handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/blocks",
    request_body = CreateBlockRequest,
    responses(
        (status = 201, description = "Block created", body = IdVersionResponse),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn create_block<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateBlockRequest>,
) -> ApiResult<IdVersionResponse> {
    // #404 invariant pre-check (advisory): (project_id, number) uniqueness is
    // enforced authoritatively by idx_projection_block_project_number; this
    // handler-side read-model lookup — the only legitimate CQRS consumer —
    // turns a violation into a clean 409 before dispatch instead of a 2xx
    // plus a poison event for the projector.
    if state
        .ports
        .block_repo()
        .find_by_project_and_number(req.project_id, req.number)
        .await?
        .is_some()
    {
        return Err(ApiError::Domain(DomainError::Conflict {
            code: &BLOCK_NUMBER_ALREADY_EXISTS,
            reason: "block number already taken".into(),
        }));
    }
    let id = Uuid::now_v7();
    let cmd = CreateBlock {
        id,
        season_id: req.season_id,
        project_id: req.project_id,
        number: req.number,
        start_date: req.start_date,
        end_date: req.end_date,
    };
    let (id, version) = state
        .ports
        .block_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;

    // Decision A: the block creator becomes the first (owner) member, breaking
    // the chicken-and-egg between invitation and active-membership gating. The
    // bootstrap command only succeeds on an empty block.
    let bootstrap = BootstrapOwner {
        block_id: BlockId(id),
        project_id: req.project_id,
        user_id: current_user.sub.clone(),
        role: Role::CostumeAssistant,
    };
    if let Err(e) = state
        .ports
        .membership_commands()
        .bootstrap_owner(current_user.sub.clone(), bootstrap)
        .await
    {
        tracing::error!(error = %e, "failed to bootstrap block owner");
        return Err(ApiError::Internal);
    }

    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/blocks/{id}",
    params(("id" = Uuid, Path, description = "Block id")),
    responses((status = 200, body = BlockView), (status = 404, body = ProblemDetails)),
)]
pub async fn get_block<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
) -> ApiResult<BlockView> {
    let view = state.ports.block_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    get,
    path = "/blocks/{id}/audit",
    params(("id" = Uuid, Path, description = "Block id"), ListParams),
    responses(
        (status = 200, body = Vec<AuditEntry>, description = "Audit journal entries for the block, newest first"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block (X-Active-Block header)"),
        (status = 400, body = ProblemDetails, description = "Missing or malformed X-Active-Block header"),
    ),
)]
pub async fn get_block_audit<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<AuditEntry>> {
    let entries = state
        .ports
        .audit_repo()
        .list_by_block(
            BlockId::from_uuid(id),
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(entries)))
}

#[utoipa::path(
    get,
    path = "/blocks",
    description = "Lists the blocks of a season. Requires the season_id query parameter (400 otherwise).",
    params(ListParams),
    responses(
        (status = 200, body = Vec<BlockView>),
        (status = 400, body = ProblemDetails, description = "Missing season_id query parameter"),
    ),
)]
pub async fn list_blocks<P: Ports>(
    State(state): State<AppState<P>>,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<BlockView>> {
    let season_id = require_season(&params)?;
    let views = state
        .ports
        .block_repo()
        .list_by_season(
            season_id,
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/blocks/{id}/time-span",
    request_body = UpdateBlockTimeSpanRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Block not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn update_block_time_span<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateBlockTimeSpanRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(state.ports.block_repo().find_by_id(id).await?.project_id);
    let cmd = UpdateBlockTimeSpan {
        id,
        start_date: req.start_date,
        end_date: req.end_date,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .block_commands()
        .update_time_span(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Episode handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/episodes",
    request_body = CreateEpisodeRequest,
    responses(
        (status = 201, description = "Episode created", body = IdVersionResponse),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn create_episode<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateEpisodeRequest>,
) -> ApiResult<IdVersionResponse> {
    // #404 invariant pre-check (advisory): (project_id, number) uniqueness is
    // enforced authoritatively by idx_projection_episode_project_number; this
    // handler-side read-model lookup — the only legitimate CQRS consumer —
    // turns a violation into a clean 409 before dispatch instead of a 2xx
    // plus a poison event for the projector. The S1 `existing_episode_id`
    // extension (issue #665) lets a client offer assign-existing in one tap.
    if let Some(existing) = state
        .ports
        .episode_repo()
        .find_by_project_and_number(req.project_id, req.number)
        .await?
    {
        // Issue #705: the S1 `existing_block_id` extension carries the
        // conflicting episode's home block so a client whose own block
        // differs can offer a scope-switch recovery instead of a dead end.
        return Err(ApiError::EpisodeNumberAlreadyExists(
            EpisodeId::from_uuid(existing.id),
            req.number,
            existing.block_id,
        ));
    }
    let id = Uuid::now_v7();
    let cmd = CreateEpisode {
        id,
        block_id: req.block_id,
        project_id: req.project_id,
        number: req.number,
        name: req.name,
    };
    let (id, version) = state
        .ports
        .episode_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/episodes/{id}",
    params(("id" = Uuid, Path, description = "Episode id")),
    responses((status = 200, body = EpisodeView), (status = 404, body = ProblemDetails)),
)]
pub async fn get_episode<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
) -> ApiResult<EpisodeView> {
    let view = state.ports.episode_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

/// Query parameters for the episode list endpoint.
///
/// `block_id` scopes the list to one block; otherwise `project_id` scopes it
/// to a series (required). Kept separate from `ListParams` so the shared
/// type does not advertise `block_id` on sibling operations that ignore it
/// (issue #335 review).
#[derive(Debug, Clone, Deserialize, IntoParams)]
pub struct EpisodeListParams {
    #[param(default = 50)]
    pub limit: Option<i64>,
    #[param(default = 0)]
    pub offset: Option<i64>,
    pub project_id: Option<ProjectId>,
    pub block_id: Option<BlockId>,
}

#[utoipa::path(
    get,
    path = "/episodes",
    description = "Lists episodes of a series, or of a single block when block_id is given. Requires project_id unless block_id is present (400 otherwise).",
    params(EpisodeListParams),
    responses(
        (status = 200, body = Vec<EpisodeView>),
        (status = 400, body = ProblemDetails, description = "Missing project_id query parameter"),
    ),
)]
pub async fn list_episodes<P: Ports>(
    State(state): State<AppState<P>>,
    Query(params): Query<EpisodeListParams>,
) -> ApiResult<Vec<EpisodeView>> {
    let limit = params.limit.unwrap_or(50);
    let offset = params.offset.unwrap_or(0);
    if let Some(block_id) = params.block_id {
        let views = state
            .ports
            .episode_repo()
            .list_by_block(block_id, limit, offset)
            .await?;
        return Ok((StatusCode::OK, Json(views)));
    }
    let project_id = require_project(params.project_id)?;
    let views = state
        .ports
        .episode_repo()
        .list_by_project(project_id, limit, offset)
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/episodes/{id}/name",
    request_body = RenameEpisodeRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Episode not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn rename_episode<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<RenameEpisodeRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(state.ports.episode_repo().find_by_id(id).await?.project_id);
    let cmd = RenameEpisode {
        id,
        name: req.name,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .episode_commands()
        .rename(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Scene handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/scenes",
    request_body = CreateSceneRequest,
    responses(
        (status = 201, description = "Scene created", body = IdVersionResponse),
        (status = 422, description = "Validation error", body = ProblemDetails),
        (status = 409, description = "Conflict", body = ProblemDetails),
    )
)]
pub async fn create_scene<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateSceneRequest>,
) -> ApiResult<IdVersionResponse> {
    let id = Uuid::now_v7();
    let project_id = Some(
        state
            .ports
            .episode_repo()
            .find_by_id(req.episode_id.0)
            .await?
            .project_id,
    );
    let cmd = CreateScene {
        id,
        episode_id: req.episode_id,
        project_id,
        details: req.details,
        // REST-created scenes are user-created; AI provenance is set
        // server-side only by the AI import worker (issue #517).
        source: SceneSource::Manual,
    };
    let (id, version) = state
        .ports
        .scene_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/scenes/{id}",
    params(("id" = Uuid, Path, description = "Scene id")),
    responses(
        (status = 200, body = SceneView),
        (status = 404, body = ProblemDetails),
    )
)]
pub async fn get_scene<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
) -> ApiResult<SceneView> {
    let view = state.ports.scene_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    get,
    path = "/scenes",
    description = "Lists the scenes of an episode. Requires the episode_id query parameter (400 otherwise).",
    params(ListParams),
    responses(
        (status = 200, body = Vec<SceneView>),
        (status = 400, body = ProblemDetails, description = "Missing episode_id query parameter"),
    )
)]
pub async fn list_scenes<P: Ports>(
    State(state): State<AppState<P>>,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<SceneView>> {
    let episode_id = require_episode(&params)?;
    let views = state
        .ports
        .scene_repo()
        .list_by_episode(
            episode_id,
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/scenes/{id}/details",
    request_body = UpdateSceneDetailsRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
    )
)]
pub async fn update_scene_details<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateSceneDetailsRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = UpdateSceneDetails {
        id,
        details: req.details,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_commands()
        .update_details(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    post,
    path = "/scenes/{id}/characters",
    request_body = AssignCharacterRequest,
    responses((status = 200, body = AggregateVersion), (status = 409, body = ProblemDetails)),
)]
pub async fn assign_scene_character<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AssignCharacterRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = AssignCharacter {
        id,
        character_id: req.character_id,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_commands()
        .assign_character(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    delete,
    path = "/scenes/{id}/characters/{character_id}",
    params(VersionRequest, ("id" = Uuid, Path), ("character_id" = Uuid, Path)),
    responses((status = 200, body = AggregateVersion), (status = 409, body = ProblemDetails)),
)]
pub async fn remove_scene_character<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, character_id)): Path<(Uuid, Uuid)>,
    Query(version): Query<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = RemoveCharacter {
        id,
        character_id,
        project_id,
        version: version.version,
    };
    let version = state
        .ports
        .scene_commands()
        .remove_character(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    post,
    path = "/scenes/{id}/outfits",
    request_body = AddSceneOutfitBeatRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
        (status = 422, body = ProblemDetails, description = "Character not in scene, identical consecutive beat, or validation error"),
    )
)]
pub async fn add_scene_outfit_beat<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AddSceneOutfitBeatRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = AddOutfitBeat {
        id,
        character_id: req.character_id,
        outfit_id: req.outfit_id,
        note: req.note,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_commands()
        .add_outfit_beat(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    patch,
    path = "/scenes/{id}/outfits/{character_id}/{order}",
    params(("id" = Uuid, Path), ("character_id" = Uuid, Path), ("order" = u32, Path)),
    request_body = UpdateSceneOutfitBeatRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
        (status = 422, body = ProblemDetails, description = "Beat not found, character not in scene, or validation error"),
    )
)]
pub async fn update_scene_outfit_beat<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, character_id, order)): Path<(Uuid, Uuid, u32)>,
    Json(req): Json<UpdateSceneOutfitBeatRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = UpdateOutfitBeat {
        id,
        character_id,
        order,
        outfit_id: req.outfit_id,
        note: req.note,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_commands()
        .update_outfit_beat(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    delete,
    path = "/scenes/{id}/outfits/{character_id}/{order}",
    params(VersionRequest, ("id" = Uuid, Path), ("character_id" = Uuid, Path), ("order" = u32, Path)),
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
        (status = 422, body = ProblemDetails, description = "Beat not found or character not in scene"),
    )
)]
pub async fn remove_scene_outfit_beat<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, character_id, order)): Path<(Uuid, Uuid, u32)>,
    Query(version): Query<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = RemoveOutfitBeat {
        id,
        character_id,
        order: Some(order),
        project_id,
        version: version.version,
    };
    let version = state
        .ports
        .scene_commands()
        .remove_outfit_beat(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Clears all outfit beats of a character in the scene
/// (`RemoveOutfitBeat.order = None` = "no piece in this scene", #546).
#[utoipa::path(
    delete,
    path = "/scenes/{id}/outfits/{character_id}",
    params(VersionRequest, ("id" = Uuid, Path), ("character_id" = Uuid, Path)),
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
        (status = 422, body = ProblemDetails, description = "Character has no beats or is not in scene"),
    )
)]
pub async fn clear_scene_outfit_beats<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, character_id)): Path<(Uuid, Uuid)>,
    Query(version): Query<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_scene(&state, id).await?);
    let cmd = RemoveOutfitBeat {
        id,
        character_id,
        order: None,
        project_id,
        version: version.version,
    };
    let version = state
        .ports
        .scene_commands()
        .remove_outfit_beat(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// ShootingDay handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/episodes/{episode_id}/shooting-days",
    params(("episode_id" = EpisodeId, Path, description = "Episode id")),
    request_body = CreateShootingDayRequest,
    responses(
        (status = 201, description = "Shooting day created", body = IdVersionResponse),
        (status = 404, body = ProblemDetails, description = "Episode not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn create_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(episode_id): Path<EpisodeId>,
    Json(req): Json<CreateShootingDayRequest>,
) -> ApiResult<IdVersionResponse> {
    let id = ShootingDayId::new();
    let project_id = Some(
        state
            .ports
            .episode_repo()
            .find_by_id(episode_id.0)
            .await?
            .project_id,
    );
    let cmd = CreateShootingDay {
        id,
        episode_id,
        project_id,
        label: req.label,
        order_key: req.order_key,
        date: req.date,
        source: req.source,
    };
    let (id, version) = state
        .ports
        .shooting_day_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(IdVersionResponse { id: id.0, version }),
    ))
}

#[utoipa::path(
    get,
    path = "/episodes/{episode_id}/shooting-days",
    params(("episode_id" = EpisodeId, Path, description = "Episode id")),
    responses(
        (status = 200, body = Vec<ShootingDayView>),
        (status = 404, body = ProblemDetails, description = "Episode not found"),
    ),
)]
pub async fn list_shooting_days<P: Ports>(
    State(state): State<AppState<P>>,
    Path(episode_id): Path<EpisodeId>,
) -> ApiResult<Vec<ShootingDayView>> {
    let views = state
        .ports
        .shooting_day_repo()
        .list_by_episode(episode_id)
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{id}",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses((status = 200, body = ShootingDayView), (status = 404, body = ProblemDetails)),
)]
pub async fn get_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<ShootingDayId>,
) -> ApiResult<ShootingDayView> {
    let view = state.ports.shooting_day_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    patch,
    path = "/shooting-days/{id}",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    request_body = UpdateShootingDayRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 422, body = ProblemDetails, description = "No update field provided"),
        (status = 409, body = ProblemDetails),
    ),
)]
pub async fn update_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
    Json(req): Json<UpdateShootingDayRequest>,
) -> ApiResult<AggregateVersion> {
    let actor = current_user.sub.clone();
    let project_id = Some(project_id_for_shooting_day(&state, id).await?);
    let cmds = state.ports.shooting_day_commands();
    if let Some(order_key) = req.order_key {
        let version = cmds
            .reorder(
                actor.clone(),
                ReorderShootingDay {
                    id,
                    order_key,
                    project_id,
                    version: req.version,
                },
            )
            .await?;
        return Ok((StatusCode::OK, Json(version)));
    }
    if let Some(date) = req.date {
        let version = cmds
            .reschedule(
                actor.clone(),
                RescheduleShootingDay {
                    id,
                    date,
                    project_id,
                    version: req.version,
                },
            )
            .await?;
        return Ok((StatusCode::OK, Json(version)));
    }
    if let Some(label) = req.label {
        let version = cmds
            .rename(
                actor,
                RenameShootingDay {
                    id,
                    label,
                    project_id,
                    version: req.version,
                },
            )
            .await?;
        return Ok((StatusCode::OK, Json(version)));
    }
    Err(ApiError::Validation(
        "no update field provided (order_key, date, or label)",
    ))
}

#[utoipa::path(
    post,
    path = "/shooting-days/{id}/archive",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    request_body = VersionRequest,
    responses((status = 200, body = AggregateVersion), (status = 409, body = ProblemDetails)),
)]
pub async fn archive_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_shooting_day(&state, id).await?);
    let version = state
        .ports
        .shooting_day_commands()
        .archive(
            current_user.sub.clone(),
            ArchiveShootingDay {
                id,
                project_id,
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Scene ↔ ShootingDay scheduling handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/scenes/{id}/shooting-days",
    params(("id" = Uuid, Path, description = "Scene id")),
    request_body = ScheduleSceneRequest,
    responses((status = 200, body = AggregateVersion), (status = 409, body = ProblemDetails)),
)]
pub async fn schedule_scene_on_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<ScheduleSceneRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_shooting_day(&state, req.shooting_day_id).await?);
    let cmd = ScheduleSceneOnShootingDay {
        id,
        shooting_day_id: req.shooting_day_id,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_commands()
        .schedule_on_shooting_day(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    delete,
    path = "/scenes/{id}/shooting-days/{shooting_day_id}",
    params(
        VersionRequest,
        ("id" = Uuid, Path, description = "Scene id"),
        ("shooting_day_id" = ShootingDayId, Path, description = "Shooting day id")
    ),
    responses((status = 200, body = AggregateVersion), (status = 409, body = ProblemDetails)),
)]
pub async fn unschedule_scene_from_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, shooting_day_id)): Path<(Uuid, ShootingDayId)>,
    Query(version): Query<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_shooting_day(&state, shooting_day_id).await?);
    let cmd = UnscheduleSceneFromShootingDay {
        id,
        shooting_day_id,
        project_id,
        version: version.version,
    };
    let version = state
        .ports
        .scene_commands()
        .unschedule_from_shooting_day(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// The result of one shooting-day link (issue #706): how many scene links
/// moved onto the target day and how many `scene_shoot` pairs were planned
/// there. A pair already existing on the target is not counted again.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LinkShootingDayResponse {
    pub linked_scenes: u32,
    pub planned_scene_shoots: u32,
}

/// Merge a script-derived *planned* shooting day into an *actual* day
/// (issue #706, decision b): every scene linked to the source day is
/// re-pointed onto the target day, every `scene_shoot` pair of the source day
/// is re-planned on the target with its `planned_order` preserved, and the
/// source day is archived (terminal, its number/links stay historical).
///
/// Hard rules honored here:
/// - **CQRS boundary:** the projection reads below happen at the API edge —
///   the only legitimate read-model consumer; every write dispatches a
///   normal command.
/// - **Wrap finality (#376/#706):** a wrapped target day refuses the merge
///   with `409 shooting-day.target-wrapped` — a planned day is never merged
///   onto a finalised day.
/// - **Episode scope:** days are episode-scoped; a cross-episode merge is a
///   `409 shooting-day.episode-mismatch`.
///
/// Every step is state-idempotent, so a retry after a partial run converges:
/// an already-linked scene re-links as a no-op, an existing target pair is
/// skipped, and an archived source skips the archive.
#[utoipa::path(
    post,
    path = "/shooting-days/{id}/link-into/{target_id}",
    params(
        ("id" = ShootingDayId, Path, description = "Source (planned) shooting day id"),
        ("target_id" = ShootingDayId, Path, description = "Target (actual) shooting day id")
    ),
    responses(
        (status = 200, body = LinkShootingDayResponse),
        (status = 404, body = ProblemDetails, description = "Source or target day not found"),
        (status = 409, body = ProblemDetails, description = "Target wrapped or episode mismatch"),
    ),
)]
pub async fn link_shooting_day_into<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    active_block: ActiveBlock,
    Path((id, target_id)): Path<(ShootingDayId, ShootingDayId)>,
) -> ApiResult<LinkShootingDayResponse> {
    // A self-link would unschedule every scene from the day and archive it —
    // refuse before any write (CodeRabbit review, issue #706).
    if id == target_id {
        return Err(ApiError::Validation(
            "a shooting day cannot be linked into itself",
        ));
    }
    let source = state.ports.shooting_day_repo().find_by_id(id).await?;
    let target = state
        .ports
        .shooting_day_repo()
        .find_by_id(target_id)
        .await?;
    // AUTHZ-GATE: BlockMember middleware checks active-block membership but
    // not the path ids — the days' episode must live in the caller's active
    // block, or a member of one block could merge days of another (CWE-639
    // IDOR, CodeRabbit review; same gate pattern as the AI-apply episode
    // check).
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(target.episode_id.0)
        .await?;
    if episode.block_id != active_block.0 {
        return Err(ApiError::Forbidden(
            "not authorized to link shooting days outside the active block",
        ));
    }
    if source.episode_id != target.episode_id {
        return Err(ApiError::Domain(DomainError::Conflict {
            code: &SHOOTING_DAY_EPISODE_MISMATCH,
            reason: format!(
                "shooting day {} belongs to episode {:?}, target {} to {:?}",
                id.0, source.episode_id, target_id.0, target.episode_id
            ),
        }));
    }
    // Wrap finality: never merge a planned day onto a finalised day. The
    // endpoint-specific variant serializes as `shooting-day.target-wrapped`
    // with the S1 `shooting_day_id` extension — NOT the scene-shoot
    // execution-freeze code (CodeRabbit review).
    if target.wrapped_at.is_some() {
        return Err(ApiError::Domain(DomainError::ShootingDayTargetWrapped {
            shooting_day_id: target_id.0,
        }));
    }
    let project_id = Some(project_id_for_shooting_day(&state, target_id).await?);

    // Re-point the scene links: schedule onto the target FIRST, then
    // unschedule from the source — a crash between the two leaves the scene
    // linked to both days (the retry unschedules), never to none.
    let mut linked_scenes = 0u32;
    for scene in state
        .ports
        .shooting_day_repo()
        .scenes_by_shooting_day(id)
        .await?
    {
        let version = state
            .ports
            .scene_commands()
            .schedule_on_shooting_day(
                current_user.sub.clone(),
                ScheduleSceneOnShootingDay {
                    id: scene.id,
                    shooting_day_id: target_id,
                    project_id,
                    version: scene.version,
                },
            )
            .await?;
        state
            .ports
            .scene_commands()
            .unschedule_from_shooting_day(
                current_user.sub.clone(),
                UnscheduleSceneFromShootingDay {
                    id: scene.id,
                    shooting_day_id: id,
                    project_id,
                    version,
                },
            )
            .await?;
        linked_scenes += 1;
    }

    // Re-plan the scene_shoot pairs on the target, preserving the source
    // pair's planned order (Soll). A pair that already exists on the target
    // is skipped — pair-uniqueness stays authoritative, the read is advisory.
    let mut planned_scene_shoots = 0u32;
    for shoot in state
        .ports
        .scene_shoot_repo()
        .list_by_shooting_day(id)
        .await?
    {
        if state
            .ports
            .scene_shoot_repo()
            .find_by_scene_and_day(shoot.scene_id, target_id)
            .await
            .is_ok()
        {
            continue;
        }
        state
            .ports
            .scene_shoot_commands()
            .plan(
                current_user.sub.clone(),
                PlanSceneShoot {
                    // A new pair is a new aggregate: a plain UUIDv7 (the
                    // manual-command rule — the AI-apply derive_id exception
                    // does not apply here).
                    id: SceneShootId::from_uuid(Uuid::now_v7()),
                    scene_id: shoot.scene_id,
                    shooting_day_id: target_id,
                    project_id,
                    planned_order: shoot.planned_order,
                },
            )
            .await?;
        planned_scene_shoots += 1;
    }

    // Archive the source day last: terminal, and skipped on a retry that
    // already archived it.
    if !source.archived {
        state
            .ports
            .shooting_day_commands()
            .archive(
                current_user.sub.clone(),
                ArchiveShootingDay {
                    id,
                    project_id,
                    version: source.version,
                },
            )
            .await?;
    }

    Ok((
        StatusCode::OK,
        Json(LinkShootingDayResponse {
            linked_scenes,
            planned_scene_shoots,
        }),
    ))
}

// ---------------------------------------------------------------------------
// Character handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/characters",
    request_body = CreateCharacterRequest,
    responses(
        (status = 201, description = "Character created", body = IdVersionResponse),
        (status = 422, description = "Validation error", body = ProblemDetails),
    )
)]
pub async fn create_character<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateCharacterRequest>,
) -> ApiResult<IdVersionResponse> {
    let id = Uuid::now_v7();
    let project_id = Some(
        state
            .ports
            .season_repo()
            .find_by_id(req.season_id.0)
            .await?
            .project_id,
    );
    let cmd = CreateCharacter {
        id,
        season_id: req.season_id,
        project_id,
        name: req.name,
        category: req.category,
    };
    let (id, version) = state
        .ports
        .character_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/characters/{id}",
    params(("id" = Uuid, Path, description = "Character id")),
    responses((status = 200, body = CharacterView), (status = 404, body = ProblemDetails))
)]
pub async fn get_character<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
) -> ApiResult<CharacterView> {
    let view = state.ports.character_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

/// Per-character appearances read model (issue #621): the role extract
/// ("Ring binder per role") — every scene the character appears in, in script
/// order, each with that character's own ordered outfit beats.
///
/// Season-scoped read gated handler-internally (the route is classified
/// `Authenticated` in `requirement_for`, mirroring the report/photo families):
/// the caller must hold an active piece-department role in the character's
/// season. The character fetch runs first so an unknown id answers
/// `404 character.not-found` before the policy.
#[utoipa::path(
    get,
    path = "/characters/{id}/appearances",
    params(("id" = Uuid, Path, description = "Character id")),
    responses(
        (status = 200, body = Vec<CharacterAppearanceView>),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Character not found"),
    ),
)]
pub async fn get_character_appearances<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Vec<CharacterAppearanceView>> {
    // AUTHZ-GATE: handler-internal season-scoped gate. The route is
    // `Authenticated` at the middleware (narrow exception to the block-scoped
    // `/characters/*` default) so the client's season-scoped membership mirror
    // is authoritative; the policy runs inside the handler. Fail closed: the
    // character lookup 404s unknown ids before the policy.
    let character = state.ports.character_repo().find_by_id(id).await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(character.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view this character's appearances"),
    )
    .await?;

    let appearances = state
        .ports
        .character_repo()
        .character_appearances(id)
        .await?;
    Ok((StatusCode::OK, Json(appearances)))
}

#[utoipa::path(
    get,
    path = "/characters",
    description = "Lists the characters of a season. Requires the season_id query parameter (400 otherwise).",
    params(ListParams),
    responses(
        (status = 200, body = Vec<CharacterView>),
        (status = 400, body = ProblemDetails, description = "Missing season_id query parameter"),
    )
)]
pub async fn list_characters<P: Ports>(
    State(state): State<AppState<P>>,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<CharacterView>> {
    let season_id = require_season(&params)?;
    let views = state
        .ports
        .character_repo()
        .list_by_season(
            season_id,
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/characters/{id}/measurements",
    request_body = UpdateMeasurementsRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
    )
)]
pub async fn update_measurements<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateMeasurementsRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_character(&state, id).await?);
    let cmd = UpdateMeasurements {
        id,
        measurements: req.measurements,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .character_commands()
        .update_measurements(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    patch,
    path = "/characters/{id}/contact",
    request_body = UpdateContactInfoRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Character not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn update_contact_info<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateContactInfoRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_character(&state, id).await?);
    let cmd = UpdateContactInfo {
        id,
        contact_info: req.contact_info,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .character_commands()
        .update_contact_info(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    patch,
    path = "/characters/{id}/category",
    request_body = UpdateCharacterCategoryRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Character not found"),
        (status = 409, body = ProblemDetails, description = "Stale version (concurrency.version-mismatch)"),
    ),
)]
pub async fn update_character_category<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateCharacterCategoryRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_character(&state, id).await?);
    let cmd = UpdateCharacterCategory {
        id,
        project_id,
        category: req.category,
        version: req.version,
    };
    let version = state
        .ports
        .character_commands()
        .update_category(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Piece handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/pieces",
    request_body = CreatePieceRequest,
    responses(
        (status = 201, description = "Piece created", body = IdVersionResponse),
        (status = 422, description = "Validation error", body = ProblemDetails),
    )
)]
pub async fn create_piece<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    active_block: ActiveBlock,
    Json(req): Json<CreatePieceRequest>,
) -> ApiResult<IdVersionResponse> {
    let id = Uuid::now_v7();
    let mut project_id_hint: Option<ProjectId> = None;
    let project_id = match req.season_id {
        Some(season_id) => {
            // AUTHZ-GATE: the route is gated only by block-membership
            // middleware, so the target season must be verified against the
            // caller's active block INSIDE the handler — otherwise a member
            // of block A could create a repertoire row for a season of
            // another block and expose it via season-scoped piece reads
            // (issue #453 CodeRabbit review). The active block's projection
            // is the authoritative block→season attribution; a cross-block
            // season is rejected as not-found (no scope oracle) before any
            // command is dispatched. The lookup is the API edge's legitimate
            // read-model consumption (AGENTS.md §1).
            let active_season = state
                .ports
                .block_repo()
                .find_by_id(active_block.0.0)
                .await?
                .season_id;
            if active_season != season_id {
                // Deliberately indistinguishable from an unknown season:
                // answering 404 (not 403) keeps the block scope a non-oracle.
                return Err(ApiError::Domain(DomainError::NotFound {
                    code: &SEASON_NOT_FOUND,
                    resource: "season",
                    id: season_id.0,
                }));
            }
            // Series audit metadata from the target season's projection —
            // only reached when the season passed the block-scope check.
            Some(
                state
                    .ports
                    .season_repo()
                    .find_by_id(season_id.0)
                    .await?
                    .project_id,
            )
        }
        None => None,
    };
    // AUTHZ-GATE (category season invariant): the aggregate cannot validate
    // cross-aggregate state, so the category's season membership is pre-checked
    // here — the handler is the only legitimate read-model consumer. The piece
    // is not created yet, so its repertoire is exactly the requested season.
    if let Some(category_id) = req.category_id {
        let category = state
            .ports
            .costume_category_repo()
            .find_by_id(category_id)
            .await?;
        if category.archived {
            return Err(ApiError::Domain(DomainError::Conflict {
                code: &COSTUME_CATEGORY_ARCHIVED,
                reason: "costume category is archived".into(),
            }));
        }
        let permitted = req.season_id.is_some_and(|s| s.0 == category.season_id.0);
        if !permitted {
            return Err(ApiError::Domain(DomainError::CategorySeasonMismatch {
                category_id,
            }));
        }
        // Audit metadata follows the category's season when no repertoire
        // season was requested (best-effort: never blocks the command).
        if project_id.is_none() {
            project_id_hint = state
                .ports
                .season_repo()
                .find_by_id(category.season_id.0)
                .await
                .ok()
                .map(|season| season.project_id);
        }
    }
    let cmd = CreatePiece {
        id,
        name: req.name,
        category_id: req.category_id.map(CostumeCategoryId),
        season_id: req.season_id,
        project_id: project_id.or(project_id_hint),
    };
    let (id, version) = PieceCommands::create(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        cmd,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/pieces/{id}",
    params(("id" = Uuid, Path, description = "Piece id")),
    responses((status = 200, body = PieceView), (status = 404, body = ProblemDetails))
)]
pub async fn get_piece<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
) -> ApiResult<PieceView> {
    let view = state.ports.piece_repo().find_by_id(id).await?;
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    get,
    path = "/pieces",
    description = "Lists the pieces of a season. Requires the season_id query parameter (400 otherwise).",
    params(ListParams),
    responses(
        (status = 200, body = Vec<PieceView>),
        (status = 400, body = ProblemDetails, description = "Missing season_id query parameter"),
    )
)]
pub async fn list_pieces<P: Ports>(
    State(state): State<AppState<P>>,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<PieceView>> {
    let season_id = require_season(&params)?;
    let views = state
        .ports
        .piece_repo()
        .list_by_season(
            season_id,
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/pieces/{id}/notes",
    request_body = UpdatePieceNotesRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
    )
)]
pub async fn update_piece_notes<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdatePieceNotesRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = project_id_for_piece(&state, id).await?;
    let cmd = UpdatePieceNotes {
        id,
        notes: req.notes,
        project_id,
        version: req.version,
    };
    let version = PieceCommands::update_notes(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        cmd,
    )
    .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    patch,
    path = "/pieces/{id}/name",
    params(("id" = Uuid, Path, description = "Piece id")),
    request_body = RenamePieceRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
        (status = 422, body = ProblemDetails, description = "Blank name"),
    )
)]
pub async fn rename_piece<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<RenamePieceRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = project_id_for_piece(&state, id).await?;
    let cmd = RenamePiece {
        id,
        name: req.name,
        project_id,
        version: req.version,
    };
    let version = PieceCommands::rename(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        cmd,
    )
    .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Piece detail handlers
// ---------------------------------------------------------------------------
#[utoipa::path(
    post,
    path = "/pieces/{id}/details",
    params(("id" = Uuid, Path, description = "Piece id")),
    request_body = AddPieceDetailRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Piece not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn add_piece_detail<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AddPieceDetailRequest>,
) -> ApiResult<AggregateVersion> {
    let version = state
        .ports
        .wardrobe_commands()
        .add_detail(
            current_user.sub.clone(),
            AddPieceDetail {
                id,
                // Details are pure description: the category lives on the
                // piece (`SetPieceCategory`), never on a detail.
                detail: PieceDetail {
                    id: req.detail.id,
                    subject: req.detail.subject,
                    text: req.detail.text,
                },
                project_id: project_id_for_piece(&state, id).await?,
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Replace an existing piece detail in place (issue #544).
///
/// The command carries the full detail, so the event is a snapshot: replay
/// needs no field-merge logic and the projector reuses its `DetailAdded`
/// upsert unchanged (no migration). An unknown `detail_id` is rejected by the
/// aggregate **before** any event is appended, so a typo can never create a
/// second detail.
#[utoipa::path(
    patch,
    path = "/pieces/{id}/details/{detail_id}",
    params(
        ("id" = Uuid, Path, description = "Piece id"),
        ("detail_id" = Uuid, Path, description = "Piece detail id")
    ),
    request_body = UpdatePieceDetailRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Caller holds no piece role in any season scope of the piece"),
        (status = 404, body = ProblemDetails, description = "Piece or detail not found"),
        (status = 409, body = ProblemDetails, description = "Version conflict"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
    ),
)]
pub async fn update_piece_detail<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, detail_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdatePieceDetailRequest>,
) -> ApiResult<AggregateVersion> {
    let piece = state.ports.piece_repo().find_by_id(id).await?;

    // AUTHZ-GATE: the route is classified by the middleware, but a piece
    // detail is season-scoped data — the caller must hold the piece role in
    // at least ONE season scope of the piece (character season ∪ repertoire,
    // ANY semantics). Issue #544; same seam as `set_piece_category` (#543).
    let _season_id = authorize_piece_scoped(
        &state,
        &piece,
        current_user.sub.clone(),
        "piece detail update requires a piece role in a season scope of the piece",
    )
    .await?;

    // The path parameter is the addressed detail; a body id that disagrees is
    // a client bug, not a second detail (the aggregate would otherwise create
    // or rewrite the wrong row).
    if req.detail.id != detail_id {
        return Err(ApiError::Validation(
            "detail.id in the body must match the detail_id path parameter",
        ));
    }

    let version = state
        .ports
        .wardrobe_commands()
        .update_detail(
            current_user.sub.clone(),
            UpdatePieceDetail {
                id,
                // Issue #543: details are pure description — no category on
                // the wire; the legacy `category_id` field stays on the event
                // payload only so old streams replay.
                detail: PieceDetail {
                    id: detail_id,
                    subject: req.detail.subject,
                    text: req.detail.text,
                },
                // Audit metadata, resolved here at the edge (the only
                // legitimate read-model consumer — CQRS boundary).
                project_id: project_id_for_piece(&state, id).await?,
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Remove a piece detail (issue #544).
///
/// `RemovePieceDetail` was fully implemented but unreachable before this route
/// existed; a detail was permanent once added. The body is a `VersionRequest`
/// — the echo of the **piece** aggregate's version, the same fence every
/// other piece write uses.
#[utoipa::path(
    delete,
    path = "/pieces/{id}/details/{detail_id}",
    params(
        ("id" = Uuid, Path, description = "Piece id"),
        ("detail_id" = Uuid, Path, description = "Piece detail id")
    ),
    request_body = VersionRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Caller holds no piece role in any season scope of the piece"),
        (status = 404, body = ProblemDetails, description = "Piece or detail not found"),
        (status = 409, body = ProblemDetails, description = "Version conflict"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
    ),
)]
pub async fn remove_piece_detail<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, detail_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let piece = state.ports.piece_repo().find_by_id(id).await?;

    // AUTHZ-GATE: identical seam to `update_piece_detail` — a detail delete
    // is a privileged, season-scoped write that the middleware's membership
    // check cannot scope. Issue #544.
    let _season_id = authorize_piece_scoped(
        &state,
        &piece,
        current_user.sub.clone(),
        "piece detail delete requires a piece role in a season scope of the piece",
    )
    .await?;

    let version = state
        .ports
        .wardrobe_commands()
        .remove_detail(
            current_user.sub.clone(),
            RemovePieceDetail {
                id,
                detail_id,
                // Audit metadata resolved at the edge, never re-queried by the
                // adapter (CQRS boundary).
                project_id: project_id_for_piece(&state, id).await?,
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    post,
    path = "/pieces/{id}/category",
    params(("id" = Uuid, Path, description = "Piece id")),
    request_body = SetPieceCategoryRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Piece or category not found"),
        (status = 409, body = ProblemDetails, description = "Archived category or category from a foreign season"),
        (status = 403, body = ProblemDetails, description = "Caller holds no piece role in any season scope of the piece"),
    ),
)]
/// Set (or clear) the piece's single category (issue #543).
///
/// API-edge pre-check for the cross-aggregate season invariant (doctrine,
/// AGENTS.md §1): `category.season_id ∈ (repertoire_seasons(piece) ∪
/// season(character))`. The command is dispatched only after the pre-check;
/// the projector resolves `category_name` best-effort and cannot fail.
pub async fn set_piece_category<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<SetPieceCategoryRequest>,
) -> ApiResult<AggregateVersion> {
    let piece = state.ports.piece_repo().find_by_id(id).await?;

    // AUTHZ-GATE: the route is classified `BlockMember` (middleware), but the
    // piece write acts on season-scoped data, so the caller must hold the
    // piece role in at least ONE season scope of the piece (character
    // season ∪ repertoire, ANY semantics as for the photo handlers, #532).
    // Issue #543; same seam as `authorize_piece_scoped`.
    authorize_piece_scoped(
        &state,
        &piece,
        current_user.sub.clone(),
        "piece category write requires a piece role in a season scope of the piece",
    )
    .await?;

    let category_id = req.category_id.map(CostumeCategoryId);
    if let Some(category_id) = category_id {
        // Pre-check 1: category exists (archived or not — 404 on a miss).
        let category = state
            .ports
            .costume_category_repo()
            .find_by_id(category_id.0)
            .await?;
        // Pre-check 2: not archived (409 piece-category.archived).
        if category.archived {
            return Err(ApiError::Domain(DomainError::Conflict {
                code: &COSTUME_CATEGORY_ARCHIVED,
                reason: format!("piece category {category_id} is archived"),
            }));
        }
        // Pre-check 3: the category's season must be in the piece's
        // permitted set (409 piece-category.season-mismatch).
        let scopes = piece_season_scopes(&state, &piece).await;
        if !scopes.contains(&category.season_id) {
            return Err(ApiError::Domain(DomainError::CategorySeasonMismatch {
                category_id: category_id.0,
            }));
        }
        // Audit metadata from the category's season projection.
        let project_id = Some(
            state
                .ports
                .season_repo()
                .find_by_id(category.season_id.0)
                .await?
                .project_id,
        );
        let version = state
            .ports
            .wardrobe_commands()
            .set_category(
                current_user.sub.clone(),
                SetPieceCategory {
                    id,
                    category_id: Some(category_id),
                    project_id,
                    version: req.version,
                },
            )
            .await?;
        return Ok((StatusCode::OK, Json(version)));
    }

    // Clearing (`category_id: None`): audit metadata from the piece
    // projection (best-effort, never blocks).
    let project_id = project_id_for_piece(&state, id).await?;
    let version = state
        .ports
        .wardrobe_commands()
        .set_category(
            current_user.sub.clone(),
            SetPieceCategory {
                id,
                category_id: None,
                project_id,
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Add a piece to a season's repertoire (issue #534).
///
/// API-edge pre-checks for the cross-aggregate target-season state (the
/// aggregate cannot validate it): the season must exist (404
/// `season.not-found`) and must not be archived (409 `season.archived`,
/// #533 terminal-state semantics — an archived season rejects all further
/// mutations). The command itself is a state-based idempotent no-op when
/// the season is already in the repertoire (no event, unchanged version).
#[utoipa::path(
    post,
    path = "/pieces/{id}/seasons",
    params(("id" = Uuid, Path, description = "Piece id")),
    request_body = AddPieceToSeasonRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Caller holds no active piece role in the target season or in any current season scope of the piece"),
        (status = 404, body = ProblemDetails, description = "Piece or season not found"),
        (status = 409, body = ProblemDetails, description = "Target season is archived or version conflict"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
    ),
)]
pub async fn add_piece_to_season<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AddPieceToSeasonRequest>,
) -> ApiResult<AggregateVersion> {
    // The piece must exist and be UNDER THE CALLER'S CONTROL before it can
    // be extended (CodeRabbit review): without the piece-scope gate a
    // caller holding a piece role in season B could pull a piece whose
    // scopes live entirely in season A into B's repertoire — and B then
    // becomes one of the piece's authorization scopes, opening the
    // any-scope gates (photos, details, category) with the caller's B role.
    // A piece with no scope at all answers 422, exactly like every other
    // `authorize_piece_scoped` consumer.
    let piece = state.ports.piece_repo().find_by_id(id).await?;

    // AUTHZ-GATE (piece scope, ANY semantics): the caller must hold an
    // active piece role in at least ONE current scope of the piece
    // (character season ∪ repertoire). Lookup failures propagate as a
    // server error — never as an empty scope set (issue #537).
    authorize_piece_scoped(
        &state,
        &piece,
        current_user.sub.clone(),
        "piece repertoire add requires a piece role in a season scope of the piece",
    )
    .await?;

    let season = state.ports.season_repo().find_by_id(req.season_id).await?;

    // AUTHZ-GATE (target season): the mutation acts on the **target**
    // season's repertoire, so the caller must hold an active piece-dept
    // role in that season — the existing predicate, no new
    // ADR-035-B2-disallowed `*_in_season` variant. Handler-internal because
    // repertoire routes sit under the `/pieces` prefix, whose middleware
    // classification cannot scope a specific target season.
    match state
        .ports
        .membership_repo()
        .has_active_costume_role_in_season(SeasonId::from_uuid(season.id), current_user.sub.clone())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(ApiError::Forbidden(
                "no active piece-dept role in the target season",
            ));
        }
        Err(e) => return Err(e.into()),
    }

    // Pre-check: the target season is terminal (#533) — further mutations
    // rejected, including repertoire additions.
    if season.archived {
        return Err(ApiError::Domain(DomainError::Conflict {
            code: &SEASON_ARCHIVED,
            reason: format!("season {} is archived", season.id),
        }));
    }

    let version = state
        .ports
        .wardrobe_commands()
        .add_to_season(
            current_user.sub.clone(),
            AddPieceToSeason {
                id,
                season_id: SeasonId::from_uuid(season.id),
                // Audit metadata from the target season's projection (the
                // only legitimate read-model consumer — CQRS boundary).
                project_id: Some(season.project_id),
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Remove a piece from a season's repertoire (issue #534).
///
/// Idempotent mirror of [`add_piece_to_season`]: a season that is not in
/// the repertoire is a no-op success with the unchanged version. Same
/// pre-checks: season exists (404), not archived (409 `season.archived`).
/// An empty repertoire is legitimate — the authz scope then falls back to
/// the character's season.
#[utoipa::path(
    delete,
    path = "/pieces/{id}/seasons/{season_id}",
    params(
        ("id" = Uuid, Path, description = "Piece id"),
        ("season_id" = Uuid, Path, description = "Season id")
    ),
    request_body = VersionRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Caller holds no active piece role in the target season"),
        (status = 404, body = ProblemDetails, description = "Piece or season not found"),
        (status = 409, body = ProblemDetails, description = "Target season is archived or version conflict"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
    ),
)]
pub async fn remove_piece_from_season<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, season_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    // No piece existence pre-fetch: the aggregate load below answers an
    // unknown piece with 404 `piece.not-found` — the authz gate keys on
    // the target season, not on the piece.
    let season = state.ports.season_repo().find_by_id(season_id).await?;

    // AUTHZ-GATE: identical seam to `add_piece_to_season` — the mutation
    // acts on the target season's repertoire, so the piece role is
    // required in that season. Handler-internal (repertoire routes sit
    // under `/pieces`).
    match state
        .ports
        .membership_repo()
        .has_active_costume_role_in_season(SeasonId::from_uuid(season.id), current_user.sub.clone())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Err(ApiError::Forbidden(
                "no active piece-dept role in the target season",
            ));
        }
        Err(e) => return Err(e.into()),
    }

    if season.archived {
        return Err(ApiError::Domain(DomainError::Conflict {
            code: &SEASON_ARCHIVED,
            reason: format!("season {} is archived", season.id),
        }));
    }

    let version = state
        .ports
        .wardrobe_commands()
        .remove_from_season(
            current_user.sub.clone(),
            RemovePieceFromSeason {
                id,
                season_id: SeasonId::from_uuid(season.id),
                project_id: Some(season.project_id),
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// CostumeCategory handlers (season-scoped vocabulary)
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/seasons/{season_id}/costume-categories",
    params(("season_id" = SeasonId, Path, description = "Season id")),
    request_body = CreateCostumeCategoryRequest,
    responses(
        (status = 201, description = "Piece category created", body = IdVersionResponse),
        (status = 404, body = ProblemDetails, description = "Season not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn create_costume_category<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(season_id): Path<SeasonId>,
    Json(req): Json<CreateCostumeCategoryRequest>,
) -> ApiResult<IdVersionResponse> {
    let id = Uuid::now_v7();
    let project_id = Some(
        state
            .ports
            .season_repo()
            .find_by_id(season_id.0)
            .await?
            .project_id,
    );
    let cmd = CreateCostumeCategory {
        id,
        season_id,
        project_id,
        name: req.name,
        order_key: req.order_key,
    };
    let (id, version) = state
        .ports
        .costume_category_commands()
        .create(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/seasons/{season_id}/costume-categories",
    params(("season_id" = SeasonId, Path, description = "Season id")),
    responses(
        (status = 200, body = Vec<CostumeCategoryView>),
        (status = 404, body = ProblemDetails, description = "Season not found"),
    ),
)]
pub async fn list_costume_categories<P: Ports>(
    State(state): State<AppState<P>>,
    Path(season_id): Path<SeasonId>,
) -> ApiResult<Vec<CostumeCategoryView>> {
    let views = state
        .ports
        .costume_category_repo()
        .list_by_season(season_id)
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/costume-categories/{id}",
    params(("id" = Uuid, Path, description = "Piece category id")),
    request_body = UpdateCostumeCategoryRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 422, body = ProblemDetails, description = "No update field provided"),
        (status = 409, body = ProblemDetails),
    ),
)]
pub async fn update_costume_category<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateCostumeCategoryRequest>,
) -> ApiResult<AggregateVersion> {
    let actor = current_user.sub.clone();
    let project_id = Some(project_id_for_costume_category(&state, id).await?);
    let cmds = state.ports.costume_category_commands();
    if let Some(name) = req.name {
        let version = cmds
            .rename(
                actor.clone(),
                RenameCostumeCategory {
                    id,
                    name,
                    project_id,
                    version: req.version,
                },
            )
            .await?;
        return Ok((StatusCode::OK, Json(version)));
    }
    if let Some(order_key) = req.order_key {
        let version = cmds
            .reorder(
                actor,
                ReorderCostumeCategory {
                    id,
                    order_key,
                    project_id,
                    version: req.version,
                },
            )
            .await?;
        return Ok((StatusCode::OK, Json(version)));
    }
    Err(ApiError::Validation(
        "no update field provided (name or order_key)",
    ))
}

#[utoipa::path(
    post,
    path = "/costume-categories/{id}/archive",
    params(("id" = Uuid, Path, description = "Piece category id")),
    request_body = VersionRequest,
    responses((status = 200, body = AggregateVersion), (status = 409, body = ProblemDetails)),
)]
pub async fn archive_costume_category<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(project_id_for_costume_category(&state, id).await?);
    let version = state
        .ports
        .costume_category_commands()
        .archive(
            current_user.sub.clone(),
            ArchiveCostumeCategory {
                id,
                project_id,
                version: req.version,
            },
        )
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Invite a user to the block with a proposed role (pending until accepted).
///
/// Gated `BlockMember`: the caller must be an active member of the active
/// block (see `authorize_middleware`). The actor is the authenticated caller.
#[utoipa::path(
    post,
    path = "/blocks/{id}/members",
    params(("id" = Uuid, Path, description = "Block id")),
    request_body = InviteMemberRequest,
    responses(
        (status = 204, description = "Invitation created (pending until the invitee accepts)"),
        (status = 400, body = ProblemDetails, description = "Invalid request (e.g., malformed user_id)"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block (X-Active-Block header)"),
        (status = 409, body = ProblemDetails, description = "Conflicting state (e.g., user is already a member)"),
    ),
)]
pub async fn invite_member<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<InviteMemberRequest>,
) -> ApiResult<()> {
    // AUTHZ-GATE: ops escalation guard (issue #409) — the deployment-scoped
    // `ops_admin` role may only be granted by an existing ops holder (active
    // ops membership in any block or the OPS_ADMIN_SUBS bootstrap allowlist);
    // block-scoped piece roles can never self-escalate into ops.
    if req.role == Role::OpsAdmin {
        match state
            .authorization_policy
            .authorize_ops(&current_user.sub)
            .await
        {
            Ok(PolicyDecision::Allow) => {}
            Ok(PolicyDecision::Deny) | Err(_) => {
                return Err(ApiError::Forbidden("not authorized to grant the ops role"));
            }
        }
    }
    let project_id = state.ports.block_repo().find_by_id(id).await?.project_id;
    let cmd = InviteMember {
        block_id: BlockId::from_uuid(id),
        project_id,
        user_id: UserId::from_sub(req.user_id),
        role: req.role,
    };
    state
        .ports
        .membership_commands()
        .invite(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Accept a pending invitation for the authenticated caller.
///
/// Self-service: the invitee proves who they are via OIDC and the command
/// binds `user_id` to the authenticated `sub`, so a caller can only accept
/// their own invitation. Gated `Authenticated` (not `BlockMember`) because the
/// invitee is not yet an active member; the domain command enforces that a
/// pending invitation exists for this block.
#[utoipa::path(
    post,
    path = "/blocks/{id}/members/accept",
    params(("id" = Uuid, Path, description = "Block id")),
    responses(
        (status = 204, description = "Invitation accepted; caller is now an active member"),
        (status = 409, body = ProblemDetails, description = "No pending invitation for the caller in this block"),
        (status = 403, body = ProblemDetails, description = "Unauthorized"),
    ),
)]
pub async fn accept_invitation<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<()> {
    let project_id = state.ports.block_repo().find_by_id(id).await?.project_id;
    let cmd = AcceptInvitation {
        block_id: BlockId::from_uuid(id),
        project_id,
        user_id: current_user.sub.clone(),
    };
    state
        .ports
        .membership_commands()
        .accept_invitation(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Change an active member's role (prior role replaced).
///
/// Gated `BlockMember`: the caller must be an active member. The targeted
/// `user_id` is taken from the path.
#[utoipa::path(
    post,
    path = "/blocks/{id}/members/{user_id}/role",
    params(("id" = Uuid, Path, description = "Block id"), ("user_id" = String, Path, description = "OIDC sub of the member")),
    request_body = GrantRoleRequest,
    responses(
        (status = 204, description = "Role updated"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block"),
        (status = 404, body = ProblemDetails, description = "Target user is not a member of the block"),
    ),
)]
pub async fn grant_role<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, user_id)): Path<(Uuid, String)>,
    Json(req): Json<GrantRoleRequest>,
) -> ApiResult<()> {
    // AUTHZ-GATE: ops escalation/demotion guard (issue #409, CodeRabbit
    // review) — ops access is required BOTH to grant `ops_admin` and to
    // change the role of a member who currently holds `ops_admin` (a regular
    // block member must not be able to demote or shadow-replace an ops
    // holder). The target lookup is the API edge's legitimate read-model
    // consumption (AGENTS.md §1).
    let target_role = state
        .ports
        .membership_repo()
        .find(BlockId::from_uuid(id), UserId::from_sub(user_id.clone()))
        .await?;
    let touches_ops =
        req.role == Role::OpsAdmin || target_role.is_some_and(|m| m.role == Role::OpsAdmin);
    if touches_ops {
        match state
            .authorization_policy
            .authorize_ops(&current_user.sub)
            .await
        {
            Ok(PolicyDecision::Allow) => {}
            Ok(PolicyDecision::Deny) | Err(_) => {
                return Err(ApiError::Forbidden(
                    "not authorized to change ops role assignments",
                ));
            }
        }
    }
    let project_id = state.ports.block_repo().find_by_id(id).await?.project_id;
    let cmd = GrantRole {
        block_id: BlockId::from_uuid(id),
        project_id,
        user_id: UserId::from_sub(user_id),
        role: req.role,
    };
    state
        .ports
        .membership_commands()
        .grant_role(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Remove an active member from the block.
///
/// Gated `BlockMember`: the caller must be an active member. The targeted
/// `user_id` is taken from the path.
#[utoipa::path(
    delete,
    path = "/blocks/{id}/members/{user_id}",
    params(("id" = Uuid, Path, description = "Block id"), ("user_id" = String, Path, description = "OIDC sub of the member to remove")),
    responses(
        (status = 204, description = "Member removed"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block"),
        (status = 404, body = ProblemDetails, description = "Target user is not a member of the block"),
    ),
)]
pub async fn remove_member<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, user_id)): Path<(Uuid, String)>,
) -> ApiResult<()> {
    // AUTHZ-GATE: ops protection guard (issue #409, CodeRabbit review) —
    // removing an `ops_admin` holder requires ops access; a regular block
    // member must not be able to strip the deployment's ops capability by
    // deleting the membership row. Read-model lookup at the API edge (the
    // legitimate CQRS consumer).
    let target = state
        .ports
        .membership_repo()
        .find(BlockId::from_uuid(id), UserId::from_sub(user_id.clone()))
        .await?;
    if target.is_some_and(|m| m.role == Role::OpsAdmin) {
        match state
            .authorization_policy
            .authorize_ops(&current_user.sub)
            .await
        {
            Ok(PolicyDecision::Allow) => {}
            Ok(PolicyDecision::Deny) | Err(_) => {
                return Err(ApiError::Forbidden(
                    "not authorized to remove an ops role holder",
                ));
            }
        }
    }
    let project_id = state.ports.block_repo().find_by_id(id).await?.project_id;
    let cmd = RemoveMember {
        block_id: BlockId::from_uuid(id),
        project_id,
        user_id: UserId::from_sub(user_id),
    };
    state
        .ports
        .membership_commands()
        .remove_member(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Leave the block (self-service). The authenticated caller removes
/// themselves; the actor is supplied as command metadata by the adapter.
///
/// Gated `BlockMember`: only an active member can leave.
#[utoipa::path(
    post,
    path = "/blocks/{id}/members/leave",
    params(("id" = Uuid, Path, description = "Block id")),
    responses(
        (status = 204, description = "Caller left the block"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block"),
    ),
)]
pub async fn leave_block<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<()> {
    let project_id = state.ports.block_repo().find_by_id(id).await?.project_id;
    let cmd = LeaveBlock {
        block_id: BlockId::from_uuid(id),
        project_id,
    };
    state
        .ports
        .membership_commands()
        .leave_block(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// List the members of a block (paginated).
///
/// Gated `BlockMember`: the caller must be an active member of the block.
#[utoipa::path(
    get,
    path = "/blocks/{id}/members",
    params(("id" = Uuid, Path, description = "Block id"), ListParams),
    responses(
        (status = 200, body = Vec<MembershipView>, description = "Members of the block (active and pending)"),
        (status = 400, body = ProblemDetails, description = "Missing or malformed X-Active-Block header"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block"),
    ),
)]
pub async fn list_members<P: Ports>(
    State(state): State<AppState<P>>,
    Path(id): Path<Uuid>,
    Query(params): Query<ListParams>,
) -> ApiResult<Vec<MembershipView>> {
    let views = state
        .ports
        .membership_repo()
        .list_by_block(
            BlockId::from_uuid(id),
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

/// Fetch a single membership (a block member's role and state).
///
/// Gated `BlockMember`: the caller must be an active member of the block.
#[utoipa::path(
    get,
    path = "/blocks/{id}/members/{user_id}",
    params(("id" = Uuid, Path, description = "Block id"), ("user_id" = String, Path, description = "OIDC sub of the member")),
    responses(
        (status = 200, body = MembershipView, description = "Membership of the user in the block"),
        (status = 400, body = ProblemDetails, description = "Missing or malformed X-Active-Block header"),
        (status = 403, body = ProblemDetails, description = "Caller is not an active member of the active block"),
        (status = 404, body = ProblemDetails, description = "Membership not found"),
    ),
)]
pub async fn get_member<P: Ports>(
    State(state): State<AppState<P>>,
    Path((id, user_id)): Path<(Uuid, String)>,
) -> ApiResult<MembershipView> {
    let view = state
        .ports
        .membership_repo()
        .find(BlockId::from_uuid(id), UserId::from_sub(user_id))
        .await?;
    match view {
        Some(v) => Ok((StatusCode::OK, Json(v))),
        None => Err(ApiError::Domain(DomainError::NotFound {
            code: &MEMBERSHIP_NOT_FOUND,
            resource: "membership",
            id: Uuid::nil(),
        })),
    }
}

/// Compensating delete for a photo whose bytes already reached storage but whose
/// metadata/link command was then refused (CR-001).
///
/// The bytes are written *before* the `UploadPhoto`/`Link*Photo` dispatch, so a
/// refused command (e.g. a version conflict on the link) would otherwise leave an
/// orphan object that the `PhotoGcSweep` cannot reclaim — the sweep only deletes
/// ids the `projection_photo` does not know, and this id *is* known.
///
/// Awaited inline (never `tokio::spawn`ed) so the object is gone before the
/// handler answers; a previous `.inspect_err(|_| drop(...))` dropped the future
/// before its first poll and was a silent no-op. Best-effort by design: a failing
/// compensation is logged and **never** displaces the original error, and this
/// helper returns nothing. The GC sweep stays the crash backstop for a handler
/// that dies between `store` and this call.
async fn compensate_stored_photo_bytes<P: Ports>(state: &AppState<P>, photo_id: PhotoId) {
    if let Err(error) = state.ports.photo_storage().delete_all(photo_id).await {
        tracing::warn!(
            %error,
            %photo_id,
            "compensating photo-byte delete failed; PhotoGcSweep will reconcile the orphan"
        );
    }
}

/// Upload a photo and link it to a piece.
///
/// The request body is raw image bytes; the `Content-Type` header MUST be one of
/// `image/jpeg`, `image/png`, or `image/webp`. HEIC/HEIF is rejected with 415.
/// The file size MUST NOT exceed `PHOTO_MAX_SIZE_MB` (default 20 MB).
/// Authorization is checked per-request via season-scoped membership.
#[utoipa::path(
    post,
    path = "/pieces/{piece_id}/photos",
    params(("piece_id" = Uuid, Path, description = "Piece id")),
    request_body(content = String, description = "Raw image bytes (JPEG/PNG/WebP)",
        content_type = "image/jpeg"),
    responses(
        (status = 201, description = "Photo uploaded", body = PhotoView),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 413, body = ProblemDetails, description = "Payload too large"),
        (status = 415, body = ProblemDetails, description = "Unsupported media type"),
    ),
)]
pub async fn upload_piece_photo<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(piece_id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<PhotoView> {
    // Validate content-type.
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    if !matches!(
        content_type.as_str(),
        "image/jpeg" | "image/png" | "image/webp"
    ) {
        if content_type == "image/heic" || content_type == "image/heif" {
            return Err(ApiError::UnsupportedMediaType(
                "HEIC/HEIF not supported. Convert to JPEG before upload.",
            ));
        }
        return Err(ApiError::UnsupportedMediaType(
            "unsupported photo content type; accepted: image/jpeg, image/png, image/webp",
        ));
    }

    // Enforce size cap.
    let max_size_mb: usize = std::env::var("PHOTO_MAX_SIZE_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let max_bytes = max_size_mb * 1024 * 1024;
    if body.len() > max_bytes {
        return Err(ApiError::PayloadTooLarge(
            "uploaded file exceeds the configured size limit",
        ));
    }

    // Fetch the piece to resolve its owning series for authorization.
    let piece = state.ports.piece_repo().find_by_id(piece_id).await?;

    // AUTHZ-GATE: authorize_piece_in_project — handler-internal auth gate
    // (see AGENTS.md). Since issue #535 (ADR-035 B2/S2) the photo policy is
    // **series-scoped**: a piece-dept role in any active block of the
    // piece's owning series authorizes the upload (deliberate boundary
    // widening, documented in the security architecture). An unassigned
    // piece reachable via its repertoire is allowed; a piece with no
    // resolvable container answers 422 `piece.container-unresolved`. The
    // gate returns the resolved series so the commands below reuse ONE
    // resolution for their audit metadata (no second best-effort walk).
    let project_id = authorize_piece_in_project(
        &state,
        &piece,
        current_user.sub.clone(),
        "not authorized to upload photos in this series",
    )
    .await?;

    // Generate a new photo_id (UUIDv7).
    let photo_id = PhotoId::new();
    let size_bytes = body.len() as u64;

    // Store the original bytes in Garage.
    state
        .ports
        .photo_storage()
        .store(
            photo_id,
            PhotoVariant::Original,
            body.to_vec(),
            content_type.clone(),
        )
        .await?;

    // Dispatch UploadPhoto command; the returned version is the only
    // read-side echo needed to build the response (issue #514).
    let photo_uploaded = state
        .ports
        .photo_commands()
        .upload(
            current_user.sub.clone(),
            UploadPhotoCmd {
                id: photo_id,
                content_type: content_type.clone(),
                size_bytes,
                binding: PhotoBinding::Piece { piece_id },
                project_id: Some(project_id),
            },
        )
        .await;
    let photo_version = match photo_uploaded {
        Ok(version) => version,
        Err(error) => {
            // The bytes are stored but no photo exists: drop them inline, then
            // answer the command's own error (CR-001).
            compensate_stored_photo_bytes(&state, photo_id).await;
            return Err(error.into());
        }
    };

    // Dispatch LinkPiecePhoto command on the piece aggregate.
    let version = piece.version;
    let linked = PieceCommands::link_photo(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        LinkPiecePhoto {
            id: piece_id,
            photo_id: photo_id.0,
            project_id: Some(project_id),
            version,
        },
    )
    .await;
    if let Err(error) = linked {
        // The photo exists (so the GC would keep its bytes) but the piece
        // refused the link — e.g. a stale version. Drop the object inline and
        // keep the refusal as the response (CR-001).
        compensate_stored_photo_bytes(&state, photo_id).await;
        return Err(error.into());
    }

    // Build the 201 response from the dispatch/command output instead of
    // reading the freshly written photo back from the projection: the photo
    // projector may not have indexed it yet, and a synchronous
    // `photo_repo().find_by_id` read-back turns a successful write into a
    // spurious 404 (issue #514). The view is fully determinable here — at
    // upload time all three variants are `Pending` by contract (the thumbnail
    // saga has not run yet) and EXIF stripping has not happened — so no
    // photo-projection read-back is needed.
    let view = PhotoView {
        id: photo_id,
        content_type,
        size_bytes,
        variants: vec![
            PhotoVariantView {
                kind: PhotoVariant::Original,
                status: VariantStatus::Pending,
                size_bytes,
            },
            PhotoVariantView {
                kind: PhotoVariant::Thumb,
                status: VariantStatus::Pending,
                size_bytes: 0,
            },
            PhotoVariantView {
                kind: PhotoVariant::Medium,
                status: VariantStatus::Pending,
                size_bytes: 0,
            },
        ],
        exif_stripped_at: None,
        binding: PhotoBinding::Piece { piece_id },
        version: photo_version,
    };

    Ok((StatusCode::CREATED, Json(view)))
}

/// OpenAPI documentation type for the piece-photo byte response.
//
/// The handler returns `Vec<u8>`; utoipa would otherwise document that as
/// `array of integer`, which the OpenAPI generator turns into a
/// `BuiltList<int>` that the Dart client tries to JSON-deserialize — and the
/// response body is raw JPEG/PNG/WebP bytes, not JSON. Modeling the response
/// as `type: string, format: binary` makes the generator return the raw
/// bytes as `List<int>` without deserialization, which is what callers need.
/// utoipa 5 has no built-in `Vec<u8>` -> binary mapping, so the schema is
/// built by hand here.
struct PiecePhotoBytes;

impl utoipa::PartialSchema for PiecePhotoBytes {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::Schema> {
        utoipa::openapi::RefOr::T(utoipa::openapi::Schema::Object(
            utoipa::openapi::schema::ObjectBuilder::new()
                .schema_type(utoipa::openapi::schema::SchemaType::Type(
                    utoipa::openapi::schema::Type::String,
                ))
                .format(Some(utoipa::openapi::SchemaFormat::KnownFormat(
                    utoipa::openapi::KnownFormat::Binary,
                )))
                .description(Some("Raw piece photo variant bytes (JPEG/PNG/WebP)."))
                .build(),
        ))
    }
}

impl utoipa::ToSchema for PiecePhotoBytes {}

/// Download photo bytes (proxy download with per-request authorization).
///
/// Authorization is checked on every request via season-scoped membership.
/// The response includes `Cache-Control: private, max-age=300`.
#[utoipa::path(
    get,
    path = "/pieces/{piece_id}/photos/{photo_id}/bytes",
    params(
        ("piece_id" = Uuid, Path, description = "Piece id"),
        ("photo_id" = Uuid, Path, description = "Photo id"),
        ("variant" = String, Query, description = "Variant: original, thumb, or medium"),
    ),
    responses(
        (status = 200, description = "Photo bytes", body = inline(PiecePhotoBytes), content_type = "image/jpeg"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Photo or piece not found"),
    ),
)]
pub async fn get_piece_photo_bytes<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((piece_id, photo_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<PhotoBytesQuery>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), ApiError> {
    // Fetch the piece to resolve its owning series for authorization.
    let piece = state.ports.piece_repo().find_by_id(piece_id).await?;

    // AUTHZ-GATE: authorize_piece_in_project — handler-internal auth gate
    // (see AGENTS.md). Series-scoped photo policy as of issue #535
    // (ADR-035 B2/S2) — same seam as upload/delete.
    authorize_piece_in_project(
        &state,
        &piece,
        current_user.sub.clone(),
        "not authorized to download photos in this series",
    )
    .await?;

    // Resolve variant.
    let variant = match query.variant.as_deref().unwrap_or("original") {
        "thumb" => PhotoVariant::Thumb,
        "medium" => PhotoVariant::Medium,
        _ => PhotoVariant::Original,
    };

    // Fetch bytes from Garage.
    let photo_bytes = state
        .ports
        .photo_storage()
        .fetch(PhotoId::from_uuid(photo_id), variant)
        .await?;

    // Build response headers for streaming.
    let mut headers = axum::http::HeaderMap::new();
    let content_type_header = photo_bytes
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "invalid content-type in photo metadata");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_header);
    let content_length_header = photo_bytes
        .size_bytes
        .to_string()
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "invalid content-length in photo metadata");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_LENGTH, content_length_header);
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        #[expect(clippy::expect_used, reason = "hardcoded safe header literal")]
        "private, max-age=300"
            .parse()
            .expect("hardcoded safe header value"),
    );
    if let Some(ref etag) = photo_bytes.etag {
        let etag_header = etag.parse::<axum::http::HeaderValue>().map_err(|e| {
            tracing::error!(error = %e, "invalid etag in photo metadata");
            ApiError::Internal
        })?;
        headers.insert(axum::http::header::ETAG, etag_header);
    }

    Ok((StatusCode::OK, headers, photo_bytes.bytes))
}

/// Unlink a photo from a piece (deletion saga handles refcount + bytes cleanup).
///
/// Authorization is checked per-request via season-scoped membership.
/// The photo bytes are only deleted when the refcount reaches zero.
#[utoipa::path(
    delete,
    path = "/pieces/{piece_id}/photos/{photo_id}",
    params(
        ("piece_id" = Uuid, Path, description = "Piece id"),
        ("photo_id" = Uuid, Path, description = "Photo id"),
    ),
    responses(
        (status = 204, description = "Photo unlinked"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Piece not found"),
    ),
)]
pub async fn delete_piece_photo<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((piece_id, photo_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<()> {
    // Fetch the piece to resolve its owning series for authorization.
    let piece = state.ports.piece_repo().find_by_id(piece_id).await?;

    // AUTHZ-GATE: authorize_piece_in_project — handler-internal auth gate
    // (see AGENTS.md). Series-scoped photo policy as of issue #535
    // (ADR-035 B2/S2) — same seam as upload/bytes. The resolved series is
    // reused as the command's audit metadata.
    let project_id = authorize_piece_in_project(
        &state,
        &piece,
        current_user.sub.clone(),
        "not authorized to delete photos in this series",
    )
    .await?;

    // Dispatch UnlinkPiecePhoto on the piece aggregate.
    PieceCommands::unlink_photo(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        UnlinkPiecePhoto {
            id: piece_id,
            photo_id,
            project_id: Some(project_id),
            version: piece.version,
        },
    )
    .await?;

    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Query parameters for the photo bytes endpoint.
#[derive(Debug, Clone, Deserialize, Serialize, IntoParams, ToSchema)]
pub struct PhotoBytesQuery {
    /// Variant: "original", "thumb", or "medium". Defaults to "original".
    pub variant: Option<String>,
}

// ---------------------------------------------------------------------------
// Outfit photo handlers (fitting photos; shared with the outfit's pieces)
// ---------------------------------------------------------------------------

/// Upload a fitting photo for an outfit.
///
/// The photo is bound to the **outfit** (`PhotoBinding::Outfit`); the read model
/// surfaces it on every piece of the outfit as well (a garment is usually
/// photographed as part of a look). Authorization resolves the outfit's
/// character season inside the handler (`// AUTHZ-GATE:`).
#[utoipa::path(
    post,
    path = "/outfits/{outfit_id}/photos",
    params(("outfit_id" = Uuid, Path, description = "Outfit id")),
    request_body(content = String, description = "Raw image bytes (JPEG/PNG/WebP)",
        content_type = "image/jpeg"),
    responses(
        (status = 201, description = "Photo uploaded", body = PhotoView),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 409, description = "Season archived", body = ProblemDetails),
        (status = 413, body = ProblemDetails, description = "Payload too large"),
        (status = 415, body = ProblemDetails, description = "Unsupported media type"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
    )
)]
pub async fn upload_outfit_photo<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(outfit_id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<PhotoView> {
    let content_type = validate_photo_content_type_and_size(&headers, body.len())?;

    let outfit = state.ports.outfit_repo().find_by_id(outfit_id).await?;
    // AUTHZ-GATE: the outfit's scope is its character's season. The gate also
    // refuses an archived season and returns it, so `project_id` costs no
    // second roundtrip.
    let season = authorize_outfit_mutation(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to upload photos in this season",
    )
    .await?;
    let project_id = Some(season.project_id);

    let photo_id = PhotoId::new();
    let size_bytes = body.len() as u64;
    state
        .ports
        .photo_storage()
        .store(
            photo_id,
            PhotoVariant::Original,
            body.to_vec(),
            content_type.clone(),
        )
        .await?;

    let binding = PhotoBinding::Outfit { outfit_id };
    let photo_uploaded = state
        .ports
        .photo_commands()
        .upload(
            current_user.sub.clone(),
            UploadPhotoCmd {
                id: photo_id,
                content_type: content_type.clone(),
                size_bytes,
                binding: binding.clone(),
                project_id,
            },
        )
        .await;
    let photo_version = match photo_uploaded {
        Ok(version) => version,
        Err(error) => {
            // Same compensation as the piece path (CR-001).
            compensate_stored_photo_bytes(&state, photo_id).await;
            return Err(error.into());
        }
    };

    // Link to the outfit (the piece side is surfaced by the read model, so no
    // per-piece write is needed — a piece always shows its outfits' photos).
    let linked = OutfitCommands::link_photo(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        LinkOutfitPhoto {
            id: outfit_id,
            photo_id: photo_id.0,
            project_id,
            version: outfit.version,
        },
    )
    .await;
    if let Err(error) = linked {
        // A refused link (e.g. a stale version) must not leave the stored
        // object behind (CR-001).
        compensate_stored_photo_bytes(&state, photo_id).await;
        return Err(error.into());
    }

    let view = PhotoView {
        id: photo_id,
        content_type,
        size_bytes,
        variants: vec![
            PhotoVariantView {
                kind: PhotoVariant::Original,
                status: VariantStatus::Pending,
                size_bytes,
            },
            PhotoVariantView {
                kind: PhotoVariant::Thumb,
                status: VariantStatus::Pending,
                size_bytes: 0,
            },
            PhotoVariantView {
                kind: PhotoVariant::Medium,
                status: VariantStatus::Pending,
                size_bytes: 0,
            },
        ],
        exif_stripped_at: None,
        binding,
        version: photo_version,
    };
    Ok((StatusCode::CREATED, Json(view)))
}

#[utoipa::path(
    get,
    path = "/outfits/{outfit_id}/photos/{photo_id}/bytes",
    params(
        ("outfit_id" = Uuid, Path, description = "Outfit id"),
        ("photo_id" = Uuid, Path, description = "Photo id"),
        PhotoBytesQuery,
    ),
    responses(
        (status = 200, description = "Raw outfit photo variant bytes", body = inline(PiecePhotoBytes), content_type = "image/jpeg"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Outfit not found"),
    )
)]
pub async fn get_outfit_photo_bytes<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((outfit_id, photo_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<PhotoBytesQuery>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), ApiError> {
    let outfit = state.ports.outfit_repo().find_by_id(outfit_id).await?;
    // AUTHZ-GATE: same season-scoped seam as the upload handler.
    authorize_outfit_scoped(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to download photos in this season",
    )
    .await?;
    photo_bytes_response(&state, photo_id, query.variant.as_deref()).await
}

#[utoipa::path(
    delete,
    path = "/outfits/{outfit_id}/photos/{photo_id}",
    params(
        ("outfit_id" = Uuid, Path, description = "Outfit id"),
        ("photo_id" = Uuid, Path, description = "Photo id"),
    ),
    responses(
        (status = 204, description = "Photo unlinked"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Outfit not found"),
        (status = 409, description = "Season archived", body = ProblemDetails),
    )
)]
pub async fn delete_outfit_photo<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((outfit_id, photo_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<()> {
    let outfit = state.ports.outfit_repo().find_by_id(outfit_id).await?;
    // AUTHZ-GATE: same season-scoped seam as upload/bytes, archived-season gate
    // included.
    let season = authorize_outfit_mutation(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to delete photos in this season",
    )
    .await?;
    let project_id = Some(season.project_id);
    OutfitCommands::unlink_photo(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        UnlinkOutfitPhoto {
            id: outfit_id,
            photo_id,
            project_id,
            version: outfit.version,
        },
    )
    .await?;
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Shared photo content-type/size gate for the outfit upload path.
fn validate_photo_content_type_and_size(
    headers: &axum::http::HeaderMap,
    body_len: usize,
) -> Result<String, ApiError> {
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if !matches!(
        content_type.as_str(),
        "image/jpeg" | "image/png" | "image/webp"
    ) {
        if content_type == "image/heic" || content_type == "image/heif" {
            return Err(ApiError::UnsupportedMediaType(
                "HEIC/HEIF not supported. Convert to JPEG before upload.",
            ));
        }
        return Err(ApiError::UnsupportedMediaType(
            "unsupported photo content type; accepted: image/jpeg, image/png, image/webp",
        ));
    }
    let max_size_mb: usize = std::env::var("PHOTO_MAX_SIZE_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    if body_len > max_size_mb * 1024 * 1024 {
        return Err(ApiError::PayloadTooLarge(
            "uploaded file exceeds the configured size limit",
        ));
    }
    Ok(content_type)
}

/// Shared storage read + response-header assembly for a photo variant.
async fn photo_bytes_response<P: Ports>(
    state: &AppState<P>,
    photo_id: Uuid,
    variant: Option<&str>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), ApiError> {
    let variant = match variant.unwrap_or("original") {
        "thumb" => PhotoVariant::Thumb,
        "medium" => PhotoVariant::Medium,
        _ => PhotoVariant::Original,
    };
    let photo_bytes = state
        .ports
        .photo_storage()
        .fetch(PhotoId::from_uuid(photo_id), variant)
        .await?;

    let mut headers = axum::http::HeaderMap::new();
    let content_type_header = photo_bytes
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "invalid content-type in photo metadata");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_header);
    let content_length_header = photo_bytes
        .size_bytes
        .to_string()
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "invalid content-length in photo metadata");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_LENGTH, content_length_header);
    if let Some(ref etag) = photo_bytes.etag {
        let etag_header = etag.parse::<axum::http::HeaderValue>().map_err(|e| {
            tracing::error!(error = %e, "invalid etag in photo metadata");
            ApiError::Internal
        })?;
        headers.insert(axum::http::header::ETAG, etag_header);
    }
    Ok((StatusCode::OK, headers, photo_bytes.bytes))
}

// ---------------------------------------------------------------------------
// SceneShoot handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PlanSceneShootRequest {
    pub planned_order: LexicalSortKey,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ReplanSceneShootRequest {
    pub planned_order: LexicalSortKey,
    pub version: AggregateVersion,
}

/// Deserializes an optional scene-shoot timestamp that accepts both canonical
/// RFC 3339 instants (`...Z`, `...+02:00` — what `format: date-time` and the
/// generated Flutter client emit, converted to the exact UTC instant) and
/// legacy naive ISO 8601 date-times (`YYYY-MM-DDTHH:MM:SS`, pinned to UTC).
/// Out-of-range values fail deserialization (422) instead of falling back to
/// `Timestamp::now()`.
///
/// Kept as a free function (not a `///` field doc) on purpose: a field doc
/// would surface as a new `description` property in the published contract.
fn deserialize_opt_instant_or_naive_utc<'de, D>(
    deserializer: D,
) -> Result<Option<jiff::Timestamp>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let Some(raw) = Option::<String>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let Some((_, time_part)) = raw.split_once(['T', 't', ' ']) else {
        return Err(serde::de::Error::custom(
            "expected an RFC 3339 or ISO 8601 date-time string",
        ));
    };
    if time_part.contains(['+', '-', 'Z', 'z', '[']) {
        return raw
            .parse::<jiff::Timestamp>()
            .map(Some)
            .map_err(serde::de::Error::custom);
    }
    let civil = raw
        .parse::<jiff::civil::DateTime>()
        .map_err(serde::de::Error::custom)?;
    jiff::tz::Offset::UTC
        .to_timestamp(civil)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct StartSceneShootRequest {
    #[serde(default, deserialize_with = "deserialize_opt_instant_or_naive_utc")]
    pub start_dt: Option<jiff::Timestamp>,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct SetActualOrderRequest {
    pub actual_order: LexicalSortKey,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct FinishSceneShootRequest {
    #[serde(default, deserialize_with = "deserialize_opt_instant_or_naive_utc")]
    pub end_dt: Option<jiff::Timestamp>,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct SkipSceneShootRequest {
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AddNoteRequest {
    pub body: String,
    pub note_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateNoteRequest {
    pub body: String,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct LinkContinuityPhotoRequest {
    pub photo_id: PhotoId,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct WrapShootingDayRequest {
    pub version: AggregateVersion,
}

/// Plans a new scene shoot (Soll) on a shooting day.
///
/// Wrap semantics (issue #376): planning stays supported on a **wrapped**
/// day — the wrap freezes only execution transitions (`start`,
/// `actual-order`, `finish`, `skip`, notes), which respond 409
/// `scene-shoot.shooting-day-wrapped` post-wrap.
#[utoipa::path(
    post,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots",
    request_body = PlanSceneShootRequest,
    responses(
        (status = 201, body = IdVersionResponse, description = "Planned (also on a wrapped day)"),
        (status = 404, body = ProblemDetails, description = "Scene or shooting day not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn plan_scene_shoot<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, scene_id)): Path<(ShootingDayId, Uuid)>,
    Json(req): Json<PlanSceneShootRequest>,
) -> ApiResult<IdVersionResponse> {
    let id = SceneShootId::new();
    let project_id = Some(project_id_for_scene(&state, scene_id).await?);
    // #404 invariant pre-check (advisory): (scene_id, shooting_day_id) pair
    // uniqueness is enforced authoritatively by uq_projection_scene_shoot_pair;
    // this handler-side read-model lookup — the only legitimate CQRS consumer
    // — turns a violation into a clean 409 before dispatch instead of a 2xx
    // plus a poison event for the projector.
    match state
        .ports
        .scene_shoot_repo()
        .find_by_scene_and_day(scene_id, day_id)
        .await
    {
        Ok(_) => {
            return Err(ApiError::Domain(DomainError::Conflict {
                code: &SCENE_SHOOT_PAIR_ALREADY_EXISTS,
                reason: "scene shoot pair already taken".into(),
            }));
        }
        // Not projected (yet) — advisory pre-check passes, dispatch proceeds.
        Err(DomainError::NotFound { .. }) => {}
        Err(e) => return Err(e.into()),
    }
    let cmd = PlanSceneShoot {
        id,
        scene_id,
        shooting_day_id: day_id,
        project_id,
        planned_order: req.planned_order,
    };
    let (id, version) = state
        .ports
        .scene_shoot_commands()
        .plan(current_user.sub.clone(), cmd)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(IdVersionResponse { id: id.0, version }),
    ))
}

#[utoipa::path(
    patch,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}",
    request_body = ReplanSceneShootRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn replan_scene_shoot<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<ReplanSceneShootRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    let cmd = ReplanSceneShoot {
        id: shoot_id,
        planned_order: req.planned_order,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .replan(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Starts a scene shoot (execution transition).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped —
/// execution is frozen post-wrap; planning stays supported.
#[utoipa::path(
    post,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/start",
    request_body = StartSceneShootRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn start_scene_shoot<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<StartSceneShootRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = StartSceneShoot {
        id: shoot_id,
        shooting_day_id: day_id,
        start_dt: req.start_dt.unwrap_or_else(jiff::Timestamp::now),
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .start(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Sets the actual order (Ist) of a scene shoot (execution transition).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped.
#[utoipa::path(
    patch,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/actual-order",
    request_body = SetActualOrderRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn set_actual_order<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<SetActualOrderRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = SetActualOrder {
        id: shoot_id,
        shooting_day_id: day_id,
        actual_order: req.actual_order,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .set_actual_order(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Finishes a scene shoot (execution transition).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped.
#[utoipa::path(
    post,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/finish",
    request_body = FinishSceneShootRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn finish_scene_shoot<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<FinishSceneShootRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = FinishSceneShoot {
        id: shoot_id,
        shooting_day_id: day_id,
        end_dt: req.end_dt.unwrap_or_else(jiff::Timestamp::now),
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .finish(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Skips a scene shoot (execution transition).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped.
#[utoipa::path(
    post,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/skip",
    request_body = SkipSceneShootRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn skip_scene_shoot<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<SkipSceneShootRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = SkipSceneShoot {
        id: shoot_id,
        shooting_day_id: day_id,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .skip(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}",
    responses(
        (status = 200, body = SceneShootView),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
    ),
)]
pub async fn get_scene_shoot<P: Ports>(
    State(state): State<AppState<P>>,
    Path((_day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
) -> ApiResult<SceneShootView> {
    let view = state.ports.scene_shoot_repo().find_by_id(shoot_id).await?;
    Ok((StatusCode::OK, Json(view)))
}

/// Lists the planned shoots of a shooting day.
///
/// The listing is **day-scoped**: `scene_id` is part of the hierarchy path but
/// does not filter the result, exactly like the sibling handlers on this route
/// family, which address a globally unique `shoot_id` and ignore the parent
/// segments. Filtering by `(scene_id, day_id)` would return at most one row
/// (pair-uniqueness), which is what [`get_scene_shoot`] is for.
#[utoipa::path(
    get,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots",
    params(
        ("day_id" = ShootingDayId, Path, description = "Shooting day id"),
        ("scene_id" = Uuid, Path, description = "Scene id"),
    ),
    responses(
        (status = 200, body = Vec<SceneShootView>),
        (status = 404, body = ProblemDetails, description = "Shooting day or scene not found"),
    ),
)]
pub async fn list_scene_shoots<P: Ports>(
    State(state): State<AppState<P>>,
    Path((day_id, _scene_id)): Path<(ShootingDayId, Uuid)>,
) -> ApiResult<Vec<SceneShootView>> {
    let views = state
        .ports
        .scene_shoot_repo()
        .list_by_shooting_day(day_id)
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

// ---------------------------------------------------------------------------
// SceneShoot Note handlers
// ---------------------------------------------------------------------------

/// Adds a note to a scene shoot (execution-context mutation).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped.
#[utoipa::path(
    post,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes",
    request_body = AddNoteRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn add_scene_shoot_note<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<AddNoteRequest>,
) -> ApiResult<AggregateVersion> {
    let note_id = req.note_id.unwrap_or_else(Uuid::now_v7);
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = AddSceneShootNote {
        id: shoot_id,
        shooting_day_id: day_id,
        note_id,
        body: req.body,
        project_id,
        author: None,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .add_note(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Updates a scene-shoot note (execution-context mutation).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped.
#[utoipa::path(
    put,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes/{note_id}",
    request_body = UpdateNoteRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot or note not found"),
        (status = 422, body = ProblemDetails, description = "Validation error"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn update_scene_shoot_note<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id, note_id)): Path<(ShootingDayId, Uuid, SceneShootId, Uuid)>,
    Json(req): Json<UpdateNoteRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = UpdateSceneShootNote {
        id: shoot_id,
        shooting_day_id: day_id,
        note_id,
        body: req.body,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .update_note(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

/// Removes a scene-shoot note (execution-context mutation).
///
/// Wrap semantics (issue #376): responds 409
/// `scene-shoot.shooting-day-wrapped` when the day is already wrapped.
#[utoipa::path(
    delete,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes/{note_id}",
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Scene shoot or note not found"),
        (status = 409, body = ProblemDetails, description = "Conflict (incl. wrapped-day execution freeze)"),
    ),
)]
pub async fn remove_scene_shoot_note<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id, note_id)): Path<(ShootingDayId, Uuid, SceneShootId, Uuid)>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let project_id = Some(scene_shoot_context(&state, day_id, shoot_id).await?);
    ensure_execution_open(&state, day_id).await?;
    let cmd = RemoveSceneShootNote {
        id: shoot_id,
        shooting_day_id: day_id,
        note_id,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .remove_note(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Continuity Photo handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos",
    request_body = LinkContinuityPhotoRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Scene shoot or shooting day not found"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn link_continuity_photo<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
    Json(req): Json<LinkContinuityPhotoRequest>,
) -> ApiResult<AggregateVersion> {
    // AUTHZ-GATE: handler-internal auth gate for authenticated-only routes
    // Resolve season_id from the shoot_day's episode → block → season chain.
    let shooting_day = state.ports.shooting_day_repo().find_by_id(day_id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    // block.season_id is a SeasonId — extract inner Uuid
    let season_id = block.season_id;

    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to link continuity photos"),
    )
    .await?;

    let project_id = Some(block.project_id);
    let cmd = LinkContinuityPhoto {
        id: shoot_id,
        photo_id: req.photo_id,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .link_continuity_photo(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos",
    responses(
        (status = 200, body = Vec<PhotoId>),
        (status = 404, body = ProblemDetails, description = "Scene shoot not found"),
    ),
)]
pub async fn list_continuity_photos<P: Ports>(
    State(state): State<AppState<P>>,
    Path((_day_id, _scene_id, shoot_id)): Path<(ShootingDayId, Uuid, SceneShootId)>,
) -> ApiResult<Vec<PhotoId>> {
    let view = state.ports.scene_shoot_repo().find_by_id(shoot_id).await?;
    Ok((StatusCode::OK, Json(view.continuity_photo_ids)))
}

#[utoipa::path(
    delete,
    path = "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos/{photo_id}",
    params(VersionRequest),
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Scene shoot or shooting day not found"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn unlink_continuity_photo<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((day_id, _scene_id, shoot_id, photo_id)): Path<(
        ShootingDayId,
        Uuid,
        SceneShootId,
        PhotoId,
    )>,
    Query(version_req): Query<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    // AUTHZ-GATE: handler-internal auth gate for authenticated-only routes
    // Resolve season_id from the shoot_day's episode → block → season chain.
    let shooting_day = state.ports.shooting_day_repo().find_by_id(day_id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    let season_id = block.season_id;

    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to unlink continuity photos"),
    )
    .await?;

    let project_id = Some(block.project_id);
    let cmd = UnlinkContinuityPhoto {
        id: shoot_id,
        photo_id,
        project_id,
        version: version_req.version,
    };
    let version = state
        .ports
        .scene_shoot_commands()
        .unlink_continuity_photo(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// ShootingDay wrap handler
// ---------------------------------------------------------------------------

/// Wraps (finalises) a shooting day, setting `wrapped_at`. Idempotent:
/// re-wrapping an already-wrapped day emits no event.
///
/// Wrap semantics (issue #376): the wrap freezes only **execution**
/// transitions on the day — scene-shoot `start`, `actual-order`, `finish`,
/// `skip`, and notes respond 409 `scene-shoot.shooting-day-wrapped` once
/// wrapped. **Planning (Soll) stays supported**: scene shoots can still be
/// planned (201) and replanned on a wrapped day, and continuity photos can
/// still be linked/unlinked.
#[utoipa::path(
    post,
    path = "/shooting-days/{id}/wrap",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    request_body = WrapShootingDayRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
        (status = 409, body = ProblemDetails, description = "Conflict"),
    ),
)]
pub async fn wrap_shooting_day<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
    Json(req): Json<WrapShootingDayRequest>,
) -> ApiResult<AggregateVersion> {
    use breakdown_core::shooting_day::commands::WrapShootingDay;
    let project_id = Some(project_id_for_shooting_day(&state, id).await?);
    let cmd = WrapShootingDay {
        id,
        project_id,
        version: req.version,
    };
    let version = state
        .ports
        .shooting_day_commands()
        .wrap(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

// ---------------------------------------------------------------------------
// Report handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/shooting-days/{id}/report/dispo",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 200, body = Vec<DispoRow>),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn dispo_report<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> ApiResult<Vec<DispoRow>> {
    // AUTHZ-GATE: handler-internal auth gate
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let rows = state
        .ports
        .scene_shoot_report_repo()
        .dispo_report(id)
        .await?;
    Ok((StatusCode::OK, Json(rows)))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{id}/report/shoot-day",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 200, body = Vec<ShootDayRow>),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn shoot_day_report<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> ApiResult<Vec<ShootDayRow>> {
    // AUTHZ-GATE: handler-internal auth gate
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let rows = state
        .ports
        .scene_shoot_report_repo()
        .shoot_day_report(id)
        .await?;
    Ok((StatusCode::OK, Json(rows)))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{id}/report/soll-ist",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 200, body = SollIstReport),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn soll_ist_report<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> ApiResult<SollIstReport> {
    // AUTHZ-GATE: handler-internal auth gate
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let report = state
        .ports
        .scene_shoot_report_repo()
        .soll_ist_report(id)
        .await?;
    Ok((StatusCode::OK, Json(report)))
}

/// Season-scoped aggregated Soll-Ist report (issue #571).
///
/// Aggregates the day-scoped rows across every non-archived shooting day of
/// the season. `is_final` and the day counts are **server-derived**; the
/// client renders, never recomputes. A season with zero shooting days
/// answers `200` with an empty report (never vacuously final); an unknown
/// season answers `404 season.not-found` via the `DomainError` mapping.
#[utoipa::path(
    get,
    path = "/seasons/{id}/report/soll-ist",
    params(("id" = Uuid, Path, description = "Season id")),
    responses(
        (status = 200, body = AggregateSollIstReport),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Season not found"),
    ),
    tag = "handlers",
)]
pub async fn season_soll_ist_report<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<AggregateSollIstReport> {
    // AUTHZ-GATE: handler-internal auth gate. Day-level report detail is
    // already readable by any season member (the day routes use the same
    // policy), so the aggregated union needs no wider capability — issue
    // #571 decision 2. The first fetch answers `404 season.not-found` for
    // unknown ids (fail closed: policy runs only for an existing season).
    let season = state.ports.season_repo().find_by_id(id).await?;
    let _ = season;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(SeasonId::from_uuid(id), current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let report = state
        .ports
        .scene_shoot_report_repo()
        .season_soll_ist_report(SeasonId::from_uuid(id))
        .await?;
    Ok((StatusCode::OK, Json(report)))
}

/// Episode-scoped aggregated Soll-Ist report (issue #571).
///
/// Same semantics and gate as the season-scoped variant, scoped to one
/// episode's non-archived shooting days; episode → block → season chain for
/// the membership check. Unknown episode id answers `404
/// episode.not-found`.
#[utoipa::path(
    get,
    path = "/episodes/{id}/report/soll-ist",
    params(("id" = Uuid, Path, description = "Episode id")),
    responses(
        (status = 200, body = AggregateSollIstReport),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Episode not found"),
    ),
    tag = "handlers",
)]
pub async fn episode_soll_ist_report<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<AggregateSollIstReport> {
    // AUTHZ-GATE: handler-internal auth gate (episode → block → season).
    // The fetch also 404s unknown ids (`episode.not-found`) before the
    // policy runs. The 403/404 ordering deliberately mirrors the day-scoped
    // report handlers (lookup first, then policy).
    let episode = state.ports.episode_repo().find_by_id(id).await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let report = state
        .ports
        .scene_shoot_report_repo()
        .episode_soll_ist_report(EpisodeId::from_uuid(id))
        .await?;
    Ok((StatusCode::OK, Json(report)))
}

/// Generate a sanitized filename for the PDF response.
pub fn sanitize_pdf_filename(kind: &str, locale: &str) -> String {
    let safe_kind: String = kind
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect();
    let safe_locale: String = locale
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect();
    format!("report-{safe_kind}-{safe_locale}.pdf")
}

/// Map a `ReportRenderError` to an `ApiError` (ADR-031).
///
/// The status/code mapping (422 limits, 408 timeout, 500 otherwise) lives in
/// `crate::problems::report_render_problem`; per-code registry entries land
/// in Tranche 2.
pub fn map_render_error(err: breakdown_core::reporting::ReportRenderError) -> ApiError {
    ApiError::ReportRender(err)
}

#[utoipa::path(
    get,
    path = "/shooting-days/{id}/report/dispo.pdf",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 200, description = "PDF report"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn dispo_report_pdf<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), ApiError> {
    // AUTHZ-GATE: handler-internal auth gate
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    // Query report data
    let rows = state
        .ports
        .scene_shoot_report_repo()
        .dispo_report(id)
        .await?;

    // Render PDF via shared renderer
    let req = ReportRenderRequest {
        kind: ReportKind::Dispo,
        context: RenderPresentationContext {
            locale: ReportLocale::de_de(),
            timezone: "Europe/Berlin".into(),
            template_version: TEMPLATE_VERSION.to_string(),
        },
        // Template contract: `dispo.typ` reads `data.rows` — the payload must
        // be the `{ rows: [...] }` envelope, not a bare JSON array (a bare
        // array fails Typst compilation and surfaced as HTTP 500).
        data: serde_json::to_value(serde_json::json!({ "rows": rows })).map_err(|e| {
            tracing::error!(error = %e, "report serialization failed");
            ApiError::Internal
        })?,
    };
    let renderer = state.ports.report_renderer_ref();
    let rendered = renderer.render(req).await.map_err(map_render_error)?;

    let mut headers = HeaderMap::new();
    let content_type_value = rendered
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "renderer produced invalid content-type");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_value);
    let disposition_format = format!(
        r#"inline; filename="{}""#,
        sanitize_pdf_filename("dispo", "de-DE")
    );
    let disposition_value = disposition_format
        .parse::<axum::http::HeaderValue>()
        .map_err(|_| {
            tracing::error!("failed to construct Content-Disposition header");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_DISPOSITION, disposition_value);
    Ok((StatusCode::OK, headers, rendered.pdf_bytes))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{id}/report/shoot-day.pdf",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 200, description = "PDF report"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn shoot_day_report_pdf<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), ApiError> {
    // AUTHZ-GATE: handler-internal auth gate
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    // Query report data
    let rows = state
        .ports
        .scene_shoot_report_repo()
        .shoot_day_report(id)
        .await?;

    // Render PDF via shared renderer
    let req = ReportRenderRequest {
        kind: ReportKind::ShootDay,
        context: RenderPresentationContext {
            locale: ReportLocale::de_de(),
            timezone: "Europe/Berlin".into(),
            template_version: TEMPLATE_VERSION.to_string(),
        },
        // Template contract: `shoot-day.typ` reads `data.rows` — the payload
        // must be the `{ rows: [...] }` envelope, not a bare JSON array (a
        // bare array fails Typst compilation and surfaced as HTTP 500).
        data: serde_json::to_value(serde_json::json!({ "rows": rows })).map_err(|e| {
            tracing::error!(error = %e, "report serialization failed");
            ApiError::Internal
        })?,
    };
    let renderer = state.ports.report_renderer_ref();
    let rendered = renderer.render(req).await.map_err(map_render_error)?;

    let mut headers = HeaderMap::new();
    let content_type_value = rendered
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "renderer produced invalid content-type");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_value);
    let disposition_format = format!(
        r#"inline; filename="{}""#,
        sanitize_pdf_filename("shoot-day", "de-DE")
    );
    let disposition_value = disposition_format
        .parse::<axum::http::HeaderValue>()
        .map_err(|_| {
            tracing::error!("failed to construct Content-Disposition header");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_DISPOSITION, disposition_value);
    Ok((StatusCode::OK, headers, rendered.pdf_bytes))
}

#[utoipa::path(
    get,
    path = "/shooting-days/{id}/report/planned-vs-actual.pdf",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 200, description = "PDF report"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn planned_vs_actual_report_pdf<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), ApiError> {
    // AUTHZ-GATE: handler-internal auth gate
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    // Query report data
    let report = state
        .ports
        .scene_shoot_report_repo()
        .soll_ist_report(id)
        .await?;

    // Render PDF via shared renderer
    let req = ReportRenderRequest {
        kind: ReportKind::PlannedVsActual,
        context: RenderPresentationContext {
            locale: ReportLocale::de_de(),
            timezone: "Europe/Berlin".into(),
            template_version: TEMPLATE_VERSION.to_string(),
        },
        data: serde_json::to_value(report).map_err(|e| {
            tracing::error!(error = %e, "report serialization failed");
            ApiError::Internal
        })?,
    };
    let renderer = state.ports.report_renderer_ref();
    let rendered = renderer.render(req).await.map_err(map_render_error)?;

    let mut headers = HeaderMap::new();
    let content_type_value = rendered
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "renderer produced invalid content-type");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_value);
    let disposition_format = format!(
        r#"inline; filename="{}""#,
        sanitize_pdf_filename("planned-vs-actual", "de-DE")
    );
    let disposition_value = disposition_format
        .parse::<axum::http::HeaderValue>()
        .map_err(|_| {
            tracing::error!("failed to construct Content-Disposition header");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_DISPOSITION, disposition_value);
    Ok((StatusCode::OK, headers, rendered.pdf_bytes))
}

/// Season-scoped Soll-Ist PDF (issue #571). Same gate and fail-closed
/// behavior as the JSON season report; rendered through the aggregate
/// render kind's own embedded template.
#[utoipa::path(
    get,
    path = "/seasons/{id}/report/soll-ist.pdf",
    params(("id" = Uuid, Path, description = "Season id")),
    responses(
        (status = 200, description = "PDF report"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Season not found"),
    ),
    tag = "handlers",
)]
pub async fn season_soll_ist_report_pdf<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), ApiError> {
    // AUTHZ-GATE: handler-internal auth gate (same policy as the day PDFs).
    let season = state.ports.season_repo().find_by_id(id).await?;
    let _ = season;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(SeasonId::from_uuid(id), current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let report = state
        .ports
        .scene_shoot_report_repo()
        .season_soll_ist_report(SeasonId::from_uuid(id))
        .await?;

    let req = ReportRenderRequest {
        kind: ReportKind::SeasonSollIst,
        context: RenderPresentationContext {
            locale: ReportLocale::de_de(),
            timezone: "Europe/Berlin".into(),
            template_version: TEMPLATE_VERSION.to_string(),
        },
        data: serde_json::to_value(report).map_err(|e| {
            tracing::error!(error = %e, "report serialization failed");
            ApiError::Internal
        })?,
    };
    let renderer = state.ports.report_renderer_ref();
    let rendered = renderer.render(req).await.map_err(map_render_error)?;

    let mut headers = HeaderMap::new();
    let content_type_value = rendered
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "renderer produced invalid content-type");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_value);
    let disposition_format = format!(
        r#"inline; filename="{}""#,
        sanitize_pdf_filename("season-soll-ist", "de-DE")
    );
    let disposition_value = disposition_format
        .parse::<axum::http::HeaderValue>()
        .map_err(|_| {
            tracing::error!("failed to construct Content-Disposition header");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_DISPOSITION, disposition_value);
    // The scene-shoot-reports PDF requirement's cache policy (a member- and
    // season-scoped document must never be retained by shared caches). The
    // day-scoped PDF routes predate this hardening (issue #571 review
    // finding) and stay untouched in this PR.
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    Ok((StatusCode::OK, headers, rendered.pdf_bytes))
}

/// Episode-scoped Soll-Ist PDF (issue #571). Same gate and fail-closed
/// behavior as the JSON episode report; rendered through the aggregate
/// render kind's own embedded template.
#[utoipa::path(
    get,
    path = "/episodes/{id}/report/soll-ist.pdf",
    params(("id" = Uuid, Path, description = "Episode id")),
    responses(
        (status = 200, description = "PDF report"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Episode not found"),
    ),
    tag = "handlers",
)]
pub async fn episode_soll_ist_report_pdf<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), ApiError> {
    // AUTHZ-GATE: handler-internal auth gate (episode → block → season).
    let episode = state.ports.episode_repo().find_by_id(id).await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to view reports"),
    )
    .await?;

    let report = state
        .ports
        .scene_shoot_report_repo()
        .episode_soll_ist_report(EpisodeId::from_uuid(id))
        .await?;

    let req = ReportRenderRequest {
        kind: ReportKind::EpisodeSollIst,
        context: RenderPresentationContext {
            locale: ReportLocale::de_de(),
            timezone: "Europe/Berlin".into(),
            template_version: TEMPLATE_VERSION.to_string(),
        },
        data: serde_json::to_value(report).map_err(|e| {
            tracing::error!(error = %e, "report serialization failed");
            ApiError::Internal
        })?,
    };
    let renderer = state.ports.report_renderer_ref();
    let rendered = renderer.render(req).await.map_err(map_render_error)?;

    let mut headers = HeaderMap::new();
    let content_type_value = rendered
        .content_type
        .parse::<axum::http::HeaderValue>()
        .map_err(|e| {
            tracing::error!(error = %e, "renderer produced invalid content-type");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_TYPE, content_type_value);
    let disposition_format = format!(
        r#"inline; filename="{}""#,
        sanitize_pdf_filename("episode-soll-ist", "de-DE")
    );
    let disposition_value = disposition_format
        .parse::<axum::http::HeaderValue>()
        .map_err(|_| {
            tracing::error!("failed to construct Content-Disposition header");
            ApiError::Internal
        })?;
    headers.insert(axum::http::header::CONTENT_DISPOSITION, disposition_value);
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    Ok((StatusCode::OK, headers, rendered.pdf_bytes))
}

/// Response body for a manual "archive now" request.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManualArchiveResponse {
    /// Per-kind enqueue results (dedup-aware).
    pub jobs: Vec<ManualArchiveJobResult>,
}

/// One job enqueue outcome.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManualArchiveJobResult {
    pub kind: String,
    pub job_id: Uuid,
    pub already_enqueued: bool,
    pub status: String,
}

/// Manual "archive now" remediation endpoint.
///
/// Setting-gerechte fallback when automation fails or is delayed. Uses the
/// **same** dedup key and pipeline as schedule / wrap triggers — never a
/// parallel pipeline. Gated stricter than PDF routes: only `PieceDesigner`
/// and `WardrobeSupervisor` (excludes `PieceAssistant`).
#[utoipa::path(
    post,
    path = "/shooting-days/{id}/report/archive",
    params(("id" = ShootingDayId, Path, description = "Shooting day id")),
    responses(
        (status = 202, description = "Archival job(s) enqueued"),
        (status = 403, body = ProblemDetails, description = "Forbidden"),
        (status = 404, body = ProblemDetails, description = "Shooting day not found"),
    ),
)]
pub async fn manual_archive_reports<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<ShootingDayId>,
) -> ApiResult<ManualArchiveResponse> {
    // Resolve shooting day → episode → block → season (fail closed).
    let shooting_day = state.ports.shooting_day_repo().find_by_id(id).await?;
    let episode = state
        .ports
        .episode_repo()
        .find_by_id(shooting_day.episode_id.0)
        .await?;
    let block = state
        .ports
        .block_repo()
        .find_by_id(episode.block_id.0)
        .await?;

    // AUTHZ-GATE: manual archive — PieceDesigner + WardrobeSupervisor only
    // (stricter than PDF routes; PieceAssistant is excluded). Fail closed.
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_report_archive_role_in_season(block.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to enqueue report archival"),
    )
    .await?;

    // Enqueue all three kinds via the shared dedup key + pipeline.
    let kinds = [
        ReportKind::Dispo,
        ReportKind::ShootDay,
        ReportKind::PlannedVsActual,
    ];
    let mut jobs = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let req = EnqueueArchivalRequest {
            kind,
            shooting_day_id: id,
            locale: ReportLocale::de_de(),
            template_version: TEMPLATE_VERSION.to_string(),
            snapshot_identity: SnapshotIdentity::current(),
            trigger: ArchivalTrigger::Manual,
        };
        let res: EnqueueArchivalResult = state
            .ports
            .report_archival_queue()
            .enqueue(req)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "failed to enqueue manual report archival job");
                ApiError::Internal
            })?;
        jobs.push(ManualArchiveJobResult {
            kind: kind.to_string(),
            job_id: res.job_id.0,
            already_enqueued: res.already_enqueued,
            status: res.status.as_str().to_string(),
        });
    }

    Ok((StatusCode::ACCEPTED, Json(ManualArchiveResponse { jobs })))
}

#[utoipa::path(
    post,
    path = "/settings/gdrive",
    request_body = GDriveCredentialRequest,
    responses(
        (status = 201, description = "GDrive credential reference created", body = IdVersionResponse),
        (status = 400, description = "Invalid GDrive credential bundle", body = ProblemDetails),
        (status = 403, description = "Credential management forbidden", body = ProblemDetails),
        (status = 503, description = "Vault unavailable", body = ProblemDetails)
    )
)]
pub async fn create_gdrive_credential<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<GDriveCredentialRequest>,
) -> ApiResult<IdVersionResponse> {
    // AUTHZ-GATE: only active PieceDesigner/PieceAssistant members may
    // create GDrive credentials. The bundle is handed to Vault immediately.
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_credential_role(current_user.sub.clone()),
        || ApiError::SettingsForbidden("not authorized to manage external credentials"),
    )
    .await?;
    let id = Uuid::now_v7();
    let bundle = req.into_bundle()?;
    let binding = state
        .ports
        .credential_vault()
        .store_gdrive(id, bundle)
        .await?;
    let cmd = CreateCredentialBinding {
        id,
        provider: "gdrive".into(),
        vault_key_id: binding.vault_key_id.clone(),
        vault_version: binding.vault_version,
    };
    match state
        .ports
        .settings_commands()
        .create(current_user.sub.clone(), cmd)
        .await
    {
        Ok((id, version)) => Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version }))),
        Err(err) => {
            if let Err(destroy_err) = state
                .ports
                .credential_vault()
                .destroy(id, &binding.vault_key_id)
                .await
            {
                tracing::error!(
                    vault_key_id = %binding.vault_key_id,
                    error = %destroy_err,
                    "failed to compensate GDrive Vault write"
                );
            }
            Err(ApiError::from(err))
        }
    }
}

#[utoipa::path(
    patch,
    path = "/settings/{id}/gdrive",
    request_body = GDriveCredentialUpdateRequest,
    params(("id" = Uuid, Path, description = "Settings id")),
    responses(
        (status = 200, description = "GDrive credential reference rotated", body = IdVersionResponse),
        (status = 400, description = "Invalid GDrive credential bundle", body = ProblemDetails),
        (status = 403, description = "Credential management forbidden (role gate) or binding not owned by caller", body = ProblemDetails),
        (status = 404, body = ProblemDetails),
        (status = 409, description = "GDrive binding cannot be rotated", body = ProblemDetails),
        (status = 503, description = "Vault unavailable", body = ProblemDetails)
    )
)]
pub async fn rotate_gdrive_credential<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<GDriveCredentialUpdateRequest>,
) -> ApiResult<IdVersionResponse> {
    // AUTHZ-GATE: only active PieceDesigner/PieceAssistant members may
    // rotate GDrive credentials.
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_credential_role(current_user.sub.clone()),
        || ApiError::SettingsForbidden("not authorized to manage external credentials"),
    )
    .await?;
    let view = state.ports.settings_repo().find_by_id(id).await?;
    // AUTHZ-GATE (ownership, issue #555): the binding must belong to the
    // caller. Checked before any Vault write, so a foreign rotate can neither
    // create a new secret nor destroy the superseded one.
    require_owned_settings_binding(&view, &current_user.sub)?;
    if view.provider != "gdrive"
        || view.binding_state == breakdown_core::settings::views::CredentialBindingState::Revoked
    {
        return Err(ApiError::Conflict(
            "non-revoked GDrive credential binding required",
        ));
    }
    let bundle = req.bundle.into_bundle()?;
    let binding = state
        .ports
        .credential_vault()
        .store_gdrive(id, bundle)
        .await?;
    let binding_ref = breakdown_core::settings::ports::VaultBinding {
        vault_key_id: binding.vault_key_id.clone(),
        vault_version: binding.vault_version,
    };
    // Validate construction of the new provider adapter before replacing the
    // reference. If Vault/provider validation fails, the old binding remains
    // untouched and the candidate binding is compensated below.
    if let Err(error) = infra::reporting::OpenDalReportArchiveStorage::validate_from_vault(
        state.ports.credential_vault(),
        id,
        &binding_ref,
    )
    .await
    {
        tracing::error!(error = %error, "candidate GDrive binding failed provider validation");
        if let Err(destroy_err) = state
            .ports
            .credential_vault()
            .destroy(id, &binding.vault_key_id)
            .await
        {
            tracing::error!(
                vault_key_id = %binding.vault_key_id,
                error = %destroy_err,
                "failed to compensate unvalidated GDrive Vault binding"
            );
        }
        return Err(ApiError::ServiceUnavailable(
            "credential provider is temporarily unavailable",
        ));
    }
    let cmd = RotateCredentialBinding {
        id,
        provider: "gdrive".into(),
        vault_key_id: binding.vault_key_id.clone(),
        vault_version: binding.vault_version,
        version: req.version,
    };
    match state
        .ports
        .settings_commands()
        .rotate(current_user.sub.clone(), cmd)
        .await
    {
        Ok(version) => {
            // The new binding is now referenceable. Destroying the old key is
            // best-effort and happens only after the reference event succeeds.
            if let Err(err) = state
                .ports
                .credential_vault()
                .destroy(id, &view.vault_key_id)
                .await
            {
                tracing::error!(
                    vault_key_id = %view.vault_key_id,
                    error = %err,
                    "failed to destroy superseded GDrive Vault binding"
                );
            }
            Ok((StatusCode::OK, Json(IdVersionResponse { id, version })))
        }
        Err(err) => {
            if let Err(destroy_err) = state
                .ports
                .credential_vault()
                .destroy(id, &binding.vault_key_id)
                .await
            {
                tracing::error!(
                    vault_key_id = %binding.vault_key_id,
                    error = %destroy_err,
                    "failed to compensate rotated GDrive Vault binding"
                );
            }
            Err(ApiError::from(err))
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct GDriveCredentialUpdateRequest {
    #[serde(flatten)]
    pub bundle: GDriveCredentialRequest,
    pub version: AggregateVersion,
}

#[utoipa::path(
    post,
    path = "/settings/credentials",
    request_body = CreateCredentialRequest,
    responses(
        (status = 201, description = "Credential reference created", body = IdVersionResponse),
        (status = 503, description = "Vault unavailable", body = ProblemDetails)
    )
)]
pub async fn create_credential<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateCredentialRequest>,
) -> ApiResult<IdVersionResponse> {
    // AUTHZ-GATE: only active PieceDesigner/PieceAssistant members may
    // create external credentials (role-specific settings authz, ADR-027).
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_credential_role(current_user.sub.clone()),
        || ApiError::SettingsForbidden("not authorized to manage external credentials"),
    )
    .await?;
    if req.provider.trim().is_empty() {
        return Err(ApiError::Validation("provider must not be empty"));
    }
    let id = Uuid::now_v7();
    let binding = state
        .ports
        .credential_vault()
        .store(id, &req.provider, SecretValue::new(req.secret))
        .await?;
    let cmd = CreateCredentialBinding {
        id,
        provider: req.provider,
        vault_key_id: binding.vault_key_id.clone(),
        vault_version: binding.vault_version,
    };
    match state
        .ports
        .settings_commands()
        .create(current_user.sub.clone(), cmd)
        .await
    {
        Ok((id, version)) => Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version }))),
        Err(err) => {
            // Compensate the Vault write if event persistence failed. The
            // error response remains the command error; the secret is never
            // included in it.
            if let Err(destroy_err) = state
                .ports
                .credential_vault()
                .destroy(id, &binding.vault_key_id)
                .await
            {
                tracing::error!(
                    vault_key_id = %binding.vault_key_id,
                    error = %destroy_err,
                    "failed to compensate Vault write after command persistence failure"
                );
            }
            Err(ApiError::from(err))
        }
    }
}

#[utoipa::path(
    get,
    path = "/settings/{id}",
    params(("id" = Uuid, Path, description = "Settings id")),
    responses(
        (status = 200, body = SettingsView),
        (status = 403, description = "Credential forbidden — not the binding owner", body = ProblemDetails),
        (status = 404, body = ProblemDetails)
    )
)]
pub async fn get_settings<P: Ports>(
    State(state): State<AppState<P>>,
    _current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<SettingsView> {
    // AUTHZ-GATE: only active PieceDesigner/PieceAssistant members may
    // read external credential binding metadata (never the secret).
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_credential_role(_current_user.sub.clone()),
        || ApiError::SettingsForbidden("not authorized to manage external credentials"),
    )
    .await?;
    let mut view = state.ports.settings_repo().find_by_id(id).await?;
    // AUTHZ-GATE (ownership, issue #555): reading a binding's metadata —
    // including its opaque `vault_key_id` — is owner-scoped, mirroring the
    // owner-scoped AI-config discovery.
    require_owned_settings_binding(&view, &_current_user.sub)?;
    if view.binding_state == breakdown_core::settings::views::CredentialBindingState::Active
        && state.ports.credential_vault().check().await.is_err()
    {
        view.binding_state = breakdown_core::settings::views::CredentialBindingState::Unreachable;
    }
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    delete,
    path = "/settings/{id}",
    params(("id" = Uuid, Path, description = "Settings id")),
    request_body = VersionRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, description = "Credential forbidden — not the binding owner", body = ProblemDetails),
        (status = 404, body = ProblemDetails),
        (status = 503, body = ProblemDetails)
    )
)]
pub async fn revoke_settings<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    // AUTHZ-GATE: only active PieceDesigner/PieceAssistant members may
    // revoke external credentials; Vault destruction happens after this gate.
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_credential_role(current_user.sub.clone()),
        || ApiError::SettingsForbidden("not authorized to manage external credentials"),
    )
    .await?;
    let view = state.ports.settings_repo().find_by_id(id).await?;
    // AUTHZ-GATE (ownership, issue #555): revoking destroys the Vault secret,
    // so the binding must belong to the caller. Checked before the command
    // dispatch so a foreign revoke never reaches the aggregate.
    require_owned_settings_binding(&view, &current_user.sub)?;
    let version = state
        .ports
        .settings_commands()
        .revoke(
            current_user.sub,
            RevokeCredential {
                id,
                version: req.version,
            },
        )
        .await?;
    // The binding is now revoked in the aggregate. Destroy the Vault secret
    // best-effort; cleanup failure must not undo the successful revocation.
    if let Err(err) = state
        .ports
        .credential_vault()
        .destroy(id, &view.vault_key_id)
        .await
    {
        tracing::error!(
            vault_key_id = %view.vault_key_id,
            error = %err,
            "failed to destroy revoked credential secret in Vault"
        );
    }
    Ok((StatusCode::OK, Json(version)))
}

/// The resolved write target of an AI upload (issues #771 + #829).
///
/// Two arms, because the target may be named either way:
///
/// - [`Self::Block`] — the historical path: `X-Active-Block` names the block the
///   rows land in, and its owning season is the authorization scope.
/// - [`Self::Season`] — issue #829: the caller declared only its season, so the
///   job starts block-less and the block is attached later. The scope is the
///   declared season, evaluated with the SAME season-typed predicate as the
///   block arm (the block was never the authorization scope — it selected one).
///
/// Keeping the two arms apart is what keeps the rest of the handler honest: the
/// snapshot, the stored `block_id` and the utoipa docs branch on it instead of
/// guessing from an `Option`.
enum AiUploadTarget {
    Block(breakdown_core::block::BlockView),
    Season(SeasonView),
}

/// Resolve and authorize an AI upload's write target (issues #771 + #829).
///
/// `X-Active-Block` stays the preferred target and keeps its exact previous
/// semantics when present. When it is absent the upload may instead declare its
/// season (`X-Declared-Season`), which then becomes the authorization scope —
/// and that declaration is REQUIRED: an upload with neither header is a client
/// bug, answered as such before anything is stored.
async fn authorize_ai_upload_target<P: Ports>(
    state: &AppState<P>,
    current_user: &CurrentUser,
    headers: &HeaderMap,
) -> Result<AiUploadTarget, ApiError> {
    // A header that is PRESENT but unreadable is a `400`, never a silent
    // fall-through to the block-less arm: opaque bytes must not be able to turn
    // an upload that meant to name a block into a different kind of import.
    let Some(value) = headers.get(ACTIVE_BLOCK_HEADER) else {
        return authorize_ai_declared_season(state, current_user, headers).await;
    };
    let raw = value
        .to_str()
        .map_err(|_| ApiError::BadRequest("invalid X-Active-Block header"))?;
    let uuid =
        Uuid::parse_str(raw).map_err(|_| ApiError::BadRequest("invalid X-Active-Block header"))?;
    let block = state.ports.block_repo().find_by_id(uuid).await?;
    // AUTHZ-GATE: block-scoped AI import (script/schedule upload, apply)
    // requires active piece-dept membership in the block's season — decided
    // via the (fallible) season policy so read-model failures surface as
    // mapped errors, not as a silent 403.
    let decision = state
        .authorization_policy
        .authorize_season_result(&SeasonAuthContext {
            actor: current_user.sub.clone(),
            season_id: block.season_id,
            action: Action::Write,
        })
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(forbidden_ai_job());
    }
    Ok(AiUploadTarget::Block(block))
}

/// The block-less arm of [`authorize_ai_upload_target`] (issue #829).
///
/// Resolves the declared season and gates on the identical season predicate, so
/// the block-less path grants no reach the block path did not: the scope is the
/// season in both cases. The declared header is mandatory here (there is no
/// other scope left), and an unparsable value is a `400` rather than the
/// advisory degradation the block path applies to the same header — with no
/// block there is nothing left to degrade to.
async fn authorize_ai_declared_season<P: Ports>(
    state: &AppState<P>,
    current_user: &CurrentUser,
    headers: &HeaderMap,
) -> Result<AiUploadTarget, ApiError> {
    let raw = headers
        .get(DECLARED_SEASON_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(ApiError::BadRequest(
            "X-Active-Block or X-Declared-Season header is required for AI import",
        ))?;
    let uuid = Uuid::parse_str(raw)
        .map_err(|_| ApiError::BadRequest("invalid X-Declared-Season header"))?;
    let season = state.ports.season_repo().find_by_id(uuid).await?;
    // AUTHZ-GATE: a block-less upload is season-scoped — the caller must hold
    // an active piece-dept role in the DECLARED season, the same predicate the
    // block arm evaluates on the block's owning season.
    let decision = state
        .authorization_policy
        .authorize_season_result(&SeasonAuthContext {
            actor: current_user.sub.clone(),
            season_id: SeasonId::from_uuid(season.id),
            action: Action::Write,
        })
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(forbidden_ai_job());
    }
    Ok(AiUploadTarget::Season(season))
}

/// The optional season the upload DECLARES it is importing into (issue #771).
///
/// The write target stays the `X-Active-Block` header when that is sent — this
/// is an advisory declaration the client sends from the season it resolved in
/// the UI, so a contradictory pair ("screen says season B, header carries
/// season A's block") is refused instead of importing into the wrong season. A
/// header rather than a body field because the upload body IS the document
/// (same constraint as `X-Document-Filename`).
///
/// Since issue #829 it is ALSO the target itself for a block-less upload: with
/// no `X-Active-Block` there is no other target and no other scope, so the
/// header becomes required instead of advisory.
const DECLARED_SEASON_HEADER: &str = "x-declared-season";

/// The block whose season is the AI-import scope (issue #771).
///
/// Optional since issue #829: an upload that omits it must declare
/// [`DECLARED_SEASON_HEADER`] instead.
const ACTIVE_BLOCK_HEADER: &str = "x-active-block";

/// Wire documentation of [`DECLARED_SEASON_HEADER`] — one text for both upload
/// routes, so the two cannot drift.
const DECLARED_SEASON_HEADER_DOC: &str = "Optional season id the client resolved as the \
    import target (issue #771). With `X-Active-Block` the server compares it with the \
    season owning that block and refuses a mismatch with 409 `ai-import.scope-mismatch`. \
    Without `X-Active-Block` the header becomes REQUIRED (issue #829): it is then the \
    upload's authorization scope, the job starts block-less, and the block is attached \
    later via `PUT /v1/ai-import/jobs/{id}/target`.";

/// Wire documentation of [`ACTIVE_BLOCK_HEADER`] — shared by both upload routes.
const ACTIVE_BLOCK_HEADER_DOC: &str = "Optional block whose owning season scopes this upload \
    (issue #771). Optional since issue #829: omit it and send `X-Declared-Season` to start a \
    block-less job whose target block is attached later. Missing both headers is a 400.";

/// Build the job's target snapshot (issue #771) from the read models the API
/// edge already resolves: the block's own number plus its season's number.
///
/// Best-effort by design: the target is display metadata, so a failed season
/// read degrades the whole snapshot to `None` (the wire renders `null`) instead
/// of blocking an upload whose write target is already authorized — the same
/// discipline as audit metadata resolution.
async fn resolve_ai_import_target<P: Ports>(
    state: &AppState<P>,
    block: &breakdown_core::block::BlockView,
) -> Option<breakdown_core::ai::AiImportTarget> {
    match state
        .ports
        .season_repo()
        .find_by_id(block.season_id.0)
        .await
    {
        Ok(season) => Some(breakdown_core::ai::AiImportTarget {
            season_id: block.season_id,
            season_number: season.number,
            block_number: Some(block.number),
        }),
        Err(error) => {
            tracing::warn!(
                season_id = %block.season_id.0,
                %error,
                "could not resolve the AI import target season; job carries no target snapshot"
            );
            None
        }
    }
}

/// The block-less arm's target snapshot (issue #829).
///
/// Unlike [`resolve_ai_import_target`] this is NOT best-effort: the declared
/// season IS the job's authorization scope, so its number has to be known — and
/// it already is, because the season row was loaded and authorized before the
/// job row exists. The block number stays `None` until the attach.
fn season_only_ai_import_target(season: &SeasonView) -> breakdown_core::ai::AiImportTarget {
    breakdown_core::ai::AiImportTarget {
        season_id: SeasonId::from_uuid(season.id),
        season_number: season.number,
        block_number: None,
    }
}

/// Refuse an upload whose declared season does not own the active block
/// (issue #771).
///
/// Absent or unparsable declarations are NOT errors: the header is advisory
/// metadata from a client that resolved a season, and a client that cannot
/// spell it must still be able to import (same degradation rule as
/// `X-Document-Filename`). Only a well-formed declaration that contradicts the
/// authoritative block is refused.
fn check_declared_ai_season(
    headers: &HeaderMap,
    block: &breakdown_core::block::BlockView,
) -> Result<(), ApiError> {
    let Some(raw) = headers
        .get(DECLARED_SEASON_HEADER)
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(());
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let Ok(declared) = Uuid::parse_str(raw) else {
        tracing::debug!(
            declared = %raw,
            "ignoring unparsable declared AI import season"
        );
        return Ok(());
    };
    if declared == block.season_id.0 {
        return Ok(());
    }
    Err(ApiError::AiImportScopeMismatch(
        "declared season does not own the active block",
    ))
}

/// The season a job's operations are scoped by (issue #829).
///
/// Before #829 this was "the season owning `job.block_id`", which made the gate
/// a silent no-op for a block-less job: `apply_ai_import` calls this helper as
/// its ONLY authorization check, so a job without a block would have let any
/// authenticated caller apply into an episode of a season they hold no role in
/// (the handler's own comment claimed otherwise; nothing enforced it). The
/// block-less upload this change introduces is what makes that state reachable,
/// so the scope moves with it.
///
/// The target snapshot's season is the scope, because every upload resolves one:
/// a block-scoped upload from the block's owning season, a block-less one from
/// `X-Declared-Season`. The block read stays as the fallback for a pre-#771 row,
/// whose target genuinely is unknown and must not be invented.
async fn ai_job_scope_season<P: Ports>(
    state: &AppState<P>,
    job: &breakdown_core::ai::AiImportJob,
) -> Result<Option<SeasonId>, ApiError> {
    if let Some(target) = job.target.as_ref() {
        return Ok(Some(target.season_id));
    }
    match job.block_id {
        Some(block_id) => {
            let block = state.ports.block_repo().find_by_id(block_id.0).await?;
            Ok(Some(block.season_id))
        }
        // A pre-#771 row without a block has no reconstructable season: keep the
        // documented owner-only behaviour rather than guessing one.
        None => Ok(None),
    }
}

async fn authorize_ai_job<P: Ports>(
    state: &AppState<P>,
    current_user: &CurrentUser,
    job: &breakdown_core::ai::AiImportJob,
    action: Action,
) -> Result<(), ApiError> {
    if job.user_id != current_user.sub {
        return Err(forbidden_ai_job());
    }
    if let Some(season_id) = ai_job_scope_season(state, job).await? {
        // AUTHZ-GATE: AI job status/preview/apply is privileged — the caller
        // must hold an active piece-dept role in the job's TARGET season, decided
        // via the (fallible) season policy so a read-model failure is a mapped
        // error instead of a silent 403.
        let decision = state
            .authorization_policy
            .authorize_season_result(&SeasonAuthContext {
                actor: current_user.sub.clone(),
                season_id,
                action,
            })
            .await?;
        if decision != PolicyDecision::Allow {
            return Err(forbidden_ai_job());
        }
    }
    Ok(())
}

fn digest_hex(body: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(body);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        // Writing into a `String` cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn ai_dedup_key(
    user_id: &UserId,
    kind: DocumentKind,
    format: SourceFormat,
    digest: &str,
) -> String {
    // The declared format is part of the identity: identical bytes declared
    // as CSV vs. PDF/plain-text route to different extraction paths, so a
    // re-upload with a different Content-Type must enqueue a distinct job
    // (issue #221).
    format!(
        "{}|{}|{}|{digest}",
        user_id.as_str(),
        kind.as_str(),
        format.as_str()
    )
}

async fn enqueue_ai_upload<P: Ports>(
    state: &AppState<P>,
    current_user: CurrentUser,
    headers: HeaderMap,
    body: Bytes,
    kind: DocumentKind,
) -> ApiResult<AiImportJobId> {
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    // Capture the declared document format from the upload's Content-Type so
    // the worker can route CSV natively and PDF/plain-text through the LLM
    // extraction path (issue #221). The callers gate the content type before
    // reaching this helper; a format that slips through is rejected rather
    // than defaulted, so a mislabelled upload cannot silently take the wrong
    // extraction path.
    let source_format = match request_content_type(&headers).as_str() {
        "text/csv" => SourceFormat::Csv,
        "application/pdf" => SourceFormat::Pdf,
        "text/plain" => SourceFormat::PlainText,
        other => {
            tracing::warn!(content_type = %other, "unsupported AI import content type");
            return Err(ApiError::AiImportUnsupportedMediaType(
                "unsupported AI import content type; expected text/csv, application/pdf or text/plain",
            ));
        }
    };
    let upload_target = authorize_ai_upload_target(state, &current_user, &headers).await?;
    // Issue #771: a client that resolved an explicit import target declares
    // the season it intends to import into. The header stays authoritative, so
    // a contradiction is refused here — before a document is stored or a job
    // row exists — instead of writing the import into another season's block.
    // A block-less upload (#829) has already resolved and authorized its season
    // from that same header, so there is nothing left to contradict.
    let (block_id, target) = match &upload_target {
        AiUploadTarget::Block(block) => {
            check_declared_ai_season(&headers, block)?;
            (
                Some(BlockId::from_uuid(block.id)),
                resolve_ai_import_target(state, block).await,
            )
        }
        AiUploadTarget::Season(season) => (None, Some(season_only_ai_import_target(season))),
    };
    // Use the bound resolved once into AppState (shared with the extractor
    // limit in `routes()`); no per-request environment reads.
    if body.len() as u64 > state.ai_import_max_document_bytes {
        return Err(ApiError::PayloadTooLarge(
            "AI import document exceeds the configured size limit",
        ));
    }
    let digest = digest_hex(&body);
    let job_id = AiImportJobId::new();
    let source_handle = state
        .ports
        .ai_document_store()
        .put_source(job_id, body.to_vec())
        .await?;
    let result = state
        .ports
        .ai_import_queue()
        .enqueue(AiImportEnqueueRequest {
            // Issue #871: no breaker snapshot in this fixture — the job is
            // never breaker-filtered, which is the honest degradation.
            provider: None,
            model: None,
            id: job_id,
            user_id: current_user.sub.clone(),
            document_kind: kind,
            source_format,
            // #829: `None` for a block-less upload — the block is attached
            // later, and the queue's dedup key does not include it.
            block_id,
            target,
            dedup_key: ai_dedup_key(&current_user.sub, kind, source_format, &digest),
            document_digest: digest,
            source_handle: source_handle.clone(),
            source_file_name: request_document_file_name(&headers),
        })
        .await?;
    let (status, id) = match result {
        AiImportEnqueueResult::Enqueued(id) => (StatusCode::ACCEPTED, id),
        AiImportEnqueueResult::Existing(id) => {
            // The bytes were stored under the freshly generated `job_id` before
            // the dedup lookup; the existing job references its own source
            // document, so this new handle is orphaned — remove it to avoid
            // leaking one full document per duplicate re-upload.
            if let Err(error) = state
                .ports
                .ai_document_store()
                .delete_source(&source_handle)
                .await
            {
                tracing::warn!(%error, "failed to remove orphaned AI import source document");
            }
            (StatusCode::OK, id)
        }
    };
    Ok((status, Json(id)))
}

/// Normalize the raw `Content-Type` header: lowercase + trimmed media type
/// without parameters, so `TEXT/CSV` and `text/csv ; charset=utf-8` both
/// match `text/csv`. Media types are case-insensitive (RFC 9110), and the
/// parameter list after `;` is not part of the type.
fn request_content_type(headers: &HeaderMap) -> String {
    headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// The optional display name of an uploaded document (issue #763).
///
/// The upload body is the document itself, so the name cannot ride inside it
/// without breaking the raw-body contract. It travels as a header instead:
/// HTTP header values are ASCII, so the client percent-encodes the UTF-8 name
/// ("Erlösung Skript.pdf" → `Erl%C3%B6sung%20Skript.pdf`) and the edge decodes
/// it before sanitizing.
const DOCUMENT_FILENAME_HEADER: &str = "x-document-filename";

/// Wire documentation of [`DOCUMENT_FILENAME_HEADER`] — one text for both
/// upload routes, so the two cannot drift.
const DOCUMENT_FILENAME_HEADER_DOC: &str = "Percent-encoded UTF-8 name of the uploaded document \
    (issue #763). Optional: absent means the job carries no name. The server \
    sanitizes it (basename only, no control characters, at most 200 characters) \
    before storing it as the job's `source_file_name`.";

/// Read the optional document display name off an upload request (issue #763).
///
/// Every malformed input degrades to `None` — never to an error: the name is
/// display metadata, and a client that cannot spell a header must still be able
/// to import a document. Non-UTF-8 percent sequences, non-ASCII raw bytes and
/// names that sanitize to nothing all mean "no name", which the job stores as
/// `NULL` (an honest absence the UI already renders as the kind/date title).
fn request_document_file_name(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(DOCUMENT_FILENAME_HEADER)?.to_str().ok()?;
    if !percent_escapes_are_valid(raw) {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    breakdown_core::ai::sanitize_source_file_name(&decoded)
}

/// Whether every `%` in a percent-encoded value starts a two-hex-digit escape.
///
/// `percent_decode_str` is deliberately lenient: an invalid escape such as
/// `script%GG.pdf` is passed through as the literal text `%GG`, which the job
/// would then store as if the caller had meant it (CodeRabbit review). A
/// malformed value is a malformed *name*, so it degrades to "no name" like every
/// other unparsable input instead of leaking escape syntax into the UI.
fn percent_escapes_are_valid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            match bytes.get(index + 1..index + 3) {
                Some(pair) if pair.iter().all(u8::is_ascii_hexdigit) => index += 3,
                _ => return false,
            }
        } else {
            index += 1;
        }
    }
    true
}

#[utoipa::path(
    post,
    path = "/ai-import/scripts",
    params(
        ("X-Active-Block" = Option<String>, Header, description = ACTIVE_BLOCK_HEADER_DOC),
        ("X-Document-Filename" = Option<String>, Header, description = DOCUMENT_FILENAME_HEADER_DOC),
        ("X-Declared-Season" = Option<String>, Header, description = DECLARED_SEASON_HEADER_DOC)
    ),
    request_body(content = String, content_type = "application/pdf"),
    responses(
        (status = 200, body = AiImportJobId, description = "Duplicate upload — existing job id"),
        (status = 202, body = AiImportJobId, description = "Job enqueued"),
        (status = 400, body = ProblemDetails, description = "Neither X-Active-Block nor X-Declared-Season was sent"),
        (status = 404, body = ProblemDetails, description = "AI import disabled, or the declared season does not exist"),
        (status = 409, body = ProblemDetails, description = "Declared season does not own the active block"),
        (status = 413, body = ProblemDetails, description = "Document exceeds the configured size limit"),
        (status = 415, body = ProblemDetails, description = "Unsupported media type"),
        (status = 403, body = ProblemDetails, description = "Not authorized")
    )
)]
pub async fn upload_ai_script<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<AiImportJobId> {
    // AUTHZ-GATE: script uploads require active piece-department membership.
    let content_type = request_content_type(&headers);
    if content_type != "application/pdf" {
        return Err(ApiError::AiImportUnsupportedMediaType(
            "script imports require application/pdf",
        ));
    }
    enqueue_ai_upload(&state, current_user, headers, body, DocumentKind::Script).await
}

#[utoipa::path(
    post,
    path = "/ai-import/schedules",
    params(
        ("X-Active-Block" = Option<String>, Header, description = ACTIVE_BLOCK_HEADER_DOC),
        ("X-Document-Filename" = Option<String>, Header, description = DOCUMENT_FILENAME_HEADER_DOC),
        ("X-Declared-Season" = Option<String>, Header, description = DECLARED_SEASON_HEADER_DOC)
    ),
    request_body(
        content = String,
        content_type = "application/pdf",
        content_type = "text/csv",
        content_type = "text/plain"
    ),
    responses(
        (status = 200, body = AiImportJobId, description = "Duplicate upload — existing job id"),
        (status = 202, body = AiImportJobId, description = "Job enqueued"),
        (status = 400, body = ProblemDetails, description = "Neither X-Active-Block nor X-Declared-Season was sent"),
        (status = 404, body = ProblemDetails, description = "AI import disabled, or the declared season does not exist"),
        (status = 409, body = ProblemDetails, description = "Declared season does not own the active block"),
        (status = 413, body = ProblemDetails, description = "Document exceeds the configured size limit"),
        (status = 415, body = ProblemDetails, description = "Unsupported media type"),
        (status = 403, body = ProblemDetails, description = "Not authorized")
    )
)]
pub async fn upload_ai_schedule<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<AiImportJobId> {
    // AUTHZ-GATE: schedule uploads require active piece-department membership.
    let content_type = request_content_type(&headers);
    if !matches!(
        content_type.as_str(),
        "application/pdf" | "text/csv" | "text/plain"
    ) {
        return Err(ApiError::AiImportUnsupportedMediaType(
            "schedule imports require text/csv, application/pdf or text/plain",
        ));
    }
    enqueue_ai_upload(&state, current_user, headers, body, DocumentKind::Schedule).await
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiImportJobResponse {
    pub job: breakdown_core::ai::AiImportJob,
}

#[utoipa::path(
    get,
    path = "/ai-import/jobs/{id}",
    params(("id" = Uuid, Path)),
    responses((status = 200, body = AiImportJobResponse), (status = 404, body = ProblemDetails))
)]
pub async fn get_ai_import_job<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
) -> Result<Response, ApiError> {
    // AUTHZ-GATE: job status is visible only to its submitting user.
    let job = state.ports.ai_import_queue().get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    authorize_ai_job(&state, &current_user, &job, Action::Read).await?;
    Ok(no_store_json(StatusCode::OK, AiImportJobResponse { job }))
}

/// Keep-alive cadence of the SSE stream (issue #664, ADR-038 D1): well under
/// typical reverse-proxy idle timeouts (60 s+); the client's read-idle
/// watchdog is 2× this value.
const SSE_KEEP_ALIVE_SECS: u64 = 30;

/// Push-based job progress stream (issue #664, ADR-038 D1).
///
/// Snapshot-first: the first frame on every initial connect AND every
/// `Last-Event-ID` reconnect is the full authoritative
/// [`AiImportJobResponse`] — no catch-up polling and no server-side replay
/// buffer are needed (the header is accepted per the SSE contract, but a
/// fresh snapshot makes replaying old events unnecessary).
///
/// Subsequent frames are pushed via the queue's storage-agnostic
/// [`subscribe`](breakdown_core::ai::AiImportQueue::subscribe) wake-up port;
/// every frame re-reads the authoritative row, so duplicate notifications
/// (local hub + echoed `pg_notify`) and receiver lag are harmless.
///
/// The stream closes immediately after emitting a frame whose job status is
/// terminal (`succeeded`, `dead_letter`, `payload_unavailable`); retryable
/// `failed` keeps it open across the backoff window.
#[utoipa::path(
    get,
    path = "/ai-import/jobs/{id}/events",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "SSE stream of AiImportJobResponse frames (event: job)",
            content_type = "text/event-stream"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Job not found or AI import disabled")
    )
)]
pub async fn stream_ai_import_job_events<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    // Accepted per the SSE contract; snapshot-first makes the value
    // informational (no replay buffer is consulted).
    let _last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok());

    let queue = state.ports.ai_import_queue().clone();
    // Subscribe BEFORE reading the snapshot (race-free subscription order):
    // a transition committed between the initial read and the stream loop
    // start then wakes the stream instead of being missed.
    let wakeups = queue.subscribe(id);
    let job = queue.get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    // AUTHZ-GATE: the SSE stream is privileged exactly like the single-job
    // read — the caller must own the job (and hold an active piece-dept
    // role in the job's season). Runs BEFORE the stream opens so a rejected
    // caller gets a problem document, not an open text/event-stream.
    authorize_ai_job(&state, &current_user, &job, Action::Read).await?;

    let stream = sse_job_stream(queue, id, job, wakeups);
    let mut response = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(SSE_KEEP_ALIVE_SECS))
                .text("keep-alive"),
        )
        .into_response();
    // Anti-buffering headers (ADR-038 D1): `no-transform` per RFC 9111
    // §5.2.2.4 stops enterprise ADCs from gzip-compressing/transforming the
    // stream; `X-Accel-Buffering: no` disables nginx-style response
    // buffering.
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    headers.insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(response)
}

/// Watermark of one emitted SSE frame: the job's status + `updated_at`.
/// Duplicate wake-ups (local hub + echoed `pg_notify`) compare equal and
/// never emit a second frame; `updated_at` changes on every fenced write,
/// including pure progress updates.
type JobWatermark = (String, jiff::Timestamp);

/// Interior state of the SSE unfold loop.
struct SseJobStream<Q: AiImportQueue> {
    queue: Q,
    id: AiImportJobId,
    wakeups: std::pin::Pin<Box<dyn futures::Stream<Item = AiImportJobId> + Send>>,
    /// Snapshot waiting to be emitted (initial connect / reconnect).
    pending: Option<breakdown_core::ai::AiImportJob>,
    last_emitted: Option<JobWatermark>,
    /// Set after emitting a terminal frame; the next loop pass closes.
    done: bool,
}

/// Build the per-job SSE frame stream (see [`stream_ai_import_job_events`]).
fn sse_job_stream<Q>(
    queue: Q,
    id: AiImportJobId,
    initial: breakdown_core::ai::AiImportJob,
    wakeups: std::pin::Pin<Box<dyn futures::Stream<Item = AiImportJobId> + Send>>,
) -> impl futures::Stream<Item = Result<Event, std::convert::Infallible>> + Send
where
    Q: AiImportQueue + Send + Sync + 'static,
{
    futures::stream::unfold(
        SseJobStream {
            queue,
            id,
            wakeups,
            pending: Some(initial),
            last_emitted: None,
            done: false,
        },
        |mut state| async move {
            loop {
                if state.done {
                    // Terminal frame already delivered — close the stream.
                    return None;
                }
                let job = if let Some(job) = state.pending.take() {
                    job
                } else {
                    // Keep-alive comment frames are emitted independently by
                    // axum's `KeepAlive`; this loop only advances on wake-ups.
                    state.wakeups.as_mut().next().await?;

                    match state.queue.get(state.id).await {
                        Ok(Some(job)) => job,
                        // Job deleted while watching (issue #671 route):
                        // end the stream — there is nothing left to push.
                        Ok(None) => return None,
                        // Transient read failure: skip the frame and wait
                        // for the next wake-up rather than tearing the
                        // stream down.
                        Err(error) => {
                            tracing::warn!(
                                job_id = %state.id.as_uuid(),
                                %error,
                                "failed to re-read AI import job for SSE frame; waiting for the next wake-up"
                            );
                            continue;
                        }
                    }
                };
                let watermark: JobWatermark = (job.status.as_str().to_owned(), job.updated_at);
                if state.last_emitted.as_ref() == Some(&watermark) {
                    // Duplicate notification (local hub + echoed pg_notify):
                    // nothing changed since the last frame.
                    continue;
                }
                state.done = job.status.is_terminal();
                state.last_emitted = Some(watermark);
                let event_id = job.updated_at.as_microsecond().to_string();
                match serde_json::to_string(&AiImportJobResponse { job }) {
                    Ok(payload) => {
                        let event = Event::default().event("job").id(event_id).data(payload);
                        return Some((Ok(event), state));
                    }
                    Err(error) => {
                        // Serialization cannot realistically fail for a
                        // DB-backed view; log-and-close rather than poison.
                        tracing::error!(
                            job_id = %state.id.as_uuid(),
                            %error,
                            "failed to serialize AI import job SSE frame; closing stream"
                        );
                        return None;
                    }
                }
            }
        },
    )
}

/// Keep-alive/tick cadence of the apply stream (issue #762).
///
/// The apply stream additionally *re-reads* on this tick: it must be able to
/// notice that a run's payload went stale (the process died) or that no run
/// ever started, without holding a connection open forever.
///
/// Public because the stream's tests bound a wake-up frame against it: a
/// frame delivered by the tick cannot beat the tick interval, so the bound is
/// the one place a test may name the cadence (AGENTS.md §4 — no wall-clock
/// gates in tests, and no second literal that could drift from this one).
pub const SSE_APPLY_TICK_SECS: u64 = 30;

/// How many idle ticks the apply stream waits for a run to start before it
/// gives up (2 min). A client subscribes a moment before its `POST` lands, so
/// an immediate close would race; waiting forever would leak a connection for
/// a preview nobody applies.
const SSE_APPLY_IDLE_TICKS: u64 = 4;

/// Push-based **apply-run** progress stream (issue #762).
///
/// Why a second stream: an apply is a `POST` against a job that is already
/// `succeeded`, so the job stream has closed by the time the apply starts — the
/// job's status never changes during the run. This endpoint streams the run's
/// own state (`AiImportJob.apply_progress`) instead, with the same contract as
/// the job stream:
///
/// * snapshot-first — the first frame is the current run state, so a
///   reconnecting client needs no replay buffer;
/// * subsequent frames are pushed through the queue's wake-up port, and every
///   frame re-reads the authoritative row (duplicate notifications are
///   harmless);
/// * anti-buffering headers identical to the job stream.
///
/// The stream ends when the run ends: the worker clears `apply_progress` on
/// every exit path, and the final frame carries `null`. Two defensive rules
/// bound a stream that would otherwise never see that event:
///
/// * the stream waits (instead of closing) while no run has started yet — a
///   client may subscribe a moment before its `POST` reaches the handler — and
///   closes after [`SSE_APPLY_TICK_SECS`] worth of ticks with nothing to say;
/// * a run payload older than
///   [`ApplyProgress::STALE_AFTER`](breakdown_core::ai::ApplyProgress) is
///   treated as finished, so a crashed apply cannot pin a connection open.
#[utoipa::path(
    get,
    path = "/ai-import/jobs/{id}/apply-events",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "SSE stream of ApplyProgressFrame frames (event: apply)",
            content_type = "text/event-stream"),
        (status = 403, body = ProblemDetails, description = "Not authorized"),
        (status = 404, body = ProblemDetails, description = "Job not found or AI import disabled")
    )
)]
pub async fn stream_ai_import_apply_events<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    // Accepted per the SSE contract; snapshot-first makes it informational.
    let _last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok());

    let queue = state.ports.ai_import_queue().clone();
    let job = queue.get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    // AUTHZ-GATE: the apply stream is privileged exactly like the single-job
    // read and like the apply itself — ownership plus an active piece-dept
    // role in the job's season, evaluated BEFORE the stream opens so a
    // rejected caller gets a problem document instead of a text/event-stream.
    authorize_ai_job(&state, &current_user, &job, Action::Read).await?;

    // The run counter is read BEFORE the subscription, while the SNAPSHOT is
    // read after it. Both halves are deliberate (issue #800 review):
    //
    // * a baseline read after `subscribe` would absorb a run that claims and
    //   clears inside the subscribe-to-read window: the counter it bumped would
    //   become the baseline, the stream would classify the slot as `Idle` and
    //   close without the documented final `null` frame — exactly the defect the
    //   counter exists to fix, just in a narrower window;
    // * a snapshot read before `subscribe` would miss a write in the opposite
    //   direction (the first frame would be stale until the next tick). Reading
    //   it after the subscription keeps the first frame as fresh as the job
    //   stream's.
    let baseline_seq = queue
        .apply_run_state(id)
        .await?
        .map_or(0, |state| state.seq);
    let wakeups = queue.subscribe(id);
    let run_state = match queue.apply_run_state(id).await? {
        Some(state) => state,
        // The job exists but the adapter reports no slot: fall back to the job
        // read so the snapshot still names the payload it published. A job DTO
        // carries no claim instant, so `owner_claimed_at` stays `None` — the
        // row's `updated_at` is not a substitute (issue #863 review: a late
        // write from a previous run can advance it).
        None => breakdown_core::ai::ApplyRunState {
            owner: None,
            result_run_id: None,
            seq: 0,
            progress: job.apply_progress.clone(),
            owner_claimed_at: None,
            // The slot state and its persisted outcome come straight from the
            // job view (issue #899): an adapter without a slot still has to be
            // able to tell a finished run from a pending one.
            state: job.apply_state,
            result: job.apply_result.clone(),
        },
    };
    let stream = sse_apply_stream(queue, id, run_state, baseline_seq, wakeups);
    let mut response = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(SSE_KEEP_ALIVE_SECS))
                .text("keep-alive"),
        )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    headers.insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(response)
}

/// Interior state of the apply-stream unfold loop.
struct SseApplyStream<Q: AiImportQueue> {
    queue: Q,
    id: AiImportJobId,
    wakeups: std::pin::Pin<Box<dyn futures::Stream<Item = AiImportJobId> + Send>>,
    /// Snapshot waiting to be emitted (initial connect / reconnect).
    pending: Option<breakdown_core::ai::ApplyRunState>,
    last_emitted: Option<ApplyWatermark>,
    /// The job's run counter as observed BEFORE this stream subscribed. A later
    /// read that is higher proves a run started — even one that also finished
    /// before the first frame reached us (issue #800 #2), including one that
    /// claimed and cleared inside the subscribe-to-read window.
    baseline_seq: i64,
    /// True once a live run was observed; only then does "no payload" mean
    /// "the run finished" instead of "nothing started yet".
    saw_run: bool,
    /// Consecutive idle ticks without a run; bounds a stream opened outside an
    /// apply run.
    idle_ticks: u64,
    done: bool,
}

/// Watermark of one emitted apply frame: the payload's presence, the run that
/// published it and its `updated_at`. A re-read that changed none of them emits
/// nothing.
///
/// The run identity belongs in it because a re-apply resets the counters: two
/// runs can legitimately publish the same `updated_at` (a fast run right after
/// another), and without the run id the second one's frames would be dropped as
/// duplicates.
type ApplyWatermark = (
    bool,
    Option<breakdown_core::ai::ApplyRunId>,
    Option<jiff::Timestamp>,
);

/// What the stream decided about the current row (issue #762).
///
/// Public so the apply stream's close/emit conditions can be unit-tested
/// without a stream, a timer or a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyStreamVerdict {
    /// A live run is in flight: emit the payload.
    Running(breakdown_core::ai::ApplyProgress),
    /// The run ended: emit the terminal frame carrying the **persisted
    /// outcome** and close (issue #899, design D4).
    ///
    /// This is what a late attach reads: a client that opens the stream after
    /// the run finished gets the counters (or the failure code) immediately
    /// instead of an idle window followed by nothing.
    Terminal(Option<breakdown_core::ai::ApplyRunOutcome>),
    /// The run ended without a persisted outcome (or its payload went stale —
    /// the process died): emit a final `null` frame and close. The pre-#899
    /// behaviour, kept for the states the slot cannot describe.
    Finished,
    /// Nothing started yet: wait for a wake-up or the next tick.
    Idle,
}

/// Classify the current row for the apply stream. Pure apart from `now`, so
/// the close condition is unit-testable without a stream or a clock.
/// The run identity a stream frame reports (review of #899).
///
/// One rule, one place: while a run is **live** its ownership is the answer;
/// once it finished, ownership is released (so the slot frees immediately) and
/// the run recorded next to the persisted outcome answers instead. A client
/// compares this against the id its `202` returned before believing an outcome
/// is its own, so getting it wrong means reporting a stranger's import.
///
/// Extracted so the mapping is testable without a socket — the PostgreSQL test
/// proves what the slot holds, the API test proves what the frame reports.
pub fn apply_frame_run_id(
    slot: &breakdown_core::ai::ApplyRunState,
) -> Option<breakdown_core::ai::ApplyRunId> {
    slot.owner.or(slot.result_run_id)
}

pub fn classify_apply_run(
    run_state: &breakdown_core::ai::ApplyRunState,
    baseline_seq: i64,
    saw_run: bool,
    now: jiff::Timestamp,
) -> ApplyStreamVerdict {
    // A finished run is decided by the SLOT, before any payload heuristic: the
    // persisted outcome outlives the run (design D4), and a stream that
    // attached after the fact must get it without waiting out an idle window.
    // This also covers the case the payload heuristics cannot describe — a run
    // that failed before its first frame and still owes its `code`.
    if run_state.state.is_terminal() {
        return ApplyStreamVerdict::Terminal(run_state.result.clone());
    }
    // Cloned because the verdict owns the payload it emits; the state itself
    // stays borrowed so the caller keeps its counters.
    match run_state.progress.clone() {
        Some(progress) if !progress.is_stale_at(now) => ApplyStreamVerdict::Running(progress),
        // A payload we watched go stale is a finished run: the process that
        // owned it is gone. The heartbeat keeps a live run's payload fresh, so
        // this now means "the process died" rather than "this row is slow".
        Some(_) => ApplyStreamVerdict::Finished,
        // A run owns the slot but has not published yet (the claim lands
        // before the worker's first frame). Keep waiting: classifying this as
        // finished would end the stream for a run that has just started.
        None if run_state.owner.is_some() => ApplyStreamVerdict::Idle,
        None if saw_run => ApplyStreamVerdict::Finished,
        // The case that used to hang: a run started AND cleared between two
        // reads, so this stream never emitted a frame for it. The counter says
        // it happened, so the documented final `null` frame is owed now
        // (issue #800 #2).
        None if run_state.advanced_since(baseline_seq) => ApplyStreamVerdict::Finished,
        None => ApplyStreamVerdict::Idle,
    }
}

/// Build the per-job apply frame stream (see
/// [`stream_ai_import_apply_events`]).
fn sse_apply_stream<Q>(
    queue: Q,
    id: AiImportJobId,
    initial: breakdown_core::ai::ApplyRunState,
    baseline_seq: i64,
    wakeups: std::pin::Pin<Box<dyn futures::Stream<Item = AiImportJobId> + Send>>,
) -> impl futures::Stream<Item = Result<Event, std::convert::Infallible>> + Send
where
    Q: AiImportQueue + Send + Sync + 'static,
{
    futures::stream::unfold(
        SseApplyStream {
            queue,
            id,
            wakeups,
            // The pre-subscribe counter (see the handler): anything above it is
            // a run this stream must report on, even if its payload is already
            // gone.
            baseline_seq,
            pending: Some(initial),
            last_emitted: None,
            saw_run: false,
            idle_ticks: 0,
            done: false,
        },
        |mut state| async move {
            loop {
                if state.done {
                    return None;
                }
                let snapshot: breakdown_core::ai::ApplyRunState =
                    if let Some(run_state) = state.pending.take() {
                        run_state
                    } else {
                        // Wake on a state/progress write, but never wait
                        // forever: the tick re-reads so a stale run or an
                        // apply that never started still ends the stream.
                        match tokio::time::timeout(
                            Duration::from_secs(SSE_APPLY_TICK_SECS),
                            state.wakeups.as_mut().next(),
                        )
                        .await
                        {
                            Ok(Some(_)) => {}
                            // The wake-up stream ended (job deleted, runtime
                            // shutdown): close.
                            Ok(None) => return None,
                            Err(_elapsed) => {
                                state.idle_ticks = state.idle_ticks.saturating_add(1);
                            }
                        }
                        match state.queue.apply_run_state(state.id).await {
                            Ok(Some(run_state)) => run_state,
                            // Job deleted while watching (issue #671 route):
                            // nothing left to stream.
                            Ok(None) => return None,
                            Err(error) => {
                                tracing::warn!(
                                    job_id = %state.id.as_uuid(),
                                    %error,
                                    "failed to re-read AI import job for an apply frame; \
                                     waiting for the next wake-up"
                                );
                                continue;
                            }
                        }
                    };

                let verdict = classify_apply_run(
                    &snapshot,
                    state.baseline_seq,
                    state.saw_run,
                    jiff::Timestamp::now(),
                );
                let watermark: ApplyWatermark = match &verdict {
                    ApplyStreamVerdict::Running(progress) => {
                        (true, Some(progress.run_id), Some(progress.updated_at))
                    }
                    ApplyStreamVerdict::Terminal(_)
                    | ApplyStreamVerdict::Finished
                    | ApplyStreamVerdict::Idle => (false, None, None),
                };
                if matches!(verdict, ApplyStreamVerdict::Idle) {
                    // Nothing started: do not emit an empty frame forever, and
                    // close once waiting has clearly outlived the POST.
                    if state.idle_ticks >= SSE_APPLY_IDLE_TICKS {
                        return None;
                    }
                    continue;
                }
                if state.last_emitted.as_ref() == Some(&watermark) {
                    // Duplicate notification (local hub + echoed pg_notify) or
                    // an unrelated job write: nothing changed for the run.
                    continue;
                }
                let payload = match &verdict {
                    ApplyStreamVerdict::Running(progress) => Some(progress.clone()),
                    _ => None,
                };
                // The terminal frame's outcome (issue #899). `None` for a run
                // whose slot carries no persisted result — the honest "ended,
                // no report available" the client renders as such.
                let outcome = match &verdict {
                    ApplyStreamVerdict::Terminal(outcome) => outcome.clone(),
                    _ => None,
                };
                state.saw_run = state.saw_run || payload.is_some();
                state.done = matches!(
                    verdict,
                    ApplyStreamVerdict::Finished | ApplyStreamVerdict::Terminal(_)
                );
                state.last_emitted = Some(watermark);
                let frame = breakdown_core::ai::ApplyProgressFrame {
                    job_id: state.id,
                    // The run this frame is about: the live owner while a run
                    // is going, and — once it finished — the run recorded next
                    // to the outcome. `payload.run_id` would not do (a terminal
                    // frame carries no payload), and a null id here is what let
                    // a client attribute a later run's result to its own
                    // (issue #899 review).
                    run_id: apply_frame_run_id(&snapshot),
                    apply_progress: payload,
                    apply_state: snapshot.state,
                    apply_result: outcome,
                };
                let event_id = frame.apply_progress.as_ref().map_or_else(
                    || state.id.as_uuid().to_string(),
                    |p| format!("{}-{}", p.run_id.as_uuid(), p.updated_at.as_microsecond()),
                );
                match serde_json::to_string(&frame) {
                    Ok(data) => {
                        let event = Event::default().event("apply").id(event_id).data(data);
                        return Some((Ok(event), state));
                    }
                    Err(error) => {
                        tracing::error!(
                            job_id = %state.id.as_uuid(),
                            %error,
                            "failed to serialize an AI import apply frame; closing stream"
                        );
                        return None;
                    }
                }
            }
        },
    )
}

/// Stored-row scan window for `list_ai_import_jobs` (issue #337 review).
///
/// Every `list_for_user` backend clamps `LIMIT` to `1..=100`, so a wider
/// window would silently shrink to 100 rows and could stall the visible-page
/// scan loop that pages past gate-denied rows.
const AI_JOB_LIST_SCAN_PAGE: i64 = 100;

#[utoipa::path(
    get,
    path = "/ai-import/jobs",
    params(ListParams),
    responses((status = 200, body = Vec<AiImportJobResponse>), (status = 400, body = ProblemDetails))
)]
pub async fn list_ai_import_jobs<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Query(params): Query<ListParams>,
) -> Result<Response, ApiError> {
    // AUTHZ-GATE: the caller's own jobs only (`user_id` filter); each row is
    // additionally passed through the per-job season gate so a revoked
    // membership hides the job here exactly as it 403s the single-job view.
    // Rows denied by the gate are skipped, not fatal: the list stays usable
    // when one job's block is gone. Infra failures still propagate.
    //
    // The gate runs *before* pagination: `LIMIT`/`OFFSET` slice the visible
    // rows, never the stored rows, so denied rows ahead of the window cannot
    // punch holes into (or empty out) the page. The store is scanned in
    // bounded `AI_JOB_LIST_SCAN_PAGE` windows until the visible window is
    // full or the store is exhausted.
    let limit = params.limit.unwrap_or(50).clamp(1, 100) as usize;
    let offset = params.offset.unwrap_or(0).max(0) as usize;
    let needed = offset.saturating_add(limit);
    let mut visible: Vec<AiImportJobResponse> = Vec::new();
    let mut stored_offset: i64 = 0;
    loop {
        let stored = state
            .ports
            .ai_import_queue()
            .list_for_user(&current_user.sub, AI_JOB_LIST_SCAN_PAGE, stored_offset)
            .await?;
        let fetched = stored.len();
        for job in stored {
            match authorize_ai_job(&state, &current_user, &job, Action::Read).await {
                Ok(()) => {
                    visible.push(AiImportJobResponse { job });
                    if visible.len() >= needed {
                        break;
                    }
                }
                Err(ApiError::AiImportForbidden(_) | ApiError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        if visible.len() >= needed || fetched < AI_JOB_LIST_SCAN_PAGE as usize {
            break;
        }
        stored_offset += fetched as i64;
    }
    let page: Vec<AiImportJobResponse> = visible.into_iter().skip(offset).take(limit).collect();
    Ok(no_store_json(StatusCode::OK, page))
}

#[utoipa::path(
    get,
    path = "/ai-import/jobs/{id}/preview",
    params(("id" = Uuid, Path)),
    responses((status = 200, body = AiImportPreviewResponse), (status = 404, body = ProblemDetails), (status = 422, body = ProblemDetails))
)]
pub async fn get_ai_import_preview<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
) -> Result<Response, ApiError> {
    // AUTHZ-GATE: preview content is visible only to its submitting user.
    let job = state.ports.ai_import_queue().get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    authorize_ai_job(&state, &current_user, &job, Action::Read).await?;
    let handle = job
        .preview_handle
        .clone()
        .ok_or(ApiError::NotFound("AI preview"))?;
    let payload = state
        .ports
        .ai_preview_store()
        .get(&handle)
        .await?
        .ok_or(ApiError::NotFound("AI preview"))?;
    let preview = parse_preview_payload(job.document_kind, &payload)?;
    Ok(no_store_json(
        StatusCode::OK,
        AiImportPreviewResponse {
            job_id: job.id.as_uuid(),
            document_kind: job.document_kind,
            status: job.status,
            preview,
        },
    ))
}

/// Attach the write target of a block-less AI import job — set-once
/// (issue #829).
///
/// An upload may now start without a block (`X-Declared-Season` only), so the
/// job has a state it never had before: `succeeded`, authorized, and still
/// without a write target. This is the one write that fills it in, and it is
/// deliberately job-scoped rather than a field on the apply request: the apply's
/// write context comes from the request's `episode_id`, while `job.block_id` is
/// what the CWE-639 cross-block guard compares against — one value on the wire
/// keeps the preview, the in-preview episode creation and the guard consistent.
///
/// Set-once is enforced by the adapter's single conditional `UPDATE`
/// (`block_id IS NULL AND accept_as_is IS NULL`), because the server cannot see
/// a client-side group-episode adoption: `applied` is the backstop it CAN see,
/// and a racing client gets an honest 409 instead of a silent re-target.
#[utoipa::path(
    put,
    path = "/ai-import/jobs/{id}/target",
    params(("id" = Uuid, Path)),
    request_body = AiImportTargetRequest,
    responses(
        (status = 200, body = AiImportJobResponse, description = "Target attached (or already attached — idempotent)"),
        (status = 403, body = ProblemDetails, description = "Not authorized for this job or for the attached block's season"),
        (status = 404, body = ProblemDetails, description = "Job or block not found"),
        (status = 409, body = ProblemDetails, description = "Job is not succeeded, the block belongs to another season, or the target is already set/applied")
    )
)]
pub async fn put_ai_import_job_target<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
    Json(request): Json<AiImportTargetRequest>,
) -> ApiResult<AiImportJobResponse> {
    // AUTHZ-GATE: attaching a target is a privileged production mutation on a
    // job that is about to write real rows — the caller must own the job AND
    // hold an active piece-dept role in its target season.
    let job = state.ports.ai_import_queue().get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    authorize_ai_job(&state, &current_user, &job, Action::Write).await?;
    // Only a succeeded job has a preview to attach a target to: `pending`/
    // `running` have none, and `failed`/`dead_letter` must be retried, not
    // re-targeted. Same conflict surface the apply uses for its status gate.
    if job.status != breakdown_core::ai::JobStatus::Succeeded {
        return Err(ApiError::Conflict(
            "only a succeeded AI import job accepts a target block",
        ));
    }
    let block = state
        .ports
        .block_repo()
        .find_by_id(request.block_id.0)
        .await?;
    // The attached block must belong to the season the job was authorized for.
    // Otherwise a caller who may write in season A could point a season-A job at
    // a block of season B — the same contradiction `check_declared_ai_season`
    // refuses at upload, answered with the same registered code.
    if let Some(target) = job.target.as_ref()
        && block.season_id != target.season_id
    {
        return Err(ApiError::AiImportScopeMismatch(
            "the attached block does not belong to the job's target season",
        ));
    }
    match state
        .ports
        .ai_import_queue()
        .set_target_once(id, request.block_id, block.number)
        .await?
    {
        breakdown_core::ai::TargetAttachOutcome::Attached
        | breakdown_core::ai::TargetAttachOutcome::Unchanged => {}
        breakdown_core::ai::TargetAttachOutcome::AlreadySet { existing_block_id } => {
            return Err(ApiError::AiImportTargetAlreadySet(existing_block_id));
        }
        breakdown_core::ai::TargetAttachOutcome::AlreadyApplied => {
            return Err(ApiError::AiImportTargetAlreadyApplied);
        }
        breakdown_core::ai::TargetAttachOutcome::NotFound => {
            return Err(ApiError::AiImportNotFound("AI import job not found"));
        }
        // The adapter refuses a job without a target season: the season is the
        // attach's authorization scope AND the snapshot's other half, so a block
        // number stored without it would leave a target that cannot decode.
        breakdown_core::ai::TargetAttachOutcome::NoTargetSeason => {
            return Err(ApiError::Conflict(
                "the job carries no target season, so a target block cannot be attached",
            ));
        }
    }
    // Re-read so the response carries what the atomic write produced (the block
    // id AND the target number) instead of a locally patched guess.
    let job = state
        .ports
        .ai_import_queue()
        .get(id)
        .await?
        .ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    Ok((StatusCode::OK, Json(AiImportJobResponse { job })))
}

#[utoipa::path(
    delete,
    path = "/ai-import/jobs/{id}",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "AI import job deleted; payloads removed and the dedup key freed"),
        (status = 403, body = ProblemDetails, description = "Not authorized for this job"),
        (status = 404, body = ProblemDetails, description = "Job not found (or already deleted)"),
        (status = 409, body = ProblemDetails, description = "Job is not in a deletable (terminal) state"),
        (status = 503, body = ProblemDetails, description = "Payload storage unavailable; nothing was deleted")
    )
)]
pub async fn delete_ai_import_job<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
) -> ApiResult<()> {
    let job = state.ports.ai_import_queue().get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    // AUTHZ-GATE: deleting an AI import job is owner- and season-gated,
    // mirroring the status/preview/apply handlers of the same screen family.
    authorize_ai_job(&state, &current_user, &job, Action::Write).await?;
    // Terminal-only (issue #671): `pending`/`running`/`failed` rows are
    // leased, queued or backed off — removing one would corrupt the
    // claim/permit machinery. The terminal predicate in the queue adapter's
    // DELETE statement is the authoritative backstop behind this pre-check.
    if !job.status.is_terminal() {
        return Err(ApiError::AiImportJobNotDeletable(
            "only terminal AI import jobs can be deleted",
        ));
    }
    // Inline payload cleanup BEFORE the row delete (issue #671): the payload
    // GC sweep selects *terminal job rows*, so a deleted row would orphan its
    // Garage objects forever. Both store deletes are idempotent (missing
    // handles are a no-op at the adapter, the same tolerance the GC sweep
    // relies on), so a retried delete converges. On a storage failure the
    // row is deliberately left in place: the GC sweep keeps covering it and
    // the user can retry, so no payload is ever orphaned.
    if let Err(error) = state
        .ports
        .ai_document_store()
        .delete_source(&job.source_handle)
        .await
    {
        tracing::warn!(
            job_id = %id.as_uuid(),
            error = %error,
            "failed to delete AI source payload; job row kept for retry"
        );
        return Err(ApiError::from(error));
    }
    if let Some(preview_handle) = job.preview_handle.as_deref()
        && let Err(error) = state.ports.ai_preview_store().delete(preview_handle).await
    {
        tracing::warn!(
            job_id = %id.as_uuid(),
            error = %error,
            "failed to delete AI preview payload; job row kept for retry"
        );
        return Err(ApiError::from(error));
    }
    let deleted = state.ports.ai_import_queue().delete_terminal(id).await?;
    if !deleted {
        // The row vanished between the read and the delete (or was never
        // terminal): the established not-found surface.
        return Err(ApiError::AiImportNotFound("AI import job not found"));
    }
    tracing::info!(
        job_id = %id.as_uuid(),
        status = job.status.as_str(),
        "deleted AI import job; dedup key freed for re-upload (issue #671)"
    );
    Ok((StatusCode::NO_CONTENT, Json(())))
}

/// Parse the stored preview bytes into the typed union (issue #337).
///
/// Script jobs persist `ScriptContext`; schedule jobs persist
/// `ShootingSchedule` until the merge worker overwrites the handle with a
/// `MergedPreview`, so a schedule payload is tried as merged first and
/// falls back to the raw schedule shape. A blob matching neither shape is a
/// corrupt preview (`422`), never an untyped blob for the client to guess at.
fn parse_preview_payload(kind: DocumentKind, payload: &[u8]) -> Result<AiPreviewPayload, ApiError> {
    match kind {
        DocumentKind::Script => serde_json::from_slice::<ScriptContext>(payload)
            .map(AiPreviewPayload::Script)
            .map_err(|error| {
                tracing::error!(error = %error, "invalid ScriptContext preview");
                ApiError::Validation("invalid AI preview payload")
            }),
        DocumentKind::Schedule => {
            if let Ok(merged) = serde_json::from_slice::<MergedPreview>(payload) {
                Ok(AiPreviewPayload::Merged(merged))
            } else {
                serde_json::from_slice::<ShootingSchedule>(payload)
                    .map(AiPreviewPayload::Schedule)
                    .map_err(|error| {
                        tracing::error!(error = %error, "invalid schedule preview");
                        ApiError::Validation("invalid AI preview payload")
                    })
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ApplyAiImportRequest {
    pub episode_id: EpisodeId,
    pub project_id: Option<ProjectId>,
    pub mappings: Vec<ApplyMapping>,
    pub accept_as_is: bool,
    pub edit_distance: u32,
    /// Per-episode-group targets (issue #581). Absent or empty → every draft
    /// row applies to `episode_id` (the single-episode flow). Each malformed
    /// shape answers its own registered code (issue #1047), so the apply card
    /// can name the offending group instead of the generic
    /// `domain.validation`: a group the preview does not carry is
    /// `409 ai-import.apply-unknown-episode-group`, a repeated ref
    /// `409 ai-import.apply-duplicate-episode-group`, two groups creating the
    /// same episode number `409 ai-import.apply-duplicate-create-number`, and
    /// a longer list than the preview has groups
    /// `422 ai-import.apply-episode-group-count-exceeded`. A create number
    /// already taken in the series is a `409 episode.number-already-exists`
    /// pre-check (#404 doctrine — the projection unique index stays
    /// authoritative).
    #[serde(default)]
    pub episode_groups: Vec<ApplyEpisodeGroupRequest>,
    /// Per-shooting-day-group decisions (issue #706). Absent or empty → a
    /// preview carrying day groups is still appliable for its scenes, but the
    /// apply gate refuses while a referenced group has no decision (`409
    /// ai-import.apply-missing-shooting-day-group` — same client-bug class
    /// as the episode groups). A day group the preview does not carry answers
    /// `409 ai-import.apply-unknown-shooting-day-group`, a repeated ref `409
    /// ai-import.apply-duplicate-shooting-day-group`, and a list longer than
    /// the preview's group count
    /// `422 ai-import.apply-shooting-day-group-count-exceeded` (issue #1047).
    /// Old clients omit the field (serde default = empty), so previews stored
    /// before this change still apply when they carry no day metadata.
    #[serde(default)]
    pub shooting_days: Vec<ApplyShootingDayRequest>,
    /// Reviewer acknowledgements of blocking `field_ambiguity` uncertainties
    /// (issue #663). Acknowledge semantics: the listed ambiguity is accepted
    /// as-is and its row applies as extracted (`suggested_value` is
    /// display-only; correcting a wrong value happens post-apply via normal
    /// scene editing). Request-carried because a stored preview is an
    /// immutable payload blob. Every entry must reference a blocking
    /// uncertainty the preview actually carries; anything else answers
    /// `409 ai-import.apply-unknown-acknowledgement` with the S0 `scene_index`
    /// / `field` extensions naming the pair (issue #1047). A repeated
    /// `(scene_index, field)` pair is a no-op
    /// (issue #821): the list is set-shaped, the pair is the entire payload,
    /// and the existence check still runs on every entry, so a duplicate can
    /// never smuggle in an unknown pair. Refusing duplicates with the
    /// content-free `422 domain.validation` turned a valid apply into a dead
    /// end (the client emitted one entry per preview ENTRY). Old clients omit
    /// the field (serde default = empty), so previews stored before this
    /// change still apply.
    #[serde(default)]
    pub uncertainty_acknowledgements: Vec<UncertaintyAcknowledgement>,
    /// Reviewer resolutions of the wardrobe gaps Pass 2 surfaced (OpenSpec
    /// `ai-import-decision-outfit-continuity`). Each entry names a gap scene, the
    /// figure, and which of the candidates the preview offered for it to wear.
    /// The server validates every entry against the preview's own candidate
    /// list: a stale screen (409 `ai-import.apply-unknown-continuity-candidate`)
    /// is refused, never silently dropped. Old clients omit the field (serde
    /// default = empty), so their previews still apply — every gap simply stays
    /// without an outfit.
    #[serde(default)]
    pub continuity_selections: Vec<OutfitContinuitySelection>,
}

/// One episode group's reviewer decision on the wire (issue #581). `target`
/// reuses the core [`EpisodeTarget`] (tagged `existing` / `create`).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ApplyEpisodeGroupRequest {
    /// The group ref the preview carries on each row (`ep:<n>` / `ep-t:<title>`).
    pub episode_ref: String,
    pub target: EpisodeTarget,
}

/// One shooting-day group's reviewer decision on the wire (issue #706).
/// `accepted` creates the day (episode-scoped, `AiExtracted` source) and
/// schedules the group's scene rows onto it; a rejection leaves every row of
/// the group unscheduled.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ApplyShootingDayRequest {
    /// The group ref the preview carries on each row (`day:<n>` /
    /// `day-l:<label>`).
    pub day_ref: String,
    pub accepted: bool,
}

/// The counters a finished apply run leaves behind.
///
/// Since issue #899 this is a **core** type ([`breakdown_core::ai::
/// ApplyImportSummary`]) and no longer the `POST /apply` body: the POST
/// dispatches (`202 ApplyRunAccepted`) and the outcome is persisted on the job's
/// run slot, served by the apply stream's terminal frame and by
/// `GET /ai-import/jobs/{id}`. The alias keeps the openapi/response vocabulary
/// this module has always used.
pub type ApplyAiImportResponse = breakdown_core::ai::ApplyImportSummary;

#[utoipa::path(
    post,
    path = "/ai-import/jobs/{id}/apply",
    params(("id" = Uuid, Path)),
    request_body = ApplyAiImportRequest,
    responses(
        (status = 202, body = breakdown_core::ai::ApplyRunAccepted,
            description = "The apply run was claimed and dispatched (issue #899). The counters \
                arrive later: on the apply stream's terminal frame and on GET /ai-import/jobs/{id}."),
        (status = 403, body = ProblemDetails),
        (status = 409, body = ProblemDetails,
            description = "A live apply run already owns this job's progress slot \
                (`ai-import.apply-in-flight` — the client attaches to it instead of retrying), \
                or the apply gate refused the preview")
    )
)]
pub async fn apply_ai_import<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<AiImportJobId>,
    Json(request): Json<ApplyAiImportRequest>,
) -> ApiResult<breakdown_core::ai::ApplyRunAccepted> {
    // AUTHZ-GATE: applying an AI preview is a privileged production mutation.
    let job = state.ports.ai_import_queue().get(id).await?;
    let job = job.ok_or(ApiError::AiImportNotFound("AI import job not found"))?;
    authorize_ai_job(&state, &current_user, &job, Action::Write).await?;
    if job.status != breakdown_core::ai::JobStatus::Succeeded {
        return Err(ApiError::Conflict(
            "only a succeeded AI preview can be applied",
        ));
    }
    // Issue #829: a block-less job has no write target, and the CWE-639 guard
    // below is deliberately written as "must match" rather than "match when
    // known". Rather than reintroducing the skip branch that made a block-less
    // job's apply unguarded, the apply refuses until the target is attached —
    // the client reads `season_id` off the problem and routes to the target card.
    if job.block_id.is_none() {
        return Err(ApiError::AiImportTargetMissing(
            job.target.as_ref().map(|target| target.season_id),
        ));
    }
    let handle = job
        .preview_handle
        .as_deref()
        .ok_or(ApiError::NotFound("AI preview"))?;
    let payload = state
        .ports
        .ai_preview_store()
        .get(handle)
        .await?
        .ok_or(ApiError::NotFound("AI preview"))?;
    // An accept-as-is outcome means the user made zero edits; a nonzero
    // edit_distance alongside it is contradictory and would persist an
    // invalid applied outcome (issue #171 review). Issue #1047: this expected
    // refusal answers a registered code carrying the rejected count (S0
    // `edit_distance`), so the apply card can point at the contradiction
    // instead of rendering the generic `domain.validation` text.
    if request.accept_as_is && request.edit_distance != 0 {
        return Err(ApiError::AiImportApplyInvalidRequest {
            code: AI_IMPORT_APPLY_CONTRADICTORY_OUTCOME,
            extensions: vec![("edit_distance", serde_json::json!(request.edit_distance))],
        });
    }
    let telemetry = Telemetry {
        doc_kind: Some(job.document_kind),
        // Apply reached: record the accept signal and the content-free edit
        // count. Zero edits on an accepted apply stays `edit_distance = 0`;
        // only never-applied jobs are `NotApplied` (NULL).
        apply_state: TelemetryApplyState::Applied {
            accept_as_is: request.accept_as_is,
            edit_distance: request.edit_distance,
        },
        ..Telemetry::default()
    };
    match job.document_kind {
        DocumentKind::Script => {
            // AUTHZ-GATE: resolve the target episode at the API edge and require
            // its block to match the job's block — a succeeded job in block A
            // must not create scenes in an episode from block B (CWE-639 IDOR).
            let episode = state
                .ports
                .episode_repo()
                .find_by_id(request.episode_id.0)
                .await?;
            if let Some(job_block) = job.block_id
                && episode.block_id != job_block
            {
                return Err(forbidden_ai_job());
            }
            // The episode is the authoritative source for the series seam;
            // resolving it here keeps the write side free of read-model lookups.
            let project_id = Some(episode.project_id);
            // A `Character` is scoped to a Season and the piece's repertoire
            // binding names one too, but a draft row only knows its episode. The
            // season is therefore resolved here — the handler is the only
            // legitimate read-model consumer (CQRS boundary, AGENTS.md §1) — and
            // travels in the request, never looked up by the worker.
            let block = state
                .ports
                .block_repo()
                .find_by_id(episode.block_id.0)
                .await?;
            let season_id = block.season_id;

            let preview: ScriptContext = serde_json::from_slice(&payload).map_err(|error| {
                tracing::error!(error = %error, "invalid ScriptContext preview");
                ApiError::Validation("invalid ScriptContext preview")
            })?;

            // AUTHZ-GATE (CWE-639): the client may supply `Update` decisions
            // referencing any aggregate id. Reject duplicate draft_refs and
            // mappings beyond the preview's scene count, then verify every
            // distinct update target is a scene in the job's resolved episode.
            // Duplicates are deduplicated so one apply cannot trigger an
            // unbounded number of repository reads.
            let mut seen_draft_refs = std::collections::HashSet::new();
            let mut seen_update_ids = std::collections::HashSet::new();
            for mapping in &request.mappings {
                if !seen_draft_refs.insert(mapping.draft_ref.clone()) {
                    // Issue #1047: one draft row mapped twice has no defined
                    // winner, so it is its own branchable refusal; the S0
                    // `draft_ref` extension names the row.
                    return Err(ApiError::AiImportApplyInvalidRequest {
                        code: AI_IMPORT_APPLY_DUPLICATE_MAPPING,
                        extensions: vec![("draft_ref", serde_json::json!(mapping.draft_ref))],
                    });
                }
                if let breakdown_core::ai::ApplyMappingDecision::Update { aggregate_id, .. } =
                    mapping.decision
                {
                    if !seen_update_ids.insert(aggregate_id) {
                        continue;
                    }
                    let scene = state.ports.scene_repo().find_by_id(aggregate_id).await?;
                    if scene.episode_id != EpisodeId::from_uuid(episode.id) {
                        return Err(forbidden_ai_job());
                    }
                }
            }
            if request.mappings.len() > preview.scenes.len() {
                // Issue #1047: the excess cannot be matched to a preview row,
                // so both counts travel (S0) and the screen can say "N > M"
                // instead of guessing which list is stale.
                return Err(ApiError::AiImportApplyInvalidRequest {
                    code: AI_IMPORT_APPLY_MAPPING_COUNT_EXCEEDED,
                    extensions: vec![
                        ("mapping_count", serde_json::json!(request.mappings.len())),
                        (
                            "preview_scene_count",
                            serde_json::json!(preview.scenes.len()),
                        ),
                    ],
                });
            }
            // Per-row piece decisions are resolved by a linear scan of that
            // row's list, so an unbounded decision list would turn one apply into
            // request-body-paid quadratic work. Bound it to what the preview
            // actually carries.
            let outfit_decisions: usize = request
                .mappings
                .iter()
                .map(|mapping| mapping.outfit_decisions.len())
                .sum();
            let preview_outfits: usize =
                preview.scenes.iter().map(|scene| scene.outfits.len()).sum();
            if outfit_decisions > preview_outfits {
                return Err(ApiError::AiImportApplyInvalidRequest {
                    code: AI_IMPORT_APPLY_OUTFIT_DECISION_COUNT_EXCEEDED,
                    extensions: vec![
                        ("decision_count", serde_json::json!(outfit_decisions)),
                        ("preview_outfit_count", serde_json::json!(preview_outfits)),
                    ],
                });
            }
            // Issue #581: validate the per-group episode targets against the
            // preview BEFORE dispatching — a group the preview does not carry or
            // a duplicate ref is a client bug, and a create number already taken
            // in the series is a clean 409 (#404 doctrine: advisory pre-check,
            // idx_projection_episode_project_number stays authoritative).
            let preview_group_refs = episode_group_refs(&preview);
            // Bound the per-group loop before any repository read, mirroring
            // the mappings/piece-decisions bounds above: every valid group
            // ref comes from `preview_group_refs`, so a longer request is
            // rejected by construction (the linear `contains` below stays
            // O(n·m)-free for an oversized body).
            if request.episode_groups.len() > preview_group_refs.len() {
                return Err(ApiError::AiImportApplyInvalidRequest {
                    code: AI_IMPORT_APPLY_EPISODE_GROUP_COUNT_EXCEEDED,
                    extensions: vec![
                        (
                            "group_count",
                            serde_json::json!(request.episode_groups.len()),
                        ),
                        (
                            "preview_group_count",
                            serde_json::json!(preview_group_refs.len()),
                        ),
                    ],
                });
            }
            let mut seen_group_refs = std::collections::HashSet::new();
            let mut create_numbers = std::collections::HashSet::new();
            for group in &request.episode_groups {
                if !seen_group_refs.insert(group.episode_ref.clone()) {
                    return Err(ApiError::AiImportApplyInvalidRequest {
                        code: AI_IMPORT_APPLY_DUPLICATE_EPISODE_GROUP,
                        extensions: vec![("episode_ref", serde_json::json!(group.episode_ref))],
                    });
                }
                if !preview_group_refs.contains(&group.episode_ref) {
                    // Issue #1047: the OPPOSITE staleness direction of
                    // `ai-import.apply-missing-episode-group` — the request
                    // decides a group the (immutable) preview never carried.
                    return Err(ApiError::AiImportApplyInvalidRequest {
                        code: AI_IMPORT_APPLY_UNKNOWN_EPISODE_GROUP,
                        extensions: vec![("episode_ref", serde_json::json!(group.episode_ref))],
                    });
                }
                if let EpisodeTarget::Create { number, .. } = &group.target {
                    if !create_numbers.insert(*number) {
                        // Issue #1047: the second create could only ever fail
                        // against `idx_projection_episode_project_number`
                        // AFTER the first one wrote scenes — a partially
                        // applied import. The S0 `number` extension names the
                        // contested number so the screen can point at both
                        // groups.
                        return Err(ApiError::AiImportApplyInvalidRequest {
                            code: AI_IMPORT_APPLY_DUPLICATE_CREATE_NUMBER,
                            extensions: vec![("number", serde_json::json!(number))],
                        });
                    }
                    // Issue #665: the existing episode's id travels as the
                    // S1 `existing_episode_id` extension so the client can
                    // offer the assign-existing recovery in one tap. Issue
                    // #705: `existing_block_id` travels alongside — when the
                    // conflicting episode's home block differs from the
                    // job's, the client offers the scope-switch recovery
                    // instead (assign-existing would 403 at the IDOR gate).
                    if let Some(existing) = state
                        .ports
                        .episode_repo()
                        .find_by_project_and_number(episode.project_id, *number)
                        .await?
                    {
                        return Err(ApiError::EpisodeNumberAlreadyExists(
                            EpisodeId::from_uuid(existing.id),
                            *number,
                            existing.block_id,
                        ));
                    }
                }
            }
            // Issue #663: acknowledgements must reference a blocking
            // uncertainty the preview actually carries — anything else is a
            // client bug answered with a clean refusal.
            // (issue #763) Display identities the apply worker labels its
            // applied-episode summary with. The primary target is already
            // resolved above (`episode`); an EXISTING group target names only an
            // id, so it is resolved here — the API edge is the only legitimate
            // read-model consumer (CQRS boundary), and the write path must not
            // query one. A group that CREATES an episode needs no entry: the
            // worker makes that episode and holds its number and title itself.
            let mut known_episodes = vec![AppliedEpisodeIdentity {
                id: EpisodeId::from_uuid(episode.id),
                number: episode.number,
                name: episode.name.clone(),
            }];
            for group in &request.episode_groups {
                let EpisodeTarget::Existing { episode_id } = &group.target else {
                    continue;
                };
                if known_episodes.iter().any(|known| known.id == *episode_id) {
                    continue;
                }
                let target = state.ports.episode_repo().find_by_id(episode_id.0).await?;
                // CWE-639 / issue #763 review: the identity of a FOREIGN
                // episode must never reach the summary, so the lookup carries
                // the same block guard as the primary target above. A block-less
                // job cannot reach this point at all since issue #829: the apply
                // refuses it with `ai-import.target-missing` until its target is
                // attached, so the guard never has to be skipped.
                if let Some(job_block) = job.block_id
                    && target.block_id != job_block
                {
                    return Err(forbidden_ai_job());
                }
                known_episodes.push(AppliedEpisodeIdentity {
                    id: *episode_id,
                    number: target.number,
                    name: target.name,
                });
            }

            // Issue #821: a REPEATED `(scene_index, field)` pair is NOT an
            // error. The acknowledgement list is set-shaped by nature — the
            // gate (`ensure_script_applyable`) matches by that pair, the pair
            // is the entire payload, and no ordering or last-write semantics
            // can be lost — so a duplicate is a no-op. Refusing it with the
            // content-free `422 domain.validation` turned an otherwise valid
            // apply into a dead end (the client emitted one entry per preview
            // ENTRY: 28 entries for 8 distinct pairs, and nothing was written).
            // The existence check below still runs on EVERY entry, so a
            // repeated pair can never smuggle in an unknown one.
            for acknowledgement in &request.uncertainty_acknowledgements {
                if !preview.uncertainties.iter().any(|uncertainty| {
                    uncertainty.kind.blocks_apply()
                        && uncertainty.scene_index == acknowledgement.scene_index
                        && uncertainty.field == acknowledgement.field
                }) {
                    return Err(ApiError::AiImportApplyInvalidRequest {
                        code: AI_IMPORT_APPLY_UNKNOWN_ACKNOWLEDGEMENT,
                        extensions: vec![
                            (
                                "scene_index",
                                serde_json::json!(acknowledgement.scene_index),
                            ),
                            ("field", serde_json::json!(acknowledgement.field)),
                        ],
                    });
                }
            }
            // Issue #663: render the uncertainty-gate refusal as a branchable
            // problem at the API edge — the preview is already loaded here and
            // the gate is pure, so the apply screen gets the remaining
            // blocking items inline (409 `ai-import.apply-blocked` with the
            // S1 `blocking_uncertainties` extension) instead of the opaque
            // `domain.conflict`. Advisory pre-check in the #404 doctrine
            // sense: the worker's authoritative gate below still refuses if
            // state drifted. Only the uncertainty gate is pre-checked — the
            // plan-level refusals depend on the mapping-reservation state the
            // worker reconciles first (`resolved_decisions`), so pre-checking
            // them against raw request mappings would false-positive on an
            // idempotent retry; the worker renders the `apply-missing-*`
            // codes for those.
            if let Err(ApplyGateError::OpenUncertainties(_)) =
                ensure_script_applyable(&preview, &request.uncertainty_acknowledgements)
            {
                let acknowledged = &request.uncertainty_acknowledgements;
                let blocking: Vec<Uncertainty> = preview
                    .uncertainties
                    .iter()
                    .filter(|uncertainty| {
                        uncertainty.kind.blocks_apply()
                            && !acknowledged.iter().any(|ack| {
                                ack.scene_index == uncertainty.scene_index
                                    && ack.field == uncertainty.field
                            })
                    })
                    .cloned()
                    .collect();
                return Err(ApiError::AiImportApplyBlocked(blocking));
            }
            let episode_groups: Vec<EpisodeGroupPlan> = request
                .episode_groups
                .iter()
                .map(|group| EpisodeGroupPlan {
                    episode_ref: group.episode_ref.clone(),
                    target: group.target.clone(),
                })
                .collect();
            // Issue #706: validate the per-day decisions against the preview
            // BEFORE dispatching — a day group the preview does not carry or a
            // duplicate ref is a client bug (same class as the episode groups
            // above). A missing decision is NOT defaulted here: the planner's
            // worker gate answers the registered `409
            // ai-import.apply-missing-shooting-day-group`.
            let preview_day_refs = shooting_day_group_refs(&preview);
            if request.shooting_days.len() > preview_day_refs.len() {
                return Err(ApiError::AiImportApplyInvalidRequest {
                    code: AI_IMPORT_APPLY_SHOOTING_DAY_GROUP_COUNT_EXCEEDED,
                    extensions: vec![
                        (
                            "day_group_count",
                            serde_json::json!(request.shooting_days.len()),
                        ),
                        (
                            "preview_day_group_count",
                            serde_json::json!(preview_day_refs.len()),
                        ),
                    ],
                });
            }
            let mut seen_day_refs = std::collections::HashSet::new();
            for day in &request.shooting_days {
                if !seen_day_refs.insert(day.day_ref.clone()) {
                    return Err(ApiError::AiImportApplyInvalidRequest {
                        code: AI_IMPORT_APPLY_DUPLICATE_SHOOTING_DAY_GROUP,
                        extensions: vec![("day_ref", serde_json::json!(day.day_ref))],
                    });
                }
                if !preview_day_refs.contains(&day.day_ref) {
                    return Err(ApiError::AiImportApplyInvalidRequest {
                        code: AI_IMPORT_APPLY_UNKNOWN_SHOOTING_DAY_GROUP,
                        extensions: vec![("day_ref", serde_json::json!(day.day_ref))],
                    });
                }
            }
            let shooting_days: Vec<ShootingDayPlan> = request
                .shooting_days
                .iter()
                .map(|day| ShootingDayPlan {
                    day_ref: day.day_ref.clone(),
                    accepted: day.accepted,
                })
                .collect();
            // The piece category vocabulary of the target season, loaded HERE
            // because the handler is the only legitimate read-model consumer
            // (CQRS boundary): the apply planner is pure and the worker must
            // never query that projection. An empty list is legitimate — every
            // extracted piece is then created uncategorized.
            let categories: Vec<breakdown_core::ai::CategoryVocabularyEntry> = state
                .ports
                .costume_category_repo()
                .list_by_season(season_id)
                .await?
                .into_iter()
                .map(|category| breakdown_core::ai::CategoryVocabularyEntry {
                    name: category.name,
                    id: CostumeCategoryId::from_uuid(category.id),
                })
                .collect();
            // Issue #899: the apply is DISPATCHED, not executed in this
            // request. Everything above has validated the reviewer's request
            // against the preview and resolved the write target; what leaves
            // this handler is the *persisted* request — the piece a worker on
            // any replica needs to execute the run without the connection that
            // asked for it (design D2/D3). The counters therefore leave the
            // POST body: they are served by the run's terminal frame on
            // `apply-events` and by `GET /ai-import/jobs/{id}` (design D4).
            let dispatch = breakdown_core::ai::ApplyRunRequest::Script(Box::new(
                breakdown_core::ai::ScriptApplyRunRequest {
                    actor: current_user.sub,
                    episode_id: request.episode_id,
                    season_id,
                    project_id,
                    // Created episodes live under the target episode's block —
                    // the same block the AUTHZ-GATE above tied to the job.
                    block_id: episode.block_id,
                    decisions: request.mappings,
                    episode_groups,
                    known_episodes,
                    shooting_days,
                    acknowledged_uncertainties: request.uncertainty_acknowledgements,
                    categories,
                    continuity_selections: request.continuity_selections,
                    telemetry: Some(telemetry),
                },
            ));
            dispatch_apply_run(&state, id, dispatch).await
        }
        DocumentKind::Schedule => {
            let preview: MergedPreview = serde_json::from_slice(&payload).map_err(|error| {
                tracing::error!(error = %error, "invalid merged preview");
                ApiError::Validation("invalid merged preview")
            })?;
            // The schedule path needs nothing but the project seam, but the
            // preview must still be readable here: a payload the worker cannot
            // parse would otherwise be dispatched and fail far from its cause.
            let _ = preview;
            let dispatch = breakdown_core::ai::ApplyRunRequest::Schedule(Box::new(
                breakdown_core::ai::ScheduleApplyRunRequest {
                    actor: current_user.sub,
                    project_id: request.project_id,
                    // The pre-#899 handler recorded the apply's telemetry right
                    // after the merge; with the run dispatched there is no
                    // handler left, so the review signal travels WITH the run
                    // and the worker writes it under the run fence (issue #899).
                    telemetry: Some(telemetry),
                },
            ));
            dispatch_apply_run(&state, id, dispatch).await
        }
    }
}

/// Claim the run slot, persist the resolved request and answer `202` (issue
/// #899, design D2).
///
/// The claim is the #800 single-flight predicate, unchanged: a live run on the
/// slot still refuses this dispatch with `409 ai-import.apply-in-flight`, now
/// enriched with the owner's silence and the server's own staleness window so a
/// client can tell "attach to it" from "offer a takeover". Nothing is executed
/// here — that is the whole point of the change.
async fn dispatch_apply_run<P: Ports>(
    state: &AppState<P>,
    id: AiImportJobId,
    request: breakdown_core::ai::ApplyRunRequest,
) -> ApiResult<breakdown_core::ai::ApplyRunAccepted> {
    let run_id = breakdown_core::ai::ApplyRunId::new();
    let claimed = state
        .ports
        .ai_import_queue()
        .request_apply_run(id, run_id, &request)
        .await?;
    if !claimed {
        // A live run owns the slot. The refusal carries the two facts the
        // client needs to tell a live run from a dead one — the owner's
        // silence and the server's own window (the single definition of it,
        // never a constant a client mirrors; issue #805/#863).
        let age_seconds = state
            .ports
            .ai_import_queue()
            .apply_run_state(id)
            .await
            .ok()
            .flatten()
            .and_then(|run| run.owner_silence_at(jiff::Timestamp::now()))
            .map(|silence| silence.as_secs().unsigned_abs());
        tracing::debug!(
            job_id = %id.as_uuid(),
            "AI import apply refused: a live run owns the progress slot"
        );
        return Err(ApiError::AiImportApplyInFlight {
            age_seconds,
            stale_after_seconds: breakdown_core::ai::ApplyProgress::STALE_AFTER
                .as_secs()
                .unsigned_abs(),
        });
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(crate::apply_runner::accepted_run(
            run_id,
            jiff::Timestamp::now(),
        )),
    ))
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateAiConfigRequest {
    pub provider: LlmProvider,
    pub assistant_model: String,
    pub image_model: Option<String>,
    pub prompts: HashMap<DocumentKind, String>,
    pub vault_key_id: String,
    /// Preferred primary cost display metric (issue #675). Defaults to
    /// `token` for clients predating the field.
    #[serde(default)]
    pub cost_display_preference: CostDisplayPreference,
    /// Optional Decision Model slot (issue #722). `decision_vault_key_id` MAY
    /// equal `vault_key_id` when `decision_provider == provider` (same-key
    /// reuse) or reference a distinct active credential of the decision
    /// provider owned by the caller (split billing).
    #[serde(default)]
    pub decision_provider: Option<LlmProvider>,
    #[serde(default)]
    pub decision_model: Option<String>,
    #[serde(default)]
    pub decision_vault_key_id: Option<String>,
    /// Optional Vision slot (issue #1013): the provider/model/credential that
    /// carries PAGE IMAGES (page-streaming schedules and the VLM structural
    /// zoning pass). Unset = "use the assistant pair", i.e. exactly the
    /// behaviour of a configuration written before the slot existed.
    ///
    /// `vision_vault_key_id` MAY equal `vault_key_id` when `vision_provider ==
    /// provider` (same-key reuse) or reference a distinct active credential of
    /// the vision provider owned by the caller.
    #[serde(default)]
    pub vision_provider: Option<LlmProvider>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub vision_vault_key_id: Option<String>,
    /// Operator attestation that the VISION provider ACCOUNT has zero data
    /// retention enabled (issue #968 semantics, vision-scoped). Separate from
    /// `zdr_attested` because it describes a different account as soon as the
    /// vision provider differs from the extraction provider. A vision provider
    /// that cannot carry page images is refused at save time (`422`
    /// `ai-config.vision-provider-unsupported`), never on the first paid page.
    #[serde(default)]
    pub vision_zdr_attested: bool,
    /// Requested `reasoning_effort` for the assistant model (2026-11-20
    /// investigation). `auto` = no explicit level. Only a pair that DECLARES the
    /// parameter may name a level — the aggregate answers `422` otherwise, while
    /// the mistake is still cheap.
    #[serde(default)]
    pub reasoning_effort: ReasoningEffortChoice,
    /// Operator attestation that this provider ACCOUNT has zero data retention
    /// enabled (issue #968, ADR-041 `D2`). Required to let a provider whose ZDR
    /// guarantee is an account switch (Nebius) carry page images; every other
    /// provider is unaffected by the flag. Defaults to `false` — an unattested
    /// account keeps the vision egress gate fail-closed.
    #[serde(default)]
    pub zdr_attested: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateAiConfigRequest {
    pub provider: LlmProvider,
    pub assistant_model: String,
    pub image_model: Option<String>,
    pub prompts: HashMap<DocumentKind, String>,
    pub vault_key_id: String,
    /// See [`CreateAiConfigRequest`] (issue #675). `None` (omitted) keeps
    /// the stored preference — an omitted field must not reset an existing
    /// `energy` preference back to `token`.
    pub cost_display_preference: Option<CostDisplayPreference>,
    /// Decision Model slot (issue #722), tri-state: an omitted field keeps
    /// the stored configuration, `null` clears it, a value replaces it.
    /// `deserialize_optional_nullable` is what makes the outer `Some` an
    /// EXPLICIT signal — plain `#[serde(default)]` would fold `null` and
    /// "absent" together and the clear path would be unreachable.
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub decision_provider: Option<Option<LlmProvider>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub decision_model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub decision_vault_key_id: Option<Option<String>>,
    /// Vision slot (issue #1013), tri-state like the decision slot: an omitted
    /// field keeps the stored slot, `null` clears it, a value replaces it. The
    /// aggregate resolves the three fields as a WHOLE before validating, so a
    /// partial patch cannot persist half a slot.
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub vision_provider: Option<Option<LlmProvider>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub vision_model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub vision_vault_key_id: Option<Option<String>>,
    /// Attestation for the vision provider account (issue #1013). Omitted keeps
    /// the stored attestation **unless this request also replaces the vision
    /// credential** — the attestation describes ONE account's `ZDR Mode`, so it
    /// does not carry over to a different credential (the aggregate resolves it
    /// to `false`; re-assert `true` in the same request to carry it over).
    #[serde(default)]
    pub vision_zdr_attested: Option<bool>,
    /// Omitted keeps the stored choice (an older client), `auto` resets it to the
    /// system default, a level replaces it. Deliberately not `Option<Option<..>>`:
    /// the generated Dart client omits `null` fields, so a reset would be
    /// unreachable from the app (2026-11-20 investigation).
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffortChoice>,
    /// See [`CreateAiConfigRequest::zdr_attested`]. Omitted keeps the stored
    /// attestation (an older client editing the prompts must not silently
    /// revoke it), `false` revokes it explicitly.
    ///
    /// **Bound to the credential.** The attestation describes the `ZDR Mode`
    /// switch of ONE provider account, and nothing server-side can observe that
    /// switch. An update that changes `vault_key_id` (or the provider, which
    /// always requires a fresh key) therefore CLEARS a stored `true` when this
    /// field is omitted — a page image must never egress under a retention
    /// guarantee inherited from a different account. Re-assert
    /// `zdr_attested: true` in the same request to carry it over.
    #[serde(default)]
    pub zdr_attested: Option<bool>,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RevokeAiConfigRequest {
    pub version: AggregateVersion,
}

async fn credential_role_gate<P: Ports>(
    state: &AppState<P>,
    user: &CurrentUser,
) -> Result<bool, ApiError> {
    // AUTHZ-GATE: AI configuration management requires an active credential
    // role — decided via the (fallible) credential-role policy so read-model
    // failures surface as mapped errors, not as a silent 403.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&user.sub)
        .await?;
    Ok(decision == PolicyDecision::Allow)
}

fn forbidden_ai_config() -> ApiError {
    // AUTHZ-GATE (issue #470): credential-role denial on an AI-config
    // management/discovery handler → 403 `ai-config.forbidden`. Distinct
    // from `forbidden_ai_job()` (season-role/ownership).
    ApiError::AiConfigForbidden("not authorized to manage AI configuration")
}

/// Resolve an opaque `vault_key_id` and require that the AUTHENTICATED CALLER
/// owns it, it is an ACTIVE binding of [provider] (issue #552 ownership +
/// issue #528 provider).
///
/// Unknown key, foreign binding, and a legacy unknown-owner row all surface
/// as the scoped `ai-config.vault-key-forbidden` 403 — identical to the
/// create path, so the update path does not become an existence oracle that
/// distinguishes "key exists but is foreign" (403) from "key unknown"
/// (would-be 409). Revoked bindings and a key bound to another provider
/// keep the #528 `ai-config.provider-mismatch` 409 the aggregate emits for
/// the mirrored case (new provider + current key), so the client branches
/// on one stable code for provider pairing.
async fn validate_replacement_vault_key<P: Ports>(
    state: &AppState<P>,
    vault_key_id: &str,
    provider: LlmProvider,
    caller: &UserId,
) -> Result<(), ApiError> {
    let binding = state
        .ports
        .settings_repo()
        .find_by_vault_key(vault_key_id)
        .await?;
    // Ownership first (issue #552): a foreign binding must not be reusable,
    // independent of its provider or binding state. Unknown keys and legacy
    // rows with an unknown owner fail closed into the same 403 as the create
    // path — one code, so the caller cannot distinguish "foreign" from
    // "unknown" (issue #552 review: no key-existence oracle).
    if binding.as_ref().and_then(|v| v.owner.as_ref()) != Some(caller) {
        return Err(forbidden_vault_key());
    }
    let owned_active = binding.as_ref().is_some_and(|view| {
        view.provider == provider.as_str() && view.binding_state == CredentialBindingState::Active
    });
    if owned_active {
        return Ok(());
    }
    Err(ApiError::AiConfigProviderMismatch(
        "the submitted vault key is not an active credential of the requested provider",
    ))
}

/// API-edge Decision Model credential pre-check (issue #722, design D1).
///
/// When `decision_provider` matches the extraction `provider`, the decision
/// key MAY be the SAME binding as `vault_key_id` (same-key reuse — already
/// validated by the caller) or a DISTINCT active credential of the same
/// provider owned by the caller (split billing). When it differs, the key
/// must be an active credential bound to the DECISION provider owned by the
/// caller (same security invariant as #528/#552). The read-model lookup
/// lives here — the only legitimate projection consumer (CQRS boundary).
async fn validate_decision_vault_key<P: Ports>(
    state: &AppState<P>,
    decision_vault_key_id: &str,
    decision_provider: LlmProvider,
    extraction_vault_key_id: &str,
    extraction_provider: LlmProvider,
    caller: &UserId,
) -> Result<(), ApiError> {
    validate_secondary_vault_key(
        state,
        decision_vault_key_id,
        decision_provider,
        extraction_vault_key_id,
        extraction_provider,
        caller,
        "the decision vault key may only be shared with the extraction key within the same provider",
    )
    .await
}

/// Credential pre-check for the VISION slot (issue #1013), the same shape the
/// Decision Model slot has had since #722: same-key reuse is legitimate only
/// within one provider account, and a distinct key must be an active
/// credential of the vision provider owned by the caller.
async fn validate_vision_vault_key<P: Ports>(
    state: &AppState<P>,
    vision_vault_key_id: &str,
    vision_provider: LlmProvider,
    extraction_vault_key_id: &str,
    extraction_provider: LlmProvider,
    caller: &UserId,
) -> Result<(), ApiError> {
    validate_secondary_vault_key(
        state,
        vision_vault_key_id,
        vision_provider,
        extraction_vault_key_id,
        extraction_provider,
        caller,
        "the vision vault key may only be shared with the extraction key within the same provider",
    )
    .await
}

/// Shared body of every SECONDARY credential-slot pre-check (Decision Model
/// since #722, vision since #1013): same-key reuse inside one provider is
/// allowed, a distinct key must be an owned, active credential of that slot's
/// own provider.
async fn validate_secondary_vault_key<P: Ports>(
    state: &AppState<P>,
    secondary_vault_key_id: &str,
    secondary_provider: LlmProvider,
    extraction_vault_key_id: &str,
    extraction_provider: LlmProvider,
    caller: &UserId,
    mismatch_message: &'static str,
) -> Result<(), ApiError> {
    // Same-key reuse is legitimate only within the same provider.
    if secondary_vault_key_id == extraction_vault_key_id {
        if secondary_provider == extraction_provider {
            return Ok(());
        }
        return Err(ApiError::AiConfigProviderMismatch(mismatch_message));
    }
    // A distinct key: owned + active + bound to the slot's own provider.
    validate_replacement_vault_key(state, secondary_vault_key_id, secondary_provider, caller).await
}

/// Fail-closed guard for a credential-SLOT PATCH that supplies only ONE half of
/// the credential pair — the provider or the key, but not both (issue #1013
/// review; the Decision slot has carried the same shape since #722).
///
/// The aggregate resolves an OMITTED tri-state slot field from its OWN state,
/// which is the authoritative one; this edge can only resolve it from the
/// read-model projection. For a half-supplied pair the two halves can therefore
/// come from DIFFERENT sources — the supplied key plus the aggregate's stored
/// provider, or the supplied provider plus the aggregate's stored key — and no
/// pair formed that way can be checked here for ownership and provider binding.
/// A *populated but stale* projection does not help either: it would validate
/// the wrong half against the wrong provider. Supplying the provider and the key
/// TOGETHER makes the pair fully request-determined, so the pre-check never
/// depends on projection content at all.
///
/// `Some(None)` counts as supplied, and that is deliberate: an explicit clear of
/// ONE half leaves the slot partially set, which the aggregate refuses with the
/// slot's `*-incomplete` code anyway — the edge just answers it before the
/// dispatch.
fn slot_credential_half_supplied(provider_supplied: bool, key_supplied: bool) -> bool {
    provider_supplied != key_supplied
}

/// Ownership denial on an AI-config vault key reference (issue #552) →
/// 403 `ai-config.vault-key-forbidden`. Distinct from `forbidden_ai_config()`
/// (credential-role denial) and from the #528 provider-mismatch 409 so the
/// client can render "this credential is not yours" instead of a generic
/// authorization failure.
fn forbidden_vault_key() -> ApiError {
    ApiError::AiConfigVaultKeyForbidden(
        "the submitted vault key is not owned by the authenticated caller",
    )
}

/// Ownership denial on a settings credential binding (issue #555) → 403
/// `settings.binding-forbidden`. Distinct from `ApiError::SettingsForbidden`
/// (credential-role denial): the caller *is* allowed to manage credentials,
/// this particular binding simply is not theirs.
fn forbidden_settings_binding() -> ApiError {
    ApiError::SettingsBindingForbidden(
        "the credential binding is not owned by the authenticated caller",
    )
}

/// API-edge ownership pre-check for a settings credential binding (issue
/// #555): `GET`/`PATCH`/`DELETE /settings/{id}` may only touch a binding the
/// authenticated caller owns. The credential role alone is not enough — the
/// binding's `owner` (recorded once, from the bind event's
/// `EventMetadata.actor`, issue #552) must match the caller, or any
/// credential-role member could read, rotate and thereby destroy another
/// user's Vault secret. The read-model lookup lives in the handlers, the only
/// legitimate projection consumer (CQRS boundary).
///
/// Fails closed, mirroring `require_owned_vault_key` (issue #552): a legacy
/// row with an unknown owner (`owner IS NULL` before re-projection) denies
/// exactly like a foreign row, so rotate can never be used to claim a
/// NULL-owner binding.
fn require_owned_settings_binding(view: &SettingsView, caller: &UserId) -> Result<(), ApiError> {
    if view.owner.as_ref() == Some(caller) {
        return Ok(());
    }
    Err(forbidden_settings_binding())
}

/// API-edge ownership pre-check for an AI-config vault key reference (issue
/// #552): the referenced binding must exist AND be owned by the authenticated
/// caller, otherwise the worker would later read and use a foreign credential
/// (confused deputy). The read-model lookup lives here because the handler is
/// the only legitimate projection consumer (CQRS boundary). Unknown keys and
/// legacy unknown-owner rows fail closed into `ai-config.vault-key-forbidden`.
async fn require_owned_vault_key<P: Ports>(
    state: &AppState<P>,
    vault_key_id: &str,
    caller: &UserId,
) -> Result<(), ApiError> {
    let binding = state
        .ports
        .settings_repo()
        .find_by_vault_key(vault_key_id)
        .await?;
    if binding
        .as_ref()
        .is_some_and(|view| view.owner.as_ref() == Some(caller))
    {
        return Ok(());
    }
    Err(forbidden_vault_key())
}

/// Season-role/ownership denial on an AI import job (upload block-scope,
/// status/preview/apply) → 403 `ai-import.forbidden` (issue #470). Distinct
/// from `forbidden_ai_config()` so the job/apply screens can render their
/// "active piece role in this season" narrative instead of the
/// credential-role one.
fn forbidden_ai_job() -> ApiError {
    ApiError::AiImportForbidden("not authorized for this AI import job")
}

/// Render a JSON response with `Cache-Control: no-store` — AI import job and
/// preview payloads are user-specific and must not be retained by browsers or
/// intermediary caches (CWE-525).
fn no_store_json<T: serde::Serialize>(status: StatusCode, value: T) -> Response {
    let mut response = (status, Json(value)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[utoipa::path(
    post,
    path = "/ai-import/config",
    request_body = CreateAiConfigRequest,
    // 422 is reachable on this route: the aggregate's own validation (unknown vision
    // model, `ai-config.vision-model-unknown`) and, since issue #1089, the measured-benchmark
    // refusal of an extraction model (`ai-config.extraction-model-out-of-band`), which the
    // layer above the aggregate translates so the detail can name the submitted model.
    responses(
        (status = 201, body = IdVersionResponse),
        (status = 403, body = ProblemDetails),
        (status = 422, body = ProblemDetails)
    )
)]
pub async fn create_ai_config<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(request): Json<CreateAiConfigRequest>,
) -> ApiResult<IdVersionResponse> {
    // AUTHZ-GATE: only active credential-role members may create AI config.
    if !credential_role_gate(&state, &current_user).await? {
        return Err(forbidden_ai_config());
    }
    // Vault-key ownership pre-check (issue #552): the referenced credential
    // binding must exist and belong to the caller, otherwise the AI worker
    // would later read and use a foreign credential (confused deputy). The
    // read-model lookup stays at the API edge (CQRS boundary).
    require_owned_vault_key(&state, &request.vault_key_id, &current_user.sub).await?;
    // Decision Model credential pre-check (issue #722, design D1): the
    // decision key must be same-provider-same-key, a distinct owned active
    // credential of the decision provider, or — on a provider switch — bound
    // to the decision provider. Same fail-closed shape as #552.
    if let (Some(decision_provider), Some(decision_vault_key_id)) = (
        request.decision_provider,
        request.decision_vault_key_id.as_deref(),
    ) {
        validate_decision_vault_key(
            &state,
            decision_vault_key_id,
            decision_provider,
            &request.vault_key_id,
            request.provider,
            &current_user.sub,
        )
        .await?;
    }
    // Vision-slot credential pre-check (issue #1013): same-key reuse inside one
    // provider or a distinct owned credential of the vision provider. Same
    // fail-closed shape as the decision slot (#722) and #552.
    if let (Some(vision_provider), Some(vision_vault_key_id)) = (
        request.vision_provider,
        request.vision_vault_key_id.as_deref(),
    ) {
        validate_vision_vault_key(
            &state,
            vision_vault_key_id,
            vision_provider,
            &request.vault_key_id,
            request.provider,
            &current_user.sub,
        )
        .await?;
    }
    let id = Uuid::now_v7();
    // Acceptance: every successful config write leaves a greppable trace of the
    // decision triple's presence (issue #769). Computed *before* the command is
    // built, because the request fields are moved into `CreateAiConfig`. No
    // secrets — only provider/model and whether the decision key is shared with
    // the extraction key.
    let decision_key_binding = match &request.decision_vault_key_id {
        Some(key) if key == &request.vault_key_id => "shared",
        Some(_) => "own",
        None => "none",
    };
    let logged_decision_model = request.decision_model.clone();
    // Same greppable trace for the vision slot (issue #1013): which provider
    // and model actually serve page images, and whether its key is shared.
    let vision_key_binding = match &request.vision_vault_key_id {
        Some(key) if key == &request.vault_key_id => "shared",
        Some(_) => "own",
        None => "none",
    };
    let logged_vision_model = request.vision_model.clone();
    // Issue #1089 lever (5): the refusal must NAME the model, and the request
    // field is moved into the command, so the submitted ID is captured first.
    let submitted_extraction_model = request.assistant_model.clone();
    let (id, version) = state
        .ports
        .ai_config_commands()
        .create(
            current_user.sub.clone(),
            CreateAiConfig {
                id,
                user_id: current_user.sub,
                provider: request.provider,
                assistant_model: request.assistant_model,
                image_model: request.image_model,
                prompts: request.prompts,
                vault_key_id: request.vault_key_id,
                cost_display_preference: request.cost_display_preference,
                decision_provider: request.decision_provider,
                decision_model: request.decision_model,
                decision_vault_key_id: request.decision_vault_key_id,
                vision_provider: request.vision_provider,
                vision_model: request.vision_model,
                vision_vault_key_id: request.vision_vault_key_id,
                vision_zdr_attested: request.vision_zdr_attested,
                reasoning_effort: request.reasoning_effort,
                zdr_attested: request.zdr_attested,
            },
        )
        .await
        .map_err(|err| extraction_band_refusal(err, &submitted_extraction_model))?;
    tracing::info!(
        config_id = %id,
        version = version.0,
        decision_provider = request.decision_provider.map_or("none", breakdown_core::ai::LlmProvider::as_str),
        decision_model = logged_decision_model.as_deref().unwrap_or("none"),
        decision_key = %decision_key_binding,
        vision_provider = request.vision_provider.map_or("none", breakdown_core::ai::LlmProvider::as_str),
        vision_model = logged_vision_model.as_deref().unwrap_or("none"),
        vision_key = %vision_key_binding,
        vision_zdr_attested = request.vision_zdr_attested,
        "ai_config created"
    );
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/ai-import/config/{id}",
    params(("id" = Uuid, Path)),
    responses((status = 200, body = AiConfigView), (status = 403, body = ProblemDetails))
)]
pub async fn get_ai_config<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<AiConfigView> {
    // AUTHZ-GATE: AI configuration is a credential-role-only view.
    if !credential_role_gate(&state, &current_user).await? {
        return Err(forbidden_ai_config());
    }
    let view = state.ports.ai_config_repo().find_by_id(id).await?;
    if view.user_id != current_user.sub {
        return Err(forbidden_ai_config());
    }
    Ok((StatusCode::OK, Json(view)))
}

#[utoipa::path(
    get,
    path = "/ai-import/config",
    params(ListParams),
    responses((status = 200, body = Vec<AiConfigView>), (status = 403, body = ProblemDetails))
)]
pub async fn list_ai_configs<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Query(params): Query<ListParams>,
) -> Result<Response, ApiError> {
    // AUTHZ-GATE: AI configuration discovery is a credential-role-only view;
    // rows are owner-scoped so a caller can only ever discover their own.
    if !credential_role_gate(&state, &current_user).await? {
        return Err(forbidden_ai_config());
    }
    let views = state
        .ports
        .ai_config_repo()
        .list_for_user(
            &current_user.sub,
            params.limit.unwrap_or(50),
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok(no_store_json(StatusCode::OK, views))
}

#[utoipa::path(
    patch,
    path = "/ai-import/config/{id}",
    params(("id" = Uuid, Path)),
    request_body = UpdateAiConfigRequest,
    // 409 `ai-config.version-mismatch`: a stale optimistic-lock `version` on
    // edit surfaces the scoped version-conflict code (issue #481), and a
    // replacement key that is not an active credential of the requested
    // provider surfaces `ai-config.provider-mismatch` (issue #528) — both
    // declared here as the reachable 409 of the same route.
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails),
        (status = 409, body = ProblemDetails),
        // 422: aggregate validation, including `ai-config.extraction-model-out-of-band`
        // when the edit CHANGES the provider/assistant-model pair (issue #1089).
        (status = 422, body = ProblemDetails)
    )
)]
pub async fn update_ai_config<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(request): Json<UpdateAiConfigRequest>,
) -> ApiResult<AggregateVersion> {
    // AUTHZ-GATE: AI configuration mutation requires credential role and ownership.
    if !credential_role_gate(&state, &current_user).await? {
        return Err(forbidden_ai_config());
    }
    let view = state.ports.ai_config_repo().find_by_id(id).await?;
    if view.user_id != current_user.sub {
        return Err(forbidden_ai_config());
    }
    // Provider-binding pre-check for an INTRODUCED credential (issue #528).
    // The aggregate rejects a provider change that reuses the CURRENT vault
    // key; this edge check closes the other half — a NEW key must actually be
    // an active credential of the requested provider, otherwise the worker
    // would later pick the client from `provider` and authenticate with a
    // foreign key. Since issue #552 it additionally requires the binding to
    // be owned by the authenticated caller (403
    // `ai-config.vault-key-forbidden`). The read-model lookup lives here
    // because the handler is the only legitimate projection consumer (CQRS
    // boundary); the aggregate only ever sees the opaque key and cannot
    // resolve its provider.
    //
    // Skipped ONLY for an unchanged key while the request acts on exactly the
    // projected state (`version` echoed from the same read model): then either
    // the aggregate is at that version — the stored key IS this key, nothing is
    // reintroduced — or the command fails the optimistic-lock guard below and
    // writes nothing. A request AHEAD of the projection may be resubmitting an
    // OLDER key that has been revoked since, and it is the only validation the
    // SHARED-key path of the secondary slots relies on (`validate_secondary_
    // vault_key` accepts same-key reuse without its own lookup), so it must be
    // re-checked (issue #1013 review, round 4).
    let acting_on_projected_state = request.version == view.version;
    let primary_key_unchanged =
        request.vault_key_id == view.vault_key_id && request.provider == view.provider;
    if !(primary_key_unchanged && acting_on_projected_state) {
        validate_replacement_vault_key(
            &state,
            &request.vault_key_id,
            request.provider,
            &current_user.sub,
        )
        .await?;
    }
    // Decision Model credential pre-check (issue #722). The aggregate
    // resolves omitted tri-state fields from the STORED configuration, so
    // the edge must validate the EFFECTIVE (resolved) binding — validating
    // only a request-introduced pair would let a partial update persist a
    // foreign or provider-mismatched key that the worker later fetches.
    // The same-key exception depends on the extraction provider/key too, so
    // the effective values are checked against those as well.
    let effective_decision_provider = request.decision_provider.unwrap_or(view.decision_provider);
    let effective_decision_key = request
        .decision_vault_key_id
        .clone()
        .unwrap_or_else(|| view.decision_vault_key_id.clone());
    // Acceptance: every successful config write leaves a greppable trace of the
    // decision triple's presence (issue #769). Computed *before* the command is
    // built, because the request fields are moved into `UpdateAiConfig`. Logs
    // the *effective* (resolved) triple, since `update` is tri-state. No secrets.
    let effective_decision_model = request
        .decision_model
        .clone()
        .unwrap_or_else(|| view.decision_model.clone());
    // The extraction model this config now uses (issue #871): `update` is
    // tri-state, so an omitted field keeps the stored value.
    let effective_model = request.assistant_model.clone();
    let decision_key_binding = match &effective_decision_key {
        Some(key) if key == &request.vault_key_id => "shared",
        Some(_) => "own",
        None => "none",
    };
    // A Decision credential PATCH must carry BOTH halves of the pair — the
    // same fail-closed rule the vision slot below needs (issue #1013 review),
    // applied to the slot that has carried this shape since #722: a half-set
    // pair is completed from the aggregate's own state, which this edge cannot
    // see, so no pair could be checked — and a populated but stale projection
    // would only validate the wrong half.
    if slot_credential_half_supplied(
        request.decision_provider.is_some(),
        request.decision_vault_key_id.is_some(),
    ) {
        return Err(ApiError::from(DomainError::from(
            AiConfigError::DecisionProviderRequired,
        )));
    }
    // Re-validation is skipped ONLY when the request changes nothing about the
    // pair AND it acts on exactly the projected state (`version` echoed from the
    // same read model). Then the skip is provably safe: either the aggregate is
    // at that version — so the stored pair IS the projected pair, nothing is
    // (re)introduced — or the command fails the optimistic-lock guard below and
    // writes nothing. A request AHEAD of the projection (a stale read model) may
    // be resubmitting an OLDER pair whose key has since been revoked, and prior
    // validation proves ownership and provider binding at INTRODUCTION time, not
    // current active state — so that case is re-checked (issue #1013 review,
    // round 3).
    let decision_pair_unchanged = effective_decision_provider == view.decision_provider
        && effective_decision_key == view.decision_vault_key_id
        && request.provider == view.provider
        && request.vault_key_id == view.vault_key_id;
    if (!decision_pair_unchanged || !acting_on_projected_state)
        && let (Some(decision_provider), Some(decision_vault_key_id)) = (
            effective_decision_provider,
            effective_decision_key.as_deref(),
        )
    {
        validate_decision_vault_key(
            &state,
            decision_vault_key_id,
            decision_provider,
            &request.vault_key_id,
            request.provider,
            &current_user.sub,
        )
        .await?;
    }
    // Vision-slot credential pre-check (issue #1013), resolved EFFECTIVE
    // values like the decision slot above: the aggregate fills omitted
    // tri-state fields from the STORED slot, so validating only a
    // request-introduced pair would let a partial update persist a foreign or
    // provider-mismatched key that the worker later fetches. The same-key
    // exception depends on the extraction provider/key too.
    let effective_vision_provider = request.vision_provider.unwrap_or(view.vision_provider);
    let effective_vision_key = request
        .vision_vault_key_id
        .clone()
        .unwrap_or_else(|| view.vision_vault_key_id.clone());
    let effective_vision_model = request
        .vision_model
        .clone()
        .unwrap_or_else(|| view.vision_model.clone());
    // The Vision pair the config will have: page-streamed PDF schedule jobs are
    // gated on it, so their breaker stamp follows this pair (issues #1013, #1190).
    let effective_vision_pair = match (
        effective_vision_provider,
        effective_vision_model.as_deref(),
        effective_vision_key.as_deref(),
    ) {
        (Some(provider), Some(model), Some(_)) if !model.trim().is_empty() => {
            Some((provider, model))
        }
        _ => None,
    };
    // A stale projection cannot resolve an OMITTED tri-state Vision field: the
    // aggregate fills it from committed state, which may already be ahead of
    // `view`. Only trust the effective pair when the projection is at the
    // request's version or the request supplies all three Vision fields
    // (issue #1190 review). Otherwise the restamp must skip PDF schedules.
    let vision_fields_supplied = request.vision_provider.is_some()
        && request.vision_model.is_some()
        && request.vision_vault_key_id.is_some();
    let vision_restamp = if request.version == view.version || vision_fields_supplied {
        Some(effective_vision_pair)
    } else {
        None
    };
    // A Vision credential PATCH must carry BOTH halves of the pair (issue
    // #1013 review): a half-set pair is completed from the aggregate's own
    // state, so the edge cannot form — let alone verify — the pair that will be
    // stored, and a populated but stale projection only makes it verify the
    // WRONG half (projection `(EURouter, key-A)` + aggregate `(Ovhcloud,
    // key-B)` + a key-A-only PATCH would store key-A with Ovhcloud).
    if slot_credential_half_supplied(
        request.vision_provider.is_some(),
        request.vision_vault_key_id.is_some(),
    ) {
        return Err(ApiError::from(DomainError::from(
            AiConfigError::VisionProviderRequired,
        )));
    }
    // Same skip rule as the Decision slot above (issue #1013 review, round 3):
    // an unchanged pair is only trusted while the request acts on exactly the
    // projected state; otherwise the pair is re-validated, because a stale read
    // model can hand back a key that has been revoked since it was stored.
    let vision_pair_unchanged = effective_vision_provider == view.vision_provider
        && effective_vision_key == view.vision_vault_key_id
        && request.provider == view.provider
        && request.vault_key_id == view.vault_key_id;
    if (!vision_pair_unchanged || !acting_on_projected_state)
        && let (Some(vision_provider), Some(vision_vault_key_id)) =
            (effective_vision_provider, effective_vision_key.as_deref())
    {
        validate_vision_vault_key(
            &state,
            vision_vault_key_id,
            vision_provider,
            &request.vault_key_id,
            request.provider,
            &current_user.sub,
        )
        .await?;
    }
    let vision_key_binding = match &effective_vision_key {
        Some(key) if key == &request.vault_key_id => "shared",
        Some(_) => "own",
        None => "none",
    };
    // Optimistic lock: the request echoes the fetched config's `version`; a
    // stale version surfaces as the scoped `ai-config.version-mismatch` (409,
    // issue #481) instead of the generic `concurrency.version-mismatch`, so
    // the AI-config edit screen renders its "changed elsewhere — refresh"
    // narrative. The typed expected/current extensions are preserved.
    // Issue #871: the command consumes `current_user.sub`, but the breaker-key
    // restamp below needs it again.
    let config_owner = current_user.sub.clone();
    let version = match state
        .ports
        .ai_config_commands()
        .update(
            current_user.sub,
            UpdateAiConfig {
                id,
                provider: request.provider,
                assistant_model: request.assistant_model,
                image_model: request.image_model,
                prompts: request.prompts,
                vault_key_id: request.vault_key_id,
                cost_display_preference: request.cost_display_preference,
                decision_provider: request.decision_provider,
                decision_model: request.decision_model,
                decision_vault_key_id: request.decision_vault_key_id,
                vision_provider: request.vision_provider,
                vision_model: request.vision_model,
                vision_vault_key_id: request.vision_vault_key_id,
                vision_zdr_attested: request.vision_zdr_attested,
                reasoning_effort: request.reasoning_effort,
                zdr_attested: request.zdr_attested,
                version: request.version,
            },
        )
        .await
    {
        Ok(version) => version,
        Err(DomainError::VersionConflict { expected, current }) => {
            return Err(ApiError::AiConfigVersionMismatch(expected, current));
        }
        Err(err) => return Err(extraction_band_refusal(err, &effective_model)),
    };
    tracing::info!(
        config_id = %id,
        version = version.0,
        decision_provider = effective_decision_provider.map_or("none", breakdown_core::ai::LlmProvider::as_str),
        decision_model = effective_decision_model.as_deref().unwrap_or("none"),
        decision_key = %decision_key_binding,
        vision_provider = effective_vision_provider.map_or("none", breakdown_core::ai::LlmProvider::as_str),
        vision_model = effective_vision_model.as_deref().unwrap_or("none"),
        vision_key = %vision_key_binding,
        "ai_config updated"
    );
    // Issue #871 (D-A2b layer 1): the breaker key of every queued job follows a
    // config change. The claim predicate filters on the pair a job was enqueued
    // with, so without this stamp a job uploaded under the old provider would be
    // filtered against a breaker it no longer uses — and could wait out the whole
    // hold window for an endpoint it will never call.
    //
    // Best-effort by contract: the config write already succeeded, so a failed
    // stamp must not turn it into an error (the worker's post-`resolve_config`
    // re-check repairs the snapshot authoritatively on the next attempt anyway).
    match state
        .ports
        .ai_import_queue()
        .restamp_user_breaker_pair(
            &config_owner,
            request.provider,
            &effective_model,
            vision_restamp,
        )
        .await
    {
        Ok(0) => {}
        Ok(restamped) => tracing::info!(
            restamped,
            provider = request.provider.as_str(),
            "ai-import job breaker keys follow the config change (issue #871)"
        ),
        Err(error) => tracing::warn!(
            %error,
            "could not restamp ai-import job breaker keys after the config change (issue #871)"
        ),
    }
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    post,
    path = "/ai-import/config/{id}/revoke",
    params(("id" = Uuid, Path)),
    request_body = RevokeAiConfigRequest,
    // 409 `ai-config.version-mismatch`: a stale optimistic-lock `version` on
    // revoke surfaces the scoped version-conflict code (issue #481) — declared
    // here so the wire contract models the reachable conflict response.
    responses(
        (status = 200, body = AggregateVersion),
        (status = 403, body = ProblemDetails),
        (status = 409, body = ProblemDetails)
    )
)]
pub async fn revoke_ai_config<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(request): Json<RevokeAiConfigRequest>,
) -> ApiResult<AggregateVersion> {
    // AUTHZ-GATE: revoking the AI credential binding requires credential role and ownership.
    if !credential_role_gate(&state, &current_user).await? {
        return Err(forbidden_ai_config());
    }
    let view = state.ports.ai_config_repo().find_by_id(id).await?;
    if view.user_id != current_user.sub {
        return Err(forbidden_ai_config());
    }
    // Optimistic lock (same scoped 409 as the update path, issue #481).
    let version = match state
        .ports
        .ai_config_commands()
        .revoke(
            current_user.sub,
            RevokeAiConfig {
                id,
                version: request.version,
            },
        )
        .await
    {
        Ok(version) => version,
        Err(DomainError::VersionConflict { expected, current }) => {
            return Err(ApiError::AiConfigVersionMismatch(expected, current));
        }
        Err(err) => return Err(err.into()),
    };
    // Acceptance: every config lifecycle write leaves a greppable trace (issue #769).
    tracing::info!(
        config_id = %id,
        version = version.0,
        "ai_config revoked"
    );
    Ok((StatusCode::OK, Json(version)))
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiProviderInfo {
    pub provider: LlmProvider,
    /// Canonical lowercase path key for `/ai-import/providers/{provider}/models`.
    pub key: String,
    /// Whether this provider natively hosts Decision Models, i.e. serves a
    /// non-empty `GET /ai-import/providers/{provider}/decision-models` catalog
    /// (issue #736). Served so the client's Decision provider picker reads the
    /// capability from its own route instead of mirroring a hardcoded provider
    /// allowlist — the backend predicate stays the single source of truth.
    ///
    /// `#[serde(default)]`: the flag is additive on the wire — a backend that
    /// predates the field (an OLD server behind a NEW client, the released-app
    /// skew case) omits it, the property is therefore NOT `required` in the
    /// contract, and the generated client reads an absent flag as `false`
    /// instead of failing the whole provider list on a null-field error
    /// (CodeRabbit review, mirroring `ModelInfo::recommended`, PR #489).
    #[serde(default)]
    pub decision_capable: bool,
}

#[utoipa::path(
    get,
    path = "/ai-import/providers",
    responses((status = 200, body = [AiProviderInfo]), (status = 404, body = ProblemDetails), (status = 403, body = ProblemDetails))
)]
pub async fn list_ai_providers<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
) -> ApiResult<Vec<AiProviderInfo>> {
    // AUTHZ-GATE: provider/model discovery is a credential-administration
    // capability and must be checked inside the authenticated handler —
    // decided via the (fallible) credential-role policy.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&current_user.sub)
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(ApiError::AiConfigForbidden(
            "not authorized to discover AI providers",
        ));
    }
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    Ok((
        StatusCode::OK,
        // Delegate to the centralized provider registry (infra::ai::provider_registry).
        Json(
            infra::ai::list_providers()
                .into_iter()
                .map(|info| AiProviderInfo {
                    provider: info.variant,
                    key: info.key.clone(),
                    decision_capable: infra::ai::is_decision_capable(info.variant),
                })
                .collect::<Vec<_>>(),
        ),
    ))
}

#[utoipa::path(
    get,
    path = "/ai-import/providers/{provider}/models",
    params(("provider" = String, Path, description = "Curated provider key")),
    responses((status = 200, body = [ModelInfo]), (status = 422, body = ProblemDetails), (status = 404, body = ProblemDetails), (status = 403, body = ProblemDetails))
)]
pub async fn list_ai_models<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(provider): Path<String>,
) -> ApiResult<Vec<ModelInfo>> {
    // AUTHZ-GATE: model discovery can reveal credential-backed integrations —
    // decided via the (fallible) credential-role policy.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&current_user.sub)
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(ApiError::AiConfigForbidden(
            "not authorized to discover AI models",
        ));
    }
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    let provider = parse_ai_provider(&provider)?;
    // Pricing enrichment (issue #675): the API edge is the only legitimate
    // read-model consumer — attach `ai_model_pricing` rows to each curated
    // model. Models without a pricing row (e.g. Ollama) keep `pricing:
    // null` — never a fabricated zero-price object.
    let mut models = infra::ai::curated_models(provider);
    // Pricing is advisory data: a pricing-read-model failure must not make
    // the model picker unavailable (the workers degrade to `Unknown` cost
    // snapshots the same way). Log and serve the unpriced catalog.
    let pricing_rows = match state
        .ports
        .ai_model_pricing_repo()
        .list_for_provider(provider)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %error,
                provider = provider.as_str(),
                "pricing lookup failed; serving unpriced catalog"
            );
            Vec::new()
        }
    };
    for model in &mut models {
        model.pricing = pricing_rows
            .iter()
            .find(|row| row.model == model.id)
            .map(|row| row.pricing.clone());
    }
    Ok((StatusCode::OK, Json(models)))
}

/// Curated Decision Model catalog for one provider (issue #722). Mirrors
/// `list_ai_models` with the decision-model catalog — the same pricing
/// enrichment, the same credential-role gate, and `pricing: null` honest
/// degradation on a pricing read-model failure.
#[utoipa::path(
    get,
    path = "/ai-import/providers/{provider}/decision-models",
    params(("provider" = String, Path, description = "Provider key (e.g. neuralwatt, eurouter, openrouter)")),
    // 404 `ai-import.disabled` (feature flag off) and 422
    // `ai-config.validation` (unknown provider key) are reachable — mirror
    // the sibling `list_ai_models` contract.
    responses(
        (status = 200, body = [ModelInfo]),
        (status = 403, body = ProblemDetails),
        (status = 404, body = ProblemDetails),
        (status = 422, body = ProblemDetails)
    )
)]
pub async fn list_ai_decision_models<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(provider): Path<String>,
) -> ApiResult<Vec<ModelInfo>> {
    // AUTHZ-GATE: model discovery can reveal credential-backed integrations —
    // decided via the (fallible) credential-role policy.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&current_user.sub)
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(ApiError::AiConfigForbidden(
            "not authorized to discover AI models",
        ));
    }
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    let provider = parse_ai_provider(&provider)?;
    let mut models = infra::ai::curated_decision_models(provider);
    // Pricing is advisory data (see `list_ai_models`): a pricing-read-model
    // failure must not make the picker unavailable — serve the unpriced
    // catalog. Decision models seeded by the #722 migration carry real rows;
    // unknown ones keep `pricing: null` (never a fabricated zero price).
    let pricing_rows = match state
        .ports
        .ai_model_pricing_repo()
        .list_for_provider(provider)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %error,
                provider = provider.as_str(),
                "pricing lookup failed; serving unpriced decision-model catalog"
            );
            Vec::new()
        }
    };
    for model in &mut models {
        model.pricing = pricing_rows
            .iter()
            .find(|row| row.model == model.id)
            .map(|row| row.pricing.clone());
    }
    Ok((StatusCode::OK, Json(models)))
}

/// Curated image-generation model catalog for one provider (issue #732).
/// Mirrors `list_ai_decision_models` with the image-model catalog from
/// `curated_image_model_ids` (#675 prep for #673) — the same credential-role
/// gate, the same pricing enrichment, and `pricing: null` honest degradation
/// on a pricing read-model failure. A text-only provider serves an EMPTY
/// 200 list (the honest signal the client's image picker collapses to
/// "— none —" on) — it must NOT fall back to the text catalog.
#[utoipa::path(
    get,
    path = "/ai-import/providers/{provider}/image-models",
    params(("provider" = String, Path, description = "Provider key (e.g. gemini, openai)")),
    responses(
        (status = 200, body = [ModelInfo]),
        (status = 403, body = ProblemDetails),
        (status = 404, body = ProblemDetails),
        (status = 422, body = ProblemDetails)
    )
)]
pub async fn list_ai_image_models<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(provider): Path<String>,
) -> ApiResult<Vec<ModelInfo>> {
    // AUTHZ-GATE: model discovery can reveal credential-backed integrations —
    // decided via the (fallible) credential-role policy.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&current_user.sub)
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(ApiError::AiConfigForbidden(
            "not authorized to discover AI models",
        ));
    }
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    let provider = parse_ai_provider(&provider)?;
    let mut models = infra::ai::curated_image_models(provider);
    // Pricing is advisory data (see `list_ai_models`): a pricing-read-model
    // failure must not make the picker unavailable — serve the unpriced
    // catalog. Image models seeded by the #675 migration carry real rows;
    // unknown ones keep `pricing: null` (never a fabricated zero price).
    let pricing_rows = match state
        .ports
        .ai_model_pricing_repo()
        .list_for_provider(provider)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %error,
                provider = provider.as_str(),
                "pricing lookup failed; serving unpriced image-model catalog"
            );
            Vec::new()
        }
    };
    for model in &mut models {
        model.pricing = pricing_rows
            .iter()
            .find(|row| row.model == model.id)
            .map(|row| row.pricing.clone());
    }
    Ok((StatusCode::OK, Json(models)))
}

/// Curated **vision** (page-image) model catalog for one provider (issue
/// #1013). Mirrors `list_ai_decision_models` / `list_ai_image_models` with the
/// vision catalogue: the same credential-role gate, the same pricing
/// enrichment, and `pricing: null` honest degradation on a pricing read-model
/// failure.
///
/// A provider whose vision catalogue this workspace cannot verify serves an
/// EMPTY 200 list (a local `ollama` tag, an unverifiable reseller) — never the
/// text catalogue, which would offer a model that cannot see.
#[utoipa::path(
    get,
    path = "/ai-import/providers/{provider}/vision-models",
    params(("provider" = String, Path, description = "Provider key (e.g. ovhcloud, scaleway, nebius)")),
    responses(
        (status = 200, body = [ModelInfo]),
        (status = 403, body = ProblemDetails),
        (status = 404, body = ProblemDetails),
        (status = 422, body = ProblemDetails)
    )
)]
pub async fn list_ai_vision_models<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(provider): Path<String>,
) -> ApiResult<Vec<ModelInfo>> {
    // AUTHZ-GATE: model discovery can reveal credential-backed integrations —
    // decided via the (fallible) credential-role policy.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&current_user.sub)
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(ApiError::AiConfigForbidden(
            "not authorized to discover AI models",
        ));
    }
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    let provider = parse_ai_provider(&provider)?;
    let mut models = infra::ai::curated_vision_models(provider);
    // Pricing is advisory data (see `list_ai_models`): a pricing-read-model
    // failure must not make the picker unavailable — serve the unpriced
    // catalog. The EU vision fallbacks carry `curated_seed` rows (migration
    // `20261125000002`); an unseeded model keeps `pricing: null` rather than a
    // fabricated zero.
    let pricing_rows = match state
        .ports
        .ai_model_pricing_repo()
        .list_for_provider(provider)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %error,
                provider = provider.as_str(),
                "pricing lookup failed; serving unpriced vision-model catalog"
            );
            Vec::new()
        }
    };
    for model in &mut models {
        model.pricing = pricing_rows
            .iter()
            .find(|row| row.model == model.id)
            .map(|row| row.pricing.clone());
    }
    Ok((StatusCode::OK, Json(models)))
}

/// Wire shape for `GET /v1/ai-import/defaults` (issue #471): the
/// deployment's single-source prompt defaults (script/schedule) read from
/// `AI_IMPORT_DEFAULT_PROMPTS_PATH` or the built-in fallback TOML — the same
/// prompts the import workers seed from.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiImportDefaults {
    /// Default prompt seed for script imports.
    pub script: String,
    /// Default prompt seed for schedule imports (page-streaming vision path).
    pub schedule: String,
    /// Default prompt seed for the FLAT schedule path (legacy-PDF /
    /// plain-text: flattened text in, `ShootingSchedule` out) — CodeRabbit
    /// review, PR #967. Additive on the wire.
    pub schedule_flat: String,
}

#[utoipa::path(
    get,
    path = "/ai-import/defaults",
    // 500: an absent/invalid `AI_IMPORT_DEFAULT_PROMPTS_PATH` (or the built-in
    // TOML) is a server-side deployment fault. 503: the credential-role gate's
    // membership read failing (transient) surfaces as a mapped server error.
    responses((status = 200, body = AiImportDefaults), (status = 403, body = ProblemDetails), (status = 404, body = ProblemDetails), (status = 500, body = ProblemDetails), (status = 503, body = ProblemDetails))
)]
pub async fn get_ai_import_defaults<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
) -> ApiResult<AiImportDefaults> {
    // AUTHZ-GATE: prompt-default discovery is part of the same
    // credential-administration surface as the provider/model catalog reads
    // (list_ai_providers / list_ai_models) — decided via the (fallible)
    // credential-role policy.
    let decision = state
        .authorization_policy
        .authorize_credential_role(&current_user.sub)
        .await?;
    if decision != PolicyDecision::Allow {
        return Err(ApiError::AiConfigForbidden(
            "not authorized to discover AI prompt defaults",
        ));
    }
    if !state.ai_import_enabled {
        return Err(ApiError::FeatureDisabled("AI import is disabled"));
    }
    let defaults = infra::ai::default_prompts().map_err(map_prompt_defaults_error)?;
    Ok((
        StatusCode::OK,
        Json(AiImportDefaults {
            script: defaults.script,
            schedule: defaults.schedule,
            schedule_flat: defaults.schedule_flat,
        }),
    ))
}

/// Maps the prompt-file read/parse fault of `infra::ai::default_prompts()`
/// to a server error, so the wire never classifies a deployment fault as a
/// client error (CodeRabbit review, PR #489). A broken/absent
/// `AI_IMPORT_DEFAULT_PROMPTS_PATH` (or an invalid built-in TOML) becomes 500
/// `http.internal-error` — its reason carries the filesystem path, so it stays
/// log-only per ADR-031 decision 6 (internal text never reaches the wire).
/// Non-validation faults pass through untouched.
fn map_prompt_defaults_error(err: DomainError) -> DomainError {
    match err {
        err @ DomainError::Validation { .. } => DomainError::Internal {
            reason: err.to_string(),
        },
        _ => err,
    }
}

/// Map the aggregate's extraction-band refusal to the problem variant that
/// carries the offending model ID (issue #1089, lever 5).
///
/// The aggregate knows the code but not the wire shape, and `DomainError` has no
/// slot for a second payload: naming the model is therefore an API-edge job —
/// this is the only layer that still holds the submitted request. Every other
/// domain fault passes through untouched.
fn extraction_band_refusal(err: DomainError, model: &str) -> ApiError {
    let out_of_band = matches!(
        &err,
        DomainError::Validation { code, .. } if **code == AI_CONFIG_EXTRACTION_MODEL_OUT_OF_BAND
    );
    if !out_of_band {
        return ApiError::Domain(err);
    }
    tracing::debug!(
        model = %model,
        "refusing a measured out-of-band extraction model at save time"
    );
    ApiError::AiConfigExtractionModelOutOfBand(model.to_owned())
}

fn parse_ai_provider(value: &str) -> Result<LlmProvider, DomainError> {
    // Delegate to the centralized provider registry (infra::ai::provider_registry).
    infra::ai::resolve_provider(value)
        .ok_or_else(|| DomainError::validation(format!("unknown AI provider {value}")))
}

#[cfg(test)]
#[path = "ai_import_tests.rs"]
mod ai_import_tests;

/// Provider health + budget read (issue #942 W4). Its own module because the
/// read is a self-contained concern: it touches the caller's own Vault binding,
/// the account probe and the breaker read, and none of those belong in the
/// 390 KB handler file.
pub mod ai_provider_health;
pub use ai_provider_health::{
    AiProviderBreakerView, AiProviderBudgetView, AiProviderHealthQuery, AiProviderHealthView,
    get_ai_provider_health,
};

/// Build the full Axum router using the concrete `ProductionPorts` bundle.
/// Query parameters of `GET /ops/projector-health` (issue #409).
#[derive(Debug, Deserialize)]
pub struct ProjectorHealthQuery {
    /// Maximum number of dead-letter entries to return (1–500; default 100).
    pub limit: Option<i64>,
}

/// Deployment-scoped ops surface: projector health over the durable
/// dead-letter and checkpoint tables (issues #37/#409).
///
/// Returns the dead-letter count, the latest dead-letter entries and the
/// per-partition checkpoint progress — the HTTP counterpart of the runbook
/// SQL (`docs/operations/runbooks.md` → "Projector dead-letter health
/// (issue #37)").
#[utoipa::path(
    get,
    path = "/ops/projector-health",
    params(("limit" = Option<i64>, Query, description = "Maximum number of dead-letter entries to return (1-500, default 100)")),
    responses(
        (status = 200, description = "Projector health snapshot (dead letters + checkpoint progress)", body = ProjectorHealthSnapshot),
        (status = 400, description = "Invalid limit query parameter", body = ProblemDetails),
        (status = 403, description = "Caller does not hold the ops capability", body = ProblemDetails),
        (status = 500, body = ProblemDetails),
        (status = 503, description = "Read model unavailable", body = ProblemDetails)
    )
)]
pub async fn get_projector_health<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Query(params): Query<ProjectorHealthQuery>,
) -> ApiResult<ProjectorHealthSnapshot> {
    // AUTHZ-GATE: deployment-scoped ops surface (issue #409) — the caller
    // must hold an active `ops_admin` membership in any block or a place on
    // the `OPS_ADMIN_SUBS` bootstrap allowlist. The route is classified
    // `Authenticated` (requirement_for "/ops"), so this handler-internal
    // gate is the only authorization.
    match state
        .authorization_policy
        .authorize_ops(&current_user.sub)
        .await
    {
        Ok(PolicyDecision::Allow) => {}
        Ok(PolicyDecision::Deny) | Err(_) => {
            return Err(ApiError::Forbidden("ops capability required"));
        }
    }
    const DEFAULT_LIMIT: i64 = 100;
    const MAX_LIMIT: i64 = 500;
    let limit = match params.limit {
        None => DEFAULT_LIMIT,
        Some(n) if (1..=MAX_LIMIT).contains(&n) => n,
        Some(_) => return Err(ApiError::BadQueryParam("limit must be between 1 and 500")),
    };
    let repo = state.ports.projector_health_repo();
    let dead_letter_count = repo.dead_letter_count().await?;
    let dead_letters = repo.list_dead_letters(limit).await?;
    let checkpoints = repo.checkpoint_progress().await?;
    Ok((
        StatusCode::OK,
        Json(ProjectorHealthSnapshot {
            dead_letter_count,
            dead_letters,
            checkpoints,
        }),
    ))
}

// ---------------------------------------------------------------------------
// Outfit handlers (character look, composed from 0..n fundus pieces)
// ---------------------------------------------------------------------------

/// AUTHZ-GATE helper for outfit routes: resolve the owning character's season
/// and require a costume-department role there. The outfit itself carries no
/// season column — its scope is derived from `character_id`.
async fn authorize_outfit_scoped<P: Ports>(
    state: &AppState<P>,
    outfit: &OutfitView,
    user_id: UserId,
    denial: &'static str,
) -> Result<SeasonId, ApiError> {
    let character = state
        .ports
        .character_repo()
        .find_by_id(outfit.character_id)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(character.season_id, user_id),
        || ApiError::Forbidden(denial),
    )
    .await?;
    Ok(character.season_id)
}

/// Refuse a mutation whose season is archived (409 `season.archived`).
///
/// Issue #533 makes the archive the **terminal** lifecycle state: further
/// mutations are refused while the inventory stays readable. That asymmetry is
/// exactly why this check is *not* part of [`authorize_outfit_scoped`] — that
/// helper also serves the outfit **reads** (`get_outfit`), which must keep
/// working for an archived season.
///
/// Returns the season so a caller that also needs `project_id` reuses this one
/// read instead of a second roundtrip.
async fn reject_archived_season<P: Ports>(
    state: &AppState<P>,
    season_id: SeasonId,
) -> Result<SeasonView, ApiError> {
    let season = state.ports.season_repo().find_by_id(season_id.0).await?;
    if season.archived {
        return Err(ApiError::Domain(DomainError::Conflict {
            code: &SEASON_ARCHIVED,
            reason: "season is archived".into(),
        }));
    }
    Ok(season)
}

/// AUTHZ-GATE + archived-season gate for every outfit **mutation** handler.
///
/// `authorize_outfit_scoped` resolves the outfit's scope through its character
/// (the outfit carries no season column); this wrapper adds the archived-season
/// refusal that all eight mutation routes owe the domain invariant. Reads keep
/// using the scope-only helper — an archived season stays readable (#533), and
/// `create_outfit` uses [`reject_archived_season`] directly because the outfit
/// it gates does not exist yet.
async fn authorize_outfit_mutation<P: Ports>(
    state: &AppState<P>,
    outfit: &OutfitView,
    user_id: UserId,
    denial: &'static str,
) -> Result<SeasonView, ApiError> {
    let season_id = authorize_outfit_scoped(state, outfit, user_id, denial).await?;
    reject_archived_season(state, season_id).await
}

/// Resolve the audit `project_id` for a character (character → season →
/// series). Missing projections narrow to `None`: audit metadata must never
/// block a command.
async fn project_id_for_character_opt<P: Ports>(
    state: &AppState<P>,
    character_id: Uuid,
) -> Option<ProjectId> {
    match state.ports.character_repo().find_by_id(character_id).await {
        Ok(character) => match state
            .ports
            .season_repo()
            .find_by_id(character.season_id.0)
            .await
        {
            Ok(season) => Some(season.project_id),
            Err(err) => {
                tracing::warn!(error = %err, "season lookup failed; continuing without project_id");
                None
            }
        },
        Err(err) => {
            tracing::warn!(error = %err, "character lookup failed; continuing without project_id");
            None
        }
    }
}

/// Create an outfit for a character. `piece_ids` may be empty (an empty shell
/// establishes a named look before the garments are catalogued); layering is
/// permitted, and piece existence is pre-checked at this edge.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateOutfitRequest {
    pub character_id: Uuid,
    pub name: String,
    #[serde(default)]
    pub piece_ids: Vec<Uuid>,
}

/// Fork an existing outfit into an independent copy. Omitted fields inherit
/// from the source outfit, which the handler reads at the API edge (the only
/// legitimate read-model consumer per the CQRS boundary).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateOutfitVariantRequest {
    pub name: Option<String>,
    pub piece_ids: Option<Vec<Uuid>>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RenameOutfitRequest {
    pub name: String,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateOutfitNotesRequest {
    pub notes: String,
    pub version: AggregateVersion,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AddOutfitPieceRequest {
    pub piece_id: Uuid,
    pub version: AggregateVersion,
}

async fn ensure_pieces_exist<P: Ports>(
    state: &AppState<P>,
    piece_ids: &[Uuid],
) -> Result<(), ApiError> {
    for piece_id in piece_ids {
        state.ports.piece_repo().find_by_id(*piece_id).await?;
    }
    Ok(())
}

#[utoipa::path(
    post,
    path = "/outfits",
    request_body = CreateOutfitRequest,
    responses(
        (status = 201, description = "Outfit created", body = IdVersionResponse),
        (status = 404, description = "Character or piece not found", body = ProblemDetails),
        (status = 409, description = "Season archived", body = ProblemDetails),
        (status = 422, description = "Validation error", body = ProblemDetails),
    )
)]
pub async fn create_outfit<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Json(req): Json<CreateOutfitRequest>,
) -> ApiResult<IdVersionResponse> {
    // AUTHZ-GATE: the character's season is the outfit's scope; the role check
    // runs inside the handler because the route is authenticated only.
    let character = state
        .ports
        .character_repo()
        .find_by_id(req.character_id)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(character.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to manage outfits in this season"),
    )
    .await?;
    // The archive is terminal (#533), and every outfit mutation owes the same
    // refusal the other seven routes get from `authorize_outfit_mutation` —
    // entered here with the season the character already resolved.
    let season = reject_archived_season(&state, character.season_id).await?;
    ensure_pieces_exist(&state, &req.piece_ids).await?;

    let id = Uuid::now_v7();
    let cmd = CreateOutfit {
        id,
        character_id: req.character_id,
        name: req.name,
        piece_ids: req.piece_ids,
        project_id: Some(season.project_id),
    };
    let (id, version) = OutfitCommands::create(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        cmd,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    post,
    path = "/outfits/{id}/variants",
    params(("id" = Uuid, Path, description = "Source outfit id")),
    request_body = CreateOutfitVariantRequest,
    responses(
        (status = 201, description = "Variant created", body = IdVersionResponse),
        (status = 404, body = ProblemDetails),
        (status = 409, description = "Season archived", body = ProblemDetails),
        (status = 422, body = ProblemDetails),
    )
)]
pub async fn create_outfit_variant<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(source_id): Path<Uuid>,
    Json(req): Json<CreateOutfitVariantRequest>,
) -> ApiResult<IdVersionResponse> {
    // Copy-on-write fork: the source is read HERE (API edge, CQRS boundary) and
    // its data travels in the command, so the write side never touches the
    // projection.
    let source = state.ports.outfit_repo().find_by_id(source_id).await?;
    authorize_outfit_mutation(
        &state,
        &source,
        current_user.sub.clone(),
        "not authorized to manage outfits in this season",
    )
    .await?;

    let piece_ids = req.piece_ids.unwrap_or_else(|| source.piece_ids.clone());
    ensure_pieces_exist(&state, &piece_ids).await?;

    let id = Uuid::now_v7();
    let cmd = CreateOutfitVariant {
        id,
        source_outfit_id: source_id,
        character_id: source.character_id,
        name: req.name.unwrap_or_else(|| source.name.clone()),
        piece_ids,
        notes: req.notes.unwrap_or_else(|| source.notes.clone()),
        project_id: project_id_for_character_opt(&state, source.character_id).await,
    };
    let (id, version) = state
        .ports
        .wardrobe_commands()
        .create_variant(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::CREATED, Json(IdVersionResponse { id, version })))
}

#[utoipa::path(
    get,
    path = "/outfits/{id}",
    params(("id" = Uuid, Path, description = "Outfit id")),
    responses((status = 200, body = OutfitView), (status = 404, body = ProblemDetails))
)]
pub async fn get_outfit<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<OutfitView> {
    let outfit = state.ports.outfit_repo().find_by_id(id).await?;
    authorize_outfit_scoped(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to read outfits in this season",
    )
    .await?;
    Ok((StatusCode::OK, Json(outfit)))
}

#[utoipa::path(
    get,
    path = "/characters/{character_id}/outfits",
    description = "Lists the outfits of one character, newest first.",
    params(("character_id" = Uuid, Path, description = "Character id")),
    responses((status = 200, body = Vec<OutfitView>), (status = 404, body = ProblemDetails))
)]
pub async fn list_character_outfits<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(character_id): Path<Uuid>,
) -> ApiResult<Vec<OutfitView>> {
    let character = state
        .ports
        .character_repo()
        .find_by_id(character_id)
        .await?;
    membership_gate(
        state
            .ports
            .membership_repo()
            .has_active_costume_role_in_season(character.season_id, current_user.sub.clone()),
        || ApiError::Forbidden("not authorized to read outfits in this season"),
    )
    .await?;
    let views = state
        .ports
        .outfit_repo()
        .list_by_character(character_id)
        .await?;
    Ok((StatusCode::OK, Json(views)))
}

#[utoipa::path(
    patch,
    path = "/outfits/{id}/name",
    params(("id" = Uuid, Path, description = "Outfit id")),
    request_body = RenameOutfitRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, description = "Season archived", body = ProblemDetails),
        (status = 422, body = ProblemDetails),
    )
)]
pub async fn rename_outfit<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<RenameOutfitRequest>,
) -> ApiResult<AggregateVersion> {
    let outfit = state.ports.outfit_repo().find_by_id(id).await?;
    authorize_outfit_mutation(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to manage outfits in this season",
    )
    .await?;
    let cmd = RenameOutfit {
        id,
        name: req.name,
        project_id: project_id_for_character_opt(&state, outfit.character_id).await,
        version: req.version,
    };
    let version = OutfitCommands::rename(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        cmd,
    )
    .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    patch,
    path = "/outfits/{id}/notes",
    params(("id" = Uuid, Path, description = "Outfit id")),
    request_body = UpdateOutfitNotesRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, description = "Season archived", body = ProblemDetails),
        (status = 422, body = ProblemDetails),
    )
)]
pub async fn update_outfit_notes<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateOutfitNotesRequest>,
) -> ApiResult<AggregateVersion> {
    let outfit = state.ports.outfit_repo().find_by_id(id).await?;
    authorize_outfit_mutation(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to manage outfits in this season",
    )
    .await?;
    let cmd = UpdateOutfitNotes {
        id,
        notes: req.notes,
        project_id: project_id_for_character_opt(&state, outfit.character_id).await,
        version: req.version,
    };
    let version = OutfitCommands::update_notes(
        state.ports.wardrobe_commands(),
        current_user.sub.clone(),
        cmd,
    )
    .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    post,
    path = "/outfits/{id}/pieces",
    params(("id" = Uuid, Path, description = "Outfit id")),
    request_body = AddOutfitPieceRequest,
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, description = "Outfit or piece not found", body = ProblemDetails),
        (status = 409, description = "Season archived", body = ProblemDetails),
    )
)]
pub async fn add_outfit_piece<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AddOutfitPieceRequest>,
) -> ApiResult<AggregateVersion> {
    let outfit = state.ports.outfit_repo().find_by_id(id).await?;
    authorize_outfit_mutation(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to manage outfits in this season",
    )
    .await?;
    // Piece existence is the cross-aggregate pre-check this edge owes the
    // aggregate (404 `piece.not-found`, never a silently dangling reference).
    ensure_pieces_exist(&state, &[req.piece_id]).await?;
    let cmd = AddPieceToOutfit {
        id,
        piece_id: req.piece_id,
        project_id: project_id_for_character_opt(&state, outfit.character_id).await,
        version: req.version,
    };
    let version = state
        .ports
        .wardrobe_commands()
        .add_piece(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

#[utoipa::path(
    delete,
    path = "/outfits/{id}/pieces/{piece_id}",
    params(VersionRequest, ("id" = Uuid, Path), ("piece_id" = Uuid, Path)),
    responses(
        (status = 200, body = AggregateVersion),
        (status = 404, body = ProblemDetails),
        (status = 409, description = "Season archived", body = ProblemDetails),
    )
)]
pub async fn remove_outfit_piece<P: Ports>(
    State(state): State<AppState<P>>,
    current_user: CurrentUser,
    Path((id, piece_id)): Path<(Uuid, Uuid)>,
    Query(version): Query<VersionRequest>,
) -> ApiResult<AggregateVersion> {
    let outfit = state.ports.outfit_repo().find_by_id(id).await?;
    authorize_outfit_mutation(
        &state,
        &outfit,
        current_user.sub.clone(),
        "not authorized to manage outfits in this season",
    )
    .await?;
    let cmd = RemovePieceFromOutfit {
        id,
        piece_id,
        project_id: project_id_for_character_opt(&state, outfit.character_id).await,
        version: version.version,
    };
    let version = state
        .ports
        .wardrobe_commands()
        .remove_piece(current_user.sub.clone(), cmd)
        .await?;
    Ok((StatusCode::OK, Json(version)))
}

pub fn routes() -> Router<AppState<ProductionPorts>> {
    // Axum's `Bytes` extractor enforces a default 2 MB request limit; the AI
    // document bound is 20 MB by default. Raise the extractor limit to the same
    // configured bound so uploads up to `max_document_bytes` reach the handler
    // check (which returns PAYLOAD_TOO_LARGE for oversize bodies).
    let ai_document_limit = infra::ai::AiImportFeature::from_env()
        .bounds
        .max_document_bytes as usize;
    // The photo upload route must be able to accept what its own handler
    // accepts. `upload_piece_photo` enforces `PHOTO_MAX_SIZE_MB` (default
    // 20 MB) on the buffered body, but without a matching extractor limit
    // Axum's 2 MB `DefaultBodyLimit` rejects first, so the documented 20 MB
    // contract (and the dev edge's `request_body max_size`) was silently
    // capped at 2 MB with a 413 before the handler ever ran. Both limits
    // are derived from the same env var; the handler-side check stays the
    // authoritative one (it produces the RFC 9457 problem code).
    let photo_body_limit = std::env::var("PHOTO_MAX_SIZE_MB")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|mb| *mb > 0)
        .unwrap_or(20)
        .saturating_mul(1024 * 1024);
    Router::new()
        .route(
            "/health",
            routing::get(crate::health::get_health::<ProductionPorts>),
        )
        .route(
            "/meta/versions",
            routing::get(crate::meta::get_meta_versions),
        )
        .route(
            "/meta/credits",
            routing::get(crate::meta::get_meta_credits),
        )
        // Self surface (issue #816): the caller's global capability report.
        // Authenticated at the middleware (a deployment-scoped capability says
        // nothing about `X-Active-Block`); both predicates are resolved inside
        // the handler through the injected `AuthorizationPolicy`.
        .route(
            "/me/capabilities",
            routing::get(crate::me::get_my_capabilities::<ProductionPorts>),
        )
        .route(
            "/ops/projector-health",
            routing::get(get_projector_health::<ProductionPorts>),
        )
        .route(
            "/ai-import/scripts",
            routing::post(upload_ai_script::<ProductionPorts>),
        )
        .route(
            "/ai-import/schedules",
            routing::post(upload_ai_schedule::<ProductionPorts>),
        )
        // Raise the extractor limit only for the two AI upload routes; all other
        // routes keep Axum's default body limit.
        .route_layer(DefaultBodyLimit::max(ai_document_limit))
        .route(
            "/ai-import/jobs",
            routing::get(list_ai_import_jobs::<ProductionPorts>),
        )
        .route(
            "/ai-import/jobs/{id}",
            routing::get(get_ai_import_job::<ProductionPorts>)
                .delete(delete_ai_import_job::<ProductionPorts>),
        )
        .route(
            "/ai-import/jobs/{id}/events",
            routing::get(stream_ai_import_job_events::<ProductionPorts>),
        )
        .route(
            "/ai-import/jobs/{id}/apply-events",
            routing::get(stream_ai_import_apply_events::<ProductionPorts>),
        )
        .route(
            "/ai-import/jobs/{id}/preview",
            routing::get(get_ai_import_preview::<ProductionPorts>),
        )
        .route(
            "/ai-import/jobs/{id}/apply",
            routing::post(apply_ai_import::<ProductionPorts>),
        )
        .route(
            "/ai-import/jobs/{id}/target",
            routing::put(put_ai_import_job_target::<ProductionPorts>),
        )
        .route(
            "/ai-import/config",
            routing::post(create_ai_config::<ProductionPorts>)
                .get(list_ai_configs::<ProductionPorts>),
        )
        .route(
            "/ai-import/config/{id}",
            routing::get(get_ai_config::<ProductionPorts>).patch(update_ai_config::<ProductionPorts>),
        )
        .route(
            "/ai-import/config/{id}/revoke",
            routing::post(revoke_ai_config::<ProductionPorts>),
        )
        .route(
            "/ai-import/providers",
            routing::get(list_ai_providers::<ProductionPorts>),
        )
        .route(
            "/ai-import/providers/{provider}/models",
            routing::get(list_ai_models::<ProductionPorts>),
        )
        .route(
            "/ai-import/providers/{provider}/decision-models",
            routing::get(list_ai_decision_models::<ProductionPorts>),
        )
        .route(
            "/ai-import/providers/{provider}/image-models",
            routing::get(list_ai_image_models::<ProductionPorts>),
        )
        // Issue #1013: the page-image (vision) catalogue, a sibling route for
        // the same reason the decision and image slots have one — a fourth
        // model picker that must never fall back to the text catalogue.
        .route(
            "/ai-import/providers/{provider}/vision-models",
            routing::get(list_ai_vision_models::<ProductionPorts>),
        )
        .route(
            "/ai-import/providers/{provider}/health",
            routing::get(get_ai_provider_health::<ProductionPorts>),
        )
        .route(
            "/ai-import/defaults",
            routing::get(get_ai_import_defaults::<ProductionPorts>),
        )
        .route(
            "/settings/gdrive",
            routing::post(create_gdrive_credential::<ProductionPorts>),
        )
        .route(
            "/settings/{id}/gdrive",
            routing::patch(rotate_gdrive_credential::<ProductionPorts>),
        )
        .route("/settings/credentials", routing::post(create_credential::<ProductionPorts>))
        .route(
            "/settings/{id}",
            routing::get(get_settings::<ProductionPorts>).delete(revoke_settings::<ProductionPorts>),
        )
        .route(
            "/seasons",
            routing::post(create_season::<ProductionPorts>)
                .get(list_seasons::<ProductionPorts>),
        )
        .route("/seasons/{id}", routing::get(get_season::<ProductionPorts>))
        .route(
            "/seasons/{id}/membership",
            routing::get(get_season_membership::<ProductionPorts>),
        )
        .route(
            "/series/{id}/membership",
            routing::get(get_series_membership::<ProductionPorts>),
        )
        .route(
            "/seasons/{id}/name",
            routing::patch(rename_season::<ProductionPorts>),
        )
        .route(
            "/seasons/{id}/archive",
            routing::post(archive_season::<ProductionPorts>),
        )
        .route(
            "/blocks",
            routing::post(create_block::<ProductionPorts>).get(list_blocks::<ProductionPorts>),
        )
        .route("/blocks/{id}", routing::get(get_block::<ProductionPorts>))
        .route(
            "/blocks/{id}/audit",
            routing::get(get_block_audit::<ProductionPorts>),
        )
        .route(
            "/audit",
            routing::get(get_audit_history::<ProductionPorts>),
        )
        .route(
            "/blocks/{id}/members",
            routing::post(invite_member::<ProductionPorts>).get(list_members::<ProductionPorts>),
        )
        .route(
            "/blocks/{id}/members/accept",
            routing::post(accept_invitation::<ProductionPorts>),
        )
        .route(
            "/blocks/{id}/members/leave",
            routing::post(leave_block::<ProductionPorts>),
        )
        .route(
            "/blocks/{id}/members/{user_id}/role",
            routing::post(grant_role::<ProductionPorts>),
        )
        .route(
            "/blocks/{id}/members/{user_id}",
            routing::get(get_member::<ProductionPorts>).delete(remove_member::<ProductionPorts>),
        )
        .route(
            "/blocks/{id}/time-span",
            routing::patch(update_block_time_span::<ProductionPorts>),
        )
        .route(
            "/episodes",
            routing::post(create_episode::<ProductionPorts>).get(list_episodes::<ProductionPorts>),
        )
        .route(
            "/episodes/{id}",
            routing::get(get_episode::<ProductionPorts>),
        )
        .route(
            "/episodes/{id}/name",
            routing::patch(rename_episode::<ProductionPorts>),
        )
        .route(
            "/scenes",
            routing::post(create_scene::<ProductionPorts>).get(list_scenes::<ProductionPorts>),
        )
        .route("/scenes/{id}", routing::get(get_scene::<ProductionPorts>))
        .route(
            "/scenes/{id}/details",
            routing::patch(update_scene_details::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/characters",
            routing::post(assign_scene_character::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/characters/{character_id}",
            routing::delete(remove_scene_character::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/outfits",
            routing::post(add_scene_outfit_beat::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/outfits/{character_id}",
            routing::delete(clear_scene_outfit_beats::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/outfits/{character_id}/{order}",
            routing::patch(update_scene_outfit_beat::<ProductionPorts>)
                .delete(remove_scene_outfit_beat::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/shooting-days",
            routing::post(schedule_scene_on_shooting_day::<ProductionPorts>),
        )
        .route(
            "/scenes/{id}/shooting-days/{shooting_day_id}",
            routing::delete(unschedule_scene_from_shooting_day::<ProductionPorts>),
        )
        .route(
            "/episodes/{episode_id}/shooting-days",
            routing::post(create_shooting_day::<ProductionPorts>)
                .get(list_shooting_days::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}",
            routing::get(get_shooting_day::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}",
            routing::patch(update_shooting_day::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/archive",
            routing::post(archive_shooting_day::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/link-into/{target_id}",
            routing::post(link_shooting_day_into::<ProductionPorts>),
        )
        .route(
            "/characters",
            routing::post(create_character::<ProductionPorts>)
                .get(list_characters::<ProductionPorts>),
        )
        .route(
            "/characters/{id}",
            routing::get(get_character::<ProductionPorts>),
        )
        .route(
            "/characters/{id}/appearances",
            routing::get(get_character_appearances::<ProductionPorts>),
        )
        .route(
            "/characters/{id}/measurements",
            routing::patch(update_measurements::<ProductionPorts>),
        )
        .route(
            "/characters/{id}/contact",
            routing::patch(update_contact_info::<ProductionPorts>),
        )
        .route(
            "/characters/{id}/category",
            routing::patch(update_character_category::<ProductionPorts>),
        )
        .route(
            "/pieces",
            routing::post(create_piece::<ProductionPorts>).get(list_pieces::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}",
            routing::get(get_piece::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/notes",
            routing::patch(update_piece_notes::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/name",
            routing::patch(rename_piece::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/details",
            routing::post(add_piece_detail::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/details/{detail_id}",
            routing::patch(update_piece_detail::<ProductionPorts>)
                .delete(remove_piece_detail::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/category",
            routing::post(set_piece_category::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/seasons",
            routing::post(add_piece_to_season::<ProductionPorts>),
        )
        .route(
            "/pieces/{id}/seasons/{season_id}",
            routing::delete(remove_piece_from_season::<ProductionPorts>),
        )
        // --- Outfit endpoints (character look) ---
        .route(
            "/outfits",
            routing::post(create_outfit::<ProductionPorts>),
        )
        .route(
            "/outfits/{id}",
            routing::get(get_outfit::<ProductionPorts>),
        )
        .route(
            "/outfits/{id}/variants",
            routing::post(create_outfit_variant::<ProductionPorts>),
        )
        .route(
            "/outfits/{id}/name",
            routing::patch(rename_outfit::<ProductionPorts>),
        )
        .route(
            "/outfits/{id}/notes",
            routing::patch(update_outfit_notes::<ProductionPorts>),
        )
        .route(
            "/outfits/{id}/pieces",
            routing::post(add_outfit_piece::<ProductionPorts>),
        )
        .route(
            "/outfits/{id}/pieces/{piece_id}",
            routing::delete(remove_outfit_piece::<ProductionPorts>),
        )
        .route(
            "/characters/{character_id}/outfits",
            routing::get(list_character_outfits::<ProductionPorts>),
        )
        .route(
            "/outfits/{outfit_id}/photos",
            routing::post(upload_outfit_photo::<ProductionPorts>)
                .layer(DefaultBodyLimit::max(photo_body_limit)),
        )
        .route(
            "/outfits/{outfit_id}/photos/{photo_id}/bytes",
            routing::get(get_outfit_photo_bytes::<ProductionPorts>),
        )
        .route(
            "/outfits/{outfit_id}/photos/{photo_id}",
            routing::delete(delete_outfit_photo::<ProductionPorts>),
        )
        .route(
            "/seasons/{season_id}/costume-categories",
            routing::post(create_costume_category::<ProductionPorts>)
                .get(list_costume_categories::<ProductionPorts>),
        )
        .route(
            "/costume-categories/{id}",
            routing::patch(update_costume_category::<ProductionPorts>),
        )
        .route(
            "/costume-categories/{id}/archive",
            routing::post(archive_costume_category::<ProductionPorts>),
        )
        // --- Photo endpoints ---
        .route(
            "/pieces/{piece_id}/photos",
            // The limit is scoped to THIS MethodRouter on purpose. A
            // `Router::route_layer` here would wrap every route registered
            // above it — ~70 JSON endpoints including `apply_ai_import`,
            // `create_season` and `update_piece_notes` would have lost the
            // 2 MiB default and accepted 20 MiB bodies, silently widening the
            // request-size DoS surface for every one of them.
            //
            // Extractor limit aligned with the handler's `PHOTO_MAX_SIZE_MB`
            // check (see `photo_body_limit` above); the 2 MiB Axum default would
            // otherwise 413 every photo larger than that. The handler-side check
            // stays authoritative (it produces the RFC 9457 problem code).
            routing::post(upload_piece_photo::<ProductionPorts>)
                .layer(DefaultBodyLimit::max(photo_body_limit)),
        )
        .route(
            "/pieces/{piece_id}/photos/{photo_id}/bytes",
            routing::get(get_piece_photo_bytes::<ProductionPorts>),
        )
        .route(
            "/pieces/{piece_id}/photos/{photo_id}",
            routing::delete(delete_piece_photo::<ProductionPorts>),
        )
        // --- SceneShoot execution endpoints ---
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots",
            routing::post(plan_scene_shoot::<ProductionPorts>)
                .get(list_scene_shoots::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}",
            routing::patch(replan_scene_shoot::<ProductionPorts>)
                .get(get_scene_shoot::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/start",
            routing::post(start_scene_shoot::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/actual-order",
            routing::patch(set_actual_order::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/finish",
            routing::post(finish_scene_shoot::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/skip",
            routing::post(skip_scene_shoot::<ProductionPorts>),
        )
        // --- SceneShoot note endpoints ---
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes",
            routing::post(add_scene_shoot_note::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes/{note_id}",
            routing::put(update_scene_shoot_note::<ProductionPorts>)
                .delete(remove_scene_shoot_note::<ProductionPorts>),
        )
        // --- Continuity photo endpoints ---
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos",
            routing::post(link_continuity_photo::<ProductionPorts>)
                .get(list_continuity_photos::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos/{photo_id}",
            routing::delete(unlink_continuity_photo::<ProductionPorts>),
        )
        // --- ShootingDay lifecycle endpoints ---
        .route(
            "/shooting-days/{id}/wrap",
            routing::post(wrap_shooting_day::<ProductionPorts>),
        )
        // --- Report endpoints ---
        // Aggregated Soll-Ist reports (issue #571): season- and episode-
        // scoped, JSON + PDF twins. Handler-internal AUTHZ-GATE; see design
        // D3 of the openspec change 571-aggregate-soll-ist-report.
        .route(
            "/seasons/{id}/report/soll-ist",
            routing::get(season_soll_ist_report::<ProductionPorts>),
        )
        .route(
            "/episodes/{id}/report/soll-ist",
            routing::get(episode_soll_ist_report::<ProductionPorts>),
        )
        .route(
            "/seasons/{id}/report/soll-ist.pdf",
            routing::get(season_soll_ist_report_pdf::<ProductionPorts>),
        )
        .route(
            "/episodes/{id}/report/soll-ist.pdf",
            routing::get(episode_soll_ist_report_pdf::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/report/dispo",
            routing::get(dispo_report::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/report/shoot-day",
            routing::get(shoot_day_report::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/report/soll-ist",
            routing::get(soll_ist_report::<ProductionPorts>),
        )

        // PDF report routes
        .route(
            "/shooting-days/{id}/report/dispo.pdf",
            routing::get(dispo_report_pdf::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/report/shoot-day.pdf",
            routing::get(shoot_day_report_pdf::<ProductionPorts>),
        )
        .route(
            "/shooting-days/{id}/report/planned-vs-actual.pdf",
            routing::get(planned_vs_actual_report_pdf::<ProductionPorts>),
        )
        // Manual "archive now" remediation (PieceDesigner + WardrobeSupervisor).
        .route(
            "/shooting-days/{id}/report/archive",
            routing::post(manual_archive_reports::<ProductionPorts>),
        )
}
