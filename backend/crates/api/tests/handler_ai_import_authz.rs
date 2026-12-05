// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)

//! Handler-level authorization tests for the AI import gates (issue #175).
//!
//! The AI import handlers on `Authenticated`-only routes must authorize
//! handler-internally via the `AuthorizationPolicy` held in `AppState`:
//! granted callers pass (200), denied callers get `403`, and *read-model
//! failures must stay visible as mapped server errors* (503), never silently
//! converted into a denial.

// Test code: the workspace denies `clippy::expect_used`; assertions on
// handler `Result` returns use `.expect()`/`.expect_err()` with explicit
// messages. No other lints are suppressed — the allow list is kept minimal.
#![allow(
    clippy::expect_used,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
use crate::common;

use api::problems::Json; // test-only alias for the wrapper extractor (ADR-031)
use axum::extract::State;
use axum::http::StatusCode;

use api::auth::CurrentUser;
use api::handlers::{get_ai_import_defaults, list_ai_models, list_ai_providers};
use api::state::AppState;
use breakdown_core::error::DomainError;
use breakdown_core::shared::BlockId;
use common::FakePorts;

/// Build a handler state with AI import enabled and a membership repo whose
/// credential-role gate is controlled by `credential_role_override`.
async fn ai_import_state(ports: FakePorts) -> AppState<FakePorts> {
    AppState::with_ai_import(
        ports,
        /*ai_import_enabled=*/ true,
        /*max_document_bytes=*/ 1024,
        Vec::new(),
    )
}

fn dummy_user() -> CurrentUser {
    CurrentUser::dummy("ai-import-test-user")
}

/// Seed an active credential-role (designer) membership for the test user so
/// the credential gate resolves allow from seeded rows (issue #348).
async fn seed_credential_member(ports: &FakePorts) {
    ports
        .membership_repo
        .seed_credential_designer(BlockId::new(), dummy_user().sub)
        .await;
}

#[tokio::test]
async fn list_ai_providers_allows_credential_role_member() {
    let ports = FakePorts::default();
    // Seed-backed allow: an active designer, resolved from the seeded rows.
    seed_credential_member(&ports).await;
    let state = ai_import_state(ports).await;

    let result = list_ai_providers::<FakePorts>(State(state), dummy_user()).await;
    let (status, Json(_)) = result.expect("granted caller should succeed");
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn list_ai_providers_serves_the_decision_capability_flag() {
    // Issue #736: the Decision provider picker must read the capability from
    // THIS route instead of a hardcoded client allowlist. The flag is the
    // contract, so pin the exact key set the picker will render and the
    // agreement with the predicate the decision-models route rejects on.
    let ports = FakePorts::default();
    seed_credential_member(&ports).await;
    let state = ai_import_state(ports).await;

    let result = list_ai_providers::<FakePorts>(State(state), dummy_user()).await;
    let (status, Json(providers)) = result.expect("granted caller should succeed");
    assert_eq!(status, StatusCode::OK);
    assert!(!providers.is_empty(), "the registry always lists providers");

    let mut capable: Vec<&str> = providers
        .iter()
        .filter(|info| info.decision_capable)
        .map(|info| info.key.as_str())
        .collect();
    capable.sort_unstable();
    assert_eq!(capable, vec!["eurouter", "neuralwatt", "openrouter"]);

    // Every flag agrees with the core predicate the decision-models route
    // answers 422 from — one source, observed from two sides.
    for info in &providers {
        assert_eq!(
            info.decision_capable,
            breakdown_core::ai::is_decision_capable(info.provider),
            "provider {} disagrees with is_decision_capable",
            info.key
        );
    }
    // A text-only provider is advertised as NOT capable — the picker must not
    // offer a provider whose decision catalog is empty.
    let openai = providers
        .iter()
        .find(|info| info.key == "openai")
        .expect("openai is a curated provider");
    assert!(!openai.decision_capable);
}

#[tokio::test]
async fn list_ai_providers_denies_non_credential_role_member() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Ok(false));
    let state = ai_import_state(ports).await;

    let result = list_ai_providers::<FakePorts>(State(state), dummy_user()).await;
    let problem = result
        .expect_err("denied caller must get an error")
        .into_problem();
    assert_eq!(problem.status, 403);
    assert_eq!(problem.code, "ai-config.forbidden");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn list_ai_providers_propagates_repo_failure_as_server_error() {
    let ports = FakePorts::default();
    // A read-model failure must remain a mapped server error (503), NOT be
    // conflated with an authorization denial (403) — issue #175 requirement.
    *ports.membership_repo.credential_role_override.lock().await = Some(Err(
        DomainError::service_unavailable("membership repo down"),
    ));
    let state = ai_import_state(ports).await;

    let result = list_ai_providers::<FakePorts>(State(state), dummy_user()).await;
    let problem = result
        .expect_err("repo failure must surface as an error")
        .into_problem();
    assert_eq!(problem.status, 503);
    // Tranche 1: internal error text never leaves the server; the code is the
    // contract (ADR-031 decision 6).
    assert_eq!(problem.code, "domain.service-unavailable");
    assert!(!problem.detail.contains("membership repo down"));
}

#[tokio::test]
async fn list_ai_models_allows_credential_role_member() {
    let ports = FakePorts::default();
    // Seed-backed allow: an active designer, resolved from the seeded rows.
    seed_credential_member(&ports).await;
    let state = ai_import_state(ports).await;

    let result = list_ai_models::<FakePorts>(
        State(state),
        dummy_user(),
        api::problems::Path("neuralwatt".to_owned()),
    )
    .await;
    let (status, Json(_)) = result.expect("granted caller should succeed");
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn list_ai_models_denies_non_credential_role_member() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Ok(false));
    let state = ai_import_state(ports).await;

    let result = list_ai_models::<FakePorts>(
        State(state),
        dummy_user(),
        api::problems::Path("neuralwatt".to_owned()),
    )
    .await;
    let problem = result
        .expect_err("denied caller must get an error")
        .into_problem();
    assert_eq!(problem.status, 403);
    assert_eq!(problem.code, "ai-config.forbidden");
    // Detail is localized (ADR-031 D5); the code is the contract.
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn list_ai_models_propagates_repo_failure_as_server_error() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Err(
        DomainError::service_unavailable("membership repo down"),
    ));
    let state = ai_import_state(ports).await;

    let result = list_ai_models::<FakePorts>(
        State(state),
        dummy_user(),
        api::problems::Path("neuralwatt".to_owned()),
    )
    .await;
    let problem = result
        .expect_err("repo failure must surface as an error")
        .into_problem();
    assert_eq!(problem.status, 503);
    // Tranche 1: internal error text never leaves the server; the code is the
    // contract (ADR-031 decision 6).
    assert_eq!(problem.code, "domain.service-unavailable");
    assert!(!problem.detail.contains("membership repo down"));
}

#[tokio::test]
async fn get_ai_import_defaults_allows_credential_role_member() {
    // Issue #471: `GET /v1/ai-import/defaults` is gated like the other
    // catalog reads; a granted caller gets the prompt defaults.
    let ports = FakePorts::default();
    seed_credential_member(&ports).await;
    let state = ai_import_state(ports).await;

    let result = get_ai_import_defaults::<FakePorts>(State(state), dummy_user()).await;
    let (status, Json(defaults)) = result.expect("granted caller should succeed");
    assert_eq!(status, StatusCode::OK);
    // Wire contract: both prompt defaults are present and non-empty
    // (read from the built-in TOML; the env override is absent in tests).
    assert!(!defaults.script.is_empty(), "script default must be served");
    assert!(
        !defaults.schedule.is_empty(),
        "schedule default must be served"
    );
}

#[tokio::test]
async fn get_ai_import_defaults_denies_non_credential_role_member() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Ok(false));
    let state = ai_import_state(ports).await;

    let result = get_ai_import_defaults::<FakePorts>(State(state), dummy_user()).await;
    let problem = result
        .expect_err("denied caller must get an error")
        .into_problem();
    assert_eq!(problem.status, 403);
    assert_eq!(problem.code, "ai-config.forbidden");
    assert!(!problem.detail.is_empty());
}

#[tokio::test]
async fn get_ai_import_defaults_propagates_repo_failure_as_server_error() {
    let ports = FakePorts::default();
    *ports.membership_repo.credential_role_override.lock().await = Some(Err(
        DomainError::service_unavailable("membership repo down"),
    ));
    let state = ai_import_state(ports).await;

    let result = get_ai_import_defaults::<FakePorts>(State(state), dummy_user()).await;
    let problem = result
        .expect_err("repo failure must surface as an error")
        .into_problem();
    assert_eq!(problem.status, 503);
    assert_eq!(problem.code, "domain.service-unavailable");
    assert!(!problem.detail.contains("membership repo down"));
}
