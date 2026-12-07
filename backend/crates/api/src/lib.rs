// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "cfg-conditional by design: test code asserts with unwrap/expect/panic, the non-test build keeps them denied (AGENTS.md §3)"
    )
)]
#![cfg_attr(
    test,
    allow(
        clippy::print_stdout,
        clippy::print_stderr,
        clippy::dbg_macro,
        reason = "cfg-conditional by design: test output/eprintln/dbg are debugging aids, the non-test build keeps them denied"
    )
)]
// Issue #748: the stored AI-import preview fixture route (the on-device
// Gherkin harness cannot produce a Pass-2 preview through the AI worker)
// exists ONLY in `test-support` builds, exactly like the fault machinery
// below — compile-time absence in release binaries.
#[cfg(feature = "test-support")]
pub mod ai_import_fixture;
pub mod apply_runner;
pub mod auth;
pub mod composition;
// Issue #443: the deterministic fault-injection machinery (middleware +
// control routes) exists ONLY in `test-support` builds — compile-time
// absence in release binaries (dev/E2E backend boots with `--features
// api/test-support`).
#[cfg(feature = "test-support")]
pub mod fault_injection;
pub mod handlers;
pub mod health;
pub mod me;
pub mod meta;
pub mod problems;
pub mod routes;
pub mod state;
pub mod tls_config;
pub mod versioning;

use utoipa::OpenApi;

/// OpenAPI document for the persistence-layer v1 endpoints (ADR-006),
/// formalised by ADR-021: routes are mounted under `/v1` and `info.version`
/// is the API path version string (`"v1"`).
///
/// The `/v1` path prefix is applied at runtime by [`api_doc`] (utoipa 5.5's
/// `#[openapi]` derive does not support a global `context_path`), so the
/// generated spec always matches the mounted wire contract.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Breakdown RS API",
        description = "Wardrobe and production scheduling API for Breakdown RS (ADR-006). Routes are mounted under the /v1 path prefix; the path version is bumped only on a breaking wire change (ADR-021).",
        version = "v1"
    ),
    paths(
        crate::health::get_health,
        crate::meta::get_meta_versions,
        crate::meta::get_meta_credits,
        crate::me::get_my_capabilities,
        handlers::create_season,
        handlers::list_seasons,
        handlers::get_season,
        handlers::get_season_membership,
        handlers::get_series_membership,
        handlers::rename_season,
        handlers::archive_season,
        handlers::create_block,
        handlers::get_block,
        handlers::get_block_audit,
        handlers::get_audit_history,
        handlers::invite_member,
        handlers::accept_invitation,
        handlers::grant_role,
        handlers::remove_member,
        handlers::leave_block,
        handlers::list_members,
        handlers::get_member,
        handlers::list_blocks,
        handlers::update_block_time_span,
        handlers::create_episode,
        handlers::get_episode,
        handlers::list_episodes,
        handlers::rename_episode,
        handlers::create_scene,
        handlers::get_scene,
        handlers::list_scenes,
        handlers::update_scene_details,
        handlers::assign_scene_character,
        handlers::remove_scene_character,
        handlers::add_scene_outfit_beat,
        handlers::update_scene_outfit_beat,
        handlers::remove_scene_outfit_beat,
        handlers::clear_scene_outfit_beats,
        handlers::create_shooting_day,
        handlers::list_shooting_days,
        handlers::get_shooting_day,
        handlers::update_shooting_day,
        handlers::archive_shooting_day,
        handlers::link_shooting_day_into,
        handlers::schedule_scene_on_shooting_day,
        handlers::unschedule_scene_from_shooting_day,
        handlers::create_character,
        handlers::get_character,
        handlers::get_character_appearances,
        handlers::list_characters,
        handlers::update_measurements,
        handlers::update_contact_info,
        handlers::update_character_category,
        handlers::create_piece,
        handlers::get_piece,
        handlers::list_pieces,
        handlers::rename_piece,
        handlers::update_piece_notes,
        handlers::add_piece_detail,
        handlers::update_piece_detail,
        handlers::remove_piece_detail,
        handlers::set_piece_category,
        handlers::add_piece_to_season,
        handlers::remove_piece_from_season,
        handlers::create_costume_category,
        handlers::list_costume_categories,
        handlers::update_costume_category,
        handlers::archive_costume_category,
        handlers::upload_piece_photo,
        handlers::get_piece_photo_bytes,
        handlers::delete_piece_photo,
        handlers::create_outfit,
        handlers::create_outfit_variant,
        handlers::get_outfit,
        handlers::list_character_outfits,
        handlers::rename_outfit,
        handlers::update_outfit_notes,
        handlers::add_outfit_piece,
        handlers::remove_outfit_piece,
        handlers::upload_outfit_photo,
        handlers::get_outfit_photo_bytes,
        handlers::delete_outfit_photo,
        handlers::dispo_report_pdf,
        handlers::shoot_day_report_pdf,
        handlers::planned_vs_actual_report_pdf,
        handlers::manual_archive_reports,
        // Aggregated Soll-Ist reports (issue #571): JSON + PDF twins for the
        // season- and episode-scoped surfaces.
        handlers::season_soll_ist_report,
        handlers::episode_soll_ist_report,
        handlers::season_soll_ist_report_pdf,
        handlers::episode_soll_ist_report_pdf,
        handlers::create_credential,
        handlers::list_ai_providers,
        handlers::list_ai_models,
        handlers::list_ai_decision_models,
        handlers::list_ai_image_models,
        handlers::list_ai_vision_models,
        handlers::ai_provider_health::get_ai_provider_health,
        handlers::get_ai_import_defaults,
        handlers::create_ai_config,
        handlers::get_ai_config,
        handlers::list_ai_configs,
        handlers::update_ai_config,
        handlers::revoke_ai_config,
        handlers::get_projector_health,
        handlers::upload_ai_script,
        handlers::upload_ai_schedule,
        handlers::list_ai_import_jobs,
        handlers::get_ai_import_job,
        handlers::stream_ai_import_job_events,
        handlers::stream_ai_import_apply_events,
        handlers::delete_ai_import_job,
        handlers::get_ai_import_preview,
        handlers::apply_ai_import,
        handlers::put_ai_import_job_target,
        handlers::create_gdrive_credential,
        handlers::rotate_gdrive_credential,
        handlers::get_settings,
        handlers::revoke_settings,
        // SceneShoot execution (Soll/Ist day board) — issue #333.
        handlers::plan_scene_shoot,
        handlers::replan_scene_shoot,
        handlers::get_scene_shoot,
        handlers::list_scene_shoots,
        handlers::start_scene_shoot,
        handlers::set_actual_order,
        handlers::finish_scene_shoot,
        handlers::skip_scene_shoot,
        // SceneShoot notes
        handlers::add_scene_shoot_note,
        handlers::update_scene_shoot_note,
        handlers::remove_scene_shoot_note,
        // Continuity photos
        handlers::link_continuity_photo,
        handlers::list_continuity_photos,
        handlers::unlink_continuity_photo,
        // ShootingDay lifecycle
        handlers::wrap_shooting_day,
        // JSON report routes (non-PDF twins of the PDF report endpoints)
        handlers::dispo_report,
        handlers::shoot_day_report,
        handlers::soll_ist_report,
    ),
    components(schemas(
        handlers::IdVersionResponse,
        crate::meta::MetaVersionsResponse,
        crate::me::MyCapabilitiesResponse,
        crate::problems::ProblemDetails,
        handlers::ManualArchiveResponse,
        handlers::ManualArchiveJobResult,
        handlers::CreateSceneRequest,
        handlers::CreateCharacterRequest,
        handlers::CreatePieceRequest,
        handlers::CreateSeasonRequest,
        handlers::CreateBlockRequest,
        handlers::CreateEpisodeRequest,
        handlers::UpdateSceneDetailsRequest,
        handlers::UpdateMeasurementsRequest,
        handlers::UpdateContactInfoRequest,
        handlers::UpdatePieceNotesRequest,
        handlers::RenameSeasonRequest,
        handlers::RenameEpisodeRequest,
        handlers::UpdateBlockTimeSpanRequest,
        handlers::VersionRequest,
        handlers::AssignCharacterRequest,
        handlers::RenamePieceRequest,
        handlers::AddSceneOutfitBeatRequest,
        handlers::UpdateSceneOutfitBeatRequest,
        handlers::PhotoBytesQuery,
        breakdown_core::scene::views::SceneView,
        breakdown_core::character::views::CharacterView,
        breakdown_core::character::views::CharacterAppearanceView,
        breakdown_core::character::views::AppearanceOutfitView,
        breakdown_core::character::category::CharacterCategory,
        breakdown_core::piece::views::PieceView,
        breakdown_core::piece::views::PieceDetailView,
        breakdown_core::piece::views::PiecePhotoView,
        breakdown_core::season::views::SeasonView,
        breakdown_core::block::views::BlockView,
        breakdown_core::audit::views::AuditEntry,
        handlers::InviteMemberRequest,
        handlers::GrantRoleRequest,
        handlers::CreateCostumeCategoryRequest,
        handlers::UpdateCostumeCategoryRequest,
        handlers::AddPieceDetailRequest,
        handlers::UpdatePieceDetailRequest,
        handlers::PieceDetailRequest,
        handlers::SetPieceCategoryRequest,
        handlers::CreateOutfitRequest,
        handlers::CreateOutfitVariantRequest,
        handlers::RenameOutfitRequest,
        handlers::UpdateOutfitNotesRequest,
        handlers::AddOutfitPieceRequest,
        breakdown_core::outfit::views::OutfitView,
        breakdown_core::outfit::views::OutfitPieceView,
        handlers::CreateShootingDayRequest,
        handlers::UpdateShootingDayRequest,
        handlers::CreateCredentialRequest,
        handlers::GDriveCredentialRequest,
        handlers::GDriveCredentialUpdateRequest,
        handlers::CreateAiConfigRequest,
        handlers::UpdateAiConfigRequest,
        handlers::RevokeAiConfigRequest,
        handlers::AiProviderHealthView,
        handlers::AiProviderBreakerView,
        handlers::AiProviderBudgetView,
        breakdown_core::ai::AccountProbeStatus,
        breakdown_core::ai::ProviderBreakerState,
        handlers::AiImportJobResponse,
        breakdown_core::ai::AiImportProgress,
        breakdown_core::ai::AiImportStage,
        handlers::ApplyAiImportRequest,
        breakdown_core::ai::ApplyImportSummary,
        breakdown_core::ai::ApplyRunAccepted,
        breakdown_core::ai::ApplyRunOutcome,
        // The SSE apply frame (issue #899 review): published so the frame is a
        // typed contract the generated clients decode instead of a hand-written
        // map of keys. The route has no JSON body to derive it from, which is
        // why the frame is registered directly.
        breakdown_core::ai::ApplyProgressFrame,
        breakdown_core::ai::ApplyState,
        breakdown_core::ai::ApplyProgress,
        breakdown_core::ai::ApplyStage,
        breakdown_core::ai::AiImportJob,
        breakdown_core::ai::AiImportTargetRequest,
        breakdown_core::ai::AiImportAttempt,
        crate::health::HealthReport,
        crate::health::HealthEntry,
        crate::health::HealthStatus,
        breakdown_core::ai::AiConfigView,
        breakdown_core::ai::LlmProvider,
        breakdown_core::ai::ModelInfo,
        breakdown_core::settings::views::SettingsView,
        breakdown_core::settings::views::CredentialBindingState,
        handlers::ScheduleSceneRequest,
        handlers::SeasonMembershipDto,
        handlers::SeriesMembershipDto,
        breakdown_core::membership::views::MembershipView,
        breakdown_core::membership::Role,
        breakdown_core::membership::views::MembershipStateKind,
        breakdown_core::episode::views::EpisodeView,
        breakdown_core::scene::events::SceneDetails,
        breakdown_core::character::events::CharacterMeasurements,
        breakdown_core::character::events::ContactInfo,
        breakdown_core::costume_category::views::CostumeCategoryView,
        breakdown_core::shared::AggregateVersion,
        breakdown_core::shared::EpisodeId,
        breakdown_core::shared::SeasonId,
        breakdown_core::shared::ProjectId,
        breakdown_core::shared::BlockId,
        breakdown_core::shared::ShootingDayId,
        breakdown_core::shared::LexicalSortKey,
        breakdown_core::shared::PhotoId,
        breakdown_core::shared::PhotoVariant,
        breakdown_core::shared::VariantStatus,
        breakdown_core::photo::views::PhotoView,
        breakdown_core::photo::views::PhotoVariantView,
        breakdown_core::shooting_day::views::ShootingDayView,
        breakdown_core::shooting_day::events::ShootingDaySource,
        breakdown_core::scene::events::SceneSource,
        // SceneShoot DTOs (issue #333): command payloads and read models.
        handlers::PlanSceneShootRequest,
        handlers::ReplanSceneShootRequest,
        handlers::StartSceneShootRequest,
        handlers::SetActualOrderRequest,
        handlers::FinishSceneShootRequest,
        handlers::SkipSceneShootRequest,
        handlers::AddNoteRequest,
        handlers::UpdateNoteRequest,
        handlers::LinkContinuityPhotoRequest,
        handlers::WrapShootingDayRequest,
        breakdown_core::shared::SceneShootId,
        breakdown_core::shared::SceneShootStatus,
        breakdown_core::scene_shoot::views::SceneShootView,
        breakdown_core::scene_shoot::views::SerializedNote,
        breakdown_core::scene_shoot::views::DispoRow,
        breakdown_core::scene_shoot::views::ShootDayRow,
        breakdown_core::scene_shoot::views::SollIstDiffRow,
        breakdown_core::scene_shoot::views::SollIstReport,
        // Aggregated Soll-Ist reports (issue #571).
        breakdown_core::scene_shoot::views::AggregateSollIstDiffRow,
        breakdown_core::scene_shoot::views::AggregateSollIstReport,
        // Ops surface DTOs (issue #409): projector health snapshot.
        breakdown_core::ops::DeadLetterEntry,
        breakdown_core::ops::CheckpointProgress,
        breakdown_core::ops::ProjectorHealthSnapshot,
    )),
    tags(
        (name = "Seasons", description = "Production hierarchy: Series > Season"),
        (name = "Blocks", description = "Production hierarchy: Season > Block"),
        (name = "Episodes", description = "Production hierarchy: Season > Episode"),
        (name = "Scenes", description = "Scene read/write endpoints (scoped to an Episode)"),
        (name = "Characters", description = "Character read/write endpoints (scoped to a Season)"),
        (name = "Pieces", description = "Wardrobe fundus: garment read/write endpoints (season repertoire, no character binding)"),
        (name = "Outfits", description = "Character looks: outfits composed from 0..n pieces"),
        (name = "Photos", description = "Piece and outfit photo upload/download/delete endpoints"),
    )
)]
pub struct ApiDoc;

/// Build the OpenAPI document for the served wire contract (ADR-021 D1).
///
/// `info.version` is the API path version string (`"v1"`) and every
/// documented path is prefixed with the `/v1` context path, so the generated
/// spec always matches the mounted routes exactly. utoipa 5.5's `#[openapi]`
/// derive has no global `context_path`, so the prefix is applied here once
/// (single source of truth shared by the Swagger UI and the route-coverage
/// tests).
pub fn api_doc() -> utoipa::openapi::OpenApi {
    let mut doc = ApiDoc::openapi();
    doc.info.version = "v1".to_string();
    doc.info.title = "Breakdown RS API".to_string();
    doc.info.description = Some(
        "Wardrobe and production scheduling API for Breakdown RS (ADR-006). Routes are mounted \
         under the /v1 path prefix; the path version is bumped only on a \
         breaking wire change (ADR-021).\n\
         Error contract (ADR-031): every error response (status ≥ 400) is an \
         RFC 9457 `application/problem+json` document carrying a stable \
         `code` (`{context}.{reason}` kebab-case) and a `trace_id` extension. \
         The full code registry is exposed under `x-code-registry`; per-code \
         documentation lives at `docs/errors/`."
            .to_string(),
    );
    // Prefix every documented path with the /v1 context path (ADR-021 D1).
    doc.paths.paths = doc
        .paths
        .paths
        .into_iter()
        .map(|(path, item)| (format!("/v1{path}"), item))
        .collect();

    // ADR-031 D1: every documented error response must carry the RFC 9457
    // media type. utoipa emits `application/json` for `body = ProblemDetails`;
    // we rewrite the media type centrally so the spec matches the wire
    // contract (single source of truth — no per-handler annotation drift).
    use utoipa::openapi::RefOr;
    for path_item in doc.paths.paths.values_mut() {
        for operation in [
            path_item.get.as_mut(),
            path_item.put.as_mut(),
            path_item.post.as_mut(),
            path_item.delete.as_mut(),
            path_item.options.as_mut(),
            path_item.head.as_mut(),
            path_item.patch.as_mut(),
            path_item.trace.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            for response in operation.responses.responses.values_mut() {
                let RefOr::T(response) = response else {
                    continue;
                };
                // utoipa 6: the media-type map holds `RefOr<Content>` (a `$ref`
                // may point at a reusable Content object). Only the inline
                // variant (`RefOr::T`) exposes `schema`; a `$ref` entry is
                // opaque here and keeps its declared media type.
                let mut renamed: indexmap::IndexMap<String, RefOr<utoipa::openapi::Content>> =
                    indexmap::IndexMap::new();
                for (media_type, content) in std::mem::take(&mut response.content) {
                    let is_problem = matches!(
                        &content,
                        RefOr::T(utoipa::openapi::Content {
                            schema: Some(RefOr::Ref(reference)),
                            ..
                        }) if reference.ref_location.ends_with("/ProblemDetails")
                    );
                    let key = if is_problem {
                        "application/problem+json".to_string()
                    } else {
                        media_type
                    };
                    renamed.insert(key, content);
                }
                response.content = renamed;
            }
        }
    }

    // Registry-woven docs (ADR-031 D2): the code registry is published as a
    // machine-readable extension so clients and tooling can validate codes
    // against the spec without scraping docs pages.
    doc.extensions.get_or_insert_default().insert(
        "x-code-registry".to_string(),
        serde_json::json!(
            breakdown_core::error_registry::PROBLEM_CODES
                .iter()
                .map(|entry| {
                    serde_json::json!({
                        "code": entry.code,
                        "status": entry.status,
                        "title": entry.title,
                        "type": entry.type_uri(),
                        "extensions": entry.extensions,
                    })
                })
                .collect::<Vec<_>>()
        ),
    );

    doc
}
