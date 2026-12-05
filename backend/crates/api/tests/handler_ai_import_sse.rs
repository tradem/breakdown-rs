// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Handler tests for the SSE job-event stream (issue #664, ADR-038 D1):
//! snapshot-first delivery, `Last-Event-ID` reconnect, live frame push,
//! terminal auto-close, and the 403/404 rejections BEFORE the stream opens.

// Test code: the workspace denies `clippy::expect_used`; assertions use
// `.expect()` with explicit messages. No other lints are suppressed.
#![allow(
    clippy::expect_used,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

use api::auth::CurrentUser;
use api::handlers::stream_ai_import_job_events;
use api::problems::Path; // ADR-031 wrapper extractor used by the handlers
use api::state::AppState;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use breakdown_core::ai::{
    AiImportJob, AiImportJobId, AiImportProgress, AiImportStage, DecisionCostBreakdown,
    DocumentKind, JobStatus, SourceFormat,
};
use breakdown_core::shared::UserId;
use common::FakePorts;
use http_body_util::BodyExt;
use jiff::Timestamp;
use uuid::Uuid;

use crate::common;

const TEST_SUB: &str = "ai-sse-test-user";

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

fn running_job(id: AiImportJobId) -> AiImportJob {
    AiImportJob {
        // Issue #871: pre-#871 row — no provider snapshot, no hold.
        provider: None,
        model: None,
        provider_hold: None,
        id,
        user_id: UserId::from_sub(TEST_SUB),
        document_kind: DocumentKind::Script,
        source_format: SourceFormat::Pdf,
        block_id: None,
        dedup_key: format!("dedup-{}", Uuid::now_v7()),
        document_digest: "digest".to_owned(),
        source_handle: "source".to_owned(),
        status: JobStatus::Running,
        preview_handle: None,
        last_error: None,
        retries: 0,
        progress: Some(AiImportProgress {
            // Issue #871: additive field; this fixture is not resumed.
            resumed_from: None,
            block_number: None,
            stage: AiImportStage::Extracting,
            chunk: Some(4),
            chunks_total: Some(12),
            episodes_seen: vec!["Ep. 3".to_owned(), "Ep. 4".to_owned()],
            started_at: None,
            done_bytes: None,
            total_bytes: None,
            written_at: None,
        }),
        next_attempt_at: None,
        attempts: Vec::new(),
        max_retries: 5,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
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

fn no_headers() -> HeaderMap {
    HeaderMap::new()
}

fn last_event_id_header(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        "last-event-id",
        HeaderValue::from_str(value).expect("numeric id is a valid header value"),
    );
    headers
}

/// Call the SSE handler and split the response into status + body stream.
async fn open_stream(
    state: AppState<FakePorts>,
    id: AiImportJobId,
    headers: HeaderMap,
) -> (StatusCode, axum::body::Body) {
    let response = stream_ai_import_job_events(State(state), user(), Path(id), headers)
        .await
        .expect("authorized stream call must not error before the stream");
    let status = response.status();
    (status, response.into_body())
}

/// Read the next raw SSE frame (bytes up to the blank line separator).
async fn next_frame(body: &mut axum::body::Body) -> Option<String> {
    let frame = body.frame().await?;
    let data = frame
        .expect("SSE body frame is readable")
        .into_data()
        .ok()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// Parse the `id:` field of an SSE frame.
fn frame_id(frame: &str) -> Option<&str> {
    frame.lines().find_map(|line| line.strip_prefix("id: "))
}

/// Parse the `event:` field of an SSE frame.
fn frame_event(frame: &str) -> Option<&str> {
    frame.lines().find_map(|line| line.strip_prefix("event: "))
}

/// Parse the JSON `data:` payload of an SSE frame.
fn frame_data(frame: &str) -> Option<serde_json::Value> {
    frame
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .map(|data| serde_json::from_str(data).expect("frame data is valid JSON"))
}

#[tokio::test]
async fn first_frame_is_a_full_snapshot_with_id_and_progress() {
    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports);

    let (status, mut body) = open_stream(app, job.id, no_headers()).await;
    assert_eq!(status, StatusCode::OK);

    let frame = next_frame(&mut body)
        .await
        .expect("snapshot frame arrives immediately");
    assert_eq!(frame_event(&frame), Some("job"));
    let expected_id = job.updated_at.as_microsecond().to_string();
    assert_eq!(frame_id(&frame), Some(expected_id.as_str()));
    let payload = frame_data(&frame).expect("snapshot carries JSON data");
    assert_eq!(payload["job"]["status"], "running");
    assert_eq!(payload["job"]["progress"]["stage"], "extracting");
    assert_eq!(payload["job"]["progress"]["chunk"], 4);
    assert_eq!(payload["job"]["progress"]["chunks_total"], 12);
    assert_eq!(
        payload["job"]["progress"]["episodes_seen"],
        serde_json::json!(["Ep. 3", "Ep. 4"])
    );
}

#[tokio::test]
async fn reconnect_with_last_event_id_receives_a_fresh_snapshot() {
    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports);

    // The client reconnects with a STALE id (it missed intermediate chunk
    // updates); the first frame must be the current authoritative snapshot.
    let (status, mut body) = open_stream(app, job.id, last_event_id_header("42")).await;
    assert_eq!(status, StatusCode::OK);

    let frame = next_frame(&mut body).await.expect("snapshot frame");
    let expected_id = job.updated_at.as_microsecond().to_string();
    assert_ne!(frame_id(&frame), Some("42"));
    assert_eq!(frame_id(&frame), Some(expected_id.as_str()));
    let payload = frame_data(&frame).expect("snapshot data");
    assert_eq!(payload["job"]["status"], "running");
}

#[tokio::test]
async fn live_progress_and_status_frames_are_pushed_and_terminal_closes() {
    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports.clone());

    let (_status, mut body) = open_stream(app, job.id, no_headers()).await;
    let _snapshot = next_frame(&mut body).await.expect("snapshot frame");

    // A fenced progress write commits and publishes: the stream must push
    // the new frame without any polling.
    let mut updated = job.clone();
    updated.progress = Some(AiImportProgress {
        // Issue #871: additive field; this fixture is not resumed.
        resumed_from: None,
        block_number: None,
        stage: AiImportStage::Extracting,
        chunk: Some(5),
        chunks_total: Some(12),
        episodes_seen: vec!["Ep. 3".to_owned()],
        started_at: None,
        done_bytes: None,
        total_bytes: None,
        written_at: None,
    });
    updated.updated_at = Timestamp::now();
    ports
        .ai_import_queue
        .update_and_notify(updated.clone())
        .await;
    let progress_frame = next_frame(&mut body).await.expect("live progress frame");
    let payload = frame_data(&progress_frame).expect("progress data");
    assert_eq!(payload["job"]["progress"]["chunk"], 5);
    assert_eq!(frame_event(&progress_frame), Some("job"));

    // Terminal write: the frame is pushed, then the stream closes by itself.
    let mut terminal = updated;
    terminal.status = JobStatus::Succeeded;
    terminal.preview_handle = Some("preview".to_owned());
    terminal.updated_at = Timestamp::now();
    ports.ai_import_queue.update_and_notify(terminal).await;
    let terminal_frame = next_frame(&mut body).await.expect("terminal frame");
    let payload = frame_data(&terminal_frame).expect("terminal data");
    assert_eq!(payload["job"]["status"], "succeeded");
    // After the terminal frame the stream ends (no further frames, no hang).
    assert!(
        next_frame(&mut body).await.is_none(),
        "stream must close immediately after the terminal frame"
    );
}

#[tokio::test]
async fn already_terminal_job_emits_one_snapshot_and_closes() {
    let ports = FakePorts::default();
    let mut job = running_job(AiImportJobId::new());
    job.status = JobStatus::DeadLetter;
    job.updated_at = Timestamp::now();
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports);

    let (status, mut body) = open_stream(app, job.id, no_headers()).await;
    assert_eq!(status, StatusCode::OK);
    let frame = next_frame(&mut body).await.expect("snapshot frame");
    let payload = frame_data(&frame).expect("data");
    assert_eq!(payload["job"]["status"], "dead_letter");
    assert!(
        next_frame(&mut body).await.is_none(),
        "terminal snapshot must close the stream"
    );
}

#[tokio::test]
async fn unauthorized_caller_is_rejected_before_the_stream_opens() {
    let ports = FakePorts::default();
    let mut job = running_job(AiImportJobId::new());
    // A different user owns the job: the AUTHZ-GATE must deny.
    job.user_id = UserId::from_sub("someone-else");
    let job_id = job.id;
    job.block_id = None;
    ports.ai_import_queue.seed(job).await;
    let app = state(ports);

    let error = stream_ai_import_job_events(State(app), user(), Path(job_id), no_headers())
        .await
        .expect_err("foreign job must be rejected");
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn unknown_job_is_a_404_before_the_stream_opens() {
    let ports = FakePorts::default();
    let app = state(ports);

    let error =
        stream_ai_import_job_events(State(app), user(), Path(AiImportJobId::new()), no_headers())
            .await
            .expect_err("unknown job must 404");
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disabled_ai_import_is_rejected_before_the_stream_opens() {
    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job).await;
    let app = AppState::with_ai_import(
        ports,
        /*ai_import_enabled=*/ false,
        /*max_document_bytes=*/ 4096,
        Vec::new(),
    );

    let error =
        stream_ai_import_job_events(State(app), user(), Path(AiImportJobId::new()), no_headers())
            .await
            .expect_err("disabled feature must be rejected");
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sse_headers_on_a_real_stream() {
    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports);

    let response = stream_ai_import_job_events(State(app), user(), Path(job.id), no_headers())
        .await
        .expect("stream opens");
    let headers = response.headers();
    assert_eq!(
        headers.get("cache-control").expect("cache-control set"),
        "no-store, no-transform"
    );
    assert_eq!(
        headers
            .get("x-accel-buffering")
            .expect("buffering disabled"),
        "no"
    );
}

// ---------------------------------------------------------------------------
// Cost transparency (issue #675): the terminal `succeeded` SSE frame carries
// the job's immutable cost snapshot.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn terminal_succeeded_frame_carries_the_job_cost_snapshot() {
    use breakdown_core::ai::CostBreakdown;

    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports.clone());

    let (_status, mut body) = open_stream(app.clone(), job.id, no_headers()).await;
    let _snapshot = next_frame(&mut body).await.expect("snapshot frame");
    // The snapshot frame carries the running job's not-yet-computed cost.
    let (_status, mut body2) = open_stream(app, job.id, no_headers()).await;
    let frame2 = next_frame(&mut body2).await.expect("snapshot frame");
    assert_eq!(
        frame_data(&frame2).expect("snapshot data")["job"]["status"],
        "running"
    );

    // Terminal write with a `Known` token-cost snapshot (issue #675).
    let mut terminal = job.clone();
    terminal.status = JobStatus::Succeeded;
    terminal.preview_handle = Some("preview".to_owned());
    // Issue #768: the snapshot carries the Decision-Model component on its own
    // rate card plus the summed total, both additive on the wire.
    let decision = DecisionCostBreakdown {
        provider: breakdown_core::ai::LlmProvider::EURouter,
        model: "clef-flash".to_owned(),
        status: breakdown_core::ai::CostStatus::Known,
        tokens_in: 3_000,
        tokens_out: 500,
        cached_tokens_in: 0,
        energy_millijoules: 0,
        currency: Some(breakdown_core::ai::Currency::Usd),
        price_as_of: Some(Timestamp::now()),
        pricing_source: Some(breakdown_core::ai::PricingSource::ProviderLive),
        input_rate_nano_per_million: Some(292_500_000),
        output_rate_nano_per_million: Some(1_170_000_000),
        cached_input_rate_nano_per_million: None,
        energy_rate_nano_per_kwh: None,
        token_cost_nano: Some(1_462_500),
        energy_cost_nano: None,
    };
    terminal.cost = Some(CostBreakdown {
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
            cached_input_rate_nano_per_million: None,
            total_nano: 3_700_000_000,
        }),
        energy_cost: None,
        image_cost: None,
        total: breakdown_core::ai::CostTotal {
            status: breakdown_core::ai::CostTotalStatus::Known,
            currency: Some(breakdown_core::ai::Currency::Usd),
            total_nano: Some(3_700_000_000 + 1_462_500),
        },
        decision: Some(decision),
    });
    terminal.updated_at = Timestamp::now();
    ports.ai_import_queue.update_and_notify(terminal).await;
    let terminal_frame = next_frame(&mut body).await.expect("terminal frame");
    let payload = frame_data(&terminal_frame).expect("terminal data");
    assert_eq!(payload["job"]["status"], "succeeded");
    let cost = &payload["job"]["cost"];
    assert_eq!(cost["status"], "known");
    assert_eq!(cost["currency"], "USD");
    assert_eq!(cost["token_cost"]["tokens_in"], 1_000u64);
    assert_eq!(
        cost["token_cost"]["total_nano"],
        serde_json::json!(3_700_000_000_i64)
    );
    // The Decision-Model component keeps its own identity and rate card
    // (issue #768) …
    assert_eq!(cost["decision"]["provider"], "eurouter");
    assert_eq!(cost["decision"]["model"], "clef-flash");
    assert_eq!(cost["decision"]["tokens_in"], 3_000u64);
    assert_eq!(
        cost["decision"]["input_rate_nano_per_million"],
        serde_json::json!(292_500_000_i64)
    );
    assert_eq!(
        cost["decision"]["token_cost_nano"],
        serde_json::json!(1_462_500_i64)
    );
    // … and the total is the sum the user pays, not a single component.
    assert_eq!(cost["total"]["status"], "known");
    assert_eq!(cost["total"]["currency"], "USD");
    assert_eq!(
        cost["total"]["total_nano"],
        serde_json::json!(3_700_000_000_i64 + 1_462_500_i64)
    );
    assert!(next_frame(&mut body).await.is_none());
}

#[tokio::test]
async fn terminal_succeeded_frame_without_pricing_keeps_cost_unknown_not_null() {
    let ports = FakePorts::default();
    let job = running_job(AiImportJobId::new());
    ports.ai_import_queue.seed(job.clone()).await;
    let app = state(ports.clone());

    let (_status, mut body) = open_stream(app, job.id, no_headers()).await;
    let _snapshot = next_frame(&mut body).await.expect("snapshot frame");

    // An unpriced model completes with the honest `unknown` snapshot —
    // never a fabricated zero.
    let mut terminal = job;
    terminal.status = JobStatus::Succeeded;
    terminal.cost = Some(breakdown_core::ai::CostBreakdown::unknown());
    terminal.updated_at = Timestamp::now();
    ports.ai_import_queue.update_and_notify(terminal).await;
    let terminal_frame = next_frame(&mut body).await.expect("terminal frame");
    let payload = frame_data(&terminal_frame).expect("terminal data");
    assert_eq!(payload["job"]["cost"]["status"], "unknown");
    assert!(payload["job"]["cost"].get("token_cost").is_none());
}
