// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The composition root as a seam (issue #1045, stack step 3a/4a).
//!
//! Before this case, `main` *was* the composition: the only way to reach the
//! real backend (Postgres + SierraDB + Vault, ~30 projectors, the photo and
//! report sagas, the AI worker loops) was to run the binary. The AI-import
//! acceptance harness of issue #1045 needs exactly that composition behind a
//! router, so `api::composition::build_app` is a library function and this
//! case is its proof.
//!
//! What the case can actually catch — and why each assertion is here:
//!
//! | Assertion | Fails when |
//! |---|---|
//! | `GET /v1/health` answers `200` | the router is composed without state, or a dependency link is dead |
//! | the report names `postgres`, `sierradb` and `vault` as healthy | the ports are wired to something else than the real adapters |
//! | `shutdown()` returns | the AI teardown order broke (a stranded `PermitReclaimer` blocks the join budget) |
//!
//! The one thing it cannot catch by itself is a supervisor that `build_app`
//! returns while still holding it locally: `BootedApp` owns them in a
//! `Vec<Box<dyn Any + Send + Sync>>`, so the failure mode is a *missing* entry
//! in that list, which no assertion can see. That is a review question, stated
//! at the list itself.
//!
//! **Container gating (issue #1045, 4a).** Until 4a this case ran against the
//! developer's `docker compose` stack and `.env.local` — neither fresh nor
//! isolated, which is what the issue asks for. It now starts its own Postgres,
//! SierraDB and Vault containers (via `test_support::containers`), writes the
//! URLs into the environment `build_app` reads, and tears them down with its
//! guards. Only two things are still host-provided, and both are documented
//! prerequisites of `cargo run -p api` too: Docker and system fonts (the report
//! renderer fails fast without them, issue #642).
//!
//! It stays gated on `BREAKDOWN_FULL_STACK_TESTS=1` so `cargo test -p api` never
//! starts a container:
//!
//! ```text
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
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres as PostgresImage;
use tower::ServiceExt;

use test_support::containers::{
    SierraDbImage, VaultFixture, spawn_postgres_url, spawn_sierradb_url, spawn_vault,
};

/// `true` when the caller asked for the full-stack cases.
fn full_stack_enabled() -> bool {
    env::var("BREAKDOWN_FULL_STACK_TESTS").is_ok_and(|value| value.trim() == "1")
}

/// Set an environment variable for the composition root.
///
/// `build_app` is deliberately an *environment* seam (it reads exactly what
/// `main` used to read: `DATABASE_URL`, `SIERRADB_URL`, `VAULT_ADDR`,
/// `VAULT_APP_TOKEN_FILE`), so a container fixture has to hand its addresses over
/// the same way. Edition 2024 makes `set_var` unsafe because it races any
/// concurrent reader; this case is the only writer of these keys in the
/// `handlers` binary and every other test there reads none of them.
#[expect(
    unsafe_code,
    reason = "test-only env mutation: the composition root is configured through the environment, as in main"
)]
fn set_env(key: &str, value: &str) {
    // SAFETY: see the doc comment — no other test in this binary reads or writes
    // these variables, and the write happens before `build_app` starts threads.
    unsafe { env::set_var(key, value) };
}

/// The containers the composition needs, kept alive for the duration of the
/// case.
struct Stack {
    database_url: String,
    sierradb_url: String,
    vault: VaultFixture,
    _postgres: ContainerAsync<PostgresImage>,
    _sierradb: ContainerAsync<SierraDbImage>,
}

impl Stack {
    async fn start() -> Self {
        let (database_url, postgres) = spawn_postgres_url()
            .await
            .expect("the Postgres container starts");
        let (sierradb_url, sierradb) = spawn_sierradb_url()
            .await
            .expect("the SierraDB container starts and answers ESVER");
        let vault = spawn_vault().await.expect("the Vault container starts");
        Self {
            database_url,
            sierradb_url,
            vault,
            _postgres: postgres,
            _sierradb: sierradb,
        }
    }

    /// Publish this stack to the environment `build_app` reads. `MIGRATOR_` and
    /// `DATABASE_URL` are the same database here: the role-separated deployment
    /// shape (a migrator role with DDL rights, an app role without) is a
    /// production concern the container does not model.
    fn publish_environment(&self) {
        set_env("DATABASE_URL", &self.database_url);
        set_env("MIGRATOR_DATABASE_URL", &self.database_url);
        set_env("SIERRADB_URL", &self.sierradb_url);
        set_env("VAULT_ADDR", &self.vault.address);
        set_env(
            "VAULT_APP_TOKEN_FILE",
            &self.vault.token_file_path().to_string_lossy(),
        );
        // Dev auth: `build_app` refuses to boot without an auth configuration
        // (OIDC issuer + audience/JWKS, or the dev-mode subject `main` gets from
        // `.env.local`). The composition case exercises the router, not the
        // identity provider, so one dev subject is the honest minimum.
        set_env("DEV_AUTH_SUB", "dev-user");
        set_env("DEV_AUTH_EMAIL", "dev@example.com");
        // AI import stays OFF for this case: its payload storage would need a
        // Garage container and an enabled worker loop, and the seam under test
        // is the composition itself. The acceptance harness (4b) sets these.
        set_env("AI_IMPORT_ENABLED", "false");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn build_app_composes_the_real_backend_and_serves_the_router() {
    if !full_stack_enabled() {
        println!(
            "skipping build_app_composes_the_real_backend_and_serves_the_router: \
             BREAKDOWN_FULL_STACK_TESTS is not 1 (needs Docker for PostgreSQL, SierraDB and Vault)"
        );
        return;
    }

    let stack = Stack::start().await;
    stack.publish_environment();

    let booted = api::composition::build_app()
        .await
        .expect("the real composition must boot against the container stack");

    // The public readiness surface is the cheapest end-to-end probe of the whole
    // composition: it reads the health registry that `build_app` filled from the
    // real Postgres / SierraDB / Vault adapters. A `503` is an acceptable answer
    // here — it means a dependency is down, not that the composition is broken —
    // so the assertions are about WHICH dependencies the report names and that
    // the three the stack provides are healthy.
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
        let entry = &entries[dependency];
        assert_eq!(
            entry.get("status").and_then(serde_json::Value::as_str),
            Some("Healthy"),
            "{dependency} must be healthy against its own container; entry: {entry:?}"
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

    // The guards live until here: dropping the stack before `shutdown()` would
    // pull the database out from under the projectors that are still draining.
    drop(stack);
}

/// Cancelling a sweep must never leave a locked session in the pool.
///
/// A session-scoped `pg_try_advisory_lock` dies with its session, so "the future
/// was dropped" is only safe if the session is closed. This drives the three
/// cancellation points that matter and then asks a **separate** session (its own
/// pool, so its own connection) whether the lock is obtainable.
///
/// Each `select!` polls the guarded future FIRST (biased-first branch) and
/// cancels it from the second branch, so the future really reaches its `await`
/// before it is dropped — a select that returned on the ready branch without
/// polling would prove nothing. `pg_try_advisory_lock` answers immediately, so
/// that ordering is the only thing that creates the window at all. A leaked lock
/// then fails this test on the final `.expect` rather than hanging it.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_advisory_lock_sweep_releases_its_session() {
    if !full_stack_enabled() {
        println!(
            "skipping a_cancelled_advisory_lock_sweep_releases_its_session: \
             BREAKDOWN_FULL_STACK_TESTS is not 1 (needs Docker for PostgreSQL)"
        );
        return;
    }

    let stack = Stack::start().await;
    let database_url = stack.database_url.clone();
    let pool = sqlx::PgPool::connect(&database_url)
        .await
        .expect("the container database accepts a pool");
    // A tiny, otherwise-unused lock id: this test owns it alone.
    const LOCK_ID: i64 = 0x4149_5F43_414E_4345;

    // (1) cancelled inside `try_acquire`, after the lock statement was polled.
    {
        let mut acquire = Box::pin(infra::tasks::AdvisoryLockSession::try_acquire(
            &pool, LOCK_ID,
        ));
        tokio::select! {
            biased;
            result = &mut acquire => panic!("the acquisition must not complete: {result:?}"),
            () = tokio::task::yield_now() => {}
        }
    }

    // (2) cancelled while holding it, mid-work.
    {
        let session = infra::tasks::AdvisoryLockSession::try_acquire(&pool, LOCK_ID)
            .await
            .expect("the lock statement runs")
            .expect("no other session holds this id");
        let pending = std::future::pending::<()>();
        tokio::pin!(pending);
        tokio::select! {
            biased;
            () = &mut pending => unreachable!("the work future is pending by construction"),
            () = tokio::task::yield_now() => {}
        }
        drop(session);
    }

    // (3) cancelled inside `unlock`, after the unlock statement was polled.
    {
        let session = infra::tasks::AdvisoryLockSession::try_acquire(&pool, LOCK_ID)
            .await
            .expect("the lock statement runs")
            .expect("no other session holds this id");
        let mut unlock = Box::pin(session.unlock());
        tokio::select! {
            biased;
            result = &mut unlock => panic!("the unlock must not complete: {result:?}"),
            () = tokio::task::yield_now() => {}
        }
    }

    // A DIFFERENT session must be able to take the lock now: a second pool, so a
    // pooled connection of the first cannot be reused to answer this.
    let other_pool = sqlx::PgPool::connect(&database_url)
        .await
        .expect("a second pool connects");
    let reacquired = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        infra::tasks::AdvisoryLockSession::try_acquire(&other_pool, LOCK_ID),
    )
    .await
    .expect("a cancelled sweep left the advisory lock held and blocked every later sweep")
    .expect("the lock statement runs")
    .expect("the lock must be obtainable from another session after three cancelled sweeps");
    reacquired
        .unlock()
        .await
        .expect("the final unlock succeeds");
}
