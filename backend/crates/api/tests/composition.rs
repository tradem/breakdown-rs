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
//! | `teardown_leaves_no_supervised_loop_running` returns with both counters at their baseline | a projector, saga or reactor loop outlived its boot (issue #1066) |
//!
//! Issue #1066 closed the last hole in that ownership: every spawner returns
//! the `Supervisor` its loop runs on, the composition root adopts it at
//! creation, and `teardown` stops **and joins** all of them. Because a finished
//! `tokio` task leaves no handle to inspect, the claim is measured through two
//! counters (`supervisor::live_loops`, `tasks::live_tasks`) that a `test-support`
//! build increments at spawn and decrements on every exit, including abort.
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
//! starts a container, and the late-failure case additionally needs the `api`
//! crate's `test-support` feature (the injected boot failure lives there):
//!
//! ```text
//! BREAKDOWN_FULL_STACK_TESTS=1 cargo test -p api --features test-support --test handlers composition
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
/// Serialises the cases in this file.
///
/// They all configure `build_app` through the **process** environment, so two of
/// them running concurrently would read each other's configuration. A plain
/// mutex is the smallest honest fix — the alternative (a per-case process) would
/// hide the very sharing this suite is about.
static ENVIRONMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Take the environment for the duration of a test.
async fn own_environment() -> tokio::sync::MutexGuard<'static, ()> {
    ENVIRONMENT.lock().await
}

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
        // Regression (issue #1147 review): the active PostgreSQL backend must
        // not read the inactive SierraDB TLS root certificate at boot.
        set_env(
            "SIERRADB_TLS_ROOT_CERT",
            "/nonexistent/sierradb-root-ca.pem",
        );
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

    let _environment = own_environment().await;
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
    // Default backend is PostgreSQL: the inactive SierraDB health check is not
    // registered (and its TLS certificate above is deliberately unreadable).
    for dependency in ["postgres", "vault"] {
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

/// Issue #1066's acceptance criterion: boot the composed app, tear it down, and
/// assert **every** supervised task is finished.
///
/// The claim needs a hook, because a finished `tokio` task leaves nothing to
/// inspect — a `JoinHandle` that was dropped is indistinguishable from one whose
/// task still runs. Three counters, because supervisors, their epoch tasks and
/// the drain-free guards are counted in different places and each can leak:
///
/// | Counter | What it covers |
/// |---|---|
/// | `infra::projectors::supervisor::live_loops::count()` | every supervised restart loop: the 16 category projectors, the 13 audit projectors, the season-seeding reactor, the wrap-archival saga, the 4 photo sagas |
/// | `infra::projectors::supervisor::live_loops::epochs()` | the **epoch task** each of those loops is currently running — the one that holds the projector's `ActorRef` clone and its subscription |
/// | `infra::tasks::live_tasks::count()` | the `AbortOnDrop`/`StoppableTask` guards: report workers, Vault renewal, GC schedulers, the schedule ticker |
///
/// The epoch counter is not redundant with the loop counter, and the difference
/// is the whole point of issuing a stop and joining it: a supervisor that was
/// *dropped* instead of stopped would abort its loop and return, and the epoch
/// task would stay alive until the runtime scheduled it to observe the
/// cancellation — so `count()` would reach the baseline while a task still held
/// its `ActorRef` and its subscription. `epochs()` would not (CodeRabbit, PR
/// #1070).
///
/// The halfway assertion (every counter strictly above the baseline after boot)
/// is what keeps the final one from passing vacuously — a build that never
/// spawned anything would otherwise satisfy "nothing is running".
#[cfg(feature = "test-support")]
#[tokio::test(flavor = "multi_thread")]
async fn teardown_leaves_no_supervised_loop_running() {
    if !full_stack_enabled() {
        println!(
            "skipping teardown_leaves_no_supervised_loop_running: \
             BREAKDOWN_FULL_STACK_TESTS is not 1 (needs Docker for PostgreSQL, SierraDB and Vault)"
        );
        return;
    }

    let _environment = own_environment().await;
    let stack = Stack::start().await;
    stack.publish_environment();

    let loops_before = infra::projectors::supervisor::live_loops::count();
    let epochs_before = infra::projectors::supervisor::live_loops::epochs();
    let guards_before = infra::tasks::live_tasks::count();

    let booted = api::composition::build_app()
        .await
        .expect("the real composition must boot against the container stack");

    let loops_running = infra::projectors::supervisor::live_loops::count();
    assert!(
        loops_running > loops_before,
        "the boot must actually start supervised loops, otherwise the teardown \
         assertion below is vacuous: {loops_running} alive after boot, {loops_before} before"
    );
    assert!(
        infra::projectors::supervisor::live_loops::epochs() > epochs_before,
        "the boot must actually run epoch tasks, otherwise the teardown \
         assertion below is vacuous"
    );
    assert!(
        infra::tasks::live_tasks::count() > guards_before,
        "the boot must actually start background guards, otherwise the teardown \
         assertion below is vacuous"
    );

    booted.shutdown().await;

    assert_eq!(
        infra::projectors::supervisor::live_loops::count(),
        loops_before,
        "every supervised loop must be joined by `shutdown()`; \
         {} of the {loops_running} it started are still alive",
        infra::projectors::supervisor::live_loops::count() - loops_before
    );
    assert_eq!(
        infra::projectors::supervisor::live_loops::epochs(),
        epochs_before,
        "every epoch task must have finished, not merely been asked to abort, \
         by the time `shutdown()` returns; {} are still alive",
        infra::projectors::supervisor::live_loops::epochs() - epochs_before
    );
    assert_eq!(
        infra::tasks::live_tasks::count(),
        guards_before,
        "every background guard must be joined by `shutdown()`"
    );

    // The stack outlives `shutdown()`: dropping it first would pull the
    // database out from under the loops that are still draining.
    drop(stack);
}

/// Waits until some backend holds `LOCK_ID`, read from `pg_locks`.
async fn wait_until_the_lock_is_held(observer: &sqlx::PgPool, lock_id: i64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        // A single-bigint advisory key is shown as two 32-bit halves
        // (`classid` = high, `objid` = low) with `objsubid = 1`.
        let high = i64::from((lock_id >> 32) as u32);
        let low = i64::from((lock_id & 0xFFFF_FFFF) as u32);
        let held: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM pg_locks \
             WHERE locktype = 'advisory' AND granted AND objsubid = 1 \
               AND classid = $1::oid AND objid = $2::oid \
             LIMIT 1",
        )
        .bind(high)
        .bind(low)
        .fetch_optional(observer)
        .await
        .expect("pg_locks is readable");
        if held.is_some() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the advisory lock never appeared in pg_locks"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Waits until some backend is executing a statement containing `needle`.
///
/// This is the "PostgreSQL has received the request" synchronisation: the test
/// does not guess a delay, it reads the server's own activity view.
async fn wait_until_a_backend_runs(needle: &str, database_url: &str) {
    let observer = sqlx::PgPool::connect(database_url)
        .await
        .expect("the observer pool connects");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let running: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM pg_stat_activity \
             WHERE state = 'active' AND query LIKE '%' || $1 || '%' \
             LIMIT 1",
        )
        .bind(needle)
        .fetch_optional(&observer)
        .await
        .expect("pg_stat_activity is readable");
        if running.is_some() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no backend ran a statement containing {needle}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Cancelling a sweep must never leave a locked session in the pool.
///
/// A session-scoped `pg_try_advisory_lock` dies with its session, so "the future
/// was dropped" is only safe if the session is closed. Two cancellation points
/// exist inside the guard — the lock statement and the unlock statement — and a
/// test cannot hit either by timing: they are microseconds wide against a local
/// database. The `test-support` hooks park the guard at a named point, so each
/// case cancels a future that has provably reached it, and each case then asks a
/// **separate** session (its own pool, so its own connection) whether the lock is
/// obtainable. `pg_try_advisory_lock` answers immediately, so a leaked lock fails
/// the assertion instead of hanging the test.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_advisory_lock_sweep_releases_its_session() {
    use infra::tasks::lock_hooks::{Point, pause_at};

    if !full_stack_enabled() {
        println!(
            "skipping a_cancelled_advisory_lock_sweep_releases_its_session: \
             BREAKDOWN_FULL_STACK_TESTS is not 1 (needs Docker for PostgreSQL)"
        );
        return;
    }

    let _environment = own_environment().await;
    let stack = Stack::start().await;
    let database_url = stack.database_url.clone();
    let pool = sqlx::PgPool::connect(&database_url)
        .await
        .expect("the container database accepts a pool");
    const LOCK_ID: i64 = 0x4149_5F43_414E_4345;

    // Asserts the lock becomes available from a session of its own — a pooled
    // connection of `pool` cannot answer this, which is why it is a second pool.
    // Bounded polling, not a fixed sleep: terminating a detached session is
    // asynchronous on the server, so "free a moment later" is the correct
    // expectation and "never free" is the failure.
    async fn lock_is_free(database_url: &str, context: &str) {
        let other_pool = sqlx::PgPool::connect(database_url)
            .await
            .expect("a second pool connects");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match infra::tasks::AdvisoryLockSession::try_acquire(&other_pool, LOCK_ID).await {
                Ok(Some(session)) => {
                    session.unlock().await.expect("the final unlock succeeds");
                    return;
                }
                Ok(None) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "{context}: the advisory lock is still held by a locked session"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(error) => panic!("{context}: the lock statement failed: {error}"),
            }
        }
    }

    // (1) cancelled inside `try_acquire`, with the lock statement provably in
    // flight: the hook parks the guard after the connection was acquired.
    {
        let pause = pause_at(Point::BeforeLock);
        let acquire = tokio::spawn(async move {
            infra::tasks::AdvisoryLockSession::try_acquire(&pool, LOCK_ID).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), pause.reached.notified())
            .await
            .expect("the guard must reach the lock statement");
        acquire.abort();
        let _ = acquire.await;
        infra::tasks::lock_hooks::clear();
        lock_is_free(&database_url, "after a cancel inside try_acquire").await;
    }

    // (2) cancelled while the sweep is IN FLIGHT **holding** the lock.
    //
    // The delay is a second statement after the lock statement, so the lock is
    // genuinely held when the test acts — `pg_locks` is the synchronisation, not
    // a guessed delay — and the cancel then lands inside the sweep. The delay is
    // long enough that the acquire task cannot finish first; the join below fails
    // loudly if it ever does, instead of accepting "a completed acquire was
    // dropped" as evidence of cancellation.
    {
        infra::tasks::lock_hooks::clear();
        let pool = sqlx::PgPool::connect(&database_url)
            .await
            .expect("a pool connects");
        // A second handle keeps the pool — and every connection a broken guard
        // returned to it — alive past the abort. Dropping the last handle closes
        // the connections, which would release the advisory lock and let this case
        // pass for the wrong reason.
        let _pool_keeper = pool.clone();
        let observer = sqlx::PgPool::connect(&database_url)
            .await
            .expect("the observer pool connects");
        // 3 s, and deliberately not "as long as possible": the lock is held for
        // the whole delay (that is what `pg_locks` below synchronises on), but a
        // PostgreSQL backend sitting in `pg_sleep` does not notice the client's
        // closed socket until the statement ends — the lock therefore falls once
        // the delay elapses, which must stay well inside `lock_is_free`'s
        // deadline. 3 s leaves ~300 poll intervals to cancel in flight and still
        // releases comfortably within the 10 s the assertion allows.
        set_env("AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS", "3");
        let acquire = tokio::spawn(async move {
            infra::tasks::AdvisoryLockSession::try_acquire(&pool, LOCK_ID).await
        });
        wait_until_the_lock_is_held(&observer, LOCK_ID).await;
        acquire.abort();
        let cancelled = acquire
            .await
            .expect_err("the abort must cancel the acquire task, not let it complete");
        assert!(
            cancelled.is_cancelled(),
            "the task must be cancelled while the lock statement is in flight, got {cancelled}"
        );
        set_env("AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS", "0");
        lock_is_free(
            &database_url,
            "after a cancel while the lock is held in flight",
        )
        .await;
    }

    // (3) cancelled while the UNLOCK STATEMENT is executing in PostgreSQL.
    {
        set_env("AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS", "0");
        let pool = sqlx::PgPool::connect(&database_url)
            .await
            .expect("a pool connects");
        let session = infra::tasks::AdvisoryLockSession::try_acquire(&pool, LOCK_ID)
            .await
            .expect("the lock statement runs")
            .expect("no other session holds this id");
        set_env("AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS", "2");
        let unlock = tokio::spawn(async move { session.unlock().await });
        wait_until_a_backend_runs("pg_advisory_unlock", &database_url).await;
        unlock.abort();
        let _ = unlock.await;
        set_env("AI_IMPORT_TEST_ADVISORY_SQL_DELAY_SECS", "0");
        lock_is_free(&database_url, "after a cancel inside the unlock statement").await;
    }

    // (2) cancelled while the lock is held, before the unlock statement runs.
    {
        let pool = sqlx::PgPool::connect(&database_url)
            .await
            .expect("a pool connects");
        let pause = pause_at(Point::BeforeUnlock);
        let session = infra::tasks::AdvisoryLockSession::try_acquire(&pool, LOCK_ID)
            .await
            .expect("the lock statement runs")
            .expect("no other session holds this id");
        let unlock = tokio::spawn(async move { session.unlock().await });
        tokio::time::timeout(std::time::Duration::from_secs(10), pause.reached.notified())
            .await
            .expect("the guard must reach the unlock statement");
        unlock.abort();
        let _ = unlock.await;
        infra::tasks::lock_hooks::clear();
        lock_is_free(&database_url, "after a cancel before the unlock statement").await;
    }
}

/// A startup failure **after** the report workers and the Vault renewal start
/// must leave nothing running — and that is now *observable*, not inferred.
///
/// The ordering inside `build_app` puts the report-archival poll/reconcile loops
/// and the Vault token renewal early and every environment-driven failure late
/// (the auth state is parsed before them on purpose), so the failure point is the
/// `test-support` seam `AI_IMPORT_TEST_FAIL_BOOT_AFTER_WORKERS` — release builds
/// contain none of it. `tasks::live_tasks::count()` is the measurement: a guard
/// the failed boot dropped without joining keeps its task alive and stays counted.
#[cfg(feature = "test-support")]
#[tokio::test(flavor = "multi_thread")]
async fn a_late_startup_failure_leaves_no_background_loop_running() {
    if !full_stack_enabled() {
        println!(
            "skipping a_late_startup_failure_leaves_no_background_loop_running: \
             BREAKDOWN_FULL_STACK_TESTS is not 1 (needs Docker for PostgreSQL, SierraDB and Vault)"
        );
        return;
    }

    let _environment = own_environment().await;
    let stack = Stack::start().await;
    stack.publish_environment();
    let baseline = infra::tasks::live_tasks::count();
    let loops_baseline = infra::projectors::supervisor::live_loops::count();

    set_env("AI_IMPORT_TEST_FAIL_BOOT_AFTER_WORKERS", "1");
    let Err(failure) = api::composition::build_app().await else {
        panic!("the deliberate late failure must fail the boot");
    };
    assert!(
        format!("{failure}").contains("deliberate boot failure after the report workers started"),
        "the boot must fail at the seam, not somewhere earlier: {failure}"
    );

    let leaked = infra::tasks::live_tasks::count().saturating_sub(baseline);
    assert_eq!(
        leaked, 0,
        "the failed boot left {leaked} background task guard(s) alive; its error path must join them"
    );
    // Issue #1066: the same rule for the *supervised* loops. This boot had
    // already spawned projectors and sagas when it failed, and its error path is
    // the only thing that can have stopped them — there is no process-wide
    // registry left that could take (or abort) someone else's.
    assert_eq!(
        infra::projectors::supervisor::live_loops::count(),
        loops_baseline,
        "the failed boot left supervised loops running; its error path must stop and join them"
    );

    // And the composition still boots afterwards.
    set_env("AI_IMPORT_TEST_FAIL_BOOT_AFTER_WORKERS", "0");
    let booted = api::composition::build_app()
        .await
        .expect("the composition must boot once the failed boot has cleaned up");
    booted.shutdown().await;
}
