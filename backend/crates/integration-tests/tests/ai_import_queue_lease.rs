// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Worker-lease recovery contract for the AI import queue (issue #177).
//!
//! `claim_next`/`claim_next_kind` must record the claiming worker and a lease
//! deadline, must not hand a leased job to a second worker, and must let a
//! third worker reclaim the job once the lease has expired — otherwise a
//! crashed worker strands its job in `running` forever.
//!
//! The tests are timing-safe: an "expired lease" is produced by claiming with
//! a zero-length lease window (`with_lease(Duration::ZERO)`), never by
//! sleeping, and no assertion compares a database timestamp against the test
//! process' clock.
//!
//! Raw SQL is used in exactly two deliberate categories:
//!   * reading back `worker_id` / `lease_expires_at` / `permit_id` / `status` /
//!     `next_attempt_at`, which are operational queue bookkeeping and not part
//!     of the `AiImportJob` view (same rationale as
//!     `ai_import_queue_telemetry.rs`);
//!   * one `UPDATE` that makes a retry backoff due, because the backoff
//!     deadline is computed in SQL (`now() + interval ...`) and no public API
//!     exposes it — the alternative would be sleeping out the backoff, which
//!     the deterministic-test rule forbids.
//!
//! Every state transition under test goes through the public `AiImportQueue`
//! API.

// Test-only lint suppressions: this file asserts contracts, so a violated
// expectation must abort the test rather than be threaded through a Result.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

// `unwrap`/`expect` on fixture setup and on claims the test just proved
// are present: a None here is a test-harness bug and must fail loudly.
mod fixtures;

use std::time::Duration;

use anyhow::Result;
use breakdown_core::ai::{
    AiImportEnqueueRequest, AiImportEnqueueResult, AiImportJobId, AiImportQueue, DocumentKind,
    JobStatus, SourceFormat, Telemetry,
};
use breakdown_core::shared::UserId;
use infra::ai::{PgAiConcurrencyLimiter, PgAiImportQueue};
use infra::db_time::{SqlTimestamp, ts};
use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

/// Seed a job row through the public `enqueue` API and return its id.
async fn seed_job(
    queue: &PgAiImportQueue,
    user: &str,
    dedup: &str,
    kind: DocumentKind,
) -> AiImportJobId {
    let id = AiImportJobId::new();
    let result = queue
        .enqueue(AiImportEnqueueRequest {
            // Issue #871: no breaker snapshot in this fixture — the job is
            // never breaker-filtered, which is the honest degradation.
            provider: None,
            model: None,
            id,
            user_id: UserId::from_sub(user),
            document_kind: kind,
            source_format: match kind {
                DocumentKind::Script => SourceFormat::Pdf,
                DocumentKind::Schedule => SourceFormat::Csv,
            },
            block_id: None,
            dedup_key: dedup.to_owned(),
            document_digest: "digest".to_owned(),
            source_handle: "handle".to_owned(),
            source_file_name: None,
            target: None,
        })
        .await
        .unwrap();
    match result {
        AiImportEnqueueResult::Enqueued(id) | AiImportEnqueueResult::Existing(id) => id,
    }
}

/// Read back the claim metadata. Kept as raw SQL on purpose: `worker_id`,
/// `lease_expires_at` and `permit_id` are operational claim bookkeeping and
/// are not exposed on the `AiImportJob` view.
async fn read_claim(pool: &PgPool, id: AiImportJobId) -> (Option<String>, Option<Timestamp>) {
    sqlx::query_as::<_, (Option<String>, Option<SqlTimestamp>)>(
        r#"
        SELECT worker_id, lease_expires_at
        FROM ai_import.ai_import_job
        WHERE id = $1
        "#,
    )
    .bind(id.as_uuid())
    .fetch_one(pool)
    .await
    .map(|(worker_id, lease_expires_at)| (worker_id, lease_expires_at.map(ts)))
    .unwrap()
}

#[tokio::test]
async fn claim_records_worker_id_and_lease_expiry() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(&queue, "lease-user", "lease-claim", DocumentKind::Script).await;

    let claimed = queue.claim_next("worker-a").await?.expect("job claimable");
    assert_eq!(claimed.id, id);
    assert_eq!(claimed.status, JobStatus::Running);

    let (worker_id, lease_expires_at) = read_claim(&pool, id).await;
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-a"),
        "a claim must record its owner"
    );
    // Only presence is asserted — comparing the database timestamp against the
    // test process' clock would make this test depend on clock agreement.
    // That a fresh lease is actually *live* is proven behaviourally by
    // `unexpired_lease_blocks_a_second_worker`.
    assert!(
        lease_expires_at.is_some(),
        "a claim must set a lease deadline"
    );
    Ok(())
}

/// The read side of the pre-call ownership guard (issue #1188):
/// `claim_is_held` answers for the row's **current** owner only, so a stale
/// owner is refused the moment another worker reclaimed the job — without
/// waiting for the heartbeat task to tick.
#[tokio::test]
async fn claim_is_held_follows_the_row_owner() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let live = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(&live, "guard-user", "guard-row", DocumentKind::Script).await;

    assert!(
        !live.claim_is_held(id, "worker-a").await?,
        "an unclaimed job is held by nobody"
    );

    let claimed = live.claim_next("worker-a").await?.expect("claimable");
    assert_eq!(claimed.id, id);
    assert!(live.claim_is_held(id, "worker-a").await?);
    assert!(
        !live.claim_is_held(id, "worker-b").await?,
        "a foreign worker must never be told it holds the claim"
    );

    // A terminal transition releases the claim, so the row stops speaking for
    // the worker it still names as its last owner.
    live.mark_succeeded(id, "worker-a", "preview-handle")
        .await?;
    assert!(
        !live.claim_is_held(id, "worker-a").await?,
        "a completed job holds no claim"
    );
    Ok(())
}

/// The lease-deadline half of the pre-call guard (issue #1202, ADR-046 P2):
/// a job row that still names this worker is NOT held once its lease
/// deadline has passed — the job is reclaimable, so the old owner must be
/// refused before another worker even claims it.
///
/// A zero-length lease is the deterministic expired-lease fixture used by this
/// file: `lease_expires_at = now() + 0`, and the guard's own transaction runs
/// with a `now()` at or after that instant, so no wall-clock sleep is needed.
#[tokio::test]
async fn claim_is_held_refuses_an_expired_lease_naming_this_worker() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let expired = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let recovering = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(
        &expired,
        "guard-user",
        "guard-expired-lease",
        DocumentKind::Script,
    )
    .await;

    let claimed = expired.claim_next("worker-a").await?.expect("claimable");
    assert_eq!(claimed.id, id);
    let (worker_id, _) = read_claim(&pool, id).await;
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-a"),
        "the row still names this worker"
    );
    assert!(
        !expired.claim_is_held(id, "worker-a").await?,
        "an expired lease is reclaimable and must refuse its old owner"
    );

    let reclaimed = recovering
        .claim_next("worker-b")
        .await?
        .expect("an expired lease must be reclaimable");
    assert_eq!(reclaimed.id, id);
    assert!(
        !expired.claim_is_held(id, "worker-a").await?,
        "the previous owner must be refused after the reclaim"
    );
    assert!(recovering.claim_is_held(id, "worker-b").await?);
    Ok(())
}

#[tokio::test]
async fn unexpired_lease_blocks_a_second_worker() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(&queue, "lease-user", "lease-block", DocumentKind::Script).await;

    let first = queue.claim_next("worker-a").await?.expect("job claimable");
    assert_eq!(first.id, id);

    assert!(
        queue.claim_next("worker-b").await?.is_none(),
        "a running job with a live lease must never be handed to a second worker"
    );

    let (worker_id, _) = read_claim(&pool, id).await;
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-a"),
        "the losing worker must not overwrite the owner"
    );
    Ok(())
}

#[tokio::test]
async fn expired_lease_is_reclaimed_by_another_worker() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    // A zero-length lease is already expired when the claim commits — this is
    // the deterministic stand-in for "worker-a crashed", with no sleeping.
    let crashing = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let recovering = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(
        &crashing,
        "lease-user",
        "lease-reclaim",
        DocumentKind::Script,
    )
    .await;

    let first = crashing.claim_next("worker-a").await?.expect("claimable");
    assert_eq!(first.id, id);

    let reclaimed = recovering
        .claim_next("worker-b")
        .await?
        .expect("an expired lease must make the job claimable again");
    assert_eq!(reclaimed.id, id, "recovery must reclaim the same job");

    let (worker_id, lease_expires_at) = read_claim(&pool, id).await;
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-b"),
        "reclaim must transfer ownership"
    );
    assert!(
        lease_expires_at.is_some(),
        "reclaim must install a fresh lease"
    );
    // The renewed lease being *live* is asserted behaviourally: a third worker
    // must now be locked out.
    assert!(
        recovering.claim_next("worker-c").await?.is_none(),
        "the lease installed by reclaim must block the next worker"
    );
    Ok(())
}

#[tokio::test]
async fn claim_next_kind_applies_the_same_lease_semantics() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let crashing = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let live = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(&crashing, "kind-user", "kind-lease", DocumentKind::Schedule).await;

    let first = crashing
        .claim_next_kind("worker-a", DocumentKind::Schedule)
        .await?
        .expect("claimable");
    assert_eq!(first.id, id);

    assert!(
        live.claim_next_kind("worker-b", DocumentKind::Script)
            .await?
            .is_none(),
        "the kind filter must still apply to expired-lease recovery"
    );

    let reclaimed = live
        .claim_next_kind("worker-b", DocumentKind::Schedule)
        .await?
        .expect("expired lease must be reclaimable by the matching kind");
    assert_eq!(reclaimed.id, id);

    assert!(
        live.claim_next_kind("worker-c", DocumentKind::Schedule)
            .await?
            .is_none(),
        "the renewed lease must block the next worker"
    );
    Ok(())
}

#[tokio::test]
async fn pending_and_retryable_failed_jobs_remain_claimable() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(&queue, "retry-user", "retry-lease", DocumentKind::Script).await;

    // Pending is claimable (baseline preserved by the new predicate).
    assert_eq!(
        queue.claim_next("worker-a").await?.map(|job| job.id),
        Some(id)
    );

    // A retryable failure releases the claim and schedules a backoff.
    queue
        .mark_failed(id, "worker-a", "transient upstream", None, true, None)
        .await?;
    let (worker_id, lease_expires_at) = read_claim(&pool, id).await;
    assert_eq!(worker_id, None, "a failed job must hold no claim");
    assert_eq!(
        lease_expires_at, None,
        "a failed job must hold no lease, so reclaim cannot resurrect it early"
    );

    // Backoff not yet due → not claimable.
    assert!(
        queue.claim_next("worker-b").await?.is_none(),
        "a backing-off failed job must not be claimable before next_attempt_at"
    );

    // Make the backoff due. The deadline is computed in SQL and no public API
    // exposes it, so this is the one direct write in this file (see the module
    // docs) — sleeping out the backoff would violate the deterministic-test
    // rule.
    sqlx::query(
        r#"
        UPDATE ai_import.ai_import_job
        SET next_attempt_at = now() - interval '1 minute'
        WHERE id = $1
        "#,
    )
    .bind(id.as_uuid())
    .execute(&pool)
    .await?;

    let retried = queue
        .claim_next("worker-b")
        .await?
        .expect("a due retryable failure must be claimable");
    assert_eq!(retried.id, id);
    assert_eq!(retried.retries, 1);
    Ok(())
}

/// Issue #222: a permanent processing error is terminalized via
/// `mark_failed(..., retryable = false)`. The job must leave `running`
/// immediately (claim + lease + permit link cleared, no backoff scheduled)
/// and must never become claimable again — it is `dead_letter`, not `failed`.
///
/// The permit link is attached *after* `claim_next` (which nulls `permit_id`
/// itself, issue #180) so the assertion proves `mark_failed` performs the
/// cleanup rather than inheriting it from the claim.
#[tokio::test]
async fn permanent_failure_dead_letters_and_releases_the_claim() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let limiter = PgAiConcurrencyLimiter::new(pool.clone(), 1, 1)?;
    let id = seed_job(
        &queue,
        "permanent-user",
        "permanent-lease",
        DocumentKind::Schedule,
    )
    .await;

    let job = queue.claim_next("worker-a").await?.expect("claimable");
    // A real permit, attached after the claim: the terminal write must clear
    // the link itself, not inherit `permit_id = NULL` from `claim_next`.
    let permit = limiter
        .try_acquire_as(job.user_id.as_str(), "worker-a")
        .await?
        .expect("slot available for the claimed job");
    queue.attach_permit(id, "worker-a", permit.id()).await?;
    assert_eq!(
        job_permit_id(&pool, id).await,
        Some(permit.id()),
        "the permit must be linked to the claim before the terminal write"
    );

    queue
        .mark_failed(id, "worker-a", "rejected API key", None, false, None)
        .await?;

    let (worker_id, lease_expires_at) = read_claim(&pool, id).await;
    assert_eq!(
        worker_id, None,
        "a dead-lettered job must hold no claim, so it cannot be reclaimed"
    );
    assert_eq!(
        lease_expires_at, None,
        "a dead-lettered job must hold no lease"
    );
    assert_eq!(
        job_permit_id(&pool, id).await,
        None,
        "the terminal write must clear the attached permit link"
    );

    let (status, next_attempt_at) = read_status_and_next_attempt(&pool, id).await;
    assert_eq!(
        status, "dead_letter",
        "a non-retryable failure must land in dead_letter, not failed"
    );
    assert_eq!(
        next_attempt_at, None,
        "a dead-lettered job must schedule no retry backoff"
    );

    assert!(
        queue.claim_next("worker-b").await?.is_none(),
        "a dead-lettered job must never be claimable, even once backoff is due"
    );
    Ok(())
}

/// Read back the permit link on a job. Kept as raw SQL on purpose:
/// `permit_id` is operational claim bookkeeping not exposed on the
/// `AiImportJob` view (same rationale as `read_claim`).
async fn job_permit_id(pool: &PgPool, id: AiImportJobId) -> Option<Uuid> {
    sqlx::query_scalar(
        r#"
        SELECT permit_id
        FROM ai_import.ai_import_job
        WHERE id = $1
        "#,
    )
    .bind(id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Read back `status` and `next_attempt_at` for the permanent-failure
/// assertion. Both are persisted queue bookkeeping not exposed on the
/// `AiImportJob` view (same rationale as the other raw reads in this file).
async fn read_status_and_next_attempt(
    pool: &PgPool,
    id: AiImportJobId,
) -> (String, Option<Timestamp>) {
    sqlx::query_as::<_, (String, Option<SqlTimestamp>)>(
        r#"
        SELECT status, next_attempt_at
        FROM ai_import.ai_import_job
        WHERE id = $1
        "#,
    )
    .bind(id.as_uuid())
    .fetch_one(pool)
    .await
    .map(|(status, next_attempt_at)| (status, next_attempt_at.map(ts)))
    .unwrap()
}

#[tokio::test]
async fn success_releases_the_claim() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let id = seed_job(&queue, "done-user", "done-lease", DocumentKind::Script).await;

    queue.claim_next("worker-a").await?.expect("claimable");
    queue
        .mark_succeeded(id, "worker-a", "preview-handle")
        .await?;

    let (worker_id, lease_expires_at) = read_claim(&pool, id).await;
    assert_eq!(worker_id, None, "a succeeded job must hold no claim");
    assert_eq!(lease_expires_at, None, "a succeeded job must hold no lease");

    assert!(
        queue.claim_next("worker-b").await?.is_none(),
        "a succeeded job must never be reclaimed, even with a zero lease window"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Owner fencing
//
// Reclaiming an expired lease means two workers can briefly run the same job.
// The displaced worker must not be able to write its now-stale result over the
// new owner's state.
// ---------------------------------------------------------------------------

/// Read the fields a stale write would corrupt.
async fn read_state(pool: &PgPool, id: AiImportJobId) -> (String, Option<String>, Option<String>) {
    sqlx::query_as(
        r#"
        SELECT status, worker_id, preview_handle
        FROM ai_import.ai_import_job
        WHERE id = $1
        "#,
    )
    .bind(id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn displaced_worker_cannot_succeed_a_reclaimed_job() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let crashing = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let recovering = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(
        &crashing,
        "fence-user",
        "fence-success",
        DocumentKind::Script,
    )
    .await;

    crashing.claim_next("worker-a").await?.expect("claimable");
    recovering
        .claim_next("worker-b")
        .await?
        .expect("expired lease is reclaimable");

    // worker-a is still running and now finishes with a stale result.
    let stale = recovering
        .mark_succeeded(id, "worker-a", "stale-handle")
        .await;
    assert!(
        matches!(
            stale,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "a displaced worker must be rejected with Conflict, got {stale:?}"
    );

    let (status, worker_id, preview_handle) = read_state(&pool, id).await;
    assert_eq!(status, "running", "the new owner's job must stay running");
    assert_eq!(worker_id.as_deref(), Some("worker-b"));
    assert_eq!(
        preview_handle, None,
        "the stale preview handle must never be stored"
    );

    // The rightful owner still completes normally.
    recovering
        .mark_succeeded(id, "worker-b", "good-handle")
        .await?;
    let (status, _, preview_handle) = read_state(&pool, id).await;
    assert_eq!(status, "succeeded");
    assert_eq!(preview_handle.as_deref(), Some("good-handle"));
    Ok(())
}

#[tokio::test]
async fn displaced_worker_cannot_fail_a_reclaimed_job() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let crashing = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let recovering = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(
        &crashing,
        "fence-user",
        "fence-failure",
        DocumentKind::Script,
    )
    .await;

    crashing.claim_next("worker-a").await?.expect("claimable");
    recovering.claim_next("worker-b").await?.expect("reclaim");

    let stale = recovering
        .mark_failed(id, "worker-a", "stale timeout", None, true, None)
        .await;
    assert!(
        matches!(
            stale,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "a displaced worker must not fail the new owner's job, got {stale:?}"
    );

    let job = recovering.get(id).await?.expect("job exists");
    assert_eq!(
        job.status,
        JobStatus::Running,
        "a stale failure must not knock the job out of running"
    );
    assert_eq!(job.retries, 0, "a stale failure must not burn a retry");
    Ok(())
}

#[tokio::test]
async fn displaced_worker_cannot_renew_a_reclaimed_lease() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let crashing = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let recovering = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(
        &crashing,
        "fence-user",
        "fence-heartbeat",
        DocumentKind::Script,
    )
    .await;

    crashing.claim_next("worker-a").await?.expect("claimable");
    recovering.claim_next("worker-b").await?.expect("reclaim");

    let stale = recovering.mark_running(id, "worker-a").await;
    assert!(
        matches!(
            stale,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "a heartbeat must not let a displaced worker steal the claim back, got {stale:?}"
    );

    let (_, worker_id, _) = read_state(&pool, id).await;
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-b"),
        "ownership must remain with the reclaiming worker"
    );

    // The rightful owner's heartbeat still works.
    recovering.mark_running(id, "worker-b").await?;
    Ok(())
}

#[tokio::test]
async fn lifecycle_writes_on_a_terminal_job_are_rejected() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(&queue, "fence-user", "fence-terminal", DocumentKind::Script).await;

    queue.claim_next("worker-a").await?.expect("claimable");
    queue.mark_succeeded(id, "worker-a", "handle").await?;

    // A duplicate delivery of the same completion must not resurrect the job:
    // the claim was released, so even its original owner is fenced out.
    let duplicate = queue.mark_succeeded(id, "worker-a", "handle-again").await;
    assert!(
        matches!(
            duplicate,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "a completed job must not accept a second completion, got {duplicate:?}"
    );

    let (status, _, preview_handle) = read_state(&pool, id).await;
    assert_eq!(status, "succeeded");
    assert_eq!(
        preview_handle.as_deref(),
        Some("handle"),
        "the original result must survive a duplicate completion"
    );
    Ok(())
}

#[tokio::test]
async fn displaced_worker_cannot_overwrite_telemetry() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let crashing = PgAiImportQueue::new(pool.clone()).with_lease(Duration::ZERO);
    let recovering = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_mins(15));
    let id = seed_job(
        &crashing,
        "fence-user",
        "fence-telemetry",
        DocumentKind::Script,
    )
    .await;

    crashing.claim_next("worker-a").await?.expect("claimable");
    recovering.claim_next("worker-b").await?.expect("reclaim");

    // The new owner records its telemetry.
    recovering
        .record_worker_telemetry(
            id,
            "worker-b",
            Telemetry {
                doc_kind: Some(DocumentKind::Script),
                chunk_count: 42,
                ..Telemetry::default()
            },
        )
        .await?;

    // The displaced worker then finishes and tries to record its own numbers.
    // mark_succeeded would be rejected, but an unfenced telemetry write would
    // already have committed metrics describing discarded work.
    let stale = recovering
        .record_worker_telemetry(
            id,
            "worker-a",
            Telemetry {
                doc_kind: Some(DocumentKind::Script),
                chunk_count: 7,
                ..Telemetry::default()
            },
        )
        .await;
    assert!(
        matches!(
            stale,
            Err(breakdown_core::error::DomainError::Conflict { .. })
        ),
        "a displaced worker must not overwrite telemetry, got {stale:?}"
    );

    let chunk_count: (i32,) =
        sqlx::query_as("SELECT chunk_count FROM ai_import.ai_import_job WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        chunk_count.0, 42,
        "the reclaiming worker's telemetry must survive"
    );
    Ok(())
}

#[tokio::test]
async fn heartbeat_keeps_a_long_job_claimable_by_its_owner() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    // A 30s lease with a heartbeat renewing it: the point is that the renewal
    // moves the deadline forward, which is asserted behaviourally (a second
    // worker stays locked out) rather than by sleeping out the window.
    let queue = PgAiImportQueue::new(pool.clone()).with_lease(Duration::from_secs(30));
    let id = seed_job(&queue, "hb-user", "hb-job", DocumentKind::Script).await;

    queue.claim_next("worker-a").await?.expect("claimable");
    let (_, first_lease) = read_claim(&pool, id).await;
    let first_lease = first_lease.expect("claim sets a lease");

    // An explicit heartbeat, as the background task would issue it.
    queue.mark_running(id, "worker-a").await?;

    let (worker_id, renewed_lease) = read_claim(&pool, id).await;
    assert_eq!(
        worker_id.as_deref(),
        Some("worker-a"),
        "a heartbeat must not change ownership"
    );
    let renewed_lease = renewed_lease.expect("heartbeat keeps a lease");
    // Both timestamps come from the same Postgres clock, so comparing them to
    // each other (never to the test process' clock) stays deterministic.
    assert!(
        renewed_lease >= first_lease,
        "a heartbeat must push the lease deadline forward, not backwards"
    );
    assert!(
        queue.claim_next("worker-b").await?.is_none(),
        "the renewed lease must keep other workers out"
    );
    Ok(())
}
