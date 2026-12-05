// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
// Copyright (C) 2024-2026 Breakdown RS Contributors

use api::handlers::get_block_audit;
use api::problems::Json; // test-only alias for the wrapper extractor (ADR-031)
use api::problems::{Path, Query};
use api::state::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use breakdown_core::audit::AuditEntry;
use breakdown_core::shared::{BlockId, UserId};
use common::FakePorts;
use jiff::Timestamp;
use serde_json::json;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::common;
#[tokio::test]
async fn get_block_audit_returns_journal_entries_for_block() {
    let ports = FakePorts::default();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    ports.audit_repo.entries.lock().await.push(AuditEntry {
        id: Uuid::now_v7(),
        entity_type: "membership".to_string(),
        entity_id: block_id.0.to_string(),
        event_type: "OwnerBootstrapped".to_string(),
        block_id: Some(block_id),
        project_id: None,
        actor: Some(UserId::from_sub("user-1")),
        payload: json!({ "role": "piece_assistant" }),
        occurred_at: Timestamp::now(),
    });

    let result = get_block_audit::<FakePorts>(
        State(AppState::new(ports)),
        Path(block_id.0),
        Query(api::handlers::ListParams {
            limit: Some(10),
            offset: Some(0),
            episode_id: None,
            season_id: None,
            project_id: None,
        }),
    )
    .await;

    let (status, Json(entries)) = result.expect("audit query should succeed");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entity_type, "membership");
    assert_eq!(entries[0].event_type, "OwnerBootstrapped");
    assert_eq!(
        entries[0]
            .actor
            .as_ref()
            .map(breakdown_core::shared::UserId::as_str),
        Some("user-1")
    );
}

#[test]
fn openapi_doc_includes_block_audit_path_and_schema() {
    let doc = api::ApiDoc::openapi();
    let json = serde_json::to_string(&doc).expect("ApiDoc serializes to JSON");
    assert!(
        json.contains("/blocks/{id}/audit"),
        "GET /blocks/{{id}}/audit must be registered in ApiDoc"
    );
    assert!(
        json.contains("AuditEntry"),
        "AuditEntry schema must be registered in ApiDoc components"
    );
    // §10 membership-management endpoints
    for path in [
        "/blocks/{id}/members",
        "/blocks/{id}/members/accept",
        "/blocks/{id}/members/leave",
        "/blocks/{id}/members/{user_id}/role",
        "/blocks/{id}/members/{user_id}",
    ] {
        assert!(
            json.contains(path),
            "membership path {path} must be registered in ApiDoc"
        );
    }
    for schema in [
        "MembershipView",
        "InviteMemberRequest",
        "GrantRoleRequest",
        "Role",
    ] {
        assert!(
            json.contains(schema),
            "{schema} schema must be registered in ApiDoc components"
        );
    }
}
