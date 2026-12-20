// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Typed spawners wiring every existing SQL projector onto
//! [`PgProjectorRunner`] (ADR-044 Wave 4.2, issue #1147).
//!
//! Each function reuses the production projector struct (no duplicated SQL)
//! through [`PgBridgeHandler`] and returns the supervising
//! [`crate::projectors::supervisor::Supervisor`] the composition root owns.

use std::sync::Arc;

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
use sqlx::PgPool;

use crate::pg_projectors::{PgBridgeHandler, spawn_supervised_handler};
use crate::projectors::supervisor::Supervisor;
use crate::projectors::{
    AiConfigProjector, BlockAuditProjector, BlockProjector, CharacterAuditProjector,
    CharacterProjector, CostumeCategoryAuditProjector, CostumeCategoryProjector,
    EpisodeAuditProjector, EpisodeProjector, MembershipAuditProjector, MembershipProjector,
    OutfitAuditProjector, OutfitProjector, PhotoAuditProjector, PhotoProjector,
    PieceAuditProjector, PieceProjector, ProjectMembershipProjector, SceneAuditProjector,
    SceneProjector, SceneShootAuditProjector, SceneShootProjector, SeasonAuditProjector,
    SeasonProjector, SettingsAuditProjector, SettingsProjector, ShootingDayAuditProjector,
    ShootingDayProjector,
};

macro_rules! spawn_domain_projector {
    ($fn_name:ident, $name:expr, $category:expr, $agg:ty, $projector:expr) => {
        /// Spawn one PostgreSQL projector runner for this aggregate category.
        pub fn $fn_name(pool: PgPool) -> anyhow::Result<Supervisor> {
            const CATEGORIES: &[&str] = &[$category];
            let handler = PgBridgeHandler::<$agg, _>::new($name, CATEGORIES, $projector);
            spawn_supervised_handler(pool, Arc::new(handler), $name)
        }
    };
}

spawn_domain_projector!(
    spawn_pg_season_projector,
    "pg_season",
    "season",
    SeasonAggregate,
    SeasonProjector
);
spawn_domain_projector!(
    spawn_pg_block_projector,
    "pg_block",
    "block",
    BlockAggregate,
    BlockProjector
);
spawn_domain_projector!(
    spawn_pg_episode_projector,
    "pg_episode",
    "episode",
    EpisodeAggregate,
    EpisodeProjector
);
spawn_domain_projector!(
    spawn_pg_scene_projector,
    "pg_scene",
    "scene",
    SceneAggregate,
    SceneProjector
);
spawn_domain_projector!(
    spawn_pg_character_projector,
    "pg_character",
    "character",
    CharacterAggregate,
    CharacterProjector
);
spawn_domain_projector!(
    spawn_pg_piece_projector,
    "pg_piece",
    "piece",
    PieceAggregate,
    PieceProjector
);
spawn_domain_projector!(
    spawn_pg_outfit_projector,
    "pg_outfit",
    "outfit",
    OutfitAggregate,
    OutfitProjector
);
spawn_domain_projector!(
    spawn_pg_costume_category_projector,
    "pg_costume_category",
    "costume_category",
    CostumeCategoryAggregate,
    CostumeCategoryProjector
);
spawn_domain_projector!(
    spawn_pg_membership_projector,
    "pg_membership",
    "membership",
    BlockMembership,
    MembershipProjector
);
spawn_domain_projector!(
    spawn_pg_project_membership_projector,
    "pg_project_membership",
    "project_membership",
    ProjectMembership,
    ProjectMembershipProjector
);
spawn_domain_projector!(
    spawn_pg_shooting_day_projector,
    "pg_shooting_day",
    "shooting_day",
    ShootingDayAggregate,
    ShootingDayProjector
);
spawn_domain_projector!(
    spawn_pg_scene_shoot_projector,
    "pg_scene_shoot",
    "scene_shoot",
    SceneShootAggregate,
    SceneShootProjector
);
spawn_domain_projector!(
    spawn_pg_settings_projector,
    "pg_settings",
    "settings",
    SettingsAggregate,
    SettingsProjector
);
spawn_domain_projector!(
    spawn_pg_ai_config_projector,
    "pg_ai_config",
    "ai_config",
    AiConfig,
    AiConfigProjector
);
spawn_domain_projector!(
    spawn_pg_photo_projector,
    "pg_photo",
    "photo",
    PhotoAggregate,
    PhotoProjector
);

macro_rules! spawn_audit_projector {
    ($fn_name:ident, $name:expr, $category:expr, $agg:ty, $projector:expr) => {
        /// Spawn one PostgreSQL audit-projector runner for this category.
        pub fn $fn_name(pool: PgPool) -> anyhow::Result<Supervisor> {
            const CATEGORIES: &[&str] = &[$category];
            let handler = PgBridgeHandler::<$agg, _>::new($name, CATEGORIES, $projector);
            spawn_supervised_handler(pool, Arc::new(handler), $name)
        }
    };
}

spawn_audit_projector!(
    spawn_pg_season_audit_projector,
    "pg_audit_season",
    "season",
    SeasonAggregate,
    SeasonAuditProjector
);
spawn_audit_projector!(
    spawn_pg_block_audit_projector,
    "pg_audit_block",
    "block",
    BlockAggregate,
    BlockAuditProjector
);
spawn_audit_projector!(
    spawn_pg_episode_audit_projector,
    "pg_audit_episode",
    "episode",
    EpisodeAggregate,
    EpisodeAuditProjector
);
spawn_audit_projector!(
    spawn_pg_scene_audit_projector,
    "pg_audit_scene",
    "scene",
    SceneAggregate,
    SceneAuditProjector
);
spawn_audit_projector!(
    spawn_pg_scene_shoot_audit_projector,
    "pg_audit_scene_shoot",
    "scene_shoot",
    SceneShootAggregate,
    SceneShootAuditProjector
);
spawn_audit_projector!(
    spawn_pg_shooting_day_audit_projector,
    "pg_audit_shooting_day",
    "shooting_day",
    ShootingDayAggregate,
    ShootingDayAuditProjector
);
spawn_audit_projector!(
    spawn_pg_character_audit_projector,
    "pg_audit_character",
    "character",
    CharacterAggregate,
    CharacterAuditProjector
);
spawn_audit_projector!(
    spawn_pg_piece_audit_projector,
    "pg_audit_piece",
    "piece",
    PieceAggregate,
    PieceAuditProjector
);
spawn_audit_projector!(
    spawn_pg_outfit_audit_projector,
    "pg_audit_outfit",
    "outfit",
    OutfitAggregate,
    OutfitAuditProjector
);
spawn_audit_projector!(
    spawn_pg_costume_category_audit_projector,
    "pg_audit_costume_category",
    "costume_category",
    CostumeCategoryAggregate,
    CostumeCategoryAuditProjector
);
spawn_audit_projector!(
    spawn_pg_photo_audit_projector,
    "pg_audit_photo",
    "photo",
    PhotoAggregate,
    PhotoAuditProjector
);
spawn_audit_projector!(
    spawn_pg_membership_audit_projector,
    "pg_audit_membership",
    "membership",
    BlockMembership,
    MembershipAuditProjector
);
spawn_audit_projector!(
    spawn_pg_settings_audit_projector,
    "pg_audit_settings",
    "settings",
    SettingsAggregate,
    SettingsAuditProjector
);

/// Spawn every domain projector (15 aggregates + photo) on PostgreSQL.
pub fn spawn_all_pg_domain_projectors(pool: &PgPool) -> anyhow::Result<Vec<Supervisor>> {
    let pool = pool.clone();
    Ok(vec![
        spawn_pg_season_projector(pool.clone())?,
        spawn_pg_block_projector(pool.clone())?,
        spawn_pg_episode_projector(pool.clone())?,
        spawn_pg_scene_projector(pool.clone())?,
        spawn_pg_character_projector(pool.clone())?,
        spawn_pg_piece_projector(pool.clone())?,
        spawn_pg_outfit_projector(pool.clone())?,
        spawn_pg_costume_category_projector(pool.clone())?,
        spawn_pg_membership_projector(pool.clone())?,
        spawn_pg_project_membership_projector(pool.clone())?,
        spawn_pg_shooting_day_projector(pool.clone())?,
        spawn_pg_scene_shoot_projector(pool.clone())?,
        spawn_pg_settings_projector(pool.clone())?,
        spawn_pg_ai_config_projector(pool.clone())?,
        spawn_pg_photo_projector(pool)?,
    ])
}

/// Spawn every audit projector on PostgreSQL.
pub fn spawn_all_pg_audit_projectors(pool: PgPool) -> anyhow::Result<Vec<Supervisor>> {
    Ok(vec![
        spawn_pg_season_audit_projector(pool.clone())?,
        spawn_pg_block_audit_projector(pool.clone())?,
        spawn_pg_episode_audit_projector(pool.clone())?,
        spawn_pg_scene_audit_projector(pool.clone())?,
        spawn_pg_scene_shoot_audit_projector(pool.clone())?,
        spawn_pg_shooting_day_audit_projector(pool.clone())?,
        spawn_pg_character_audit_projector(pool.clone())?,
        spawn_pg_piece_audit_projector(pool.clone())?,
        spawn_pg_outfit_audit_projector(pool.clone())?,
        spawn_pg_costume_category_audit_projector(pool.clone())?,
        spawn_pg_photo_audit_projector(pool.clone())?,
        spawn_pg_membership_audit_projector(pool.clone())?,
        spawn_pg_settings_audit_projector(pool)?,
    ])
}
