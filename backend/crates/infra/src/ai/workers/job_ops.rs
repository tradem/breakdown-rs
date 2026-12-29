// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::pg_concurrency::{PgAiConcurrencyLimiter, PgAiConcurrencyPermit};
use crate::ai::provider_registry::default_reasoning_effort;
use crate::ai::workers::usage::{append_billed_calls_with_retry, attributed};
use breakdown_core::ai::{
    AiImportJob, AiImportJobId, AiImportProgress, AiImportQueue, AiUsageSpool, LlmCallUsage,
    LlmProvider,
};
use breakdown_core::error::DomainError;
use uuid::Uuid;

/// The `reasoning_effort` ONE request carries (2026-11-20 output-budget
/// investigation).
///
/// Precedence: an explicitly configured level wins, otherwise the curated
/// profile pins one for the pairs whose saving is measured, otherwise `None`
/// sends no field at all and the provider's own default applies.
///
/// ONE function for both import paths: the script and the schedule request
/// builder used to carry an identical inline copy of this chain, so a later rule
/// change — or the loss of the field in one of them — could drift silently. The
/// wire string is applied at the request site, not here (this stays a value).
pub(in crate::ai) fn resolved_reasoning_effort(
    provider: LlmProvider,
    model: &str,
    choice: breakdown_core::ai::ReasoningEffortChoice,
) -> Option<breakdown_core::ai::ReasoningEffort> {
    choice
        .effort()
        .or_else(|| default_reasoning_effort(provider, model))
}

/// Acquire capacity for an already-claimed job and link the permit to it.
///
/// The job is claimed first so the permit can be charged to
/// `job.user_id` — the user whose work it is — rather than to a synthetic
/// per-worker identity that would make the per-user ceiling meaningless
/// (issue #180).
///
/// `Ok(None)` means the ceiling is saturated. The claim is then handed back so
/// the job is immediately runnable by another worker instead of sitting
/// `running` until its lease lapses, and it is *not* charged a retry: it never
/// ran, so a saturated ceiling must not be able to dead-letter it.
///
/// A failure to hand the claim back is logged rather than propagated: the
/// job's lease still expires, so recovery is delayed, not lost, and reporting
/// the release failure would mask the real outcome ("no capacity").
pub(in crate::ai::workers) async fn acquire_for_claim<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    limiter: &PgAiConcurrencyLimiter,
    job: &AiImportJob,
    worker_id: &str,
) -> Result<Option<PgAiConcurrencyPermit>, DomainError> {
    let Some(permit) = limiter
        .try_acquire_as(job.user_id.as_str(), worker_id)
        .await?
    else {
        tracing::info!(
            job_id = %job.id.as_uuid(),
            worker_id,
            "AI import capacity saturated; returning the claim unrun"
        );
        if let Err(error) = queue.release_claim(job.id, worker_id).await {
            tracing::warn!(
                job_id = %job.id.as_uuid(),
                worker_id,
                %error,
                "failed to return an unrun AI import claim; it will be \
                 recovered when the lease expires"
            );
        }
        return Ok(None);
    };

    // Link the permit to the claim so a future reclaim of this job can release
    // it if *this* worker dies.
    //
    // A failure here aborts the job rather than proceeding unlinked, for two
    // reasons. `attach_permit` is owner-fenced, so the overwhelmingly likely
    // error is `Conflict` — this worker's lease lapsed and another worker
    // already owns the job. Continuing would burn LLM spend on work whose
    // every terminal write is destined to be rejected. And on any other error
    // the permit would be invisible to reclaim, so a crash from here on would
    // leak the capacity until the lease expires — the exact leak this change
    // exists to close.
    if let Err(error) = queue.attach_permit(job.id, worker_id, permit.id()).await {
        tracing::warn!(
            job_id = %job.id.as_uuid(),
            worker_id,
            permit_id = %permit.id(),
            %error,
            "failed to link the AI concurrency permit to its job; abandoning \
             the claim rather than running it untracked"
        );
        release_permit_logging_errors(permit, job.id).await;
        return Err(error);
    }
    Ok(Some(permit))
}

/// Publish throttled extraction progress (issue #664), treating the write
/// as **advisory**: a lost claim ([`DomainError::Conflict`]) still propagates
/// — a displaced worker must abort before its next billable LLM call — but
/// every other error (e.g. a transient queue/DB failure) is logged and
/// swallowed. Propagating those would abort the job WITHOUT a `mark_failed`
/// call, leaving it stuck `running` until its lease lapses; a missed
/// progress frame costs a stale-looking spinner for one stage interval, a
/// killed job costs the whole run.
pub(crate) async fn publish_progress<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    id: AiImportJobId,
    worker_id: &str,
    progress: &AiImportProgress,
) -> Result<(), DomainError> {
    // Stamp the frame with the server's clock (issue #762) HERE, in the single
    // funnel every worker frame goes through: the stamp describes exactly this
    // write, so no call site can forget it and no two frames can disagree.
    let mut frame = progress.clone();
    frame.written_at = Some(jiff::Timestamp::now());
    if let Err(error) = queue.mark_progress(id, worker_id, &frame).await {
        if matches!(error, DomainError::Conflict { .. }) {
            return Err(error);
        }
        tracing::warn!(
            job_id = %id.as_uuid(),
            worker_id,
            %error,
            "advisory AI import progress write failed; continuing the job"
        );
    }
    Ok(())
}

/// Terminate a job whose payload could not be loaded, choosing the terminal
/// state by *why* the load failed (issue #181).
///
/// A `NotFound` means the durable bytes are gone. Retrying could only
/// re-discover the same absence while consuming a claim and a concurrency
/// permit each time, so the job goes straight to
/// [`JobStatus::PayloadUnavailable`](breakdown_core::ai::JobStatus::PayloadUnavailable),
/// bypassing the remaining retry budget.
///
/// Every other error keeps the ordinary retry semantics: a
/// `ServiceUnavailable` is transient (the storage backend is unreachable, the
/// bytes may well still be there) and stays retryable; anything else fails
/// this attempt permanently and dead-letters through the budget.
pub(crate) async fn fail_payload_load<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    id: AiImportJobId,
    worker_id: &str,
    error: &DomainError,
) -> Result<(), DomainError> {
    if matches!(error, DomainError::NotFound { .. }) {
        return queue
            .mark_payload_unavailable(id, worker_id, &error.to_string(), Some(error.code().code))
            .await;
    }
    queue
        .mark_failed(
            id,
            worker_id,
            &error.to_string(),
            Some(error.code().code),
            matches!(error, DomainError::ServiceUnavailable { .. }),
            error.retry_after(),
        )
        .await
}

/// Return capacity, logging rather than propagating a release failure.
///
/// The job's own outcome is what the caller must report. A failed release is
/// recovered by the permit's drop hook or its lease, so masking the job result
/// with it would trade a real signal for a recoverable one.
pub(in crate::ai::workers) async fn release_permit_logging_errors(
    permit: PgAiConcurrencyPermit,
    job_id: AiImportJobId,
) {
    let permit_id = permit.id();
    if let Err(error) = permit.release().await {
        tracing::warn!(
            job_id = %job_id.as_uuid(),
            %permit_id,
            %error,
            "failed to release an AI concurrency permit; it will be reclaimed \
             by its drop hook or lease"
        );
    }
}

/// Append one zoning page's paid requests to the job row's billed-call ledger,
/// attributed to the pair that billed them (issue #1013, CodeRabbit review PR
/// #1018).
///
/// Deliberately NOT [`record_attempt_usage`]: that helper drops all-zero entries,
/// which is right where it was introduced (a breaker hold's orphaned usage), but
/// wrong here — a successful zone answer whose provider reported no usage
/// metadata is still a **billed call**, and the schedule-page path keeps it too.
/// Dropping it would turn a call priced at zero into an absent call, and the cost
/// snapshot relies on that distinction (`calls == 0` means "spent nothing").
///
/// The zoning pass is fail-open, so a ledger write must never fail the import: a
/// write that still fails after the bounded retry is the honest last resort
/// (`warn`), exactly like [`record_attempt_usage`].
pub(in crate::ai::workers) async fn append_zoning_usage<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    job: &AiImportJob,
    worker_id: &str,
    provider: LlmProvider,
    model: &str,
    calls: &[LlmCallUsage],
) {
    if calls.is_empty() {
        return;
    }
    if let Err(error) = append_billed_calls_with_retry(
        queue,
        spool,
        job.id,
        worker_id,
        &attributed(provider, model, calls),
        Uuid::now_v7(),
    )
    .await
    {
        tracing::warn!(
            worker_id,
            job_id = %job.id.as_uuid(),
            %error,
            "ai-import: a zoning page's billed usage could not be persisted (issue #1013)"
        );
    }
}
