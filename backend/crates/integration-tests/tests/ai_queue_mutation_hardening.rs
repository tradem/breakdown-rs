// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! P3.7 — Postgres integration tests for PgAiImportQueue.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

mod fixtures;

use std::time::Duration;

use anyhow::Result;
use breakdown_core::ai::{
    AiImportEnqueueRequest, AiImportEnqueueResult, AiImportJobId, AiImportQueue, DocumentKind,
};
use breakdown_core::ai::{JobStatus, Telemetry, TelemetryApplyState};
use infra::ai::queue::PgAiImportQueue;
use uuid::Uuid;

fn make_enqueue_request(user_id: &str, kind: DocumentKind) -> AiImportEnqueueRequest {
    AiImportEnqueueRequest {
        // Issue #871: no breaker snapshot in this fixture — the job is
        // never breaker-filtered, which is the honest degradation.
        provider: None,
        model: None,
        id: AiImportJobId::new(),
        user_id: breakdown_core::shared::UserId::from_sub(user_id),
        document_kind: kind,
        source_format: breakdown_core::ai::SourceFormat::Csv,
        block_id: None,
        dedup_key: format!("dedup-{user_id}-{}", Uuid::now_v7()),
        document_digest: format!("digest-{}", Uuid::now_v7()),
        source_handle: format!("handle-{}", Uuid::now_v7()),
        source_file_name: None,
        target: None,
    }
}

#[tokio::test]
async fn lease_window_returns_some() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);
    let window = queue.lease_window();
    assert!(window.is_some(), "lease_window should return Some");
    assert!(
        window.unwrap() > Duration::ZERO,
        "lease_window must be positive"
    );
    Ok(())
}

#[tokio::test]
async fn enqueue_and_get_roundtrip() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let id = request.id;

    let result = queue.enqueue(request).await?;
    match result {
        AiImportEnqueueResult::Enqueued(queued_id) => {
            assert_eq!(queued_id, id);
        }
        other => panic!("expected Enqueued, got {other:?}"),
    }

    let job = queue.get(id).await?;
    assert!(job.is_some(), "job should be retrievable after enqueue");
    let job = job.unwrap();
    assert_eq!(job.status, JobStatus::Pending);

    Ok(())
}

#[tokio::test]
async fn claim_next_returns_pending_job() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let claimed = queue.claim_next("worker-1").await?;
    assert!(claimed.is_some(), "should claim the pending job");

    let job = claimed.unwrap();
    assert_eq!(job.status, JobStatus::Running);
    assert_eq!(job.retries, 0);

    Ok(())
}

#[tokio::test]
async fn claim_next_returns_none_when_empty() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let claimed = queue.claim_next("worker-1").await?;
    assert!(claimed.is_none(), "should return None for empty queue");

    Ok(())
}

#[tokio::test]
async fn claim_next_kind_filters_by_document_kind() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let claimed = queue
        .claim_next_kind("worker-1", DocumentKind::Schedule)
        .await?;
    assert!(claimed.is_none(), "should not claim job with wrong kind");

    let claimed = queue
        .claim_next_kind("worker-1", DocumentKind::Script)
        .await?;
    assert!(claimed.is_some(), "should claim job with correct kind");

    Ok(())
}

#[tokio::test]
async fn claim_next_reconciling_returns_job_and_none_for_pending() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let (job, orphan) = queue
        .claim_next_reconciling("worker-1")
        .await?
        .expect("should claim");
    assert_eq!(job.status, JobStatus::Running);
    assert!(orphan.is_none(), "no orphan for fresh claim");

    Ok(())
}

#[tokio::test]
async fn claim_next_kind_reconciling_filters_by_kind() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let claimed = queue
        .claim_next_kind_reconciling("worker-1", DocumentKind::Schedule)
        .await?;
    assert!(claimed.is_none());

    let claimed = queue
        .claim_next_kind_reconciling("worker-1", DocumentKind::Script)
        .await?;
    assert!(claimed.is_some());

    Ok(())
}

#[tokio::test]
async fn attach_permit_succeeds_for_owned_claim() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");
    let permit_id = Uuid::now_v7();

    let result = queue.attach_permit(job.id, "worker-1", permit_id).await;
    assert!(result.is_ok(), "attach_permit should succeed for owner");

    // Verify the permit link is persisted
    let row: (Option<Uuid>,) =
        sqlx::query_as("SELECT permit_id FROM ai_import.ai_import_job WHERE id = $1")
            .bind(job.id.as_uuid())
            .fetch_one(&pool)
            .await?;
    assert_eq!(row.0, Some(permit_id), "permit link should be persisted");

    Ok(())
}

#[tokio::test]
async fn release_claim_returns_job_to_pending() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let id = request.id;
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");
    assert_eq!(job.status, JobStatus::Running);

    queue.release_claim(job.id, "worker-1").await?;

    let job = queue.get(id).await?.expect("job should exist");
    assert_eq!(job.status, JobStatus::Pending);

    Ok(())
}

#[tokio::test]
async fn mark_running_extends_lease() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");

    let result = queue.mark_running(job.id, "worker-1").await;
    assert!(result.is_ok(), "mark_running should succeed for owner");

    Ok(())
}

#[tokio::test]
async fn mark_succeeded_sets_succeeded_status() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let id = request.id;
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");
    queue
        .mark_succeeded(job.id, "worker-1", "preview-handle")
        .await?;

    let job = queue.get(id).await?.expect("job should exist");
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.preview_handle, Some("preview-handle".into()));

    Ok(())
}

#[tokio::test]
async fn mark_failed_sets_failed_status_and_increments_retries() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let id = request.id;
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");
    assert_eq!(job.retries, 0);

    queue
        .mark_failed(job.id, "worker-1", "something went wrong", None, true, None)
        .await?;

    let job = queue.get(id).await?.expect("job should exist");
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(job.retries, 1);
    assert_eq!(job.last_error, Some("something went wrong".into()));
    // A code-less writer leaves the attempt's code unset (absence branch).
    let attempt = job.attempts.first().expect("attempt history is populated");
    assert_eq!(attempt.code, None);

    Ok(())
}

#[tokio::test]
async fn mark_failed_persists_the_attempt_error_code() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let id = request.id;
    queue.enqueue(request).await?;

    queue.claim_next("worker-1").await?.expect("should claim");
    queue
        .mark_failed(
            id,
            "worker-1",
            "dependency authentication failed: invalid token",
            Some("dependency.auth-failed"),
            false,
            // A permanent rejection carries no hint, so the ladder is unchanged.
            None,
        )
        .await?;

    let job = queue.get(id).await?.expect("job should exist");
    let attempt = job
        .attempts
        .first()
        .expect("the single-job read must populate the attempt history");
    // The stable identity the client localizes on...
    assert_eq!(attempt.code.as_deref(), Some("dependency.auth-failed"));
    // ...stays a separate field from the human-readable summary.
    assert_eq!(
        attempt.error_summary.as_deref(),
        Some("dependency authentication failed: invalid token")
    );

    Ok(())
}

/// The retry delay the failure statement wrote, in whole seconds.
///
/// Read as `next_attempt_at - updated_at`, **not** against a fresh `now()`. Both
/// columns are set from the same `now()` inside one statement, so their
/// difference is exactly the planned delay no matter how long the test takes
/// between the write and the read — the elapsed-time budget this assertion used
/// to carry is gone (AGENTS.md §4: no wall-clock gating).
async fn planned_retry_delay_secs(pool: &sqlx::PgPool, id: AiImportJobId) -> Result<i64> {
    let secs: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT floor(EXTRACT(EPOCH FROM (next_attempt_at - updated_at)))::bigint
        FROM ai_import.ai_import_job
        WHERE id = $1
        "#,
    )
    .bind(id.as_uuid())
    .fetch_one(pool)
    .await?;
    Ok(secs.unwrap_or(0))
}

/// Issue #926: a provider-requested wait is a FLOOR on the job-level ladder, and
/// it is clamped so a provider cannot freeze the queue.
///
/// Three points, all analytic (no sleeping): below the ladder, between ladder and
/// ceiling, and beyond the ceiling.
#[tokio::test]
async fn mark_failed_uses_the_provider_hint_as_a_floor_on_the_ladder() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;

    // The ladder for the first retry is exactly `1 min * 2^0` = 60 s.
    for (hint, expected, why) in [
        (
            Some(Duration::from_secs(1)),
            60_i64,
            "a hint below the ladder is ignored",
        ),
        (None, 60, "no hint keeps the pre-#926 ladder unchanged"),
        (
            Some(Duration::from_secs(600)),
            600,
            "a hint above the ladder becomes the wait",
        ),
        (
            Some(Duration::from_hours(24)),
            6 * 60 * 60,
            "a 24 h hint is clamped to the ladder's own 6 h ceiling",
        ),
    ] {
        let queue = PgAiImportQueue::new(pool.clone());
        let request = make_enqueue_request("user-1", DocumentKind::Script);
        let id = request.id;
        queue.enqueue(request).await?;
        queue.claim_next("worker-1").await?.expect("should claim");

        queue
            .mark_failed(
                id,
                "worker-1",
                "service unavailable: LLM provider returned HTTP 429 Too Many Requests",
                Some("ai-import.llm-provider-unavailable"),
                true,
                hint,
            )
            .await?;

        let actual = planned_retry_delay_secs(&pool, id).await?;
        // Exact, with no tolerance window: both timestamps come from the same
        // `now()` in the failure statement, so the difference IS the planned
        // delay.
        assert_eq!(
            actual, expected,
            "{why}: the statement must plan exactly {expected}s, got {actual}s"
        );
    }

    Ok(())
}

#[tokio::test]
async fn mark_payload_unavailable_sets_terminal_status() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let id = request.id;
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");
    queue
        .mark_payload_unavailable(job.id, "worker-1", "payload gone", None)
        .await?;

    let job = queue.get(id).await?.expect("job should exist");
    assert_eq!(job.status, JobStatus::PayloadUnavailable);

    Ok(())
}

#[tokio::test]
async fn record_worker_telemetry_succeeds() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");

    let telemetry = Telemetry {
        provider: Some(breakdown_core::ai::LlmProvider::OpenAI),
        model: Some("gpt-4o".into()),
        doc_kind: Some(DocumentKind::Script),
        chunk_count: 10,
        tokens_in: 1000,
        tokens_out: 500,
        cached_tokens_in: 0,
        energy_millijoules: 0,
        latency_total: 1234,
        cost: None,
        apply_state: TelemetryApplyState::default(),
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
        // No Decision Model outcome in this fixture (issue #767); the
        // dedicated test below proves the persisted round trip.
        decision: None,
    };

    let result = queue
        .record_worker_telemetry(job.id, "worker-1", telemetry)
        .await;
    assert!(result.is_ok(), "record_worker_telemetry should succeed");

    Ok(())
}

/// Issue #767: the decision outcome is persisted in its own JSONB column by the
/// SAME owner-fenced completion write as the extraction counters, and decodes
/// back onto the job view. This is what a client reads to answer "which
/// Decision Model ran — and if none did, why?".
#[tokio::test]
async fn record_worker_telemetry_persists_the_decision_outcome() -> Result<()> {
    use breakdown_core::ai::{DecisionOutcome, DecisionTelemetry, LlmProvider};

    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;
    let job = queue.claim_next("worker-1").await?.expect("should claim");

    let telemetry = Telemetry {
        provider: Some(LlmProvider::OpenAI),
        model: Some("gpt-4o".into()),
        doc_kind: Some(DocumentKind::Script),
        chunk_count: 3,
        tokens_in: 900,
        tokens_out: 300,
        cached_tokens_in: 0,
        energy_millijoules: 0,
        latency_total: 800,
        cost: None,
        apply_state: TelemetryApplyState::default(),
        scenes_detected: 3,
        scenes_extracted: 3,
        scenes_synthesized: 0,
        decision: Some(DecisionTelemetry {
            provider: Some(LlmProvider::Neuralwatt),
            model: Some("glm-5.3".into()),
            outcome: DecisionOutcome::ScoringFailed,
            failed_rows: 2,
        }),
    };
    queue
        .record_worker_telemetry(job.id, "worker-1", telemetry)
        .await?;

    let read = queue.get(job.id).await?.expect("job row is readable");
    let decision = read
        .decision_telemetry
        .expect("the decision outcome survives the round trip");
    assert_eq!(decision.outcome, DecisionOutcome::ScoringFailed);
    assert_eq!(decision.failed_rows, 2);
    assert_eq!(decision.provider, Some(LlmProvider::Neuralwatt));
    assert_eq!(decision.model.as_deref(), Some("glm-5.3"));

    Ok(())
}

/// Issue #767 (review): the decision outcome describes ONE attempt, so it must
/// never outlive it. The completion write runs before `mark_succeeded`, so a
/// crash in between leaves the column set on a job that is still `running` and
/// later reclaimed — the next attempt must not inherit that verdict.
#[tokio::test]
async fn a_reclaimed_attempt_never_inherits_the_previous_decision_outcome() -> Result<()> {
    use breakdown_core::ai::{DecisionOutcome, DecisionTelemetry, LlmProvider};

    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());

    queue
        .enqueue(make_enqueue_request("user-1", DocumentKind::Script))
        .await?;
    let job = queue.claim_next("worker-1").await?.expect("should claim");
    queue
        .record_worker_telemetry(
            job.id,
            "worker-1",
            Telemetry {
                provider: Some(LlmProvider::OpenAI),
                model: Some("gpt-4o".into()),
                doc_kind: Some(DocumentKind::Script),
                chunk_count: 1,
                tokens_in: 1,
                tokens_out: 1,
                cached_tokens_in: 0,
                energy_millijoules: 0,
                latency_total: 1,
                cost: None,
                apply_state: TelemetryApplyState::default(),
                scenes_detected: 1,
                scenes_extracted: 1,
                scenes_synthesized: 0,
                decision: Some(DecisionTelemetry {
                    provider: Some(LlmProvider::Neuralwatt),
                    model: Some("glm-5.3".into()),
                    outcome: DecisionOutcome::Ran,
                    failed_rows: 0,
                }),
            },
        )
        .await?;

    // The completion write landed but `mark_succeeded` never did: the worker
    // died, the lease lapsed, and another worker reclaims the job.
    sqlx::query(
        "UPDATE ai_import.ai_import_job \
         SET lease_expires_at = now() - make_interval(secs => 1) \
         WHERE id = $1",
    )
    .bind(job.id.as_uuid())
    .execute(&pool)
    .await?;
    let reclaimed = queue
        .claim_next("worker-2")
        .await?
        .expect("the expired claim is reclaimable");
    assert_eq!(reclaimed.id, job.id);
    assert!(
        reclaimed.decision_telemetry.is_none(),
        "a fresh attempt must not show the previous attempt's outcome"
    );

    // A terminal failure is not an attempt that produced an outcome either.
    queue
        .record_worker_telemetry(
            job.id,
            "worker-2",
            Telemetry {
                decision: Some(DecisionTelemetry {
                    provider: None,
                    model: None,
                    outcome: DecisionOutcome::SkippedNoConfig,
                    failed_rows: 0,
                }),
                ..Telemetry::default()
            },
        )
        .await?;
    queue
        .mark_failed(job.id, "worker-2", "boom", None, false, None)
        .await?;
    let failed = queue.get(job.id).await?.expect("job row is readable");
    assert!(failed.decision_telemetry.is_none());

    Ok(())
}

#[tokio::test]
async fn record_telemetry_succeeds_for_terminal_job() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");
    queue.mark_succeeded(job.id, "worker-1", "preview").await?;

    let telemetry = Telemetry {
        provider: Some(breakdown_core::ai::LlmProvider::OpenAI),
        model: Some("gpt-4o".into()),
        doc_kind: Some(DocumentKind::Script),
        chunk_count: 10,
        tokens_in: 1000,
        tokens_out: 500,
        cached_tokens_in: 0,
        energy_millijoules: 0,
        latency_total: 1234,
        cost: None,
        apply_state: TelemetryApplyState::default(),
        scenes_detected: 0,
        scenes_extracted: 0,
        scenes_synthesized: 0,
        // No Decision Model outcome in this fixture (issue #767); the
        // dedicated test below proves the persisted round trip.
        decision: None,
    };

    let result = queue.record_telemetry(job.id, telemetry).await;
    assert!(result.is_ok(), "record_telemetry should succeed");

    Ok(())
}

#[tokio::test]
async fn owner_fenced_operations_fail_for_wrong_worker() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let job = queue.claim_next("worker-1").await?.expect("should claim");

    let result = queue.mark_running(job.id, "worker-2").await;
    assert!(result.is_err(), "wrong worker should fail");

    let result = queue.mark_succeeded(job.id, "worker-2", "preview").await;
    assert!(result.is_err(), "wrong worker should fail mark_succeeded");

    let result = queue
        .mark_failed(job.id, "worker-2", "error", None, true, None)
        .await;
    assert!(result.is_err(), "wrong worker should fail mark_failed");

    Ok(())
}

#[tokio::test]
async fn concurrent_claims_do_not_double_claim() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    queue.enqueue(request).await?;

    let job1 = queue.claim_next("worker-1").await?.expect("first claim");
    let job2 = queue.claim_next("worker-2").await?;
    assert!(job2.is_none(), "should not double-claim");

    queue.release_claim(job1.id, "worker-1").await?;
    let job3 = queue
        .claim_next("worker-2")
        .await?
        .expect("re-claim after release");
    assert_eq!(job3.id, job1.id);

    Ok(())
}

/// `FOR UPDATE SKIP LOCKED` under a deterministic open transaction (ADR-044):
/// a pending job whose row is locked by another transaction is skipped
/// (claim answers `Ok(None)`), and the same claim succeeds once the lock is
/// released — no `tokio::join!` scheduling race.
#[tokio::test]
async fn claim_next_skips_row_locked_by_open_transaction() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool.clone());

    let request = make_enqueue_request("user-1", DocumentKind::Script);
    let job_id = request.id;
    queue.enqueue(request).await?;

    // Transaction A holds the row lock for the whole claim attempt.
    let mut tx_a = pool.begin().await?;
    sqlx::query("SELECT id FROM ai_import.ai_import_job WHERE id = $1 FOR UPDATE")
        .bind(job_id.0)
        .fetch_one(&mut *tx_a)
        .await?;

    let skipped = queue.claim_next("worker-2").await?;
    assert!(
        skipped.is_none(),
        "a pending row locked by an open transaction must be skipped"
    );

    tx_a.rollback().await?;

    let claimed = queue
        .claim_next("worker-2")
        .await?
        .expect("claim must succeed once the lock is released");
    assert_eq!(claimed.id, job_id);

    Ok(())
}

#[tokio::test]
async fn duplicate_dedup_key_returns_existing() -> Result<()> {
    let (pool, _container) = crate::fixtures::spawn_postgres().await?;
    let queue = PgAiImportQueue::new(pool);

    let dedup_key = format!("dedup-unique-{}", Uuid::now_v7());
    let first_id = AiImportJobId::new();
    let request1 = AiImportEnqueueRequest {
        // Issue #871: no breaker snapshot in this fixture — the job is
        // never breaker-filtered, which is the honest degradation.
        provider: None,
        model: None,
        id: first_id,
        dedup_key: dedup_key.clone(),
        ..make_enqueue_request("user-1", DocumentKind::Script)
    };
    let request2 = AiImportEnqueueRequest {
        // Issue #871: no breaker snapshot in this fixture — the job is
        // never breaker-filtered, which is the honest degradation.
        provider: None,
        model: None,
        dedup_key,
        ..make_enqueue_request("user-1", DocumentKind::Script)
    };

    let result1 = queue.enqueue(request1).await?;
    assert!(matches!(result1, AiImportEnqueueResult::Enqueued(_)));

    let result2 = queue.enqueue(request2).await?;
    match result2 {
        AiImportEnqueueResult::Existing(existing_id) => {
            assert_eq!(
                existing_id, first_id,
                "Existing should return the original job ID"
            );
        }
        other => panic!("expected Existing, got {other:?}"),
    }

    Ok(())
}
