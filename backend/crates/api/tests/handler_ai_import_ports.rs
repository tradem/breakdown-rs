// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Handler tests proving the AI import dependencies are reachable through the
//! generic `Ports` seam (issue #176).
//!
//! Before this change the AI import handlers were hard-wired to
//! `AppState<ProductionPorts>`, so every AI route was untestable without a
//! PostgreSQL-backed queue/mapping adapter. These tests drive the handlers
//! with `FakePorts` only — no container, no database.

// Test code: the workspace denies `clippy::expect_used`; assertions on
// handler `Result` returns use `.expect()`/`.expect_err()` with explicit
// messages. The allow list is kept minimal.
// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: space-bunny-free (opencode-go)

#![allow(
    clippy::expect_used,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

use api::auth::{AuthState, CurrentUser, auth_middleware};
use api::handlers::{
    AiImportJobResponse, ApplyAiImportRequest, ApplyEpisodeGroupRequest, ApplyShootingDayRequest,
    CreateAiConfigRequest, ListParams, RevokeAiConfigRequest, UpdateAiConfigRequest,
    apply_ai_import, create_ai_config, delete_ai_import_job, get_ai_config, get_ai_import_job,
    get_ai_import_preview, list_ai_configs, list_ai_import_jobs, put_ai_import_job_target,
    revoke_ai_config, update_ai_config, upload_ai_schedule, upload_ai_script,
};
use api::problems::Json; // test-only alias for the wrapper extractor (ADR-031)
use api::problems::{Path, Query};
use api::state::AppState;
use axum::Router;
use axum::body::Body as AxumBody;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::routing::post;
use breakdown_core::ai::{
    AiConfigView, AiImportJob, AiImportJobId, AiImportMappingRepository, AiImportPreviewResponse,
    AiImportQueue, AiPreviewPayload, ApplyMapping, ApplyMappingDecision, CostDisplayPreference,
    DocumentKind, DraftEpisode, DraftScene, DraftShootingDay, EpisodeTarget, JobStatus,
    LlmProvider, MergedPreview, OutfitDecision, ScriptContext, ShootingSchedule, SourceFormat,
    TelemetryApplyState, Uncertainty, UncertaintyAcknowledgement, UncertaintyKind,
};
use breakdown_core::ai::{AiDocumentStore, AiPreviewStore};
use breakdown_core::ai::{AiImportTarget, AiImportTargetRequest};
use breakdown_core::block::BlockView;
use breakdown_core::episode::views::EpisodeView;
use breakdown_core::membership::{MembershipRepository, Role};
use breakdown_core::scene::views::SceneView;
use breakdown_core::season::views::SeasonView;
use breakdown_core::shared::{AggregateVersion, BlockId, EpisodeId, ProjectId, SeasonId, UserId};
use common::{FakePorts, run_dispatched_apply};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common;

const TEST_SUB: &str = "ai-ports-test-user";

fn user() -> CurrentUser {
    CurrentUser::dummy(TEST_SUB)
}

fn state(ports: FakePorts) -> AppState<FakePorts> {
    AppState::with_ai_import(
        ports,
        /*ai_import_enabled=*/ true,
        /*max_document_bytes=*/ 4096,
        Vec::new(),
    )
}

/// Seed `block_id` into the block repo with a fresh season and grant the test
/// user an active piece-dept role in that season, so the AI block/job gates
/// (`authorize_ai_block`, `authorize_ai_job`) resolve allow from seeded rows
/// (issue #348).
async fn seed_ai_block_access(ports: &FakePorts, block_id: BlockId) -> SeasonId {
    let season_id = SeasonId::new();
    let project_id = ProjectId::new();
    ports.block_repo.blocks.lock().await.insert(
        block_id.0,
        BlockView {
            id: block_id.0,
            season_id,
            project_id,
            number: 1,
            start_date: None,
            end_date: None,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    // Issue #771: the upload snapshots the target from the block's season, so
    // the season row must exist with a DISTINCT number — a stub `number: 1`
    // could not tell a real lookup from a fabricated one.
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id,
            number: 7,
            title: Some("Target season".to_owned()),
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    ports
        .membership_repo
        .seed_active(
            block_id,
            UserId::from_sub(TEST_SUB),
            Role::CostumeDesigner,
            season_id,
            project_id,
        )
        .await;
    season_id
}

/// A PDF upload request carrying the `X-Active-Block` header the AI gate
/// requires.
fn pdf_headers(block_id: BlockId) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/pdf"));
    headers.insert(
        "x-active-block",
        HeaderValue::from_str(&block_id.0.to_string()).expect("uuid is a valid header value"),
    );
    headers
}

/// A PDF upload request carrying the document's display name (issue #763) —
/// percent-encoded UTF-8, exactly as the Flutter client sends it.
fn pdf_headers_with_name(block_id: BlockId, encoded_name: &str) -> HeaderMap {
    let mut headers = pdf_headers(block_id);
    headers.insert(
        "x-document-filename",
        HeaderValue::from_str(encoded_name).expect("a percent-encoded name is header-safe"),
    );
    headers
}

/// A schedule upload request with the given Content-Type. The schedule
/// handler accepts `text/csv`, `application/pdf` and `text/plain`.
fn schedule_headers(content_type: &'static str, block_id: BlockId) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static(content_type));
    headers.insert(
        "x-active-block",
        HeaderValue::from_str(&block_id.0.to_string()).expect("uuid is a valid header value"),
    );
    headers
}

fn succeeded_job(preview_handle: &str) -> AiImportJob {
    let now = Timestamp::now();
    AiImportJob {
        // Issue #871: pre-#871 row — no provider snapshot, no hold.
        provider: None,
        model: None,
        provider_hold: None,
        id: AiImportJobId::new(),
        user_id: UserId::from_sub(TEST_SUB),
        document_kind: DocumentKind::Script,
        source_format: breakdown_core::ai::SourceFormat::Pdf,
        block_id: None,
        dedup_key: "test|script|digest".to_owned(),
        document_digest: "digest".to_owned(),
        source_handle: "ai-source/test".to_owned(),
        status: JobStatus::Succeeded,
        preview_handle: Some(preview_handle.to_owned()),
        last_error: None,
        retries: 0,
        progress: None,
        next_attempt_at: None,
        attempts: Vec::new(),
        max_retries: 5,
        created_at: now,
        updated_at: now,
        telemetry: None,
        cost: None,
        source_file_name: None,
        target: None,
        applied_episodes: Vec::new(),
        // No Decision Model outcome recorded by a test fixture (issue #767).
        decision_telemetry: None,
        apply_progress: None,
        applied: false,
        // Issue #899: no durable apply slot on this literal.
        apply_state: breakdown_core::ai::ApplyState::Idle,
        apply_run_id: None,
        apply_result: None,
    }
}

/// Issue #763: the upload captures the picked document's own name from the
/// percent-encoded `X-Document-Filename` header, so the jobs list can show
/// which document a row belongs to. Nothing else about the raw-body contract
/// moves — same path, same declared media type, same bytes.
#[tokio::test]
async fn upload_ai_script_persists_the_percent_encoded_file_name() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        // "Erlösung Skript.pdf" — the umlaut is percent-encoded UTF-8, because
        // an HTTP header value is ASCII.
        pdf_headers_with_name(block_id, "Erl%C3%B6sung%20Skript.pdf"),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (status, Json(job_id)) = result.expect("authorized PDF upload should be accepted");
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(
        job.source_file_name.as_deref(),
        Some("Erlösung Skript.pdf"),
        "the decoded name must survive verbatim"
    );
}

/// Issue #763 (CodeRabbit review): the schedule route reads the same header —
/// it hands its own `HeaderMap` to the shared enqueue helper, so a regression
/// that dropped the forwarding would otherwise pass the suite.
#[tokio::test]
async fn upload_ai_schedule_persists_the_percent_encoded_file_name() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;

    let mut headers = schedule_headers("text/csv", block_id);
    headers.insert(
        "x-document-filename",
        HeaderValue::from_static("Drehplan%20299%20Erl%C3%B6sung.csv"),
    );

    let result = upload_ai_schedule::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"day,scene\n1,12")),
    )
    .await;

    let (status, Json(job_id)) = result.expect("authorized schedule upload should be accepted");
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(
        job.source_file_name.as_deref(),
        Some("Drehplan 299 Erlösung.csv"),
    );
}

/// Issue #771: an upload that declares its target season snapshots the target
/// (season + both production-global numbers) on the job, so a finished import
/// is attributable to the season the user saw before dispatching. The numbers
/// come from the read models — the season row seeds `number: 7`, so a
/// fabricated `1` fails the assertion.
#[tokio::test]
async fn upload_ai_script_snapshots_the_declared_target() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    let season_id = seed_ai_block_access(&ports, block_id).await;

    let mut headers = pdf_headers(block_id);
    headers.insert(
        "x-declared-season",
        HeaderValue::from_str(&season_id.0.to_string()).expect("uuid is a valid header value"),
    );

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (status, Json(job_id)) = result.expect("a matching declared season must be accepted");
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(
        job.target,
        Some(AiImportTarget {
            season_id,
            season_number: 7,
            block_number: Some(1),
        }),
        "the snapshot must name the resolved target, never a fabricated one"
    );
    // The authoritative write target is unchanged and still the header block.
    assert_eq!(job.block_id, Some(block_id));
}

/// Issue #771: a declared season that does not own the active block is refused
/// with the registered 409 BEFORE any document is stored or a job row exists —
/// the whole point of the backstop. The header stays authoritative; the
/// declaration is what makes a contradiction visible.
#[tokio::test]
async fn upload_ai_script_refuses_a_declared_season_of_another_season() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let store = ports.ai_payload_store.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    // A season that does not own the header block.
    let foreign_season = SeasonId::new();

    let mut headers = pdf_headers(block_id);
    headers.insert(
        "x-declared-season",
        HeaderValue::from_str(&foreign_season.0.to_string()).expect("uuid is a valid header value"),
    );

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("a contradictory declared season must be refused")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.scope-mismatch");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
    assert!(
        queue.jobs.lock().await.is_empty(),
        "a refused upload must not leave a job row behind"
    );
    // The refusal is only honest if the bytes were never written: a future
    // change that stored the document BEFORE the declared-season check would
    // still pass the row assertion, while leaking one document per rejected
    // upload.
    assert_eq!(
        store.handle_count_for_test().await,
        0,
        "a refused upload must not store its source document"
    );
}

/// Issue #771 (degradation rule): the declaration is advisory metadata, so an
/// unparsable value must not block an import the header already authorized —
/// same discipline as `X-Document-Filename`. Only a well-formed contradiction
/// is refused.
#[tokio::test]
async fn upload_ai_script_ignores_an_unparsable_declared_season() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;

    let mut headers = pdf_headers(block_id);
    headers.insert("x-declared-season", HeaderValue::from_static("not-a-uuid"));

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (status, Json(_)) = result.expect("an unparsable declaration must not block the upload");
    assert_eq!(status, StatusCode::ACCEPTED);
}

/// Seed a season in which the test user holds an ACTIVE piece-dept role,
/// WITHOUT seeding a block: the scope of a block-less upload (issue #829).
///
/// The season number is 7 (distinct from the stub `1`) so a test can tell a
/// resolved number from a fabricated one, exactly like `seed_ai_block_access`.
async fn seed_ai_season_access(ports: &FakePorts, season_id: SeasonId) -> ProjectId {
    let project_id = ProjectId::new();
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id,
            number: 7,
            title: Some("Target season".to_owned()),
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    // The season policy resolves the role from the membership rows, so the
    // synthetic block id is irrelevant here — this path has no block at all.
    ports
        .membership_repo
        .seed_active(
            BlockId::from_uuid(Uuid::now_v7()),
            UserId::from_sub(TEST_SUB),
            Role::CostumeDesigner,
            season_id,
            project_id,
        )
        .await;
    project_id
}

/// Seed a season in which the test user holds an ACTIVE piece-dept role at
/// **project scope only** (openspec change `project-scoped-membership`).
///
/// This is the case that could not be expressed before: no block membership at
/// all, just a `projection_project_membership` grant on the season's project —
/// exactly the state `BootstrapProjectOwner` puts a season creator in. The
/// block scope must MISS here, so the authorization can only come from the
/// project fallback.
async fn seed_ai_project_role_access(ports: &FakePorts, season_id: SeasonId) -> ProjectId {
    let project_id = ProjectId::new();
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id,
            number: 7,
            title: Some("Target season".to_owned()),
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    // The season → project attribution the project fallback resolves THROUGH
    // (never from the request): the fake mirrors `projection_season`.
    ports
        .membership_repo
        .season_projects
        .lock()
        .await
        .insert(season_id.0, project_id);
    // No block row, no block membership — only the project-scoped grant.
    ports
        .membership_repo
        .seed_project_role(
            project_id,
            UserId::from_sub(TEST_SUB),
            Role::CostumeDesigner,
        )
        .await;
    project_id
}

/// `project-scoped-membership` 3.4: the block-less script upload is accepted
/// for a caller who holds a **project-scoped** costume role on the declared
/// season's project, and the resulting job has no block (`827`/`829` derive it
/// from the script later).
///
/// This is the regression the whole change exists for: before it, the season
/// predicate joined `projection_block`, so a season with no block had no roles
/// and this upload answered `403 ai-import.forbidden` even for the production's
/// costume designer.
#[tokio::test]
async fn upload_ai_script_authorizes_a_block_less_season_through_a_project_role() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let season_id = SeasonId::new();
    seed_ai_project_role_access(&ports, season_id).await;

    // Proof that the block scope alone would have refused: the season-scoped
    // predicate still misses (there is no block), while the effective
    // resolution finds the project grant.
    assert!(
        !ports
            .membership_repo
            .has_active_costume_role_in_season(season_id, UserId::from_sub(TEST_SUB))
            .await
            .expect("the block-scope predicate must not error"),
        "the block scope must miss — otherwise this test proves nothing"
    );
    assert_eq!(
        ports
            .membership_repo
            .effective_costume_role_in_season(season_id, UserId::from_sub(TEST_SUB))
            .await
            .expect("the effective resolution must not error"),
        Some(Role::CostumeDesigner),
        "the project-scoped grant must resolve through the season's project"
    );

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers_with_declared_season(season_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (status, Json(job_id)) = result.expect("a project-scoped role must authorize the upload");
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(
        job.block_id, None,
        "the job stays block-less; the target block is derived from the script"
    );
    assert_eq!(
        job.target,
        Some(AiImportTarget {
            season_id,
            season_number: 7,
            block_number: None,
        }),
        "the snapshot names the season of the authorizing project, no block"
    );
}

/// `project-scoped-membership` 3.5: no widening. A caller with **no** role in
/// either scope still gets `403 ai-import.forbidden` on the same block-less
/// upload — the project fallback only ever *adds* the explicit grant. A grant on
/// a FOREIGN project must not help either: the project is resolved from the
/// season, never from the request.
#[tokio::test]
async fn upload_ai_script_refuses_a_block_less_season_without_any_role() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let store = ports.ai_payload_store.clone();
    let season_id = SeasonId::new();
    let project_id = ProjectId::new();
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id,
            number: 7,
            title: None,
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    ports
        .membership_repo
        .season_projects
        .lock()
        .await
        .insert(season_id.0, project_id);
    // The only grant the caller holds is on a different project.
    ports
        .membership_repo
        .seed_project_role(
            ProjectId::new(),
            UserId::from_sub(TEST_SUB),
            Role::CostumeDesigner,
        )
        .await;

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers_with_declared_season(season_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("a caller without a role in either scope must be refused")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
    assert!(
        queue.jobs.lock().await.is_empty(),
        "a refused upload must not leave a job row behind"
    );
    assert_eq!(
        store.handle_count_for_test().await,
        0,
        "a refused upload must not store its source document"
    );
}

/// A PDF upload request that declares ONLY its season — no `X-Active-Block`
/// (issue #829). This is the shape a client sends when it imports "blind" and
/// attaches the target block afterwards.
fn pdf_headers_with_declared_season(season_id: SeasonId) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/pdf"));
    headers.insert(
        "x-declared-season",
        HeaderValue::from_str(&season_id.0.to_string()).expect("uuid is a valid header value"),
    );
    headers
}

/// Issue #829: an upload that names only its season starts a block-less job.
/// The authorization scope is the declared season (the same season predicate the
/// block path evaluates), and the stored target names the season with NO block
/// number — never a fabricated one.
#[tokio::test]
async fn upload_ai_script_without_a_block_starts_a_block_less_job() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers_with_declared_season(season_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (status, Json(job_id)) = result.expect("a season-scoped upload must be accepted");
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(
        job.block_id, None,
        "a block-less upload must not invent a block; the target is attached later"
    );
    assert_eq!(
        job.target,
        Some(AiImportTarget {
            season_id,
            season_number: 7,
            block_number: None,
        }),
        "the snapshot names the declared season and no block"
    );
}

/// Issue #829: with no `X-Active-Block` there is no other scope, so the
/// declaration becomes mandatory — an upload with neither header is a client
/// bug answered before anything is stored.
#[tokio::test]
async fn upload_ai_script_without_any_target_header_is_refused() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let store = ports.ai_payload_store.clone();

    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/pdf"));

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("an upload with neither header must be refused")
    .into_problem();

    assert_eq!(problem.status, StatusCode::BAD_REQUEST.as_u16());
    assert!(
        queue.jobs.lock().await.is_empty(),
        "a refused upload must not leave a job row behind"
    );
    assert_eq!(
        store.handle_count_for_test().await,
        0,
        "a refused upload must not store its source document"
    );
}

/// Issue #829: a blank declaration is the same client bug as a missing one —
/// with no block there is nothing left to degrade to (unlike the advisory
/// degradation the same header gets on the block path).
#[tokio::test]
async fn upload_ai_script_refuses_a_blank_declared_season() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();

    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/pdf"));
    headers.insert("x-declared-season", HeaderValue::from_static("   "));

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("a blank declared season cannot scope an upload")
    .into_problem();

    assert_eq!(problem.status, StatusCode::BAD_REQUEST.as_u16());
    assert!(queue.jobs.lock().await.is_empty());
}

/// Issue #829: the block-less path is season-authorized exactly like the block
/// path — a caller without the costume-dept role in the declared season is
/// refused before a document is stored, so the missing block is not a way in.
#[tokio::test]
async fn upload_ai_script_refuses_a_declared_season_without_a_role() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let store = ports.ai_payload_store.clone();
    // A season that exists but carries no membership for the caller.
    let season_id = SeasonId::new();
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id: ProjectId::new(),
            number: 7,
            title: None,
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers_with_declared_season(season_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("a season without a costume role must not authorize an import")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
    assert!(
        queue.jobs.lock().await.is_empty(),
        "a refused upload must not leave a job row behind"
    );
    assert_eq!(
        store.handle_count_for_test().await,
        0,
        "a refused upload must not store its source document"
    );
}

/// Issue #829: an unknown declared season answers the established season
/// not-found surface — never a fabricated scope, and never a stored document.
#[tokio::test]
async fn upload_ai_script_refuses_an_unknown_declared_season() {
    let mut ports = FakePorts::default();
    // The fake answers a stub season for any id unless this is cleared, which
    // would turn the 404 case into the 403 (no role) one.
    ports.season_repo.season_exists = false;
    let queue = ports.ai_import_queue.clone();
    let store = ports.ai_payload_store.clone();
    let unknown_season = SeasonId::new();

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers_with_declared_season(unknown_season),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("an unknown season cannot scope an import")
    .into_problem();

    assert_eq!(problem.status, StatusCode::NOT_FOUND.as_u16());
    assert_eq!(problem.code, "season.not-found");
    assert!(queue.jobs.lock().await.is_empty());
    assert_eq!(store.handle_count_for_test().await, 0);
}

/// Issue #829 (CodeRabbit review): a header that is PRESENT must never degrade
/// into the block-less arm. An unreadable or unparsable `X-Active-Block` is a
/// client bug and answers `400` — only a genuinely absent header may fall
/// through to the declared-season scope, so a request that meant to name a block
/// can never be turned into a different kind of import.
#[tokio::test]
async fn upload_ai_script_refuses_a_malformed_active_block_header() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;

    let mut headers = pdf_headers_with_declared_season(season_id);
    headers.insert("x-active-block", HeaderValue::from_static("not-a-uuid"));

    let problem = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        headers,
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect_err("a present but unparsable block header must not become a block-less upload")
    .into_problem();

    assert_eq!(problem.status, StatusCode::BAD_REQUEST.as_u16());
    assert!(
        queue.jobs.lock().await.is_empty(),
        "a refused upload must not leave a job row behind"
    );
}

/// Issue #763: an upload without the header stores `NULL` — an honest absence,
/// never a fabricated name and never the opaque `source_handle`.
#[tokio::test]
async fn upload_ai_script_without_a_file_name_stays_absent() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (_, Json(job_id)) = result.expect("authorized PDF upload should be accepted");
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(job.source_file_name, None);
}

/// Issue #763: a hostile or malformed name is sanitized at the edge — a path
/// never survives, control characters never round-trip, and a name that cannot
/// be decoded degrades to "no name" rather than an error. A display field must
/// never be able to block an upload.
#[tokio::test]
async fn upload_ai_script_sanitizes_a_hostile_file_name() {
    for (encoded, expected) in [
        // A path with a forged newline: only the basename survives.
        ("..%2F..%2Fetc%2Fpasswd%0A", Some("passwd")),
        // A CRLF header-injection attempt cannot produce a second line.
        ("a.pdf%0D%0AX-Injected%3A%201", Some("a.pdfX-Injected: 1")),
        // Invalid UTF-8 percent sequences: nothing decodable, so no name.
        ("%C3%28.pdf", None),
        // Percent-decodes to whitespace only: no name.
        ("%20%20%20", None),
        // A malformed escape is not a name either: `percent_decode_str` would
        // otherwise pass `%GG` through literally and the job would store it.
        ("script%GG.pdf", None),
        // A trailing bare `%` is equally malformed.
        ("script.pdf%", None),
    ] {
        let ports = FakePorts::default();
        let queue = ports.ai_import_queue.clone();
        let block_id = BlockId::from_uuid(Uuid::now_v7());
        seed_ai_block_access(&ports, block_id).await;

        let result = upload_ai_script::<FakePorts>(
            State(state(ports)),
            user(),
            pdf_headers_with_name(block_id, encoded),
            api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
        )
        .await;

        let (status, Json(job_id)) = result.expect("a weird name must not fail the upload");
        assert_eq!(status, StatusCode::ACCEPTED, "{encoded}");
        let job = queue
            .get(job_id)
            .await
            .expect("queue read should succeed")
            .expect("enqueued job should be retrievable");
        assert_eq!(job.source_file_name.as_deref(), expected, "{encoded}");
    }
}

/// Issue #763: a duplicate re-upload returns the EXISTING job, whose name is
/// untouched — the row the user already knows keeps its identity (the Postgres
/// adapter's `ON CONFLICT` only echoes `dedup_key`). The 200 duplicate path and
/// its content-type contract are otherwise unchanged.
#[tokio::test]
async fn upload_ai_script_duplicate_keeps_the_first_file_name() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;

    let first = upload_ai_script::<FakePorts>(
        State(state(ports.clone())),
        user(),
        pdf_headers_with_name(block_id, "Erstes%20Skript.pdf"),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect("first upload should be accepted");
    let (_, Json(first_id)) = first;

    let second = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers_with_name(block_id, "Zweites%20Skript.pdf"),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await
    .expect("the duplicate re-upload is a 200, not an error");
    let (status, Json(second_id)) = second;
    assert_eq!(status, StatusCode::OK, "one dedup hit is a 200");
    assert_eq!(second_id, first_id);

    let job = queue
        .get(first_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(
        job.source_file_name.as_deref(),
        Some("Erstes Skript.pdf"),
        "the existing row keeps the name it was created with"
    );
}

#[tokio::test]
async fn upload_ai_script_enqueues_through_the_ports_seam() {
    let ports = FakePorts::default();
    let queue = ports.ai_import_queue.clone();
    let store = ports.ai_payload_store.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    // Seed-backed allow (issue #348): the header block exists in a known
    // season and the caller holds a piece role there.
    seed_ai_block_access(&ports, block_id).await;

    let result = upload_ai_script::<FakePorts>(
        State(state(ports)),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF-1.7 fake")),
    )
    .await;

    let (status, Json(job_id)) = result.expect("authorized PDF upload should be accepted");
    assert_eq!(status, StatusCode::ACCEPTED);

    // The job landed in the fake queue with the block scope from the header.
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    assert_eq!(job.block_id, Some(block_id));
    assert_eq!(job.document_kind, DocumentKind::Script);
    assert_eq!(job.source_format, SourceFormat::Pdf);
    assert_eq!(job.status, JobStatus::Pending);

    // The source bytes went to the document store, not the preview slot.
    let bytes = store
        .get(&job.source_handle)
        .await
        .expect("document store read should succeed");
    assert_eq!(bytes.as_deref(), Some(&b"%PDF-1.7 fake"[..]));
}

/// Issue #221: the schedule upload persists the declared source format so the
/// worker can route CSV natively and PDF/plain-text through the LLM path.
#[tokio::test]
async fn upload_ai_schedule_persists_the_declared_source_format() {
    for (content_type, expected) in [
        ("text/csv", SourceFormat::Csv),
        ("application/pdf", SourceFormat::Pdf),
        ("text/plain", SourceFormat::PlainText),
    ] {
        let ports = FakePorts::default();
        let queue = ports.ai_import_queue.clone();
        let block_id = BlockId::from_uuid(Uuid::now_v7());
        seed_ai_block_access(&ports, block_id).await;

        let result = upload_ai_schedule::<FakePorts>(
            State(state(ports)),
            user(),
            schedule_headers(content_type, block_id),
            api::problems::Bytes(axum::body::Bytes::from_static(b"fake schedule bytes")),
        )
        .await;

        let (status, Json(job_id)) = result.expect("authorized schedule upload should be accepted");
        assert_eq!(status, StatusCode::ACCEPTED, "{content_type}");
        let job = queue
            .get(job_id)
            .await
            .expect("queue read should succeed")
            .expect("enqueued job should be retrievable");
        assert_eq!(job.document_kind, DocumentKind::Schedule);
        assert_eq!(
            job.source_format, expected,
            "{content_type} must be persisted as {expected:?}"
        );
    }
}

/// Issue #221: the declared format match must tolerate real-world
/// `Content-Type` spelling — uppercase media types and parameters after `;`
/// are both valid HTTP and must not fall through to `415`.
#[tokio::test]
async fn upload_ai_schedule_accepts_normalized_content_types() {
    for (content_type, expected) in [
        ("TEXT/CSV", SourceFormat::Csv),
        ("text/csv ; charset=utf-8", SourceFormat::Csv),
        ("Application/PDF", SourceFormat::Pdf),
    ] {
        let ports = FakePorts::default();
        let queue = ports.ai_import_queue.clone();
        let block_id = BlockId::from_uuid(Uuid::now_v7());
        seed_ai_block_access(&ports, block_id).await;

        let result = upload_ai_schedule::<FakePorts>(
            State(state(ports)),
            user(),
            schedule_headers(content_type, block_id),
            api::problems::Bytes(axum::body::Bytes::from_static(b"fake schedule bytes")),
        )
        .await;

        let (status, Json(job_id)) = result.expect("a normalized content type must be accepted");
        assert_eq!(status, StatusCode::ACCEPTED, "{content_type}");
        let job = queue
            .get(job_id)
            .await
            .expect("queue read should succeed")
            .expect("enqueued job should be retrievable");
        assert_eq!(
            job.source_format, expected,
            "{content_type} must normalize to {expected:?}"
        );
    }
}

#[tokio::test]
async fn upload_ai_script_deduplicates_identical_reuploads() {
    let ports = FakePorts::default();
    let store = ports.ai_payload_store.clone();
    let queue = ports.ai_import_queue.clone();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    let state = state(ports);

    let (first_status, Json(first_id)) = upload_ai_script::<FakePorts>(
        State(state.clone()),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF same bytes")),
    )
    .await
    .expect("first upload should be accepted");
    assert_eq!(first_status, StatusCode::ACCEPTED);

    let (second_status, Json(second_id)) = upload_ai_script::<FakePorts>(
        State(state),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF same bytes")),
    )
    .await
    .expect("duplicate upload should resolve to the existing job");

    assert_eq!(second_status, StatusCode::OK);
    assert_eq!(second_id, first_id, "dedup must return the existing job id");

    // Dedup must not create a second queue row.
    assert_eq!(
        queue.jobs.lock().await.len(),
        1,
        "a deduplicated re-upload must not enqueue a second job"
    );

    // The second upload stores its bytes under a *fresh* job id before the
    // dedup lookup and then deletes that orphan. The surviving job's own
    // source blob must NOT be collateral damage of that cleanup.
    let surviving_handle = format!("ai-source/{}", first_id.as_uuid());
    let surviving = store
        .get(&surviving_handle)
        .await
        .expect("document store read should succeed");
    assert_eq!(
        surviving.as_deref(),
        Some(&b"%PDF same bytes"[..]),
        "the existing job's source document must survive orphan cleanup"
    );
}

#[tokio::test]
async fn upload_ai_script_rejects_oversize_documents() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    // Seed-backed allow so the size check (not the authz gate) rejects.
    seed_ai_block_access(&ports, block_id).await;
    // `with_ai_import` caps the document at 4096 bytes.
    let body = api::problems::Bytes(axum::body::Bytes::from(vec![b'x'; 4097]));

    let problem =
        upload_ai_script::<FakePorts>(State(state(ports)), user(), pdf_headers(block_id), body)
            .await
            .expect_err("oversize upload must be rejected")
            .into_problem();
    assert_eq!(problem.status, StatusCode::PAYLOAD_TOO_LARGE.as_u16());
    assert_eq!(problem.code, "http.payload-too-large");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn upload_ai_script_rejects_wrong_content_type_with_scoped_code() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    // A text/plain body under the script route (declares application/pdf)
    // must be refused with the scoped AI code `ai-import.unsupported-media-type`
    // — not the generic `http.unsupported-media-type` (issue #481).
    let body = api::problems::Bytes(axum::body::Bytes::from_static(b"not a pdf"));
    let mut headers = pdf_headers(block_id);
    headers.insert("content-type", HeaderValue::from_static("text/plain"));

    let problem = upload_ai_script::<FakePorts>(State(state(ports)), user(), headers, body)
        .await
        .expect_err("wrong content type must be rejected")
        .into_problem();
    assert_eq!(problem.status, StatusCode::UNSUPPORTED_MEDIA_TYPE.as_u16());
    assert_eq!(problem.code, "ai-import.unsupported-media-type");
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn upload_ai_schedule_rejects_wrong_content_type_with_scoped_code() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    // An image/heic body under the schedule route (declares text/csv,
    // application/pdf or text/plain) must be refused with the scoped AI code
    // `ai-import.unsupported-media-type` (issue #481).
    let body = api::problems::Bytes(axum::body::Bytes::from_static(b"nope"));
    let mut headers = pdf_headers(block_id);
    headers.insert("content-type", HeaderValue::from_static("image/heic"));

    let problem = upload_ai_schedule::<FakePorts>(State(state(ports)), user(), headers, body)
        .await
        .expect_err("wrong content type must be rejected")
        .into_problem();
    assert_eq!(problem.status, StatusCode::UNSUPPORTED_MEDIA_TYPE.as_u16());
    assert_eq!(problem.code, "ai-import.unsupported-media-type");
    assert!(!problem.detail.is_empty());
}

/// Issue #1045: a `done` apply whose scenes are incomplete says so on the wire.
///
/// The seeded preview rows carry no synopsis, no cast and no day marker, so the
/// apply is "successful" in the old sense — every row applied and
/// `unapplied_outfits` is empty — while nothing in the episode is complete. The
/// verdict must reach `apply_result.succeeded.unresolved_completeness` on the job
/// read, because that is the surface a client (and the acceptance harness)
/// branches on instead of an empty `unapplied_outfits`.
#[tokio::test]
async fn apply_reports_unresolved_completeness_on_the_job_read() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 2).await;

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![
                ApplyMapping {
                    draft_ref: "scene-0".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
                ApplyMapping {
                    draft_ref: "scene-1".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
            ],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    assert_eq!(status, StatusCode::ACCEPTED);
    let summary = run_dispatched_apply(&ports).await;

    // The old completeness signal is clean — which is exactly the false success
    // the issue measured — and the new one is not.
    assert_eq!(summary.applied_count, 2);
    assert!(summary.unapplied_outfits.is_empty());
    assert!(!summary.is_complete());
    let fields: Vec<breakdown_core::ai::CompletenessField> = summary
        .unresolved_completeness
        .iter()
        .map(|gap| gap.field)
        .collect();
    assert_eq!(
        fields,
        vec![
            breakdown_core::ai::CompletenessField::Synopsis,
            breakdown_core::ai::CompletenessField::Cast,
            breakdown_core::ai::CompletenessField::ShootingDay,
            breakdown_core::ai::CompletenessField::Synopsis,
            breakdown_core::ai::CompletenessField::Cast,
            breakdown_core::ai::CompletenessField::ShootingDay,
        ],
        "one synopsis + cast + day gap per seeded row, in plan order"
    );

    // The same verdict is what the public job read serves, so a client that
    // re-attaches after the run sees it without a second POST.
    let response = get_ai_import_job::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect("owner should read their own job");
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("the job body is readable");
    let job: api::handlers::AiImportJobResponse =
        serde_json::from_slice(&bytes).expect("the job read is an AiImportJobResponse");
    let outcome = job
        .job
        .apply_result
        .expect("the finished run left its outcome on the slot");
    let served = outcome.summary().expect("the run succeeded");
    assert_eq!(
        served.unresolved_completeness, summary.unresolved_completeness,
        "the wire verdict is the runner's verdict, not a re-derivation"
    );
    assert!(!served.is_complete());
}

#[tokio::test]
async fn get_ai_import_job_reads_through_the_queue_port() {
    let ports = FakePorts::default();
    let job = succeeded_job("ai-preview/handle");
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;

    let response = get_ai_import_job::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect("owner should read their own job");
    assert_eq!(response.status(), StatusCode::OK);
    // AI job payloads are user-specific and must never be cached (CWE-525).
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
}

#[tokio::test]
async fn get_ai_import_job_denies_a_foreign_owner() {
    let ports = FakePorts::default();
    let mut job = succeeded_job("ai-preview/handle");
    job.user_id = UserId::from_sub("someone-else");
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;

    let problem = get_ai_import_job::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect_err("a foreign owner must be denied")
        .into_problem();
    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn get_ai_import_job_not_found_is_ai_import_not_found() {
    let ports = FakePorts::default();
    // No job seeded — the queue lookup returns None, so the handler emits the
    // scoped `ai-import.not-found` (issue #481), not the generic
    // `domain.not-found` the job-status watch would fall through on.
    let missing = AiImportJobId::new();

    let problem = get_ai_import_job::<FakePorts>(State(state(ports)), user(), Path(missing))
        .await
        .expect_err("a missing job must be reported as not-found")
        .into_problem();
    assert_eq!(problem.status, StatusCode::NOT_FOUND.as_u16());
    assert_eq!(problem.code, "ai-import.not-found");
    assert!(!problem.detail.is_empty());
}

/// Seed a terminal (deletable) job with both payload objects present in the
/// in-memory store — the pre-delete state the no-orphan assertion needs.
async fn seed_terminal_job_with_payloads(
    ports: &FakePorts,
    status: JobStatus,
) -> (AiImportJob, String) {
    let mut job = succeeded_job("placeholder");
    job.status = status;
    // The source payload is stored through the port itself so the handle is
    // exactly the one the production store would mint for this job.
    let source_handle = ports
        .ai_payload_store
        .put_source(job.id, b"source-bytes".to_vec())
        .await
        .expect("source store write should succeed");
    job.source_handle = source_handle.clone();
    let preview_handle = ports
        .ai_payload_store
        .put(job.id, b"preview-bytes".to_vec())
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(preview_handle);
    ports.ai_import_queue.seed(job.clone()).await;
    (job, source_handle)
}

#[tokio::test]
async fn delete_ai_import_job_removes_a_terminal_job_and_its_payloads() {
    let ports = FakePorts::default();
    let (job, source_handle) = seed_terminal_job_with_payloads(&ports, JobStatus::DeadLetter).await;
    let job_id = job.id;
    let preview_handle = job.preview_handle.clone().expect("seeded preview handle");

    let (status, Json(())) =
        delete_ai_import_job::<FakePorts>(State(state(ports.clone())), user(), Path(job_id))
            .await
            .expect("the owner should delete their own terminal job");
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The job row is gone …
    assert!(
        ports
            .ai_import_queue
            .get(job_id)
            .await
            .expect("queue read should succeed")
            .is_none()
    );
    // … and both payload objects are gone — no orphans for the GC to miss.
    assert!(
        ports
            .ai_payload_store
            .get_source(&source_handle)
            .await
            .expect("source read should succeed")
            .is_none()
    );
    assert!(
        ports
            .ai_payload_store
            .get(&preview_handle)
            .await
            .expect("preview read should succeed")
            .is_none()
    );
    // The dedup key is freed with the row: re-uploading the same document
    // enqueues a fresh job instead of bouncing off the old one.
    assert!(
        !ports
            .ai_import_queue
            .dedup
            .lock()
            .await
            .values()
            .any(|existing| *existing == job_id)
    );
}

#[tokio::test]
async fn delete_ai_import_job_refuses_a_non_terminal_job_with_the_registered_409() {
    let ports = FakePorts::default();
    let (job, source_handle) = seed_terminal_job_with_payloads(&ports, JobStatus::Failed).await;
    let job_id = job.id;
    // A `failed` job is the retryable backoff state: its source document is
    // still scheduled to run, so nothing may be deleted.
    let problem =
        delete_ai_import_job::<FakePorts>(State(state(ports.clone())), user(), Path(job_id))
            .await
            .expect_err("a non-terminal job must be refused")
            .into_problem();
    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.job-not-deletable");
    assert!(!problem.detail.is_empty());
    // The refusal is side-effect-free: row and payloads stay in place.
    assert!(
        ports
            .ai_import_queue
            .get(job_id)
            .await
            .expect("queue read should succeed")
            .is_some()
    );
    assert!(
        ports
            .ai_payload_store
            .get_source(&source_handle)
            .await
            .expect("source read should succeed")
            .is_some()
    );
}

#[tokio::test]
async fn delete_ai_import_job_denies_a_foreign_owner() {
    let ports = FakePorts::default();
    let mut job = succeeded_job("placeholder");
    job.status = JobStatus::DeadLetter;
    job.user_id = UserId::from_sub("someone-else");
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;

    let problem =
        delete_ai_import_job::<FakePorts>(State(state(ports.clone())), user(), Path(job_id))
            .await
            .expect_err("a foreign owner must be denied")
            .into_problem();
    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn delete_ai_import_job_missing_row_is_ai_import_not_found() {
    let ports = FakePorts::default();
    let missing = AiImportJobId::new();

    let problem =
        delete_ai_import_job::<FakePorts>(State(state(ports.clone())), user(), Path(missing))
            .await
            .expect_err("a missing job must be reported as not-found")
            .into_problem();
    assert_eq!(problem.status, StatusCode::NOT_FOUND.as_u16());
    assert_eq!(problem.code, "ai-import.not-found");
}

#[tokio::test]
async fn delete_frees_the_dedup_key_so_the_same_document_reuploads() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    let bytes = axum::body::Bytes::from_static(b"%PDF-1.7 round-trip");
    let (first_status, Json(first_id)) = upload_ai_script::<FakePorts>(
        State(state(ports.clone())),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(bytes.clone()),
    )
    .await
    .expect("first upload should enqueue");
    assert_eq!(first_status, StatusCode::ACCEPTED);
    // A second upload of the same bytes dedups onto the first job (200).
    let (second_status, Json(job_id)) = upload_ai_script::<FakePorts>(
        State(state(ports.clone())),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(bytes.clone()),
    )
    .await
    .expect("duplicate upload should dedup");
    assert_eq!(second_status, StatusCode::OK);
    assert_eq!(job_id, first_id);

    // Dead-letter the job (as a budget-exhausted worker would), then delete
    // it from the jobs list — the user's escape hatch for a stuck import.
    let mut job = ports
        .ai_import_queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("enqueued job should be retrievable");
    job.status = JobStatus::DeadLetter;
    ports.ai_import_queue.seed(job).await;
    let (status, Json(())) =
        delete_ai_import_job::<FakePorts>(State(state(ports.clone())), user(), Path(job_id))
            .await
            .expect("owner should delete their dead-letter job");
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The dedup block is gone: the same document enqueues a fresh job (202).
    let (third_status, Json(fresh_id)) = upload_ai_script::<FakePorts>(
        State(state(ports.clone())),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(bytes),
    )
    .await
    .expect("re-upload after delete should enqueue");
    assert_eq!(third_status, StatusCode::ACCEPTED);
    assert_ne!(fresh_id, job_id, "the re-upload must be a fresh job");
}

#[tokio::test]
async fn get_ai_import_preview_reads_through_the_preview_store_port() {
    let ports = FakePorts::default();
    // Store the payload through the port itself so the handle is exactly the
    // one the production store would mint for this job. A full
    // `ScriptContext` — the typed shape script jobs persist.
    let preview = ScriptContext {
        block_number: None,
        title: Some("test script".to_owned()),
        scenes: vec![DraftScene {
            draft_ref: "scene-0".to_owned(),
            scene_number: Some(1),
            ..DraftScene::default()
        }],
        uncertainties: vec![],
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let mut job = succeeded_job("placeholder");
    let handle = ports
        .ai_payload_store
        .put(
            job.id,
            serde_json::to_vec(&preview).expect("preview serializes"),
        )
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;

    let response = get_ai_import_preview::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect("preview should be served from the fake store");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("preview body should read");
    let typed: AiImportPreviewResponse =
        serde_json::from_slice(&body).expect("preview body is the typed envelope");
    assert_eq!(typed.job_id, job_id.as_uuid());
    assert_eq!(typed.document_kind, DocumentKind::Script);
    assert_eq!(typed.status, JobStatus::Succeeded);
    assert!(
        matches!(typed.preview, AiPreviewPayload::Script(ref context)
            if context.scenes.len() == 1 && context.scenes[0].draft_ref == "scene-0"),
        "script payload must carry its draft rows structurally"
    );
}

/// Seed a succeeded script job whose preview holds `scene_count` draft scenes
/// and no open uncertainties, so the apply gate is satisfied.
async fn seed_applyable_script_job(
    ports: &FakePorts,
    block_id: Option<BlockId>,
    scene_count: usize,
) -> AiImportJobId {
    let preview = ScriptContext {
        block_number: None,
        title: Some("test script".to_owned()),
        scenes: (0..scene_count)
            .map(|i| DraftScene {
                draft_ref: format!("scene-{i}"),
                scene_number: Some(i as u32 + 1),
                ..DraftScene::default()
            })
            .collect(),
        uncertainties: vec![],
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let mut job = succeeded_job("placeholder");
    job.block_id = block_id;
    let handle = ports
        .ai_payload_store
        .put(
            job.id,
            serde_json::to_vec(&preview).expect("preview serializes"),
        )
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;
    job_id
}

#[tokio::test]
async fn apply_ai_import_drives_the_script_worker_through_the_ports_seam() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    // Pin the stub episode into the job's block so the cross-block gate passes.
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    let mappings = ports.ai_import_mapping.clone();
    let queue = ports.ai_import_queue.clone();
    // The job's block lives in a season where the caller holds a piece
    // role, so the apply reaches the worker (issue #348).
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 2).await;

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![
                ApplyMapping {
                    draft_ref: "scene-0".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
                ApplyMapping {
                    draft_ref: "scene-1".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
            ],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    let response = run_dispatched_apply(&ports).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(response.applied_count, 2);

    // `ApplyWorker` received owned clones of the command/mapping/queue ports
    // (the `+ Clone` bounds on `Ports`) and wrote through them: one idempotency
    // mapping per draft row, plus the apply telemetry.
    assert_eq!(
        mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .len(),
        2
    );
    let telemetry = queue.telemetry.lock().await;
    assert_eq!(telemetry.len(), 1, "apply must record telemetry once");
    assert_eq!(telemetry[0].0, job_id);
    // Issue #295: the apply handler must record the job's document kind and
    // the exact applied outcome (not a defaulted field).
    assert_eq!(
        telemetry[0].1.doc_kind,
        Some(DocumentKind::Script),
        "apply telemetry must carry the job's document kind"
    );
    assert_eq!(
        telemetry[0].1.apply_state,
        TelemetryApplyState::Applied {
            accept_as_is: true,
            edit_distance: 0,
        },
        "apply telemetry must carry the exact Applied outcome"
    );
}

/// Seed a succeeded script job whose preview carries one draft row per
/// `(draft_ref, episode)` pair, so the apply can be driven across several
/// episode groups (issue #763).
async fn seed_multi_episode_script_job(
    ports: &FakePorts,
    block_id: Option<BlockId>,
) -> AiImportJobId {
    let preview = ScriptContext {
        block_number: None,
        title: Some("multi-episode script".to_owned()),
        scenes: vec![
            DraftScene {
                draft_ref: "scene-0".to_owned(),
                scene_number: Some(1),
                episode: Some(DraftEpisode {
                    number: Some(299),
                    title: Some("Erlösung".to_owned()),
                }),
                ..DraftScene::default()
            },
            DraftScene {
                draft_ref: "scene-1".to_owned(),
                scene_number: Some(2),
                episode: Some(DraftEpisode {
                    number: Some(300),
                    title: Some("Heimkehr".to_owned()),
                }),
                ..DraftScene::default()
            },
        ],
        uncertainties: vec![],
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let mut job = succeeded_job("placeholder");
    job.block_id = block_id;
    let handle = ports
        .ai_payload_store
        .put(
            job.id,
            serde_json::to_vec(&preview).expect("preview serializes"),
        )
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;
    job_id
}

/// Issue #763 review (CodeRabbit): an `Update` row changes details only — the
/// scene keeps its episode — so a grouped `Update` must be attributed to the
/// primary episode, never to the group's target.
#[tokio::test]
async fn apply_ai_import_attributes_a_grouped_update_to_the_primary_episode() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_multi_episode_script_job(&ports, Some(block_id)).await;

    // The primary target episode A holds the scene the reviewer updates.
    let episode_a = EpisodeId::new();
    let episode_b = EpisodeId::new();
    {
        let mut episodes = ports.episode_repo.episodes.lock().await;
        for (id, number, name) in [(episode_a, 299, "Erlösung"), (episode_b, 300, "Heimkehr")] {
            episodes.insert(
                id.0,
                EpisodeView {
                    id: id.0,
                    block_id,
                    project_id: ProjectId::from_uuid(Uuid::now_v7()),
                    number,
                    name: Some(name.to_owned()),
                    version: AggregateVersion::INITIAL,
                    updated_at: Timestamp::now(),
                },
            );
        }
    }
    // The scene the Update targets lives in episode A (the handler rejects a
    // cross-episode Update target, so this is the only reachable shape).
    let scene_id = Uuid::now_v7();
    let second_scene_id = Uuid::now_v7();
    ports.scene_repo.scenes.lock().await.insert(
        second_scene_id,
        SceneView {
            scene_score: None,
            synopsis_score: None,
            id: second_scene_id,
            episode_id: episode_a,
            scene_number: Some(2),
            location: Some("Küche".to_owned()),
            mood: None,
            is_schedule_set: false,
            summary: None,
            script_day: None,
            shooting_day_ids: Vec::new(),
            assigned_characters: Vec::new(),
            outfit_beats: Vec::new(),
            source: None,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    ports.scene_repo.scenes.lock().await.insert(
        scene_id,
        SceneView {
            scene_score: None,
            synopsis_score: None,
            id: scene_id,
            episode_id: episode_a,
            scene_number: Some(1),
            location: Some("OP".to_owned()),
            mood: None,
            is_schedule_set: false,
            summary: None,
            script_day: None,
            shooting_day_ids: Vec::new(),
            assigned_characters: Vec::new(),
            outfit_beats: Vec::new(),
            source: None,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: episode_a,
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![
                ApplyMapping {
                    draft_ref: "scene-0".to_owned(),
                    decision: ApplyMappingDecision::Update {
                        aggregate_id: scene_id,
                        version: AggregateVersion::INITIAL,
                    },
                    outfit_decisions: Vec::new(),
                },
                ApplyMapping {
                    draft_ref: "scene-1".to_owned(),
                    decision: ApplyMappingDecision::Update {
                        aggregate_id: second_scene_id,
                        version: AggregateVersion::INITIAL,
                    },
                    outfit_decisions: Vec::new(),
                },
            ],
            accept_as_is: true,
            edit_distance: 0,
            // The row carries `Ep.: 299` metadata, so the reviewer had to map a
            // group for it — here onto a DIFFERENT episode B.
            episode_groups: vec![ApplyEpisodeGroupRequest {
                episode_ref: "ep:299".to_owned(),
                target: EpisodeTarget::Existing {
                    episode_id: episode_b,
                },
            }],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    let response = run_dispatched_apply(&ports).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        response.applied_episodes.len(),
        1,
        "only the scene's own episode may be named: {:?}",
        response.applied_episodes
    );
    assert_eq!(
        response.applied_episodes[0].id, episode_a.0,
        "an updated scene stays in its own — the primary — episode"
    );
    assert_eq!(response.applied_episodes[0].number, Some(299));
    assert_eq!(
        response.applied_episodes[0].applied_count, 2,
        "both updated rows live in the primary episode"
    );
    // Nothing is written to the job here (issue #864): the persisted summary is
    // derived at the read edge from the mapping rows this apply confirmed, which
    // the integration tier covers against a real database.
}

/// Issue #763 (CodeRabbit review): the happy path of an **existing** group
/// target — the API edge resolves the episode's identity so the response can
/// name it. The job's persisted summary is derived at the read edge since issue
/// #864, so this asserts the identity the apply itself resolved.
#[tokio::test]
async fn apply_ai_import_labels_an_existing_group_target() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    // The preview carries an `Ep.: 299` marker, so `ep:299` is a real group.
    let job_id = seed_multi_episode_script_job(&ports, Some(block_id)).await;
    // The reviewer maps both groups onto EXISTING episodes of the same block.
    let existing = EpisodeId::new();
    let existing_second = EpisodeId::new();
    {
        let mut episodes = ports.episode_repo.episodes.lock().await;
        episodes.insert(
            existing.0,
            EpisodeView {
                id: existing.0,
                block_id,
                project_id: ProjectId::from_uuid(Uuid::now_v7()),
                number: 299,
                name: Some("Erlösung".to_owned()),
                version: AggregateVersion::INITIAL,
                updated_at: Timestamp::now(),
            },
        );
        episodes.insert(
            existing_second.0,
            EpisodeView {
                id: existing_second.0,
                block_id,
                project_id: ProjectId::from_uuid(Uuid::now_v7()),
                number: 300,
                name: Some("Heimkehr".to_owned()),
                version: AggregateVersion::INITIAL,
                updated_at: Timestamp::now(),
            },
        );
    }

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![
                ApplyMapping {
                    draft_ref: "scene-0".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
                ApplyMapping {
                    draft_ref: "scene-1".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
            ],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: vec![
                ApplyEpisodeGroupRequest {
                    episode_ref: "ep:299".to_owned(),
                    target: EpisodeTarget::Existing {
                        episode_id: existing,
                    },
                },
                ApplyEpisodeGroupRequest {
                    episode_ref: "ep:300".to_owned(),
                    target: EpisodeTarget::Existing {
                        episode_id: existing_second,
                    },
                },
            ],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    let response = run_dispatched_apply(&ports).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(response.applied_episodes.len(), 2);
    let applied = &response.applied_episodes[0];
    assert_eq!(
        applied.id, existing.0,
        "the row landed in the existing episode"
    );
    assert_eq!(applied.number, Some(299));
    assert_eq!(applied.name.as_deref(), Some("Erlösung"));
    assert_eq!(applied.applied_count, 1);
    assert_eq!(response.applied_episodes[1].id, existing_second.0);
    assert_eq!(response.applied_episodes[1].number, Some(300));
    assert_eq!(
        response.applied_episodes[1].name.as_deref(),
        Some("Heimkehr")
    );
}

/// Issue #763 review (CWE-639): an **existing** group target is resolved at the
/// API edge purely to label the summary, so it must carry the same block guard
/// as the primary target. Otherwise a job scoped to block A could name — and
/// persist on its job row — an episode that belongs to block B.
#[tokio::test]
async fn apply_ai_import_rejects_an_existing_group_target_from_another_block() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let mappings = ports.ai_import_mapping.clone();
    let job_id = seed_multi_episode_script_job(&ports, Some(block_id)).await;

    // The group target lives in a DIFFERENT block than the job.
    let foreign_block = BlockId::from_uuid(Uuid::now_v7());
    let foreign_episode = EpisodeId::new();
    ports.episode_repo.episodes.lock().await.insert(
        foreign_episode.0,
        EpisodeView {
            id: foreign_episode.0,
            block_id: foreign_block,
            project_id: ProjectId::from_uuid(Uuid::now_v7()),
            number: 4711,
            name: Some("Fremder Block".to_owned()),
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: vec![ApplyEpisodeGroupRequest {
                episode_ref: "ep:299".to_owned(),
                target: EpisodeTarget::Existing {
                    episode_id: foreign_episode,
                },
            }],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("a cross-block existing target must be rejected")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
    // The guard runs before the worker: nothing was written and the job's
    // summary was never touched.
    assert!(
        mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .is_empty(),
        "a rejected apply must not write any mapping"
    );
}

/// Issue #899, acceptance criterion at the **HTTP** boundary: the dispatch is
/// durable, so a client that vanishes cannot cancel the run any more.
///
/// The request is dispatched through a real `axum::Router` (the production route
/// path, the handler, the real `auth_middleware`) and MUST answer `202` with the
/// run descriptor — no counters, because the run is not executed inside the
/// request. The response future is then dropped, which is exactly what hyper
/// does when the connection goes away; what has to survive is the **slot**: the
/// persisted `apply_request` plus an `apply_state` of `requested`, so any
/// replica's worker can pick the run up (here: the same runner production uses).
///
/// Before #899 this test pinned the opposite property — the worker's confirmed
/// mapping surviving a dropped request *because the request had already run the
/// apply*. That is the request-bound lifetime this issue removes; the run now
/// outlives the connection by construction, and the row-level convergence it
/// relied on is unchanged (the mappings are still confirmed once the run
/// executes, never by the handler).
#[tokio::test]
async fn a_dispatched_apply_survives_the_client_dropping_the_request() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let queue = ports.ai_import_queue.clone();
    let mappings = ports.ai_import_mapping.clone();
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 2).await;
    let episode_id = EpisodeId::new();

    let app = Router::new()
        .route(
            "/v1/ai-import/jobs/{id}/apply",
            post(apply_ai_import::<FakePorts>),
        )
        // The REAL authentication middleware, so `CurrentUser` reaches the
        // handler the same way it does in production (dev mode: no JWKS).
        .layer(from_fn_with_state(
            Arc::new(AuthState::dev(user())),
            auth_middleware,
        ))
        .with_state(state(ports.clone()));

    let body = serde_json::json!({
        "episode_id": episode_id.0.to_string(),
        "project_id": serde_json::Value::Null,
        "mappings": [
            {"draft_ref": "scene-0", "decision": "Create", "outfit_decisions": []},
            {"draft_ref": "scene-1", "decision": "Create", "outfit_decisions": []},
        ],
        "accept_as_is": true,
        "edit_distance": 0,
    });
    let request = Request::builder()
        .method("POST")
        .uri(format!("/v1/ai-import/jobs/{}/apply", job_id.as_uuid()))
        .header("content-type", "application/json")
        .body(AxumBody::from(body.to_string()))
        .expect("request builds");

    // The response future IS the HTTP service future. It answers as soon as the
    // run is persisted — the row loop is not in it.
    let response = tokio::time::timeout(std::time::Duration::from_secs(10), app.oneshot(request))
        .await
        .expect("the dispatch must answer without running the apply (issue #899)")
        .expect("the dispatch answers");

    // Read the wire answer: `202` + the descriptor.
    let (parts, body) = response.into_parts();
    assert_eq!(parts.status, StatusCode::ACCEPTED);
    let bytes = axum::body::to_bytes(body, 4096)
        .await
        .expect("the accepted body is readable");
    let accepted: breakdown_core::ai::ApplyRunAccepted =
        serde_json::from_slice(&bytes).expect("the answer is an ApplyRunAccepted");
    assert_eq!(
        accepted.apply_state,
        breakdown_core::ai::ApplyState::Requested,
        "the answer names the dispatched state, not a finished run"
    );

    // The client is gone. The slot is not: the persisted request and state are
    // what a worker on any replica claims.
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("the job still exists");
    assert_eq!(
        job.apply_state,
        breakdown_core::ai::ApplyState::Requested,
        "a dropped connection must leave the run requested, not clear it"
    );
    assert!(
        job.apply_result.is_none(),
        "no outcome is invented for a run nobody has executed yet"
    );

    // And the run still executes — through the runner, exactly like production.
    let summary = run_dispatched_apply(&ports).await;
    // The run's telemetry is recorded **under the run fence** (#899 review): the
    // worker must not reach the unfenced API-path write, or a run that went
    // silent and was taken over could stamp the new run's slot with its own
    // accept signal.
    assert!(
        ports
            .ai_import_queue
            .call_log
            .lock()
            .expect("call log")
            .contains(&"record_run_telemetry"),
        "the dispatched run records its telemetry through the fenced transition"
    );
    assert_eq!(summary.applied_count, 2);
    // One confirmed mapping per requested scene row — asserted by identity, not
    // by a count: `0 < n <= 2` would also pass with only `scene-0` confirmed
    // while `scene-1` silently failed to apply (issue #899 review).
    let confirmed: Vec<String> = mappings
        .list_by_preview(job_id)
        .await
        .expect("mapping read should succeed")
        .into_iter()
        .filter(|mapping| mapping.aggregate_kind == "scene" && !mapping.is_reserved())
        .map(|mapping| mapping.draft_ref)
        .collect();
    for expected in ["scene-0", "scene-1"] {
        assert!(
            confirmed.iter().any(|draft_ref| draft_ref == expected),
            "the executed run must confirm {expected}: {confirmed:?}"
        );
    }
}

/// Review of #899: a telemetry storage error must not turn a committed apply
/// into a persisted `failed` outcome.
///
/// The script worker writes its telemetry *inside* the run, so a `?` there used
/// to make the runner persist `failed` for rows that were already written. The
/// write is warn-only now — the same contract the schedule branch always had.
#[tokio::test]
async fn a_failed_telemetry_write_keeps_the_apply_successful() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let queue = ports.ai_import_queue.clone();
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 1).await;
    let episode_id = EpisodeId::new();

    // Dispatch through the REAL handler: it is what validates the reviewer's
    // request against the preview (an empty decision list is refused, and
    // rightly so).
    let app = Router::new()
        .route(
            "/v1/ai-import/jobs/{id}/apply",
            post(apply_ai_import::<FakePorts>),
        )
        .layer(from_fn_with_state(
            Arc::new(AuthState::dev(user())),
            auth_middleware,
        ))
        .with_state(state(ports.clone()));
    let body = serde_json::json!({
        "episode_id": episode_id.0.to_string(),
        "project_id": serde_json::Value::Null,
        "mappings": [
            {"draft_ref": "scene-0", "decision": "Create", "outfit_decisions": []},
        ],
        "accept_as_is": true,
        "edit_distance": 0,
    });
    let request = Request::builder()
        .method("POST")
        .uri(format!("/v1/ai-import/jobs/{}/apply", job_id.as_uuid()))
        .header("content-type", "application/json")
        .body(AxumBody::from(body.to_string()))
        .expect("request builds");
    let response = app.oneshot(request).await.expect("the dispatch answers");
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    // The telemetry write fails from here on.
    *ports
        .ai_import_queue
        .fail_run_telemetry
        .lock()
        .expect("telemetry switch") = true;

    let summary = run_dispatched_apply(&ports).await;
    assert!(summary.applied_count >= 1, "the rows were written");
    let job = queue
        .get(job_id)
        .await
        .expect("queue read should succeed")
        .expect("the job still exists");
    assert_eq!(
        job.apply_state,
        breakdown_core::ai::ApplyState::Done,
        "a failed telemetry write must not fail a committed apply"
    );
    assert!(
        matches!(
            job.apply_result,
            Some(breakdown_core::ai::ApplyRunOutcome::Succeeded(_))
        ),
        "the persisted outcome is the successful one, not an invented failure"
    );
}

/// Review of #899: the fake takes the two locks in a DEADLOCK-FREE order, and
/// this test proves the order **deterministically** (no sleep, no timeout that
/// a slow runner could trip).
///
/// The technique: hold the job-row lock from the test, then poll the adoption
/// future **once**, by hand, with a no-op waker. An adoption that takes the run
/// slot first locks the (uncontended) slot, parks on the held row and reports
/// `Pending` — so `apply_runs.try_lock()` must then fail with `WouldBlock`. The
/// reversed order parks on the row *before* touching the slot, leaving it free,
/// and this assertion fails instead of the suite hanging.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_apply_run_takes_the_run_slot_before_the_job_row() {
    use std::future::Future;

    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let queue = ports.ai_import_queue.clone();
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 1).await;
    assert!(
        queue
            .request_apply_run(
                job_id,
                breakdown_core::ai::ApplyRunId::new(),
                &breakdown_core::ai::ApplyRunRequest::Schedule(Box::new(
                    breakdown_core::ai::ScheduleApplyRunRequest {
                        actor: breakdown_core::shared::UserId::from_sub("lock-order"),
                        project_id: None,
                        telemetry: None,
                    },
                )),
            )
            .await
            .expect("the dispatch lands"),
        "the free slot accepts the dispatch"
    );

    // Hold the job row, so any acquisition of it parks.
    let jobs = Arc::clone(&queue.jobs);
    let held = jobs.lock().await;

    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut adoption =
        std::pin::pin!(queue.begin_apply_run(job_id, breakdown_core::ai::ApplyRunId::new()));
    assert!(
        adoption.as_mut().poll(&mut cx).is_pending(),
        "the adoption must park on the job row the test is holding"
    );
    let slot_is_held = queue.apply_runs.try_lock().is_err();
    drop(held);
    let adopted = tokio::time::timeout(std::time::Duration::from_secs(5), adoption)
        .await
        .expect("the adoption completes once the job row is released")
        .expect("the transitions do not fail");
    assert!(
        slot_is_held,
        "begin_apply_run must take the run slot BEFORE the job row: the slot \
         was free while the adoption waited on the row, which is the lock order \
         that deadlocks against claim_apply_run"
    );
    assert!(
        adopted.is_some(),
        "the adoption still succeeds on the requested slot"
    );
}

/// Review of #899: two concurrent adopters of one `requested` slot — exactly
/// one wins, and the two locks they take cannot deadlock.
///
/// The fake mirrors the production statement (`WHERE apply_state = 'requested'`),
/// so exactly one of two racing adopters may win. The *lock order* it must keep
/// (slot before row, like `claim_apply_run`) is proven separately and
/// deterministically by `begin_apply_run_takes_the_run_slot_before_the_job_row`;
/// the timeout here only bounds "two adopters complete at all".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_concurrent_adoptions_adopt_one_run_and_do_not_deadlock() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let queue = ports.ai_import_queue.clone();
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 1).await;

    // A dispatched, not yet adopted run — the state both callers race for.
    let run_id = breakdown_core::ai::ApplyRunId::new();
    assert!(
        queue
            .request_apply_run(
                job_id,
                run_id,
                &breakdown_core::ai::ApplyRunRequest::Script(Box::new(
                    breakdown_core::ai::ScriptApplyRunRequest {
                        actor: breakdown_core::shared::UserId::from_sub("ai-apply-race"),
                        episode_id: EpisodeId::new(),
                        season_id: breakdown_core::shared::SeasonId::new(),
                        project_id: None,
                        block_id,
                        decisions: Vec::new(),
                        episode_groups: Vec::new(),
                        known_episodes: Vec::new(),
                        shooting_days: Vec::new(),
                        acknowledged_uncertainties: Vec::new(),
                        categories: Vec::new(),
                        continuity_selections: Vec::new(),
                        telemetry: None,
                    },
                )),
            )
            .await
            .expect("the request lands"),
        "the free slot accepts the dispatch"
    );

    let left = queue.begin_apply_run(job_id, breakdown_core::ai::ApplyRunId::new());
    let right = queue.begin_apply_run(job_id, breakdown_core::ai::ApplyRunId::new());
    let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(left, right)
    })
    .await
    .expect("no deadlock between the two adopters");

    let adopted = [first, second]
        .into_iter()
        .filter_map(|result| result.expect("the fake's transitions do not fail"))
        .count();
    assert_eq!(
        adopted, 1,
        "exactly one adopter wins a `requested` slot — a second one must not \
         return the same (now running) run"
    );
}

/// Issue #763: a successful apply reports the episodes its rows landed in, so
/// the outcome card can name the target. The label comes from data the request
/// path already holds — the target episode the handler resolved — never from a
/// second projection lookup. The JOB's summary is not written here any more
/// (issue #864): it is derived at the read edge from the confirmed mappings.
#[tokio::test]
async fn apply_ai_import_reports_the_target_episode() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let queue = ports.ai_import_queue.clone();
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 2).await;
    // The target episode is the one the reviewer picked; seed its identity so
    // the summary carries a real number and title, not a stub.
    let episode_id = EpisodeId::new();
    ports.episode_repo.episodes.lock().await.insert(
        episode_id.0,
        EpisodeView {
            id: episode_id.0,
            block_id,
            project_id: ProjectId::from_uuid(Uuid::now_v7()),
            number: 299,
            name: Some("Erlösung".to_owned()),
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id,
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![
                ApplyMapping {
                    draft_ref: "scene-0".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
                ApplyMapping {
                    draft_ref: "scene-1".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
            ],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    let response = run_dispatched_apply(&ports).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(response.applied_episodes.len(), 1, "one target episode");
    let applied = &response.applied_episodes[0];
    assert_eq!(applied.id, episode_id.0);
    assert_eq!(applied.number, Some(299));
    assert_eq!(applied.name.as_deref(), Some("Erlösung"));
    assert_eq!(applied.applied_count, 2, "both rows landed in it");
    // The job's own summary is not written by the handler any more (issue #864):
    // it is derived at the read edge from the mapping rows, so the fake queue
    // holds nothing and this test asserts only what the response promises.
    assert!(
        queue
            .get(job_id)
            .await
            .expect("queue read should succeed")
            .expect("the job still exists")
            .applied_episodes
            .is_empty(),
        "a cancelled-safe read-edge derivation means the apply writes no summary"
    );
}

/// Issue #763, multi-episode case: rows applied across episode groups are
/// reported per episode with their own counts — the outcome card renders
/// `299 Erlösung (+2)` from exactly this list.
#[tokio::test]
async fn apply_ai_import_records_every_target_episode() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_multi_episode_script_job(&ports, Some(block_id)).await;
    let default_episode = EpisodeId::new();

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: default_episode,
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![
                ApplyMapping {
                    draft_ref: "scene-0".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
                ApplyMapping {
                    draft_ref: "scene-1".to_owned(),
                    decision: ApplyMappingDecision::Create,
                    outfit_decisions: Vec::new(),
                },
            ],
            accept_as_is: true,
            edit_distance: 0,
            // Both groups CREATE their episode, so the numbers/titles come from
            // the plan the apply builds — no projection read is involved.
            episode_groups: vec![
                ApplyEpisodeGroupRequest {
                    episode_ref: "ep:299".to_owned(),
                    target: EpisodeTarget::Create {
                        number: 299,
                        name: Some("Erlösung".to_owned()),
                    },
                },
                ApplyEpisodeGroupRequest {
                    episode_ref: "ep:300".to_owned(),
                    target: EpisodeTarget::Create {
                        number: 300,
                        name: Some("Heimkehr".to_owned()),
                    },
                },
            ],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    let response = run_dispatched_apply(&ports).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    let numbers: Vec<Option<i32>> = response
        .applied_episodes
        .iter()
        .map(|episode| episode.number)
        .collect();
    assert_eq!(
        numbers,
        vec![Some(299), Some(300)],
        "one entry per target episode, in applied order"
    );
    let names: Vec<Option<&str>> = response
        .applied_episodes
        .iter()
        .map(|episode| episode.name.as_deref())
        .collect();
    assert_eq!(names, vec![Some("Erlösung"), Some("Heimkehr")]);
    assert!(
        response
            .applied_episodes
            .iter()
            .all(|episode| episode.applied_count == 1),
        "each row landed in its own episode"
    );
}

#[tokio::test]
async fn apply_ai_import_rejects_an_episode_from_another_block() {
    let ports = FakePorts::default();
    let job_block = BlockId::from_uuid(Uuid::now_v7());
    // Seed-backed allow in the *job's* season, so the apply reaches the
    // cross-block gate (CWE-639) instead of stopping at authz (issue #348).
    seed_ai_block_access(&ports, job_block).await;
    let other_block = BlockId::from_uuid(Uuid::now_v7());
    // The target episode lives in a DIFFERENT block than the job (CWE-639).
    *ports.episode_repo.block_id_override.lock().await = Some(other_block);
    let mappings = ports.ai_import_mapping.clone();
    let queue = ports.ai_import_queue.clone();
    let job_id = seed_applyable_script_job(&ports, Some(job_block), 1).await;

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("a cross-block apply must be rejected")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
    // The gate runs before the worker: nothing was written on *either* write
    // path — mappings and telemetry are separate sinks on the queue/mapping
    // ports, so both must stay empty.
    assert!(
        mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .is_empty(),
        "a rejected apply must not write any mapping"
    );
    assert!(
        queue.telemetry.lock().await.is_empty(),
        "a rejected apply must not record telemetry"
    );
}

#[tokio::test]
async fn apply_ai_import_rejects_accept_as_is_with_a_nonzero_edit_distance() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    let mappings = ports.ai_import_mapping.clone();
    let queue = ports.ai_import_queue.clone();
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 1).await;

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            // Contradictory: "no edits" alongside a nonzero edit count.
            accept_as_is: true,
            edit_distance: 3,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("contradictory telemetry must be rejected")
    .into_problem();

    // Issue #1047: 422 with its OWN registered code (it used to answer the
    // content-free `domain.validation`), carrying the rejected count so the
    // apply card can point at the contradiction instead of the generic text.
    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "ai-import.apply-contradictory-outcome");
    assert_eq!(
        problem_extension(&problem, "edit_distance"),
        serde_json::json!(3)
    );
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
    // The validation rejects before any write reaches either sink.
    assert!(
        mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .is_empty(),
        "a rejected apply must not write any mapping"
    );
    assert!(
        queue.telemetry.lock().await.is_empty(),
        "a rejected apply must not record telemetry"
    );
}

// ---------------------------------------------------------------------------
// Issue #1047 — the apply REQUEST refusals.
//
// Every branch below used to answer the same content-free
// `422 domain.validation`: the apply card could only render "the apply failed
// (domain.validation)" and the reviewer had no way to tell which row, group or
// review question the server had rejected. Each branch now answers its own
// registered code (ADR-031) plus the S0 extension naming the offending entry.
//
// One shared fixture: a job in a block the caller holds a piece role in, whose
// stored preview is exactly the shape the branch needs.
// ---------------------------------------------------------------------------

/// A minimal, otherwise-valid script preview over `scenes`.
fn preview_with(scenes: Vec<DraftScene>) -> ScriptContext {
    ScriptContext {
        block_number: None,
        title: Some("test script".to_owned()),
        scenes,
        uncertainties: Vec::new(),
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    }
}

/// One draft row, ungrouped and un-dayed.
fn draft_scene(index: usize) -> DraftScene {
    DraftScene {
        draft_ref: format!("scene-{index}"),
        scene_number: Some(index as u32 + 1),
        ..DraftScene::default()
    }
}

/// One draft row belonging to episode group `ep:<number>`.
fn draft_scene_in_episode(index: usize, number: i32) -> DraftScene {
    DraftScene {
        episode: Some(DraftEpisode {
            number: Some(number),
            title: None,
        }),
        ..draft_scene(index)
    }
}

/// One draft row belonging to shooting-day group `day:<number>`.
fn draft_scene_on_day(index: usize, number: i32) -> DraftScene {
    DraftScene {
        shooting_day: Some(DraftShootingDay {
            number: Some(number),
            label: None,
            score: None,
        }),
        ..draft_scene(index)
    }
}

/// An apply request that is valid apart from the field the branch under test
/// overrides.
fn apply_request(mappings: Vec<ApplyMapping>) -> ApplyAiImportRequest {
    ApplyAiImportRequest {
        episode_id: EpisodeId::new(),
        project_id: None,
        mappings,
        accept_as_is: false,
        edit_distance: 0,
        episode_groups: Vec::new(),
        shooting_days: Vec::new(),
        uncertainty_acknowledgements: Vec::new(),
        continuity_selections: Vec::new(),
    }
}

/// A `Create` mapping decision for `draft_ref`.
fn create_mapping(draft_ref: &str) -> ApplyMapping {
    ApplyMapping {
        draft_ref: draft_ref.to_owned(),
        decision: ApplyMappingDecision::Create,
        outfit_decisions: Vec::new(),
    }
}

/// Seed a job whose stored preview is `preview` (the generic
/// [`seed_applyable_script_job`] only varies the scene count).
async fn seed_applyable_preview(
    ports: &FakePorts,
    block_id: Option<BlockId>,
    preview: ScriptContext,
) -> AiImportJobId {
    let mut job = succeeded_job("placeholder");
    job.block_id = block_id;
    let handle = ports
        .ai_payload_store
        .put(
            job.id,
            serde_json::to_vec(&preview).expect("preview serializes"),
        )
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;
    job_id
}

/// The shared fixture of the issue #1047 refusal tests: `(ports, job id)` for a
/// job whose preview is `preview`, in a block the caller may write to.
async fn refusal_fixture(preview: ScriptContext) -> (FakePorts, AiImportJobId) {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_applyable_preview(&ports, Some(block_id), preview).await;
    (ports, job_id)
}

/// Dispatch `request` against `job_id` and return the rendered refusal.
async fn expect_apply_refusal(
    ports: FakePorts,
    job_id: AiImportJobId,
    request: ApplyAiImportRequest,
) -> api::problems::ProblemDetails {
    apply_ai_import::<FakePorts>(State(state(ports)), user(), Path(job_id), Json(request))
        .await
        .expect_err("the apply request must be refused")
        .into_problem()
}

/// The declared extension field `field` of `problem`.
fn problem_extension(problem: &api::problems::ProblemDetails, field: &str) -> serde_json::Value {
    let message = format!(
        "problem `{}` must carry the declared `{field}` extension (it used to answer `domain.validation`)",
        problem.code
    );
    problem
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(field))
        .cloned()
        .expect(&message)
}

#[tokio::test]
async fn apply_rejects_a_duplicate_mapping_with_its_own_code() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![draft_scene(0)])).await;
    let mappings = ports.ai_import_mapping.clone();

    let problem = expect_apply_refusal(
        ports,
        job_id,
        apply_request(vec![create_mapping("scene-0"), create_mapping("scene-0")]),
    )
    .await;

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-duplicate-mapping");
    assert_eq!(
        problem_extension(&problem, "draft_ref"),
        serde_json::json!("scene-0"),
        "the client points at the offending row"
    );
    // A refused request writes nothing, as before.
    assert!(
        mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .is_empty(),
        "a rejected apply must not write any mapping"
    );
}

#[tokio::test]
async fn apply_rejects_too_many_mappings_with_both_counts() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![draft_scene(0)])).await;

    let problem = expect_apply_refusal(
        ports,
        job_id,
        apply_request(vec![create_mapping("scene-0"), create_mapping("scene-1")]),
    )
    .await;

    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "ai-import.apply-mapping-count-exceeded");
    assert_eq!(
        problem_extension(&problem, "mapping_count"),
        serde_json::json!(2)
    );
    assert_eq!(
        problem_extension(&problem, "preview_scene_count"),
        serde_json::json!(1)
    );
}

#[tokio::test]
async fn apply_rejects_too_many_outfit_decisions_with_both_counts() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![draft_scene(0)])).await;
    let mut mapping = create_mapping("scene-0");
    mapping.outfit_decisions = vec![OutfitDecision {
        ordinal: 0,
        accepted: true,
    }];

    let problem = expect_apply_refusal(ports, job_id, apply_request(vec![mapping])).await;

    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(
        problem.code,
        "ai-import.apply-outfit-decision-count-exceeded"
    );
    assert_eq!(
        problem_extension(&problem, "decision_count"),
        serde_json::json!(1)
    );
    assert_eq!(
        problem_extension(&problem, "preview_outfit_count"),
        serde_json::json!(0)
    );
}

#[tokio::test]
async fn apply_rejects_a_duplicate_episode_group_decision() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![
        draft_scene_in_episode(0, 1),
        draft_scene_in_episode(1, 2),
    ]))
    .await;
    let mut request = apply_request(vec![create_mapping("scene-0")]);
    request.episode_groups = vec![
        ApplyEpisodeGroupRequest {
            episode_ref: "ep:1".to_owned(),
            target: EpisodeTarget::Create {
                number: 11,
                name: None,
            },
        },
        ApplyEpisodeGroupRequest {
            episode_ref: "ep:1".to_owned(),
            target: EpisodeTarget::Create {
                number: 12,
                name: None,
            },
        },
    ];

    let problem = expect_apply_refusal(ports, job_id, request).await;

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-duplicate-episode-group");
    assert_eq!(
        problem_extension(&problem, "episode_ref"),
        serde_json::json!("ep:1")
    );
}

#[tokio::test]
async fn apply_rejects_two_groups_creating_one_episode_number() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![
        draft_scene_in_episode(0, 1),
        draft_scene_in_episode(1, 2),
    ]))
    .await;
    let mut request = apply_request(vec![create_mapping("scene-0")]);
    request.episode_groups = vec![
        ApplyEpisodeGroupRequest {
            episode_ref: "ep:1".to_owned(),
            target: EpisodeTarget::Create {
                number: 42,
                name: None,
            },
        },
        ApplyEpisodeGroupRequest {
            episode_ref: "ep:2".to_owned(),
            target: EpisodeTarget::Create {
                number: 42,
                name: None,
            },
        },
    ];

    let problem = expect_apply_refusal(ports, job_id, request).await;

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-duplicate-create-number");
    assert_eq!(problem_extension(&problem, "number"), serde_json::json!(42));
}

#[tokio::test]
async fn apply_rejects_too_many_shooting_day_groups_with_both_counts() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![draft_scene(0)])).await;
    let mut request = apply_request(vec![create_mapping("scene-0")]);
    request.shooting_days = vec![ApplyShootingDayRequest {
        day_ref: "day:1".to_owned(),
        accepted: true,
    }];

    let problem = expect_apply_refusal(ports, job_id, request).await;

    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(
        problem.code,
        "ai-import.apply-shooting-day-group-count-exceeded"
    );
    assert_eq!(
        problem_extension(&problem, "day_group_count"),
        serde_json::json!(1)
    );
    assert_eq!(
        problem_extension(&problem, "preview_day_group_count"),
        serde_json::json!(0)
    );
}

#[tokio::test]
async fn apply_rejects_a_duplicate_shooting_day_group_decision() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![
        draft_scene_on_day(0, 1),
        draft_scene_on_day(1, 2),
    ]))
    .await;
    let mut request = apply_request(vec![create_mapping("scene-0")]);
    request.shooting_days = vec![
        ApplyShootingDayRequest {
            day_ref: "day:1".to_owned(),
            accepted: true,
        },
        ApplyShootingDayRequest {
            day_ref: "day:1".to_owned(),
            accepted: false,
        },
    ];

    let problem = expect_apply_refusal(ports, job_id, request).await;

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-duplicate-shooting-day-group");
    assert_eq!(
        problem_extension(&problem, "day_ref"),
        serde_json::json!("day:1")
    );
}

#[tokio::test]
async fn apply_rejects_a_shooting_day_group_the_preview_does_not_carry() {
    let (ports, job_id) = refusal_fixture(preview_with(vec![
        draft_scene_on_day(0, 1),
        draft_scene_on_day(1, 2),
    ]))
    .await;
    let mut request = apply_request(vec![create_mapping("scene-0")]);
    request.shooting_days = vec![ApplyShootingDayRequest {
        day_ref: "day:9".to_owned(),
        accepted: true,
    }];

    let problem = expect_apply_refusal(ports, job_id, request).await;

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-unknown-shooting-day-group");
    assert_eq!(
        problem_extension(&problem, "day_ref"),
        serde_json::json!("day:9")
    );
}

#[tokio::test]
async fn ai_config_lifecycle_runs_through_the_config_ports() {
    let ports = FakePorts::default();
    // The config handlers gate on the credential role only (ADR-027).
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    // The config's key is an active Neuralwatt credential owned by the caller
    // (issue #552) — the API-edge ownership pre-check resolves it before
    // dispatching the create.
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    // The replacement key is an active Ollama credential (issue #528) — the
    // API-edge pre-check resolves it before dispatching the update.
    ports
        .settings_repo
        .bind_vault_key(
            "replacement-vault-key",
            LlmProvider::Ollama.as_str(),
            TEST_SUB,
        )
        .await;
    let state = state(ports);

    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("credential-role member may create AI config");
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(commands.created.lock().await.len(), 1);

    // Seed the read model the way the projector would, so the ownership
    // checks on GET/PATCH/revoke have a row to resolve.
    repo.views.lock().await.insert(
        created.id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id: created.id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            // Stored prompt texts: issue #490 — the GET must expose them so
            // the configured/edit form can render what is persisted.
            prompts: HashMap::from([
                (DocumentKind::Script, "script-prompt".to_owned()),
                (DocumentKind::Schedule, "schedule-prompt".to_owned()),
            ]),
            prompt_kinds: vec![DocumentKind::Script, DocumentKind::Schedule],
            // Both stored texts are non-blank, so both are pinned to a snapshot
            // rather than following the deployment default (design D6). Seeded in
            // the order the production view emits (sorted by `kind.as_str()`).
            stored_prompt_kinds: vec![DocumentKind::Schedule, DocumentKind::Script],
            vault_key_id: "vault-key".to_owned(),
            version: created.version,
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );

    let (status, Json(view)) =
        get_ai_config::<FakePorts>(State(state.clone()), user(), Path(created.id))
            .await
            .expect("owner may read their config");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view.id, created.id);
    // The stored prompt TEXTS round-trip through the read view (issue
    // #490) — not just the active kinds.
    assert_eq!(
        view.prompts.get(&DocumentKind::Script).map(String::as_str),
        Some("script-prompt")
    );
    assert_eq!(
        view.prompts
            .get(&DocumentKind::Schedule)
            .map(String::as_str),
        Some("schedule-prompt")
    );
    // Design D6: both texts are stored, so both are pinned to a snapshot rather
    // than following the deployment default — the surface has to say so, or an
    // operator hardening `default_ai_prompts.toml` believes their imports picked
    // it up. Observed live: a config kept the previous three-line prompt and
    // silently ignored a hardened one, costing a whole test round.
    assert!(
        view.stored_prompt_kinds.contains(&DocumentKind::Script)
            && view.stored_prompt_kinds.contains(&DocumentKind::Schedule),
        "a non-blank stored prompt must be reported as in effect: {:?}",
        view.stored_prompt_kinds
    );
    // Design D6: the read view must also say that these are *stored* snapshots,
    // i.e. that this configuration will not follow a later hardening of the
    // deployment default. Without the flag the override is invisible — the exact
    // live failure where a stale three-line prompt silently beat a hardened
    // default for a whole test round.
    let stored: Vec<&str> = view
        .stored_prompt_kinds
        .iter()
        .map(|kind| kind.as_str())
        .collect();
    assert_eq!(
        stored,
        vec![
            DocumentKind::Schedule.as_str(),
            DocumentKind::Script.as_str()
        ],
        "both kinds are pinned to a stored prompt and must be reported as such"
    );

    let (status, Json(_)) = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(created.id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Ollama,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "replacement-vault-key".to_owned(),
            version: created.version,
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("owner may update their config");
    assert_eq!(status, StatusCode::OK);
    let updated = commands.updated.lock().await;
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].provider, LlmProvider::Ollama);
    assert_eq!(updated[0].vault_key_id, "replacement-vault-key");
    drop(updated);

    let (status, Json(_)) = revoke_ai_config::<FakePorts>(
        State(state),
        user(),
        Path(created.id),
        Json(RevokeAiConfigRequest {
            version: AggregateVersion(created.version.0 + 1),
        }),
    )
    .await
    .expect("owner may revoke their config");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(commands.revoked.lock().await.len(), 1);
}

/// Issue #769: a configured Decision Model must reach the write command and be
/// readable back through the read view. The reported defect was a *silent* loss —
/// the client believed the triple was saved while the backend held none — so
/// both halves of the round trip are pinned here: the command the handler
/// dispatches and the view the API serves.
#[tokio::test]
async fn ai_config_persists_and_returns_the_decision_triple() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    // Same-key reuse: the decision provider equals the extraction provider, so
    // the extraction credential may double as the decision credential.
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::EURouter.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    // (1) CREATE carries the triple into the dispatched command.
    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-large-3".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: Some(LlmProvider::EURouter),
            decision_model: Some("clef-flash".to_owned()),
            decision_vault_key_id: Some("vault-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("credential-role member may create a config with a decision model");
    assert_eq!(status, StatusCode::CREATED);
    {
        let created_commands = commands.created.lock().await;
        let command = created_commands
            .last()
            .expect("create must dispatch a command");
        assert_eq!(command.decision_provider, Some(LlmProvider::EURouter));
        assert_eq!(command.decision_model.as_deref(), Some("clef-flash"));
        assert_eq!(command.decision_vault_key_id.as_deref(), Some("vault-key"));
    }

    // (2) The read view returns the stored triple (what the projector writes).
    repo.views.lock().await.insert(
        created.id,
        AiConfigView {
            id: created.id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-large-3".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: Some(LlmProvider::EURouter),
            decision_model: Some("clef-flash".to_owned()),
            decision_vault_key_id: Some("vault-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            version: created.version,
            revoked: false,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let (status, Json(view)) =
        get_ai_config::<FakePorts>(State(state.clone()), user(), Path(created.id))
            .await
            .expect("owner may read their config");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view.decision_provider, Some(LlmProvider::EURouter));
    assert_eq!(view.decision_model.as_deref(), Some("clef-flash"));
    assert_eq!(view.decision_vault_key_id.as_deref(), Some("vault-key"));

    // (3) PATCH adds the triple to a config that had none — the exact shape of
    // the reported case (an existing config, later given a Decision Model).
    let bare_id = Uuid::now_v7();
    repo.views.lock().await.insert(
        bare_id,
        AiConfigView {
            id: bare_id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-large-3".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            version: AggregateVersion::INITIAL,
            revoked: false,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let (status, Json(patched_version)) = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(bare_id),
        Json(UpdateAiConfigRequest {
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-large-3".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: None,
            decision_provider: Some(Some(LlmProvider::EURouter)),
            decision_model: Some(Some("clef-flash".to_owned())),
            decision_vault_key_id: Some(Some("vault-key".to_owned())),
            reasoning_effort: None,
            version: AggregateVersion::INITIAL,
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("owner may add a decision model to an existing config");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        patched_version,
        AggregateVersion(AggregateVersion::INITIAL.0 + 1),
        "a decision-model save must append a new aggregate version"
    );
    {
        let updated_commands = commands.updated.lock().await;
        let command = updated_commands
            .last()
            .expect("update must dispatch a command");
        assert_eq!(command.decision_provider, Some(Some(LlmProvider::EURouter)));
        assert_eq!(command.decision_model, Some(Some("clef-flash".to_owned())));
        assert_eq!(
            command.decision_vault_key_id,
            Some(Some("vault-key".to_owned()))
        );
    }
}

/// Issue #968: the zero-data-retention attestation must survive the API edge in
/// BOTH directions — create carries the request value into the command, and a
/// PATCH that OMITS the field dispatches `None` (keep the stored attestation)
/// rather than a silent `false` that would revoke it.
#[tokio::test]
async fn ai_config_carries_the_zdr_attestation_into_the_command() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Nebius.as_str(), TEST_SUB)
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    let state = state(ports);

    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Nebius,
            assistant_model: "Qwen/Qwen3.8-27B".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: true,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("credential-role member may attest ZDR");
    assert_eq!(status, StatusCode::CREATED);
    {
        let created_commands = commands.created.lock().await;
        let command = created_commands
            .last()
            .expect("create dispatches a command");
        assert!(
            command.zdr_attested,
            "the operator's attestation must reach the aggregate"
        );
    }

    repo.views.lock().await.insert(
        created.id,
        AiConfigView {
            id: created.id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Nebius,
            assistant_model: "Qwen/Qwen3.8-27B".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: true,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
            version: created.version,
            revoked: false,
        },
    );
    let (status, Json(view)) =
        get_ai_config::<FakePorts>(State(state.clone()), user(), Path(created.id))
            .await
            .expect("owner may read their config");
    assert_eq!(status, StatusCode::OK);
    assert!(view.zdr_attested, "the view must echo the attestation");

    // An unrelated PATCH (prompt-only edit) omits the field: the handler must
    // dispatch `None` so the aggregate keeps the stored attestation.
    let (status, _) = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(created.id),
        Json(UpdateAiConfigRequest {
            provider: LlmProvider::Nebius,
            assistant_model: "Qwen/Qwen3.8-27B".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: None,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
            version: created.version,
        }),
    )
    .await
    .expect("owner may patch their config");
    assert_eq!(status, StatusCode::OK);
    {
        let updated_commands = commands.updated.lock().await;
        let command = updated_commands
            .last()
            .expect("update dispatches a command");
        assert_eq!(
            command.zdr_attested, None,
            "an omitted attestation must stay omitted, never a silent `false`"
        );
    }
}

/// Review finding 7: the level the USER picked must survive the API edge. The
/// aggregate tests assert events and the widget tests assert the Dart request —
/// neither pins the command the handler actually dispatches, so a dropped request
/// field would leave every one of them green while the user's choice silently
/// became `auto`.
#[tokio::test]
async fn ai_config_carries_an_explicit_reasoning_effort_into_the_command() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    // `mistral-small-4` is a EURouter model that DECLARES `reasoning_effort`
    // (`low|medium|high`), so an explicit level is valid for this pair.
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::EURouter.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Low,
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-small-4".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("a declared level is accepted");
    assert_eq!(status, StatusCode::CREATED);
    {
        let created_commands = commands.created.lock().await;
        let command = created_commands
            .last()
            .expect("create must dispatch a command");
        assert_eq!(
            command.reasoning_effort,
            breakdown_core::ai::ReasoningEffortChoice::Low,
            "the request field must reach the command, not be dropped"
        );
    }

    // The read model the projector would have written, so the PATCH can resolve
    // the owner and the stored version.
    repo.views.lock().await.insert(
        created.id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Low,
            id: created.id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-small-4".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            version: created.version,
            revoked: false,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );

    let (status, Json(_)) = update_ai_config::<FakePorts>(
        State(state),
        user(),
        Path(created.id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            // An explicit replacement level (the tri-state outer `Some`).
            reasoning_effort: Some(breakdown_core::ai::ReasoningEffortChoice::Medium),
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-small-4".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            version: created.version,
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("the owner may replace the level");
    assert_eq!(status, StatusCode::OK);
    let updated = commands.updated.lock().await;
    assert_eq!(
        updated
            .last()
            .expect("update must dispatch a command")
            .reasoning_effort,
        Some(breakdown_core::ai::ReasoningEffortChoice::Medium),
        "the PATCH value must reach the command"
    );
}

/// The other half (finding 7): an undeclared level is refused as the REGISTERED
/// problem — RFC 9457, `422`, `ai-config.reasoning-effort-unsupported` — and no
/// command is dispatched, so no event is ever appended.
#[tokio::test]
async fn an_undeclared_reasoning_effort_is_the_registered_422() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // The credential is valid; the PAIR is what cannot honour the level:
    // `mistral-large-3` publishes no `reasoning_effort` for EURouter.
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::EURouter.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Low,
            provider: LlmProvider::EURouter,
            assistant_model: "mistral-large-3".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("an undeclared level must not be persisted")
    .into_problem();

    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "ai-config.reasoning-effort-unsupported");
    assert!(
        !problem.detail.is_empty(),
        "the detail is localized (ADR-031 D5)"
    );
    assert!(
        commands.created.lock().await.is_empty(),
        "a rejected save must not append an event"
    );
}

#[tokio::test]
async fn ai_config_update_rejects_vault_key_from_another_provider() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // The key IS a real credential — it just belongs to OpenAI, not to the
    // Ollama provider the request pairs it with.
    ports
        .settings_repo
        .bind_vault_key("openai-vault-key", LlmProvider::OpenAI.as_str(), TEST_SUB)
        .await;
    let id = Uuid::now_v7();
    ports.ai_config_repo.views.lock().await.insert(
        id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: vec![],
            stored_prompt_kinds: vec![],
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let state = state(ports);

    let problem = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Ollama,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "openai-vault-key".to_owned(),
            version: AggregateVersion(2),
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect_err("a key bound to another provider must not be paired with it")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-config.provider-mismatch");
    // The command was never dispatched — no write-side event.
    assert!(commands.updated.lock().await.is_empty());
}

#[tokio::test]
async fn ai_config_update_rejects_unknown_vault_key() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // No credential is registered for this key (never created, purged, or a
    // projection miss) — the ownership pre-check fails closed into the same
    // 403 the create path emits, so the update route cannot be used as a
    // key-existence oracle (unknown vs. foreign must be indistinguishable,
    // issue #552 review).
    let id = Uuid::now_v7();
    ports.ai_config_repo.views.lock().await.insert(
        id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: vec![],
            stored_prompt_kinds: vec![],
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let state = state(ports);

    let problem = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Ollama,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "never-vaulted-key".to_owned(),
            version: AggregateVersion(2),
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect_err("an unknown vault key must not be persisted")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.vault-key-forbidden");
    assert!(commands.updated.lock().await.is_empty());
}

#[tokio::test]
async fn ai_config_update_keeps_unchanged_vault_key_without_binding_lookup() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // NO credential is registered for the currently bound key: an unchanged
    // key must not be re-validated, so a prompt/model-only edit cannot be
    // blocked by a projection miss (the aggregate remains the authority for
    // the provider/key pairing).
    let id = Uuid::now_v7();
    ports.ai_config_repo.views.lock().await.insert(
        id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: vec![],
            stored_prompt_kinds: vec![],
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let state = state(ports);

    let (status, Json(_)) = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("an unchanged key keeps the prompt/model edit working");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(commands.updated.lock().await.len(), 1);
}

#[tokio::test]
async fn ai_config_version_conflict_is_scoped_409() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    *commands.version_conflict.lock().await = true;
    let id = Uuid::now_v7();
    // Seed the read-model row so the ownership check is satisfied.
    ports.ai_config_repo.views.lock().await.insert(
        id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: vec![],
            stored_prompt_kinds: vec![],
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let state = state(ports);

    let problem = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect_err("a stale version must surface as a scoped version conflict")
    .into_problem();
    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-config.version-mismatch");
    // The typed S0 extensions are preserved alongside the scoped code.
    let extensions = problem
        .extensions
        .as_ref()
        .expect("version conflict carries typed extensions");
    assert_eq!(extensions["expected_version"], 2);
    assert_eq!(extensions["current_version"], 3);
    assert!(!problem.detail.is_empty());
}
#[tokio::test]
async fn get_ai_config_denies_a_foreign_owner() {
    let ports = FakePorts::default();
    // Seed the credential role so the denial exercises the ownership check,
    // not the credential gate (issue #348 fail-closed fakes).
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let id = Uuid::now_v7();
    ports.ai_config_repo.views.lock().await.insert(
        id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id,
            user_id: UserId::from_sub("someone-else"),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: vec![],
            stored_prompt_kinds: vec![],
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion::INITIAL,
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );

    let problem = get_ai_config::<FakePorts>(State(state(ports)), user(), Path(id))
        .await
        .expect_err("a foreign owner must be denied")
        .into_problem();
    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.forbidden");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn ai_config_creation_is_denied_without_the_credential_role() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Ok(false));

    let problem = create_ai_config::<FakePorts>(
        State(state(ports)),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("a non-credential-role caller must be denied")
    .into_problem();
    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.forbidden");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn ai_upload_is_feature_disabled_when_the_feature_is_disabled() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    let state = AppState::with_ai_import(
        ports,
        /*ai_import_enabled=*/ false,
        /*max_document_bytes=*/ 4096,
        Vec::new(),
    );

    let problem = upload_ai_script::<FakePorts>(
        State(state),
        user(),
        pdf_headers(block_id),
        api::problems::Bytes(axum::body::Bytes::from_static(b"%PDF")),
    )
    .await
    .expect_err("the disabled feature must hide the route")
    .into_problem();
    assert_eq!(problem.status, StatusCode::NOT_FOUND.as_u16());
    assert_eq!(problem.code, "ai-import.disabled");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

/// Seed a succeeded schedule job holding `payload` bytes verbatim.
async fn seed_schedule_job_with_payload(ports: &FakePorts, payload: Vec<u8>) -> AiImportJobId {
    let now = Timestamp::now();
    let mut job = succeeded_job("placeholder");
    job.document_kind = DocumentKind::Schedule;
    job.source_format = SourceFormat::Csv;
    job.created_at = now;
    job.updated_at = now;
    let handle = ports
        .ai_payload_store
        .put(job.id, payload)
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;
    job_id
}

async fn preview_body(ports: FakePorts, job_id: AiImportJobId) -> AiImportPreviewResponse {
    let response = get_ai_import_preview::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect("preview should be served");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("preview body should read");
    serde_json::from_slice(&body).expect("preview body is the typed envelope")
}

#[tokio::test]
async fn get_ai_import_preview_serves_merged_schedule_payload() {
    let ports = FakePorts::default();
    let payload = serde_json::to_vec(&MergedPreview::default()).expect("preview serializes");
    let job_id = seed_schedule_job_with_payload(&ports, payload).await;

    let typed = preview_body(ports, job_id).await;
    assert_eq!(typed.document_kind, DocumentKind::Schedule);
    assert!(
        matches!(typed.preview, AiPreviewPayload::Merged(_)),
        "post-merge schedule payload must surface as the merged variant"
    );
}

#[tokio::test]
async fn get_ai_import_preview_serves_raw_schedule_payload() {
    let ports = FakePorts::default();
    let payload = serde_json::to_vec(&ShootingSchedule::default()).expect("preview serializes");
    let job_id = seed_schedule_job_with_payload(&ports, payload).await;

    let typed = preview_body(ports, job_id).await;
    assert!(
        matches!(typed.preview, AiPreviewPayload::Schedule(_)),
        "pre-merge schedule payload must surface as the schedule variant"
    );
}

#[tokio::test]
async fn get_ai_import_preview_rejects_an_unparseable_payload() {
    let ports = FakePorts::default();
    let job_id = seed_schedule_job_with_payload(&ports, b"not json at all".to_vec()).await;

    let problem = get_ai_import_preview::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect_err("a corrupt preview must not be served untyped")
        .into_problem();
    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "domain.validation");
    assert!(!problem.detail.is_empty());
}

fn jobs_query(limit: Option<i64>, offset: Option<i64>) -> Query<ListParams> {
    Query(ListParams {
        limit,
        offset,
        episode_id: None,
        season_id: None,
        project_id: None,
    })
}

/// Read a `no_store_json` list response: assert the anti-cache header, then
/// return the status and the deserialized JSON body.
async fn read_no_store_list<T: serde::de::DeserializeOwned>(
    response: axum::response::Response,
) -> (StatusCode, T) {
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store"),
        "authenticated AI lists must not be cacheable"
    );
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("list body should read");
    let value = serde_json::from_slice(&body).expect("list body is JSON");
    (status, value)
}

/// Seed a block in a fresh season *without* granting the caller a role there,
/// so the AI season gate denies jobs pointing at it (fail-closed fakes,
/// issue #348).
async fn seed_denied_block(ports: &FakePorts) -> BlockId {
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    ports.block_repo.blocks.lock().await.insert(
        block_id.0,
        BlockView {
            id: block_id.0,
            season_id: SeasonId::new(),
            project_id: ProjectId::new(),
            number: 1,
            start_date: None,
            end_date: None,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    block_id
}

#[tokio::test]
async fn list_ai_import_jobs_returns_only_the_caller_jobs_newest_first() {
    let ports = FakePorts::default();
    let base = Timestamp::now();
    let mut first = succeeded_job("ai-preview/first");
    first.created_at = base;
    first.updated_at = base;
    let mut second = succeeded_job("ai-preview/second");
    second.created_at = base + SignedDuration::from_secs(10);
    second.updated_at = second.created_at;
    let mut foreign = succeeded_job("ai-preview/foreign");
    foreign.user_id = UserId::from_sub("someone-else");
    let second_id = second.id;
    let first_id = first.id;
    ports.ai_import_queue.seed(first).await;
    ports.ai_import_queue.seed(second).await;
    ports.ai_import_queue.seed(foreign).await;

    let response =
        list_ai_import_jobs::<FakePorts>(State(state(ports)), user(), jobs_query(None, None))
            .await
            .expect("owner should list their own jobs");
    let (status, jobs): (StatusCode, Vec<AiImportJobResponse>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        jobs.iter().map(|entry| entry.job.id).collect::<Vec<_>>(),
        vec![second_id, first_id],
        "jobs must be newest-first and scoped to the caller"
    );
}

#[tokio::test]
async fn list_ai_import_jobs_honors_pagination() {
    let ports = FakePorts::default();
    let base = Timestamp::now();
    for index in 0..3 {
        let mut job = succeeded_job(&format!("ai-preview/{index}"));
        job.created_at = base + SignedDuration::from_secs(index);
        job.updated_at = job.created_at;
        ports.ai_import_queue.seed(job).await;
    }

    let response = list_ai_import_jobs::<FakePorts>(
        State(state(ports.clone())),
        user(),
        jobs_query(Some(1), Some(1)),
    )
    .await
    .expect("pagination should select the middle row");
    let (status, page): (StatusCode, Vec<AiImportJobResponse>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page.len(), 1);
}

#[tokio::test]
async fn list_ai_import_jobs_paginates_visible_rows_after_the_season_gate() {
    let ports = FakePorts::default();
    let denied_block = seed_denied_block(&ports).await;
    let base = Timestamp::now();
    let mut denied_newest = succeeded_job("ai-preview/denied-newest");
    denied_newest.block_id = Some(denied_block);
    denied_newest.created_at = base + SignedDuration::from_secs(30);
    denied_newest.updated_at = denied_newest.created_at;
    let mut denied_older = succeeded_job("ai-preview/denied-older");
    denied_older.block_id = Some(denied_block);
    denied_older.created_at = base + SignedDuration::from_secs(20);
    denied_older.updated_at = denied_older.created_at;
    let mut allowed_newer = succeeded_job("ai-preview/allowed-newer");
    allowed_newer.created_at = base + SignedDuration::from_secs(10);
    allowed_newer.updated_at = allowed_newer.created_at;
    let mut allowed_older = succeeded_job("ai-preview/allowed-older");
    allowed_older.created_at = base;
    allowed_older.updated_at = base;
    let allowed_newer_id = allowed_newer.id;
    let allowed_older_id = allowed_older.id;
    for job in [denied_newest, denied_older, allowed_newer, allowed_older] {
        ports.ai_import_queue.seed(job).await;
    }

    // Two denied rows precede the allowed ones in stored order; the visible
    // page must still fill from the allowed rows (previously: empty page).
    let response = list_ai_import_jobs::<FakePorts>(
        State(state(ports.clone())),
        user(),
        jobs_query(Some(2), Some(0)),
    )
    .await
    .expect("denied rows must not punch holes in the page");
    let (status, jobs): (StatusCode, Vec<AiImportJobResponse>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        jobs.iter().map(|entry| entry.job.id).collect::<Vec<_>>(),
        vec![allowed_newer_id, allowed_older_id],
        "pagination must slice visible rows, not stored rows"
    );

    // The offset counts visible rows, not stored rows.
    let response =
        list_ai_import_jobs::<FakePorts>(State(state(ports)), user(), jobs_query(Some(1), Some(1)))
            .await
            .expect("offset must skip visible rows");
    let (status, jobs): (StatusCode, Vec<AiImportJobResponse>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        jobs.iter().map(|entry| entry.job.id).collect::<Vec<_>>(),
        vec![allowed_older_id],
        "offset must skip visible rows, not stored rows"
    );
}

#[tokio::test]
async fn list_ai_import_jobs_scans_past_a_full_denied_page() {
    let ports = FakePorts::default();
    let denied_block = seed_denied_block(&ports).await;
    let base = Timestamp::now();
    // One full scan window of denied rows: the visible scan must advance to
    // the next stored page instead of stopping at the first page boundary.
    for index in 0..100 {
        let mut denied = succeeded_job(&format!("ai-preview/denied-{index}"));
        denied.block_id = Some(denied_block);
        denied.created_at = base + SignedDuration::from_secs(index + 1);
        denied.updated_at = denied.created_at;
        ports.ai_import_queue.seed(denied).await;
    }
    let mut allowed = succeeded_job("ai-preview/allowed");
    allowed.created_at = base;
    allowed.updated_at = base;
    let allowed_id = allowed.id;
    ports.ai_import_queue.seed(allowed).await;

    let response =
        list_ai_import_jobs::<FakePorts>(State(state(ports)), user(), jobs_query(None, None))
            .await
            .expect("the scan must reach past the denied page");
    let (status, jobs): (StatusCode, Vec<AiImportJobResponse>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        jobs.iter().map(|entry| entry.job.id).collect::<Vec<_>>(),
        vec![allowed_id],
        "the visible scan must advance past a full page of denied rows"
    );
}

#[tokio::test]
async fn list_ai_import_jobs_hides_jobs_losing_the_season_gate() {
    let ports = FakePorts::default();
    let mut gated = succeeded_job("ai-preview/gated");
    gated.block_id = Some(BlockId::from_uuid(Uuid::now_v7()));
    ports.ai_import_queue.seed(gated).await;
    let plain = succeeded_job("ai-preview/plain");
    ports.ai_import_queue.seed(plain).await;
    // Revoke the season role: the block-scoped job must drop out of the
    // list while the block-less job stays visible.
    *ports.membership_repo.piece_role_override.lock().await = Some(Ok(false));

    let response =
        list_ai_import_jobs::<FakePorts>(State(state(ports)), user(), jobs_query(None, None))
            .await
            .expect("gate denials must skip rows, not fail the list");
    let (status, jobs): (StatusCode, Vec<AiImportJobResponse>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].job.preview_handle.as_deref(),
        Some("ai-preview/plain")
    );
}

fn config_view(user_sub: &str) -> AiConfigView {
    AiConfigView {
        decision_provider: None,
        decision_model: None,
        decision_vault_key_id: None,
        reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
        id: Uuid::now_v7(),
        user_id: UserId::from_sub(user_sub),
        provider: LlmProvider::Neuralwatt,
        assistant_model: "assistant".to_owned(),
        image_model: None,
        prompts: HashMap::new(),
        prompt_kinds: vec![],
        stored_prompt_kinds: vec![],
        vault_key_id: "vault-key".to_owned(),
        version: AggregateVersion::INITIAL,
        revoked: false,
        cost_display_preference: CostDisplayPreference::Token,
        zdr_attested: false,
        vision_provider: None,
        vision_model: None,
        vision_vault_key_id: None,
        vision_zdr_attested: false,
    }
}

#[tokio::test]
async fn list_ai_configs_returns_only_the_caller_configs() {
    let ports = FakePorts::default();
    // Seed-backed allow (issue #348): without a credential-role row the
    // fail-closed fake denies with 403 before reaching the list.
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let mine = config_view(TEST_SUB);
    let mine_id = mine.id;
    let foreign = config_view("someone-else");
    ports
        .ai_config_repo
        .views
        .lock()
        .await
        .insert(mine_id, mine);
    ports
        .ai_config_repo
        .views
        .lock()
        .await
        .insert(foreign.id, foreign);

    let response =
        list_ai_configs::<FakePorts>(State(state(ports)), user(), jobs_query(None, None))
            .await
            .expect("credential-role member should discover their configs");
    let (status, views): (StatusCode, Vec<AiConfigView>) = read_no_store_list(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        views.iter().map(|view| view.id).collect::<Vec<_>>(),
        vec![mine_id],
        "config discovery must be scoped to the caller"
    );
}

#[tokio::test]
async fn list_ai_configs_is_denied_without_the_credential_role() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Ok(false));

    let problem = list_ai_configs::<FakePorts>(State(state(ports)), user(), jobs_query(None, None))
        .await
        .expect_err("a non-credential-role caller must be denied")
        .into_problem();
    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.forbidden");
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn ai_config_create_rejects_a_foreign_vault_key() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // The key IS a real, active credential of the requested provider — but it
    // belongs to another user. Owning it, not provider pairing, is what the
    // create path checks (issue #552).
    ports
        .settings_repo
        .bind_vault_key(
            "foreign-vault-key",
            LlmProvider::Neuralwatt.as_str(),
            "someone-else",
        )
        .await;
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "foreign-vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("a foreign credential binding must not be usable by another user")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.vault-key-forbidden");
    // The command was never dispatched — no write-side event.
    assert!(commands.created.lock().await.is_empty());
}

#[tokio::test]
async fn ai_config_create_rejects_an_unknown_vault_key_fail_closed() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // No binding exists for this key (unknown owner ⇒ unknown binding) — the
    // ownership pre-check fails closed; the worker never sees the config.
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "never-vaulted-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("an unknown vault key must be rejected at the edge")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.vault-key-forbidden");
    assert!(commands.created.lock().await.is_empty());
}

#[tokio::test]
async fn ai_config_update_rejects_a_foreign_replacement_vault_key() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    // Real, active, RIGHT-provider credential — owned by someone else. The
    // ownership check must fire before the provider check (issue #552).
    ports
        .settings_repo
        .bind_vault_key(
            "foreign-vault-key",
            LlmProvider::Ollama.as_str(),
            "someone-else",
        )
        .await;
    let id = Uuid::now_v7();
    ports.ai_config_repo.views.lock().await.insert(
        id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: vec![],
            stored_prompt_kinds: vec![],
            vault_key_id: "vault-key".to_owned(),
            version: AggregateVersion(2),
            revoked: false,
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );
    let state = state(ports);

    let problem = update_ai_config::<FakePorts>(
        State(state),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Ollama,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "foreign-vault-key".to_owned(),
            version: AggregateVersion(2),
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect_err("a foreign credential binding must not become this config's key")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.vault-key-forbidden");
    assert!(commands.updated.lock().await.is_empty());
}

// ===========================================================================
// Episode groups on the apply endpoint (issue #581)
// ===========================================================================

/// Seed a succeeded script job whose preview carries `scene_count` rows, the
/// first of which belongs to episode group `ep:7`.
async fn seed_episode_grouped_script_job(
    ports: &FakePorts,
    block_id: Option<BlockId>,
    scene_count: usize,
) -> AiImportJobId {
    let preview = ScriptContext {
        block_number: None,
        title: Some("grouped script".to_owned()),
        scenes: (0..scene_count)
            .map(|i| DraftScene {
                draft_ref: format!("scene-{i}"),
                scene_number: Some(i as u32 + 1),
                episode: Some(breakdown_core::ai::DraftEpisode {
                    number: Some(7),
                    title: None,
                }),
                ..DraftScene::default()
            })
            .collect(),
        uncertainties: vec![],
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let mut job = succeeded_job("placeholder");
    job.block_id = block_id;
    let handle = ports
        .ai_payload_store
        .put(
            job.id,
            serde_json::to_vec(&preview).expect("preview serializes"),
        )
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;
    job_id
}

fn create_group_request(number: i32) -> ApplyEpisodeGroupRequest {
    ApplyEpisodeGroupRequest {
        episode_ref: "ep:7".to_owned(),
        target: EpisodeTarget::Create {
            number,
            name: Some("Episode 7".to_owned()),
        },
    }
}

#[tokio::test]
async fn apply_ai_import_rejects_an_episode_group_the_preview_does_not_carry() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    // The preview carries ONE group (ep:7), so the count bound cannot fire and
    // the unknown-ref branch is the one under test (issue #1047).
    let job_id = seed_episode_grouped_script_job(&ports, Some(block_id), 1).await;
    let mut unknown = create_group_request(9);
    unknown.episode_ref = "ep:9".to_owned();

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: vec![unknown],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("unknown group must be rejected")
    .into_problem();
    // Issue #1047: the opposite staleness direction of
    // `ai-import.apply-missing-episode-group` — its own code, naming the group.
    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-unknown-episode-group");
    assert_eq!(
        problem_extension(&problem, "episode_ref"),
        serde_json::json!("ep:9")
    );
}

#[tokio::test]
async fn apply_ai_import_prechecks_a_taken_episode_number_with_409() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_episode_grouped_script_job(&ports, Some(block_id), 1).await;
    // Seed the apply's target episode (pinned into the job's block) and a
    // sibling of the SAME series already using number 7 — the number the
    // create group wants. The sibling lives in a DIFFERENT block (issue
    // #705's shape: project-global numbering collides across blocks), so the
    // 409's `existing_block_id` must carry that foreign home block.
    let project_id = ProjectId::from_uuid(Uuid::now_v7());
    let other_block = BlockId::from_uuid(Uuid::now_v7());
    let target = EpisodeView {
        id: Uuid::now_v7(),
        block_id,
        project_id,
        number: 1,
        name: None,
        version: AggregateVersion::INITIAL,
        updated_at: jiff::Timestamp::now(),
    };
    let taken = EpisodeView {
        id: Uuid::now_v7(),
        block_id: other_block,
        project_id,
        number: 7,
        name: None,
        version: AggregateVersion::INITIAL,
        updated_at: jiff::Timestamp::now(),
    };
    let taken_id = taken.id;
    ports
        .episode_repo
        .episodes
        .lock()
        .await
        .insert(target.id, target.clone());
    ports
        .episode_repo
        .episodes
        .lock()
        .await
        .insert(taken.id, taken);

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::from_uuid(target.id),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: vec![create_group_request(7)],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("taken episode number must be a clean 409")
    .into_problem();
    // #404 doctrine: the API-edge pre-check is advisory; the projection
    // unique index stays authoritative.
    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "episode.number-already-exists");
    // Issue #665: the S1 `existing_episode_id` extension carries the existing
    // episode's id, so the client can offer assign-existing in one tap.
    assert_eq!(
        problem
            .extensions
            .as_ref()
            .and_then(|ext| ext.get("existing_episode_id"))
            .and_then(|value| value.as_str()),
        Some(taken_id.to_string().as_str())
    );
    assert_eq!(
        problem
            .extensions
            .as_ref()
            .and_then(|ext| ext.get("number"))
            .and_then(serde_json::Value::as_i64),
        Some(7)
    );
    // Issue #705: the S1 `existing_block_id` extension carries the
    // conflicting episode's home block — a DIFFERENT one than the job's, so
    // the client can offer the scope-switch recovery instead of the
    // assign-existing tap that would 403 at the cross-block IDOR gate.
    assert_eq!(
        problem
            .extensions
            .as_ref()
            .and_then(|ext| ext.get("existing_block_id"))
            .and_then(|value| value.as_str()),
        Some(other_block.0.to_string().as_str())
    );
    // The pre-check fires BEFORE any dispatch: nothing was created.
    assert!(
        ports.episode_commands.created.lock().await.is_empty(),
        "a 409 pre-check must not create an episode"
    );
}

/// Seed a **block-less** succeeded job whose target names `season_id` and no
/// block — the state the block-less upload introduces (issue #829).
async fn seed_blockless_script_job(ports: &FakePorts, season_id: SeasonId) -> AiImportJobId {
    let job_id = seed_episode_grouped_script_job(ports, None, 1).await;
    let mut job = ports
        .ai_import_queue
        .get(job_id)
        .await
        .expect("queue read")
        .expect("seeded job");
    job.target = Some(AiImportTarget {
        season_id,
        season_number: 7,
        block_number: None,
    });
    ports.ai_import_queue.seed(job).await;
    job_id
}

/// Issue #829 (CodeRabbit review, the F1 regression): reading a block-less job's
/// preview is SEASON-scoped. Before this change `authorize_ai_job` skipped the
/// season policy entirely when the job had no block, which made the block-less
/// upload an authorization bypass for the job and its preview.
#[tokio::test]
async fn get_ai_import_preview_refuses_a_blockless_job_without_a_season_role() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    // The season exists, but the caller holds no membership in it.
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id: ProjectId::new(),
            number: 7,
            title: None,
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    let job_id = seed_blockless_script_job(&ports, season_id).await;

    let problem = get_ai_import_preview::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(AiImportJobId::from_uuid(job_id.as_uuid())),
    )
    .await
    .expect_err("a block-less job is scoped by its target season, not owner-only")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
}

/// Issue #829 (CodeRabbit review): an apply of a block-less job is refused until
/// a target block is attached, naming the season so the client can route to the
/// target card. The CWE-639 guard keeps one meaning because it never has to be
/// skipped, and nothing is dispatched.
#[tokio::test]
async fn apply_ai_import_refuses_a_blockless_job_without_a_target() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let job_id = seed_blockless_script_job(&ports, season_id).await;
    let episode_id = EpisodeId::new();
    ports.episode_repo.episodes.lock().await.insert(
        episode_id.0,
        EpisodeView {
            id: episode_id.0,
            block_id: BlockId::from_uuid(Uuid::now_v7()),
            project_id: ProjectId::from_uuid(Uuid::now_v7()),
            number: 294,
            name: None,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id,
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("an unattached target must block the apply")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.target-missing");
    assert_eq!(
        problem
            .extensions
            .as_ref()
            .and_then(|ext| ext.get("season_id"))
            .and_then(|value| value.as_str()),
        Some(season_id.0.to_string().as_str())
    );
}

/// Seed a block belonging to `season_id` — the attach target of the tests below.
async fn seed_block_in_season(ports: &FakePorts, season_id: SeasonId, number: i32) -> BlockId {
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    let project_id = ports
        .season_repo
        .seasons
        .lock()
        .await
        .get(&season_id.0)
        .map_or_else(ProjectId::new, |season| season.project_id);
    ports.block_repo.blocks.lock().await.insert(
        block_id.0,
        BlockView {
            id: block_id.0,
            season_id,
            project_id,
            number,
            start_date: None,
            end_date: None,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    block_id
}

fn target_request(block_id: BlockId) -> AiImportTargetRequest {
    AiImportTargetRequest { block_id }
}

/// Issue #829: the attach fills in the write target of a block-less job — the
/// block id AND the number the visible snapshot renders, in one write.
#[tokio::test]
async fn put_ai_import_job_target_attaches_the_block() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let job_id = seed_blockless_script_job(&ports, season_id).await;
    let queue = ports.ai_import_queue.clone();

    let (status, Json(response)) = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect("the owner may attach a block of the target season");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(response.job.block_id, Some(block_id));
    assert_eq!(
        response.job.target,
        Some(AiImportTarget {
            season_id,
            season_number: 7,
            block_number: Some(2),
        }),
        "the response must carry the number the write stored, not a patched guess"
    );
    let persisted = queue.get(job_id).await.expect("queue read").expect("job");
    assert_eq!(persisted.block_id, Some(block_id));
}

/// Issue #829: repeating the same attach is an idempotent `200` and writes
/// nothing — a client retrying after a timeout must not get a conflict.
#[tokio::test]
async fn put_ai_import_job_target_is_idempotent_for_the_same_block() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let job_id = seed_blockless_script_job(&ports, season_id).await;

    let first = put_ai_import_job_target::<FakePorts>(
        State(state(ports.clone())),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect("first attach succeeds");
    assert_eq!(first.0, StatusCode::OK);

    let (status, Json(response)) = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect("repeating the same attach is a no-op, not a conflict");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response.job.block_id, Some(block_id));
}

/// Issue #829 (review): the SAME block repeated AFTER an apply is still an
/// idempotent `200` — the retry asks for nothing that is not already true, and a
/// `409 target-immutable` there would report a frozen target for a satisfied
/// request. Only a DIFFERENT block is a refusal once the target is set.
#[tokio::test]
async fn put_ai_import_job_target_stays_idempotent_when_the_job_was_applied() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let mut job = ports
        .ai_import_queue
        .get(seed_blockless_script_job(&ports, season_id).await)
        .await
        .expect("queue read")
        .expect("seeded job");
    let job_id = job.id;
    job.block_id = Some(block_id);
    job.applied = true;
    if let Some(target) = job.target.as_mut() {
        target.block_number = Some(2);
    }
    ports.ai_import_queue.seed(job).await;

    let (status, Json(response)) = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect("the same block must stay an idempotent success");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(response.job.block_id, Some(block_id));
}

/// Issue #829 (review): only a `succeeded` job accepts a target. A job that is
/// still queued or running has no preview to attach one to, and `failed`/
/// `dead_letter` must be retried rather than re-targeted.
#[tokio::test]
async fn put_ai_import_job_target_refuses_a_non_succeeded_job() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let mut job = ports
        .ai_import_queue
        .get(seed_blockless_script_job(&ports, season_id).await)
        .await
        .expect("queue read")
        .expect("seeded job");
    let job_id = job.id;
    job.status = JobStatus::Running;
    ports.ai_import_queue.seed(job).await;

    let problem = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect_err("a running job has no preview to attach a target to")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "domain.conflict");
}

/// Issue #829 (review): a job with NO target snapshot is refused. Writing a
/// block number there would store it without the season pair, and the row's
/// target would stop decoding (`target_season_id` NULL, `target_block_number`
/// set) — the season is also what the attach is authorized against.
#[tokio::test]
async fn put_ai_import_job_target_refuses_a_job_without_a_target_snapshot() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let mut job = ports
        .ai_import_queue
        .get(seed_blockless_script_job(&ports, season_id).await)
        .await
        .expect("queue read")
        .expect("seeded job");
    let job_id = job.id;
    job.target = None;
    ports.ai_import_queue.seed(job).await;

    let problem = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect_err("a target-less job cannot receive a block")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "domain.conflict");
}

/// Issue #829: a DIFFERENT block is refused with the S1 `existing_block_id`
/// extension naming the block that won, so a racing client re-renders it.
#[tokio::test]
async fn put_ai_import_job_target_refuses_a_second_block() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let winning_block = seed_block_in_season(&ports, season_id, 2).await;
    let other_block = seed_block_in_season(&ports, season_id, 3).await;
    let mut job = ports
        .ai_import_queue
        .get(seed_blockless_script_job(&ports, season_id).await)
        .await
        .expect("queue read")
        .expect("seeded job");
    let job_id = job.id;
    job.block_id = Some(winning_block);
    if let Some(target) = job.target.as_mut() {
        target.block_number = Some(2);
    }
    ports.ai_import_queue.seed(job).await;

    let problem = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(other_block)),
    )
    .await
    .expect_err("the target is set once")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.target-immutable");
    assert_eq!(
        problem
            .extensions
            .as_ref()
            .and_then(|ext| ext.get("existing_block_id"))
            .and_then(|value| value.as_str()),
        Some(winning_block.0.to_string().as_str())
    );
}

/// Issue #829: an applied job's target is frozen — `applied: true` says why, so
/// the client does not offer the action again.
#[tokio::test]
async fn put_ai_import_job_target_refuses_an_applied_job() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let mut job = ports
        .ai_import_queue
        .get(seed_blockless_script_job(&ports, season_id).await)
        .await
        .expect("queue read")
        .expect("seeded job");
    let job_id = job.id;
    job.applied = true;
    ports.ai_import_queue.seed(job).await;

    let problem = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect_err("an applied job cannot be re-targeted")
    .into_problem();

    assert_eq!(problem.code, "ai-import.target-immutable");
    assert_eq!(
        problem
            .extensions
            .as_ref()
            .and_then(|ext| ext.get("applied"))
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
}

/// Issue #829: a block of ANOTHER season is refused — otherwise a caller who may
/// write in season A could point a season-A job at a season-B block.
#[tokio::test]
async fn put_ai_import_job_target_refuses_a_block_of_another_season() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    seed_ai_season_access(&ports, season_id).await;
    let job_id = seed_blockless_script_job(&ports, season_id).await;
    let foreign_block = seed_block_in_season(&ports, SeasonId::new(), 2).await;

    let problem = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(foreign_block)),
    )
    .await
    .expect_err("the block must belong to the job's target season")
    .into_problem();

    assert_eq!(problem.code, "ai-import.scope-mismatch");
}

/// Issue #829: the attach is season-authorized, not owner-authorized — losing
/// the costume-dept role in the target season closes the job.
#[tokio::test]
async fn put_ai_import_job_target_refuses_a_caller_without_a_role() {
    let ports = FakePorts::default();
    let season_id = SeasonId::new();
    ports.season_repo.seasons.lock().await.insert(
        season_id.0,
        SeasonView {
            id: season_id.0,
            project_id: ProjectId::new(),
            number: 7,
            title: None,
            archived: false,
            version: AggregateVersion::INITIAL,
            updated_at: Timestamp::now(),
        },
    );
    let block_id = seed_block_in_season(&ports, season_id, 2).await;
    let job_id = seed_blockless_script_job(&ports, season_id).await;

    let problem = put_ai_import_job_target::<FakePorts>(
        State(state(ports)),
        user(),
        api::problems::Path(job_id),
        Json(target_request(block_id)),
    )
    .await
    .expect_err("a caller without a role in the target season cannot attach")
    .into_problem();

    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-import.forbidden");
}

#[tokio::test]
async fn apply_ai_import_creates_an_episode_for_a_free_group_number() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_episode_grouped_script_job(&ports, Some(block_id), 1).await;
    let project_id = ProjectId::from_uuid(Uuid::now_v7());
    let target = EpisodeView {
        id: Uuid::now_v7(),
        block_id,
        project_id,
        number: 1,
        name: None,
        version: AggregateVersion::INITIAL,
        updated_at: jiff::Timestamp::now(),
    };
    ports
        .episode_repo
        .episodes
        .lock()
        .await
        .insert(target.id, target.clone());

    let (status, Json(_)) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::from_uuid(target.id),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: vec![create_group_request(7)],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    let response = run_dispatched_apply(&ports).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(response.created_episodes, 1);
    let created = ports.episode_commands.created.lock().await;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].number, 7);
    assert_eq!(created[0].block_id, block_id);
    assert_eq!(created[0].project_id, project_id);
}

#[tokio::test]
async fn apply_ai_import_rejects_more_episode_groups_than_the_preview_carries() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    // The preview carries ONE group (ep:7); the request tries two. The bound
    // mirrors the mappings/piece-decisions bounds: reject before the
    // per-group validation reads (CodeRabbit review, issue #581).
    let job_id = seed_episode_grouped_script_job(&ports, Some(block_id), 1).await;

    let mut second = create_group_request(9);
    second.episode_ref = "ep:9".to_owned();
    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: vec![ApplyMapping {
                draft_ref: "scene-0".to_owned(),
                decision: ApplyMappingDecision::Create,
                outfit_decisions: Vec::new(),
            }],
            accept_as_is: true,
            edit_distance: 0,
            episode_groups: vec![create_group_request(7), second],
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("an oversized group list must be rejected before any read")
    .into_problem();
    // Issue #1047: its own code, with both counts so the card can say "N > M".
    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "ai-import.apply-episode-group-count-exceeded");
    assert_eq!(
        problem_extension(&problem, "group_count"),
        serde_json::json!(2)
    );
    assert_eq!(
        problem_extension(&problem, "preview_group_count"),
        serde_json::json!(1)
    );
}

// ===========================================================================
// Issue #663: uncertainty acknowledgements + dedicated apply-gate codes
// ===========================================================================

/// Seeds a succeeded script job whose preview carries ONE blocking
/// `field_ambiguity` uncertainty on scene 0 (plus a non-blocking
/// `dropped_row` that must never gate) and returns the job id.
async fn seed_blocking_uncertainty_job(
    ports: &FakePorts,
    block_id: Option<BlockId>,
) -> AiImportJobId {
    let preview = ScriptContext {
        block_number: None,
        title: Some("blocked script".to_owned()),
        scenes: (0..2)
            .map(|i| DraftScene {
                draft_ref: format!("scene-{i}"),
                scene_number: Some(i as u32 + 1),
                ..DraftScene::default()
            })
            .collect(),
        uncertainties: vec![
            Uncertainty {
                scene_index: 0,
                field: "location".to_owned(),
                note: "ambiguous heading".to_owned(),
                suggested_value: Some("Keller".to_owned()),
                kind: UncertaintyKind::FieldAmbiguity,
                candidates: Vec::new(),
            },
            Uncertainty {
                scene_index: 0,
                field: "piece".to_owned(),
                note: "dropped row".to_owned(),
                suggested_value: None,
                kind: UncertaintyKind::DroppedRow,
                candidates: Vec::new(),
            },
        ],
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    };
    let mut job = succeeded_job("placeholder");
    job.block_id = block_id;
    let handle = ports
        .ai_payload_store
        .put(
            job.id,
            serde_json::to_vec(&preview).expect("preview serializes"),
        )
        .await
        .expect("preview store write should succeed");
    job.preview_handle = Some(handle);
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;
    job_id
}

fn create_mappings() -> Vec<ApplyMapping> {
    (0..2)
        .map(|i| ApplyMapping {
            draft_ref: format!("scene-{i}"),
            decision: ApplyMappingDecision::Create,
            outfit_decisions: Vec::new(),
        })
        .collect()
}

#[tokio::test]
async fn apply_with_blocking_uncertainty_answers_apply_blocked_with_the_items() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_blocking_uncertainty_job(&ports, Some(block_id)).await;

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: Vec::new(),
            mappings: create_mappings(),
            accept_as_is: false,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("an unacknowledged blocking uncertainty must refuse the apply")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-blocked");
    assert!(!problem.detail.is_empty());
    // The S1 extension names exactly the remaining blocking items — the
    // advisory `dropped_row` is not among them (it never gates).
    let items = problem
        .extensions
        .as_ref()
        .and_then(|ext| ext.get("blocking_uncertainties"))
        .cloned()
        .unwrap_or_default();
    let items = items.as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 1, "only the field_ambiguity blocks: {items:?}");
    assert_eq!(items[0]["field"], "location");
    assert_eq!(items[0]["kind"], "field_ambiguity");
    assert_eq!(items[0]["scene_index"], 0);
}

#[tokio::test]
async fn apply_with_acknowledged_uncertainties_reaches_the_worker() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    let mappings = ports.ai_import_mapping.clone();
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_blocking_uncertainty_job(&ports, Some(block_id)).await;

    let (status, _) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            // Acknowledging the single blocker lets the apply through; the
            // advisory `dropped_row` needs no acknowledgement.
            uncertainty_acknowledgements: vec![UncertaintyAcknowledgement {
                scene_index: 0,
                field: "location".to_owned(),
            }],
            mappings: create_mappings(),
            accept_as_is: false,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    assert_eq!(status, StatusCode::ACCEPTED);
    // Issue #899: the handler dispatches; the run is what writes the mappings.
    let _summary = run_dispatched_apply(&ports).await;
    assert!(
        !mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .is_empty(),
        "the worker must have recorded the apply mappings"
    );
}

#[tokio::test]
async fn apply_rejects_an_acknowledgement_for_an_uncertainty_the_preview_does_not_carry() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_blocking_uncertainty_job(&ports, Some(block_id)).await;

    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: vec![UncertaintyAcknowledgement {
                scene_index: 99,
                field: "location".to_owned(),
            }],
            mappings: create_mappings(),
            accept_as_is: false,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect_err("a foreign acknowledgement is a client bug")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    // Issue #1047: its own branchable code, carrying the pair the client sent.
    assert_eq!(problem.code, "ai-import.apply-unknown-acknowledgement");
    assert_eq!(
        problem_extension(&problem, "scene_index"),
        serde_json::json!(99)
    );
    assert_eq!(
        problem_extension(&problem, "field"),
        serde_json::json!("location")
    );
}

#[tokio::test]
async fn apply_accepts_a_duplicate_acknowledgement() {
    // Issue #821: an acknowledgement is idempotent by nature — the payload is
    // the `(scene_index, field)` pair the gate matches on, so a repeat carries
    // no new information. Refusing it with the content-free
    // `422 domain.validation` made an otherwise valid apply a dead end.
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    let mappings = ports.ai_import_mapping.clone();
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_blocking_uncertainty_job(&ports, Some(block_id)).await;

    let ack = UncertaintyAcknowledgement {
        scene_index: 0,
        field: "location".to_owned(),
    };
    let (status, _) = apply_ai_import::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path(job_id),
        Json(ApplyAiImportRequest {
            continuity_selections: Vec::new(),
            episode_id: EpisodeId::new(),
            project_id: None,
            uncertainty_acknowledgements: vec![ack.clone(), ack],
            mappings: create_mappings(),
            accept_as_is: false,
            edit_distance: 0,
            episode_groups: Vec::new(),
            shooting_days: Vec::new(),
        }),
    )
    .await
    .expect("the apply handler should answer");
    assert_eq!(status, StatusCode::ACCEPTED);
    // Issue #899: reaching the worker now means "the dispatch was accepted and
    // the run wrote its mappings", not "the handler ran them inline".
    let _summary = run_dispatched_apply(&ports).await;
    assert!(
        !mappings
            .list_by_preview(job_id)
            .await
            .expect("mapping read should succeed")
            .is_empty(),
        "the apply must reach the worker"
    );
}

// ---------------------------------------------------------------------------
// Cost transparency (issue #675, OpenSpec ai-import-cost-transparency):
// model-pricing enrichment, the `google`/`gemini` provider alias, and the
// `cost_display_preference` round-trip.
// ---------------------------------------------------------------------------

use api::handlers::list_ai_models;

fn seeded_pricing(provider: LlmProvider, model: &str) -> breakdown_core::ai::ModelPricingRow {
    breakdown_core::ai::ModelPricingRow {
        provider,
        model: model.to_owned(),
        pricing: breakdown_core::ai::ModelPricing {
            currency: breakdown_core::ai::Currency::Usd,
            input_nano_per_million: 1_450_000_000,
            output_nano_per_million: 4_500_000_000,
            cached_input_nano_per_million: Some(145_000_000),
            energy_nano_per_kwh: Some(10_000_000_000),
            energy_capped_by_token: true,
            image_output_nano_per_million: None,
            image_nano_per_unit: None,
            pricing_source: breakdown_core::ai::PricingSource::ProviderLive,
            price_as_of: Timestamp::now(),
        },
    }
}

#[tokio::test]
async fn list_ai_models_enriches_pricing_and_keeps_unpriced_models_null() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    // Seed live pricing for exactly one curated Neuralwatt model.
    let priced_model = infra::ai::curated_model_ids(LlmProvider::Neuralwatt)[0].to_owned();
    ports
        .ai_model_pricing
        .seed(vec![seeded_pricing(LlmProvider::Neuralwatt, &priced_model)]);

    let (status, Json(models)) =
        list_ai_models::<FakePorts>(State(state(ports)), user(), Path("neuralwatt".to_owned()))
            .await
            .expect("credential-role member may list models");
    assert_eq!(status, StatusCode::OK);
    assert!(!models.is_empty());
    let priced = models
        .iter()
        .find(|m| m.id == priced_model)
        .expect("priced model in catalog");
    let pricing = priced.pricing.as_ref().expect("pricing attached");
    assert_eq!(pricing.input_nano_per_million, 1_450_000_000);
    assert_eq!(pricing.cached_input_nano_per_million, Some(145_000_000));
    assert_eq!(pricing.energy_nano_per_kwh, Some(10_000_000_000));
    // Honest degradation: every other curated model keeps `pricing: null`
    // — never a fabricated zero-price object.
    let unpriced = models
        .iter()
        .find(|m| m.id != priced_model)
        .expect("a second curated model exists");
    assert!(unpriced.pricing.is_none());
}

#[tokio::test]
async fn list_ai_models_accepts_the_google_alias_for_gemini() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let state = state(ports);

    let (status_a, Json(canonical)) =
        list_ai_models::<FakePorts>(State(state.clone()), user(), Path("gemini".to_owned()))
            .await
            .expect("canonical key resolves");
    assert_eq!(status_a, StatusCode::OK);
    assert!(!canonical.is_empty(), "gemini has curated models");

    let (status_b, Json(alias)) =
        list_ai_models::<FakePorts>(State(state), user(), Path("google".to_owned()))
            .await
            .expect("google alias resolves to gemini");
    assert_eq!(status_b, StatusCode::OK);
    let ids_a: Vec<&str> = canonical.iter().map(|m| m.id.as_str()).collect();
    let ids_b: Vec<&str> = alias.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids_a, ids_b, "the alias serves the same catalog");
    assert!(alias.iter().all(|m| m.provider == LlmProvider::Gemini));
}

/// Issue #1007: `opencode` and `opencode-go` are two catalogues, not one. The
/// served lists differ (`mimo-v2.6-pro` is Go-only, `minimax-m2.7` is
/// OpenCode-only) and so does the reasoning metadata — the Go gateway declares
/// only the provider-only `max` for `kimi-k3` while OpenCode declares
/// `low|high|max` for the SAME id, and `deepseek-v4-pro` exposes `high` alone on
/// both. A regression to one shared arm fails here.
#[tokio::test]
async fn list_ai_models_serves_the_split_opencode_catalogs() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let state = state(ports);

    let (status, Json(go)) =
        list_ai_models::<FakePorts>(State(state.clone()), user(), Path("opencode-go".to_owned()))
            .await
            .expect("credential-role member may list the Go gateway catalog");
    assert_eq!(status, StatusCode::OK);
    let go_ids: Vec<&str> = go.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        go_ids,
        vec![
            "deepseek-v4.1-flash",
            "deepseek-v4-pro",
            "glm-5.3",
            "glm-5.3-flash",
            "kimi-k3.1-pro",
            "kimi-k3",
            "kimi-k2.7-code",
            "minimax-m3",
            "mimo-v2.6-pro",
            "grok-4.7",
        ]
    );

    let (status, Json(opencode)) =
        list_ai_models::<FakePorts>(State(state), user(), Path("opencode".to_owned()))
            .await
            .expect("credential-role member may list the OpenCode catalog");
    assert_eq!(status, StatusCode::OK);
    let opencode_ids: Vec<&str> = opencode.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        opencode_ids,
        vec![
            "deepseek-v4.1-flash",
            "deepseek-v4-pro",
            "glm-5.3",
            "glm-5.3-flash",
            "kimi-k3.1-pro",
            "kimi-k3",
            "kimi-k2.7-code",
            "minimax-m3",
            "minimax-m2.7",
            "grok-4.7",
        ]
    );

    use breakdown_core::ai::ReasoningEffort::{High, Low};
    let efforts = |models: &[breakdown_core::ai::ModelInfo], id: &str| {
        models
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.supported_reasoning_efforts.clone())
            .expect("the model is curated")
    };
    // The provider-specific difference #1007 exists for.
    assert!(efforts(&go, "kimi-k3").is_empty());
    assert_eq!(efforts(&opencode, "kimi-k3"), vec![Low, High]);
    // High-only on both endpoints.
    assert_eq!(efforts(&go, "deepseek-v4-pro"), vec![High]);
    assert_eq!(efforts(&opencode, "deepseek-v4-pro"), vec![High]);
    // The low|high|max shape of the GLM/Kimi endpoints (no `medium`).
    assert_eq!(efforts(&go, "glm-5.3-flash"), vec![Low, High]);
    // Grok 4.7 declares low|medium|high|xhigh — three representable values.
    assert_eq!(
        efforts(&go, "grok-4.7"),
        vec![Low, breakdown_core::ai::ReasoningEffort::Medium, High]
    );
    // A model whose metadata declares nothing representable stays empty.
    assert!(efforts(&go, "mimo-v2.6-pro").is_empty());
    assert!(efforts(&opencode, "minimax-m2.7").is_empty());
}

#[tokio::test]
async fn ai_config_cost_display_preference_round_trips_to_the_commands() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    ports
        .settings_repo
        .bind_vault_key(
            "replacement-vault-key",
            LlmProvider::Ollama.as_str(),
            TEST_SUB,
        )
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    let state = state(ports);

    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            // User opts into energy-based display (issue #675).
            cost_display_preference: CostDisplayPreference::Energy,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("credential-role member may create AI config");
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        commands.created.lock().await[0].cost_display_preference,
        CostDisplayPreference::Energy,
        "the create command carries the caller's display preference"
    );

    // Seed the read model the way the projector would, so the update's
    // ownership pre-check has a row to resolve.
    repo.views.lock().await.insert(
        created.id,
        AiConfigView {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            id: created.id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "vault-key".to_owned(),
            version: created.version,
            revoked: false,
            cost_display_preference: CostDisplayPreference::Energy,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        },
    );

    let (status, _) = update_ai_config::<FakePorts>(
        State(state),
        user(),
        Path(created.id),
        Json(UpdateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            provider: LlmProvider::Ollama,
            assistant_model: "assistant-v2".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "replacement-vault-key".to_owned(),
            version: created.version,
            cost_display_preference: Some(CostDisplayPreference::Token),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("owner may update their config");
    assert_eq!(status, StatusCode::OK);
    let updated = commands.updated.lock().await;
    assert_eq!(updated.len(), 1);
    assert_eq!(
        updated[0].cost_display_preference,
        Some(CostDisplayPreference::Token),
        "the update command carries the switched display preference"
    );
}

#[tokio::test]
async fn get_ai_import_job_serves_the_persisted_cost_snapshot() {
    let ports = FakePorts::default();
    let mut job = succeeded_job("ai-preview/handle");
    // The worker persisted a `Known` token-cost snapshot before
    // `mark_succeeded` (issue #675).
    job.telemetry = Some(breakdown_core::ai::JobTelemetrySummary {
        provider: Some(LlmProvider::Neuralwatt),
        model: Some("glm-5.3".to_owned()),
        doc_kind: Some(DocumentKind::Script),
        chunk_count: 3,
        tokens_in: 1_000,
        tokens_out: 500,
        cached_tokens_in: 0,
        energy_millijoules: 4_200_000,
        latency_total_ms: 9_000,
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
    });
    job.cost = Some(breakdown_core::ai::CostBreakdown {
        status: breakdown_core::ai::CostStatus::Known,
        currency: Some(breakdown_core::ai::Currency::Usd),
        price_as_of: Some(Timestamp::now()),
        pricing_source: Some(breakdown_core::ai::PricingSource::ProviderLive),
        token_cost: Some(breakdown_core::ai::TokenCostBreakdown {
            tokens_in: 1_000,
            tokens_out: 500,
            cached_tokens_in: 0,
            input_rate_nano_per_million: 1_450_000_000,
            output_rate_nano_per_million: 4_500_000_000,
            cached_input_rate_nano_per_million: Some(145_000_000),
            total_nano: 3_700_000_000,
        }),
        energy_cost: None,
        image_cost: None,
        // No Decision Model ran for this job (issue #768), so no decision
        // component — and a snapshot recorded before `total` existed reports
        // no total rather than a guessed one.
        decision: None,
        total: breakdown_core::ai::CostTotal::default(),
    });
    let job_id = job.id;
    ports.ai_import_queue.seed(job).await;

    let response = get_ai_import_job::<FakePorts>(State(state(ports)), user(), Path(job_id))
        .await
        .expect("owner should read their own job");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(payload["job"]["cost"]["status"], "known");
    assert_eq!(payload["job"]["cost"]["currency"], "USD");
    assert_eq!(
        payload["job"]["cost"]["token_cost"]["total_nano"],
        serde_json::json!(3_700_000_000_i64)
    );
    assert_eq!(payload["job"]["telemetry"]["tokens_in"], 1_000u64);
    assert_eq!(
        payload["job"]["telemetry"]["energy_millijoules"],
        4_200_000u64
    );
}

// ---------------------------------------------------------------------------
// Decision Model scoring (issue #722): the curated decision-models endpoint
// and the API-edge decision credential pre-check (same-key reuse vs. split
// billing vs. provider mismatch).
// ---------------------------------------------------------------------------

use api::handlers::list_ai_decision_models;
use api::handlers::list_ai_vision_models;

#[tokio::test]
async fn list_ai_decision_models_serves_the_curated_catalog_with_pricing() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    // Seed pricing for exactly one curated Neuralwatt decision model.
    let priced_model = infra::ai::curated_decision_model_ids(LlmProvider::Neuralwatt)[0].to_owned();
    ports
        .ai_model_pricing
        .seed(vec![seeded_pricing(LlmProvider::Neuralwatt, &priced_model)]);

    let (status, Json(models)) = list_ai_decision_models::<FakePorts>(
        State(state(ports)),
        user(),
        Path("neuralwatt".to_owned()),
    )
    .await
    .expect("credential-role member may list decision models");
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["clef-flash", "clef"]);
    let priced = models
        .iter()
        .find(|m| m.id == priced_model)
        .expect("priced decision model in catalog");
    assert!(priced.pricing.is_some(), "pricing enrichment applies");
    let unpriced = models
        .iter()
        .find(|m| m.id != priced_model)
        .expect("a second curated decision model exists");
    assert!(unpriced.pricing.is_none(), "unpriced stays null, never 0");
    // A decision model is never the recommended default (optional slot).
    assert!(models.iter().all(|m| !m.recommended));
}

#[tokio::test]
async fn list_ai_decision_models_serves_an_empty_catalog_for_non_decision_providers() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let (status, Json(models)) = list_ai_decision_models::<FakePorts>(
        State(state(ports)),
        user(),
        Path("openai".to_owned()),
    )
    .await
    .expect("credential-role member may query the (empty) catalog");
    assert_eq!(status, StatusCode::OK);
    assert!(models.is_empty(), "OpenAI hosts no decision models");
}

/// Issue #1007: EURouter's catalogue grew `clef` and OpenRouter rotated
/// `liquid/d1` to `liquid/d1.2`. Both are served in curated order, priced when a
/// row exists, and left `null` (honest absence) when it does not.
#[tokio::test]
async fn list_ai_decision_models_serves_the_rotated_research_catalog() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    // Price exactly the two ids the rotation added to the Decision catalogs.
    ports.ai_model_pricing.seed(vec![
        seeded_pricing(LlmProvider::EURouter, "clef"),
        seeded_pricing(LlmProvider::OpenRouter, "liquid/d1.2"),
    ]);
    let state = state(ports);

    let (status, Json(eurouter)) = list_ai_decision_models::<FakePorts>(
        State(state.clone()),
        user(),
        Path("eurouter".to_owned()),
    )
    .await
    .expect("credential-role member may list decision models");
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = eurouter.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["clef-flash", "clef", "metis"]);
    assert!(
        eurouter
            .iter()
            .find(|m| m.id == "clef")
            .and_then(|m| m.pricing.as_ref())
            .is_some(),
        "the newly listed EURouter decision model is priced"
    );
    assert!(
        eurouter
            .iter()
            .find(|m| m.id == "metis")
            .expect("metis is curated")
            .pricing
            .is_none(),
        "unpriced stays null, never 0"
    );

    let (status, Json(openrouter)) =
        list_ai_decision_models::<FakePorts>(State(state), user(), Path("openrouter".to_owned()))
            .await
            .expect("credential-role member may list decision models");
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = openrouter.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "cloudflare/clef-flash",
            "cloudflare/clef",
            "typesafe/jev-1.14",
            "perplexity/pplx-decider-flash-v1.2",
            "liquid/d1.2",
        ]
    );
    assert!(
        !ids.contains(&"liquid/d1"),
        "the rotated-out id is no longer curated (the worker still accepts it)"
    );
    assert!(
        openrouter
            .iter()
            .find(|m| m.id == "liquid/d1.2")
            .and_then(|m| m.pricing.as_ref())
            .is_some(),
        "liquid/d1.2 is priced"
    );
}

// Image-generation model catalog (issue #732): the curated image-models
// endpoint mirrors the decision-models route with the `curated_image_models`
// catalog (#675 prep for #673) — Gemini/OpenAI only, empty for text-only
// providers, with the same pricing enrichment.

use api::handlers::list_ai_image_models;
use jiff::SignedDuration;
use jiff::Timestamp;

#[tokio::test]
async fn list_ai_image_models_serves_the_curated_catalog_with_pricing() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    // Seed pricing for exactly one curated Gemini image model.
    let priced_model = infra::ai::curated_image_model_ids(LlmProvider::Gemini)[0].to_owned();
    ports
        .ai_model_pricing
        .seed(vec![seeded_pricing(LlmProvider::Gemini, &priced_model)]);

    let (status, Json(models)) =
        list_ai_image_models::<FakePorts>(State(state(ports)), user(), Path("gemini".to_owned()))
            .await
            .expect("credential-role member may list image models");
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "gemini-3.1-flash-image",
            "gemini-3.1-flash-lite-image",
            "gemini-3-pro-image",
            "gemini-2.5-flash-image",
        ]
    );
    let priced = models
        .iter()
        .find(|m| m.id == priced_model)
        .expect("priced image model in catalog");
    assert!(priced.pricing.is_some(), "pricing enrichment applies");
    let unpriced = models
        .iter()
        .find(|m| m.id != priced_model)
        .expect("a second curated image model exists");
    assert!(unpriced.pricing.is_none(), "unpriced stays null, never 0");
    // An image model is never the recommended default (optional slot).
    assert!(models.iter().all(|m| !m.recommended));
}

#[tokio::test]
async fn list_ai_image_models_serves_an_empty_catalog_for_text_only_providers() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let (status, Json(models)) = list_ai_image_models::<FakePorts>(
        State(state(ports)),
        user(),
        Path("neuralwatt".to_owned()),
    )
    .await
    .expect("credential-role member may query the (empty) catalog");
    assert_eq!(status, StatusCode::OK);
    assert!(models.is_empty(), "neuralwatt hosts no image models");
}

#[tokio::test]
async fn create_ai_config_accepts_same_key_decision_reuse_within_one_provider() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let commands = ports.ai_config_commands.clone();

    let (status, _) = create_ai_config::<FakePorts>(
        State(state(ports)),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            // Same-key reuse within the SAME provider is legitimate (D1).
            decision_provider: Some(LlmProvider::Neuralwatt),
            decision_model: Some("clef-flash".to_owned()),
            decision_vault_key_id: Some("vault-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("same-provider decision key reuse is accepted");
    assert_eq!(status, StatusCode::CREATED);
    let created = commands.created.lock().await;
    let command = created.first().expect("create dispatched");
    assert_eq!(command.decision_provider, Some(LlmProvider::Neuralwatt));
    assert_eq!(command.decision_model.as_deref(), Some("clef-flash"));
}

#[tokio::test]
async fn create_ai_config_rejects_a_decision_key_shared_across_providers() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            // Same KEY as the extraction config but a DIFFERENT decision
            // provider: sharing is only legitimate within one provider.
            decision_provider: Some(LlmProvider::OpenRouter),
            decision_model: Some("cloudflare/clef-flash".to_owned()),
            decision_vault_key_id: Some("vault-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("cross-provider same-key reuse is rejected")
    .into_problem();
    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-config.provider-mismatch");
}

#[tokio::test]
async fn create_ai_config_rejects_a_foreign_distinct_decision_key() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    // The distinct decision key exists but is owned by ANOTHER caller —
    // the confused-deputy invariant (#552) applies to the decision slot too.
    ports
        .settings_repo
        .bind_vault_key(
            "foreign-decision-key",
            LlmProvider::Neuralwatt.as_str(),
            "someone-else",
        )
        .await;
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: Some(LlmProvider::Neuralwatt),
            decision_model: Some("clef".to_owned()),
            decision_vault_key_id: Some("foreign-decision-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("a foreign decision credential must be rejected")
    .into_problem();
    assert_eq!(problem.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(problem.code, "ai-config.vault-key-forbidden");
}

#[tokio::test]
async fn create_ai_config_accepts_a_distinct_owned_decision_key_for_split_billing() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    // A distinct, ACTIVE, owned credential of the SAME provider — the split
    // billing path (issue #722 D1).
    ports
        .settings_repo
        .bind_vault_key(
            "split-billing-key",
            LlmProvider::Neuralwatt.as_str(),
            TEST_SUB,
        )
        .await;
    let commands = ports.ai_config_commands.clone();

    let (status, _) = create_ai_config::<FakePorts>(
        State(state(ports)),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: Some(LlmProvider::Neuralwatt),
            decision_model: Some("clef".to_owned()),
            decision_vault_key_id: Some("split-billing-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("a distinct owned active credential is accepted");
    assert_eq!(status, StatusCode::CREATED);
    let created = commands.created.lock().await;
    let command = created.first().expect("create dispatched");
    assert_eq!(
        command.decision_vault_key_id.as_deref(),
        Some("split-billing-key")
    );
}

#[tokio::test]
async fn update_ai_config_raw_json_null_clears_the_decision_slot() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    let state = state(ports);

    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: Some(LlmProvider::Neuralwatt),
            decision_model: Some("clef-flash".to_owned()),
            decision_vault_key_id: Some("vault-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("owner may create the config");
    assert_eq!(status, StatusCode::CREATED);
    // Seed the read model the way the projector would (the update handler
    // resolves the stored binding through it).
    let mut view = config_view(TEST_SUB);
    view.id = created.id;
    view.provider = LlmProvider::Neuralwatt;
    view.vault_key_id = "vault-key".to_owned();
    view.decision_provider = Some(LlmProvider::Neuralwatt);
    view.decision_model = Some("clef-flash".to_owned());
    view.decision_vault_key_id = Some("vault-key".to_owned());
    repo.views.lock().await.insert(created.id, view);

    // Raw JSON with EXPLICIT `null` on the decision fields: the tri-state
    // contract says `null` CLEARS, and `deserialize_optional_nullable` is
    // what makes the outer `Some(None)` reachable (a plain
    // `#[serde(default)]` folds `null` into "absent" and the clear path
    // would be dead code).
    let raw = serde_json::json!({
        "provider": "neuralwatt",
        "assistant_model": "assistant-v2",
        "image_model": null,
        "prompts": {},
        "vault_key_id": "vault-key",
        "cost_display_preference": "token",
        "decision_provider": null,
        "decision_model": null,
        "decision_vault_key_id": null,
        "version": 1
    });
    let request: UpdateAiConfigRequest =
        serde_json::from_value(raw).expect("explicit nulls deserialize to the clearing Some(None)");
    assert_eq!(request.decision_provider, Some(None));
    assert_eq!(request.decision_model, Some(None));
    assert_eq!(request.decision_vault_key_id, Some(None));

    let (status, _) =
        update_ai_config::<FakePorts>(State(state), user(), Path(created.id), Json(request))
            .await
            .expect("owner may update their config");
    assert_eq!(status, StatusCode::OK);
    let updated = commands.updated.lock().await;
    let command = updated.first().expect("update dispatched");
    assert_eq!(command.decision_provider, Some(None));
    assert_eq!(command.decision_model, Some(None));
    assert_eq!(command.decision_vault_key_id, Some(None));
}

#[tokio::test]
async fn update_ai_config_omitted_decision_fields_resolve_from_the_stored_binding() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    let state = state(ports);

    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: Some(LlmProvider::Neuralwatt),
            decision_model: Some("clef-flash".to_owned()),
            decision_vault_key_id: Some("vault-key".to_owned()),
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("owner may create the config");
    assert_eq!(status, StatusCode::CREATED);
    let mut view = config_view(TEST_SUB);
    view.id = created.id;
    view.provider = LlmProvider::Neuralwatt;
    view.vault_key_id = "vault-key".to_owned();
    view.decision_provider = Some(LlmProvider::Neuralwatt);
    view.decision_model = Some("clef-flash".to_owned());
    view.decision_vault_key_id = Some("vault-key".to_owned());
    repo.views.lock().await.insert(created.id, view);

    // A partial update (decision fields ABSENT — the raw JSON omits them)
    // keeps the stored binding; the edge must NOT re-validate an unchanged
    // binding and the aggregate must resolve the stored values.
    let raw = serde_json::json!({
        "provider": "neuralwatt",
        "assistant_model": "assistant-v2",
        "image_model": null,
        "prompts": {},
        "vault_key_id": "vault-key",
        "version": 1
    });
    let request: UpdateAiConfigRequest =
        serde_json::from_value(raw).expect("omitted fields deserialize to the keeping outer None");
    assert_eq!(request.decision_provider, None);
    assert_eq!(request.decision_model, None);
    assert_eq!(request.decision_vault_key_id, None);

    let (status, _) =
        update_ai_config::<FakePorts>(State(state), user(), Path(created.id), Json(request))
            .await
            .expect("an unchanged stored decision binding must not block the update");
    assert_eq!(status, StatusCode::OK);
    let updated = commands.updated.lock().await;
    let command = updated.first().expect("update dispatched");
    // Omitted → the aggregate resolves the stored slot (None in the
    // dispatched command only means "the edge did not re-resolve it"; the
    // aggregate fills from its own state).
    assert_eq!(command.decision_provider, None);
    assert_eq!(command.decision_model, None);
    assert_eq!(command.decision_vault_key_id, None);
}

/// An apply request that carries exactly one reviewable row and no group / day
/// / continuity decisions — enough to reach the worker's single-flight claim.
fn single_row_apply_request() -> ApplyAiImportRequest {
    ApplyAiImportRequest {
        continuity_selections: Vec::new(),
        episode_id: EpisodeId::new(),
        project_id: None,
        uncertainty_acknowledgements: Vec::new(),
        mappings: vec![ApplyMapping {
            draft_ref: "scene-0".to_owned(),
            decision: ApplyMappingDecision::Create,
            outfit_decisions: Vec::new(),
        }],
        accept_as_is: true,
        edit_distance: 0,
        episode_groups: Vec::new(),
        shooting_days: Vec::new(),
    }
}

/// Seed a **live** apply-run claim on a `succeeded` script job (issues #800,
/// #805, #863).
///
/// [published_ago] is the owning run's last sign of life — how long ago it last
/// published. `None` models a run that claimed the slot but has not written its
/// first frame yet: since issue #863 that run is aged from the claim instant the
/// claim itself stamped, so the refusal carries an age in both cases.
///
/// The published case ages the lease stamp with the frame: since issue #911 the
/// steal predicate (and therefore the reported age) takes the **newer** of the
/// payload's `updated_at` and the claim/renewal stamp, so a run whose last sign
/// of life was `published_ago` must not look fresher through a claim stamped
/// `now` — that combination cannot occur outside a test.
///
/// Returns the run id and the **stamp the refusal must age from**, so a caller
/// can bound the reported age ANALYTICALLY instead of guessing a window: the
/// handler measures the age at some instant between the caller's "before the
/// request" and "after the response" stamps.
async fn seed_live_apply_claim(
    ports: &FakePorts,
    job_id: AiImportJobId,
    published_ago: Option<jiff::SignedDuration>,
) -> (breakdown_core::ai::ApplyRunId, jiff::Timestamp) {
    let run_id = breakdown_core::ai::ApplyRunId::new();
    assert!(
        ports
            .ai_import_queue
            .claim_apply_run(job_id, run_id)
            .await
            .expect("the claim write should succeed"),
        "the seeded job's apply slot starts free"
    );
    if let Some(ago) = published_ago {
        let stamp = Timestamp::now() - ago;
        ports
            .ai_import_queue
            .mark_apply_progress(
                job_id,
                run_id,
                Some(&breakdown_core::ai::ApplyProgress {
                    stage: breakdown_core::ai::ApplyStage::Applying,
                    applied: 6,
                    total: 59,
                    started_at: stamp,
                    updated_at: stamp,
                    run_id,
                }),
            )
            .await
            .expect("the run progress write should succeed");
        // Age the lease stamp with the frame (issue #911): both stamps are the
        // same "last heard from" instant for a run that has been silent since.
        if let Some(slot) = ports
            .ai_import_queue
            .apply_runs
            .lock()
            .await
            .get_mut(&job_id.as_uuid())
        {
            slot.claimed_at = Some(stamp);
        }
        return (run_id, stamp);
    }
    // Claimed but silent: the claim stamped the owner-scoped claim instant, and
    // that column is exactly what the steal predicate judges this state by — so
    // it is what the refusal must age from (issue #863).
    let stamp = ports
        .ai_import_queue
        .apply_run_state(job_id)
        .await
        .expect("the slot read should succeed")
        .expect("the seeded job exists")
        .owner_claimed_at
        .expect("a winning claim stamps the claim instant");
    (run_id, stamp)
}

/// Issue #805: a refused apply names the two facts that turn "something is in
/// flight" into a decision — how long ago the owning run last published, and
/// the server's own staleness window. Both are S1 extensions of the registered
/// `409 ai-import.apply-in-flight`; without them the client could only wait.
#[tokio::test]
async fn apply_refuses_a_live_run_with_the_age_and_the_stale_window() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 1).await;
    // The owning run published 4 minutes ago: inside `STALE_AFTER`, so the
    // claim refuses it (issue #800) and the payload's own age travels.
    let (_, stamp) =
        seed_live_apply_claim(&ports, job_id, Some(SignedDuration::from_mins(4))).await;

    // Deterministic bounds instead of a guessed window: the handler measures the
    // age at some instant between these two stamps, so a slow machine (or a
    // paused test) widens the bound EXACTLY as much as it widens the age —
    // never a wall-clock guess that a fixed `..=300` range would break.
    let before = Timestamp::now();
    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(single_row_apply_request()),
    )
    .await
    .expect_err("a live run must be refused")
    .into_problem();
    let after = Timestamp::now();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-in-flight");
    let extensions = problem
        .extensions
        .expect("the refusal must name the blocking run's age and the window");
    assert_eq!(
        extensions
            .get("stale_after_seconds")
            .and_then(serde_json::Value::as_u64),
        Some(600),
        "the window travels from ApplyProgress::STALE_AFTER, never a copy"
    );
    let age = extensions
        .get("apply_run_age_seconds")
        .and_then(serde_json::Value::as_u64)
        .expect("the owning run published a payload, so its age travels");
    // `num_seconds` truncates, so allow one second of rounding at each end.
    let lower = (before - stamp).as_secs() - 1;
    let upper = (after - stamp).as_secs() + 1;
    assert!(
        (lower..=upper).contains(&i64::try_from(age).expect("age fits in i64")),
        "the reported age must be the payload's age at the refusal \
         (expected {lower}..={upper}, got {age}s)"
    );
}

/// Issue #863 (closes the #805 corner): a run that claimed the slot but never
/// published a frame is STILL ageable. The claim stamped the job row, and that
/// stamp is precisely the column the single-flight claim's steal predicate
/// judges this state by — so the refusal reports the claim's own age and the
/// verdict a client derives can never disagree with the server's steal.
///
/// Before #863 this refusal carried `stale_after_seconds` only: the owner of a
/// run that died before its first frame had nothing to age, so the client fell
/// back to its unaged card and the user waited the whole window out.
#[tokio::test]
async fn apply_refusal_ages_a_claim_that_never_published_a_frame() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    *ports.episode_repo.block_id_override.lock().await = Some(block_id);
    seed_ai_block_access(&ports, block_id).await;
    let job_id = seed_applyable_script_job(&ports, Some(block_id), 1).await;
    let (_, claim_stamp) = seed_live_apply_claim(&ports, job_id, None).await;

    // Deterministic bounds instead of a guessed window: the handler measures the
    // age between these two stamps, so a slow machine widens the bound exactly
    // as much as it widens the age.
    let before = Timestamp::now();
    let problem = apply_ai_import::<FakePorts>(
        State(state(ports)),
        user(),
        Path(job_id),
        Json(single_row_apply_request()),
    )
    .await
    .expect_err("a live claim must be refused")
    .into_problem();
    let after = Timestamp::now();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-import.apply-in-flight");
    let extensions = problem
        .extensions
        .expect("both extensions must travel, payload or not");
    assert_eq!(
        extensions
            .get("stale_after_seconds")
            .and_then(serde_json::Value::as_u64),
        Some(600),
        "the window still comes from ApplyProgress::STALE_AFTER, never a copy"
    );
    let age = extensions
        .get("apply_run_age_seconds")
        .and_then(serde_json::Value::as_u64)
        .expect("a claimed slot is aged by its own claim instant (issue #863)");
    // `num_seconds` truncates, so allow one second of rounding at each end.
    let lower = (before - claim_stamp).as_secs() - 1;
    let upper = (after - claim_stamp).as_secs() + 1;
    assert!(
        (lower..=upper).contains(&i64::try_from(age).expect("age fits in i64")),
        "the reported age must be the CLAIM's age at the refusal \
         (expected {lower}..={upper}, got {age}s)"
    );
}

/// Issue #1013: the Vision slot must survive the API edge in every direction —
/// create carries it into the command, the view returns it, and PATCH keeps
/// (omitted), replaces (`Some(Some)`) or clears (`Some(None)`) it.
///
/// The shape under test is the reported defect: a TEXT assistant pair plus a
/// SEPARATE page-image pair, so a Drehplan page is never sent to the text model.
#[tokio::test]
async fn ai_config_persists_and_returns_the_vision_slot() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    // The extraction credential belongs to the TEXT provider, the vision
    // credential to the vision provider: two distinct accounts, two distinct
    // keys (split billing, no same-key reuse).
    ports
        .settings_repo
        .bind_vault_key("text-vault-key", LlmProvider::OpenAI.as_str(), TEST_SUB)
        .await;
    ports
        .settings_repo
        .bind_vault_key("vision-vault-key", LlmProvider::Ovhcloud.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    // (1) CREATE carries the slot into the dispatched command.
    let (status, Json(created)) = create_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::OpenAI,
            assistant_model: "gpt-4o".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "text-vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: Some(LlmProvider::Ovhcloud),
            vision_model: Some("qwen3-vl-30b-a3b".to_owned()),
            vision_vault_key_id: Some("vision-vault-key".to_owned()),
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect("a text assistant pair plus a compliant vision pair is a valid config");
    assert_eq!(status, StatusCode::CREATED);
    {
        let created_commands = commands.created.lock().await;
        let command = created_commands
            .last()
            .expect("create must dispatch a command");
        assert_eq!(command.vision_provider, Some(LlmProvider::Ovhcloud));
        assert_eq!(command.vision_model.as_deref(), Some("qwen3-vl-30b-a3b"));
        assert_eq!(
            command.vision_vault_key_id.as_deref(),
            Some("vision-vault-key")
        );
        assert!(!command.vision_zdr_attested);
    }

    // (2) The read view returns the stored slot (what the projector writes).
    repo.views.lock().await.insert(
        created.id,
        AiConfigView {
            id: created.id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::OpenAI,
            assistant_model: "gpt-4o".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "text-vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            vision_provider: Some(LlmProvider::Ovhcloud),
            vision_model: Some("qwen3-vl-30b-a3b".to_owned()),
            vision_vault_key_id: Some("vision-vault-key".to_owned()),
            vision_zdr_attested: false,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            version: created.version,
            revoked: false,
            zdr_attested: false,
        },
    );
    let (status, Json(view)) =
        get_ai_config::<FakePorts>(State(state.clone()), user(), Path(created.id))
            .await
            .expect("owner may read their config");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view.vision_provider, Some(LlmProvider::Ovhcloud));
    assert_eq!(view.vision_model.as_deref(), Some("qwen3-vl-30b-a3b"));
    assert_eq!(
        view.vision_vault_key_id.as_deref(),
        Some("vision-vault-key")
    );

    // (3) PATCH that OMITS the slot dispatches `None` (keep the stored slot) —
    // an older client editing the prompts must not clear the vision pair.
    // Deserialized from RAW JSON, like the decision-slot tests above: a
    // hand-built struct cannot notice that `deserialize_optional_nullable`
    // folded "absent" into the clearing `Some(None)`, which would silently
    // wipe the slot on every prompt-only save.
    let raw = serde_json::json!({
        "provider": "openai",
        "assistant_model": "gpt-4o",
        "image_model": null,
        "prompts": {},
        "vault_key_id": "text-vault-key",
        "version": created.version.0
    });
    let request: UpdateAiConfigRequest = serde_json::from_value(raw)
        .expect("omitted vision fields deserialize to the keeping outer None");
    assert_eq!(request.vision_provider, None);
    assert_eq!(request.vision_model, None);
    assert_eq!(request.vision_vault_key_id, None);
    let (status, _) = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(created.id),
        Json(request),
    )
    .await
    .expect("owner may edit a config without touching the vision slot");
    assert_eq!(status, StatusCode::OK);
    {
        let updated_commands = commands.updated.lock().await;
        let command = updated_commands
            .last()
            .expect("update must dispatch a command");
        assert_eq!(command.vision_provider, None, "omitted keeps the slot");
        assert_eq!(command.vision_model, None);
        assert_eq!(command.vision_vault_key_id, None);
        assert_eq!(command.vision_zdr_attested, None);
    }

    // (4) PATCH with an explicit `null` clears the slot (tri-state), so the
    // import falls back to the assistant pair. Raw JSON again: the clearing
    // `Some(None)` must be REACHABLE through the wire shape a client actually
    // sends, otherwise the slot can never be cleared.
    let raw = serde_json::json!({
        "provider": "openai",
        "assistant_model": "gpt-4o",
        "image_model": null,
        "prompts": {},
        "vault_key_id": "text-vault-key",
        "vision_provider": null,
        "vision_model": null,
        "vision_vault_key_id": null,
        "vision_zdr_attested": false,
        "version": created.version.0
    });
    let request: UpdateAiConfigRequest =
        serde_json::from_value(raw).expect("explicit nulls deserialize to the clearing Some(None)");
    assert_eq!(request.vision_provider, Some(None));
    assert_eq!(request.vision_model, Some(None));
    assert_eq!(request.vision_vault_key_id, Some(None));
    assert_eq!(request.vision_zdr_attested, Some(false));
    let (status, _) =
        update_ai_config::<FakePorts>(State(state), user(), Path(created.id), Json(request))
            .await
            .expect("owner may clear the vision slot");
    assert_eq!(status, StatusCode::OK);
    {
        let updated_commands = commands.updated.lock().await;
        let command = updated_commands
            .last()
            .expect("update must dispatch a command");
        assert_eq!(command.vision_provider, Some(None), "explicit null clears");
        assert_eq!(command.vision_model, Some(None));
        assert_eq!(command.vision_vault_key_id, Some(None));
        assert_eq!(command.vision_zdr_attested, Some(false));
    }
}

/// Issue #1013 (review finding round 2): a credential-slot PATCH must carry
/// BOTH halves of the pair — provider and key. The aggregate resolves an
/// omitted half from its OWN state, while the edge can only read the
/// projection, so a half-supplied pair is completed from a source the edge
/// cannot see. A populated-but-stale projection does not rescue that: it makes
/// the edge validate the WRONG half (projection `(EURouter, key-a)` against an
/// aggregate that stores `(Ovhcloud, key-b)` under key-a).
#[tokio::test]
async fn update_ai_config_rejects_a_half_supplied_vision_credential() {
    // (label, projected provider, projected key, request body)
    let cases: [(&str, Option<LlmProvider>, Option<&str>, serde_json::Value); 3] = [
        (
            "empty projection, key only",
            None,
            None,
            serde_json::json!({
                "provider": "neuralwatt",
                "assistant_model": "assistant-v2",
                "image_model": null,
                "prompts": {},
                "vault_key_id": "vault-key",
                "vision_vault_key_id": "fresh-vision-key",
                "version": 1
            }),
        ),
        (
            "POPULATED stale projection, key only",
            Some(LlmProvider::EURouter),
            Some("projected-vision-key"),
            serde_json::json!({
                "provider": "neuralwatt",
                "assistant_model": "assistant-v2",
                "image_model": null,
                "prompts": {},
                "vault_key_id": "vault-key",
                // Equals the PROJECTED key, so a projection-relative
                // "is it a replacement?" test would let it through while the
                // aggregate pairs it with its own stored provider.
                "vision_vault_key_id": "projected-vision-key",
                "version": 1
            }),
        ),
        (
            "provider only",
            None,
            None,
            serde_json::json!({
                "provider": "neuralwatt",
                "assistant_model": "assistant-v2",
                "image_model": null,
                "prompts": {},
                "vault_key_id": "vault-key",
                "vision_provider": "ovhcloud",
                "version": 1
            }),
        ),
    ];

    for (label, projected_provider, projected_key, raw) in cases {
        let ports = FakePorts::default();
        ports
            .membership_repo
            .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
            .await;
        // Every key the guard could object to IS an owned, active OVHcloud
        // credential: the rejection must come from the incomplete pair, never
        // from ownership or provider binding.
        ports
            .settings_repo
            .bind_vault_key("fresh-vision-key", LlmProvider::Ovhcloud.as_str(), TEST_SUB)
            .await;
        ports
            .settings_repo
            .bind_vault_key(
                "projected-vision-key",
                LlmProvider::EURouter.as_str(),
                TEST_SUB,
            )
            .await;
        let commands = ports.ai_config_commands.clone();
        let repo = ports.ai_config_repo.clone();
        let state = state(ports);

        let mut view = config_view(TEST_SUB);
        view.vision_provider = projected_provider;
        view.vision_model = projected_provider.map(|_| "projected-vision-model".to_owned());
        view.vision_vault_key_id = projected_key.map(str::to_owned);
        let id = view.id;
        repo.views.lock().await.insert(id, view);

        let request: UpdateAiConfigRequest =
            serde_json::from_value(raw).expect("a half-supplied vision pair deserializes");

        let problem = update_ai_config::<FakePorts>(State(state), user(), Path(id), Json(request))
            .await
            .expect_err(label)
            .into_problem();

        assert_eq!(
            problem.status,
            StatusCode::UNPROCESSABLE_ENTITY.as_u16(),
            "{label}"
        );
        assert_eq!(problem.code, "ai-config.vision-incomplete", "{label}");
        assert!(
            commands.updated.lock().await.is_empty(),
            "{label}: the command must not be dispatched"
        );
    }
}

/// Issue #1013 (review finding round 3): an unchanged credential pair is only
/// trusted while the request acts on EXACTLY the projected state. A request
/// ahead of the projection (stale read model) can resubmit an OLDER pair whose
/// key was revoked since it was written — prior validation proves ownership and
/// provider binding at introduction time, never current active state.
///
/// Each case populates ONLY the slot it exercises (review finding on the first
/// version of this test): with both slots seeded and both bindings missing, the
/// Decision check answered first and the Vision case passed even without its
/// own version rule.
#[tokio::test]
async fn update_ai_config_revalidates_a_pair_a_stale_projection_still_shows() {
    // (label, request version, projected slot, body, expected problem code —
    // `None` = accepted)
    let cases: [(&str, u64, &str, serde_json::Value, Option<&str>); 3] = [
        (
            "vision, on the projected state (no lookup, prompt-only save)",
            2,
            "vision",
            serde_json::json!({
                "provider": "neuralwatt",
                "assistant_model": "assistant-v2",
                "image_model": null,
                "prompts": {},
                "vault_key_id": "vault-key",
                "vision_provider": "ovhcloud",
                "vision_model": "qwen3-vl-30b-a3b",
                "vision_vault_key_id": "projected-vision-key",
                "version": 2
            }),
            None,
        ),
        (
            "vision, ahead of the stale projection (revoked key re-checked)",
            3,
            "vision",
            serde_json::json!({
                "provider": "neuralwatt",
                "assistant_model": "assistant-v2",
                "image_model": null,
                "prompts": {},
                "vault_key_id": "vault-key",
                "vision_provider": "ovhcloud",
                "vision_model": "qwen3-vl-30b-a3b",
                "vision_vault_key_id": "projected-vision-key",
                "version": 3
            }),
            Some("ai-config.vault-key-forbidden"),
        ),
        (
            "decision, ahead of the stale projection (revoked key re-checked)",
            3,
            "decision",
            serde_json::json!({
                "provider": "neuralwatt",
                "assistant_model": "assistant-v2",
                "image_model": null,
                "prompts": {},
                "vault_key_id": "vault-key",
                "decision_provider": "eurouter",
                "decision_model": "clef-flash",
                "decision_vault_key_id": "projected-decision-key",
                "version": 3
            }),
            Some("ai-config.vault-key-forbidden"),
        ),
    ];

    for (label, request_version, slot, raw, expected_code) in cases {
        let ports = FakePorts::default();
        ports
            .membership_repo
            .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
            .await;
        ports
            .settings_repo
            .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
            .await;
        // The pair the projection still shows is REVOKED in the vault after it
        // was written: re-storing it must not be accepted on the strength of
        // "the projection says this is the current pair". Only the exercised
        // slot's key is missing, so the assertion cannot be satisfied by the
        // other slot's refusal.
        let revoked_key = match slot {
            "vision" => "projected-vision-key",
            _ => "projected-decision-key",
        };
        ports
            .settings_repo
            .by_vault_key
            .lock()
            .await
            .remove(revoked_key);
        let commands = ports.ai_config_commands.clone();
        let repo = ports.ai_config_repo.clone();
        let state = state(ports);

        // The read model is at version 2 and still shows the revoked pair; the
        // aggregate has moved on (the client holds its version from a PATCH
        // response, so it can be ahead of the projection).
        let mut view = config_view(TEST_SUB);
        view.version = AggregateVersion(2);
        if slot == "vision" {
            view.vision_provider = Some(LlmProvider::Ovhcloud);
            view.vision_model = Some("qwen3-vl-30b-a3b".to_owned());
            view.vision_vault_key_id = Some("projected-vision-key".to_owned());
        } else {
            view.decision_provider = Some(LlmProvider::EURouter);
            view.decision_model = Some("clef-flash".to_owned());
            view.decision_vault_key_id = Some("projected-decision-key".to_owned());
        }
        let id = view.id;
        repo.views.lock().await.insert(id, view);

        let request: UpdateAiConfigRequest =
            serde_json::from_value(raw).expect("the request deserializes");
        assert_eq!(
            request.version,
            AggregateVersion(request_version),
            "{label}: request version"
        );

        if let Some(code) = expected_code {
            let problem =
                update_ai_config::<FakePorts>(State(state), user(), Path(id), Json(request))
                    .await
                    .expect_err(label)
                    .into_problem();
            assert_eq!(
                problem.status,
                StatusCode::FORBIDDEN.as_u16(),
                "{label}: status"
            );
            assert_eq!(problem.code, code, "{label}: code");
            assert!(
                commands.updated.lock().await.is_empty(),
                "{label}: the command must not be dispatched"
            );
        } else {
            let (status, _) =
                update_ai_config::<FakePorts>(State(state), user(), Path(id), Json(request))
                    .await
                    .expect(label);
            assert_eq!(status, StatusCode::OK, "{label}: status");
            assert!(
                !commands.updated.lock().await.is_empty(),
                "{label}: a genuinely unchanged prompt-only save must still dispatch"
            );
        }
    }
}

/// Issue #1013 (review finding round 4): the SHARED-key path. A secondary slot
/// that reuses the extraction key is accepted without its own lookup, so it
/// relies entirely on the primary pre-check. That check compares the key with
/// the projection — a request ahead of a stale projection can resubmit the old
/// (since revoked) primary key and pass it on to both slots.
#[tokio::test]
async fn update_ai_config_revalidates_a_shared_key_a_stale_projection_still_shows() {
    // (label, request version, expected problem code — `None` = accepted)
    let cases: [(&str, u64, Option<&str>); 2] = [
        ("shared key, on the projected state (no lookup)", 2, None),
        (
            "shared key, ahead of the stale projection (revoked key re-checked)",
            3,
            Some("ai-config.vault-key-forbidden"),
        ),
    ];

    for (label, request_version, expected_code) in cases {
        let ports = FakePorts::default();
        ports
            .membership_repo
            .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
            .await;
        // The projection still shows `shared-key`, but the binding is GONE from
        // the vault (revoked after it was written).
        ports
            .settings_repo
            .by_vault_key
            .lock()
            .await
            .remove("shared-key");
        let commands = ports.ai_config_commands.clone();
        let repo = ports.ai_config_repo.clone();
        let state = state(ports);

        let mut view = config_view(TEST_SUB);
        view.version = AggregateVersion(2);
        view.provider = LlmProvider::Neuralwatt;
        view.vault_key_id = "shared-key".to_owned();
        // Both secondary slots reuse the extraction key on the same provider —
        // the shape that needs no lookup of its own.
        view.vision_provider = Some(LlmProvider::Neuralwatt);
        view.vision_model = Some("vision-model".to_owned());
        view.vision_vault_key_id = Some("shared-key".to_owned());
        view.decision_provider = Some(LlmProvider::Neuralwatt);
        view.decision_model = Some("clef-flash".to_owned());
        view.decision_vault_key_id = Some("shared-key".to_owned());
        let id = view.id;
        repo.views.lock().await.insert(id, view);

        let raw = serde_json::json!({
            "provider": "neuralwatt",
            "assistant_model": "assistant-v2",
            "image_model": null,
            "prompts": {},
            "vault_key_id": "shared-key",
            "vision_provider": "neuralwatt",
            "vision_model": "vision-model",
            "vision_vault_key_id": "shared-key",
            "decision_provider": "neuralwatt",
            "decision_model": "clef-flash",
            "decision_vault_key_id": "shared-key",
            "version": request_version
        });
        let request: UpdateAiConfigRequest =
            serde_json::from_value(raw).expect("the request deserializes");

        if let Some(code) = expected_code {
            let problem =
                update_ai_config::<FakePorts>(State(state), user(), Path(id), Json(request))
                    .await
                    .expect_err(label)
                    .into_problem();
            assert_eq!(
                problem.status,
                StatusCode::FORBIDDEN.as_u16(),
                "{label}: status"
            );
            assert_eq!(problem.code, code, "{label}: code");
            assert!(
                commands.updated.lock().await.is_empty(),
                "{label}: the command must not be dispatched"
            );
        } else {
            let (status, _) =
                update_ai_config::<FakePorts>(State(state), user(), Path(id), Json(request))
                    .await
                    .expect(label);
            assert_eq!(status, StatusCode::OK, "{label}: status");
            assert!(
                !commands.updated.lock().await.is_empty(),
                "{label}: an on-projection save keeps the no-lookup path"
            );
        }
    }
}

/// The Decision slot carries the same rule (its shape predates #1013, the
/// guard is shared): provider and key arrive together, or not at all.
#[tokio::test]
async fn update_ai_config_rejects_a_half_supplied_decision_credential() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let commands = ports.ai_config_commands.clone();
    let repo = ports.ai_config_repo.clone();
    let state = state(ports);

    // A populated projection (provider + key) — the stale-read-model shape.
    let mut view = config_view(TEST_SUB);
    view.decision_provider = Some(LlmProvider::Neuralwatt);
    view.decision_model = Some("clef-flash".to_owned());
    view.decision_vault_key_id = Some("vault-key".to_owned());
    let id = view.id;
    repo.views.lock().await.insert(id, view);

    let raw = serde_json::json!({
        "provider": "neuralwatt",
        "assistant_model": "assistant-v2",
        "image_model": null,
        "prompts": {},
        "vault_key_id": "vault-key",
        "decision_vault_key_id": "vault-key",
        "version": 1
    });
    let request: UpdateAiConfigRequest =
        serde_json::from_value(raw).expect("a key without a decision provider deserializes");

    let problem = update_ai_config::<FakePorts>(State(state), user(), Path(id), Json(request))
        .await
        .expect_err("a half-supplied decision pair is refused before the dispatch")
        .into_problem();

    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "ai-config.decision-incomplete");
    assert!(
        commands.updated.lock().await.is_empty(),
        "the command must not be dispatched"
    );
}

/// Issue #1013: same-key reuse is legal only within ONE provider account. A
/// vision slot that names the extraction key for a DIFFERENT provider is
/// refused at the API edge (409 `ai-config.provider-mismatch`) before any
/// command is dispatched — the worker would otherwise authenticate an OVHcloud
/// client with an OpenAI credential.
#[tokio::test]
async fn ai_config_create_rejects_a_vision_key_shared_across_providers() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    ports
        .settings_repo
        .bind_vault_key("text-vault-key", LlmProvider::OpenAI.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            provider: LlmProvider::OpenAI,
            assistant_model: "gpt-4o".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "text-vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            zdr_attested: false,
            vision_provider: Some(LlmProvider::Ovhcloud),
            vision_model: Some("qwen3-vl-30b-a3b".to_owned()),
            vision_vault_key_id: Some("text-vault-key".to_owned()),
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("the extraction key may only be reused within one provider")
    .into_problem();

    assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
    assert_eq!(problem.code, "ai-config.provider-mismatch");
    assert!(
        commands.created.lock().await.is_empty(),
        "the command must not be dispatched"
    );
}

/// Issue #1013: the vision (page-image) catalogue is its own route, so the
/// picker can never fall back to the text catalogue — a text model offered as a
/// vision slot fails on the first paid page.
#[tokio::test]
async fn list_ai_vision_models_serves_the_curated_catalog_with_pricing() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    // Seed pricing for exactly one curated OVHcloud vision model.
    let priced_model = infra::ai::curated_vision_model_ids(LlmProvider::Ovhcloud)[0].to_owned();
    ports
        .ai_model_pricing
        .seed(vec![seeded_pricing(LlmProvider::Ovhcloud, &priced_model)]);

    let (status, Json(models)) = list_ai_vision_models::<FakePorts>(
        State(state(ports.clone())),
        user(),
        Path("ovhcloud".to_owned()),
    )
    .await
    .expect("credential-role member may list vision models");
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["qwen3-vl-30b-a3b", "Mistral-Small-3.2-24B-Instruct-2506"]
    );
    assert!(
        models.iter().all(|model| model.supports_vision),
        "every entry of the vision catalogue declares the capability"
    );
    let priced = models
        .iter()
        .find(|m| m.id == priced_model)
        .expect("priced vision model in catalog");
    assert!(priced.pricing.is_some(), "pricing enrichment applies");
    let unpriced = models
        .iter()
        .find(|m| m.id != priced_model)
        .expect("a second curated vision model exists");
    assert!(unpriced.pricing.is_none(), "unpriced stays null, never 0");
    // The vision slot is an optional capability slot, never a default choice.
    assert!(models.iter().all(|m| !m.recommended));

    // A provider whose catalogue this workspace cannot verify serves an EMPTY
    // list — never the text catalogue.
    let (status, Json(ollama)) =
        list_ai_vision_models::<FakePorts>(State(state(ports)), user(), Path("ollama".to_owned()))
            .await
            .expect("an unverifiable catalogue is still a valid answer");
    assert_eq!(status, StatusCode::OK);
    assert!(ollama.is_empty());
}

/// Issue #1013: the ASSISTANT catalogue keeps showing everything but flags the
/// models that can see, so the client can hint that a schedule import needs one.
#[tokio::test]
async fn the_assistant_catalog_flags_its_vision_capable_models() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let (status, Json(models)) =
        list_ai_models::<FakePorts>(State(state(ports)), user(), Path("ovhcloud".to_owned()))
            .await
            .expect("credential-role member may list models");
    assert_eq!(status, StatusCode::OK);
    assert!(
        models
            .iter()
            .find(|m| m.id == "qwen3-vl-30b-a3b")
            .is_some_and(|m| m.supports_vision),
        "the curated vision model must be flagged in the text catalogue too"
    );
    assert!(
        models
            .iter()
            .find(|m| m.id == "Mistral-Small-3.2-24B-Instruct-2506")
            .is_some_and(|m| m.supports_vision),
        "both OVHcloud vision models must be flagged"
    );
}

#[tokio::test]
async fn ai_config_create_refuses_an_extraction_model_measured_out_of_band() {
    // Issue #1089 AC5: a model measured OUTSIDE the extraction band is refused at
    // config-save time through the catalogue capability, and the refusal NAMES the
    // model — instead of a `domain.validation` after 40 000 paid output tokens.
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    let commands = ports.ai_config_commands.clone();
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let state = state(ports);

    let problem = create_ai_config::<FakePorts>(
        State(state),
        user(),
        Json(CreateAiConfigRequest {
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            provider: LlmProvider::Neuralwatt,
            assistant_model: "deepseek-v4.1-flash".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            zdr_attested: false,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: false,
        }),
    )
    .await
    .expect_err("a measured out-of-band extraction model must not be saved")
    .into_problem();

    assert_eq!(problem.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
    assert_eq!(problem.code, "ai-config.extraction-model-out-of-band");
    // The registered extension carries the model, and the localized detail names
    // it, so the operator is told WHICH model to replace.
    let extensions = problem
        .extensions
        .as_ref()
        .expect("the refusal names the offending model");
    assert_eq!(extensions["model"], "deepseek-v4.1-flash");
    assert!(
        problem.detail.contains("deepseek-v4.1-flash"),
        "the localized detail must name the model, got: {}",
        problem.detail
    );
    // A refused save writes nothing.
    assert!(commands.created.lock().await.is_empty());
}

/// The counterpart: a model measured INSIDE the band, and any model nobody
/// measured, still save — the refusal is a measurement, not a precaution.
#[tokio::test]
async fn ai_config_create_still_accepts_an_in_band_or_unmeasured_extraction_model() {
    // No `panic!` here: the test targets compile with `clippy::panic` denied, so
    // the failures are collected and asserted instead.
    let mut failures: Vec<String> = Vec::new();
    for model in ["glm-5.3", "kimi-k3.1-pro"] {
        let ports = FakePorts::default();
        ports
            .membership_repo
            .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
            .await;
        ports
            .settings_repo
            .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
            .await;
        let state = state(ports);

        let outcome = create_ai_config::<FakePorts>(
            State(state),
            user(),
            Json(CreateAiConfigRequest {
                decision_provider: None,
                decision_model: None,
                decision_vault_key_id: None,
                reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
                provider: LlmProvider::Neuralwatt,
                assistant_model: model.to_owned(),
                image_model: None,
                prompts: HashMap::new(),
                vault_key_id: "vault-key".to_owned(),
                cost_display_preference: CostDisplayPreference::Token,
                zdr_attested: false,
                vision_provider: None,
                vision_model: None,
                vision_vault_key_id: None,
                vision_zdr_attested: false,
            }),
        )
        .await;
        match outcome {
            Ok((status, Json(created))) => {
                if status != StatusCode::CREATED {
                    failures.push(format!("{model}: status {status}"));
                }
                if created.version != AggregateVersion::INITIAL {
                    failures.push(format!("{model}: unexpected version"));
                }
            }
            Err(_) => failures.push(format!("{model} must stay saveable")),
        }
    }
    assert!(failures.is_empty(), "unexpected refusals: {failures:?}");
}

/// Issue #1190 review: a stale Vision projection must not stamp queued PDF
/// schedules with the old Vision model. The second PATCH carries the committed
/// version (ahead of the projected one) and omits the Vision fields, so the
/// handler cannot resolve the Vision slot from the projection — the restamp
/// must skip PDF schedules instead of using the stale projected V1.
#[tokio::test]
async fn a_stale_projection_makes_the_config_restamp_skip_pdf_schedules() {
    let ports = FakePorts::default();
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), UserId::from_sub(TEST_SUB))
        .await;
    ports
        .settings_repo
        .bind_vault_key("vault-key", LlmProvider::Neuralwatt.as_str(), TEST_SUB)
        .await;
    let repo = ports.ai_config_repo.clone();
    let restamp_calls = Arc::clone(&ports.ai_import_queue.restamp_calls);
    let id = Uuid::now_v7();
    repo.views.lock().await.insert(
        id,
        AiConfigView {
            id,
            user_id: UserId::from_sub(TEST_SUB),
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            prompt_kinds: Vec::new(),
            stored_prompt_kinds: Vec::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: CostDisplayPreference::Token,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            version: AggregateVersion(2),
            revoked: false,
            zdr_attested: false,
            vision_provider: Some(LlmProvider::Neuralwatt),
            vision_model: Some("vision-v1".to_owned()),
            vision_vault_key_id: Some("vault-key".to_owned()),
            vision_zdr_attested: false,
        },
    );
    let state = state(ports);

    // First PATCH: the projection is at the request's version and the request
    // names V2, so the committed Vision pair is V2 and the restamp carries it.
    let (status, _) = update_ai_config::<FakePorts>(
        State(state.clone()),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: None,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            version: AggregateVersion(2),
            zdr_attested: None,
            vision_provider: None,
            vision_model: Some(Some("vision-v2".to_owned())),
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("first vision PATCH succeeds");
    assert_eq!(status, StatusCode::OK);
    {
        let calls = restamp_calls.lock().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].3,
            Some(Some((LlmProvider::Neuralwatt, "vision-v2".to_owned()))),
            "a current projection restamps PDF schedules onto the new Vision pair"
        );
    }

    // Projector lag: the view is still at version 2 / V1. The second PATCH
    // carries committed version 3 and omits every Vision field.
    let (status, _) = update_ai_config::<FakePorts>(
        State(state),
        user(),
        Path(id),
        Json(UpdateAiConfigRequest {
            provider: LlmProvider::Neuralwatt,
            assistant_model: "assistant".to_owned(),
            image_model: None,
            prompts: HashMap::new(),
            vault_key_id: "vault-key".to_owned(),
            cost_display_preference: None,
            decision_provider: None,
            decision_model: None,
            decision_vault_key_id: None,
            reasoning_effort: None,
            version: AggregateVersion(3),
            zdr_attested: None,
            vision_provider: None,
            vision_model: None,
            vision_vault_key_id: None,
            vision_zdr_attested: None,
        }),
    )
    .await
    .expect("second PATCH succeeds");
    assert_eq!(status, StatusCode::OK);
    let calls = restamp_calls.lock().await;
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1].3, None,
        "a stale projection must skip PDF schedule restamping rather than stamp V1"
    );
}
