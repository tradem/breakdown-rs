// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::workers::decision::DecisionResolution;
use crate::ai::workers::provider_gate::ProviderGate;
use anyhow::Error as AnyhowError;
use breakdown_core::ai::{
    AiImportBounds, AiImportJobId, AiImportQueue, AiUsageSpool, BilledCall, BilledComponent,
    HoldEvidence, LlmCallUsage, LlmProvider, ProviderBreakerSnapshot, ProviderHold, SpooledUsage,
    UsageAccumulator,
};
use breakdown_core::error::DomainError;
use uuid::Uuid;

/// Park a claimed job on its provider's breaker (issue #871, D-A5).
///
/// Deliberately not `mark_failed`: a hold spends **no** retry, appends **no**
/// attempt row, and points `next_attempt_at` at the breaker's probe time. The
/// chunk loop calls this instead of the failure path whenever the breaker
/// refuses the next paid call — mid-run (the chunk boundary) or at the start of
/// an attempt.
///
/// `chunks_done` is the number of chunks this attempt already knows to be
/// stored (a resumed prefix, or the index of the chunk the breaker refused):
/// the `ProviderHold` carries it so the held job keeps its progress.
///
/// `evidence` is the bounded failure that parked the job (issue #942 W2). It is
/// persisted on the attempt history — one row per hold *series* — because a hold
/// that carried only a problem code left the operator with nothing to grep.
/// The already-billed usage an error carries (issue #970): a breaker
/// sentinel's orphaned usage, or a provider failure's billed-responses
/// payload. `None` for any other error.
pub(in crate::ai::workers) fn orphaned_usage(error: &AnyhowError) -> Option<Vec<LlmCallUsage>> {
    let domain = error.downcast_ref::<DomainError>()?;
    let mut calls = crate::ai::provider_health::orphaned_usage(domain).unwrap_or_default();
    if let Some(billed) = domain.billed_usage() {
        calls.extend_from_slice(billed);
    }
    calls.retain(|call| *call != LlmCallUsage::default());
    (!calls.is_empty()).then_some(calls)
}

/// Attribute this attempt's billed requests to the pair that billed them
/// (issue #970, CodeRabbit review PR #967 round 14).
pub(in crate::ai::workers) fn attributed(
    provider: LlmProvider,
    model: &str,
    calls: &[LlmCallUsage],
) -> Vec<BilledCall> {
    calls
        .iter()
        .map(|usage| BilledCall {
            provider,
            model: model.to_owned(),
            usage: *usage,
            component: BilledComponent::Extraction,
        })
        .collect()
}

/// The Decision-Model requests an attempt has paid for, attributed to the pair
/// that billed them and marked with the Decision component (CodeRabbit review,
/// PR #1201).
///
/// Every call becomes one ledger entry, zero-usage answers included: a call
/// whose provider reported no usage metadata is still a paid request (issue
/// #768), and dropping it would lose the call count on the retry.
pub(in crate::ai::workers) fn decision_billed_calls(
    provider: LlmProvider,
    model: &str,
    calls: &[LlmCallUsage],
) -> Vec<BilledCall> {
    calls
        .iter()
        .map(|usage| BilledCall {
            provider,
            model: model.to_owned(),
            usage: *usage,
            component: BilledComponent::Decision,
        })
        .collect()
}

/// Merge the Decision-component calls earlier attempts recorded on the ledger
/// with this attempt's own Decision-Model calls into one accumulator for the
/// completion cost snapshot (CodeRabbit review, PR #1201).
///
/// The attempt accumulator keeps counting ONLY this attempt's calls: the
/// failure path persists it, and re-persisting a seeded prior would append the
/// earlier attempt's entries a second time under a fresh key.
pub(in crate::ai::workers) fn combined_decision_usage(
    prior: &UsageAccumulator,
    attempt: &UsageAccumulator,
) -> UsageAccumulator {
    let mut total = UsageAccumulator::default();
    for accumulator in [prior, attempt] {
        if accumulator.calls > 0 {
            total.record_all(accumulator.priced_calls());
        }
    }
    total
}

/// Persist the Decision-Model calls THIS attempt already paid for (CodeRabbit
/// review, PR #1201).
///
/// The completion telemetry is the only place a job's decision usage is counted
/// and priced, and it is written on success only — an attempt that fails after
/// a paid scoring or Pass-2 request would otherwise drop that usage with its
/// local accumulator. Recording it on the job row's ledger with the Decision
/// component lets the next attempt seed its decision accumulator from it and
/// price it with the Decision Model's own rate card.
///
/// `calls` is the CURRENT attempt's per-request list only: entries a previous
/// attempt already wrote are seeded into the accumulator for the completion
/// snapshot and must never be re-persisted here.
///
/// Best-effort like [`record_attempt_usage`]: the failure being propagated
/// keeps its own classification, and `append_billed_calls_with_retry` parks the
/// calls in the durable spool when the ledger write itself fails, so the next
/// attempt drains them.
pub(in crate::ai::workers) async fn record_decision_usage<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
    decision: Option<&DecisionResolution>,
    calls: &[LlmCallUsage],
    key: Uuid,
) {
    let Some(pass) = decision.and_then(DecisionResolution::pass) else {
        return;
    };
    if calls.is_empty() {
        return;
    }
    let calls = decision_billed_calls(pass.provider, &pass.model, calls);
    if let Err(error) =
        append_billed_calls_with_retry(queue, spool, id, worker_id, &calls, key).await
    {
        tracing::warn!(
            job_id = %id.as_uuid(),
            %error,
            calls = calls.len(),
            "could not record the Decision-Model usage this attempt already paid for; the spool \
             verdict above decides whether a later attempt still counts it"
        );
    }
}

/// The billable calls of a failed attempt or a hold, attributed to the pair that
/// billed them — and `None` when there is nothing to record.
///
/// Two filters live here so [`record_attempt_usage`] can stay a plain
/// "write these and warn if that failed" seam (and under the
/// `too_many_arguments` lint): no usage carried at all means the request never
/// reached the provider, and a response that reported no usage metadata
/// contributes nothing to the accounting — appending an all-zero entry would
/// only grow the ledger. Deliberately NOT used where an append window has an
/// UNFILTERED sibling: a zero-usage response is still a billed call
/// (`append_zoning_usage` documents it), and two windows under one key must
/// write the same list — the key guard makes any difference permanent (issue
/// #1093, CodeRabbit review PR #1104).
pub(in crate::ai::workers) fn attributed_billable(
    provider: LlmProvider,
    model: &str,
    calls: Option<Vec<LlmCallUsage>>,
) -> Option<Vec<BilledCall>> {
    let calls: Vec<LlmCallUsage> = calls?
        .into_iter()
        .filter(|call| *call != LlmCallUsage::default())
        .collect();
    (!calls.is_empty()).then(|| attributed(provider, model, &calls))
}

/// Append billed requests with a bounded retry and ONE stable key (issue #970,
/// CodeRabbit review PR #967 round 14).
///
/// A transient database error must not lose a paid request: the ledger is the
/// only record of it, and the next attempt cannot recover what was never
/// written. The key is created once and reused on every retry, so a commit whose
/// acknowledgement was lost cannot add the same requests twice (the storage-side
/// guard keys on it).
///
/// Issue #1093: the retry cannot survive an outage longer than itself, and the
/// ledger lives in the SAME PostgreSQL as the job row — so the final failure
/// parks the calls in `spool`, a durable store in a different service. That is
/// the one write path for every billed-request append site, which is why the
/// summary repair (#1081), the orphaned usage before a hold (#970) and the
/// zoning pass (#1013) need no special case. The error still propagates: a
/// worker that cannot write its ledger cannot do its other writes either, and
/// no caller's control flow depends on the spool.
pub(in crate::ai::workers) async fn append_billed_calls_with_retry<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
    calls: &[BilledCall],
    key: Uuid,
) -> Result<(), DomainError> {
    if calls.is_empty() {
        return Ok(());
    }
    let mut last_error = None;
    for attempt in 0..=2 {
        match queue.append_billed_calls(id, worker_id, calls, key).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                tracing::warn!(
                    job_id = %id.as_uuid(),
                    attempt,
                    "billed-call ledger append failed; retrying with the same idempotency key"
                );
                last_error = Some(error);
            }
        }
    }
    let error = last_error.unwrap_or_else(|| {
        DomainError::service_unavailable("billed-call ledger append failed (test sentinel)")
    });
    // Issue #1093: park the usage outside PostgreSQL under the SAME key, so the
    // next attempt of this job drains it into the ledger exactly once. A spool
    // write that fails too is logged with both errors — that is the honest last
    // resort, and it is the only case in which the accounting is really lost.
    let spooled = SpooledUsage {
        key,
        calls: calls.to_vec(),
    };
    match spool.spool(id, spooled).await {
        Ok(()) => tracing::warn!(
            job_id = %id.as_uuid(),
            calls = calls.len(),
            %error,
            "billed-call ledger append failed after retries; parked the usage in the durable \
             spool, the next attempt drains it (issue #1093)"
        ),
        Err(spool_error) => tracing::error!(
            job_id = %id.as_uuid(),
            calls = calls.len(),
            %error,
            %spool_error,
            "billed-call ledger append failed after retries AND the usage could not be parked \
             outside PostgreSQL; the accounting of this paid call is lost (issue #1093)"
        ),
    }
    Err(error)
}

/// Append an attempt's orphaned billed requests to the running job row's
/// ledger before a hold (issue #970, CodeRabbit review PR #967).
///
/// The entries are **per request** (CodeRabbit review, PR #967 round 13): the
/// job row's ledger is what the next attempt seeds from, and the #794 energy
/// cap is applied per request, so an aggregate entry would overstate the energy
/// the provider capped. Best-effort by contract: a failed write is logged and
/// the hold proceeds — losing the accounting note must never block the hold
/// that protects the provider — but the result is never silently discarded.
pub(in crate::ai::workers) async fn record_attempt_usage<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
    calls: Option<Vec<BilledCall>>,
    key: Uuid,
) {
    // The caller pre-attributes through [`attributed_billable`], which also drops
    // the all-zero entries and answers `None` when nothing is left to record —
    // so an absent usage never reaches this seam in the first place.
    let Some(calls) = calls else {
        return;
    };
    // Bounded retry (issue #970, CodeRabbit review PR #967 round 11): a
    // transient write failure must not silently lose the accounting note.
    // After the bound the warning is the honest last resort — the hold (or
    // terminal failure) proceeds, because blocking it cannot recover the
    // write either.
    // One idempotency key per hold/failure, reused verbatim across write
    // retries (issue #970, CodeRabbit review PR #967 round 12): a lost
    // acknowledgement after commit cannot double-add the additive counters —
    // the storage-side guard keys on it.
    // The KEY is a parameter (review round 3): the caller may already have tried
    // this exact write under it, and a second window with a FRESH key would append
    // the same usage twice if the first commit's acknowledgement was lost.
    if let Err(error) =
        append_billed_calls_with_retry(queue, spool, id, worker_id, &calls, key).await
    {
        // The append helper has already parked the calls in the durable spool
        // or reported that it could not (issue #1093) — this line records what
        // the CALLER does next, which is unchanged: hold or fail anyway.
        tracing::warn!(
            job_id = %id.as_uuid(),
            %error,
            "the hold/failure proceeds without this attempt's orphaned billed requests in the \
             ledger; the spool verdict above decides whether a later attempt still counts them"
        );
        // The park is not this attempt's last chance (issue #1093, CodeRabbit
        // review PR #1104): the three retries have no backoff, so the database
        // can recover between the last one and the caller's terminal write
        // (`mark_failed` with `retryable = false` dead-letters the job, and a
        // dead-lettered job is never claimed again — so no later drain would
        // run). Draining once here closes that window: with a recovered ledger
        // the entry lands now and is released; with a ledger that is still down
        // the terminal write below fails too and the job stays claimable.
        // Best-effort by the same rule as the caller: a hold or a terminal
        // failure must never be blocked by the accounting.
        if let Err(drain_error) = drain_usage_spool(queue, spool, id, worker_id).await {
            tracing::warn!(
                job_id = %id.as_uuid(),
                %drain_error,
                "the post-park drain could not run; the entry stays spooled for the next attempt"
            );
        }
    }
}

/// Drain the durable usage spool into the job row's ledger (issue #1093).
///
/// Runs at the TOP of an attempt, before
/// [`AiImportQueue::recorded_billed_calls`] seeds the accumulator: an entry
/// parked by an earlier attempt is a paid request OF THIS JOB, and the
/// completion-time telemetry and cost snapshot must count it. Without this the
/// one case the ledger cannot cover stays uncovered — a PostgreSQL outage that
/// outlived the bounded append retry — and the job's cost is silently too low.
///
/// Each entry is appended under ITS OWN key, which the ledger's per-entry guard
/// makes a permanent no-op on a replay, and is released only after the append
/// committed. A failed release is a warning, not an error: the entry is simply
/// re-appended (and dropped) by the next drain.
///
/// Fails closed on the READ and the APPEND — an attempt that cannot write the
/// ledger cannot perform its other writes either, so swallowing the error would
/// only postpone the same failure to a less informative place.
pub(in crate::ai::workers) async fn drain_usage_spool<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    spool: &dyn AiUsageSpool,
    id: AiImportJobId,
    worker_id: &str,
) -> Result<(), DomainError> {
    for entry in spool.spooled(id).await? {
        let calls = entry.calls.len();
        append_billed_calls_with_retry(queue, spool, id, worker_id, &entry.calls, entry.key)
            .await?;
        if let Err(error) = spool.release(id, entry.key).await {
            tracing::warn!(
                job_id = %id.as_uuid(),
                key = %entry.key,
                %error,
                "could not release a drained usage entry; the next drain re-appends it and the \
                 ledger's per-entry key guard drops it (issue #1093)"
            );
        }
        tracing::info!(
            job_id = %id.as_uuid(),
            key = %entry.key,
            calls,
            "drained a parked paid-call usage entry into the ledger (issue #1093)"
        );
    }
    Ok(())
}

pub(in crate::ai) async fn hold_job<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    bounds: &AiImportBounds,
    id: AiImportJobId,
    worker_id: &str,
    gate: &ProviderGate<'_, Q>,
    chunks_done: u32,
    evidence: Option<&HoldEvidence>,
) -> Result<(), DomainError> {
    let breaker = gate
        .breaker()
        .await
        .unwrap_or_else(ProviderBreakerSnapshot::closed);
    // `until` is the breaker's next probe. Without one (a `closed` row that
    // raced us) the job is released rather than held — a hold with no resume
    // time would be an unbounded wait.
    let Some(until) = breaker.retry_at else {
        return queue.release_claim(id, worker_id).await;
    };
    let hold = ProviderHold {
        chunks_done,
        ..crate::ai::provider_watch::hold_for(
            gate.provider,
            gate.model,
            breaker.state,
            until,
            bounds.max_provider_hold_secs,
        )
    };
    // Issue #942 W2: the hold travels WITH its reason. `None` means "no paid
    // call was started" (the breaker was already open) — `mark_held` then
    // writes its own synthesized reason rather than an empty row.
    queue
        .mark_held(id, worker_id, hold, bounds.max_provider_hold_secs, evidence)
        .await
}

/// Whether `job_id` holds the `half_open` trial token (issue #942 W1).
///
/// `Some(true)` = holder, `Some(false)` = not the holder, `None` = the breaker
/// read failed (issue #1190). A failed read is deliberately NOT `Some(false)`:
/// the gate keeps the configured budget rather than demoting on a guess, and it
/// must not turn an unreadable breaker into a refusal of the holder when the
/// next admission read sees `half_open`. The disabled breaker is a known
/// non-holder, not an unknown one.
pub(in crate::ai::workers) async fn trial_pending<Q: AiImportQueue + ?Sized>(
    queue: &Q,
    provider: LlmProvider,
    model: &str,
    job_id: AiImportJobId,
    breaker_enabled: bool,
) -> Option<bool> {
    if !breaker_enabled {
        return Some(false);
    }
    queue
        .provider_breaker(provider, model)
        .await
        .ok()
        .map(|snapshot| snapshot.is_trial_for(job_id))
}
