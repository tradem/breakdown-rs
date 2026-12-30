// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (pi)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! AI import queue worker loops (issue #214).
//!
//! The concurrency limiter (`PgAiConcurrencyLimiter`) and its reclaimer live
//! in the composition root (`main.rs`); this module owns the *worker tasks*
//! that actually claim and process jobs. Each loop:
//!
//! 1. claims the next runnable job of its kind (`claim_next_kind_reconciling`,
//!    which also releases the permit orphaned by a dead worker — issue #180),
//!    learning the job's `user_id`;
//! 2. loads the source bytes **outside** the permit (a slow or hung fetch of a
//!    large PDF must not hold capacity), failing the job terminally if the
//!    durable bytes are gone;
//! 3. resolves the job's per-user AI config + vaulted API key and builds the
//!    matching LLM client;
//! 4. routes the already-claimed job through
//!    [`super::runtime::AiWorkerRuntime::run_job_as`], so the permit lifecycle
//!    (acquire → renew → release) and the `AiJobGuard` tracked for
//!    [`super::runtime::AiWorkerRuntime::drain`] are managed in one place.
//!
//! Routing through `run_job_as` is the whole point: before this module the
//! limiter was public API that nothing constructed, so jobs never consumed a
//! permit and the `AI_IMPORT_MAX_CONCURRENT_JOBS_*` ceilings were documentation
//! only.

use std::sync::Arc;
use std::time::Duration;

use super::heartbeat::LeaseHeartbeat;
use super::heartbeat::claim_lost;
use breakdown_core::ai::{
    AiImportBounds, AiImportJob, AiImportJobId, AiImportQueue, DocumentKind,
    ExistingSeasonCharacter, LlmProvider, SourceFormat,
};
use breakdown_core::character::ports::CharacterRepository;
use breakdown_core::error::DomainError;
use breakdown_core::settings::CredentialVault;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::vault::settings_id_from_binding_key;

use super::client::OpenAiCompatibleChatClient;
use super::document_extractor::ConfiguredDocumentExtractor;
use super::ollama::OllamaChatClient;
use super::queue::PgAiImportQueue;
use super::runtime::AiWorkerRuntime;
use super::workers::{
    DecisionResolution, ProviderGate, ScheduleImportWorker, ScheduleVision, ScriptImportWorker,
    hold_job,
};
use crate::ai::{DecisionPass, HttpDecisionClient};
use crate::queries::CharacterRepositoryImpl;
use crate::queries::ai_config::{AiConfigRepositoryImpl, AiWorkerConfig, AiWorkerDecisionConfig};
use breakdown_core::ai::LlmClient;
use breakdown_core::ai::{AiDocumentSource, AiPreviewStore};

/// Bounded single-page read of the target season's existing cast (issue #961).
/// A season this large is already beyond a realistic script; the bound keeps a
/// malformed projection from turning category resolution into a memory sink.
const MAX_SEASON_CAST_LOOKUP: i64 = 1000;

/// How long a worker sleeps when the queue is empty before polling again.
/// Bounded so a worker notices a shutdown signal within one interval.
const EMPTY_QUEUE_SLEEP: Duration = Duration::from_secs(2);

/// Shutdown signal shared between the composition root and every worker task.
///
/// The composition root owns the sender and sets it to `true` on SIGTERM; each
/// worker holds a receiver cloned from it. Using `tokio::sync::watch` (already
/// a workspace dependency) keeps the cancellation flag allocation-free on the
/// hot path — workers just read a `bool`.
pub type ShutdownSignal = watch::Receiver<bool>;

/// Idle wait for a worker loop: sleep `delay`, but wake early on a shutdown
/// request. Returns `true` when the caller must STOP.
///
/// A **closed** channel stops the loop too ([`watch::Receiver::changed`] answers
/// `Err`): closing happens when every sender is gone — a `BootedApp` dropped
/// without `shutdown()`, or a boot that failed after the workers started. Without
/// this, a closed channel cancelled the sleep arm and the loop went back to
/// claiming and polling with no idle delay at all (CodeRabbit review, PR #1060).
/// Whether the loop must stop **now**, without waiting.
///
/// A set signal and a closed channel both mean stop (see [`idle_or_stop`]). This
/// is the check a loop owes itself before it claims more work: with a queue that
/// always has jobs, a successful tick never reaches [`idle_or_stop`], so a
/// `BootedApp` dropped mid-work used to keep the workers claiming until the queue
/// emptied (CodeRabbit review, PR #1060).
#[must_use]
pub fn stop_requested(shutdown: &ShutdownSignal) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

pub async fn idle_or_stop(shutdown: &mut ShutdownSignal, delay: Duration) -> bool {
    tokio::select! {
        changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
        () = tokio::time::sleep(delay) => false,
    }
}

/// Build and return the shutdown channel pair. The caller keeps the sender and
/// sets it to `true` to request that every worker stop; each spawned worker
/// receives a clone of the receiver.
pub fn shutdown_signal() -> (watch::Sender<bool>, ShutdownSignal) {
    watch::channel(false)
}

/// Shared dependencies for one AI import worker loop.
///
/// Bundling the queue, source, preview store, config repo, credentials and
/// bounds into one struct keeps the spawn/tick functions' argument counts
/// clippy-clean (`clippy::too_many_arguments`) and makes the composition
/// root's wiring read as "build deps, spawn workers".
pub struct WorkerDeps {
    pub runtime: Arc<AiWorkerRuntime>,
    /// The document-structure adapter selected once, at the composition root,
    /// from `AI_DOCUMENT_PARSER` (ADR-041 `D1`, issue #958). Held **by value**:
    /// the enum is a `Clone` of two-word configs plus a `reqwest::Client` that
    /// is already an internal `Arc`, so neither `Arc<ConfiguredDocumentExtractor>`
    /// nor `Arc<dyn DocumentStructureExtractor>` belongs here.
    pub extractor: ConfiguredDocumentExtractor,
    pub queue: Arc<PgAiImportQueue>,
    pub source: Arc<dyn AiDocumentSource>,
    pub previews: Arc<dyn AiPreviewStore>,
    pub config_repo: AiConfigRepositoryImpl,
    /// Character read model, held **by value** — `PgCharacterRepository` wraps
    /// an internal-`Arc` `PgPool`, so an extra `Arc` would double-refcount it
    /// (issue #961). Used ONLY here at the worker read boundary.
    pub character_repo: CharacterRepositoryImpl,
    pub credentials: Arc<dyn CredentialVault>,
    pub bounds: AiImportBounds,
    /// Pricing read model for the completion cost snapshots (issue #675).
    pub pricing: Option<Arc<dyn breakdown_core::ai::AiModelPricingRepository>>,
    /// The provider breaker (issue #871), attached to every built client so the
    /// guard covers the requests INSIDE one attempt (truncation/parse retries).
    /// `None` runs the pipeline without a breaker — the pre-#871 behaviour, and
    /// what the test harnesses use.
    pub health: Option<Arc<dyn breakdown_core::ai::ProviderHealth>>,
    /// Durable per-chunk results (issue #871, workstream B). `None` disables
    /// resume, which is the pre-#871 behaviour.
    pub chunks: Option<Arc<dyn breakdown_core::ai::AiImportChunkStore>>,
}

/// Spawn the script import worker loop. The returned handle must be kept alive
/// and joined during graceful shutdown (issue #214): the task holds a permit
/// for the duration of each job, and `PermitReclaimer::shutdown` waits for
/// every such holder to drop.
pub fn spawn_script_import_worker(
    deps: WorkerDeps,
    shutdown: ShutdownSignal,
) -> tokio::task::JoinHandle<()> {
    spawn_worker(deps, shutdown, DocumentKind::Script)
}

/// Spawn the schedule import worker loop. See
/// [`spawn_script_import_worker`] for the shutdown-ordering contract.
pub fn spawn_schedule_import_worker(
    deps: WorkerDeps,
    shutdown: ShutdownSignal,
) -> tokio::task::JoinHandle<()> {
    spawn_worker(deps, shutdown, DocumentKind::Schedule)
}

/// The worker loop proper, shared between the script and schedule workers.
/// The document kind selects the kind-specific poll implementation (the only
/// thing that differs between the two workers).
fn spawn_worker(
    deps: WorkerDeps,
    shutdown: ShutdownSignal,
    kind: DocumentKind,
) -> tokio::task::JoinHandle<()> {
    let label = match kind {
        DocumentKind::Script => "script",
        DocumentKind::Schedule => "schedule",
    };
    let worker_id = format!("{label}-{}", uuid::Uuid::now_v7());
    tokio::spawn(async move {
        let mut shutdown = shutdown;
        info!(worker_id, "{label} import worker started");
        loop {
            if stop_requested(&shutdown) {
                info!(worker_id, "{label} import worker shutting down");
                break;
            }

            let result = match kind {
                DocumentKind::Script => script_worker_tick(&deps, &worker_id, &mut shutdown).await,
                DocumentKind::Schedule => {
                    schedule_worker_tick(&deps, &worker_id, &mut shutdown).await
                }
            };

            match result {
                // A tick that found nothing to claim reports whether the loop
                // should stop: a set signal AND a closed channel both mean the
                // same thing (see `idle_or_stop`).
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    warn!(worker_id, %error, "{label} worker tick failed");
                    // Don't tight-loop on a persistent error; back off and let the
                    // shutdown signal wake us.
                    if idle_or_stop(&mut shutdown, EMPTY_QUEUE_SLEEP).await {
                        break;
                    }
                }
            }
        }
    })
}

/// Build the OpenAI-compatible LLM client for one job.
///
/// The API key is per-user and lives in the vault; the worker loop fetches it
/// with the config's `vault_key_id` and never stores it outside the client.
async fn build_openai_client(
    provider: LlmProvider,
    api_key: String,
    timeout: Duration,
    health: Option<&Arc<dyn breakdown_core::ai::ProviderHealth>>,
) -> Result<Arc<OpenAiCompatibleChatClient>, DomainError> {
    let mut client = OpenAiCompatibleChatClient::new(provider, api_key, timeout).await?;
    if let Some(health) = health {
        client = client.with_provider_health(Arc::clone(health));
    }
    Ok(Arc::new(client))
}

/// Build the Ollama client for one job. Ollama is routed through its own
/// client (its curated base URL is plain HTTP — sending a vaulted bearer token
/// there would leak it, CWE-319).
fn build_ollama_client(
    timeout: Duration,
    health: Option<&Arc<dyn breakdown_core::ai::ProviderHealth>>,
) -> Result<Arc<OllamaChatClient>, DomainError> {
    let mut client = OllamaChatClient::new(breakdown_core::ai::OLLAMA_INNER_RETRIES, timeout)?;
    if let Some(health) = health {
        client = client.with_provider_health(Arc::clone(health));
    }
    Ok(Arc::new(client))
}

/// The post-`resolve_config` breaker check (issue #871, D-A2b / D-A5).
///
/// The claim predicate filters on the **enqueue-time snapshot**, which can be
/// stale: the user may have changed their AI config between upload and attempt.
/// This is the authoritative check — it runs on the pair the attempt will
/// actually call, *after* the config was resolved, so a stale snapshot cannot
/// hide an outage from it.
///
/// Two things happen when the resolved pair differs from the snapshot:
///
/// 1. the snapshot is **refreshed** in the same write, so the next claim filters
///    on the right pair instead of the obsolete one — otherwise a job could be
///    filtered forever against a breaker it no longer uses;
/// 2. the breaker verdict for the **resolved** pair is consulted, and an open
///    verdict parks the job through the held path: no source load, no chunking,
///    no paid call.
///
/// The `(provider, model)` pair this attempt's breaker stamp and verdict name
/// (issues #871, #1013, #1190).
///
/// A page-streamed PDF schedule is gated on its Vision slot, so that pair — not
/// the assistant pair — is what the claim filter, the trial grant and the
/// worker-level hold check must agree on.
fn attempt_breaker_pair(
    document_kind: DocumentKind,
    source_format: SourceFormat,
    config: &AiWorkerConfig,
) -> (LlmProvider, &str) {
    let page_streaming = document_kind == DocumentKind::Schedule
        && super::workers::streams_page_images(source_format);
    super::workers::schedule_extraction_pair(
        config.provider,
        &config.model,
        config
            .vision
            .as_ref()
            .map(|vision| (vision.provider, vision.model.as_str())),
        page_streaming,
    )
}

/// Returns `true` when the job was held and the caller must stop.
async fn hold_if_breaker_open(
    deps: &WorkerDeps,
    job: &AiImportJob,
    worker_id: &str,
    config: &AiWorkerConfig,
) -> Result<bool, DomainError> {
    // Issue #871 kill switch: with the breaker disabled the worker consults
    // nothing and holds nothing — the pre-#871 behaviour. Checked before the
    // stamp so a disabled breaker writes nothing at all.
    if !deps.bounds.breaker_enabled {
        return Ok(false);
    }
    let (breaker_provider, breaker_model) =
        attempt_breaker_pair(job.document_kind, job.source_format, config);
    // Propagate the extraction pair onto the row (D-A2b layer 2).
    deps.queue
        .stamp_breaker_pair(job.id, worker_id, breaker_provider, breaker_model)
        .await?;
    // Issue #942 W1 / #1190: one snapshot answers both "is this job the
    // half-open trial holder" and "may this attempt start". Separate reads let a
    // failed trial read pair with a succeeding `half_open` read and refuse the
    // holder; a failed read therefore admits, exactly as `provider_admits` does.
    let snapshot = deps
        .queue
        .provider_breaker(breaker_provider, breaker_model)
        .await;
    let trial = snapshot
        .as_ref()
        .ok()
        .map(|snapshot| snapshot.is_trial_for(job.id));
    let admitted = match &snapshot {
        Ok(snapshot) => snapshot.admits_paid_call(trial == Some(true)),
        Err(_) => true,
    };
    if admitted {
        return Ok(false);
    }
    let gate = ProviderGate {
        queue: deps.queue.as_ref(),
        provider: breaker_provider,
        model: breaker_model,
        threshold: deps.bounds.breaker_failure_threshold,
        enabled: deps.bounds.breaker_enabled,
        trial,
    };
    // Issue #871 (D-B5): a script job may already own a stored chunk prefix, and
    // holding it must not lose that progress — the `ProviderHold` reports it so
    // the resuming attempt (and the client bar) start where the work stopped.
    let chunks_done = match &deps.chunks {
        Some(store) if job.document_kind == DocumentKind::Script => store
            .load(job.id)
            .await
            .map_or(0, |chunks| breakdown_core::ai::resume_cursor(&chunks)),
        _ => 0,
    };
    hold_job(
        deps.queue.as_ref(),
        &deps.bounds,
        job.id,
        worker_id,
        &gate,
        chunks_done,
        // No paid call was started: the breaker was already non-closed when the
        // attempt began, so the reason lives on the breaker row (issue #942 W2).
        None,
    )
    .await?;
    warn!(
        worker_id,
        job_id = %job.id.as_uuid(),
        provider = config.provider.as_str(),
        model = config.model,
        "#871 provider breaker is open for the resolved pair — job held without a paid call"
    );
    Ok(true)
}

/// Resolve the user's active AI config for one job.
///
/// The job carries `user_id` but not a config id, so the loop resolves the
/// user's active config first. A missing config fails the job terminally — the
/// worker never blocks retry on a misconfiguration it cannot fix.
async fn resolve_config(
    config_repo: &AiConfigRepositoryImpl,
    user_id: &breakdown_core::shared::UserId,
    kind: DocumentKind,
) -> Result<AiWorkerConfig, DomainError> {
    config_repo
        .find_worker_config(user_id, kind)
        .await?
        .ok_or_else(|| DomainError::validation("no active AI import configuration"))
}

/// Fetch the vaulted API key for an OpenAI-compatible provider.
///
/// Ollama is deliberately excluded: its curated base URL is plain HTTP, so it
/// needs no bearer token — fetching one would issue an unnecessary Vault
/// request (and an invalid key reference would fail the job). The key is
/// required for every other provider; a missing key fails the job terminally.
async fn fetch_api_key(
    credentials: &dyn CredentialVault,
    config: &AiWorkerConfig,
) -> Result<String, DomainError> {
    fetch_credential(credentials, &config.vault_key_id).await
}

/// Fetch a vaulted API credential by binding key (issue #722: shared by the
/// extraction key and the optional Decision Model key, which may be the same
/// binding (same-key reuse) or a distinct owned credential (split billing)).
async fn fetch_credential(
    credentials: &dyn CredentialVault,
    vault_key_id: &str,
) -> Result<String, DomainError> {
    // The binding key names the SETTINGS credential that owns the secret (the
    // provider key is stored there, ADR-027) — `config.config_id` is the AI
    // configuration aggregate, an unrelated id. Passing the config id made
    // `validate_binding_key` compare `settings-<ai-config-id>` against the
    // stored `settings-<settings-id>`, so EVERY configured job died with
    // "invalid credential Vault key reference" (and the failure is
    // `ServiceUnavailable`, i.e. retryable, so it burned the whole retry
    // budget before dead-lettering). Recover the owner from the key itself; a
    // malformed reference fails closed rather than guessing an owner.
    let owner = settings_id_from_binding_key(vault_key_id)
        .ok_or_else(|| DomainError::validation("AI config vault key reference is malformed"))?;
    let secret = credentials.fetch(owner, vault_key_id).await?;
    Ok(secret.as_str().to_owned())
}

/// Resolve the Decision Model scoring pass for one job (issues #722, #767).
///
/// Three outcomes, all recorded on the job (`DecisionTelemetry`):
/// no configuration at all (`None`, logged at `info` so a missing Decision
/// Model is greppable), a configuration whose client could not be built
/// ([`DecisionResolution::Unavailable`]) and a usable pass
/// ([`DecisionResolution::Available`]).
///
/// **Best-effort by contract:** only the extraction path itself may fail a
/// job; a scoring outage may not. The difference #767 fixed is that the
/// degradation is now *stated* instead of silent.
pub(super) async fn resolve_decision(
    credentials: &dyn CredentialVault,
    config: &AiWorkerConfig,
    job_id: AiImportJobId,
    timeout: Duration,
) -> Option<DecisionResolution> {
    if let Some(decision) = config.decision.as_ref() {
        Some(build_decision_client(credentials, decision, timeout).await)
    } else {
        // Issue #767: this path had NO log at all, so "did my saved
        // Decision Model even reach the worker?" was unanswerable without
        // reading the database. `config_id` names which configuration was
        // resolved, so the answer is checkable against
        // `GET /v1/ai-import/config/{id}`.
        info!(
            job_id = %job_id.as_uuid(),
            config_id = %config.config_id,
            "ai-import: no Decision Model configured at resolution time; running without the scoring pass (issue #767)"
        );
        None
    }
}

/// Build the Decision Model scoring client for ONE resolved configuration
/// (issue #722), reporting a build failure as
/// [`DecisionResolution::Unavailable`] instead of collapsing it into the same
/// `None` a missing configuration produces (issue #767).
///
/// **Best-effort by contract:** a credential-fetch or transport-build failure
/// logs a warning and disables the pass for this job — the job runs WITHOUT
/// scoring (every score degrades honestly to `None`) instead of failing.
pub(super) async fn build_decision_client(
    credentials: &dyn CredentialVault,
    decision: &AiWorkerDecisionConfig,
    timeout: Duration,
) -> DecisionResolution {
    let api_key = match fetch_credential(credentials, &decision.vault_key_id).await {
        Ok(key) => key,
        Err(error) => {
            warn!(
                provider = decision.provider.as_str(),
                model = %decision.model,
                %error,
                "failed to fetch the decision credential; disabling the scoring pass for this job (non-fatal)"
            );
            return DecisionResolution::Unavailable {
                provider: decision.provider,
                model: decision.model.clone(),
            };
        }
    };
    match HttpDecisionClient::new(decision.provider, api_key, timeout).await {
        Ok(client) => DecisionResolution::Available(Arc::new(DecisionPass {
            client: Arc::new(client),
            provider: decision.provider,
            model: decision.model.clone(),
        })),
        Err(error) => {
            warn!(
                provider = decision.provider.as_str(),
                model = %decision.model,
                %error,
                "failed to build the decision client; disabling the scoring pass for this job (non-fatal)"
            );
            DecisionResolution::Unavailable {
                provider: decision.provider,
                model: decision.model.clone(),
            }
        }
    }
}

/// Resolve the PAGE-IMAGE pair of one schedule job (issue #1013).
///
/// `Ok(None)` means the configuration has no vision slot: the assistant pair
/// then serves the pages, which is the pre-#1013 behaviour and stays
/// byte-identical.
///
/// **Client sharing is deliberate and narrow.** When the vision slot names the
/// SAME provider and the SAME credential as the extraction pair (the legitimate
/// same-key reuse), the primary transport is reused — building a second client
/// for identical transport inputs would duplicate a connection pool for
/// nothing. A different provider or a different credential gets its OWN client,
/// because the credential is baked into the transport at build time; the two
/// pairs still keep separate breakers and separate ledger attribution, which
/// live in the worker's `ProviderGate` and the billed-call ledger, not in the
/// transport.
///
/// A build failure is terminal for the job: without a page transport the
/// extraction cannot run, and retrying a broken credential reference cannot fix
/// it.
async fn resolve_schedule_vision(
    deps: &WorkerDeps,
    config: &AiWorkerConfig,
    primary: &Arc<dyn LlmClient>,
) -> Result<Option<ScheduleVision>, DomainError> {
    let Some(vision) = config.vision.as_ref() else {
        return Ok(None);
    };
    if vision.provider == config.provider && vision.vault_key_id == config.vault_key_id {
        return Ok(Some(ScheduleVision {
            client: Arc::clone(primary),
            provider: vision.provider,
            model: vision.model.clone(),
            zdr_attested: vision.zdr_attested,
        }));
    }
    let timeout = Duration::from_secs(deps.bounds.request_timeout_secs);
    let client: Arc<dyn LlmClient> = if vision.provider == LlmProvider::Ollama {
        build_ollama_client(timeout, deps.health.as_ref())?
    } else {
        let api_key = fetch_credential(deps.credentials.as_ref(), &vision.vault_key_id).await?;
        build_openai_client(vision.provider, api_key, timeout, deps.health.as_ref()).await?
    };
    info!(
        provider = vision.provider.as_str(),
        model = %vision.model,
        same_key = vision.vault_key_id == config.vault_key_id,
        "ai-import: page images are served by the configured vision pair (issue #1013)"
    );
    Ok(Some(ScheduleVision {
        client,
        provider: vision.provider,
        model: vision.model.clone(),
        zdr_attested: vision.zdr_attested,
    }))
}

/// One script-worker poll: claim → load → resolve config → process under permit.
async fn script_worker_tick(
    deps: &WorkerDeps,
    worker_id: &str,
    shutdown: &mut ShutdownSignal,
) -> Result<bool, DomainError> {
    // Claim first (reconciling releases an orphan permit), so we learn the
    // job's user_id before acquiring capacity — the permit is charged to the
    // user whose work it is, never to a synthetic per-worker id.
    let Some((job, released)) = deps
        .queue
        .claim_next_kind_reconciling(worker_id, DocumentKind::Script)
        .await?
    else {
        // `true` = the loop must stop (signal set, or the channel closed).
        return Ok(idle_or_stop(shutdown, EMPTY_QUEUE_SLEEP).await);
    };

    if released.is_some() {
        info!(
            worker_id,
            job_id = %job.id.as_uuid(),
            "reclaimed orphaned script job"
        );
    }

    // Load the source *outside* the permit: a slow or hung fetch of a large
    // PDF must not hold capacity. A failed load fails the job terminally —
    // the existing helper chooses the terminal state by error kind.
    // Start a claim heartbeat before source loading (issue #214). A slow or
    // hung load of a large PDF must not outlive the claim lease: another
    // worker could otherwise reclaim the job while this one is still loading.
    // Mirrors the protection the existing `run_once_with_permit` workers apply
    // in `workers.rs`.
    let heartbeat = deps
        .queue
        .lease_window()
        .and_then(|lease| LeaseHeartbeat::start(Arc::clone(&deps.queue), job.id, worker_id, lease));

    let bytes = match deps.source.load(&job.source_handle).await {
        Ok(bytes) => bytes,
        Err(error) => {
            if let Some(heartbeat) = heartbeat {
                heartbeat.stop();
            }
            warn!(
                worker_id,
                job_id = %job.id.as_uuid(),
                %error,
                "failed to load script source; failing job"
            );
            super::workers::fail_payload_load(&*deps.queue, job.id, worker_id, &error).await?;
            return Ok(false);
        }
    };

    if claim_lost(heartbeat.as_ref()) {
        // Another worker owns the job now; every terminal write of ours would be
        // rejected, so stop before any further work.
        return Err(DomainError::conflict(format!(
            "AI import job {} was reclaimed while its source loaded",
            job.id.as_uuid()
        )));
    }
    if let Some(heartbeat) = heartbeat {
        heartbeat.stop();
    }

    let user_id = job.user_id.clone();
    let config = match resolve_config(&deps.config_repo, &user_id, DocumentKind::Script).await {
        Ok(config) => config,
        Err(error) => {
            warn!(
                worker_id,
                job_id = %job.id.as_uuid(),
                %error,
                "failed to resolve AI config; failing job"
            );
            deps.queue
                .mark_failed(
                    job.id,
                    worker_id,
                    &error.to_string(),
                    Some(error.code().code),
                    error.is_retryable(),
                    error.retry_after(),
                )
                .await?;
            return Ok(false);
        }
    };

    // Issue #871: the AUTHORITATIVE breaker check, on the pair this attempt
    // resolved (the claim predicate only ever saw the enqueue-time snapshot).
    // It also refreshes the snapshot so the next claim filters on the right
    // pair. An open verdict holds the job here — before the source load, the
    // chunking and the first paid call.
    if hold_if_breaker_open(deps, &job, worker_id, &config).await? {
        return Ok(false);
    }

    // Issue #961: the target season's existing cast is loaded ONCE here, at
    // the worker read boundary, before any chunk is extracted. A missing
    // target, a projection miss or a repository error degrades to an empty
    // slice — best effort, never a reason to block the import.
    let existing_season_cast: Vec<ExistingSeasonCharacter> = match job.target.as_ref() {
        Some(target) => {
            match deps
                .character_repo
                // Non-audit read at the worker read boundary: role categories
                // are a worker input, never event metadata (issue #961).
                .list_by_season(target.season_id, MAX_SEASON_CAST_LOOKUP, 0) // ast-grep-ignore: cqrs-boundary
                .await
            {
                Ok(characters) => characters
                    .into_iter()
                    .map(|character| ExistingSeasonCharacter {
                        name: character.name,
                        category: character.category,
                    })
                    .collect(),
                Err(error) => {
                    warn!(
                        worker_id,
                        job_id = %job.id.as_uuid(),
                        %error,
                        "could not load existing season cast; resolving roles without it"
                    );
                    Vec::new()
                }
            }
        }
        None => Vec::new(),
    };

    // Fetch the API key only for OpenAI-compatible providers. Ollama needs no
    // bearer token (its base URL is plain HTTP), so fetching one would issue
    // an unnecessary Vault request (issue #214).
    let api_key = match config.provider {
        LlmProvider::Ollama => String::new(),
        _ => match fetch_api_key(&*deps.credentials, &config).await {
            Ok(key) => key,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "failed to fetch AI credential; failing job"
                );
                deps.queue
                    .mark_failed(
                        job.id,
                        worker_id,
                        &error.to_string(),
                        Some(error.code().code),
                        error.is_retryable(),
                        error.retry_after(),
                    )
                    .await?;
                return Ok(false);
            }
        },
    };

    // Optional Decision Model scoring client (issue #722): built best-effort
    // BEFORE the extraction client so a decision outage only disables
    // scoring, never the job.
    let decision_pass = resolve_decision(
        deps.credentials.as_ref(),
        &config,
        job.id,
        Duration::from_secs(deps.bounds.request_timeout_secs),
    )
    .await;

    // Route the already-claimed job through the runtime so the permit
    // lifecycle and the AiJobGuard (tracked for drain) are managed in one
    // place. `Ok(None)` means the ceiling is saturated — hand the claim back
    // so the job is runnable immediately and is not charged a retry.
    let result = if config.provider == LlmProvider::Ollama {
        let client = match build_ollama_client(
            Duration::from_secs(deps.bounds.request_timeout_secs),
            deps.health.as_ref(),
        ) {
            Ok(client) => client,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "failed to build Ollama client; failing job"
                );
                deps.queue
                    .mark_failed(
                        job.id,
                        worker_id,
                        &error.to_string(),
                        Some(error.code().code),
                        false,
                        // A non-retryable failure has no next attempt, so the hint cannot apply:
                        // stating `None` is what marks the argument as inert.
                        None,
                    )
                    .await?;
                return Ok(false);
            }
        };
        // Issue #1013: the same vision pair the schedule path uses, for the
        // bounded structural-zoning pass. Resolution is best-effort here —
        // unlike the schedule path, a missing page transport cannot fail a
        // SCRIPT job, because the zoning pass is a fail-open helper and the
        // deterministic pass still segments the document.
        let primary_transport: Arc<dyn LlmClient> = Arc::clone(&client) as Arc<dyn LlmClient>;
        let vision = match resolve_schedule_vision(deps, &config, &primary_transport).await {
            Ok(vision) => vision,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "could not resolve the vision slot for the structural-zoning pass;                          the script is segmented deterministically (issue #1013)"
                );
                None
            }
        };
        let worker = ScriptImportWorker {
            chunks: deps.chunks.clone(),
            queue: Arc::clone(&deps.queue),
            client,
            previews: Arc::clone(&deps.previews),
            extractor: deps.extractor.clone(),
            provider: config.provider,
            model: config.model,
            prompt: config.prompt,
            reasoning_effort: config.reasoning_effort,
            bounds: deps.bounds,
            pricing: deps.pricing.clone(),
            // The Decision Model is independent of the extraction
            // provider (issue #722): an Ollama extraction with a hosted
            // decision model must score like any other combination.
            decision: decision_pass.clone(),
            vision,
        };
        deps.runtime
            .run_job_as(user_id.as_str(), worker_id, || {
                worker.process_with_cast(&job, worker_id, &bytes, &existing_season_cast)
            })
            .await
    } else {
        let client = match build_openai_client(
            config.provider,
            api_key,
            Duration::from_secs(deps.bounds.request_timeout_secs),
            deps.health.as_ref(),
        )
        .await
        {
            Ok(client) => client,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "failed to build LLM client; failing job"
                );
                deps.queue
                    .mark_failed(
                        job.id,
                        worker_id,
                        &error.to_string(),
                        Some(error.code().code),
                        false,
                        // A non-retryable failure has no next attempt, so the hint cannot apply:
                        // stating `None` is what marks the argument as inert.
                        None,
                    )
                    .await?;
                return Ok(false);
            }
        };
        // Issue #1013: the same vision pair the schedule path uses, for the
        // bounded structural-zoning pass. Resolution is best-effort here —
        // unlike the schedule path, a missing page transport cannot fail a
        // SCRIPT job, because the zoning pass is a fail-open helper and the
        // deterministic pass still segments the document.
        let primary_transport: Arc<dyn LlmClient> = Arc::clone(&client) as Arc<dyn LlmClient>;
        let vision = match resolve_schedule_vision(deps, &config, &primary_transport).await {
            Ok(vision) => vision,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "could not resolve the vision slot for the structural-zoning pass;                          the script is segmented deterministically (issue #1013)"
                );
                None
            }
        };
        let worker = ScriptImportWorker {
            chunks: deps.chunks.clone(),
            queue: Arc::clone(&deps.queue),
            client,
            previews: Arc::clone(&deps.previews),
            extractor: deps.extractor.clone(),
            provider: config.provider,
            model: config.model,
            prompt: config.prompt,
            reasoning_effort: config.reasoning_effort,
            bounds: deps.bounds,
            pricing: deps.pricing.clone(),
            decision: decision_pass.clone(),
            vision,
        };
        deps.runtime
            .run_job_as(user_id.as_str(), worker_id, || {
                worker.process_with_cast(&job, worker_id, &bytes, &existing_season_cast)
            })
            .await
    };

    handle_job_result(deps, result, worker_id, job.id).await?;
    // A processed job is never a stop signal.
    Ok(false)
}

/// One schedule-worker poll. See [`script_worker_tick`] for the rationale.
async fn schedule_worker_tick(
    deps: &WorkerDeps,
    worker_id: &str,
    shutdown: &mut ShutdownSignal,
) -> Result<bool, DomainError> {
    let Some((job, released)) = deps
        .queue
        .claim_next_kind_reconciling(worker_id, DocumentKind::Schedule)
        .await?
    else {
        // `true` = the loop must stop (signal set, or the channel closed).
        return Ok(idle_or_stop(shutdown, EMPTY_QUEUE_SLEEP).await);
    };

    if released.is_some() {
        info!(
            worker_id,
            job_id = %job.id.as_uuid(),
            "reclaimed orphaned schedule job"
        );
    }

    // Start a claim heartbeat before source loading (issue #214). A slow or
    // hung load of a large PDF must not outlive the claim lease: another
    // worker could otherwise reclaim the job while this one is still loading.
    // Mirrors the protection the existing `run_once_with_permit` workers apply
    // in `workers.rs`.
    let heartbeat = deps
        .queue
        .lease_window()
        .and_then(|lease| LeaseHeartbeat::start(Arc::clone(&deps.queue), job.id, worker_id, lease));

    let bytes = match deps.source.load(&job.source_handle).await {
        Ok(bytes) => bytes,
        Err(error) => {
            if let Some(heartbeat) = heartbeat {
                heartbeat.stop();
            }
            warn!(
                worker_id,
                job_id = %job.id.as_uuid(),
                %error,
                "failed to load schedule source; failing job"
            );
            super::workers::fail_payload_load(&*deps.queue, job.id, worker_id, &error).await?;
            return Ok(false);
        }
    };

    if claim_lost(heartbeat.as_ref()) {
        // Another worker owns the job now; every terminal write of ours would be
        // rejected, so stop before any further work.
        return Err(DomainError::conflict(format!(
            "AI import job {} was reclaimed while its source loaded",
            job.id.as_uuid()
        )));
    }
    if let Some(heartbeat) = heartbeat {
        heartbeat.stop();
    }

    let user_id = job.user_id.clone();
    let config = match resolve_config(&deps.config_repo, &user_id, DocumentKind::Schedule).await {
        Ok(config) => config,
        Err(error) => {
            warn!(
                worker_id,
                job_id = %job.id.as_uuid(),
                %error,
                "failed to resolve AI config; failing job"
            );
            deps.queue
                .mark_failed(
                    job.id,
                    worker_id,
                    &error.to_string(),
                    Some(error.code().code),
                    error.is_retryable(),
                    error.retry_after(),
                )
                .await?;
            return Ok(false);
        }
    };

    // Issue #871: the AUTHORITATIVE breaker check, on the pair this attempt
    // resolved (the claim predicate only ever saw the enqueue-time snapshot).
    // It also refreshes the snapshot so the next claim filters on the right
    // pair. An open verdict holds the job here — before the source load, the
    // chunking and the first paid call.
    if hold_if_breaker_open(deps, &job, worker_id, &config).await? {
        return Ok(false);
    }

    // Fetch the API key only for OpenAI-compatible providers. Ollama needs no
    // bearer token (its base URL is plain HTTP), so fetching one would issue
    // an unnecessary Vault request (issue #214).
    let api_key = match config.provider {
        LlmProvider::Ollama => String::new(),
        _ => match fetch_api_key(&*deps.credentials, &config).await {
            Ok(key) => key,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "failed to fetch AI credential; failing job"
                );
                deps.queue
                    .mark_failed(
                        job.id,
                        worker_id,
                        &error.to_string(),
                        Some(error.code().code),
                        error.is_retryable(),
                        error.retry_after(),
                    )
                    .await?;
                return Ok(false);
            }
        },
    };

    // Optional Decision Model scoring client (issue #722) — best-effort,
    // exactly like the script tick.
    let decision_pass = resolve_decision(
        deps.credentials.as_ref(),
        &config,
        job.id,
        Duration::from_secs(deps.bounds.request_timeout_secs),
    )
    .await;

    let result = if config.provider == LlmProvider::Ollama {
        let client = match build_ollama_client(
            Duration::from_secs(deps.bounds.request_timeout_secs),
            deps.health.as_ref(),
        ) {
            Ok(client) => client,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "failed to build Ollama client; failing job"
                );
                deps.queue
                    .mark_failed(
                        job.id,
                        worker_id,
                        &error.to_string(),
                        Some(error.code().code),
                        false,
                        // A non-retryable failure has no next attempt, so the hint cannot apply:
                        // stating `None` is what marks the argument as inert.
                        None,
                    )
                    .await?;
                return Ok(false);
            }
        };
        // Issue #1013: resolve the page-image pair before the worker is
        // built — but ONLY for a job that actually streams page images.
        // `resolve_schedule_vision` builds a client from a separate
        // credential, and a build failure is terminal for the job; asking
        // it about a native-CSV, plain-text or legacy-pdftotext job would
        // fail an import that never sends a page on a credential it never
        // uses (issue #1013 review). `None` is exactly the pre-#1013 shape
        // for a job without pages: the assistant pair carries the single
        // flat request.
        let primary_transport: Arc<dyn LlmClient> = Arc::clone(&client) as Arc<dyn LlmClient>;
        let vision = if super::workers::streams_page_images(job.source_format) {
            match resolve_schedule_vision(deps, &config, &primary_transport).await {
                Ok(vision) => vision,
                Err(error) => {
                    warn!(
                        worker_id,
                        job_id = %job.id.as_uuid(),
                        %error,
                        "failed to resolve the vision slot; failing job"
                    );
                    deps.queue
                        .mark_failed(
                            job.id,
                            worker_id,
                            &error.to_string(),
                            Some(error.code().code),
                            error.is_retryable(),
                            error.retry_after(),
                        )
                        .await?;
                    return Ok(false);
                }
            }
        } else {
            None
        };
        let worker = ScheduleImportWorker {
            queue: Arc::clone(&deps.queue),
            client,
            previews: Arc::clone(&deps.previews),
            extractor: deps.extractor.clone(),
            provider: config.provider,
            model: config.model,
            // CodeRabbit review, PR #967: the flat branch runs the flat
            // prompt contract; the page-image prompt stays with the vision
            // branch. `None` is impossible for schedule jobs (resolved in
            // `find_worker_config`), but the fallback keeps the wiring
            // total instead of panicking.
            flat_prompt: config
                .flat_prompt
                .clone()
                .unwrap_or_else(|| config.prompt.clone()),
            prompt: config.prompt,
            reasoning_effort: config.reasoning_effort,
            zdr_attested: config.zdr_attested,
            bounds: deps.bounds,
            pricing: deps.pricing.clone(),
            decision: decision_pass.clone(),
            vision,
        };
        deps.runtime
            .run_job_as(user_id.as_str(), worker_id, || {
                worker.process(&job, worker_id, &bytes)
            })
            .await
    } else {
        let client = match build_openai_client(
            config.provider,
            api_key,
            Duration::from_secs(deps.bounds.request_timeout_secs),
            deps.health.as_ref(),
        )
        .await
        {
            Ok(client) => client,
            Err(error) => {
                warn!(
                    worker_id,
                    job_id = %job.id.as_uuid(),
                    %error,
                    "failed to build LLM client; failing job"
                );
                deps.queue
                    .mark_failed(
                        job.id,
                        worker_id,
                        &error.to_string(),
                        Some(error.code().code),
                        false,
                        // A non-retryable failure has no next attempt, so the hint cannot apply:
                        // stating `None` is what marks the argument as inert.
                        None,
                    )
                    .await?;
                return Ok(false);
            }
        };
        // Issue #1013: resolve the page-image pair before the worker is
        // built — but ONLY for a job that actually streams page images.
        // `resolve_schedule_vision` builds a client from a separate
        // credential, and a build failure is terminal for the job; asking
        // it about a native-CSV, plain-text or legacy-pdftotext job would
        // fail an import that never sends a page on a credential it never
        // uses (issue #1013 review). `None` is exactly the pre-#1013 shape
        // for a job without pages: the assistant pair carries the single
        // flat request.
        let primary_transport: Arc<dyn LlmClient> = Arc::clone(&client) as Arc<dyn LlmClient>;
        let vision = if super::workers::streams_page_images(job.source_format) {
            match resolve_schedule_vision(deps, &config, &primary_transport).await {
                Ok(vision) => vision,
                Err(error) => {
                    warn!(
                        worker_id,
                        job_id = %job.id.as_uuid(),
                        %error,
                        "failed to resolve the vision slot; failing job"
                    );
                    deps.queue
                        .mark_failed(
                            job.id,
                            worker_id,
                            &error.to_string(),
                            Some(error.code().code),
                            error.is_retryable(),
                            error.retry_after(),
                        )
                        .await?;
                    return Ok(false);
                }
            }
        } else {
            None
        };
        let worker = ScheduleImportWorker {
            queue: Arc::clone(&deps.queue),
            client,
            previews: Arc::clone(&deps.previews),
            extractor: deps.extractor.clone(),
            provider: config.provider,
            model: config.model,
            // CodeRabbit review, PR #967: the flat branch runs the flat
            // prompt contract; the page-image prompt stays with the vision
            // branch. `None` is impossible for schedule jobs (resolved in
            // `find_worker_config`), but the fallback keeps the wiring
            // total instead of panicking.
            flat_prompt: config
                .flat_prompt
                .clone()
                .unwrap_or_else(|| config.prompt.clone()),
            prompt: config.prompt,
            reasoning_effort: config.reasoning_effort,
            zdr_attested: config.zdr_attested,
            bounds: deps.bounds,
            pricing: deps.pricing.clone(),
            decision: decision_pass.clone(),
            vision,
        };
        deps.runtime
            .run_job_as(user_id.as_str(), worker_id, || {
                worker.process(&job, worker_id, &bytes)
            })
            .await
    };

    handle_job_result(deps, result, worker_id, job.id).await?;
    // A processed job is never a stop signal.
    Ok(false)
}

/// Handle the result of a job run under a concurrency permit.
///
/// `Ok(None)` means the ceiling was saturated — hand the claim back so the job
/// is runnable immediately and is not charged a retry. Shared by both worker
/// ticks, which otherwise duplicate this block (issue #214).
///
/// `Err(error)` is classified at this edge (issue #222): transient
/// (`ServiceUnavailable`) and reclamation-related (`Conflict`) errors keep the
/// retryable path — the worker backs off and the lease lapses, or the new
/// owner finishes the job. Permanent errors fail the job terminally via
/// `mark_failed(..., retryable = false)` so it does not sit `running` for the
/// whole lease window.
async fn handle_job_result(
    deps: &WorkerDeps,
    result: Result<Option<String>, DomainError>,
    worker_id: &str,
    job_id: AiImportJobId,
) -> Result<(), DomainError> {
    finalize_job_result(&*deps.queue, result, worker_id, job_id).await
}

/// Whether a processing error is permanent, i.e. must terminate the job now
/// rather than leave it `running` until the claim lease lapses (issue #222).
///
/// * `ServiceUnavailable` is transient — the dependency may recover, keep the
///   retryable path.
/// * `Conflict` is *not* permanent: it surfaces either a lost claim (the new
///   owner is already redoing the work) or a lost concurrency permit (capacity
///   was reclaimed; the job must be retried, not dead-lettered).
/// * Every other variant (`ValidationError`, `NotFound`, `VersionConflict`)
///   cannot be fixed by retrying — a rejected API key, a base-URL redirect
///   policy rejection or a malformed prompt will fail identically on the next
///   attempt.
fn is_permanent_processing_error(error: &DomainError) -> bool {
    !matches!(
        error,
        DomainError::ServiceUnavailable { .. } | DomainError::Conflict { .. }
    )
}

/// Queue-agnostic core of [`handle_job_result`], generic over the queue so the
/// classification can be unit-tested against a fake queue.
async fn finalize_job_result<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    result: Result<Option<String>, DomainError>,
    worker_id: &str,
    job_id: AiImportJobId,
) -> Result<(), DomainError> {
    match result {
        Ok(Some(_)) => Ok(()),
        Ok(None) => {
            warn!(
                worker_id,
                job_id = %job_id.as_uuid(),
                "AI import capacity saturated; returning the claim unrun"
            );
            if let Err(error) = queue.release_claim(job_id, worker_id).await {
                warn!(
                    worker_id,
                    job_id = %job_id.as_uuid(),
                    %error,
                    "failed to release claim"
                );
            }
            Ok(())
        }
        Err(error) if is_permanent_processing_error(&error) => {
            warn!(
                worker_id,
                job_id = %job_id.as_uuid(),
                %error,
                "permanently failing AI import job"
            );
            match queue
                .mark_failed(
                    job_id,
                    worker_id,
                    &error.to_string(),
                    Some(error.code().code),
                    false,
                    // A non-retryable failure has no next attempt, so the hint cannot apply:
                    // stating `None` is what marks the argument as inert.
                    None,
                )
                .await
            {
                Ok(()) => Ok(()),
                // `mark_failed` is owner-fenced: a `Conflict` means the job was
                // already terminalized (e.g. by the worker's own internal
                // `fail` helper) or was reclaimed by another worker. Both mean
                // there is nothing left to write — move on instead of backing
                // off.
                Err(DomainError::Conflict { .. }) => Ok(()),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use breakdown_core::ai::{
        AiImportEnqueueRequest, AiImportEnqueueResult, AiImportJob, AiImportJobId, AiImportQueue,
        DocumentKind, Telemetry,
    };
    use breakdown_core::error::DomainError;
    use uuid::Uuid;

    use super::finalize_job_result;

    /// One `mark_failed` call as the fake observed it: the job, the narrative,
    /// the stable code, whether it is retryable, and the provider's wait hint
    /// (issue #926).
    type RecordedFailure = (
        AiImportJobId,
        String,
        Option<String>,
        bool,
        Option<std::time::Duration>,
    );

    #[derive(Default)]
    struct RecordingState {
        mark_failed_calls: Vec<RecordedFailure>,
        mark_failed_result: Option<DomainError>,
        released: Vec<AiImportJobId>,
    }

    #[derive(Clone, Default)]
    struct RecordingQueue {
        state: Arc<Mutex<RecordingState>>,
    }

    #[async_trait]
    impl AiImportQueue for RecordingQueue {
        async fn enqueue(
            &self,
            _request: AiImportEnqueueRequest,
        ) -> Result<AiImportEnqueueResult, DomainError> {
            unimplemented!()
        }
        async fn claim_next(&self, _worker_id: &str) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!()
        }
        async fn claim_next_kind(
            &self,
            _worker_id: &str,
            _kind: DocumentKind,
        ) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!()
        }
        async fn get(&self, _id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError> {
            unimplemented!()
        }
        async fn mark_running(
            &self,
            _id: AiImportJobId,
            _worker_id: &str,
        ) -> Result<(), DomainError> {
            unimplemented!()
        }
        async fn mark_succeeded(
            &self,
            _id: AiImportJobId,
            _worker_id: &str,
            _preview_handle: &str,
        ) -> Result<(), DomainError> {
            unimplemented!()
        }
        async fn mark_failed(
            &self,
            id: AiImportJobId,
            _worker_id: &str,
            error_summary: &str,
            error_code: Option<&str>,
            retryable: bool,
            retry_after: Option<std::time::Duration>,
        ) -> Result<(), DomainError> {
            let mut state = self.state.lock().unwrap();
            if let Some(error) = state.mark_failed_result.take() {
                return Err(error);
            }
            // Record the code AND the hint: the worker-to-queue call is what the
            // database test cannot cover (it supplies literals).
            state.mark_failed_calls.push((
                id,
                error_summary.to_owned(),
                error_code.map(str::to_owned),
                retryable,
                retry_after,
            ));
            Ok(())
        }
        async fn release_claim(
            &self,
            id: AiImportJobId,
            _worker_id: &str,
        ) -> Result<(), DomainError> {
            self.state.lock().unwrap().released.push(id);
            Ok(())
        }
        async fn record_worker_telemetry(
            &self,
            _id: AiImportJobId,
            _worker_id: &str,
            _telemetry: Telemetry,
        ) -> Result<(), DomainError> {
            unimplemented!()
        }
        async fn record_telemetry(
            &self,
            _id: AiImportJobId,
            _telemetry: Telemetry,
        ) -> Result<(), DomainError> {
            unimplemented!()
        }
    }

    fn job_id() -> AiImportJobId {
        AiImportJobId(Uuid::now_v7())
    }

    /// Issue #222: a permanent processing error (here: a rejected API key)
    /// must be terminalized via `mark_failed(..., retryable = false)` so the
    /// job does not stay `running` until its lease lapses.
    #[tokio::test]
    async fn permanent_error_is_marked_failed_non_retryable() {
        let queue = RecordingQueue::default();
        let id = job_id();
        let result = finalize_job_result(
            &queue,
            Err(DomainError::validation("rejected API key")),
            "test-worker",
            id,
        )
        .await;
        assert!(result.is_ok(), "a terminalized job is not a loop failure");
        let state = queue.state.lock().unwrap();
        assert_eq!(state.mark_failed_calls.len(), 1);
        let (failed_id, summary, code, retryable, hint) = &state.mark_failed_calls[0];
        assert_eq!(*failed_id, id);
        assert!(summary.contains("rejected API key"));
        assert_eq!(
            code.as_deref(),
            Some("domain.validation"),
            "the worker must forward the error's registry code"
        );
        assert!(!*retryable, "permanent errors must be non-retryable");
        assert_eq!(
            *hint, None,
            "a permanent rejection carries no server hint (issue #926)"
        );
    }

    /// Issue #222: a transient error stays on the retryable path — the error
    /// propagates so the loop backs off, and no terminal write happens.
    #[tokio::test]
    async fn transient_error_stays_on_the_retryable_path() {
        let queue = RecordingQueue::default();
        let id = job_id();
        let result = finalize_job_result(
            &queue,
            Err(DomainError::service_unavailable("provider 503")),
            "test-worker",
            id,
        )
        .await;
        assert!(matches!(
            result,
            Err(DomainError::ServiceUnavailable { .. })
        ));
        let state = queue.state.lock().unwrap();
        assert!(
            state.mark_failed_calls.is_empty(),
            "transient errors must not be terminalized"
        );
    }

    /// Issue #222: a Conflict surfaces a lost claim (the new owner is already
    /// redoing the work) or a lost concurrency permit (capacity was reclaimed)
    /// — either way the job must not be dead-lettered by this worker.
    #[tokio::test]
    async fn conflict_error_is_not_terminalized() {
        let queue = RecordingQueue::default();
        let id = job_id();
        let result = finalize_job_result(
            &queue,
            Err(DomainError::conflict("claim lost mid-processing")),
            "test-worker",
            id,
        )
        .await;
        assert!(matches!(result, Err(DomainError::Conflict { .. })));
        let state = queue.state.lock().unwrap();
        assert!(state.mark_failed_calls.is_empty());
    }

    /// The worker's own internal `fail` helper (script worker) may already
    /// have terminalized the job; the owner-fenced second mark then returns
    /// `Conflict`, which must be absorbed — not propagated as a loop failure.
    #[tokio::test]
    async fn already_terminal_job_is_not_rewritten() {
        let queue = RecordingQueue {
            state: Arc::new(Mutex::new(RecordingState {
                mark_failed_result: Some(DomainError::conflict("worker no longer holds the claim")),
                ..RecordingState::default()
            })),
        };
        let id = job_id();
        let result = finalize_job_result(
            &queue,
            Err(DomainError::validation("permanent")),
            "test-worker",
            id,
        )
        .await;
        assert!(result.is_ok(), "an absorbed mark_failed Conflict is Ok");
    }

    /// `Ok(None)` (capacity saturated) hands the claim back unrun and charges
    /// no retry.
    #[tokio::test]
    async fn saturated_capacity_releases_the_claim() {
        let queue = RecordingQueue::default();
        let id = job_id();
        let result = finalize_job_result(&queue, Ok(None), "test-worker", id).await;
        assert!(result.is_ok());
        let state = queue.state.lock().unwrap();
        assert_eq!(state.released, vec![id]);
        assert!(state.mark_failed_calls.is_empty());
    }

    /// A successful run is a no-op at the edge: the worker already wrote the
    /// terminal state itself.
    #[tokio::test]
    async fn success_is_returned_without_writes() {
        let queue = RecordingQueue::default();
        let id = job_id();
        let result = finalize_job_result(
            &queue,
            Ok(Some("preview-handle".to_owned())),
            "test-worker",
            id,
        )
        .await;
        assert!(result.is_ok());
        let state = queue.state.lock().unwrap();
        assert!(state.mark_failed_calls.is_empty());
        assert!(state.released.is_empty());
    }
}

#[cfg(test)]
mod idle_or_stop_tests {
    use super::{attempt_breaker_pair, idle_or_stop, shutdown_signal, stop_requested};
    use breakdown_core::ai::{DocumentKind, LlmProvider, SourceFormat};
    use std::time::Duration;
    use uuid::Uuid;

    /// CodeRabbit review, PR #1060: a CLOSED channel (every sender gone — a
    /// `BootedApp` dropped without `shutdown()`, or a boot that failed after the
    /// workers started) used to cancel the sleep arm, so the loop went straight
    /// back to claiming and polling with no idle delay. It has to mean "stop"
    /// like a set signal does.
    #[tokio::test]
    async fn a_closed_channel_stops_the_loop() {
        let (tx, mut rx) = shutdown_signal();
        drop(tx);
        assert!(
            idle_or_stop(&mut rx, Duration::from_secs(30)).await,
            "a closed channel can never signal `true` again, so it must stop"
        );
    }

    #[tokio::test]
    async fn a_set_signal_stops_the_loop() {
        let (tx, mut rx) = shutdown_signal();
        tx.send(true).expect("the receiver is alive");
        assert!(idle_or_stop(&mut rx, Duration::from_secs(30)).await);
    }

    /// The check that runs before every claim: with a NON-EMPTY queue a worker
    /// never reaches `idle_or_stop`, so the stop has to be visible here.
    #[tokio::test]
    async fn a_closed_channel_is_seen_before_the_next_claim() {
        let (tx, rx) = shutdown_signal();
        assert!(!stop_requested(&rx), "an open, unset channel keeps working");
        drop(tx);
        assert!(
            stop_requested(&rx),
            "a closed channel must stop the loop even while work is available"
        );
    }

    /// Virtual time: the assertion is about the delay being *awaited*, not about
    /// how long the machine takes. A busy spin returns with ~0 elapsed virtual
    /// time, so the check still fails if the wait is dropped.
    #[tokio::test(start_paused = true)]
    async fn an_idle_wait_returns_after_the_delay_without_a_signal() {
        let (_tx, mut rx) = shutdown_signal();
        let started = tokio::time::Instant::now();
        let idle = Duration::from_secs(3600);
        assert!(
            !idle_or_stop(&mut rx, idle).await,
            "no signal means keep looping"
        );
        assert!(
            started.elapsed() >= idle,
            "the idle delay is awaited, not skipped: elapsed {:?}",
            started.elapsed()
        );
    }

    /// Issue #1190: a page-streamed PDF schedule is gated on the Vision pair, so
    /// the attempt stamp/hold check must name it — a job stamped with the
    /// assistant pair could never hold the Vision pair's `half_open` trial token.
    #[test]
    fn the_attempt_breaker_pair_is_the_vision_slot_for_page_streamed_schedule_pdfs() {
        use crate::queries::ai_config::{AiWorkerConfig, AiWorkerVisionConfig};

        let config = AiWorkerConfig {
            config_id: Uuid::now_v7(),
            provider: LlmProvider::Neuralwatt,
            model: "assistant".to_owned(),
            prompt: String::new(),
            vault_key_id: "settings-a".to_owned(),
            flat_prompt: None,
            reasoning_effort: breakdown_core::ai::ReasoningEffortChoice::Auto,
            decision: None,
            zdr_attested: false,
            vision: Some(AiWorkerVisionConfig {
                provider: LlmProvider::Ovhcloud,
                model: "vision".to_owned(),
                vault_key_id: "settings-v".to_owned(),
                zdr_attested: false,
            }),
        };
        assert_eq!(
            attempt_breaker_pair(DocumentKind::Schedule, SourceFormat::Pdf, &config),
            (LlmProvider::Ovhcloud, "vision"),
            "a streaming PDF schedule uses the Vision pair"
        );
        assert_eq!(
            attempt_breaker_pair(DocumentKind::Schedule, SourceFormat::Csv, &config),
            (LlmProvider::Neuralwatt, "assistant"),
            "the native CSV path uses the assistant pair"
        );
        assert_eq!(
            attempt_breaker_pair(DocumentKind::Script, SourceFormat::Pdf, &config),
            (LlmProvider::Neuralwatt, "assistant"),
            "a script's extraction stays on the assistant pair; its zoning pass is optional"
        );
    }
}
