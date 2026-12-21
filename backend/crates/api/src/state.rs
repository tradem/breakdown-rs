// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! AppState – Composition-Root (manuelles DI)
//!
//! `AppState` is generic over a `Ports` implementation so that unit tests can
//! substitute hand-written fakes without spinning up Postgres or the event store.

// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: mimo-v2.5 (opencode-go)

use std::sync::Arc;

use crate::auth::authorization::MembershipAuthorizationPolicy;
use breakdown_core::ai::{
    AiConfigCommands, AiConfigRepository, AiDocumentSource, AiDocumentStore,
    AiImportMappingRepository, AiImportQueue, AiModelPricingRepository, AiPreviewStore,
    ProviderAccountProbe, ProviderHealth,
};
use breakdown_core::audit::AuditRepository;
use breakdown_core::block::{BlockCommands, BlockRepository};
use breakdown_core::character::{CharacterCommands, CharacterRepository};
use breakdown_core::outfit::{OutfitCommands, OutfitRepository};
use breakdown_core::piece::{PieceCommands, PieceRepository};

use breakdown_core::costume_category::{CostumeCategoryCommands, CostumeCategoryRepository};
use breakdown_core::episode::{EpisodeCommands, EpisodeRepository};
use breakdown_core::membership::policy::AuthorizationPolicy;
use breakdown_core::membership::{MembershipCommands, MembershipRepository};
use breakdown_core::ops::ProjectorHealthRepository as ProjectorHealthRepositoryPort;
use breakdown_core::photo::ports::{PhotoCommands, PhotoRepository, PhotoStorage};
use breakdown_core::reporting::{ReportArchivalQueue, ReportRenderer};
use breakdown_core::scene::{SceneCommands, SceneRepository};
use breakdown_core::scene_shoot::{
    SceneShootCommands, SceneShootReportRepository, SceneShootRepository,
};
use breakdown_core::season::{SeasonCommands, SeasonRepository};
use breakdown_core::settings::{CredentialVault, SettingsCommands, SettingsRepository};
use breakdown_core::shooting_day::{ShootingDayCommands, ShootingDayRepository};
use infra::ai::provider_health::PgProviderHealth;
use infra::ai::provider_probe::CachedAccountProbe;
use infra::ai::{PgAiImportMappingRepository, PgAiImportQueue, PgAiModelPricingRepository};
use infra::event_store::{
    AiConfigCommandsImpl, BlockCommandsImpl, CharacterCommandsImpl, CostumeCategoryCommandsImpl,
    EpisodeCommandsImpl, MembershipCommandsImpl, PhotoCommandsImpl, SceneCommandsImpl,
    SceneShootCommandsImpl, SeasonCommandsImpl, SettingsCommandsImpl, ShootingDayCommandsImpl,
    WardrobeCommandsImpl,
};
use infra::photo::repository::PhotoRepositoryImpl;
use infra::photo::storage::OpenDalPhotoStorage;
use infra::projectors::ProjectorHealthRepository as PgProjectorHealthRepository;
use infra::queries::{
    AiConfigRepositoryImpl, AuditRepositoryImpl, BlockRepositoryImpl, CharacterRepositoryImpl,
    CostumeCategoryRepositoryImpl, EpisodeRepositoryImpl, MembershipRepositoryImpl,
    OutfitRepositoryImpl, PieceRepositoryImpl, SceneRepositoryImpl, SceneShootReportRepositoryImpl,
    SceneShootRepositoryImpl, SeasonRepositoryImpl, SettingsRepositoryImpl,
    ShootingDayRepositoryImpl,
};
use infra::reporting::PgReportArchivalQueue;
use infra::vault::VaultClient;

/// The hexagonal seam surface used by API handlers. Production implements it
/// with the concrete PostgreSQL event-store write adapters and `sqlx` read adapters.
pub trait Ports: Clone + Send + Sync + 'static {
    // `+ Clone` on the write-side command ports: the AI apply handlers build
    // the infra apply workers (`ApplyWorker`, `ScheduleApplyWorker`), whose
    // fields are `Arc<C>` and therefore need *owned* adapters. A handler only
    // holds `&P::SceneCommands` (via the port accessor), so it must clone the
    // adapter to produce the owned value `Arc::new` requires.
    type SceneCommands: SceneCommands + Clone;
    type SceneRepo: SceneRepository;
    type ShootingDayCommands: ShootingDayCommands + Clone;
    type ShootingDayRepo: ShootingDayRepository;
    // `+ Clone` because the AI script-apply worker takes ownership of the port
    // behind an `Arc`, exactly like `SceneCommands`/`ShootingDayCommands`.
    type CharacterCommands: CharacterCommands + Clone;
    type CharacterRepo: CharacterRepository;
    type WardrobeCommands: PieceCommands + OutfitCommands + Clone;
    type PieceRepo: PieceRepository;
    type OutfitRepo: OutfitRepository;
    type CostumeCategoryCommands: CostumeCategoryCommands;
    type CostumeCategoryRepo: CostumeCategoryRepository;
    type SeasonCommands: SeasonCommands;
    // `+ Clone` because the AI script-apply worker owns the port behind an
    // `Arc` to refuse the outfit step of an archived season (CR-002/D2).
    type SeasonRepo: SeasonRepository + Clone;
    type BlockCommands: BlockCommands;
    type BlockRepo: BlockRepository;
    type EpisodeCommands: EpisodeCommands + Clone;
    type EpisodeRepo: EpisodeRepository;
    type MembershipCommands: MembershipCommands;
    type MembershipRepo: MembershipRepository;
    type SettingsCommands: SettingsCommands;
    type SettingsRepo: SettingsRepository;
    type CredentialVault: CredentialVault;
    type AuditRepo: AuditRepository;
    type PhotoStorage: PhotoStorage;
    type PhotoCommands: PhotoCommands;
    type PhotoRepo: PhotoRepository;
    type SceneShootCommands: SceneShootCommands + Clone;
    type SceneShootRepo: SceneShootRepository;
    type SceneShootReportRepo: SceneShootReportRepository;
    type ReportArchivalQueue: ReportArchivalQueue;
    type ReportRenderer: Send + Sync;
    // --- AI import seam -------------------------------------------------
    // The AI import dependencies are part of the same hexagonal seam as every
    // other port, so handlers stay generic over `P: Ports` and tests can
    // substitute fakes without a PostgreSQL-backed adapter (issue #176).
    type AiConfigCommands: AiConfigCommands;
    type AiConfigRepo: AiConfigRepository;
    type AiImportQueue: AiImportQueue + Clone;
    type AiImportMappingRepo: AiImportMappingRepository + Clone;
    /// Pricing read model behind the model-catalog enrichment and the
    /// completion cost snapshots (issue #675).
    type AiModelPricingRepo: AiModelPricingRepository;
    /// `?Sized` so production can keep its `Arc<dyn AiPreviewStore>` handle
    /// (chosen at boot between the durable S3 and the in-memory backend)
    /// while tests bind a concrete fake.
    type AiPreviewStore: AiPreviewStore + ?Sized;
    type AiDocumentStore: AiDocumentStore + ?Sized;
    type AiDocumentSource: AiDocumentSource + ?Sized;
    // --- Ops seam (issue #409) -------------------------------------------
    // The projector-health read adapter behind `GET /v1/ops/projector-health`.
    type ProjectorHealthRepo: ProjectorHealthRepositoryPort;
    /// The durable `(provider, model)` breaker verdict behind the provider-health
    /// read (issue #942 W4).
    ///
    /// Read-only on this path: the handler reports the breaker, it never
    /// transitions one — every transition belongs to the worker/probe path,
    /// where the compare-and-set carries the job identity the claim fence needs.
    type AiProviderHealth: ProviderHealth;
    /// The account-usability probe behind the same read (issue #942 W4), always
    /// with **the caller's own** credential — never a donor job's (that one is
    /// confined to the background probe, whose verdict is fleet-wide and
    /// user-invisible).
    type AiProviderAccountProbe: ProviderAccountProbe;

    fn scene_commands(&self) -> &Self::SceneCommands;
    fn scene_repo(&self) -> &Self::SceneRepo;
    fn shooting_day_commands(&self) -> &Self::ShootingDayCommands;
    fn shooting_day_repo(&self) -> &Self::ShootingDayRepo;
    fn scene_shoot_commands(&self) -> &Self::SceneShootCommands;
    fn scene_shoot_repo(&self) -> &Self::SceneShootRepo;
    fn scene_shoot_report_repo(&self) -> &Self::SceneShootReportRepo;
    fn character_commands(&self) -> &Self::CharacterCommands;
    fn character_repo(&self) -> &Self::CharacterRepo;
    fn wardrobe_commands(&self) -> &Self::WardrobeCommands;
    fn piece_repo(&self) -> &Self::PieceRepo;
    fn outfit_repo(&self) -> &Self::OutfitRepo;
    fn costume_category_commands(&self) -> &Self::CostumeCategoryCommands;
    fn costume_category_repo(&self) -> &Self::CostumeCategoryRepo;
    fn season_commands(&self) -> &Self::SeasonCommands;
    fn season_repo(&self) -> &Self::SeasonRepo;
    fn block_commands(&self) -> &Self::BlockCommands;
    fn block_repo(&self) -> &Self::BlockRepo;
    fn episode_commands(&self) -> &Self::EpisodeCommands;
    fn episode_repo(&self) -> &Self::EpisodeRepo;
    fn membership_commands(&self) -> &Self::MembershipCommands;
    fn membership_repo(&self) -> &Self::MembershipRepo;
    fn settings_commands(&self) -> &Self::SettingsCommands;
    fn settings_repo(&self) -> &Self::SettingsRepo;
    fn credential_vault(&self) -> &Self::CredentialVault;
    fn audit_repo(&self) -> &Self::AuditRepo;
    fn photo_storage(&self) -> &Self::PhotoStorage;
    fn photo_commands(&self) -> &Self::PhotoCommands;
    fn photo_repo(&self) -> &Self::PhotoRepo;
    fn report_archival_queue(&self) -> &Self::ReportArchivalQueue;
    fn report_renderer(&self) -> &Self::ReportRenderer;
    fn report_renderer_ref(&self) -> &dyn ReportRenderer;
    fn ai_config_commands(&self) -> &Self::AiConfigCommands;
    fn ai_config_repo(&self) -> &Self::AiConfigRepo;
    fn ai_import_queue(&self) -> &Self::AiImportQueue;
    fn ai_import_mapping(&self) -> &Self::AiImportMappingRepo;
    fn ai_model_pricing_repo(&self) -> &Self::AiModelPricingRepo;
    fn ai_preview_store(&self) -> &Self::AiPreviewStore;
    fn ai_document_store(&self) -> &Self::AiDocumentStore;
    fn ai_document_source(&self) -> &Self::AiDocumentSource;
    fn projector_health_repo(&self) -> &Self::ProjectorHealthRepo;
    fn ai_provider_health(&self) -> &Self::AiProviderHealth;
    fn ai_provider_account_probe(&self) -> &Self::AiProviderAccountProbe;
}

/// Shared state handed to every Axum handler.
#[derive(Clone)]
pub struct AppState<P: Ports> {
    pub ports: P,
    /// The membership-backed [`AuthorizationPolicy`] used by handlers on
    /// `Authenticated`-only privileged routes (AI import gates). Constructed
    /// once at state-build time from the same read model the middleware
    /// policy consults, so handler-internal gates never diverge from the
    /// composition root. `main.rs` shares this `Arc` with the middleware
    /// [`AuthorizationState`] instead of rebuilding a second policy.
    pub authorization_policy: Arc<dyn AuthorizationPolicy>,
    /// Rollout switch for AI import routes/workers. It is explicitly enabled
    /// by `AI_IMPORT_ENABLED`; the default is safe/off.
    pub ai_import_enabled: bool,
    /// AI document size bound, resolved once from `AiImportFeature` at state
    /// construction so the handler and the extractor share one value.
    pub ai_import_max_document_bytes: u64,
    /// Dependency health checks rendered by the public `GET /v1/health` route
    /// (issue #637). Empty by default so unit tests need no infrastructure;
    /// the composition root fills it with the real checks.
    pub health: Arc<crate::health::HealthRegistry>,
}

impl<P: Ports> std::fmt::Debug for AppState<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("ai_import_enabled", &self.ai_import_enabled)
            .field(
                "ai_import_max_document_bytes",
                &self.ai_import_max_document_bytes,
            )
            .finish_non_exhaustive()
    }
}

impl<P: Ports> AppState<P>
where
    P::MembershipRepo: Clone,
{
    /// Environment-driven production entry point: reads `AI_IMPORT_ENABLED`,
    /// the document bound and the `OPS_ADMIN_SUBS` bootstrap allowlist once
    /// at construction.
    pub fn new(ports: P) -> Self {
        let feature = infra::ai::AiImportFeature::from_env();
        // Deployment-scoped ops bootstrap allowlist (issue #409): a
        // comma-separated list of trusted OIDC subs. Empty by default —
        // operators set it once to delegate the first `ops_admin` and then
        // remove it. Parsing never fails: empty items are filtered out.
        let ops_admins: Vec<String> = std::env::var("OPS_ADMIN_SUBS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        Self::with_ai_import(
            ports,
            feature.enabled,
            feature.bounds.max_document_bytes,
            ops_admins,
        )
    }

    /// Builds state with explicit rollout values, bypassing the process
    /// environment — lets tests exercise both `ai_import_enabled` branches
    /// deterministically (process env is global and `set_var` is unsafe in
    /// Rust 2024). `ops_admins` is the `OPS_ADMIN_SUBS` bootstrap allowlist
    /// consumed by the policy's ops gate (issue #409).
    pub fn with_ai_import(
        ports: P,
        ai_import_enabled: bool,
        ai_import_max_document_bytes: u64,
        ops_admins: Vec<String>,
    ) -> Self {
        let authorization_policy: Arc<dyn AuthorizationPolicy> = Arc::new(
            MembershipAuthorizationPolicy::new(Arc::new(ports.membership_repo().clone()))
                .with_ops_admins(ops_admins),
        );
        Self {
            ports,
            authorization_policy,
            ai_import_enabled,
            ai_import_max_document_bytes,
            health: Arc::new(crate::health::HealthRegistry::default()),
        }
    }

    /// Install the composition root's dependency health checks (issue #637).
    #[must_use]
    pub fn with_health(mut self, health: Arc<crate::health::HealthRegistry>) -> Self {
        self.health = health;
        self
    }
}

/// The AI import dependency group handed to [`ProductionPorts::new`].
///
/// Grouping the seven AI adapters into one value keeps the composition-root
/// constructor readable (issue #176). It is a pure parameter bundle: no
/// behavior, no defaults, and the fields are moved straight into
/// [`ProductionPorts`].
#[derive(Clone)]
pub struct AiPorts {
    pub config_commands: AiConfigCommandsImpl,
    pub config_repo: AiConfigRepositoryImpl,
    pub import_queue: PgAiImportQueue,
    pub import_mapping: PgAiImportMappingRepository,
    pub model_pricing: PgAiModelPricingRepository,
    pub preview_store: Arc<dyn AiPreviewStore + Send + Sync>,
    pub document_store: Arc<dyn AiDocumentStore + Send + Sync>,
    pub document_source: Arc<dyn AiDocumentSource + Send + Sync>,
    /// The breaker read model behind `GET /v1/ai-import/providers/{provider}/health`
    /// (issue #942 W4). A cheap `PgPool` handle, deliberately not wrapped in an
    /// `Arc` — the adapter is already an internal-`Arc` clone.
    pub provider_health: PgProviderHealth,
    /// The account probe behind the same route: the shared `/key` read plus the
    /// `(user, provider, vault_key_id)`-keyed TTL cache. Cheap to clone, so the
    /// composition root and the tests both hold it by value.
    pub provider_account_probe: CachedAccountProbe,
}

/// Production port bundle assembled in `main.rs`.
#[derive(Clone)]
pub struct ProductionPorts {
    scene_commands: SceneCommandsImpl,
    scene_repo: SceneRepositoryImpl,
    shooting_day_commands: ShootingDayCommandsImpl,
    shooting_day_repo: ShootingDayRepositoryImpl,
    character_commands: CharacterCommandsImpl,
    character_repo: CharacterRepositoryImpl,
    wardrobe_commands: WardrobeCommandsImpl,
    piece_repo: PieceRepositoryImpl,
    outfit_repo: OutfitRepositoryImpl,
    costume_category_commands: CostumeCategoryCommandsImpl,
    costume_category_repo: CostumeCategoryRepositoryImpl,
    season_commands: SeasonCommandsImpl,
    season_repo: SeasonRepositoryImpl,
    block_commands: BlockCommandsImpl,
    block_repo: BlockRepositoryImpl,
    episode_commands: EpisodeCommandsImpl,
    episode_repo: EpisodeRepositoryImpl,
    membership_commands: MembershipCommandsImpl,
    membership_repo: MembershipRepositoryImpl,
    settings_commands: SettingsCommandsImpl,
    settings_repo: SettingsRepositoryImpl,
    credential_vault: VaultClient,
    audit_repo: AuditRepositoryImpl,
    photo_storage: OpenDalPhotoStorage,
    photo_commands: PhotoCommandsImpl,
    photo_repo: PhotoRepositoryImpl,
    scene_shoot_commands: SceneShootCommandsImpl,
    scene_shoot_repo: SceneShootRepositoryImpl,
    scene_shoot_report_repo: SceneShootReportRepositoryImpl,
    report_archival_queue: PgReportArchivalQueue,
    report_renderer: Arc<dyn ReportRenderer>,
    ai_config_commands: AiConfigCommandsImpl,
    ai_config_repo: AiConfigRepositoryImpl,
    ai_import_queue: PgAiImportQueue,
    ai_import_mapping: PgAiImportMappingRepository,
    ai_model_pricing: PgAiModelPricingRepository,
    projector_health_repo: PgProjectorHealthRepository,
    ai_preview_store: Arc<dyn AiPreviewStore + Send + Sync>,
    ai_document_store: Arc<dyn AiDocumentStore + Send + Sync>,
    ai_document_source: Arc<dyn AiDocumentSource + Send + Sync>,
    ai_provider_health: PgProviderHealth,
    ai_provider_account_probe: CachedAccountProbe,
}

impl ProductionPorts {
    // The composition root wires every adapter explicitly (poor man's DI); the
    // parameter count is the honest shape of that wiring. The AI group is
    // already bundled into `AiPorts` (issue #176).
    #[expect(
        clippy::too_many_arguments,
        reason = "composition-root wiring constructor takes every port explicitly (Poor Man's DI, AGENTS.md §1); a params struct would only rename the arity"
    )]
    pub fn new(
        scene_commands: SceneCommandsImpl,
        scene_repo: SceneRepositoryImpl,
        shooting_day_commands: ShootingDayCommandsImpl,
        shooting_day_repo: ShootingDayRepositoryImpl,
        character_commands: CharacterCommandsImpl,
        character_repo: CharacterRepositoryImpl,
        wardrobe_commands: WardrobeCommandsImpl,
        piece_repo: PieceRepositoryImpl,
        outfit_repo: OutfitRepositoryImpl,
        costume_category_commands: CostumeCategoryCommandsImpl,
        costume_category_repo: CostumeCategoryRepositoryImpl,
        season_commands: SeasonCommandsImpl,
        season_repo: SeasonRepositoryImpl,
        block_commands: BlockCommandsImpl,
        block_repo: BlockRepositoryImpl,
        episode_commands: EpisodeCommandsImpl,
        episode_repo: EpisodeRepositoryImpl,
        membership_commands: MembershipCommandsImpl,
        membership_repo: MembershipRepositoryImpl,
        settings_commands: SettingsCommandsImpl,
        settings_repo: SettingsRepositoryImpl,
        credential_vault: VaultClient,
        audit_repo: AuditRepositoryImpl,
        photo_storage: OpenDalPhotoStorage,
        photo_commands: PhotoCommandsImpl,
        photo_repo: PhotoRepositoryImpl,
        scene_shoot_commands: SceneShootCommandsImpl,
        scene_shoot_repo: SceneShootRepositoryImpl,
        scene_shoot_report_repo: SceneShootReportRepositoryImpl,
        report_archival_queue: PgReportArchivalQueue,
        report_renderer: Arc<dyn ReportRenderer>,
        ai: AiPorts,
        projector_health_repo: PgProjectorHealthRepository,
    ) -> Self {
        let AiPorts {
            config_commands: ai_config_commands,
            config_repo: ai_config_repo,
            import_queue: ai_import_queue,
            import_mapping: ai_import_mapping,
            model_pricing: ai_model_pricing,
            preview_store: ai_preview_store,
            document_store: ai_document_store,
            document_source: ai_document_source,
            provider_health: ai_provider_health,
            provider_account_probe: ai_provider_account_probe,
        } = ai;
        Self {
            scene_commands,
            scene_repo,
            shooting_day_commands,
            shooting_day_repo,
            character_commands,
            character_repo,
            wardrobe_commands,
            piece_repo,
            outfit_repo,
            costume_category_commands,
            costume_category_repo,
            season_commands,
            season_repo,
            block_commands,
            block_repo,
            episode_commands,
            episode_repo,
            membership_commands,
            membership_repo,
            settings_commands,
            settings_repo,
            credential_vault,
            audit_repo,
            photo_storage,
            photo_commands,
            photo_repo,
            scene_shoot_commands,
            scene_shoot_repo,
            scene_shoot_report_repo,
            report_archival_queue,
            report_renderer,
            ai_config_commands,
            ai_config_repo,
            ai_import_queue,
            ai_import_mapping,
            ai_model_pricing,
            projector_health_repo,
            ai_preview_store,
            ai_document_store,
            ai_document_source,
            ai_provider_health,
            ai_provider_account_probe,
        }
    }
}

impl Ports for ProductionPorts {
    type SceneCommands = SceneCommandsImpl;
    type SceneRepo = SceneRepositoryImpl;
    type ShootingDayCommands = ShootingDayCommandsImpl;
    type ShootingDayRepo = ShootingDayRepositoryImpl;
    type CharacterCommands = CharacterCommandsImpl;
    type CharacterRepo = CharacterRepositoryImpl;
    type WardrobeCommands = WardrobeCommandsImpl;
    type PieceRepo = PieceRepositoryImpl;
    type OutfitRepo = OutfitRepositoryImpl;
    type CostumeCategoryCommands = CostumeCategoryCommandsImpl;
    type CostumeCategoryRepo = CostumeCategoryRepositoryImpl;
    type SeasonCommands = SeasonCommandsImpl;
    type SeasonRepo = SeasonRepositoryImpl;
    type BlockCommands = BlockCommandsImpl;
    type BlockRepo = BlockRepositoryImpl;
    type EpisodeCommands = EpisodeCommandsImpl;
    type EpisodeRepo = EpisodeRepositoryImpl;
    type MembershipCommands = MembershipCommandsImpl;
    type MembershipRepo = MembershipRepositoryImpl;
    type SettingsCommands = SettingsCommandsImpl;
    type SettingsRepo = SettingsRepositoryImpl;
    type CredentialVault = VaultClient;
    type AuditRepo = AuditRepositoryImpl;
    type PhotoStorage = OpenDalPhotoStorage;
    type PhotoCommands = PhotoCommandsImpl;
    type PhotoRepo = PhotoRepositoryImpl;
    type SceneShootCommands = SceneShootCommandsImpl;
    type SceneShootRepo = SceneShootRepositoryImpl;
    type SceneShootReportRepo = SceneShootReportRepositoryImpl;
    type ReportArchivalQueue = PgReportArchivalQueue;
    type ReportRenderer = Arc<dyn ReportRenderer>;
    type AiConfigCommands = AiConfigCommandsImpl;
    type AiConfigRepo = AiConfigRepositoryImpl;
    type AiImportQueue = PgAiImportQueue;
    type AiImportMappingRepo = PgAiImportMappingRepository;
    type AiModelPricingRepo = PgAiModelPricingRepository;
    // The unsized `dyn` projections keep the boot-time choice between the
    // durable S3 backend and the in-memory dev store behind one port type.
    type AiPreviewStore = dyn AiPreviewStore + Send + Sync;
    type AiDocumentStore = dyn AiDocumentStore + Send + Sync;
    type AiDocumentSource = dyn AiDocumentSource + Send + Sync;
    type ProjectorHealthRepo = PgProjectorHealthRepository;
    type AiProviderHealth = PgProviderHealth;
    type AiProviderAccountProbe = CachedAccountProbe;

    fn scene_commands(&self) -> &Self::SceneCommands {
        &self.scene_commands
    }
    fn scene_repo(&self) -> &Self::SceneRepo {
        &self.scene_repo
    }
    fn shooting_day_commands(&self) -> &Self::ShootingDayCommands {
        &self.shooting_day_commands
    }
    fn shooting_day_repo(&self) -> &Self::ShootingDayRepo {
        &self.shooting_day_repo
    }
    fn character_commands(&self) -> &Self::CharacterCommands {
        &self.character_commands
    }
    fn character_repo(&self) -> &Self::CharacterRepo {
        &self.character_repo
    }
    fn wardrobe_commands(&self) -> &Self::WardrobeCommands {
        &self.wardrobe_commands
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
    fn report_renderer_ref(&self) -> &dyn ReportRenderer {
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
        self.ai_preview_store.as_ref()
    }
    fn ai_document_store(&self) -> &Self::AiDocumentStore {
        self.ai_document_store.as_ref()
    }
    fn ai_document_source(&self) -> &Self::AiDocumentSource {
        self.ai_document_source.as_ref()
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
