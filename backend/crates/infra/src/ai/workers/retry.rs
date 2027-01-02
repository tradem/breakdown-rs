// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::heartbeat::LeaseHeartbeat;
use crate::ai::provider_health::breaker_open_error;
use crate::ai::workers::provider_gate::ProviderGate;
use crate::ai::workers::usage::orphaned_usage;
use crate::photo::sagas::is_transient;
use crate::retry::{effective_in_attempt_delay, retry_hint_of};
use anyhow::Error as AnyhowError;
use async_trait::async_trait;
use breakdown_core::ai::{
    AiImportJobId, AiImportQueue, ClaimGuard, GuardedCallError, HoldEvidence, LlmCallUsage,
    LlmChatRequest, LlmClient, LlmVisionRequest, ScriptContext, ShootingSchedule,
};
use breakdown_core::error::DomainError;
use std::future::Future;
use std::time::Duration;

/// Refuse further billable work when this worker no longer holds the claim
/// (issue #970 round 14, CodeRabbit review PR #967; issue #1188).
///
/// Every paid call is preceded by this check: a worker whose lease lapsed has
/// no right to spend the user's money on work the new owner is already redoing,
/// and the ledger fence would only reject the write *after* the request.
///
/// Since issue #1188 the guard reads the **job row**, not only the local flag.
/// The heartbeat task learns about a lost claim on its next renewal tick, so the
/// flag can stay `false` for up to one renewal interval (300 s at the default
/// 900 s lease) after the lease expired and another worker reclaimed the row —
/// the window the protocol model of issue #1178 falsified P1/P2 in. The flag is
/// asked first because it is free and already decisive when set; the owner-fenced
/// read ([`AiImportQueue::claim_is_held`]) is the authority, so the window ends
/// at the first guard check after the reclaim. Since issue #1202 the row read
/// also compares the lease deadline (`lease_expires_at > now()`), so an expired
/// lease refuses its old owner even before another worker reclaims the row.
/// Since issue #1205 the guarded LLM clients await this same guard again after
/// their per-request breaker read and immediately before the HTTP request; that
/// last read is what the protocol model fuses with the call start (P1).
///
/// A missing heartbeat (`None`) is the no-lease (in-memory/test) configuration,
/// never a lost claim; the row read still runs and answers `Ok(true)` for a
/// queue without a lease (the port's default).
///
/// A failed read is propagated as the read error it is, never as a lost claim:
/// see [`CallFailure::guard_failed`].
pub(in crate::ai::workers) async fn ensure_claim_holds<Q>(
    queue: &Q,
    heartbeat: Option<&LeaseHeartbeat>,
    id: AiImportJobId,
    worker_id: &str,
) -> Result<(), DomainError>
where
    Q: AiImportQueue + ?Sized,
{
    if crate::ai::heartbeat::claim_lost(heartbeat) {
        return Err(claim_lost_error(id, worker_id));
    }
    if !queue.claim_is_held(id, worker_id).await? {
        tracing::warn!(
            job_id = %id.as_uuid(),
            worker_id,
            "AI import worker no longer owns the job row; refusing further paid work"
        );
        return Err(claim_lost_error(id, worker_id));
    }
    Ok(())
}

/// The job was reclaimed by another worker while this one was still working.
/// Surfaced as a `Conflict` so the caller abandons the job instead of retrying
/// — the new owner is already redoing the work.
pub(in crate::ai::workers) fn claim_lost_error(id: AiImportJobId, worker_id: &str) -> DomainError {
    DomainError::conflict(format!(
        "worker {worker_id} lost its claim on AI import job {} mid-processing",
        id.as_uuid()
    ))
}

/// Whether an error is the **provider's** failure rather than a generic
/// transient one (issue #871, D-A1).
///
/// `is_transient` matches every `ServiceUnavailable`, which includes the mapping
/// DB, payload storage and the pricing read model. Only the provider's own code
/// may move the breaker counter: a storage hiccup says nothing about the
/// endpoint, and counting it would let one dependency outage hold every job of a
/// perfectly healthy provider.
pub(in crate::ai::workers) fn is_provider_failure(error: &AnyhowError) -> bool {
    error.downcast_ref::<DomainError>().is_some_and(|domain| {
        domain.code().code == crate::ai::provider_watch::PROVIDER_UNAVAILABLE_CODE
    })
}

/// In-attempt backoff: the shared exponential formula (issue #925) at the
/// base every provider site uses, capped at the analytic bound the permit
/// accounting multiplies with (issue #871, `core::ai::MAX_ATTEMPT_BACKOFF_SECS`).
pub(in crate::ai::workers) const ATTEMPT_BACKOFF: crate::retry::Backoff =
    crate::retry::Backoff::EqualJitter {
        base: crate::retry::BACKOFF_BASE,
        max: Duration::from_secs(breakdown_core::ai::MAX_ATTEMPT_BACKOFF_SECS),
    };

/// A paid call's failure **plus** the evidence a hold must persist
/// (issue #942 W2).
///
/// Why a second field instead of a richer `DomainError`: the breaker refusal is
/// a synthetic `DomainError::Conflict` sentinel that deliberately discards the
/// real failure (nothing may charge a retry for a call that never ran), and
/// `retry_chat`/`retry_schedule` downcast the anyhow chain back to a
/// `DomainError`. Before #942 the evidence therefore vanished exactly where it
/// was needed: `mark_held` persisted only the problem *code*, so a held job
/// could not distinguish a client timeout from an HTTP status from a bounded
/// provider body. Carrying it beside the error keeps the sentinel's semantics
/// intact (the classification the retry loop acts on is unchanged) while the
/// hold site can still hand the operator the narrative.
#[derive(Debug)]
pub(in crate::ai::workers) struct CallFailure {
    /// What the retry loop acted on — the sentinel, or the real failure.
    pub(in crate::ai::workers) error: DomainError,
    /// The bounded narrative of the failure that fired, when there was one.
    /// `None` when no paid call was started at all (the breaker was already
    /// open), where `mark_held` synthesizes its own reason. Boxed: the `Err`
    /// variant must stay below the `result_large_err` threshold.
    pub(in crate::ai::workers) evidence: Option<Box<HoldEvidence>>,
    /// The paid requests COMPLETED before the failure (issue #970, CodeRabbit
    /// review PR #967), one entry per request: a hold must persist them, so a
    /// re-drive resumes the accounting instead of losing them, and the #794
    /// energy cap stays per request. `None` when the failure carries no
    /// completed-call usage. A boxed SLICE (not `Box<Vec<_>>`, clippy
    /// `box_collection`): 16 bytes, so the `Err` variant stays below the
    /// `result_large_err` threshold.
    pub(in crate::ai::workers) usage: Option<Vec<LlmCallUsage>>,
    /// Whether the loop stopped because this worker no longer holds the job
    /// (issue #1092).
    ///
    /// A claim loss is neither a provider failure nor a hold: the job belongs to
    /// a new owner who is already redoing the work, so the call sites must
    /// abandon it without a `fail` or a `hold` write. `fail` would charge the
    /// re-drive a retry for a job it never lost, and both writes are refused by
    /// the ledger fence anyway (`ensure_claim_owned`) — but only *after* the
    /// request, which is exactly what the guard prevents.
    ///
    /// `usage` can still ride along (issue #1202 review): a completed paid
    /// response must be forwarded to accounting before the job is abandoned.
    /// The ledger append is owner-fenced, so an expired-but-unreclaimed row
    /// accepts it and a reclaimed row parks it in the durable spool for the new
    /// owner's next attempt to drain.
    pub(in crate::ai::workers) claim_lost: bool,
}

impl From<DomainError> for CallFailure {
    fn from(error: DomainError) -> Self {
        Self {
            error,
            evidence: None,
            usage: None,
            claim_lost: false,
        }
    }
}

impl CallFailure {
    /// The loop's own verdict that the claim is gone (issue #1092).
    ///
    /// Completed requests that were already billed still ride along (issue
    /// #1202 review): the callers record them before abandoning. An expired
    /// lease that still names this worker can append to its own row; if another
    /// worker already reclaimed the row the append is fence-rejected and the
    /// durable usage spool keeps the entry for the new owner's next attempt.
    pub(in crate::ai::workers) fn claim_lost(
        error: DomainError,
        usage: Option<Vec<LlmCallUsage>>,
    ) -> Self {
        Self {
            error,
            evidence: None,
            usage,
            claim_lost: true,
        }
    }

    /// A failed claim-guard check (issue #1188).
    ///
    /// A `Conflict` is the guard's own verdict that the claim is gone, so it is
    /// a claim loss; a failed ownership read stays a plain failure. In both
    /// cases the requests this invocation already billed (`billed`) ride along
    /// so the caller can forward them to accounting before abandoning or
    /// failing the job (issue #1202 review). `DomainError::Conflict` cannot hold
    /// usage itself, which is why the guarded clients carry it separately and
    /// this function takes it as a parameter.
    pub(in crate::ai::workers) fn guard_failed(
        error: DomainError,
        billed: &[LlmCallUsage],
    ) -> Self {
        let usage = if billed.is_empty() {
            None
        } else {
            Some(billed.to_vec())
        };
        if matches!(error, DomainError::Conflict { .. }) {
            return Self::claim_lost(error, usage);
        }
        Self {
            error,
            evidence: None,
            usage,
            claim_lost: false,
        }
    }
}

/// The bounded evidence of one failed provider call (issue #942 W2).
///
/// The summary is `DomainError::to_string()`, whose provider detail the
/// classifier already caps at 400 characters; the extra clamp here is the
/// belt-and-braces bound so no call site can persist an unbounded body.
pub(in crate::ai::workers) fn hold_evidence(error: &AnyhowError) -> HoldEvidence {
    let code = error
        .downcast_ref::<DomainError>()
        .map(|domain| domain.code().code.to_string());
    let mut summary = error.to_string();
    if summary.chars().count() > MAX_HOLD_SUMMARY_CHARS {
        summary = summary.chars().take(MAX_HOLD_SUMMARY_CHARS).collect();
    }
    HoldEvidence { summary, code }
}

/// Bound on the persisted hold narrative (issue #942 W2).
///
/// `mark_failed` uses the same order of magnitude (`LEFT(…, 1000)` in the
/// column, a 400-character provider detail in the classifier); this constant
/// keeps a pathological error chain from bloating the attempt row.
pub(in crate::ai::workers) const MAX_HOLD_SUMMARY_CHARS: usize = 1000;

/// The production ownership guard: the local heartbeat flag **and** an
/// owner-fenced, lease-fenced read of the job row (issues #1188, #1202).
///
/// The flag alone cannot answer the question. It is set by the heartbeat task on
/// its next renewal tick, so an old owner whose lease lapsed keeps `false` for up
/// to one renewal interval — the precise window issue #1178's protocol model
/// found (properties P1, P2, P7), in which a reclaiming worker owns the row while
/// the old owner still starts paid calls. The row read closes it; the flag stays
/// the cheap first half of the answer. Since issue #1202 the row read also
/// compares `lease_expires_at`, so an expired lease refuses its old owner at the
/// guard even before another worker reclaims the row.
///
/// The trait itself lives in `core` (`breakdown_core::ai::ClaimGuard`) because
/// the production `LlmClient` implementations await it immediately before every
/// billable HTTP request (issue #1205). The blanket `Fn` impl there still lets a
/// plain `Fn() -> Result<(), DomainError>` be a guard, which is what the tests
/// that answer from an `AtomicBool` use.
pub(in crate::ai::workers) struct JobClaimGuard<'a, Q: AiImportQueue + ?Sized> {
    pub(in crate::ai::workers) queue: &'a Q,
    pub(in crate::ai::workers) heartbeat: Option<&'a LeaseHeartbeat>,
    pub(in crate::ai::workers) job_id: AiImportJobId,
    pub(in crate::ai::workers) worker_id: &'a str,
}

#[async_trait]
impl<Q: AiImportQueue + ?Sized> ClaimGuard for JobClaimGuard<'_, Q> {
    async fn holds(&self) -> Result<(), DomainError> {
        ensure_claim_holds(self.queue, self.heartbeat, self.job_id, self.worker_id).await
    }
}

/// The optional guard a retry loop consults between its tries.
pub(in crate::ai::workers) type ClaimHook<'a> = Option<&'a dyn ClaimGuard>;

/// A refusal from the pre-send ownership guard inside a guarded LLM client call
/// (issue #1205).
///
/// Wrapped as its own error type so `retry_bounded` routes it through
/// [`CallFailure::guard_failed`] — claim lost or failed ownership read, never a
/// provider failure and never an in-attempt provider retry.
#[derive(Debug)]
struct GuardRefusal {
    error: DomainError,
    /// The requests already billed before the guard refused (issue #1202
    /// review). Kept separately because a `Conflict` cannot carry usage.
    usage: Box<[LlmCallUsage]>,
}

impl std::fmt::Display for GuardRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, formatter)
    }
}

impl std::error::Error for GuardRefusal {}

/// Map a guarded LLM client's error onto `anyhow` for [`retry_bounded`].
fn guarded_call_error(error: GuardedCallError) -> AnyhowError {
    match error {
        GuardedCallError::Guard { error, usage } => AnyhowError::new(GuardRefusal { error, usage }),
        GuardedCallError::Provider(domain) => AnyhowError::new(domain),
    }
}

/// Retry a transient LLM provider failure at most `max_retries` times with
/// backoff, then return the last error. The shared saga retry helper loops
/// forever on transient errors; a provider outage must not retry without bound
/// (unbounded cost, and the concurrency permit is held for the whole outage).
///
/// Since issue #871 the loop also consults the provider breaker at the **top of
/// every iteration** (the first attempt included) and again before each backoff
/// sleep. Checking only before the sleep is not enough: another worker can open
/// the breaker *during* that sleep, and the loop would then still call. An open
/// breaker costs neither a call nor a delay — it short-circuits with
/// [`breaker_open_error`], which the chunk loop turns into a hold (D-A5).
///
/// Since issue #1092 the loop also consults the caller's **claim guard** at the
/// same two points, and for the same reason the breaker is checked twice: a
/// worker whose lease lapsed while it slept must not start another paid request.
/// The claim is a different fact from the breaker (a different table, and one
/// that can flip while the process is still running), so `gate.admits()` cannot
/// answer it — and the ledger fence (`ensure_claim_owned`) only refuses the
/// *write*, i.e. after the provider has been paid. Because `gate.admits()` is an
/// await of its own (a breaker read against PostgreSQL), the guard is asked a
/// **third** time after it admits and before the client call (CodeRabbit review
/// PR #1103); since issue #1205 the guarded client methods ask it once more
/// after their own per-request breaker read and immediately before the billable
/// send, with no `await` in between. A lost claim is therefore reported as
/// [`CallFailure::claim_lost`],
/// never as a retryable provider failure: the loop stops at once, and the call
/// sites abandon the job instead of holding or failing it.
pub(in crate::ai::workers) async fn retry_bounded<F, Fut, T>(
    mut op: F,
    max_retries: usize,
    gate: &ProviderGate<'_, impl AiImportQueue + ?Sized>,
    // Issue #1092: the pre-call ownership guard, checked at the top of every
    // iteration, again after the awaited breaker read and again before each
    // backoff sleep; the guarded clients re-check it immediately before the send
    // (issue #1205). `None` is the no-lease
    // (in-memory/test) configuration, never a lost claim. A plain `Fn` rather
    // than a state object: the guard is a *question about now*, and a closure
    // keeps the answer where it is owned (`ensure_claim_holds` over the
    // heartbeat), while a test can answer it from an `AtomicBool` without a
    // clock. `Sync` because the future this loop returns crosses a spawn.
    claim: ClaimHook<'_>,
    // Issue #970 (CodeRabbit review PR #967 round 9): the caller-owned sink
    // for the requests billed by FAILED attempts. The successful attempt's
    // ledger travels in `Ok`; the failed attempts' requests would otherwise be
    // dropped exactly when a later attempt succeeds — so the caller merges the
    // sink into the outcome's ledger. Per request, never one running total
    // (round 13): the #794 energy cap is applied per request.
    billed: &mut Vec<LlmCallUsage>,
) -> Result<T, CallFailure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, AnyhowError>>,
{
    // Issue #942 W1: a trial run is a single request. Read once, before the
    // first call, so the decision cannot change mid-loop.
    let max_retries = gate.attempt_retries(max_retries);
    let mut attempt: usize = 0;
    // Issue #942 W2: the last REAL failure, captured before any breaker refusal
    // replaces it with the sentinel. Diagnostic only — it never changes which
    // retry the loop grants.
    let mut evidence: Option<Box<HoldEvidence>> = None;
    // Issue #970 (CodeRabbit review PR #967): the requests billed by the
    // attempts' COMPLETED responses, collected across iterations into the
    // caller's sink — every sentinel this loop returns carries them, so a hold
    // persists them and a re-drive resumes the accounting.
    let carried_usage = &mut *billed;
    loop {
        // Issue #1092: the claim is the cheapest and most fundamental question
        // of the two, and it is asked first: a worker that lost the job has no
        // right to spend anything, whatever the breaker says.
        if let Some(claim) = claim
            && let Err(error) = claim.holds().await
        {
            return Err(CallFailure::guard_failed(error, carried_usage.as_slice()));
        }
        if !gate.admits().await {
            return Err(CallFailure {
                error: breaker_open_error(),
                evidence: evidence.take(),
                usage: Some(carried_usage.clone()),
                claim_lost: false,
            });
        }
        // Issue #1092 (CodeRabbit review PR #1103): ask again, because
        // `gate.admits()` is itself an await — a breaker read against
        // PostgreSQL, long enough for another worker to reclaim the job row;
        // the client's own pre-flight check inspects provider health, never job
        // ownership. This is the LAST point at which a lost claim still costs
        // nothing, so it is checked here, immediately before the request.
        if let Some(claim) = claim
            && let Err(error) = claim.holds().await
        {
            return Err(CallFailure::guard_failed(error, carried_usage.as_slice()));
        }
        match op().await {
            Ok(value) => {
                // Issue #871 (D-A3): a successful paid call resets the pair's
                // failure counter and may close a half-open breaker.
                gate.record_success().await;
                return Ok(value);
            }
            Err(error) => {
                // Issue #1205: a refusal from the LAST ownership guard (the one
                // the client awaited immediately before the billable send) is
                // handled exactly like the pre-op guard: a lost claim abandons,
                // a failed read fails the job with the read error, and neither
                // reaches the provider-failure or breaker path.
                let error = match error.downcast::<GuardRefusal>() {
                    Ok(GuardRefusal {
                        error: domain,
                        usage,
                    }) => {
                        // Issue #1202 review: the in-client guard carries the
                        // usage of the responses already billed separately from
                        // its `Conflict`, so it survives and reaches accounting.
                        carried_usage.extend_from_slice(&usage);
                        return Err(CallFailure::guard_failed(domain, carried_usage.as_slice()));
                    }
                    Err(error) => error,
                };
                // Record EVERY retryable provider failure, including the one that
                // exhausts the budget — recording only inside the retry arm made
                // the last failure of every chunk invisible, and a deployment with
                // `AI_IMPORT_MAX_ATTEMPT_RETRIES=0` recorded nothing at all, so the
                // breaker could never open from real traffic (issue #871 review).
                //
                // The classifier is the provider CODE, not `is_transient`: the
                // latter also matches the mapping DB, payload storage and the
                // pricing read model, and those say nothing about the endpoint
                // (D-A1 — counting them would let a storage hiccup open a breaker
                // for every user of a healthy provider).
                // Issue #927: only a RETRYABLE provider failure may move the
                // breaker counter. A quota-exhausted `429` carries the same
                // provider code but is terminal: counting it would let three
                // such verdicts open the breaker, and the hold that follows
                // would park a job that has nothing left to wait for instead of
                // dead-lettering it with the provider narrative.
                // Issue #942 W2: remember WHY this call failed *before* any
                // sentinel can replace it. This is the only place the real
                // failure is visible — the hold that may follow is built from it.
                evidence = Some(Box::new(hold_evidence(&error)));
                if let Some(calls) = orphaned_usage(&error) {
                    carried_usage.extend(calls);
                }
                if is_provider_failure(&error)
                    && is_transient(&error)
                    && gate.record_failure(retry_hint_of(&error)).await
                {
                    // It opened on this very failure: stop now instead of sleeping
                    // and calling into an endpoint the fleet has just stopped
                    // calling.
                    return Err(CallFailure {
                        error: breaker_open_error(),
                        evidence: evidence.take(),
                        // Issue #970: this failure's own billed requests ride
                        // the sentinel the hold persists.
                        usage: Some(carried_usage.clone()),
                        claim_lost: false,
                    });
                }
                if !is_transient(&error) || attempt >= max_retries {
                    // A real failure, not a hold: the caller fails the job with
                    // the provider narrative through `mark_failed`.
                    return Err(CallFailure {
                        error: error
                            .downcast::<DomainError>()
                            .unwrap_or_else(|other| DomainError::validation(other.to_string())),
                        evidence: None,
                        // Issue #970: a breaker sentinel from the client's
                        // mid-attempt refusal carries the attempt's
                        // already-billed responses — and any earlier
                        // iteration's billed requests ride along.
                        usage: Some(carried_usage.clone()),
                        claim_lost: false,
                    });
                }
                attempt += 1;
                // Re-check the claim before the sleep (issue #1092): the lease can
                // expire *during* the backoff — that is the whole window this
                // loop opens — and another worker may reclaim the job while this
                // one waits. Stopping here is what keeps the next paid request
                // from happening at all; the ledger fence would otherwise reject
                // its write after the provider had charged it.
                if let Some(claim) = claim
                    && let Err(error) = claim.holds().await
                {
                    return Err(CallFailure::guard_failed(error, carried_usage.as_slice()));
                }
                // Re-check before the sleep: the verdict we read a moment ago can
                // already be stale, and sleeping on a dead endpoint holds the
                // permit for nothing.
                if !gate.admits().await {
                    return Err(CallFailure {
                        error: breaker_open_error(),
                        evidence: evidence.take(),
                        // Issue #970: prior iterations' billed requests ride
                        // the sentinel the hold persists.
                        usage: Some(carried_usage.clone()),
                        claim_lost: false,
                    });
                }
                // `attempt` is the 1-based retry counter, as it was for the
                // pre-#925 formula: the first retry waits ~1 s, not ~500 ms.
                //
                // Issue #926: a server-requested wait (`Retry-After` /
                // `X-RateLimit-Reset`) is a **floor** on that delay, clamped to
                // `MAX_IN_ATTEMPT_HINT_SECS`. The hint rides in the error payload,
                // so it survived the `await` — and honouring it here, in the
                // scheduler that already exists, is what keeps the sleep OUT of
                // the provider call: sleeping there would hold the concurrency
                // permit for the hint's whole duration (the #871 anti-pattern).
                let planned = ATTEMPT_BACKOFF.delay(attempt);
                let wait = effective_in_attempt_delay(planned, retry_hint_of(&error));
                if wait > planned {
                    tracing::debug!(
                        planned_ms = planned.as_millis(),
                        wait_ms = wait.as_millis(),
                        attempt,
                        "#926 provider asked to wait; in-attempt backoff raised to the hint"
                    );
                }
                tokio::time::sleep(wait).await;
            }
        }
    }
}

pub(in crate::ai::workers) async fn retry_chat<C, Q>(
    client: &C,
    request: LlmChatRequest,
    max_retries: usize,
    gate: &ProviderGate<'_, Q>,
    // Issue #1092: the caller's claim guard, consulted between tries.
    claim: ClaimHook<'_>,
) -> Result<(ScriptContext, Vec<LlmCallUsage>), CallFailure>
where
    C: LlmClient + ?Sized,
    Q: AiImportQueue + ?Sized,
{
    // Issue #942 W2: the failure and its evidence travel together, so the chunk
    // loop can hold the job WITH the reason the provider refused.
    // Issue #970 (CodeRabbit review PR #967 round 9): failed attempts' billed
    // usage rides the sink and merges into the successful attempt's outcome.
    let mut billed: Vec<LlmCallUsage> = Vec::new();
    let outcome = retry_bounded(
        || async {
            client
                .chat_constrained_guarded(request.clone(), claim)
                .await
                .map_err(guarded_call_error)
        },
        max_retries,
        gate,
        claim,
        &mut billed,
    )
    .await?;
    // Failed attempts first, then the successful attempt's own requests, in
    // billing order — one ledger entry per paid request.
    billed.extend_from_slice(outcome.calls());
    Ok((outcome.output, billed))
}

pub(in crate::ai::workers) async fn retry_schedule<C, Q>(
    client: &C,
    request: LlmChatRequest,
    max_retries: usize,
    gate: &ProviderGate<'_, Q>,
    // Issue #1092: the caller's claim guard, consulted between tries.
    claim: ClaimHook<'_>,
) -> Result<(ShootingSchedule, Vec<LlmCallUsage>), CallFailure>
where
    C: LlmClient + ?Sized,
    Q: AiImportQueue + ?Sized,
{
    // Issue #970 (CodeRabbit review PR #967 round 9): see `retry_chat`.
    let mut billed: Vec<LlmCallUsage> = Vec::new();
    let outcome = retry_bounded(
        || async {
            client
                .extract_schedule_guarded(request.clone(), claim)
                .await
                .map_err(guarded_call_error)
        },
        max_retries,
        gate,
        claim,
        &mut billed,
    )
    .await?;
    billed.extend_from_slice(outcome.calls());
    Ok((outcome.output, billed))
}

/// One multimodal schedule-page call with the bounded in-attempt retry
/// budget (issue #960). Mirrors [`retry_schedule`] for the vision seam.
pub(in crate::ai::workers) async fn retry_schedule_page<C, Q>(
    client: &C,
    request: LlmVisionRequest,
    max_retries: usize,
    gate: &ProviderGate<'_, Q>,
    // Issue #1092: the caller's claim guard, consulted between tries.
    claim: ClaimHook<'_>,
) -> Result<
    (
        breakdown_core::ai::SchedulePageExtraction,
        Vec<LlmCallUsage>,
    ),
    CallFailure,
>
where
    C: LlmClient + ?Sized,
    Q: AiImportQueue + ?Sized,
{
    // The request is borrowed through the retry closure (CodeRabbit review,
    // PR #967): every attempt re-uses the SAME `LlmVisionRequest`, so the page
    // PNG is never duplicated per retry — the single-page allocation bound of
    // issue #960 holds with zero clones and no `Arc`.
    // Issue #970 (CodeRabbit review PR #967 round 9): see `retry_chat`.
    let mut billed: Vec<LlmCallUsage> = Vec::new();
    let outcome = retry_bounded(
        || async {
            client
                .chat_vision_constrained_guarded(&request, claim)
                .await
                .map_err(guarded_call_error)
        },
        max_retries,
        gate,
        claim,
        &mut billed,
    )
    .await?;
    billed.extend_from_slice(outcome.calls());
    Ok((outcome.output, billed))
}
