// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Projection actors – one `PostgresProcessor` per aggregate.
//!
//! Each projector has its own checkpoint row set inside `sierradb_event_checkpoints`
//! and can fail/catch-up independently (ADR-015).

mod ai_config;
mod audit;
mod block;
mod character;
mod costume_category;
mod episode;
mod handle;
pub mod health;
pub(crate) mod invariant_skip;
mod membership;
mod outfit;
mod piece;
mod project_membership;
mod reservation;
mod scene;
mod scene_shoot;
mod season;
mod settings;
mod shooting_day;
pub mod supervisor;

pub use crate::photo::projector::PhotoProjector;
pub use ai_config::AiConfigProjector;
pub use audit::{
    AuditCategory, AuditProjector, BlockAuditProjector, CharacterAuditProjector,
    CostumeCategoryAuditProjector, EpisodeAuditProjector, MembershipAuditProjector,
    OutfitAuditProjector, PhotoAuditProjector, PieceAuditProjector, SceneAuditProjector,
    SceneShootAuditProjector, SeasonAuditProjector, SettingsAuditProjector,
    ShootingDayAuditProjector,
};
pub use block::BlockProjector;
pub use character::CharacterProjector;
// issue #409: the DTOs moved to `core::ops` (the port owner); re-exported for
// #37 API compatibility. `ProjectorHealthRepository` is the concrete sqlx
// adapter, distinct from the core port trait of the same name.
pub use breakdown_core::ops::{CheckpointProgress, DeadLetterEntry};
pub use costume_category::CostumeCategoryProjector;
pub use episode::EpisodeProjector;
pub use handle::ProjectorHandle;
pub use health::ProjectorHealthRepository;
pub use membership::MembershipProjector;
pub use outfit::OutfitProjector;
pub use piece::PieceProjector;
pub use project_membership::ProjectMembershipProjector;
pub use reservation::ReservationProjector;
pub use scene::SceneProjector;
pub use scene_shoot::SceneShootProjector;
pub use season::SeasonProjector;
pub use settings::SettingsProjector;
pub use shooting_day::ShootingDayProjector;

use std::sync::Arc;

use anyhow::{self, Result};
use breakdown_core::ai::aggregate::AiConfig;
use breakdown_core::block::aggregate::BlockAggregate;
use breakdown_core::character::aggregate::CharacterAggregate;
use breakdown_core::costume_category::aggregate::CostumeCategoryAggregate;
use breakdown_core::episode::aggregate::EpisodeAggregate;
use breakdown_core::membership::aggregate::BlockMembership;
use breakdown_core::outfit::aggregate::OutfitAggregate;
use breakdown_core::photo::aggregate::PhotoAggregate;
use breakdown_core::piece::aggregate::PieceAggregate;
use breakdown_core::project_membership::ProjectMembership;
use breakdown_core::scene::aggregate::SceneAggregate;
use breakdown_core::scene_shoot::aggregate::SceneShootAggregate;
use breakdown_core::season::aggregate::SeasonAggregate;
use breakdown_core::settings::aggregate::SettingsAggregate;
use breakdown_core::shooting_day::aggregate::ShootingDayAggregate;
use kameo::actor::Spawn;
use kameo_es::event_handler::postgres::PostgresProcessor;
use kameo_es::event_handler::{EventErrorClassify, EventHandlerStreamBuilder};

use crate::event_store::kameo_bridge::KameoEntityBridge;
use redis::Client as RedisClient;
use sierradb_client::SierraAsyncClientExt;
use sqlx::PgPool;

const CHECKPOINTS_TABLE: &str = "sierradb_event_checkpoints";

/// Read-model contract version (ADR-020 D4).
///
/// Every projector stamps the `projector_version` column of the rows it
/// writes with this constant. Bump it only when the projectors' event-
/// consumption contract changes (a new required event field, a retyped
/// variant, a projector that no longer recognises a historical event): the
/// event-schema fixture-replay contract tests in `crates/integration-tests`
/// then fail until the bump is coordinated with a projector redeploy
/// (deploy-order rule, ADR-020 D4 / release-runbook §5).
pub const PROJECTOR_VERSION: i64 = 1;

/// Tunable projector flush / worker configuration.
///
/// `Default` is **production**: no overrides, preserving the upstream
/// `kameo_es::PostgresProcessor` defaults (workers = 16, live 2 s / 10
/// events, replay 10 s / 10 000 events). `fn test_profile` tightens these
/// for fast CI feedback and to avoid pool starvation in sequential test
/// runs (ADR-016) — it must never be used in production boot.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectorFlushConfig {
    workers: Option<u16>,
    flush_live_interval_time: Option<Duration>,
    flush_live_interval_events: Option<u64>,
    flush_replay_interval_time: Option<Duration>,
    flush_replay_interval_events: Option<u64>,
}

impl ProjectorFlushConfig {
    /// Aggressive flush for tests: commit within 500 ms / 5 events and limit
    /// parallelism to 2 workers. Reduces wall-clock and pool pressure under
    /// sequential testcontainers runs.
    #[doc(hidden)]
    pub fn test_profile() -> Self {
        Self {
            workers: Some(2),
            flush_live_interval_time: Some(Duration::from_millis(500)),
            flush_live_interval_events: Some(5),
            flush_replay_interval_time: Some(Duration::from_secs(2)),
            flush_replay_interval_events: Some(50),
        }
    }

    /// Apply the overrides to a processor. `Default` leaves it untouched
    /// (production defaults stay intact); `test_profile` tightens flush/parallelism.
    pub fn apply<E, H>(self, processor: PostgresProcessor<E, H>) -> PostgresProcessor<E, H>
    where
        E: 'static,
        H: EventHandler<sqlx::Transaction<'static, Postgres>>
            + CompositeEventHandler<
                E,
                sqlx::Transaction<'static, Postgres>,
                PostgresEventProcessorError,
            > + Send
            + 'static,
        <H as EventHandler<sqlx::Transaction<'static, Postgres>>>::Error:
            fmt::Debug + Sync + EventErrorClassify,
    {
        let mut p = processor;
        if let Some(w) = self.workers {
            p = p.workers(w);
        }
        if let Some(d) = self.flush_live_interval_time {
            p = p.flush_live_interval_time(d);
        }
        if let Some(n) = self.flush_live_interval_events {
            p = p.flush_live_interval_events(n);
        }
        if let Some(d) = self.flush_replay_interval_time {
            p = p.flush_replay_interval_time(d);
        }
        if let Some(n) = self.flush_replay_interval_events {
            p = p.flush_replay_interval_events(n);
        }
        p
    }
}

use kameo_es::event_handler::postgres::PostgresEventProcessorError;
use kameo_es::event_handler::{CompositeEventHandler, EventHandler};
use sqlx::Postgres;
use std::fmt;
use std::time::Duration;

type SceneProcessor = PostgresProcessor<(KameoEntityBridge<SceneAggregate>,), SceneProjector>;
type SceneShootProcessor =
    PostgresProcessor<(KameoEntityBridge<SceneShootAggregate>,), SceneShootProjector>;
type CharacterProcessor =
    PostgresProcessor<(KameoEntityBridge<CharacterAggregate>,), CharacterProjector>;
type PieceProcessor = PostgresProcessor<(KameoEntityBridge<PieceAggregate>,), PieceProjector>;
type OutfitProcessor = PostgresProcessor<(KameoEntityBridge<OutfitAggregate>,), OutfitProjector>;
type CostumeCategoryProcessor =
    PostgresProcessor<(KameoEntityBridge<CostumeCategoryAggregate>,), CostumeCategoryProjector>;
type SeasonProcessor = PostgresProcessor<(KameoEntityBridge<SeasonAggregate>,), SeasonProjector>;
type BlockProcessor = PostgresProcessor<(KameoEntityBridge<BlockAggregate>,), BlockProjector>;
type EpisodeProcessor = PostgresProcessor<(KameoEntityBridge<EpisodeAggregate>,), EpisodeProjector>;
type MembershipProcessor =
    PostgresProcessor<(KameoEntityBridge<BlockMembership>,), MembershipProjector>;
// Project-scoped costume membership: one stream per PROJECT (`project_membership`
// category, stream id = project id) — the additive second scope that a
// block-less season can be authorized against.
type ProjectMembershipProcessor =
    PostgresProcessor<(KameoEntityBridge<ProjectMembership>,), ProjectMembershipProjector>;
type SettingsProcessor =
    PostgresProcessor<(KameoEntityBridge<SettingsAggregate>,), SettingsProjector>;
type AiConfigProcessor = PostgresProcessor<(KameoEntityBridge<AiConfig>,), AiConfigProjector>;
// Category-specific audit processors (one per aggregate).
// These subscribe to SierraDB streams per-aggregate so the
// generalized auditor covers all 11 entity categories.
type SeasonAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<SeasonAggregate>,), SeasonAuditProjector>;
type BlockAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<BlockAggregate>,), BlockAuditProjector>;
type EpisodeAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<EpisodeAggregate>,), EpisodeAuditProjector>;
type SceneAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<SceneAggregate>,), SceneAuditProjector>;
type SceneShootAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<SceneShootAggregate>,), SceneShootAuditProjector>;
type ShootingDayAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<ShootingDayAggregate>,), ShootingDayAuditProjector>;
type CharacterAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<CharacterAggregate>,), CharacterAuditProjector>;
type PieceAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<PieceAggregate>,), PieceAuditProjector>;
type OutfitAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<OutfitAggregate>,), OutfitAuditProjector>;
type CostumeCategoryAuditProcessor = PostgresProcessor<
    (KameoEntityBridge<CostumeCategoryAggregate>,),
    CostumeCategoryAuditProjector,
>;
type PhotoAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<PhotoAggregate>,), PhotoAuditProjector>;
type MembershipAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<BlockMembership>,), MembershipAuditProjector>;
type SettingsAuditProcessor =
    PostgresProcessor<(KameoEntityBridge<SettingsAggregate>,), SettingsAuditProjector>;

// Backward-compat alias — the original v1 used a single `BlockMembership` stream.
// (Already re-exported via the block above; left here for clarity.)
type ShootingDayProcessor =
    PostgresProcessor<(KameoEntityBridge<ShootingDayAggregate>,), ShootingDayProjector>;
type PhotoProcessor = PostgresProcessor<(KameoEntityBridge<PhotoAggregate>,), PhotoProjector>;

/// ADR-036: claim-lifecycle projector for the synthetic `reservation`
/// category (observability + reaper candidate selection). The aggregate
/// pseudo-entity lives in `crate::reservations::event::ReservationEntity`.
type ReservationProcessor =
    PostgresProcessor<(crate::reservations::event::ReservationEntity,), ReservationProjector>;

/// Spawn a supervised projector subscription loop.
///
/// `category` is a human-readable name used in tracing. The supervisor wraps
/// the SierraDB subscription + `stream.run()` in a restart loop with
/// exponential backoff and a bounded retry budget.
///
/// The macro **returns** the [`supervisor::Supervisor`] that owns the loop. It
/// used to push it into a process-global registry instead, which made
/// registration something the *process* did rather than something the caller
/// did — a boot could take, or its error path could abort, a supervisor another
/// caller had started (issue #1066, follow-up 4). Returning the value makes
/// ownership local: every `spawn_*_projector` pairs it with its `ActorRef` in a
/// [`ProjectorHandle`] and hands both back to its caller.
macro_rules! run_projection_stream {
    ($entity:ty, $category:expr, $redis_client:expr, $actor_ref:expr) => {{
        let actor_ref_inner = $actor_ref.clone();
        let redis_client_inner = $redis_client.clone();
        let category = $category;

        supervisor::run_with_restart(category, move || {
            let mut ar = actor_ref_inner.clone();
            let client = redis_client_inner.clone();
            async move {
                let mut manager = client.subscription_manager().await?;
                let mut stream = <($entity,)>::event_handler_stream(&mut manager, &mut ar).await?;
                stream
                    .run(&mut ar)
                    .await
                    .map_err(|e| anyhow::Error::from(e))
            }
        })
    }};
}

/// Number of audited aggregate categories (`AuditCategory` variants). Adding a
/// category grows the handle array — the compile-time guard below fails first.
pub const AUDIT_CATEGORY_COUNT: usize = 13;

/// Holds the [`supervisor::Supervisor`] of every audit projector.
/// Dropping the struct aborts them; holding it keeps them alive.
#[must_use = "Projector handles must be kept alive to prevent suppression"]
pub struct AuditProjectorHandles {
    pub handles: [Option<supervisor::Supervisor>; AUDIT_CATEGORY_COUNT],
}

impl Default for AuditProjectorHandles {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditProjectorHandles {
    pub fn new() -> Self {
        Self {
            handles: [const { None }; AUDIT_CATEGORY_COUNT],
        }
    }

    /// Put a spawned supervisor in its category slot.
    ///
    /// **A slot is written once.** Re-storing would drop the supervisor already
    /// there, and a dropped supervisor *aborts* its loop instead of stopping and
    /// joining it — so the replaced loop would keep running while the caller
    /// lost the only handle that could stop it (CodeRabbit, PR #1070). Every
    /// spawner therefore refuses an occupied slot up front
    /// ([`spawn_single_audit_projector`]); this assignment is the second, silent
    /// half of that rule and is only reachable through it.
    pub fn store(&mut self, idx: usize, handle: supervisor::Supervisor) {
        debug_assert!(idx < AUDIT_CATEGORY_COUNT);
        debug_assert!(
            self.handles[idx].is_none(),
            "audit category {idx} already holds a supervisor; a slot is written once"
        );
        self.handles[idx] = Some(handle);
    }

    /// Whether `category` has already been spawned into this collection.
    #[must_use]
    pub fn is_occupied(&self, category: AuditCategory) -> bool {
        self.handles[category as usize].is_some()
    }
}

impl AuditProjectorHandles {
    /// Stop every audit projector and wait for each loop to end.
    pub async fn stop_and_join(self) {
        for supervisor in self.into_supervisors() {
            supervisor.stop_and_join().await;
        }
    }

    /// Release the supervisors so the caller can hand them to a common
    /// teardown path instead of keeping a second, parallel list.
    pub fn into_supervisors(mut self) -> Vec<supervisor::Supervisor> {
        self.handles.iter_mut().filter_map(Option::take).collect()
    }
}

// No `Drop`: each `Supervisor`'s own `Drop` is the safety net (abort), so a
// dropped `AuditProjectorHandles` aborts rather than detaches — the old
// `handle.abort()` in a manual `Drop` was the same thing spelled out.

/// Spawn the scene projector actor and start its SierraDB subscription loop in the background.
pub async fn spawn_scene_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SceneProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SceneProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "scene",
            SceneProjector,
        )
        .await?,
    );
    let actor_ref = SceneProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SceneAggregate>,
        "scene",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the character projector actor and start its subscription loop.
pub async fn spawn_character_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<CharacterProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        CharacterProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "character",
            CharacterProjector,
        )
        .await?,
    );
    let actor_ref = CharacterProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<CharacterAggregate>,
        "character",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the piece (wardrobe fundus) projector actor and start its
/// subscription loop.
pub async fn spawn_piece_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<PieceProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        PieceProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "piece",
            PieceProjector,
        )
        .await?,
    );
    let actor_ref = PieceProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<PieceAggregate>,
        "piece",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the outfit (character look) projector actor and start its subscription
/// loop.
pub async fn spawn_outfit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<OutfitProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        OutfitProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "outfit",
            OutfitProjector,
        )
        .await?,
    );
    let actor_ref = OutfitProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<OutfitAggregate>,
        "outfit",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the costume-category projector actor and start its SierraDB subscription loop.
pub async fn spawn_costume_category_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<CostumeCategoryProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        CostumeCategoryProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "costume_category",
            CostumeCategoryProjector,
        )
        .await?,
    );
    let actor_ref = CostumeCategoryProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<CostumeCategoryAggregate>,
        "costume_category",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the season projector actor and start its SierraDB subscription loop.
pub async fn spawn_season_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SeasonProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SeasonProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "season",
            SeasonProjector,
        )
        .await?,
    );
    let actor_ref = SeasonProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SeasonAggregate>,
        "season",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the block projector actor and start its SierraDB subscription loop.
pub async fn spawn_block_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<BlockProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        BlockProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "block",
            BlockProjector,
        )
        .await?,
    );
    let actor_ref = BlockProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<BlockAggregate>,
        "block",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the episode projector actor and start its SierraDB subscription loop.
pub async fn spawn_episode_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<EpisodeProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        EpisodeProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "episode",
            EpisodeProjector,
        )
        .await?,
    );
    let actor_ref = EpisodeProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<EpisodeAggregate>,
        "episode",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the project-membership projector actor and start its SierraDB
/// subscription loop.
///
/// Separate from [`spawn_membership_projector`] on purpose: the block-scoped
/// and project-scoped memberships are two aggregates with their own streams,
/// checkpoints and lifecycles (design D1).
pub async fn spawn_project_membership_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<ProjectMembershipProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        ProjectMembershipProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "project_membership",
            ProjectMembershipProjector,
        )
        .await?,
    );
    let actor_ref = ProjectMembershipProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<ProjectMembership>,
        "project_membership",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the membership projector actor and start its SierraDB subscription loop.
/// Spawn the reservation-claim projector actor (ADR-036): mirrors the claim
/// lifecycle of the `reservation` category streams into
/// `projection_number_reservation` (observability + reaper candidate
/// selection only; the event store holds the authoritative claim state).
pub async fn spawn_reservation_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<ReservationProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        ReservationProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            crate::reservations::event::RESERVATION_CATEGORY,
            ReservationProjector,
        )
        .await?,
    );
    let actor_ref = ReservationProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        crate::reservations::event::ReservationEntity,
        crate::reservations::event::RESERVATION_CATEGORY,
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

pub async fn spawn_membership_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<MembershipProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        MembershipProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "membership",
            MembershipProjector,
        )
        .await?,
    );
    let actor_ref = MembershipProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<BlockMembership>,
        "membership",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

// ── Generalized audit projector spawns (1 per category) ──────────────

/// Spawn the season audit projector.
pub async fn spawn_season_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SeasonAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SeasonAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:season",
            SeasonAuditProjector,
        )
        .await?,
    );
    let actor_ref = SeasonAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SeasonAggregate>,
        "audit:season",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the block audit projector.
pub async fn spawn_block_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<BlockAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        BlockAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:block",
            BlockAuditProjector,
        )
        .await?,
    );
    let actor_ref = BlockAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<BlockAggregate>,
        "audit:block",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the episode audit projector.
pub async fn spawn_episode_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<EpisodeAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        EpisodeAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:episode",
            EpisodeAuditProjector,
        )
        .await?,
    );
    let actor_ref = EpisodeAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<EpisodeAggregate>,
        "audit:episode",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the scene audit projector.
pub async fn spawn_scene_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SceneAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SceneAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:scene",
            SceneAuditProjector,
        )
        .await?,
    );
    let actor_ref = SceneAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SceneAggregate>,
        "audit:scene",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the scene-shoot audit projector.
pub async fn spawn_scene_shoot_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SceneShootAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SceneShootAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:scene_shoot",
            SceneShootAuditProjector,
        )
        .await?,
    );
    let actor_ref = SceneShootAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SceneShootAggregate>,
        "audit:scene_shoot",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the shooting-day audit projector.
pub async fn spawn_shooting_day_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<ShootingDayAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        ShootingDayAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:shooting_day",
            ShootingDayAuditProjector,
        )
        .await?,
    );
    let actor_ref = ShootingDayAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<ShootingDayAggregate>,
        "audit:shooting_day",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the character audit projector.
pub async fn spawn_character_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<CharacterAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        CharacterAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:character",
            CharacterAuditProjector,
        )
        .await?,
    );
    let actor_ref = CharacterAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<CharacterAggregate>,
        "audit:character",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the piece audit projector.
pub async fn spawn_piece_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<PieceAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        PieceAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:piece",
            PieceAuditProjector,
        )
        .await?,
    );
    let actor_ref = PieceAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<PieceAggregate>,
        "audit:piece",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the outfit audit projector.
pub async fn spawn_outfit_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<OutfitAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        OutfitAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:outfit",
            OutfitAuditProjector,
        )
        .await?,
    );
    let actor_ref = OutfitAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<OutfitAggregate>,
        "audit:outfit",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the costume-category audit projector.
pub async fn spawn_costume_category_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<CostumeCategoryAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        CostumeCategoryAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:costume_category",
            CostumeCategoryAuditProjector,
        )
        .await?,
    );
    let actor_ref = CostumeCategoryAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<CostumeCategoryAggregate>,
        "audit:costume_category",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the photo audit projector.
pub async fn spawn_photo_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<PhotoAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        PhotoAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:photo",
            PhotoAuditProjector,
        )
        .await?,
    );
    let actor_ref = PhotoAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<PhotoAggregate>,
        "audit:photo",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn audit projectors for a specific set of categories.
///
/// This is the entry point for test code that only needs a subset of
/// audit projectors, so different tests can hold their own isolated
/// `PgPool` instances without competing for connections.
pub async fn spawn_audit_projectors_for_types(
    categories: &[AuditCategory],
    handlers: &mut AuditProjectorHandles,
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<()> {
    for category in categories {
        spawn_single_audit_projector(
            *category,
            handlers,
            pool.clone(),
            Arc::clone(&redis_client),
            config,
        )
        .await?;
    }
    Ok(())
}

/// Spawn **all** generalized audit projectors into a caller-owned
/// [`AuditProjectorHandles`].
///
/// This is the preferred entry point for new code that does not need a specific
/// `ActorRef` return value. It covers every aggregate category including
/// membership.
///
/// The out-parameter is the ownership rule of issue #1066: the handles are
/// filled in **as they are spawned**, so a failure half-way leaves the caller
/// holding the loops that are already running and it can stop *and join* them.
/// The previous shape kept them local and pushed the partial set into a
/// process-global registry, which meant a failed boot could abort (or take)
/// projectors it never spawned.
pub async fn spawn_all_audit_projectors(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
    handles: &mut AuditProjectorHandles,
) -> Result<()> {
    let categories = [
        AuditCategory::Season,
        AuditCategory::Block,
        AuditCategory::Episode,
        AuditCategory::Scene,
        AuditCategory::SceneShoot,
        AuditCategory::ShootingDay,
        AuditCategory::Character,
        AuditCategory::Piece,
        AuditCategory::Outfit,
        AuditCategory::CostumeCategory,
        AuditCategory::Photo,
        AuditCategory::Membership,
        AuditCategory::Settings,
    ];
    for category in categories {
        // No error handling here on purpose: the categories spawned before a
        // failure stay in `handles`, which the CALLER owns — it is the only
        // place that can stop and join them.
        spawn_single_audit_projector(
            category,
            handles,
            pool.clone(),
            Arc::clone(&redis_client),
            config,
        )
        .await?;
    }
    Ok(())
}

/// Spawn **one** specific audit projector by category.
///
/// This function must be updated whenever `AuditCategory` gains a variant —
/// the exhaustive `match` enforces compile-time coverage.
pub async fn spawn_single_audit_projector(
    category: AuditCategory,
    handlers: &mut AuditProjectorHandles,
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<()> {
    // A slot is written once (CodeRabbit, PR #1070). Storing over an occupied
    // slot would drop the supervisor already there, and `Supervisor::drop`
    // *aborts* — the replaced loop would keep running with nobody left able to
    // stop and join it. Checked before anything is created, so a rejected call
    // spawns nothing.
    if handlers.is_occupied(category) {
        anyhow::bail!(
            "audit projector for {category:?} was already spawned into this handle \
             collection; a slot is written once, and re-spawning would abandon the \
             running loop (its supervisor would be dropped, i.e. aborted, not joined)"
        );
    }

    // Exhaustive match on AuditCategory — adding a variant without
    // an arm causes a compile error.
    match category {
        AuditCategory::Season => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                SeasonAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:season",
                    SeasonAuditProjector,
                )
                .await?,
            );
            let ar = SeasonAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<SeasonAggregate>,
                "audit:season",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Season as usize, handle);
        }
        AuditCategory::Block => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                BlockAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:block",
                    BlockAuditProjector,
                )
                .await?,
            );
            let ar = BlockAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<BlockAggregate>,
                "audit:block",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Block as usize, handle);
        }
        AuditCategory::Episode => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                EpisodeAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:episode",
                    EpisodeAuditProjector,
                )
                .await?,
            );
            let ar = EpisodeAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<EpisodeAggregate>,
                "audit:episode",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Episode as usize, handle);
        }
        AuditCategory::Scene => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                SceneAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:scene",
                    SceneAuditProjector,
                )
                .await?,
            );
            let ar = SceneAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<SceneAggregate>,
                "audit:scene",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Scene as usize, handle);
        }
        AuditCategory::SceneShoot => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                SceneShootAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:scene_shoot",
                    SceneShootAuditProjector,
                )
                .await?,
            );
            let ar = SceneShootAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<SceneShootAggregate>,
                "audit:scene_shoot",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::SceneShoot as usize, handle);
        }
        AuditCategory::ShootingDay => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                ShootingDayAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:shooting_day",
                    ShootingDayAuditProjector,
                )
                .await?,
            );
            let ar = ShootingDayAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<ShootingDayAggregate>,
                "audit:shooting_day",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::ShootingDay as usize, handle);
        }
        AuditCategory::Character => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                CharacterAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:character",
                    CharacterAuditProjector,
                )
                .await?,
            );
            let ar = CharacterAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<CharacterAggregate>,
                "audit:character",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Character as usize, handle);
        }
        AuditCategory::Piece => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                PieceAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:piece",
                    PieceAuditProjector,
                )
                .await?,
            );
            let ar = PieceAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<PieceAggregate>,
                "audit:piece",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Piece as usize, handle);
        }
        AuditCategory::Outfit => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                OutfitAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:outfit",
                    OutfitAuditProjector,
                )
                .await?,
            );
            let ar = OutfitAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<OutfitAggregate>,
                "audit:outfit",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Outfit as usize, handle);
        }
        AuditCategory::CostumeCategory => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                CostumeCategoryAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:costume_category",
                    CostumeCategoryAuditProjector,
                )
                .await?,
            );
            let ar = CostumeCategoryAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<CostumeCategoryAggregate>,
                "audit:costume_category",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::CostumeCategory as usize, handle);
        }
        AuditCategory::Photo => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                PhotoAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:photo",
                    PhotoAuditProjector,
                )
                .await?,
            );
            let ar = PhotoAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<PhotoAggregate>,
                "audit:photo",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Photo as usize, handle);
        }
        AuditCategory::Membership => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                MembershipAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:membership",
                    MembershipAuditProjector,
                )
                .await?,
            );
            let ar = MembershipAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<BlockMembership>,
                "audit:membership",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Membership as usize, handle);
        }
        AuditCategory::Settings => {
            let conn = redis_client.get_multiplexed_async_connection().await?;
            let processor = config.apply(
                SettingsAuditProcessor::new(
                    pool,
                    conn,
                    CHECKPOINTS_TABLE,
                    "audit:settings",
                    SettingsAuditProjector,
                )
                .await?,
            );
            let ar = SettingsAuditProcessor::spawn(processor);
            let handle = run_projection_stream!(
                KameoEntityBridge<SettingsAggregate>,
                "audit:settings",
                redis_client,
                ar
            )?;
            handlers.store(AuditCategory::Settings as usize, handle);
        }
    }
    Ok(())
}

/// Spawn the membership audit projector (independent of the others).
pub async fn spawn_membership_audit_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<MembershipAuditProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        MembershipAuditProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "audit:membership",
            MembershipAuditProjector,
        )
        .await?,
    );
    let actor_ref = MembershipAuditProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<BlockMembership>,
        "audit:membership",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the Settings projector actor and start its SierraDB subscription loop.
pub async fn spawn_settings_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SettingsProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SettingsProcessor::new(pool, conn, CHECKPOINTS_TABLE, "settings", SettingsProjector)
            .await?,
    );
    let actor_ref = SettingsProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SettingsAggregate>,
        "settings",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the AI configuration projector actor and start its SierraDB subscription loop.
pub async fn spawn_ai_config_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<AiConfigProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        AiConfigProcessor::new(
            pool,
            conn,
            CHECKPOINTS_TABLE,
            "ai_config",
            AiConfigProjector,
        )
        .await?,
    );
    let actor_ref = AiConfigProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<AiConfig>,
        "ai_config",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the shooting-day projector actor and start its SierraDB subscription loop.
pub async fn spawn_shooting_day_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<ShootingDayProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        ShootingDayProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "shooting_day",
            ShootingDayProjector,
        )
        .await?,
    );
    let actor_ref = ShootingDayProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<ShootingDayAggregate>,
        "shooting_day",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the photo projector actor and start its SierraDB subscription loop.
pub async fn spawn_photo_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<PhotoProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        PhotoProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "photo",
            PhotoProjector,
        )
        .await?,
    );
    let actor_ref = PhotoProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<PhotoAggregate>,
        "photo",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

/// Spawn the scene-shoot projector actor and start its SierraDB subscription loop.
pub async fn spawn_scene_shoot_projector(
    pool: PgPool,
    redis_client: Arc<RedisClient>,
    config: ProjectorFlushConfig,
) -> Result<ProjectorHandle<SceneShootProcessor>> {
    let conn = redis_client.get_multiplexed_async_connection().await?;
    let processor = config.apply(
        SceneShootProcessor::new(
            pool.clone(),
            conn,
            CHECKPOINTS_TABLE,
            "scene_shoot",
            SceneShootProjector,
        )
        .await?,
    );
    let actor_ref = SceneShootProcessor::spawn(processor);
    let supervisor = run_projection_stream!(
        KameoEntityBridge<SceneShootAggregate>,
        "scene_shoot",
        redis_client,
        actor_ref
    )?;
    Ok(ProjectorHandle::new(actor_ref, supervisor))
}

// --- P4.1 mutation-hardening: spawn/flush/handle guards ---
//
// Kill the surviving mutants on `ProjectorFlushConfig::test_profile`
// (`Default::default()` substitution), `AuditProjectorHandles::store` (no-op),
// and `Drop for AuditProjectorHandles` (no abort). The projector-subscription
// and `handle` mutants require a live SierraDB + Postgres and live in the
// integration-tests crate.
#[cfg(test)]
mod mutation_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    #[test]
    fn test_profile_is_aggressive_and_non_default() {
        let cfg = ProjectorFlushConfig::test_profile();
        // The mutant `test_profile -> Default::default()` returns all-None,
        // so CI would run with production flush defaults (pool starvation).
        assert_eq!(cfg.workers, Some(2), "test_profile must pin 2 workers");
        assert_eq!(
            cfg.flush_live_interval_time,
            Some(Duration::from_millis(500)),
            "test_profile must tighten the live flush interval"
        );
        assert_eq!(
            cfg.flush_live_interval_events,
            Some(5),
            "test_profile must tighten the live flush event count"
        );
        assert_eq!(
            cfg.flush_replay_interval_events,
            Some(50),
            "test_profile must tighten the replay flush event count"
        );
        assert_ne!(
            cfg.workers,
            ProjectorFlushConfig::default().workers,
            "test_profile must differ from production default"
        );
    }

    #[tokio::test]
    async fn audit_projector_handles_store_records_handle() {
        let mut handles = AuditProjectorHandles::new();
        assert!(handles.handles[3].is_none());
        let handle = supervisor::run_with_restart("test:audit", || async { Ok(()) })
            .expect("a supervisor spawns");
        handles.store(3, handle);
        assert!(
            handles.handles[3].is_some(),
            "store must record the supervisor at the given index"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn audit_projector_handles_drop_aborts_stored_supervisors() {
        // Park an infinite (never-notified) epoch; dropping the owning
        // `Supervisor` must abort it, which cancels the future and runs the
        // guard's `Drop`. This covers BOTH levels: the supervisor's own `Drop`
        // and `EpochGuard::drop` (the epoch is a separate task, and a cancelled
        // supervisor must not leave it detached).
        struct AbortFlag(Arc<AtomicBool>);
        impl Drop for AbortFlag {
            fn drop(&mut self) {
                self.0.store(true, SeqCst);
            }
        }
        let never = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let mut handles = AuditProjectorHandles::new();
        let supervisor = supervisor::run_with_restart("test:drop", {
            let never = Arc::clone(&never);
            let started = Arc::clone(&started);
            let dropped = Arc::clone(&dropped);
            move || {
                let never = Arc::clone(&never);
                let started = Arc::clone(&started);
                let dropped = Arc::clone(&dropped);
                async move {
                    let _guard = AbortFlag(dropped);
                    started.store(true, SeqCst);
                    never.notified().await;
                    Ok(())
                }
            }
        })
        .expect("a supervisor spawns");
        handles.store(0, supervisor);

        // Let the epoch actually start before dropping, otherwise there is no
        // task to cancel and the assertion below would prove nothing.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !started.load(SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the epoch must start");

        drop(handles);

        // Event-driven wait with a liveness guard, not a timing assertion.
        let cancelled = tokio::time::timeout(Duration::from_secs(5), async {
            while !dropped.load(SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            cancelled.is_ok(),
            "dropping the handles must abort the supervisor AND its epoch"
        );
    }

    /// Issue #1066, follow-up 4: supervision is **caller-owned**, not
    /// process-global.
    ///
    /// Two independent owners each spawn and keep their own supervisor. Stopping
    /// one must leave the other's loop running — the property the old
    /// `static SUPERVISORS` registry could not offer, because
    /// `take_supervisors` handed whoever asked every loop the *process* had
    /// registered, including loops another caller (a test, a second
    /// composition) had started, and a failed boot's error path then stopped
    /// them.
    ///
    /// The assertion is on the epochs' own `Drop` guards, not on a counter: an
    /// aborted epoch future runs its drops, so "did owner B's loop die when owner
    /// A stopped?" is observed directly.
    ///
    /// The wait below is per owner, and that is load-bearing: a single shared
    /// `started` flag was `true` as soon as *one* epoch ran, so the stop could land
    /// while the other epoch task had never been polled — and an unpolled future
    /// never builds the `AbortFlag` inside its body, so its flag never flipped.
    /// Waiting for both guarantees each guard exists before either stop.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_supervision_scopes_are_independent() {
        struct AbortFlag(Arc<AtomicBool>);
        impl Drop for AbortFlag {
            fn drop(&mut self) {
                self.0.store(true, SeqCst);
            }
        }

        let dropped_one = Arc::new(AtomicBool::new(false));
        let dropped_two = Arc::new(AtomicBool::new(false));
        let started_one = Arc::new(AtomicBool::new(false));
        let started_two = Arc::new(AtomicBool::new(false));
        let never = Arc::new(tokio::sync::Notify::new());

        let spawn_scope = |started: &Arc<AtomicBool>, dropped: &Arc<AtomicBool>| {
            let never = Arc::clone(&never);
            let started = Arc::clone(started);
            let dropped = Arc::clone(dropped);
            supervisor::run_with_restart("test:scope", move || {
                let never = Arc::clone(&never);
                let started = Arc::clone(&started);
                let dropped = Arc::clone(&dropped);
                async move {
                    let _guard = AbortFlag(dropped);
                    started.store(true, SeqCst);
                    never.notified().await;
                    Ok(())
                }
            })
            .expect("a supervisor spawns")
        };
        let one = spawn_scope(&started_one, &dropped_one);
        let two = spawn_scope(&started_two, &dropped_two);

        // Both epochs must actually be running before either is stopped,
        // otherwise "two was untouched" would be vacuously true.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !(started_one.load(SeqCst) && started_two.load(SeqCst)) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both epochs must start");

        one.stop_and_join().await;
        assert!(
            dropped_one.load(SeqCst),
            "the stopped owner's loop (and its epoch) must have ended"
        );
        assert!(
            !dropped_two.load(SeqCst),
            "stopping one owner must not touch another owner's loop"
        );

        two.stop_and_join().await;
        assert!(
            dropped_two.load(SeqCst),
            "the second owner's loop must end when its own supervisor is stopped"
        );
    }

    // --- spawn_* error-propagation guards ---
    //
    // These kill the `spawn_single_audit_projector -> Ok(())`,
    // `spawn_audit_projectors_for_types -> Ok(())` and
    // `spawn_all_audit_projectors -> Ok(Default::default())` mutants. The
    // projectors need a live SierraDB + Postgres to actually subscribe, so we
    // inject a connection that can never succeed and assert the spawn returns
    // `Err`. A mutant that swallows the error (returns `Ok`) would make these
    // assertions fail. (The live-DB `handle` / `write_audit_row` / block-handle
    // mutants are excluded in `.cargo/mutants.toml` per the `CommandsImpl>::`
    // precedent: they cannot be killed by fast whitebox unit tests in `infra`.)
    fn dead_pool() -> sqlx::PgPool {
        // connect_lazy never touches the network, so we get a pool that fails
        // on first use without hanging.
        sqlx::PgPool::connect_lazy("postgres://breakdown_app:breakdown_app@127.0.0.1:1/breakdown")
            .expect("connect_lazy must succeed for an unreachable target")
    }

    fn dead_redis() -> Arc<RedisClient> {
        Arc::new(RedisClient::open("redis://127.0.0.1:1/").expect("redis url must parse"))
    }

    #[tokio::test]
    async fn spawn_single_audit_projector_propagates_connection_error() {
        let result = spawn_single_audit_projector(
            AuditCategory::Season,
            &mut AuditProjectorHandles::new(),
            dead_pool(),
            dead_redis(),
            ProjectorFlushConfig::test_profile(),
        )
        .await;
        assert!(
            result.is_err(),
            "spawn_single_audit_projector must propagate connection errors"
        );
    }

    /// CodeRabbit, PR #1070: a slot is written once.
    ///
    /// `AuditProjectorHandles::store` used to replace an occupied slot, which
    /// **drops** the supervisor already there — and `Supervisor::drop` aborts
    /// rather than stopping and joining, so the replaced loop would keep running
    /// with nobody left holding the handle that could end it. The spawn now
    /// refuses an occupied slot before it creates anything.
    #[tokio::test]
    async fn spawn_single_audit_projector_refuses_an_occupied_slot() {
        let mut handles = AuditProjectorHandles::new();
        handles.store(
            AuditCategory::Season as usize,
            supervisor::run_with_restart("test:audit-occupied", || async {
                std::future::pending::<anyhow::Result<()>>().await
            })
            .expect("a supervisor spawns"),
        );

        let result = spawn_single_audit_projector(
            AuditCategory::Season,
            &mut handles,
            dead_pool(),
            dead_redis(),
            ProjectorFlushConfig::test_profile(),
        )
        .await;

        let err = result.expect_err("an occupied slot must be refused");
        assert!(
            err.to_string().contains("already spawned"),
            "the refusal must say why, got: {err}"
        );
        assert!(
            handles.is_occupied(AuditCategory::Season),
            "the supervisor that was already there must survive the refused spawn"
        );
        handles.stop_and_join().await;
    }

    #[tokio::test]
    async fn spawn_audit_projectors_for_types_propagates_connection_error() {
        let categories = [AuditCategory::Season, AuditCategory::Block];
        let result = spawn_audit_projectors_for_types(
            &categories,
            &mut AuditProjectorHandles::new(),
            dead_pool(),
            dead_redis(),
            ProjectorFlushConfig::test_profile(),
        )
        .await;
        assert!(
            result.is_err(),
            "spawn_audit_projectors_for_types must propagate connection errors"
        );
    }

    #[tokio::test]
    async fn spawn_all_audit_projectors_propagates_connection_error() {
        // The handles are the caller's, so the partial set a failure leaves
        // behind is still observable here — that is the ownership rule of
        // issue #1066 made testable.
        let mut handles = AuditProjectorHandles::new();
        let result = spawn_all_audit_projectors(
            dead_pool(),
            dead_redis(),
            ProjectorFlushConfig::test_profile(),
            &mut handles,
        )
        .await;
        assert!(
            result.is_err(),
            "spawn_all_audit_projectors must propagate connection errors"
        );
        assert_eq!(
            handles.into_supervisors().len(),
            0,
            "a connection that never succeeds must not leave a supervisor behind"
        );
    }
}
