// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

//! AI-assisted script and shooting-schedule import bounded context.
//!
//! This module contains only domain types, deterministic preview logic, and
//! ports. Provider transports, persistence, subprocesses, and HTTP concerns
//! belong to `infra`/`api`.

pub mod aggregate;
pub mod apply_run;
pub mod bounds;
pub mod commands;
pub mod completeness;
pub mod continuity;
pub mod cost;
pub mod decision;
pub mod document;
pub mod error;
pub mod events;
pub mod extraction_band;
pub mod ports;
pub mod preview;
pub mod provider_health;
pub mod reasoning;
pub mod source_name;
pub mod views;
pub mod vision;

pub use aggregate::AiConfig;
pub use apply_run::{
    AppliedEpisodeIdentity, ApplyRunRequest, ClaimedApplyRun, ScheduleApplyRunRequest,
    ScriptApplyRunRequest,
};
pub use bounds::{
    AiImportBounds, HOSTED_INNER_RETRIES, MAX_ATTEMPT_BACKOFF_SECS, MAX_IN_ATTEMPT_HINT_SECS,
    OLLAMA_INNER_RETRIES,
};
pub use commands::{CreateAiConfig, RevokeAiConfig, UpdateAiConfig};
pub use completeness::{
    CompletenessCharacter, CompletenessField, CompletenessGap, scene_completeness,
};
pub use continuity::{
    CONTINUITY_MIN_CONFIDENCE, ContinuityOutcome, OutfitContinuityGap, PriorOutfit,
    PriorOutfitOwned, context_look_name, continuity_candidates, continuity_questions,
    continuity_state, has_plausible_action, outfit_continuity_gaps, prior_outfit,
    resolve_continuity_outcome, undressed_cast_gaps,
};
pub use decision::{
    ChoiceOption, DecisionAnswer, DecisionCallOutcome, DecisionClient, DecisionQuestion,
    DecisionRequest, DecisionRubric, SCORE_MIN_LEVELS, SCORE5_LADDER, compute_scene_score,
    compute_shooting_day_score, compute_synopsis_score, curated_decision_model_ids,
    is_curated_decision_model, is_decision_capable, noul, question_keys, scene_grounding_factor,
    score, score5,
};
pub use document::{
    AI_IMPORT_MAX_RENDERED_TOTAL_BYTES_ENV, BlockAnchor, BlockKind, CAST_SECTION_MAPPING,
    CastDirectory, CastDirectoryEntry, DEFAULT_MAX_RENDER_BYTES, DEFAULT_MAX_RENDERED_TOTAL_BYTES,
    DEFAULT_TARGET_DPI, DocumentBlock, DocumentZones, ExtractionOptions, LineRole,
    MAX_RENDERED_TOTAL_BYTES_LIMIT, NormalizedBBox, PageTextLayer, PageZone, PageZoneRecord,
    PlanPage, PlanSource, RenderOptions, RenderedPage, StructuralPlan, StructuredDocument,
    StructuredPage, ZoneLabelAnswer, ZoneLabelError, ZoneLabelPage, ZonedLine,
    classify_document_zones, is_continuation_marker, is_scene_index_banner,
    max_rendered_total_bytes_from_env, normalize_kerning, parse_block_anchor, parse_cast_directory,
    parse_cast_directory_from_text, parse_max_rendered_total_bytes, parse_zone_label, zoned_lines,
};
pub use error::AiConfigError;
pub use events::AiConfigEvent;
pub use extraction_band::{
    ExtractionBandVerdict, extraction_band_verdict, extraction_model_acceptable,
    supports_script_extraction,
};
pub use ports::LlmProvider;
pub use ports::{
    AccountBudget, AccountProbeRequest, AccountProbeSnapshot, AccountProbeStatus, AiConfigCommands,
    AiConfigRepository, AiDocumentSource, AiDocumentStore, AiImportChunkStore,
    AiImportEnqueueRequest, AiImportEnqueueResult, AiImportMapping, AiImportMappingRepository,
    AiImportQueue, AiModelPricingRepository, AiPreviewStore, AiUsageSpool,
    AppliedEpisodeSummaryQuery, BilledCall, BilledComponent, CURATED_PROVIDERS, ChunkSetState,
    ClaimGuard, CuratedLlmProvider, DocumentStructureExtractor, ExtractionFingerprint,
    GuardedCallError, HoldEvidence, LlmCallOutcome, LlmCallUsage, LlmChatRequest, LlmClient,
    LlmModelCatalog, LlmVisionPageInput, LlmVisionRequest, ModelInfo, ModelPricingRow,
    NullUsageSpool, OpenBreaker, PRIMARY_ORDINAL, ProbeCapability, ProbeLease, ProbeOutcome,
    ProviderAccountProbe, ProviderBreakerSnapshot, ProviderHealth, SpooledUsage, StoredChunk,
    TargetAttachOutcome, UsageAccumulator, VisionEgressPolicy, mapping_kind, probe_capability,
    resume_cursor, vision_egress_compliant, vision_egress_policy, vision_egress_policy_for_config,
    vision_zdr_requires_attestation,
};
pub use preview::{
    AiImportPreviewResponse, AiPreviewPayload, ApplyGateError, ApplyMapping, ApplyMappingDecision,
    CategoryVocabularyEntry, CharacterApplyPlan, ContinuationPlan, DraftCharacter, DraftEpisode,
    DraftOutfit, DraftOutfitCandidate, DraftOutfitOrigin, DraftOutfitProvenance, DraftPiece,
    DraftScene, DraftShootingDay, EpisodeGroupPlan, EpisodeTarget, ExistingSeasonCharacter,
    MergeInput, MergedPreview, MergedScene, NeighborSceneBrief, OfferedContinuityGap,
    OutfitApplyPlan, OutfitBeatSlot, OutfitContinuityCandidate, OutfitContinuitySelection,
    OutfitDecision, PieceApplyPlan, PlannedEpisode, PlannedShootingDay, RecoveredDeclaredCast,
    RejectedOutfit, RejectedOutfitReason, ReviewerDecisions, SUMMARY_PROSE_MIN_WORDS,
    SceneApplyCommand, SceneApplyPlan, SceneBeatLane, SceneChunk, SceneNeighbors,
    ScheduleCarryOver, ScheduleCastMember, ScheduleLegendEntry, SchedulePageExtraction,
    SchedulePageRow, ScheduleRoleModifier, ScriptApplyPlan, ScriptContext, SegmentedScript,
    ShootingDayPlan, ShootingSchedule, ShootingScheduleRow, UNCERTAINTY_FIELD_CHARACTERS,
    UNCERTAINTY_FIELD_SCENE_NUMBER, UNCERTAINTY_FIELD_SUMMARY, UnappliedOutfit,
    UnappliedOutfitReason, Uncertainty, UncertaintyAcknowledgement, UncertaintyKind,
    ZONE_DETECTION_FIELD, block_body_states_action, block_body_states_prose, carries_text,
    cast_directory_matches, category_conflict_uncertainties, character_identity,
    character_mapping_ref, draft_row_ref, ensure_merge_applyable, ensure_script_applyable,
    ensure_unique_draft_refs, episode_group_refs, extract_block_number, extract_scenes,
    extract_scenes_from_structured, extract_scenes_with_zones, extract_schedule_from_structured,
    extract_schedule_page_from_structured, has_summary, is_drehfrei_banner, is_meta_summary,
    is_scene_heading, is_shooting_day_banner, merge_from_input, merge_schedule_to_scenes,
    names_a_figure, neighbor_brackets, neighbor_state, normalize_day_banner_label,
    normalize_schedule_legend_entry, parse_date_from_day_banner, parse_location_from_heading,
    parse_mood_from_heading, parse_schedule_date, parse_schedule_scene_ref, parse_script_day,
    plan_scene_apply, recover_declared_cast, recover_unplaced_declared_cast,
    render_document_context, render_schedule_carry_over_context, render_schedule_page_spatial_hint,
    resolve_character_category, resolve_outfit_character_refs, resolve_schedule_cast_refs,
    sanitize_meta_summary, scene_beat_lanes, scene_heading_key, shooting_day_group_refs,
    stable_draft_ref, verify_draft_characters, verify_draft_outfits,
    verify_draft_outfits_with_normalized, zero_dialogue_generic_roles,
};
pub use provider_health::{BreakerCounters, BreakerDecision, ProviderOutcome};
pub use reasoning::{
    ReasoningEffort, ReasoningEffortChoice, supported_reasoning_efforts, supports_reasoning_effort,
};
pub use source_name::{MAX_SOURCE_FILE_NAME_CHARS, sanitize_source_file_name};
pub use views::{
    AiConfigView, AiImportAttempt, AiImportJob, AiImportJobId, AiImportProgress, AiImportStage,
    AiImportTarget, AiImportTargetRequest, AppliedEpisode, ApplyImportSummary, ApplyProgress,
    ApplyProgressFrame, ApplyRunAccepted, ApplyRunId, ApplyRunOutcome, ApplyRunState, ApplyStage,
    ApplyState, CostBreakdown, CostDisplayPreference, CostStatus, CostTotal, CostTotalStatus,
    Currency, DecisionCostBreakdown, DecisionOutcome, DecisionTelemetry, DocumentKind,
    EnergyCostBreakdown, ImageCostBreakdown, JobStatus, JobTelemetrySummary, ModelPricing,
    PricingSource, ProviderBreakerState, ProviderHold, SourceFormat, Telemetry,
    TelemetryApplyState, TokenCostBreakdown,
};
pub use vision::{
    curated_vision_model_ids, has_curated_vision_models, is_curated_vision_model,
    is_vision_model_acceptable,
};
