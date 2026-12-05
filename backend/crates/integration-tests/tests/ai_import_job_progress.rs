// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Postgres integration tests for the owner-fenced job progress writes
//! (issue #664): persistence + decode, `episodes_seen` accumulation,
//! displaced-worker conflict rejection, and the retry progress reset.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

use jiff::SignedDuration;
mod fixtures;

use anyhow::Result;
use breakdown_core::ai::JobStatus;
use breakdown_core::ai::{
    AiImportEnqueueRequest, AiImportJobId, AiImportProgress, AiImportQueue, AiImportStage,
    ApplyProgress, ApplyRunId, ApplyRunRequest, ApplyStage, DocumentKind, ScriptApplyRunRequest,
};
use infra::ai::queue::PgAiImportQueue;
use infra::db_time::sql_ts;
use uuid::Uuid;

/// The smallest persistable reviewer request this file needs: it only has to
/// round-trip through `apply_request` so the slot is adoptable.
fn apply_request() -> ApplyRunRequest {
    ApplyRunRequest::Script(Box::new(ScriptApplyRunRequest {
        actor: breakdown_core::shared::UserId::from_sub("user-apply-identity"),
        episode_id: breakdown_core::shared::EpisodeId::new(),
        season_id: breakdown_core::shared::SeasonId::new(),
        project_id: None,
        block_id: breakdown_core::shared::BlockId::new(),
        decisions: Vec::new(),
        episode_groups: Vec::new(),
        known_episodes: Vec::new(),
        shooting_days: Vec::new(),
        acknowledged_uncertainties: Vec::new(),
        categories: Vec::new(),
        continuity_selections: Vec::new(),
        telemetry: None,
    }))
}

fn make_enqueue_request(user_id: &str) -> AiImportEnqueueRequest {
    AiImportEnqueueRequest {
        // Issue #871: no breaker snapshot in this fixture — the job is
        // never breaker-filtered, which is the honest degradation.
        provider: None,
        model: None,
        id: AiImportJobId::new(),
        user_id: breakdown_core::shared::UserId::from_sub(user_id),
        document_kind: DocumentKind::Script,
        source_format: breakdown_core::ai::SourceFormat::Pdf,
        block_id: None,
        dedup_key: format!("dedup-{user_id}-{}", Uuid::now_v7()),
        document_digest: format!("digest-{}", Uuid::now_v7()),
        source_handle: format!("handle-{}", Uuid::now_v7()),
        source_file_name: None,
        target: None,
    }
}

fn progress(stage: AiImportStage, chunk: u32, episodes: &[&str]) -> AiImportProgress {
    AiImportProgress {
        // Issue #871: additive field; this fixture is not a resumed attempt.
        resumed_from: None,
        block_number: None,
        stage,
        chunk: Some(chunk),
        chunks_total: Some(12),
        episodes_seen: episodes.iter().map(|label| (*label).to_owned()).collect(),
        started_at: None,
        done_bytes: None,
        total_bytes: None,
        written_at: None,
    }
}

#[tokio::test]
async fn mark_progress_persists_and_round_trips() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress");
    let id = request.id;
    queue.enqueue(request).await?;

    let claimed = queue.claim_next("worker-1").await?.expect("claimable");
    assert_eq!(claimed.progress, None, "fresh claim has no progress");

    // Two throttled frames, accumulating episode labels first-seen.
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::Extracting, 1, &["Ep. 3"]),
        )
        .await?;
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::Extracting, 4, &["Ep. 3", "Ep. 4"]),
        )
        .await?;

    // Issue #827: the block the script states travels in the same frame.
    let mut with_block = progress(AiImportStage::Extracting, 6, &["Ep. 3", "Ep. 4"]);
    with_block.block_number = Some(2);
    queue.mark_progress(id, "worker-1", &with_block).await?;

    let job = queue.get(id).await?.expect("job exists");
    let progress = job.progress.expect("progress persisted");
    assert_eq!(progress.stage, AiImportStage::Extracting);
    assert_eq!(progress.chunk, Some(6));
    assert_eq!(progress.chunks_total, Some(12));
    assert_eq!(progress.episodes_seen, vec!["Ep. 3", "Ep. 4"]);
    assert_eq!(
        progress.block_number,
        Some(2),
        "the published block survives the JSONB round trip"
    );
    Ok(())
}

#[tokio::test]
async fn displaced_worker_cannot_overwrite_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress-fence");
    let id = request.id;
    queue.enqueue(request).await?;

    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::Extracting, 1, &["Ep. 3"]),
        )
        .await?;

    // The lease of worker-1 never expires, so a plain re-claim finds nothing;
    // simulate the displaced worker by publishing under a foreign id: the
    // owner fence (status = 'running' AND worker_id = worker) must reject it.
    let outcome = queue
        .mark_progress(id, "worker-2", &progress(AiImportStage::Extracting, 2, &[]))
        .await;
    assert!(
        matches!(
            &outcome,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "displaced worker must get Conflict, got {outcome:?}"
    );

    // The original owner's progress is intact.
    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(
        job.progress.expect("progress intact").chunk,
        Some(1),
        "the displaced write must not touch the new owner's progress"
    );
    Ok(())
}

#[tokio::test]
async fn retry_claim_resets_stale_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());

    let request = make_enqueue_request("user-progress-reset");
    let id = request.id;
    queue.enqueue(request).await?;

    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::StoringPreview, 12, &["Ep. 3"]),
        )
        .await?;

    // Retryable failure: attempt 1 leaves stale progress behind.
    queue
        .mark_failed(id, "worker-1", "boom", Some("dependency.test"), true, None)
        .await?;
    let failed = queue.get(id).await?.expect("job exists");
    assert_eq!(failed.status, JobStatus::Failed);
    assert!(
        failed.progress.is_some(),
        "attempt 1's progress is still served while the job backs off"
    );

    // Fast-forward the exponential backoff (1 min after the first retry) so
    // the reclaim predicate is due; the reset under test happens in the
    // claim statement itself.
    sqlx::query(
        "UPDATE ai_import.ai_import_job SET next_attempt_at = now() - interval '1 second' WHERE id = $1",
    )
    .bind(id.as_uuid())
    .execute(&pool)
    .await?;

    // Attempt 2: the reclaim resets progress to NULL before processing.
    let reclaimed = queue.claim_next("worker-2").await?.expect("reclaimable");
    assert_eq!(reclaimed.id, id);
    assert_eq!(
        reclaimed.progress, None,
        "stale progress from attempt 1 must be reset by the claim"
    );
    Ok(())
}

#[tokio::test]
async fn mark_progress_on_a_non_running_job_is_rejected() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress-terminal");
    let id = request.id;
    queue.enqueue(request).await?;

    // The job is still `pending`: even the (never-issued) claiming worker id
    // is rejected because the fence requires status = 'running'.
    let outcome = queue
        .mark_progress(id, "worker-1", &progress(AiImportStage::Extracting, 1, &[]))
        .await;
    assert!(
        matches!(
            &outcome,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "non-running job must reject progress writes, got {outcome:?}"
    );
    Ok(())
}

/// An apply payload owned by `run_id` (issues #762, #800).
fn apply_run_frame(run_id: ApplyRunId, applied: u32, total: u32) -> ApplyProgress {
    let now = jiff::Timestamp::now();
    ApplyProgress {
        stage: ApplyStage::Applying,
        applied,
        total,
        started_at: now,
        updated_at: now,
        run_id,
    }
}

/// A `succeeded` job ready for an apply (issues #762, #800).
async fn succeeded_job(queue: &PgAiImportQueue, user: &str) -> Result<AiImportJobId> {
    let request = make_enqueue_request(user);
    let id = request.id;
    queue.enqueue(request).await?;
    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_succeeded(id, "worker-1", "ai-preview/handle")
        .await?;
    Ok(id)
}

/// Move a job's owner-scoped lease stamp into the past (issues #863, #911).
///
/// The steal predicates compare the **newer** of the published payload and this
/// stamp, so a test that models a dead owner must age both — an owner that is
/// still renewing is live by definition.
async fn backdate_claim_stamp(
    pool: &sqlx::PgPool,
    id: AiImportJobId,
    instant: jiff::Timestamp,
) -> Result<()> {
    sqlx::query("UPDATE ai_import.ai_import_job SET apply_claim_at = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(sql_ts(instant))
        .execute(pool)
        .await?;
    Ok(())
}

/// Issue #762 + #800: the apply-run progress round-trips through the JSONB
/// column, and the run counter proves the run happened even after it cleared.
#[tokio::test]
async fn apply_progress_round_trips_on_a_succeeded_job() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);
    let id = succeeded_job(&queue, "user-apply-progress").await?;

    let run_id = ApplyRunId::new();
    assert!(
        queue.claim_apply_run(id, run_id).await?,
        "a free slot is claimable"
    );
    let run = apply_run_frame(run_id, 3, 57);
    queue.mark_apply_progress(id, run_id, Some(&run)).await?;

    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(
        job.apply_progress,
        Some(run.clone()),
        "the run's own numbers survive the round trip, anchor and run id included"
    );

    // The slot now answers "who owns it, and how many runs have started".
    let state = queue
        .apply_run_state(id)
        .await?
        .expect("a stored job has a run slot");
    assert_eq!(state.owner, Some(run_id), "the claim is visible");
    assert_eq!(state.seq, 1, "the claim bumped the run counter once");
    assert_eq!(
        state.progress,
        Some(run.clone()),
        "and it carries the payload"
    );

    // Clearing is the end signal the apply stream closes on.
    queue.mark_apply_progress(id, run_id, None).await?;
    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(job.apply_progress, None, "the run is gone once it ended");
    let state = queue
        .apply_run_state(id)
        .await?
        .expect("a stored job has a run slot");
    assert_eq!(state.owner, None, "the ended run released the slot");
    assert_eq!(
        state.seq, 1,
        "but the counter stays — that is what proves the run to the stream"
    );
    Ok(())
}

/// Review of #899: the terminal transition **keeps** the producing run's id, so
/// the outcome stays attributable, and the finished slot is immediately
/// re-claimable (a re-apply is the design's "overwrite the slot").
///
/// This is the PostgreSQL half of the client's run-identity check: `apply_state
/// = done` + `apply_result` + `apply_run_id = A` is exactly what the terminal
/// stream frame and `GET /jobs/{id}` report, and a client that dispatched A can
/// therefore tell a later run B's outcome from its own.
#[tokio::test]
async fn a_finished_run_keeps_its_identity_and_frees_the_slot() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);
    let id = succeeded_job(&queue, "user-apply-identity").await?;

    let run_a = ApplyRunId::new();
    assert!(
        queue.request_apply_run(id, run_a, &apply_request()).await?,
        "the free slot accepts run A"
    );
    let claimed = queue
        .begin_apply_run(id, ApplyRunId::new())
        .await?
        .expect("run A is adoptable");
    assert_eq!(claimed.run_id, run_a, "adoption keeps the dispatched id");

    let summary = breakdown_core::ai::ApplyImportSummary {
        applied_count: 3,
        ..Default::default()
    };
    queue.complete_apply_run(id, run_a, &summary).await?;

    // The row still names A — the identity the frame and the job read serve.
    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(
        job.apply_run_id,
        Some(run_a),
        "a finished run keeps its identity so its outcome stays attributable"
    );
    assert_eq!(job.apply_state, breakdown_core::ai::ApplyState::Done);
    assert!(job.apply_result.is_some(), "the outcome is persisted");
    let slot = queue.apply_run_state(id).await?.expect("slot");
    assert_eq!(
        slot.owner, None,
        "ownership is released: the finished run must free the slot at once"
    );
    assert_eq!(
        slot.result_run_id,
        Some(run_a),
        "…while attribution survives, so the terminal frame names its producer"
    );

    // …and the finished slot is free for the next run, with no staleness wait.
    let run_b = ApplyRunId::new();
    assert!(
        queue.request_apply_run(id, run_b, &apply_request()).await?,
        "a re-apply after a finished run is accepted immediately (design D1)"
    );
    queue
        .begin_apply_run(id, ApplyRunId::new())
        .await?
        .expect("run B is adoptable");
    queue.complete_apply_run(id, run_b, &summary).await?;
    assert_eq!(
        queue.get(id).await?.expect("job exists").apply_run_id,
        Some(run_b),
        "the slot now names B — which is how A's client detects B"
    );
    // Both readers agree, so the terminal frame (which reads the slot) and the
    // job GET (which reads the row) cannot disagree about the identity.
    assert_eq!(
        queue
            .apply_run_state(id)
            .await?
            .expect("slot")
            .result_run_id,
        Some(run_b),
        "the stream's attribution names B while B holds the slot"
    );
    assert_eq!(
        queue.get(id).await?.expect("job exists").apply_run_id,
        Some(run_b),
        "and the job read names B as well"
    );
    Ok(())
}

/// Issue #800: two applies cannot interleave. The second claim is refused while
/// the first run is live, and its writes cannot touch the owner's payload.
#[tokio::test]
async fn a_second_apply_claim_is_refused_and_cannot_write() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);
    let id = succeeded_job(&queue, "user-apply-single-flight").await?;

    let live = ApplyRunId::new();
    assert!(queue.claim_apply_run(id, live).await?);
    queue
        .mark_apply_progress(id, live, Some(&apply_run_frame(live, 3, 57)))
        .await?;

    let intruder = ApplyRunId::new();
    assert!(
        !queue.claim_apply_run(id, intruder).await?,
        "a live run keeps the slot"
    );
    // … and without the slot its writes are no-ops, for the payload AND the
    // clear (that is what keeps a superseded run from ending the stream).
    queue
        .mark_apply_progress(id, intruder, Some(&apply_run_frame(intruder, 40, 57)))
        .await?;
    queue.mark_apply_progress(id, intruder, None).await?;

    let state = queue.apply_run_state(id).await?.expect("run slot");
    assert_eq!(state.owner, Some(live), "ownership is unchanged");
    assert_eq!(
        state.progress.as_ref().map(|frame| frame.applied),
        Some(3),
        "the live run's counters are untouched"
    );
    assert_eq!(state.seq, 1, "the refused claim did not bump the counter");
    Ok(())
}

/// Issue #800: a claim whose process died is stolen, not locked forever. The
/// staleness cutoff comes from `ApplyProgress::STALE_AFTER`, so the test moves
/// the stamps into the past instead of sleeping (AGENTS.md §4).
///
/// Both stamps move, because since #911 the predicates compare the **newer** of
/// them: a dead run's lease renewal is as dead as its frames, so backdating only
/// the payload would model a run that is still renewing (which must NOT be
/// stolen — see `a_dead_payload_with_a_live_lease_is_not_stolen`).
#[tokio::test]
async fn a_stale_claim_is_stolen_by_the_next_apply() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-stale-steal").await?;

    let dead = ApplyRunId::new();
    assert!(queue.claim_apply_run(id, dead).await?);
    let mut stale = apply_run_frame(dead, 3, 57);
    stale.updated_at =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    queue.mark_apply_progress(id, dead, Some(&stale)).await?;
    backdate_claim_stamp(&pool, id, stale.updated_at).await?;

    let next = ApplyRunId::new();
    assert!(
        queue.claim_apply_run(id, next).await?,
        "a claim older than the staleness window is dead and must be stealable"
    );
    let state = queue.apply_run_state(id).await?.expect("run slot");
    assert_eq!(state.owner, Some(next), "the stealer owns the slot");
    assert_eq!(state.seq, 2, "and the run counter recorded the new run");
    assert_eq!(
        state.progress, None,
        "the claim clears the previous run's payload: a stolen frame would make \
         the stream close on its first read instead of following the new run"
    );
    Ok(())
}

/// Issue #800 review: a run that holds the slot but has **not published its
/// first frame yet** must not be displaced. Its payload is `NULL`, so the steal
/// predicate judges that owner by the claim instant (`apply_claim_at`, issue
/// #863) — never by "no payload means free".
#[tokio::test]
async fn a_claim_without_a_published_payload_is_not_stolen() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-claim-fresh").await?;

    let live = ApplyRunId::new();
    assert!(queue.claim_apply_run(id, live).await?);

    assert!(
        !queue.claim_apply_run(id, ApplyRunId::new()).await?,
        "a freshly claimed slot is live even without a payload"
    );

    let stale_before =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    sqlx::query("UPDATE ai_import.ai_import_job SET apply_claim_at = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(sql_ts(stale_before))
        .execute(&pool)
        .await?;

    let next = ApplyRunId::new();
    assert!(
        queue.claim_apply_run(id, next).await?,
        "a claim that never published is stealable once its own stamp is stale"
    );
    let state = queue.apply_run_state(id).await?.expect("run slot");
    assert_eq!(state.owner, Some(next));
    assert_eq!(state.seq, 2, "the steal bumped the counter");
    Ok(())
}

/// Issue #863 review: the age of an unpublished claim is **owner-scoped**, so
/// another run's late write cannot extend it.
///
/// The tempting column is the job row's `updated_at`, which the claim also
/// stamps — and which every run-scoped write bumps. A PREVIOUS apply's
/// post-apply write (its telemetry, or the applied-episode summary while that
/// was still a column — issue #864) lands after that apply released the slot,
/// so it can land after the next claim: judging the new owner by `updated_at`
/// would describe a dead run as fresher than it is, by exactly the gap to that
/// write, and delay the steal by the same amount.
///
/// This pins both halves of the cure: a late write does not move the claim
/// instant the refusal reports, and it does not delay the steal.
#[tokio::test]
async fn a_late_run_scoped_write_cannot_extend_a_claims_window() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-claim-owner-scoped").await?;

    let dead = ApplyRunId::new();
    assert!(queue.claim_apply_run(id, dead).await?);
    let claimed_at = queue
        .apply_run_state(id)
        .await?
        .expect("run slot")
        .owner_claimed_at
        .expect("the claim stamps its own instant");

    // A previous apply's post-apply write, landing after the claim took the
    // slot: it moves `updated_at` and nothing else.
    sqlx::query("UPDATE ai_import.ai_import_job SET updated_at = now() WHERE id = $1")
        .bind(id.as_uuid())
        .execute(&pool)
        .await?;

    assert_eq!(
        queue
            .apply_run_state(id)
            .await?
            .expect("run slot")
            .owner_claimed_at,
        Some(claimed_at),
        "a late run-scoped write must not move the reported claim instant"
    );

    // Now let the CLAIM itself go stale while the row stamp stays fresh: the
    // steal must follow the claim, or a dead owner could block for a second
    // window on the strength of somebody else's write.
    let stale_claim =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    sqlx::query("UPDATE ai_import.ai_import_job SET apply_claim_at = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(sql_ts(stale_claim))
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE ai_import.ai_import_job SET updated_at = now() WHERE id = $1")
        .bind(id.as_uuid())
        .execute(&pool)
        .await?;

    let next = ApplyRunId::new();
    assert!(
        queue.claim_apply_run(id, next).await?,
        "the steal follows the owner-scoped claim stamp, not a fresher row stamp"
    );
    Ok(())
}

/// Issue #911: a **schedule** apply publishes no progress frames, so its claim
/// stamp is the only aliveness it can offer. Renewing it keeps the slot past a
/// window that has already expired on that stamp — the exact state
/// `a_claim_without_a_published_payload_is_not_stolen` proves stealable
/// *without* the renewal.
#[tokio::test]
async fn renewing_a_claim_keeps_a_silent_run_alive() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-lease-renew").await?;

    let live = ApplyRunId::new();
    assert!(queue.claim_apply_run(id, live).await?);
    // The run has been executing for longer than the window. No payload
    // exists (a schedule merge publishes none), so the steal predicate falls
    // through to `apply_claim_at`.
    let silence =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    sqlx::query("UPDATE ai_import.ai_import_job SET apply_claim_at = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(sql_ts(silence))
        .execute(&pool)
        .await?;

    assert!(
        queue.renew_apply_run(id, live).await?,
        "the owner renews its own claim"
    );

    // The refusal now reports the refreshed silence, not the pre-renewal one.
    let state = queue.apply_run_state(id).await?.expect("run slot");
    let silence = state
        .owner_silence_at(jiff::Timestamp::now())
        .expect("a live owner always has an age");
    assert!(
        silence < ApplyProgress::STALE_AFTER,
        "the renewal must age the owner by its last proof of life, got {silence:?}"
    );
    assert!(
        !queue.claim_apply_run(id, ApplyRunId::new()).await?,
        "a renewed claim is not stealable although the run published no frame"
    );
    assert!(
        !queue
            .request_apply_run(id, ApplyRunId::new(), &apply_request())
            .await?,
        "nor can a second dispatch claim it"
    );
    Ok(())
}

/// Issue #911: the renewal and the payload are compared with `GREATEST`, so a
/// live run whose **frames** stopped is not stealable. A schedule apply is in
/// that state for its whole life — it publishes no frame at all, so its lease is
/// the only proof of life it can offer (a script apply additionally has
/// `ApplyRunHeartbeat` refreshing its payload, which is why the renewal there is
/// belt and braces rather than the only cover).
#[tokio::test]
async fn a_dead_payload_with_a_live_lease_is_not_stolen() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-lease-beats-frame").await?;

    let live = ApplyRunId::new();
    assert!(queue.request_apply_run(id, live, &apply_request()).await?);
    queue
        .begin_apply_run(id, ApplyRunId::new())
        .await?
        .expect("the requested run is adoptable");
    // A frame published long ago — older than the window on its own.
    let mut frame = apply_run_frame(live, 3, 57);
    frame.updated_at =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    queue.mark_apply_progress(id, live, Some(&frame)).await?;
    // …and a renewal now: the owner is demonstrably alive.
    assert!(
        queue.renew_apply_run(id, live).await?,
        "the owner renews its own claim"
    );

    assert!(
        !queue.claim_apply_run(id, ApplyRunId::new()).await?,
        "an old frame must not make a renewing run stealable"
    );
    assert!(
        !queue
            .request_apply_run(id, ApplyRunId::new(), &apply_request())
            .await?,
        "nor may a second dispatch claim the slot"
    );
    assert!(
        queue
            .begin_apply_run(id, ApplyRunId::new())
            .await?
            .is_none(),
        "nor may the poll hand it to a takeover — the predicate is the same one"
    );
    assert!(
        !queue.requested_apply_runs(10).await?.contains(&id),
        "the poll must not offer a row the takeover then refuses"
    );
    // And the refusal reports the renewal's silence, not the stale frame's.
    let silence = queue
        .apply_run_state(id)
        .await?
        .expect("run slot")
        .owner_silence_at(jiff::Timestamp::now())
        .expect("a live owner has an age");
    assert!(
        silence < ApplyProgress::STALE_AFTER,
        "the reported age must agree with the decision, got {silence:?}"
    );

    // Now the owner dies: both stamps age out and the slot becomes stealable.
    let both_dead =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    backdate_claim_stamp(&pool, id, both_dead).await?;
    let mut dead_frame = frame.clone();
    dead_frame.updated_at = both_dead;
    queue
        .mark_apply_progress(id, live, Some(&dead_frame))
        .await?;
    assert!(
        queue.claim_apply_run(id, ApplyRunId::new()).await?,
        "a dead owner is stealable again once nothing renewed it"
    );
    Ok(())
}

/// Issue #911: the fence. A run that was taken over cannot renew — it answers
/// `false` (the same shape as the run-fenced telemetry write), which is what
/// stops a displaced owner's renewal instead of letting it fight the new owner
/// for the slot.
#[tokio::test]
async fn a_taken_over_runs_renewal_reports_false() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-lease-takeover").await?;

    let dead = ApplyRunId::new();
    assert!(
        queue.request_apply_run(id, dead, &apply_request()).await?,
        "the free slot accepts the dispatched run"
    );
    let claimed = queue
        .begin_apply_run(id, ApplyRunId::new())
        .await?
        .expect("the requested run is adoptable");
    assert_eq!(claimed.run_id, dead, "adoption keeps the dispatched id");
    assert!(
        queue.renew_apply_run(id, dead).await?,
        "the owner renews the slot it holds"
    );

    // The owner went silent (a crashed replica): its stamp slides past the
    // window and the next poll takes the slot over under a fresh identity.
    let silence =
        jiff::Timestamp::now() - ApplyProgress::STALE_AFTER - SignedDuration::from_secs(1);
    sqlx::query("UPDATE ai_import.ai_import_job SET apply_claim_at = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(sql_ts(silence))
        .execute(&pool)
        .await?;
    let takeover = ApplyRunId::new();
    let taken = queue
        .begin_apply_run(id, takeover)
        .await?
        .expect("a run silent for longer than the window is taken over");
    assert_eq!(
        taken.run_id, takeover,
        "the takeover mints a new identity, so the dead owner's late writes fail the fence"
    );

    assert!(
        !queue.renew_apply_run(id, dead).await?,
        "a displaced run cannot renew a slot it lost"
    );
    assert!(
        queue.renew_apply_run(id, takeover).await?,
        "the new owner renews the slot it took over"
    );
    Ok(())
}

/// Issue #863: a claim made **before** the claim stamp existed carries `NULL`
/// there, so the refusal reports no age (the instant was never recorded) while
/// the steal keeps the pre-#863 fallback — the row stamp the claim always wrote.
/// A rolling deploy must not make such a live claim stealable.
#[tokio::test]
async fn a_pre_stamp_claim_reports_no_age_but_stays_protected() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());
    let id = succeeded_job(&queue, "user-apply-claim-pre-stamp").await?;

    let legacy = ApplyRunId::new();
    assert!(queue.claim_apply_run(id, legacy).await?);
    // Simulate the row an older API process left behind: a claim with no claim
    // instant, stamped only through `updated_at`.
    sqlx::query("UPDATE ai_import.ai_import_job SET apply_claim_at = NULL WHERE id = $1")
        .bind(id.as_uuid())
        .execute(&pool)
        .await?;

    let state = queue.apply_run_state(id).await?.expect("run slot");
    assert_eq!(
        state.owner_claimed_at, None,
        "the instant was never recorded, so no age is invented"
    );
    assert!(
        !queue.claim_apply_run(id, ApplyRunId::new()).await?,
        "a live pre-stamp claim is still judged by the row stamp, as before #863"
    );
    Ok(())
}

/// Issue #800: `AiImportJob.applied` is the persisted "already imported" fact,
/// derived from the apply telemetry the apply path records.
#[tokio::test]
async fn applied_tracks_the_recorded_apply_telemetry() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);
    let id = succeeded_job(&queue, "user-apply-applied-flag").await?;

    let before = queue.get(id).await?.expect("job exists");
    assert!(!before.applied, "a preview nobody applied is not imported");

    queue
        .record_telemetry(
            id,
            breakdown_core::ai::Telemetry {
                apply_state: breakdown_core::ai::TelemetryApplyState::Applied {
                    accept_as_is: true,
                    edit_distance: 0,
                },
                ..breakdown_core::ai::Telemetry::default()
            },
        )
        .await?;

    let after = queue.get(id).await?.expect("job exists");
    assert!(
        after.applied,
        "the recorded apply makes the job an applied one"
    );
    Ok(())
}

/// Issue #762: an apply can only ever run against a `succeeded` job, so the
/// adapter must refuse the payload for any other state — and it must not touch
/// the claim/lease columns while it does (an apply is not a worker transition).
#[tokio::test]
async fn apply_progress_is_refused_for_a_running_job_and_leaves_the_lease_alone() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());

    let request = make_enqueue_request("user-apply-progress-running");
    let id = request.id;
    queue.enqueue(request).await?;
    let claimed = queue.claim_next("worker-1").await?.expect("claimable");
    let lease_before: Option<jiff::Timestamp> =
        sqlx::query_scalar::<_, Option<infra::db_time::SqlTimestamp>>(
            "SELECT lease_expires_at FROM ai_import.ai_import_job WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&pool)
        .await?
        .map(infra::db_time::ts);

    // Issue #800: the claim is the gate, and a non-`succeeded` job has no slot
    // at all — so there is nothing an apply could write to.
    let run_id = ApplyRunId::new();
    assert!(
        !queue.claim_apply_run(id, run_id).await?,
        "a running job has no apply slot"
    );
    queue
        .mark_apply_progress(id, run_id, Some(&apply_run_frame(run_id, 1, 2)))
        .await?;

    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(
        job.apply_progress, None,
        "a running job never carries apply progress"
    );
    assert_eq!(job.status, JobStatus::Running, "the status is untouched");
    let (lease_after, worker_id): (Option<jiff::Timestamp>, Option<String>) =
        sqlx::query_as::<_, (Option<infra::db_time::SqlTimestamp>, Option<String>)>(
            "SELECT lease_expires_at, worker_id FROM ai_import.ai_import_job WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&pool)
        .await
        .map(|(lease, worker_id)| (lease.map(infra::db_time::ts), worker_id))?;
    assert_eq!(lease_after, lease_before, "the lease is not disturbed");
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-1"),
        "the claim owner is not disturbed"
    );
    assert_eq!(claimed.id, id);
    Ok(())
}

/// Issue #763: `succeeded` is terminal, so the job must not keep advertising the
/// stage it finished at. The last frame a worker publishes is
/// `storing_preview`, which every consumer then rendered forever — the stale
/// "Vorschau wird gespeichert …" line this issue removes.
#[tokio::test]
async fn mark_succeeded_clears_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress-succeeded");
    let id = request.id;
    queue.enqueue(request).await?;

    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::StoringPreview, 12, &["Ep. 3"]),
        )
        .await?;
    queue
        .mark_succeeded(id, "worker-1", "ai-preview/handle")
        .await?;

    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(
        job.progress, None,
        "a terminal job must not carry the stage it finished at"
    );
    Ok(())
}

/// Issue #763: the same holds for a dead-lettered job — `mark_failed` lands it
/// terminal, so the stage is cleared in that same statement.
#[tokio::test]
async fn dead_lettering_mark_failed_clears_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress-dead-letter");
    let id = request.id;
    queue.enqueue(request).await?;

    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::Extracting, 3, &["Ep. 3"]),
        )
        .await?;
    // A non-retryable failure is terminal by construction: no waiting for the
    // retry budget to run out.
    queue
        .mark_failed(
            id,
            "worker-1",
            "hopeless",
            Some("dependency.test"),
            false,
            None,
        )
        .await?;

    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(job.status, JobStatus::DeadLetter);
    assert_eq!(job.progress, None, "a dead letter has no live stage");
    Ok(())
}

/// Issue #763 (CodeRabbit review): a *retryable* failure that exhausts the
/// budget lands `dead_letter` through the same statement, so that path must
/// clear the stage too — the branch the non-retryable test above cannot reach.
#[tokio::test]
async fn budget_exhaustion_clears_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());

    let request = make_enqueue_request("user-progress-budget");
    let id = request.id;
    queue.enqueue(request).await?;
    let job = queue.get(id).await?.expect("job exists");
    let max_retries = job.max_retries;

    // Drive retryable failures until the budget is spent. Each round resets the
    // exponential backoff so the reclaim predicate is due — the wait itself is
    // never the thing under test.
    let mut status = JobStatus::Pending;
    for attempt in 1..=max_retries {
        let _claimed = queue
            .claim_next("worker-1")
            .await?
            .expect("a claimable attempt");
        queue
            .mark_progress(
                id,
                "worker-1",
                &progress(AiImportStage::Extracting, attempt, &["Ep. 3"]),
            )
            .await?;
        queue
            .mark_failed(
                id,
                "worker-1",
                "transient",
                Some("dependency.test"),
                true,
                None,
            )
            .await?;
        status = queue.get(id).await?.expect("job exists").status;
        if status == JobStatus::Failed {
            assert!(
                queue.get(id).await?.expect("job exists").progress.is_some(),
                "a backing-off attempt keeps its progress (attempt {attempt})"
            );
        }
        sqlx::query(
            "UPDATE ai_import.ai_import_job SET next_attempt_at = now() - interval '1 second' WHERE id = $1",
        )
        .bind(id.as_uuid())
        .execute(&pool)
        .await?;
    }

    assert_eq!(
        status,
        JobStatus::DeadLetter,
        "the last permitted retryable failure must dead-letter the job"
    );
    assert_eq!(
        queue.get(id).await?.expect("job exists").progress,
        None,
        "the dead-lettering statement must clear the stage"
    );
    Ok(())
}

/// Issue #763: a job whose payload is gone is terminal too.
#[tokio::test]
async fn mark_payload_unavailable_clears_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress-payload-gone");
    let id = request.id;
    queue.enqueue(request).await?;

    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::ExtractingText, 0, &[]),
        )
        .await?;
    queue
        .mark_payload_unavailable(
            id,
            "worker-1",
            "payload gone",
            Some("ai-import.payload-missing"),
        )
        .await?;

    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(job.status, JobStatus::PayloadUnavailable);
    assert_eq!(job.progress, None, "a payload-less job has no live stage");
    Ok(())
}

/// Issue #763: the retryable branch is deliberately excluded — a job that backs
/// off still has a future, so its last progress stays readable until the next
/// claim replaces it.
#[tokio::test]
async fn retryable_mark_failed_keeps_progress() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-progress-retryable");
    let id = request.id;
    queue.enqueue(request).await?;

    let _claimed = queue.claim_next("worker-1").await?.expect("claimable");
    queue
        .mark_progress(
            id,
            "worker-1",
            &progress(AiImportStage::Merging, 12, &["Ep. 3"]),
        )
        .await?;
    queue
        .mark_failed(
            id,
            "worker-1",
            "transient",
            Some("dependency.test"),
            true,
            None,
        )
        .await?;

    let job = queue.get(id).await?.expect("job exists");
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(
        job.progress.map(|progress| progress.stage),
        Some(AiImportStage::Merging),
        "a backing-off job keeps its progress until the next claim"
    );
    Ok(())
}
