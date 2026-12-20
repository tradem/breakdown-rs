// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Projection handlers — one per aggregate category (ADR-044).
//!
//! Each projector implements [`crate::event_store::EntityEventHandler`] over
//! its aggregate and owns exactly one `projection_*` table. The PostgreSQL
//! projector runner ([`crate::pg_projectors`]) drives them over
//! `event_store.es_events` and records progress in
//! `event_store.es_checkpoints`.

mod ai_config;
mod audit;
mod block;
mod character;
mod costume_category;
mod episode;
pub mod health;
pub(crate) mod invariant_skip;
mod membership;
mod outfit;
mod piece;
mod project_membership;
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
pub use breakdown_core::ops::{CheckpointProgress, DeadLetterEntry};
pub use character::CharacterProjector;
pub use costume_category::CostumeCategoryProjector;
pub use episode::EpisodeProjector;
pub use health::ProjectorHealthRepository;
pub use membership::MembershipProjector;
pub use outfit::OutfitProjector;
pub use piece::PieceProjector;
pub use project_membership::ProjectMembershipProjector;
pub use scene::SceneProjector;
pub use scene_shoot::SceneShootProjector;
pub use season::SeasonProjector;
pub use settings::SettingsProjector;
pub use shooting_day::ShootingDayProjector;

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
