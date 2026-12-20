// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! sqlx-Read-Queries für Projection-Tabellen

pub mod ai_config;
mod audit;
mod block;
mod character;
mod costume_category;
mod episode;
pub(crate) mod event_store_migration;
mod internal_queries;
mod mapping;
mod membership;
mod outfit;
mod photo;
mod piece;
mod projector_health;
mod reports;
mod scene;
mod scene_shoot;
mod season;
mod settings;
mod shooting_day;
pub(crate) mod snapshot;

pub use ai_config::{AiConfigRepositoryImpl, AiWorkerConfig, AiWorkerVisionConfig};
pub use audit::AuditRepositoryImpl;
pub use block::BlockRepositoryImpl;
pub use character::CharacterRepositoryImpl;
pub use costume_category::CostumeCategoryRepositoryImpl;
pub use episode::EpisodeRepositoryImpl;
pub use internal_queries::{
    PgAppliedEpisodeSummaryQuery, PgArchivalCandidateQueries, PgDatabaseHealthCheck,
    PgPhotoReferenceCountQuery, PgReservationCandidateQuery, ReservationCandidateQuery,
};
pub(crate) use mapping::{find_mapping, list_mappings_by_preview, map_mapping, map_sqlx_error};
pub use membership::MembershipRepositoryImpl;
pub use outfit::OutfitRepositoryImpl;
pub use photo::PhotoRepositoryImpl;
pub use piece::PieceRepositoryImpl;
pub use projector_health::ProjectorHealthRepository;
pub use reports::SceneShootReportRepositoryImpl;
pub use scene::SceneRepositoryImpl;
pub use scene_shoot::SceneShootRepositoryImpl;
pub use season::SeasonRepositoryImpl;
pub use settings::SettingsRepositoryImpl;
pub use shooting_day::ShootingDayRepositoryImpl;
