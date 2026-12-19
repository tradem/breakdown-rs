// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! EventStore-Adapter (kameo_es SierraDB)

mod command_adapters;
pub mod kameo_bridge;
mod wrap_finality;

pub use command_adapters::{
    AiConfigCommandsImpl, BlockCommandsImpl, CharacterCommandsImpl, CostumeCategoryCommandsImpl,
    EpisodeCommandsImpl, MembershipCommandsImpl, PhotoCommandsImpl, SceneCommandsImpl,
    SceneShootCommandsImpl, SeasonCommandsImpl, SettingsCommandsImpl, ShootingDayCommandsImpl,
    WardrobeCommandsImpl, check_nonzero_version, domain_to_stream, map_executed,
    map_executed_result, map_version_only, stream_to_domain, version_from_current,
    version_from_expected,
};
pub use wrap_finality::{WrapDayLockGuard, WrapFinalityGate, lock_key};
