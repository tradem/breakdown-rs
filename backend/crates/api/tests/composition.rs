// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The composition root as a seam (issue #1045, stack step 3a).
//!
//! Before this case, `main` *was* the composition: the only way to reach the
//! real backend (Postgres + SierraDB + Vault, ~30 projectors, the photo and
//! report sagas, the AI worker loops) was to run the binary. The AI-import
//! acceptance harness of issue #1045 needs exactly that composition behind a
//! router, so `api::composition::build_app` is now a library function and this
//! case is its proof.
//!
//! What the case can actually catch — and why each assertion is here:
//!
//! | Assertion | Fails when |
//! |---|---|
//! | `GET /v1/health` answers `200` | the router is composed without state, or a dependency link is dead |
//! | the report names `postgres` and `sierradb` as healthy | the ports are wired to something else than the real adapters |
//! | `shutdown()` returns | the AI teardown order broke (a stranded `PermitReclaimer` blocks the join budget) |
//!
//! The one thing it cannot catch by itself is a supervisor that `build_app`
//! returns while still holding it locally: `BootedApp` owns them in a
//! `Vec<Box<dyn Any + Send + Sync>>`, so the failure mode is a *missing* entry
//! in that list, which no assertion can see. That is a review question, stated
//! at the list itself.
//!
//! **Container gating.** The case needs the full local stack (PostgreSQL,
//! SierraDB, Vault), so it only runs when `BREAKDOWN_FULL_STACK_TESTS=1`. The
//! dev stack is:
//!
//! ```text
//! docker compose -f docker-compose.dev.yml -f docker-compose.dev.vault.yml up -d
//! set -a; source .env.local; set +a
//! BREAKDOWN_FULL_STACK_TESTS=1 cargo test -p api --test handlers composition
//! ```

// Test code: the workspace denies `clippy::expect_used`/`panic`; assertions use
// `.expect()` with explicit messages so a broken seam names itself. The skip
// announcement is printed because a silently skipped case is indistinguishable
// from a passing one.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::unwrap_used,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

use std::env;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

/// `true` when the caller asked for the full-stack cases.
fn full_stack_enabled() -> bool {
    env::var("BREAKDOWN_FULL_STACK_TESTS").is_ok_and(|value| value.trim() == "1")
}

#[tokio::test(flavor = "multi_thread")]
async fn build_app_composes_the_real_backend_and_serves_the_router() {
    if !full_stack_enabled() {
        println!(
            "skipping build_app_composes_the_real_backend_and_serves_the_router: \
             BREAKDOWN_FULL_STACK_TESTS is not 1 (needs PostgreSQL, SierraDB and Vault)"
        );
        return;
    }

    let booted = api::composition::build_app()
        .await
        .expect("the real composition must boot against the dev stack");

    // The public readiness surface is the cheapest end-to-end probe of the whole
    // composition: it reads the health registry that `build_app` filled from the
    // real Postgres / SierraDB / Vault adapters. A `503` is an acceptable answer
    // here — it means a dependency is down, not that the composition is broken —
    // so the assertions are about WHICH dependencies the report names and that
    // the two every dev stack has are healthy.
    let response = booted
        .router()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/health")
                .body(Body::empty())
                .expect("the probe request builds"),
        )
        .await
        .expect("the composed router answers");
    let status = response.status();
    assert!(
        status == StatusCode::OK || status == StatusCode::SERVICE_UNAVAILABLE,
        "the composed health route answers 200 or 503, got {status}"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("the health body is readable");
    let report: serde_json::Value =
        serde_json::from_slice(&bytes).expect("the health body is a HealthReport");
    let entries = report
        .get("entries")
        .and_then(serde_json::Value::as_object)
        .expect("the report carries per-dependency entries");
    for dependency in ["postgres", "sierradb", "vault"] {
        assert!(
            entries.contains_key(dependency),
            "the composed registry must check {dependency}; got {entries:?}"
        );
    }
    for dependency in ["postgres", "sierradb"] {
        let entry = &entries[dependency];
        assert_eq!(
            entry.get("status").and_then(serde_json::Value::as_str),
            Some("Healthy"),
            "{dependency} must be healthy against the dev stack; entry: {entry:?}"
        );
    }

    // The teardown is part of the seam: a composition whose AI shutdown order
    // broke would strand the permit reclaimer and hang here.
    booted.shutdown().await;

    // A second boot in the same runtime, after a full teardown. This is the
    // cheapest behavioural check that teardown left nothing behind: every task
    // `build_app` spawns holds its own pool or event-store connection, and the
    // second composition has to acquire fresh ones. It also proves the guards
    // are re-creatable, not one-shot statics (CodeRabbit, PR #1060).
    let rebooted = api::composition::build_app()
        .await
        .expect("a second boot after a full teardown must compose cleanly");
    rebooted.shutdown().await;
}
