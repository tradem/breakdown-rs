// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

mod apply_plan;
mod characters;
mod chunk_context;
mod continuity;
mod extract;
mod heading;
mod markers;
mod merge;
mod outfits;
mod planner;
mod prose;
mod scene_align;
mod scene_index;
mod schedule;
mod schedule_spatial;
mod types;

pub use apply_plan::{
    AiImportPreviewResponse, AiPreviewPayload, ApplyGateError, ApplyMapping, ApplyMappingDecision,
    CharacterApplyPlan, ContinuationPlan, EpisodeGroupPlan, EpisodeTarget, MergeInput,
    MergedPreview, MergedScene, OfferedContinuityGap, OutfitApplyPlan, OutfitDecision,
    PieceApplyPlan, PlannedEpisode, PlannedShootingDay, SceneApplyCommand, SceneApplyPlan,
    ScriptApplyPlan, ShootingDayPlan, UnappliedOutfit, UnappliedOutfitReason,
    ensure_merge_applyable, ensure_script_applyable,
};
pub use characters::{
    RecoveredDeclaredCast, cast_directory_matches, character_identity, names_a_figure,
    recover_declared_cast, recover_unplaced_declared_cast, verify_draft_characters,
    zero_dialogue_generic_roles,
};
pub use chunk_context::{
    CHUNKER_VERSION, ExistingSeasonCharacter, NeighborSceneBrief, SceneChunk, SceneNeighbors,
    neighbor_brackets, neighbor_state, render_document_context,
};
pub use continuity::{
    CategoryVocabularyEntry, OutfitContinuityCandidate, OutfitContinuitySelection,
    ReviewerDecisions, UNCERTAINTY_FIELD_CHARACTERS, category_conflict_uncertainties,
    draft_row_ref, ensure_unique_draft_refs,
};
pub use extract::{
    SegmentedScript, ZONE_DETECTION_FIELD, extract_scenes, extract_scenes_from_structured,
    extract_scenes_with_zones,
};
pub use heading::{is_scene_heading, parse_location_from_heading, parse_mood_from_heading};
pub use markers::{
    DraftEpisode, DraftShootingDay, episode_group_refs, extract_block_number, parse_script_day,
    shooting_day_group_refs,
};
pub use merge::{merge_from_input, merge_schedule_to_scenes};
pub use outfits::{
    CHARACTER_REF_PREFIX, character_mapping_ref, resolve_character_category,
    resolve_outfit_character_refs, verify_draft_outfits, verify_draft_outfits_with_normalized,
};
pub use planner::{
    OutfitBeatSlot, SceneBeatLane, plan_scene_apply, scene_beat_lanes, stable_draft_ref,
};
pub use prose::{
    SUMMARY_PROSE_MIN_WORDS, UNCERTAINTY_FIELD_SUMMARY, block_body_states_action,
    block_body_states_prose, carries_text, has_summary, is_meta_summary, sanitize_meta_summary,
};
pub use scene_align::{UNCERTAINTY_FIELD_SCENE_NUMBER, scene_heading_key};
pub use schedule::{
    ScheduleCarryOver, ScheduleCastMember, ScheduleLegendEntry, SchedulePageExtraction,
    SchedulePageRow, ScheduleRoleModifier, ShootingSchedule, ShootingScheduleRow, Uncertainty,
    UncertaintyAcknowledgement, UncertaintyKind, extract_schedule_from_structured,
    extract_schedule_page_from_structured, is_drehfrei_banner, is_shooting_day_banner,
    normalize_day_banner_label, normalize_schedule_legend_entry, parse_date_from_day_banner,
    parse_schedule_date, parse_schedule_scene_ref, render_schedule_carry_over_context,
    render_schedule_page_spatial_hint, resolve_schedule_cast_refs,
};
pub use types::{
    DraftCharacter, DraftOutfit, DraftOutfitCandidate, DraftOutfitOrigin, DraftOutfitProvenance,
    DraftPiece, DraftScene, RejectedOutfit, RejectedOutfitReason, ScriptContext,
};

#[cfg(test)]
#[path = "../preview_tests.rs"]
mod preview_tests;
