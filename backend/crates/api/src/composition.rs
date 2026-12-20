// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The composition root, exposed as a library seam (issue #1045, stack step 3a).
//!
//! `main` used to *be* the composition: every port, projector, saga, worker loop
//! and pool was constructed inline in one ~760-line function, so nothing outside
//! the binary could reach the real backend composition. The AI-import acceptance
//! harness of issue #1045 has to drive exactly that composition ("the Gherkin
//! steps use only the public HTTP API and pass against the real backend
//! composition, including projectors and payload storage"), and re-wiring it in a
//! test would be a second composition to keep in sync with this one.
//!
//! [`build_app`] is that seam. The move is **behaviour neutral by construction**:
//! the body is the previous `main` body verbatim, and only three things changed —
//!
//! 1. the supervisors whose `Drop` stops a background task are now owned by
//!    [`BootedApp`] instead of living in `main`'s scope. They *must* outlive the
//!    served router, and a `build_app` that returned while they were still local
//!    would abort them on return. The failure this guards against is already
//!    recorded in this file's history: a missing photo projector left
//!    `GET /pieces/{id}/photos` empty while the upload still answered `201`.
//!    (Issue #1066 closed the hole in that ownership: every projector spawner
//!    returns its supervisor, so the boot owns exactly the loops it started —
//!    there is no process-global registry left to take, and the 16 `ActorRef`s
//!    that used to sit in an untyped keepalive list are gone.)
//! 2. `serve` + the shutdown sequence moved into [`BootedApp::serve`], because
//!    both consume the supervisors and the AI worker handles.
//! 3. `main` now only initialises tracing, calls [`build_app`], binds and serves.
//!
//! Everything else — the env-var contract, the pool sizing, the TLS gate, the
//! projector list, the saga list, the worker wiring — is unchanged.

use axum::Router;
use std::env;
use std::str::FromStr;
use std::sync::Arc;

use crate::auth::{AuthState, AuthorizationState};
use crate::routes::app_router;
use crate::state::{AiPorts, AppState, ProductionPorts};
use anyhow::{Context, Result};
use breakdown_core::ai::{
    AiDocumentSource, AiDocumentStore, AiImportBounds, AiPreviewStore, DocumentStructureExtractor,
};
use breakdown_core::membership::policy::AuthorizationPolicy;
use breakdown_core::settings::CredentialVault;
use infra::ai::{
    AiWorkerRuntime, DRAIN_TIMEOUT, PermitReclaimer, PgAiConcurrencyLimiter,
    UnconfiguredAiPayloadStore, WorkerDeps, shutdown_signal, spawn_schedule_import_worker,
    spawn_script_import_worker,
};
use infra::event_store::{
    AiConfigCommandsImpl, BlockCommandsImpl, CharacterCommandsImpl, CostumeCategoryCommandsImpl,
    EpisodeCommandsImpl, MembershipCommandsImpl, PhotoCommandsImpl, SceneCommandsImpl,
    SceneShootCommandsImpl, SeasonCommandsImpl, SettingsCommandsImpl, ShootingDayCommandsImpl,
    WardrobeCommandsImpl, WrapFinalityGate,
};
use infra::photo::{
    gc::spawn_gc_scheduler, repository::PhotoRepositoryImpl, storage::OpenDalPhotoStorage,
};
use infra::queries::{
    AiConfigRepositoryImpl, AuditRepositoryImpl, BlockRepositoryImpl, CharacterRepositoryImpl,
    CostumeCategoryRepositoryImpl, EpisodeRepositoryImpl, MembershipRepositoryImpl,
    OutfitRepositoryImpl, PieceRepositoryImpl, SceneRepositoryImpl, SceneShootReportRepositoryImpl,
    SceneShootRepositoryImpl, SeasonRepositoryImpl, SettingsRepositoryImpl,
    ShootingDayRepositoryImpl,
};
use infra::reporting::{
    BackupWorkerConfig, MemoryReportArchiveStorage, OpenDalReportArchiveStorage,
    PgReportArchivalQueue, SceneShootReportDataLoader, ScheduleConfig, TypstReportRenderer,
    VaultBackedReportArchiveStorage, spawn_backup_worker, spawn_schedule_ticker,
    spawn_wrap_archival_saga,
};
use kameo_es::command_service::CommandService;
use redis::Client as RedisClient;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower_http::trace::TraceLayer;
use tracing::{error, info, warn};

fn resolve_gdrive_storage(
    settings_repo: &SettingsRepositoryImpl,
    credential_vault: &infra::vault::VaultClient,
) -> Result<VaultBackedReportArchiveStorage, infra::reporting::UnavailableReportArchiveStorage> {
    let settings_id = env::var("REPORT_BACKUP_SETTINGS_ID")
        .ok()
        .and_then(|value| uuid::Uuid::parse_str(&value).ok())
        .ok_or_else(|| {
            infra::reporting::UnavailableReportArchiveStorage::new(
                "GDrive Settings binding id is not configured",
            )
        })?;
    Ok(VaultBackedReportArchiveStorage::new(
        Arc::new(credential_vault.clone()),
        Arc::new(settings_repo.clone()),
        settings_id,
    ))
}

// --- Postgres pool topology (issue #900 M3) ---------------------------------
//
// Two pools over one database. The **app pool** (`DATABASE_MAX_CONNECTIONS`,
// default 20) serves the request path, the AI-import workers and every
// read-model query a handler runs. The **projector pool**
// (`PROJECTOR_DATABASE_MAX_CONNECTIONS`, default 20) serves ONLY the read-model
// writers: the per-aggregate projectors and the season-seeding event reactor.
//
// Why split them: an AI-import apply manufactures the projection backlog the
// projectors then write, so with one shared pool the apply's own
// `reserve → append → confirm` chain queued behind projection catch-up. That is
// exactly what the M1 instrumentation reports as
// `mapping_acquire_ms_per_row ≫ mapping_statement_ms_per_row` (issue #900,
// runbooks §17). Separate pools mean the apply's Postgres round trips wait only
// for other request-path work.
//
// Sizing rules (both in runbooks §17 M3; rule 1 is enforced by
// `parse_projector_pool_max_connections`, which additionally accepts `0` as the
// A/B switch back to the shared pool):
// 1. The projector pool must be at least as large as the single pre-split pool
//    (20), so the projector side never has fewer connections than it had before
//    — that is what makes "projector lag must not get worse" true by
//    construction. There are 30 read-model consumers (16 aggregate projectors +
//    13 audit projectors via `spawn_all_audit_projectors` + the seeding reactor),
//    so a pool of 30 removes intra-projector queuing as well.
// 2. The SUM of every pool (plus the migrator's boot connection and any external
//    client) must stay below Postgres' `max_connections`; the default 40/41
//    leaves room under the usual 100.
const DEFAULT_APP_POOL_MAX_CONNECTIONS: u32 = 20;
const DEFAULT_PROJECTOR_POOL_MAX_CONNECTIONS: u32 = 20;

/// Which side of the process a pool serves. Doubles as the Postgres
/// `application_name`, so `pg_stat_activity` shows the split and a future
/// pool-wait measurement can tell which side a connection belongs to.
#[derive(Clone, Copy)]
enum PoolRole {
    App,
    Projector,
}

impl PoolRole {
    fn application_name(self) -> &'static str {
        match self {
            Self::App => "breakdown-api",
            Self::Projector => "breakdown-projector",
        }
    }
}

/// Parse a pool-size knob. Unset yields `default`; a value that does not parse
/// or is below `minimum` is reported and replaced by `default` too — a typo must
/// never silently shrink a pool, because `max_connections(0)` blocks every
/// acquire forever (the process would boot and then hang).
fn parse_max_connections(raw: Option<&str>, default: u32, minimum: u32) -> u32 {
    let Some(raw) = raw else { return default };
    match raw.trim().parse::<u32>() {
        Ok(value) if value >= minimum => value,
        _ => {
            warn!(
                value = raw,
                default, minimum, "invalid connection count; using the default"
            );
            default
        }
    }
}

/// Parse the projector-pool knob, which has **two** legal shapes rather than a
/// single minimum (runbooks §17 M3):
///
/// * `0` — the documented A/B switch back to the shared pool (measurement only).
/// * `>= 20` — a separate pool, which may never be smaller than the single pool
///   it replaced. `1..=19` would leave the read-model writers with fewer
///   connections than before the split, i.e. it would make projector lag
///   *worse* — the one outcome the split must not have.
///
/// Anything else (`1..=19`, an unparsable value) is reported and replaced by the
/// default, exactly like an invalid count on the app knob.
fn parse_projector_pool_max_connections(raw: Option<&str>) -> u32 {
    if raw.is_some_and(|raw| raw.trim() == "0") {
        return 0;
    }
    parse_max_connections(
        raw,
        DEFAULT_PROJECTOR_POOL_MAX_CONNECTIONS,
        DEFAULT_PROJECTOR_POOL_MAX_CONNECTIONS,
    )
}

/// Reject PostgreSQL pool topologies where a saga runner and its nested work
/// must share a one-connection pool.
///
/// `PROJECTOR_DATABASE_MAX_CONNECTIONS=0` shares the app pool. With
/// `DATABASE_MAX_CONNECTIONS=1` the runner transaction holds the only
/// connection while the saga handler blocks acquiring a second one for its
/// nested repository/command work. Other sizes (or a separate projector pool)
/// are valid.
fn validate_pool_topology(
    backend: EventStoreBackend,
    app_pool_max: u32,
    projector_pool_max: u32,
) -> Result<()> {
    if backend == EventStoreBackend::Postgres && projector_pool_max == 0 && app_pool_max < 2 {
        anyhow::bail!(
            "PROJECTOR_DATABASE_MAX_CONNECTIONS=0 shares the app pool; PostgreSQL sagas need \
             a runner connection plus a nested-work connection (set DATABASE_MAX_CONNECTIONS>=2 \
             or use a separate projector pool)"
        );
    }
    Ok(())
}

/// Which event store the process boots against (ADR-044 §5, issue #1147).
///
/// Read once at startup from `EVENT_STORE_BACKEND`; an unknown value fails the
/// boot instead of silently falling back. The default is [`Self::Postgres`]
/// since ADR-044 Wave 4.2 (issue #1147). `sierradb` stays functional as the
/// rollback/soak path until the contract wave removes the legacy stack.
///
/// No active-active dual write exists: exactly one backend is composed per
/// process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStoreBackend {
    /// SierraDB via the `kameo_es` bridge (rollback/soak path).
    SierraDb,
    /// The PostgreSQL-native event store (`event_store` schema, ADR-044).
    Postgres,
}

impl EventStoreBackend {
    /// Environment variable that selects the backend.
    pub const ENV_VAR: &'static str = "EVENT_STORE_BACKEND";
    /// The backend this process boots when the variable is unset.
    pub const DEFAULT: Self = Self::Postgres;

    /// Canonical lower-case name (the value the variable carries).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SierraDb => "sierradb",
            Self::Postgres => "postgres",
        }
    }

    /// Parses the switch. `None` (variable unset) yields [`Self::DEFAULT`]; any
    /// unrecognised value is an error — a typo must fail the boot instead of
    /// silently running one backend while the operator believes the other.
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Ok(Self::DEFAULT);
        };
        match raw.trim() {
            "sierradb" => Ok(Self::SierraDb),
            "postgres" => Ok(Self::Postgres),
            other => Err(anyhow::anyhow!(
                "invalid {} value {other:?}: expected \"sierradb\" or \"postgres\"",
                Self::ENV_VAR
            )),
        }
    }

    /// Reads [`Self::ENV_VAR`] once at startup.
    pub fn from_env() -> Result<Self> {
        let raw = env::var(Self::ENV_VAR).ok();
        Self::parse(raw.as_deref())
    }
}

/// Connect one long-lived DML pool, carrying its role as `application_name`.
async fn connect_pg_pool(
    database_url: &str,
    role: PoolRole,
    max_connections: u32,
) -> Result<sqlx::PgPool> {
    let options = PgConnectOptions::from_str(database_url)
        .map_err(|error| anyhow::anyhow!("invalid DATABASE_URL: {error}"))?
        .application_name(role.application_name());
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await?;
    info!(
        application_name = role.application_name(),
        max_connections, "postgres pool connected"
    );
    Ok(pool)
}

/// Every supervised background loop a running API owns, plus the AI worker
/// shutdown state.
///
/// The four lists are **typed** on purpose (issue #1066). The previous shape
/// kept the 16 projector `ActorRef`s in a `Vec<Box<dyn Any + Send + Sync>>`
/// "keepalive" list, which could hold anything — including a bare `JoinHandle`,
/// whose `Drop` *detaches* the task instead of stopping it. That is how a
/// projector outlived `BootedApp`. The two properties a teardown needs are now
/// guaranteed by construction:
///
/// | Field | Drop does | Teardown does |
/// |---|---|---|
/// | `supervisors` | aborts (safety net) | **stops and joins** every projector, saga and reactor loop |
/// | `graceful` | aborts (safety net) | **asks to stop, then joins** (advisory-lock loops must unlock) |
/// | `tasks` | aborts (safety net) | **aborts, then joins** (drain-free loops) |
/// | `ai` | **detaches** the workers, **aborts** the permit reclaimer | ordered AI worker shutdown, joined |
///
/// A spawner that returns a `Supervisor` and is not adopted here therefore
/// aborts its loop the moment `build_app` returns — a loud, immediate failure
/// rather than a silent detach.
///
/// The `ai` row is deliberately not a safety net, and dropping `BootedApp` is
/// therefore the one path that does *not* join everything:
/// [`AiShutdown`] holds bare `JoinHandle`s, whose `Drop` detaches, and the
/// AI workers are stopped by closing their `watch` channels — so a worker in the
/// middle of a job keeps running until it observes the shutdown it was never
/// asked to await. The permit reclaimer is the opposite failure: `Drop` aborts
/// it without draining, which is why its queued reclaims fall back to their
/// lease. Only [`BootedApp::serve`] and [`BootedApp::shutdown`] give the AI
/// workers their ordered, joined shutdown.
pub struct BootedApp {
    app: Router,
    app_state: AppState<ProductionPorts>,
    /// Backend the boot selected from `EVENT_STORE_BACKEND` (ADR-044 §5).
    event_store_backend: EventStoreBackend,
    /// Projector (and projector-like saga) loops, kept typed so teardown can
    /// stop **and join** them after the AI workers. Dropping one aborts it —
    /// the join path is [`teardown`], which both `serve` and `shutdown` use.
    supervisors: Vec<infra::projectors::supervisor::Supervisor>,
    /// Loops that must exit in an orderly way (session-scoped advisory locks).
    graceful: Vec<infra::tasks::StoppableTask>,
    /// Drain-free loops (report workers, Vault renewal, GC schedulers, ticker).
    /// They own no state worth flushing, so abort is the correct stop — but the
    /// teardown **joins** them, because "stopped" must be observable.
    tasks: Vec<infra::tasks::AbortOnDrop>,
    ai: AiShutdown,
}

/// The one teardown both [`BootedApp::serve`] and [`BootedApp::shutdown`] run.
///
/// Order is load-bearing: AI workers can still dispatch commands until they are
/// joined, so the projectors stay alive through the AI teardown and only then
/// stop — and they are *joined*, not merely signalled, so a caller that returns
/// from here knows no projector is still consuming the event store (CodeRabbit
/// review, PR #1060).
async fn teardown(
    ai: AiShutdown,
    supervisors: Vec<infra::projectors::supervisor::Supervisor>,
    graceful: Vec<infra::tasks::StoppableTask>,
    tasks: Vec<infra::tasks::AbortOnDrop>,
) {
    ai.shutdown().await;
    for supervisor in supervisors {
        supervisor.stop_and_join().await;
    }
    // Asked to stop and joined BEFORE the abort-based ones: these may be inside
    // a tick holding a session-scoped advisory lock, and an abort would leave the
    // lock on a connection that goes back to the pool.
    for task in graceful {
        task.stop_and_join().await;
    }
    for task in tasks {
        task.abort_and_join().await;
    }
}

/// The AI-import worker teardown state, carried from [`build_app`] to
/// [`BootedApp::serve`] so the shutdown order stays exactly the one
/// `PermitReclaimer::shutdown` requires.
struct AiShutdown {
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    listener_shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    reclaimer: Option<PermitReclaimer>,
    limiter: Option<Arc<PgAiConcurrencyLimiter>>,
    runtime: Option<Arc<AiWorkerRuntime>>,
    worker_handles: Vec<tokio::task::JoinHandle<()>>,
}

impl AiShutdown {
    async fn shutdown(self) {
        shutdown_ai_import(
            self.shutdown_tx,
            self.listener_shutdown_tx,
            self.reclaimer,
            self.limiter,
            self.runtime,
            self.worker_handles,
        )
        .await;
    }
}

impl BootedApp {
    /// The composed router, ready to be served or driven in-process.
    ///
    /// `Router::clone` is cheap (it shares the state), so a test can take one and
    /// leave this value owning the supervisors.
    pub fn router(&self) -> Router {
        self.app.clone()
    }

    /// The composed application state, for a test that needs the port set.
    #[must_use]
    pub fn state(&self) -> &AppState<ProductionPorts> {
        &self.app_state
    }

    /// The event-store backend this boot selected from `EVENT_STORE_BACKEND`.
    #[must_use]
    pub fn event_store_backend(&self) -> EventStoreBackend {
        self.event_store_backend
    }

    /// Serve until SIGTERM/Ctrl-C, then shut the AI import workers down in the
    /// order the permit reclaimer requires (issue #214).
    ///
    /// The supervisors outlive the router on purpose: the AI workers keep
    /// dispatching commands until they are joined, and a projector stopped first
    /// would leave those events unprojected. They are therefore dropped only
    /// after `AiShutdown::shutdown` returns — the same order the process
    /// previously got for free from `main`'s scope.
    pub async fn serve(self, listener: tokio::net::TcpListener) -> Result<()> {
        let Self {
            app,
            supervisors,
            graceful,
            tasks,
            ai,
            ..
        } = self;
        let bind_addr = listener
            .local_addr()
            .map_or_else(|_| "<unknown>".to_owned(), |addr| addr.to_string());
        info!("🚀 Breakdown RS listening on {}", bind_addr);

        // Graceful shutdown (issue #214): SIGTERM/SIGINT triggers axum's
        // graceful shutdown; once HTTP drains we stop the AI import workers in
        // the exact order the permit reclaimer requires (see
        // `PermitReclaimer::shutdown`). Run the shutdown sequence even if
        // `serve` returns an error: returning early would drop `PermitReclaimer`,
        // whose `Drop` aborts the reclaim task and strands capacity until the
        // lease expires (issue #214).
        let serve_result = axum::serve(listener, app)
            .with_graceful_shutdown(wait_for_shutdown())
            .await;

        teardown(ai, supervisors, graceful, tasks).await;

        serve_result?;

        Ok(())
    }

    /// Tear the background services down without ever serving.
    ///
    /// For a test that only needs the composition's effects (projectors, sagas,
    /// worker loops) and drives the router itself: the same shutdown sequence as
    /// [`Self::serve`], so no test leaves a reclaimer holding capacity.
    pub async fn shutdown(self) {
        let Self {
            supervisors,
            graceful,
            tasks,
            ai,
            ..
        } = self;
        teardown(ai, supervisors, graceful, tasks).await;
    }
}

/// Compose the whole backend and hand back a serveable app (issue #1045).
///
/// Performs the identical construction `main` used to inline: migrations, the
/// two Postgres pools, the SierraDB link, every projector, every saga, the
/// report-archival workers, the AI-import workers and the router. Tracing is
/// deliberately **not** initialised here — a global subscriber may only be set
/// once per process, so `main` keeps that job and a test can compose without
/// fighting it.
///
/// # Errors
/// Any boot failure the process previously died on: an unreachable database or
/// event store, an invalid TLS/auth/document-parser configuration, a renderer
/// without fonts, `AI_IMPORT_ENABLED` without payload storage.
pub async fn build_app() -> Result<BootedApp> {
    // Every supervisor this boot starts — the projectors, the photo sagas, the
    // audit group, the season-seeding reactor, the wrap-archival saga — is
    // collected here from the value its spawner returned, so `Ok` and `Err` both
    // leave nothing running and no boot can touch another boot's loops
    // (issue #1066, follow-up 4: there is no process-global registry any more).
    let mut owned: Vec<infra::projectors::supervisor::Supervisor> = Vec::new();

    // The task lists live HERE, not in the boot body: a returned error used to
    // drop them (abort, not join) before this handler could see them.
    let mut early_tasks: Vec<infra::tasks::AbortOnDrop> = Vec::new();
    let mut early_graceful: Vec<infra::tasks::StoppableTask> = Vec::new();

    let result = build_app_inner(&mut owned, &mut early_tasks, &mut early_graceful).await;

    match result {
        Ok(mut booted) => {
            booted.supervisors = owned;
            Ok(booted)
        }
        Err(error) => {
            let abandoned = owned.len();
            for supervisor in owned {
                supervisor.stop_and_join().await;
            }
            // Started before the failure: ask the advisory-lock loops to stop
            // (they must not be aborted) and join everything.
            for task in early_graceful {
                task.stop_and_join().await;
            }
            for task in early_tasks {
                task.abort_and_join().await;
            }
            warn!(
                abandoned,
                "build_app failed; stopped the supervisor loops it had already started"
            );
            Err(error)
        }
    }
}

// A cancelled boot (the future dropped, the task aborted) needs no separate
// cleanup hook any more: `owned` and the two task lists are *locals*, so dropping
// them aborts every loop this boot started — and nothing else. The previous
// `BootScope` guard only existed because the supervisors lived in a process-wide
// registry that a cancellation had to be scrubbed out of (issue #1066).
//
// This is deliberately abort, not join: a `Drop` cannot await. The `Ok` and
// `Err` arms above are the paths that join, and they are the ones a caller can
// observe.

/// Build the SierraDB client from its environment configuration.
///
/// Called only when `EVENT_STORE_BACKEND=sierradb`: the PostgreSQL default must
/// not read `SIERRADB_TLS_ROOT_CERT` or parse `SIERRADB_URL` during boot.
fn build_sierra_redis_client() -> Result<Arc<RedisClient>> {
    // SierraDB speaks RESP3 (ADR-015 / ADR-016). The dev compose exposes it on
    // port 9090; connect with a RESP3-capable `redis::Client`. The URL is
    // environment-driven (gitleaks-clean) — never hardcoded beyond the dev default.
    let sierradb_url = env::var("SIERRADB_URL").unwrap_or_else(|_| {
        warn!("SIERRADB_URL not set; using local dev default (RESP3, port 9090)");
        "redis://127.0.0.1:9090/?protocol=resp3".into()
    });
    let root_cert = infra::tls::root_cert_from_env("SIERRADB_TLS_ROOT_CERT")
        .map_err(|e| anyhow::anyhow!("Invalid SIERRADB_TLS_ROOT_CERT: {e}"))?;
    match root_cert {
        Some(pem_path) => {
            let pem = std::fs::read(&pem_path).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to read SIERRADB_TLS_ROOT_CERT {}: {e}",
                    pem_path.display()
                )
            })?;
            Ok(Arc::new(RedisClient::build_with_tls(
                sierradb_url,
                redis::TlsCertificates {
                    client_tls: None,
                    root_cert: Some(pem),
                },
            )?))
        }
        None => Ok(Arc::new(RedisClient::open(sierradb_url)?)),
    }
}

async fn build_app_inner(
    owned: &mut Vec<infra::projectors::supervisor::Supervisor>,
    early_tasks: &mut Vec<infra::tasks::AbortOnDrop>,
    early_graceful: &mut Vec<infra::tasks::StoppableTask>,
) -> Result<BootedApp> {
    let database_url = env::var("DATABASE_URL").unwrap_or_else(|_| {
        warn!("DATABASE_URL not set; using local dev default");
        "postgres://postgres:postgres@localhost:5432/breakdown".into()
    });

    // --- Event-store backend switch (ADR-044 §5, issue #1146/#1147) ---
    //
    // Parsed once, here, before any supervisor or pool starts: a typo must fail
    // the boot, never run one store while the operator believes the other.
    // Since ADR-044 Wave 4.2 (issue #1147) the default is `postgres`; the
    // `sierradb` selection stays available as the rollback/soak path.
    let event_store_backend = EventStoreBackend::from_env()?;
    info!(
        backend = event_store_backend.as_str(),
        "event store backend selected"
    );

    // --- In-transit TLS gate (ADR-024 / issue #156) ---
    //
    // Explicitly opt-in via REQUIRE_IN_TRANSIT_TLS=true (set by
    // docker-compose.prod.yml). When on, every DB / event-store / object-store
    // link must be TLS-encrypted and pinned to the internal step-ca root;
    // plaintext prod URLs fail startup fast. Dev defaults (flag unset) are
    // untouched. Never inferred from OIDC_ISS: the documented local IdP
    // overlay (docker-compose.idp.yml) runs the API against plaintext dev
    // URLs and must keep working.
    let require_in_transit_tls = env::var("REQUIRE_IN_TRANSIT_TLS")
        .is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"));
    if require_in_transit_tls {
        crate::tls_config::TlsConfig::from_env()
            .validate_for(event_store_backend)
            .map_err(anyhow::Error::msg)?;
        info!("in-transit TLS configuration validated (REQUIRE_IN_TRANSIT_TLS=true)");
    }

    // --- Two-pool Postgres connection (DDL migrator + DML app) ---
    //
    // MIGRATOR_DATABASE_URL is used only during boot to apply DDL (migrations),
    // then dropped. Falls back to DATABASE_URL for dev convenience (single-role
    // mode). In production, MIGRATOR_DATABASE_URL connects as breakdown_migrator
    // (schema owner), and DATABASE_URL connects as breakdown_app (DML only).
    // --- OIDC authentication + authorization wiring ---
    // Issue #935: when OIDC and a leftover dev-auth override are configured at
    // once, OIDC wins (both for token verification and for the AUTHZ_ENFORCE
    // default) — say so loudly instead of silently narrowing authorization to
    // log-only.
    //
    // `AuthState` reads the ENVIRONMENT only (no pool, no event store), so it is
    // built and validated HERE, before the first `spawn_*`: a `?` after the
    // projectors, sagas and AI workers had started would return an error with
    // ~30 background tasks running whose handles die with this frame — which
    // DETACHES them instead of stopping them (CodeRabbit review, PR #1060).
    crate::auth::warn_on_mixed_dev_and_oidc_config();
    let auth = Arc::new(
        AuthState::from_env_or_dev().map_err(|e| anyhow::anyhow!("auth configuration: {e}"))?,
    );

    let migrator_database_url = env::var("MIGRATOR_DATABASE_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            warn!("MIGRATOR_DATABASE_URL not set; falling back to DATABASE_URL");
            database_url.clone()
        });

    // Short-lived migrator pool (1 connection, DDL rights).
    let migrator_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&migrator_database_url)
        .await?;

    // Run migrations as the migrator role (schema owner).
    sqlx::migrate!("../infra/migrations")
        .run(&migrator_pool)
        .await?;
    info!("projection migrations applied");

    // Post-migration: enforce INSERT-only audit logging.
    // The bootstrap script sets DML default privileges for breakdown_app, so
    // projection_audit automatically gets SELECT, INSERT, UPDATE, DELETE.
    // We revoke UPDATE/DELETE here to make the audit log append-only.
    // Best-effort: in dev mode without role separation the REVOKE may fail
    // harmlessly (role or table does not exist).
    if migrator_database_url != database_url {
        match sqlx::query("REVOKE UPDATE, DELETE ON projection_audit FROM breakdown_app")
            .execute(&migrator_pool)
            .await
        {
            Ok(_) => info!("audit table set to INSERT-only for breakdown_app"),
            Err(e) => {
                warn!("could not revoke UPDATE/DELETE on audit table (roles not separated?): {e}");
            }
        }

        // ADR-044 (issue #1143): the event log is append-only. The migration
        // itself already revokes UPDATE/DELETE inside the transaction that
        // creates `es_events`, and the bootstrap defaults only grant SELECT and
        // INSERT in `event_store`; this role-separated boot check reconciles
        // the ACL and fails closed if the hardening could not be applied.
        sqlx::query("REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app")
            .execute(&migrator_pool)
            .await
            .context("revoke UPDATE/DELETE on event_store.es_events from breakdown_app")?;
        info!("event store set to append-only for breakdown_app");
    }

    // Release the DDL pool; all subsequent queries use the app pool.
    drop(migrator_pool);

    // Long-lived DML pools (issue #900 M3): one for the request/worker side, one
    // for the read-model writers. See `parse_max_connections` for the sizing
    // rule and `PoolRole` for the `application_name` each pool carries.
    let app_pool_max = parse_max_connections(
        env::var("DATABASE_MAX_CONNECTIONS").ok().as_deref(),
        DEFAULT_APP_POOL_MAX_CONNECTIONS,
        1,
    );
    let projector_pool_max = parse_projector_pool_max_connections(
        env::var("PROJECTOR_DATABASE_MAX_CONNECTIONS")
            .ok()
            .as_deref(),
    );

    validate_pool_topology(event_store_backend, app_pool_max, projector_pool_max)?;
    let pool = connect_pg_pool(&database_url, PoolRole::App, app_pool_max).await?;
    // `0` keeps the pre-M3 topology (read-model writers share the app pool). It
    // exists so the still-pending #900 attribution can A/B this lever on one
    // machine without a rebuild (runbooks §17 M3); production leaves it unset.
    let projector_pool = if projector_pool_max == 0 {
        warn!(
            "PROJECTOR_DATABASE_MAX_CONNECTIONS=0 — read-model writers share the app \
             pool (pre-#900-M3 topology; measurement-only setting)"
        );
        pool.clone()
    } else {
        connect_pg_pool(&database_url, PoolRole::Projector, projector_pool_max).await?
    };
    info!(
        app_pool_max,
        projector_pool_max,
        // With the A/B switch set the projectors live in the app pool, so the total
        // must not claim connections that were never opened.
        total_pool_connections = if projector_pool_max == 0 {
            u64::from(app_pool_max)
        } else {
            u64::from(app_pool_max) + u64::from(projector_pool_max)
        },
        "postgres pools connected"
    );

    // SierraDB configuration and client construction run ONLY when the legacy
    // backend is selected: the PostgreSQL default must not depend on the
    // inactive backend's URL or TLS root certificate at boot.
    let (cmd_service, redis_client): (Option<CommandService>, Option<Arc<RedisClient>>) =
        match event_store_backend {
            EventStoreBackend::SierraDb => {
                let redis_client = build_sierra_redis_client()?;
                let sierra_conn = redis_client.get_multiplexed_async_connection().await?;
                (Some(CommandService::new(sierra_conn)), Some(redis_client))
            }
            EventStoreBackend::Postgres => (None, None),
        };

    match event_store_backend {
        EventStoreBackend::Postgres => {
            owned.extend(infra::pg_projectors::spawn_all_pg_domain_projectors(
                &projector_pool,
            )?);
            owned.extend(infra::pg_projectors::spawn_all_pg_audit_projectors(
                projector_pool.clone(),
            )?);
            owned.push(
                infra::sagas::spawn_season_seeding_saga_postgres(
                    projector_pool.clone(),
                    pool.clone(),
                )
                .await?,
            );
            info!("postgres projectors + season-seeding saga spawned");
        }
        EventStoreBackend::SierraDb => {
            let (Some(cmd_service), Some(redis_client)) =
                (cmd_service.as_ref(), redis_client.as_ref())
            else {
                anyhow::bail!("sierradb backend selected without command service or client");
            };
            // Start one PostgresProcessor per aggregate, each with its own checkpoint stream.
            owned.push(
                infra::projectors::spawn_season_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_block_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_episode_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_scene_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_character_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_piece_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            // Outfits are their own aggregate/stream: the character-bound look that
            // scenes cast. A separate projector keeps replay/checkpoint independent.
            owned.push(
                infra::projectors::spawn_outfit_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_membership_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            // Project-scoped costume membership (openspec change
            // `project-scoped-membership`): a second, additive scope so a season with
            // no blocks is not role-less by construction. Its own stream
            // (`project_membership-<project_id>`) and checkpoint row.
            owned.push(
                infra::projectors::spawn_project_membership_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            // Spawn all 13 category audit projectors into a handle set THIS boot owns
            // (issue #1066): the container is filled as the loops start, so the ones
            // already running are adopted before the `?` below can return — the error
            // path then stops and JOINS them instead of `?`-dropping (aborting) them.
            let mut audit_handles = infra::projectors::AuditProjectorHandles::new();
            let audit_result = infra::projectors::spawn_all_audit_projectors(
                projector_pool.clone(),
                Arc::clone(redis_client),
                infra::projectors::ProjectorFlushConfig::default(),
                &mut audit_handles,
            )
            .await;
            owned.extend(audit_handles.into_supervisors());
            audit_result?;
            owned.push(
                infra::projectors::spawn_shooting_day_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_costume_category_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_settings_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_ai_config_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            owned.push(
                infra::projectors::spawn_scene_shoot_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            // ADR-036: claim-lifecycle projection for the `reservation` category
            // (observability + reaper candidate selection only; the event store holds
            // the authoritative claim state).
            owned.push(
                infra::projectors::spawn_reservation_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            // The photo read model (`projection_photo` + `projection_photo_variant`)
            // is written ONLY by this projector. Without it the upload path still
            // returns 201 and the thumbnail saga still generates variants, but the
            // read side stays empty forever — `GET /pieces/{id}/photos` lists
            // nothing and the client renders no thumbnail. The integration tests
            // call `spawn_photo_projector` explicitly, which is why the omission
            // was invisible to CI; the four photo sagas below are NOT a substitute
            // (they dispatch commands, they do not project the read model).
            owned.push(
                infra::projectors::spawn_photo_projector(
                    projector_pool.clone(),
                    Arc::clone(redis_client),
                    infra::projectors::ProjectorFlushConfig::default(),
                )
                .await?
                .into_supervisor(),
            );
            // Event-reactor saga: seeds default costume categories on SeasonCreated.
            // A `Supervisor`: dropping it aborts, so the fallible startup steps below
            // cannot detach the reactor, and `teardown` joins it (PR #1060).
            let season_seeding_saga = infra::sagas::spawn_season_seeding_saga(
                projector_pool.clone(),
                Arc::clone(redis_client),
                cmd_service.clone(),
            )
            .await?;
            owned.push(season_seeding_saga);
        }
    }
    // Guarded (not discarded) and joined at teardown: the provider watch can
    // hold and expire jobs, so it must not keep probing after shutdown.
    let mut provider_watch: Option<infra::tasks::StoppableTask> = None;
    // The early guards are adopted WHERE THEY ARE CREATED, so a `?` between here
    // and the teardown lists cannot drop them (a dropped guard aborts, and an
    // aborted advisory-locked sweep can skip its unlock).

    info!("projectors spawned");

    // Create repositories first (commands depend on them for project_id resolution)
    let photo_repo = PhotoRepositoryImpl::with_reference_counts(
        pool.clone(),
        Arc::new(infra::queries::PgPhotoReferenceCountQuery::new(
            pool.clone(),
        )),
    );
    let piece_repo = PieceRepositoryImpl::new(pool.clone());
    let outfit_repo = OutfitRepositoryImpl::new(pool.clone());
    let character_repo = CharacterRepositoryImpl::new(pool.clone());
    let season_repo = SeasonRepositoryImpl::new(pool.clone());
    let scene_shoot_repo = SceneShootRepositoryImpl::new(pool.clone());
    let scene_repo = SceneRepositoryImpl::new(pool.clone());
    let episode_repo = EpisodeRepositoryImpl::new(pool.clone());
    let shooting_day_repo = ShootingDayRepositoryImpl::new(pool.clone());
    let costume_category_repo = CostumeCategoryRepositoryImpl::new(pool.clone());
    let block_repo = BlockRepositoryImpl::new(pool.clone());
    let membership_repo_impl = MembershipRepositoryImpl::new(pool.clone());
    let settings_repo = SettingsRepositoryImpl::new(pool.clone());
    let ai_config_repo = AiConfigRepositoryImpl::new(pool.clone());
    let credential_vault =
        infra::vault::VaultClient::from_env().map_err(|err| anyhow::anyhow!(err.to_string()))?;

    // --- Photo storage (Garage / S3) ---
    // Vault is deliberately not a process-wide boot dependency: unrelated API
    // routes remain available, while photo storage fails closed rather than
    // ever constructing a plaintext S3 operator. The SSE-C key is resolved
    // lazily and retried on demand (issue #165), so a Vault outage at boot
    // disables photo operations only until Vault becomes reachable again —
    // no API restart required.
    let photo_storage = OpenDalPhotoStorage::recoverable(Arc::new(credential_vault.clone()));
    let audit_repo = AuditRepositoryImpl::new(pool.clone());

    // Create command adapters with repository dependencies. One backend is
    // composed per process (ADR-044 §5): PostgreSQL by default, SierraDB only
    // when `EVENT_STORE_BACKEND=sierradb`.
    let wrap_finality_gate = WrapFinalityGate::new(pool.clone());
    macro_rules! command_adapter {
        ($ty:ident) => {
            match (&cmd_service, event_store_backend) {
                (Some(service), EventStoreBackend::SierraDb) => $ty::new(service.clone()),
                _ => $ty::new_postgres(pool.clone()),
            }
        };
    }
    macro_rules! gated_command_adapter {
        ($ty:ident) => {
            match (&cmd_service, event_store_backend) {
                (Some(service), EventStoreBackend::SierraDb) => {
                    $ty::new(service.clone(), wrap_finality_gate.clone())
                }
                _ => $ty::new_postgres(pool.clone()),
            }
        };
    }
    let photo_commands = command_adapter!(PhotoCommandsImpl);
    let scene_shoot_commands = gated_command_adapter!(SceneShootCommandsImpl);
    let scene_shoot_report_repo = SceneShootReportRepositoryImpl::new(pool.clone());

    // --- Spawn photo sagas (thumbnail, deletion, bytes-cleanup) ---
    // Each returns the `Supervisor` its loop runs on, adopted here at creation:
    // a `?` further down stops and joins them via this boot's error path
    // (issue #1066 — previously they registered into a process-global slot).
    match event_store_backend {
        EventStoreBackend::Postgres => {
            owned.push(
                infra::photo::sagas::spawn_photo_thumbnail_saga_postgres(
                    projector_pool.clone(),
                    pool.clone(),
                    photo_storage.clone(),
                )
                .await?,
            );
            owned.push(
                infra::photo::sagas::spawn_photo_deletion_saga_postgres(
                    projector_pool.clone(),
                    pool.clone(),
                    photo_repo.clone(),
                )
                .await?,
            );
            owned.push(
                infra::photo::sagas::spawn_photo_bytes_cleanup_saga_postgres(
                    projector_pool.clone(),
                    photo_storage.clone(),
                )
                .await?,
            );
            owned.push(
                infra::photo::sagas::spawn_continuity_deletion_saga_postgres(
                    projector_pool.clone(),
                    pool.clone(),
                    photo_repo.clone(),
                )
                .await?,
            );
        }
        EventStoreBackend::SierraDb => {
            let (Some(cmd_service), Some(redis_client)) =
                (cmd_service.as_ref(), redis_client.as_ref())
            else {
                anyhow::bail!("sierradb backend selected without command service or client");
            };
            owned.push(
                infra::photo::sagas::spawn_photo_thumbnail_saga(
                    cmd_service.clone(),
                    photo_storage.clone(),
                    Arc::clone(redis_client),
                )
                .await?,
            );
            owned.push(
                infra::photo::sagas::spawn_photo_deletion_saga(
                    cmd_service.clone(),
                    photo_repo.clone(),
                    Arc::clone(redis_client),
                )
                .await?,
            );
            owned.push(
                infra::photo::sagas::spawn_photo_bytes_cleanup_saga(
                    photo_storage.clone(),
                    Arc::clone(redis_client),
                )
                .await?,
            );
            owned.push(
                infra::photo::sagas::spawn_continuity_deletion_saga(
                    cmd_service.clone(),
                    photo_repo.clone(),
                    Arc::clone(redis_client),
                )
                .await?,
            );
        }
    }
    info!("photo sagas spawned");

    // --- Spawn the orphan GC scheduler ---
    // All three background loops below are guarded at CREATION: `build_app` has
    // fallible steps AFTER this point (payload storage, fonts, extractor config)
    // that return `Err` and drop this frame — a bare `JoinHandle` would DETACH
    // the loop and leave it polling its own pool forever (CodeRabbit, PR #1060).
    early_tasks.extend(
        spawn_gc_scheduler(pool.clone(), photo_storage.clone(), photo_repo.clone())
            .map(infra::tasks::AbortOnDrop::new),
    );
    info!("photo GC scheduler spawned");

    // Spawn AI payload GC scheduler if storage is configured
    if let Some(ai_payload_storage) = infra::ai::OpenDalAiPayloadStorage::from_env() {
        early_graceful.extend(infra::ai::payload_cleanup::spawn_gc_scheduler(
            pool.clone(),
            ai_payload_storage,
        ));
        info!("AI payload GC scheduler spawned");
    } else {
        info!("AI payload storage not configured — skipping AI payload GC scheduler");
    }

    // --- Spawn the reservation reaper (ADR-036 §3.2) ---
    // Required companion of the reservation streams: releases crash-orphan
    // claims after the claim TTL and consumes realized ones. Disabled only
    // via `RESERVATION_REAPER_ENABLED=false` (documented runbook risk: an
    // orphaned claim blocks its key until the reaper runs).
    if let Some(cmd_service) = cmd_service.as_ref() {
        early_tasks.extend(
            infra::reservations::reaper::spawn_reaper(
                pool.clone(),
                infra::reservations::store::ReservationStore::new(kameo_es::ConnectionPool::from(
                    cmd_service.conn(),
                )),
            )
            .map(infra::tasks::AbortOnDrop::new),
        );
        info!("reservation reaper spawned (ADR-036 §3.2)");
    } else {
        info!("reservation reaper not spawned on the postgres backend (claims are transactional)");
    }

    // --- Report archival (staging + external + worker + triggers) ---
    let report_archival_queue = PgReportArchivalQueue::new(pool.clone());
    // Issue #871: the claim filter follows the breaker kill switch. Read here so the
    // queue the workers claim from and the switch the operator sets are the same
    // decision.
    let ai_import_queue = infra::ai::PgAiImportQueue::new(pool.clone())
        .with_applied_episode_query(Arc::new(infra::queries::PgAppliedEpisodeSummaryQuery::new(
            pool.clone(),
        )))
        .with_breaker_filter(AiImportBounds::from_env().breaker_enabled);
    // Capture the SSE event hub before the queue moves into `ProductionPorts`
    // (issue #664): the PgListener bridge forwards cross-instance pg_notify
    // payloads into this same fan-out.
    let ai_job_event_hub = ai_import_queue.event_hub();
    let ai_import_mapping = infra::ai::PgAiImportMappingRepository::new(pool.clone());
    let ai_import_enabled = env::var("AI_IMPORT_ENABLED")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));

    let (ai_preview_store, ai_document_store, ai_document_source): (
        std::sync::Arc<dyn AiPreviewStore + Send + Sync>,
        std::sync::Arc<dyn AiDocumentStore + Send + Sync>,
        std::sync::Arc<dyn AiDocumentSource + Send + Sync>,
    ) = if let Some(storage) = infra::ai::OpenDalAiPayloadStorage::from_env() {
        info!("AI payload storage configured — using durable S3 backend");
        let storage = std::sync::Arc::new(storage);
        (
            Arc::clone(&storage) as _,
            Arc::clone(&storage) as _,
            storage as _,
        )
    } else {
        if ai_import_enabled {
            anyhow::bail!(
                "AI_IMPORT_ENABLED is set but AI payload storage is not configured. \
                 Set AI_PAYLOAD_S3_ENDPOINT, AI_PAYLOAD_S3_ACCESS_KEY, and \
                 AI_PAYLOAD_S3_SECRET_KEY to enable durable AI import storage."
            );
        }
        // AI import is disabled, so no route and no worker can reach
        // these ports. They are still filled with a store that *refuses*
        // every operation rather than an in-memory one that would accept
        // payloads and silently drop them on restart — a persisted job
        // row must never outlive its own payload (issue #181).
        warn!(
            "AI payload storage not configured — AI payload ports will refuse \
             every operation (AI import is disabled)"
        );
        let store = std::sync::Arc::new(UnconfiguredAiPayloadStore);
        (Arc::clone(&store) as _, Arc::clone(&store) as _, store as _)
    };
    let report_staging: std::sync::Arc<dyn breakdown_core::reporting::ReportArchiveStorage> =
        match OpenDalReportArchiveStorage::staging_from_env() {
            Ok(s) => std::sync::Arc::new(s),
            Err(e) => {
                warn!(
                    error = %e,
                    "report staging storage unavailable — using in-memory staging (dev only)"
                );
                std::sync::Arc::new(MemoryReportArchiveStorage::new())
            }
        };
    let report_provider = env::var("REPORT_BACKUP_PROVIDER")
        .unwrap_or_else(|_| "s3".into())
        .to_ascii_lowercase();
    let report_external: std::sync::Arc<dyn breakdown_core::reporting::ReportArchiveStorage> = if matches!(
        report_provider.as_str(),
        "gdrive" | "google" | "google-drive"
    ) {
        match resolve_gdrive_storage(&settings_repo, &credential_vault) {
            Ok(storage) => std::sync::Arc::new(storage),
            Err(storage) => {
                warn!(error = ?storage, "GDrive report storage unavailable; jobs will retry");
                std::sync::Arc::new(storage)
            }
        }
    } else {
        match OpenDalReportArchiveStorage::external_from_env() {
            Ok(s) => std::sync::Arc::new(s),
            Err(e) => {
                warn!(
                    error = %e,
                    "report external storage unavailable — using in-memory external (dev only)"
                );
                std::sync::Arc::new(MemoryReportArchiveStorage::new())
            }
        }
    };
    // Shared renderer (process-wide semaphore budget for HTTP + backup).
    // Fail fast (issue #642): a renderer without fonts/templates is a
    // deployment misconfiguration — every report download would 500/503, so
    // booting an API that cannot render reports is worse than refusing to
    // start. Never silently wire an empty renderer.
    let report_renderer: std::sync::Arc<dyn breakdown_core::reporting::ReportRenderer> =
        std::sync::Arc::new(TypstReportRenderer::with_defaults().map_err(|e| {
            error!(
                error = %e,
                "TypstReportRenderer defaults failed — report rendering is misconfigured; \
                 install system fonts (fontconfig-style tree under /usr/share/fonts, \
                 recursed for ttf/otf/ttc) or set REPORT_FONT_DIRS to font \
                 directories, and restart"
            );
            anyhow::anyhow!("report renderer misconfigured: {e}")
        })?);
    let report_loader = std::sync::Arc::new(SceneShootReportDataLoader::new(
        scene_shoot_report_repo.clone(),
    ));
    let backup_worker = std::sync::Arc::new(infra::reporting::ReportBackupWorker::new(
        report_archival_queue.clone(),
        report_staging,
        report_external,
        Arc::clone(&report_renderer),
        report_loader,
        BackupWorkerConfig::default(),
    ));
    let (backup_poll_loop, backup_reconcile_loop) = spawn_backup_worker(backup_worker);
    // Adopted HERE, not at the end of the boot: every fallible step between this
    // line and the teardown lists (extractor config, report storage, …) would
    // otherwise drop these guards — abort without join (CodeRabbit, PR #1060).
    early_tasks.push(backup_poll_loop);
    early_tasks.push(backup_reconcile_loop);
    // Both report triggers keep their loop (and its pool) alive; guarding them at
    // creation means an early return cannot leave them polling after a failed boot
    // (CodeRabbit review, PR #1060).
    early_tasks.extend(
        spawn_schedule_ticker(
            report_archival_queue.clone(),
            Arc::new(infra::queries::PgArchivalCandidateQueries::new(
                pool.clone(),
            )),
            ScheduleConfig::from_env(),
        )
        .map(infra::tasks::AbortOnDrop::new),
    );
    let wrap_archival_spawn = match event_store_backend {
        EventStoreBackend::Postgres => {
            infra::reporting::spawn_wrap_archival_saga_postgres(
                projector_pool.clone(),
                report_archival_queue.clone(),
            )
            .await
        }
        EventStoreBackend::SierraDb => {
            let Some(redis_client) = redis_client.as_ref() else {
                anyhow::bail!("sierradb backend selected without a client for wrap archival");
            };
            spawn_wrap_archival_saga(report_archival_queue.clone(), Arc::clone(redis_client)).await
        }
    };
    let wrap_archival_saga = match wrap_archival_spawn {
        Ok(handle) => Some(handle),
        Err(e) => {
            warn!(error = %e, "failed to spawn wrap archival saga");
            None
        }
    };
    // Same rule as the audit group: adopted where it is created, so a later
    // `?` still stops-and-joins it instead of just dropping it.
    let wrap_archival_spawned = wrap_archival_saga.is_some();
    owned.extend(wrap_archival_saga);
    if wrap_archival_spawned {
        info!("report archival worker + triggers spawned");
    }

    // Clones for the AI import worker loops (issue #214). The originals are
    // moved into `ProductionPorts` below; the workers get their own handles.
    let worker_ai_import_queue = Arc::new(ai_import_queue.clone());
    let worker_ai_config_repo = ai_config_repo.clone();
    let worker_ai_document_source = Arc::clone(&ai_document_source);
    let worker_ai_preview_store = Arc::clone(&ai_preview_store);
    let worker_credential_vault: Arc<dyn CredentialVault> = Arc::new(credential_vault.clone());

    // --- Dependency health checks + Vault token renewal (issue #637) ---
    // A clone of the Vault client is used for the health probe and the
    // background renewal so the instance moved into `ProductionPorts` below is
    // untouched. Renewing at half the 24 h periodic TTL keeps a long-running
    // API's token alive without re-running the one-shot bootstrap.
    let vault_health_client = Arc::new(credential_vault.clone());
    // Guarded where it is created: everything between here and the teardown
    // lists (AI extractor config, report storage, ...) can return `Err`, and a
    // bare `JoinHandle` would then DETACH this loop (PR #1060).
    early_tasks.push(infra::tasks::AbortOnDrop::new(
        Arc::clone(&vault_health_client).spawn_token_renewal(),
    ));
    // Test-support failure seam (issue #1045 review, PR #1060). It sits AFTER the
    // report poll/reconcile loops AND the Vault token renewal above: every
    // environment-driven failure that used to be late has been hoisted above
    // them (the auth state, on purpose), so this is the only way to exercise
    // cleanup at a depth where both are already running. Release builds contain
    // none of it.
    #[cfg(feature = "test-support")]
    if std::env::var("AI_IMPORT_TEST_FAIL_BOOT_AFTER_WORKERS").as_deref() == Ok("1") {
        anyhow::bail!("test-support: deliberate boot failure after the report workers started");
    }

    let mut health_checks: Vec<Arc<dyn crate::health::HealthCheck>> = vec![
        Arc::new(crate::health::PostgresHealthCheck::new(
            infra::queries::PgDatabaseHealthCheck::new(pool.clone()),
        )),
        Arc::new(crate::health::VaultHealthCheck::new(vault_health_client)),
    ];
    if let Some(redis_client) = redis_client.as_ref() {
        health_checks.push(Arc::new(crate::health::SierraDbHealthCheck::new(
            Arc::clone(redis_client),
        )));
    }
    if let Some(storage) = infra::ai::OpenDalAiPayloadStorage::from_env() {
        health_checks.push(Arc::new(crate::health::AiPayloadStorageHealthCheck::new(
            Arc::new(storage),
        )));
    }
    let health = Arc::new(crate::health::HealthRegistry::new(health_checks));

    let ports = ProductionPorts::new(
        command_adapter!(SceneCommandsImpl),
        scene_repo,
        gated_command_adapter!(ShootingDayCommandsImpl),
        shooting_day_repo,
        command_adapter!(CharacterCommandsImpl),
        character_repo.clone(),
        command_adapter!(WardrobeCommandsImpl),
        piece_repo,
        outfit_repo,
        command_adapter!(CostumeCategoryCommandsImpl),
        costume_category_repo,
        command_adapter!(SeasonCommandsImpl),
        season_repo,
        command_adapter!(BlockCommandsImpl),
        block_repo.clone(),
        command_adapter!(EpisodeCommandsImpl),
        episode_repo,
        command_adapter!(MembershipCommandsImpl),
        membership_repo_impl.clone(),
        command_adapter!(SettingsCommandsImpl),
        settings_repo,
        credential_vault,
        audit_repo.clone(),
        photo_storage,
        photo_commands,
        photo_repo,
        scene_shoot_commands,
        scene_shoot_repo,
        scene_shoot_report_repo,
        report_archival_queue,
        report_renderer,
        AiPorts {
            config_commands: command_adapter!(AiConfigCommandsImpl),
            config_repo: ai_config_repo,
            import_queue: ai_import_queue,
            import_mapping: ai_import_mapping,
            model_pricing: infra::ai::PgAiModelPricingRepository::new(pool.clone()),
            preview_store: ai_preview_store,
            document_store: ai_document_store,
            document_source: ai_document_source,
            // Provider health + budget read (issue #942 W4): the breaker read
            // model and the caller-credential account probe, both wired here so
            // the route works with the same adapters the breaker uses — a second
            // construction would be a second `/key` verdict. Cheap handles: a
            // `PgPool` clone and one shared TTL cache, no `Arc<dyn …>` needed.
            provider_health: infra::ai::provider_health::PgProviderHealth::new(pool.clone()),
            provider_account_probe: infra::ai::provider_probe::CachedAccountProbe::new(
                std::sync::Arc::new(infra::ai::provider_probe::KeyEndpointAccountProbe::new()),
            ),
        },
        infra::projectors::ProjectorHealthRepository::new(pool.clone()),
    );
    let app_state = AppState::new(ports).with_health(health);

    // --- AI import concurrency limiter + worker loops (issue #214) ---
    // Constructed only when AI_IMPORT_ENABLED so the default deployment is
    // unaffected. The limiter is held (as an Arc clone) for the process
    // lifetime so its reclaimer's sender clone stays alive; dropping it is
    // step 2 of the shutdown sequence below.
    let mut ai_shutdown_tx = None;
    // Holds the PgListener bridge's shutdown SENDER for the process lifetime
    // (issue #664 review): a sender dropped at the end of the
    // `ai_import_enabled` block would close the watch channel, making
    // `shutdown.changed()` complete immediately and silently killing the
    // listener task right after it connects — cross-instance `pg_notify`
    // payloads would never reach the hub.
    let mut ai_listener_shutdown_tx = None;
    let mut ai_reclaimer = None;
    let mut ai_limiter_arc = None;
    let mut ai_runtime = None;
    let mut ai_worker_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    if ai_import_enabled {
        let bounds = AiImportBounds::from_env();
        // Document-structure adapter (ADR-041 `D1`, issue #958): read from
        // `AI_DOCUMENT_PARSER` exactly once, here, and handed to both worker
        // loops by value. A typo in the variable fails startup instead of
        // silently switching the extraction path, and a `docling` selection
        // without `AI_DOCLING_ENDPOINT` fails here rather than on the first job.
        let document_extractor = infra::ai::ConfiguredDocumentExtractor::from_env(&bounds)?;
        info!(
            parser = document_extractor.parser().as_str(),
            fingerprint = document_extractor.parser_fingerprint(),
            "AI document-structure extractor selected (ADR-041 D1)"
        );
        let (limiter, reclaimer) = PgAiConcurrencyLimiter::new(
            pool.clone(),
            bounds.max_concurrent_jobs_global,
            bounds.max_concurrent_jobs_per_user,
        )?
        .spawn_reclaimer();
        let limiter_arc = Arc::new(limiter);
        let runtime = Arc::new(AiWorkerRuntime::new(Arc::clone(&limiter_arc)));
        let (shutdown_tx, shutdown_rx) = shutdown_signal();
        // A receiver of its own for the apply-run loop (issue #899): the import
        // workers below consume `shutdown_rx` by value in their spawn order.
        let apply_shutdown_rx = shutdown_rx.clone();

        // `ai_runtime` keeps a clone for the drain() call during shutdown;
        // the workers get their own clones inside `WorkerDeps`.
        ai_runtime = Some(Arc::clone(&runtime));

        // Pricing read model (issue #675): shared by the worker cost
        // snapshots and the model-catalog enrichment handler.
        let worker_pricing: std::sync::Arc<dyn breakdown_core::ai::AiModelPricingRepository> =
            std::sync::Arc::new(infra::ai::PgAiModelPricingRepository::new(pool.clone()));

        // Provider breaker (issue #871, workstream A): the durable verdict, its
        // recovery probe and the hold sweeper. Wired before the workers take
        // their own clones of the config repo and the vault.
        // Chunk-level resume (issue #871, workstream B): the durable per-chunk
        // store both import workers share.
        let chunk_store: std::sync::Arc<dyn breakdown_core::ai::AiImportChunkStore> =
            std::sync::Arc::new(infra::ai::chunk_store::PgAiImportChunkStore::new(
                pool.clone(),
            ));
        let provider_health: std::sync::Arc<dyn breakdown_core::ai::ProviderHealth> =
            std::sync::Arc::new(infra::ai::provider_health::PgProviderHealth::new(
                pool.clone(),
            ));
        let probe_http = infra::ai::provider_probe::CatalogProviderProbe::local_http_client(
            infra::ai::provider_probe::probe_timeout(),
        )?;
        let provider_probe: std::sync::Arc<dyn infra::ai::provider_probe::ProviderProbe> =
            std::sync::Arc::new(infra::ai::provider_probe::CatalogProviderProbe::new(
                worker_ai_config_repo.clone(),
                Arc::clone(&worker_credential_vault),
                probe_http,
            ));
        // One periodic task hosts the probe and the hold sweeper (design
        // D-C4/2.10b): both are claim-free and share one advisory lock.
        //
        // Issue #871 kill switch: with `AI_IMPORT_BREAKER_ENABLED=false` the watch
        // is not spawned at all — otherwise it would keep holding and expiring
        // jobs for a breaker the operator just switched off. The durable rows are
        // left untouched, so re-enabling resumes with the verdicts as they were.
        if bounds.breaker_enabled {
            provider_watch = infra::ai::provider_watch::spawn_provider_watch(
                pool.clone(),
                std::sync::Arc::clone(&provider_health),
                provider_probe,
            );
            info!("AI provider breaker watch spawned (issue #871)");
        } else {
            warn!(
                "AI_IMPORT_BREAKER_ENABLED=false — the provider breaker is disabled: no probe, \
                 no hold sweeper, no claim filter and no worker gate"
            );
        }

        ai_worker_handles.push(spawn_script_import_worker(
            WorkerDeps {
                runtime: Arc::clone(&runtime),
                extractor: document_extractor.clone(),
                queue: Arc::clone(&worker_ai_import_queue),
                source: Arc::clone(&worker_ai_document_source) as Arc<dyn AiDocumentSource>,
                previews: Arc::clone(&worker_ai_preview_store) as Arc<dyn AiPreviewStore>,
                config_repo: worker_ai_config_repo.clone(),
                character_repo: character_repo.clone(),
                credentials: Arc::clone(&worker_credential_vault),
                bounds,
                pricing: Some(std::sync::Arc::clone(&worker_pricing)),
                // Issue #871: the breaker handle the clients consult before
                // every billable request.
                // Disabled ⇒ no guard in the clients either (issue #871 kill
                // switch), while the chunk store is independent of it.
                health: bounds
                    .breaker_enabled
                    .then(|| std::sync::Arc::clone(&provider_health)),
                chunks: Some(std::sync::Arc::clone(&chunk_store)),
            },
            shutdown_rx.clone(),
        ));
        ai_worker_handles.push(spawn_schedule_import_worker(
            WorkerDeps {
                runtime,
                extractor: document_extractor,
                queue: worker_ai_import_queue,
                source: worker_ai_document_source,
                previews: worker_ai_preview_store,
                config_repo: worker_ai_config_repo,
                character_repo,
                credentials: worker_credential_vault,
                bounds,
                pricing: Some(worker_pricing),
                health: bounds.breaker_enabled.then_some(provider_health),
                chunks: Some(chunk_store),
            },
            shutdown_rx.clone(),
        ));

        // Pricing refresh worker (issue #675): one non-blocking refresh right
        // after boot, then every AI_PRICING_REFRESH_INTERVAL_SECS, guarded by
        // a Postgres advisory lock. Observes the shared shutdown signal so
        // graceful shutdown is prompt (no 10 s join-budget timeout).
        let refresh_config = infra::ai::PricingRefreshConfig::from_env();
        if refresh_config.enabled {
            let pricing_repo =
                std::sync::Arc::new(infra::ai::PgAiModelPricingRepository::new(pool.clone()));
            let refresh_worker = infra::ai::AiPricingRefreshWorker::new(pool.clone(), pricing_repo);
            ai_worker_handles.push(refresh_worker.spawn(refresh_config, shutdown_rx));
        }

        ai_shutdown_tx = Some(shutdown_tx);
        ai_reclaimer = Some(reclaimer);
        ai_limiter_arc = Some(limiter_arc);

        // Shared PgListener bridge for the SSE job-event stream (issue #664,
        // ADR-038 D4): ONE listening connection per API instance forwards
        // cross-instance `pg_notify('ai_import_job_events', ...)` payloads
        // into the queue's in-process broadcast hub — never one connection
        // per SSE client. Joins in the shutdown sequence below; the sender
        // is held at main scope (see `ai_listener_shutdown_tx`) so the watch
        // channel stays open for the process lifetime.
        let (listener_shutdown_tx, listener_shutdown_rx) = shutdown_signal();
        ai_worker_handles.push(infra::ai::spawn_pg_job_event_listener(
            pool.clone(),
            ai_job_event_hub,
            listener_shutdown_rx,
        ));
        ai_listener_shutdown_tx = Some(listener_shutdown_tx);
        // Issue #899: the durable apply-run loop. `POST /apply` only dispatches
        // now, so the run needs an owner that is not the request: this loop
        // claims `requested` (and stale-`running`) slots and executes them,
        // which is what makes an apply survive an Android suspend, a socket
        // drop or a rolling deploy. Joined in the shutdown sequence below, so a
        // dispatched run never writes into a torn-down pool.
        ai_worker_handles.push(crate::apply_runner::spawn_apply_run_worker(
            app_state.clone(),
            apply_shutdown_rx,
        ));
        // Keep the shutdown budget honest: it sizes itself from
        // `AI_WORKER_HANDLES_MAX`, so a worker that is spawned without raising
        // that constant would silently under-budget the sequence.
        anyhow::ensure!(
            ai_worker_handles.len() <= AI_WORKER_HANDLES_MAX,
            "AI shutdown budget is stale: {} AI worker handles registered, \
             AI_WORKER_HANDLES_MAX is {AI_WORKER_HANDLES_MAX}",
            ai_worker_handles.len()
        );
        info!(
            max_global = bounds.max_concurrent_jobs_global,
            max_per_user = bounds.max_concurrent_jobs_per_user,
            workers = ai_worker_handles.len(),
            "AI import concurrency limiter + workers + job event listener + apply runner spawned"
        );
    }

    // The middleware and the handler-internal AI gates share ONE
    // membership-backed policy instance, built at state construction from
    // the same read model (issue #175).
    let policy: Arc<dyn AuthorizationPolicy> = Arc::clone(&app_state.authorization_policy);
    let authz = Arc::new(AuthorizationState::from_env_or_dev(policy));

    info!(
        "authz enforce={} dev_auth={}",
        authz.enforce(),
        auth.is_dev()
    );

    let app = app_router(auth, authz)
        .with_state(app_state.clone())
        .layer(TraceLayer::new_for_http());

    // Drain-free loops: aborted AND joined. Dropping a bare `JoinHandle`
    // DETACHES it, which is how the report worker kept claiming archive jobs and
    // the Vault renewal kept running after `shutdown()` had returned.
    let tasks = std::mem::take(early_tasks);

    // Loops that hold a session-scoped advisory lock across awaits: they are
    // ASKED to stop and joined, never aborted, so their unlock always runs.
    let mut graceful = Vec::new();
    graceful.extend(provider_watch);
    graceful.append(early_graceful);

    Ok(BootedApp {
        app,
        app_state,
        event_store_backend,
        // Filled by `build_app` from the `owned` vector every spawner feeds, so
        // a failure anywhere above still leaves them to its error path.
        supervisors: Vec::new(),
        graceful,
        tasks,
        ai: AiShutdown {
            shutdown_tx: ai_shutdown_tx,
            listener_shutdown_tx: ai_listener_shutdown_tx,
            reclaimer: ai_reclaimer,
            limiter: ai_limiter_arc,
            runtime: ai_runtime,
            worker_handles: ai_worker_handles,
        },
    })
}

async fn wait_for_shutdown() {
    // A signal-handler install failure must NOT resolve this future: an
    // immediate resolution would begin graceful shutdown right after startup.
    // `pending()` parks the failed branch so the other branch still controls
    // shutdown (issue #214).
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {}
            Err(error) => {
                warn!(error = %error, "failed to install Ctrl+C handler; parking this branch");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                warn!(error = %error, "failed to install SIGTERM handler; parking this branch");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(unix)]
    tokio::select! {
        () = ctrl_c => info!("Ctrl-C received; shutting down"),
        () = terminate => info!("SIGTERM received; shutting down"),
    }
    #[cfg(not(unix))]
    ctrl_c.await;
}

/// Run the 3-step AI import shutdown sequence the permit reclaimer requires
/// (issue #214). See `PermitReclaimer::shutdown` for the ordering contract.
///
/// 1. Signal workers to stop, then `drain()` — bounded by `DRAIN_TIMEOUT` (15s)
///    — so in-flight jobs release their permits. If the drain budget is
///    exceeded we log and proceed; an orchestrator SIGKILL would be strictly
///    worse (it would skip the reclaims entirely).
/// 2. Join the worker tasks (each holds a limiter clone via the runtime). If a
///    worker does not stop within the join budget we abort it and log.
/// 3. Drop the limiter clone held here, then `reclaimer.shutdown()`.
async fn shutdown_ai_import(
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    listener_shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    reclaimer: Option<PermitReclaimer>,
    limiter_arc: Option<Arc<PgAiConcurrencyLimiter>>,
    runtime: Option<Arc<AiWorkerRuntime>>,
    worker_handles: Vec<tokio::task::JoinHandle<()>>,
) {
    let Some(reclaimer) = reclaimer else {
        return;
    };

    // Step 1: signal workers AND the SSE job-event PgListener bridge to
    // stop, then bounded drain of in-flight permits. The drain is bounded
    // by DRAIN_TIMEOUT (15s) so a stuck job cannot block shutdown
    // indefinitely.
    if let Some(tx) = shutdown_tx
        && let Err(error) = tx.send(true)
    {
        warn!(error = %error, "failed to send AI import shutdown signal");
    }
    // The listener's sender is held at main scope for the process lifetime
    // (dropping it early would close the watch channel and silently kill
    // the listener right after connect) — it is READ here, at shutdown.
    if let Some(tx) = listener_shutdown_tx
        && let Err(error) = tx.send(true)
    {
        warn!(error = %error, "failed to send AI import listener shutdown signal");
    }
    if let Some(runtime) = &runtime {
        info!("AI import: draining in-flight permits (bounded by DRAIN_TIMEOUT)");
        runtime.drain().await;
    }

    // Step 2: join the worker tasks. Each holds a clone of the runtime (and
    // thus the limiter) via the Arc it was spawned with, so joining drops
    // those clones. Bounded so a worker that does not observe the signal
    // within the budget is aborted rather than blocking exit.
    for handle in worker_handles {
        join_worker_with_budget(handle).await;
    }

    drop(limiter_arc);
    drop(runtime);
    info!("AI import: shutting down permit reclaimer");
    // Bound the reclaimer drain so a residual sender (e.g. a permit that
    // outlived its task) cannot block exit. `shutdown_with` awaits THROUGH a
    // borrow of the reclaimer, so the timeout path still owns it and can abort
    // AND join: dropping the value instead would detach a still-running task on
    // this runtime (CodeRabbit review, PR #1060). Capacity then returns when the
    // leases expire, strictly better than hanging until SIGKILL.
    let mut reclaimer = reclaimer;
    if tokio::time::timeout(RECLAIMER_SHUTDOWN_TIMEOUT, reclaimer.shutdown_with())
        .await
        .is_ok()
    {
        info!("AI import: permit reclaimer stopped");
    } else {
        warn!(
            "AI import: permit reclaimer did not drain within budget; aborting and joining it (capacity returns when leases expire)"
        );
        reclaimer.abort_and_join().await;
    }
    info!("AI import shutdown complete");
}

/// Bound for joining one worker task during graceful shutdown. A worker that
/// outlives this is aborted (with a warn!) rather than blocking exit.
const WORKER_JOIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Join one AI import worker under [`WORKER_JOIN_TIMEOUT`], aborting it if it
/// outlives the budget.
///
/// Poll discipline matters here: on the paths where the timeout future has
/// already driven the [`tokio::task::JoinHandle`] to completion (the `Ok`
/// branches), the handle must **not** be awaited again — re-polling a completed
/// `JoinHandle` panics with "JoinHandle polled after completion" and took down
/// the whole API on every graceful shutdown that joined a worker normally
/// (found via issue #428). Only after an `abort()` (timeout elapsed without the
/// task completing) is the handle still unpolled, so the follow-up `await` is
/// both safe and required: joining is what proves the task (and the permit it
/// holds) was actually dropped, which is what lets the reclaimer's channel
/// close (issue #214). `is_finished()` may still read `false` immediately after
/// cancellation, so gating the await on it would let a worker retain its permit
/// past this point.
async fn join_worker_with_budget(mut handle: tokio::task::JoinHandle<()>) {
    match tokio::time::timeout(WORKER_JOIN_TIMEOUT, &mut handle).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            warn!(error = %error, "AI import worker task panicked");
        }
        Err(_) => {
            warn!("AI import worker did not stop within budget; aborting");
            handle.abort();
            if let Err(error) = handle.await {
                // A `Cancelled` error is expected on the abort path; anything
                // else is a task panic.
                if !error.is_cancelled() {
                    warn!(error = %error, "AI import worker task failed");
                }
            }
        }
    }
}

/// Bound for draining the permit reclaimer during graceful shutdown. The
/// reclaimer waits for its channel to close, which can hold open past the
/// worker join if a permit outlives its task; this bounds that tail so exit
/// cannot hang. On timeout the `PermitReclaimer` is dropped (its `Drop` aborts
/// the reclaim task) and capacity returns when the leases expire.
const RECLAIMER_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How many AI worker tasks an AI-enabled boot can register:
/// the script import loop, the schedule import loop, the pricing-refresh loop
/// (only when enabled), the SSE job-event listener and the apply-run loop.
///
/// `build_app` asserts the real count against this at boot, so adding a worker
/// without updating it fails loudly instead of silently under-budgeting the
/// shutdown sequence (CodeRabbit review, PR #1060).
pub const AI_WORKER_HANDLES_MAX: usize = 5;

/// Aggregate **estimate** of the AI import shutdown sequence's cost.
///
/// The sequence runs, in order: the bounded permit drain (`DRAIN_TIMEOUT`), then
/// one join per registered worker (`WORKER_JOIN_TIMEOUT` each), then the
/// reclaimer drain (`RECLAIMER_SHUTDOWN_TIMEOUT`) — plus the time to flush
/// queued reclaims, which depends on how many permits were held.
///
/// Two honesty notes for whoever sizes a deployment's
/// `terminationGracePeriodSeconds` from this number:
///
/// * the worker term is `AI_WORKER_HANDLES_MAX` joins, not the two loops an
///   earlier revision of this comment assumed (four handles on a plain boot, five
///   with pricing refresh) — the helper previously under-reported the sequence by
///   two to three join budgets;
/// * it is an **estimate, not a hard upper bound**: after aborting a worker that
///   overran its budget, [`join_worker_with_budget`] awaits the cancellation
///   without a timeout, because joining is what proves the permit was released
///   (issue #214).
#[must_use]
pub fn ai_import_shutdown_max_budget() -> std::time::Duration {
    DRAIN_TIMEOUT + AI_WORKER_HANDLES_MAX as u32 * WORKER_JOIN_TIMEOUT + RECLAIMER_SHUTDOWN_TIMEOUT
}

#[cfg(test)]
mod shutdown_tests {
    use super::{
        AI_WORKER_HANDLES_MAX, DRAIN_TIMEOUT, RECLAIMER_SHUTDOWN_TIMEOUT, WORKER_JOIN_TIMEOUT,
        ai_import_shutdown_max_budget, join_worker_with_budget,
    };

    /// CodeRabbit review, PR #1060: the helper reported `DRAIN + 2 joins +
    /// RECLAIMER` while an AI-enabled boot registers four (or five, with pricing
    /// refresh) worker handles — so a deployment sized from it could SIGKILL
    /// during reclaimer teardown. The estimate now counts every handle the
    /// composition can register, and `build_app` asserts the real count against
    /// `AI_WORKER_HANDLES_MAX` at boot.
    #[test]
    fn the_shutdown_budget_counts_every_worker_handle() {
        let expected = DRAIN_TIMEOUT
            + AI_WORKER_HANDLES_MAX as u32 * WORKER_JOIN_TIMEOUT
            + RECLAIMER_SHUTDOWN_TIMEOUT;
        assert_eq!(ai_import_shutdown_max_budget(), expected);
        assert!(
            ai_import_shutdown_max_budget() > DRAIN_TIMEOUT + 2 * WORKER_JOIN_TIMEOUT,
            "two joins is the old, under-reported formula"
        );
    }

    /// Regression (issue #428): a worker that completes *while* being polled by
    /// the join-budget timeout used to be awaited a second time, panicking the
    /// main task with "JoinHandle polled after completion" on every graceful
    /// shutdown that joined a worker normally.
    #[tokio::test]
    async fn join_completed_worker_does_not_panic() {
        let handle = tokio::spawn(async {});
        // Let the task run to completion before the join.
        tokio::task::yield_now().await;
        join_worker_with_budget(handle).await;
    }

    /// Same discipline for a worker that panics: the `Ok(Err(..))` branch
    /// consumes the JoinError during the bounded poll; a second await would
    /// panic the same way.
    #[tokio::test]
    async fn join_panicked_worker_does_not_panic() {
        // Test-only panic to exercise the `Ok(Err(..))` join path — the
        // clippy `panic` deny applies to production paths, not tests.
        #[expect(
            clippy::panic,
            reason = "test-only: deliberate panic payload, not a production path"
        )]
        let handle = tokio::spawn(async { panic!("worker boom") });
        // Wait until the task has panicked and completed.
        while !handle.is_finished() {
            tokio::task::yield_now().await;
        }
        join_worker_with_budget(handle).await;
    }

    /// A worker that outlives the budget is aborted and then awaited (the
    /// post-abort join proves the permit it held was actually dropped —
    /// issue #214). Must join cleanly, not panic. Paused Tokio time keeps the
    /// 10 s join budget virtual — the timeout, abort and join path are all
    /// still exercised.
    #[tokio::test(start_paused = true)]
    async fn join_stuck_worker_aborts_and_joins() {
        let handle = tokio::spawn(tokio::time::sleep(std::time::Duration::from_secs(3600)));
        join_worker_with_budget(handle).await;
    }
}

#[cfg(test)]
mod pool_tests {
    use super::{
        DEFAULT_APP_POOL_MAX_CONNECTIONS, DEFAULT_PROJECTOR_POOL_MAX_CONNECTIONS,
        EventStoreBackend, PoolRole, parse_max_connections, parse_projector_pool_max_connections,
        validate_pool_topology,
    };

    /// Unset knobs keep the documented defaults — the split is on by default.
    #[test]
    fn unset_knobs_yield_the_defaults() {
        assert_eq!(
            parse_max_connections(None, DEFAULT_APP_POOL_MAX_CONNECTIONS, 1),
            DEFAULT_APP_POOL_MAX_CONNECTIONS
        );
        assert_eq!(
            parse_projector_pool_max_connections(None),
            DEFAULT_PROJECTOR_POOL_MAX_CONNECTIONS
        );
    }

    /// A set knob is honoured, surrounding whitespace included (compose/env files
    /// keep it easy to introduce).
    #[test]
    fn positive_values_are_honoured_and_trimmed() {
        assert_eq!(parse_max_connections(Some("40"), 20, 1), 40);
        assert_eq!(parse_max_connections(Some("  8\n"), 20, 1), 8);
    }

    /// A malformed or out-of-range value must fall back to the default, never to a
    /// value that would make the pool unusable (`0` connections blocks every
    /// acquire forever — the API would boot and then hang).
    #[test]
    fn invalid_values_fall_back_to_the_default_instead_of_zero() {
        for raw in ["0", "-4", "abc", "", "1.5"] {
            assert_eq!(parse_max_connections(Some(raw), 20, 1), 20, "raw = {raw:?}");
        }
    }

    /// The projector knob accepts `0` *by design*: it is the A/B off switch that
    /// keeps read-model writers on the app pool for the pending #900 attribution
    /// (runbooks §17 M3). The app knob rejects it (covered above).
    #[test]
    fn projector_knob_accepts_zero_as_the_ab_switch() {
        assert_eq!(parse_projector_pool_max_connections(Some("0")), 0);
        assert_eq!(parse_projector_pool_max_connections(Some(" 0\n")), 0);
    }

    /// A separate projector pool may not be smaller than the single pool it
    /// replaced (20) — `1..=19` is replaced by the default instead of silently
    /// shrinking projector capacity below the pre-M3 baseline.
    #[test]
    fn projector_knob_rejects_a_pool_below_the_established_minimum() {
        for raw in ["1", "19", "2", "-1", "abc", ""] {
            assert_eq!(
                parse_projector_pool_max_connections(Some(raw)),
                DEFAULT_PROJECTOR_POOL_MAX_CONNECTIONS,
                "raw = {raw:?}"
            );
        }
    }

    /// The boundary itself and everything above it is honoured.
    #[test]
    fn projector_knob_accepts_the_minimum_and_above() {
        assert_eq!(parse_projector_pool_max_connections(Some("20")), 20);
        assert_eq!(parse_projector_pool_max_connections(Some("30")), 30);
        assert_eq!(parse_projector_pool_max_connections(Some(" 24 ")), 24);
    }

    /// Regression (issue #1147 review): PostgreSQL must reject the shared
    /// one-connection topology (`PROJECTOR_DATABASE_MAX_CONNECTIONS=0` +
    /// `DATABASE_MAX_CONNECTIONS=1`) while keeping separate pools and the
    /// legacy SierraDB layout valid.
    #[test]
    fn postgres_rejects_shared_single_connection_pool_topology() {
        assert!(
            validate_pool_topology(EventStoreBackend::Postgres, 1, 0).is_err(),
            "a shared one-connection pool deadlocks the PostgreSQL saga runner"
        );
        assert!(validate_pool_topology(EventStoreBackend::Postgres, 2, 0).is_ok());
        assert!(validate_pool_topology(EventStoreBackend::Postgres, 1, 20).is_ok());
        assert!(validate_pool_topology(EventStoreBackend::SierraDb, 1, 0).is_ok());
    }

    /// The two pools must be distinguishable in `pg_stat_activity`, otherwise an
    /// operator cannot tell which side a connection belongs to.
    #[test]
    fn pool_roles_carry_distinct_application_names() {
        assert_eq!(PoolRole::App.application_name(), "breakdown-api");
        assert_eq!(
            PoolRole::Projector.application_name(),
            "breakdown-projector"
        );
        assert_ne!(
            PoolRole::App.application_name(),
            PoolRole::Projector.application_name()
        );
    }
}

#[cfg(test)]
mod event_store_backend_tests {
    use super::EventStoreBackend;

    /// Unset keeps the documented default: PostgreSQL since ADR-044 Wave 4.2
    /// (issue #1147).
    #[test]
    fn unset_switch_defaults_to_postgres() {
        assert_eq!(
            EventStoreBackend::parse(None).expect("unset is valid"),
            EventStoreBackend::Postgres
        );
        assert_eq!(EventStoreBackend::DEFAULT, EventStoreBackend::Postgres);
        assert_eq!(EventStoreBackend::DEFAULT.as_str(), "postgres");
    }

    /// Both documented values parse, surrounding whitespace included.
    #[test]
    fn documented_values_parse() {
        assert_eq!(
            EventStoreBackend::parse(Some("sierradb")).expect("sierradb is valid"),
            EventStoreBackend::SierraDb
        );
        assert_eq!(
            EventStoreBackend::parse(Some("postgres")).expect("postgres is valid"),
            EventStoreBackend::Postgres
        );
        assert_eq!(
            EventStoreBackend::parse(Some("  postgres\n")).expect("trimmed value is valid"),
            EventStoreBackend::Postgres
        );
        assert_eq!(EventStoreBackend::Postgres.as_str(), "postgres");
    }

    /// A typo must fail the boot instead of silently running one backend while
    /// the operator believes the other (issue #1146).
    #[test]
    fn unknown_values_fail_startup() {
        for raw in ["", "pg", "Postgres", "sierra", "postgresql"] {
            let error = EventStoreBackend::parse(Some(raw))
                .expect_err("an unknown backend value must be rejected");
            assert!(
                error.to_string().contains("EVENT_STORE_BACKEND"),
                "the error must name the variable, got: {error}"
            );
        }
    }
}
