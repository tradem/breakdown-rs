// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Call-count tests for the provider breaker gate (issue #871, task 2.11).
//!
//! The design's promise is a **count**, not a duration: an open breaker costs
//! *zero* paid calls, and the check runs before every attempt (the first
//! included) and again before every backoff sleep. Wall clock is paused
//! (`tokio::test(start_paused = true)`), so the backoff in the "opens during the
//! loop" case completes instantly and no assertion depends on real time
//! (AGENTS.md §4, D-X4).
//!
//! Since issue #1092 the same two checkpoints also consult the caller's CLAIM
//! guard: a lease that lapses during the backoff must not buy the next request.
//! That guard is measured the same way — a call count.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test module: unwrap/expect are the assertion mechanism (AGENTS.md §3)"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use breakdown_core::ai::ports::{
    AiImportEnqueueRequest, AiImportEnqueueResult, AiImportQueue, ProviderBreakerSnapshot,
};
use breakdown_core::ai::views::{ProviderBreakerState, ProviderHold};
use breakdown_core::ai::{AiImportJob, AiImportJobId, DocumentKind, LlmProvider, Telemetry};
use breakdown_core::error::DomainError;

use super::{ProviderGate, claim_lost_error, retry_bounded};
use crate::ai::provider_health::{breaker_open_error, is_breaker_open};
use crate::ai::workers::CallFailure;

/// A queue whose only job is to report a breaker verdict — the six required
/// trait methods are unreachable stubs, because these tests never claim.
struct BreakerQueue {
    state: std::sync::Mutex<ProviderBreakerState>,
    /// When set, `provider_breaker` fails — the "database hiccup" case.
    fail_reads: bool,
    /// Outcomes the gate recorded, in order (issue #871 review: the write side
    /// must be observable, or "the breaker can open" is untested).
    recorded: std::sync::Mutex<Vec<(&'static str, bool)>>,
    /// The fake's consecutive-failure counter, kept ONCE and returned in the
    /// decision. Recounting the `recorded` log instead (an earlier draft) made the
    /// decision disagree with the state, and taking the `recorded` lock while
    /// holding the `state` lock introduced a lock-ordering hazard for no reason.
    failures: std::sync::atomic::AtomicU32,
    /// How many failures it takes to open (the fake's own threshold).
    opens_after: u32,
    /// Per-`(provider, model)` state (issue #1013). Empty in the single-pair
    /// tests, which keep using `state`; a test that seeds it gets the real
    /// Postgres adapter's keying, which is what breaker ISOLATION between two
    /// pairs means.
    pairs: std::sync::Mutex<
        std::collections::HashMap<(LlmProvider, String), (ProviderBreakerState, u32)>,
    >,
}

impl BreakerQueue {
    fn new(state: ProviderBreakerState) -> Arc<Self> {
        Arc::new(Self {
            state: std::sync::Mutex::new(state),
            fail_reads: false,
            recorded: std::sync::Mutex::new(Vec::new()),
            failures: std::sync::atomic::AtomicU32::new(0),
            opens_after: u32::MAX,
            pairs: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    fn unreadable() -> Self {
        Self {
            state: std::sync::Mutex::new(ProviderBreakerState::Closed),
            fail_reads: true,
            recorded: std::sync::Mutex::new(Vec::new()),
            failures: std::sync::atomic::AtomicU32::new(0),
            opens_after: u32::MAX,
            pairs: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn recorded(&self) -> Vec<(&'static str, bool)> {
        self.recorded.lock().unwrap().clone()
    }

    fn set(&self, state: ProviderBreakerState) {
        *self.state.lock().unwrap() = state;
    }
}

#[async_trait]
impl AiImportQueue for BreakerQueue {
    async fn enqueue(
        &self,
        _request: AiImportEnqueueRequest,
    ) -> Result<AiImportEnqueueResult, DomainError> {
        unreachable!("the gate tests never enqueue")
    }

    async fn claim_next(&self, _worker_id: &str) -> Result<Option<AiImportJob>, DomainError> {
        unreachable!("the gate tests never claim")
    }

    async fn claim_next_kind(
        &self,
        _worker_id: &str,
        _kind: DocumentKind,
    ) -> Result<Option<AiImportJob>, DomainError> {
        unreachable!("the gate tests never claim")
    }

    async fn get(&self, _id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError> {
        unreachable!("the gate tests never read")
    }

    async fn mark_running(&self, _id: AiImportJobId, _worker_id: &str) -> Result<(), DomainError> {
        unreachable!("the gate tests never write")
    }

    async fn mark_succeeded(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _preview_handle: &str,
    ) -> Result<(), DomainError> {
        unreachable!("the gate tests never write")
    }

    async fn mark_failed(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _error_summary: &str,
        _error_code: Option<&str>,
        _retryable: bool,
        _retry_after: Option<std::time::Duration>,
    ) -> Result<(), DomainError> {
        unreachable!("the gate tests never write")
    }

    async fn mark_held(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _hold: ProviderHold,
        _hold_window_secs: u64,
        _evidence: Option<&breakdown_core::ai::HoldEvidence>,
    ) -> Result<(), DomainError> {
        unreachable!("the gate tests never write")
    }

    async fn record_worker_telemetry(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        unreachable!("the gate tests never record telemetry")
    }

    async fn record_telemetry(
        &self,
        _id: AiImportJobId,
        _telemetry: Telemetry,
    ) -> Result<(), DomainError> {
        unreachable!("the gate tests never record telemetry")
    }

    async fn record_provider_outcome(
        &self,
        _provider: LlmProvider,
        _model: &str,
        outcome: breakdown_core::ai::ProviderOutcome,
        _threshold: u32,
    ) -> Result<breakdown_core::ai::BreakerDecision, DomainError> {
        use breakdown_core::ai::{BreakerDecision, ProviderOutcome};
        use std::sync::atomic::Ordering;
        // Pair-keyed mode (issue #1013): the real adapter keeps one breaker per
        // `(provider, model)`, and a vision-pair failure must not touch the
        // assistant pair's row.
        if !self.pairs.lock().unwrap().is_empty() {
            let mut pairs = self.pairs.lock().unwrap();
            let entry = pairs
                .entry((_provider, _model.to_owned()))
                .or_insert((ProviderBreakerState::Closed, 0));
            let consecutive_failures = match outcome {
                ProviderOutcome::RetryableFailure { .. } => {
                    entry.1 += 1;
                    if entry.1 >= _threshold {
                        entry.0 = ProviderBreakerState::Open;
                    }
                    entry.1
                }
                ProviderOutcome::Success => {
                    entry.1 = 0;
                    entry.0 = ProviderBreakerState::Closed;
                    0
                }
                ProviderOutcome::PermanentFailure => entry.1,
            };
            let state = entry.0;
            self.recorded.lock().unwrap().push((
                if matches!(state, ProviderBreakerState::Open) {
                    "failure"
                } else {
                    "success"
                },
                matches!(state, ProviderBreakerState::Open),
            ));
            return Ok(BreakerDecision {
                trial_due: false,
                state,
                consecutive_failures,
                flap_count: 0,
                retry_at: None,
                opened: matches!(state, ProviderBreakerState::Open),
                closed: matches!(state, ProviderBreakerState::Closed),
            });
        }
        // One counter, incremented on a retryable failure and reset on a success,
        // and no lock is ever held while another is acquired.
        let consecutive_failures = match outcome {
            ProviderOutcome::RetryableFailure { retry_after: _ } => {
                let failures = self.failures.fetch_add(1, Ordering::SeqCst) + 1;
                self.recorded.lock().unwrap().push(("failure", true));
                if failures >= self.opens_after {
                    *self.state.lock().unwrap() = ProviderBreakerState::Open;
                }
                failures
            }
            ProviderOutcome::Success => {
                self.failures.store(0, Ordering::SeqCst);
                self.recorded.lock().unwrap().push(("success", false));
                *self.state.lock().unwrap() = ProviderBreakerState::Closed;
                0
            }
            // A permanent failure is not reported to the counter at all (D-A1),
            // so it leaves both the counter and the state untouched.
            ProviderOutcome::PermanentFailure => self.failures.load(Ordering::SeqCst),
        };
        let state = *self.state.lock().unwrap();
        Ok(BreakerDecision {
            trial_due: false,
            state,
            consecutive_failures,
            flap_count: 0,
            retry_at: None,
            opened: matches!(state, ProviderBreakerState::Open),
            closed: matches!(state, ProviderBreakerState::Closed),
        })
    }

    /// The one method under test.
    async fn provider_breaker(
        &self,
        _provider: LlmProvider,
        _model: &str,
    ) -> Result<ProviderBreakerSnapshot, DomainError> {
        if self.fail_reads {
            return Err(DomainError::service_unavailable("database pool timed out"));
        }
        // Pair-keyed mode (issue #1013): an unseeded pair is closed, exactly
        // like a provider that has never failed.
        if !self.pairs.lock().unwrap().is_empty() {
            let pairs = self.pairs.lock().unwrap();
            let (state, failures) = pairs
                .get(&(_provider, _model.to_owned()))
                .copied()
                .unwrap_or((ProviderBreakerState::Closed, 0));
            return Ok(ProviderBreakerSnapshot {
                trial_job: None,
                state,
                consecutive_failures: failures,
                flap_count: 0,
                retry_at: None,
            });
        }
        Ok(ProviderBreakerSnapshot {
            trial_job: None,
            state: *self.state.lock().unwrap(),
            consecutive_failures: 3,
            flap_count: 0,
            retry_at: None,
        })
    }
}

fn transient() -> anyhow::Error {
    anyhow::Error::new(DomainError::llm_provider_unavailable("HTTP 503"))
}

#[tokio::test(start_paused = true)]
async fn an_open_breaker_costs_zero_calls() {
    let queue = BreakerQueue::new(ProviderBreakerState::Open);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let result: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "an open breaker must cost ZERO paid calls, including the first attempt"
    );
    let failure = result.expect_err("the gate must refuse");
    let domain = failure.error;
    assert!(
        is_breaker_open(&domain),
        "the refusal must be the breaker sentinel, not a retryable failure"
    );
}

/// Issue #942 W1: `half_open` **does** admit the paid call — that is the whole
/// point of the trial — and since issue #1190 only the gate holding the trial
/// token is admitted (see `a_half_open_breaker_refuses_a_non_trial_gate`).
#[tokio::test(start_paused = true)]
async fn a_half_open_breaker_admits_the_trial_call() {
    let queue = BreakerQueue::new(ProviderBreakerState::HalfOpen);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(true),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _ = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the trial job's one call must actually run"
    );
}

/// Issue #1190: a `half_open` breaker refuses a gate without the trial token.
///
/// The claim predicate only fences *new claims*: a job that is already running
/// (or an old owner whose lease lapsed) is past it, so the attempt boundary
/// must consult `trial` itself. Without this a non-trial caller's retryable
/// failure escalates `flap_count` as if a trial had failed and doubles the open
/// window.
#[tokio::test(start_paused = true)]
async fn a_half_open_breaker_refuses_a_non_trial_gate() {
    let queue = BreakerQueue::new(ProviderBreakerState::HalfOpen);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let result: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a non-trial gate must cost ZERO paid calls in half_open"
    );
    let failure = result.expect_err("the half_open gate must refuse a non-trial caller");
    assert!(
        is_breaker_open(&failure.error),
        "the refusal must be the breaker sentinel, not a retryable failure"
    );
}

/// Issue #1190: an unreadable trial status (`None`) is NOT "no token". A failed
/// trial read followed by a successful `half_open` admission read must not
/// refuse the holder — the gate fails open on the unreadable question.
#[tokio::test(start_paused = true)]
async fn a_half_open_breaker_admits_when_the_trial_read_failed() {
    let queue = BreakerQueue::new(ProviderBreakerState::HalfOpen);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: None,
    };
    let calls = AtomicUsize::new(0);

    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _ = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "an unreadable trial status must not refuse the half-open holder"
    );
}

/// Issue #942 W1 (AC1b): the trial runs **one** request. `5` configured
/// in-attempt retries must not turn a broken model into `6 × 120 s`; the trial
/// exists to answer one yes/no question per probe window.
#[tokio::test(start_paused = true)]
async fn a_trial_run_ignores_the_configured_in_attempt_retries() {
    let queue = BreakerQueue::new(ProviderBreakerState::HalfOpen);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        // Low enough that the retryable failure below would open the breaker and
        // mask the property under test if the sentinel were what stopped it.
        threshold: 10,
        enabled: true,
        trial: Some(true),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let failure = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<(), anyhow::Error>(transient())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await
    .expect_err("the trial call failed");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a trial is one request, not 1 + AI_IMPORT_MAX_ATTEMPT_RETRIES"
    );
    assert!(
        !is_breaker_open(&failure.error),
        "a single trial failure is a real failure (the caller fails the job), not a sentinel"
    );
}

/// The complement: an ordinary attempt keeps its configured budget, so the
/// single-shot rule cannot leak into healthy operation.
#[tokio::test(start_paused = true)]
async fn a_non_trial_attempt_keeps_its_configured_retries() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 10,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _ = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<(), anyhow::Error>(transient())
        },
        2,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(calls.load(Ordering::SeqCst), 3, "1 + max_retries attempts");
}

#[tokio::test(start_paused = true)]
async fn a_closed_breaker_does_not_interfere_with_the_retry_loop() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // A transient failure that succeeds on the third attempt: the ordinary path
    // must still be able to use its whole budget.
    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let result: Result<(), CallFailure> = retry_bounded(
        || async {
            let attempt = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt < 3 {
                Err(transient())
            } else {
                Ok(())
            }
        },
        2,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert!(
        result.is_ok(),
        "a closed breaker must not block the retries"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3, "1 + max_retries attempts");
}

/// Issue #942 W2: a breaker refusal must hand the hold site the failure that
/// fired it — a bare sentinel left the operator with `ai-import.llm-provider-
/// unavailable` and no way to tell a client timeout from an HTTP status from a
/// bounded provider body.
#[tokio::test(start_paused = true)]
async fn a_breaker_refusal_carries_the_failure_that_fired_it() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::EURouter,
        model: "mistral-large-3",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let failure: CallFailure = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            // The "third failure opens it" case, folded into one call: the fake
            // queue does not count, so the transition is driven directly —
            // exactly the shape the real `record_failure` produces when the
            // threshold is reached.
            queue.set(ProviderBreakerState::Open);
            Err::<(), anyhow::Error>(anyhow::Error::new(DomainError::llm_provider_unavailable(
                "LLM provider transport unavailable: operation timed out after 120s",
            )))
        },
        2,
        &gate,
        None,
        &mut billed,
    )
    .await
    .expect_err("the open breaker refuses");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "one call, then the sentinel"
    );
    assert!(
        is_breaker_open(&failure.error),
        "the caller still sees the sentinel it branches on"
    );
    let evidence = failure
        .evidence
        .expect("a hold must never be parked without its reason (issue #942 W2)");
    assert!(
        evidence.summary.contains("timed out after 120s"),
        "the persisted narrative must name the CLIENT timeout: {}",
        evidence.summary
    );
    assert_eq!(
        evidence.code.as_deref(),
        Some("ai-import.llm-provider-unavailable"),
        "the attempt row's code is the registered provider code"
    );
}

/// The complement: a failure the loop does NOT convert into a hold (the real
/// error is returned to `mark_failed`) carries no hold evidence, so the failure
/// path stays exactly as it was.
#[tokio::test(start_paused = true)]
async fn an_exhausted_retry_budget_returns_no_hold_evidence() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenAI,
        model: "m",
        // High enough that the counter never opens within the budget.
        threshold: 10,
        enabled: true,
        trial: Some(false),
    };

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let failure: CallFailure = retry_bounded(
        || async { Err::<(), anyhow::Error>(transient()) },
        0,
        &gate,
        None,
        &mut billed,
    )
    .await
    .expect_err("the budget is spent");

    assert!(!is_breaker_open(&failure.error));
    assert!(
        failure.evidence.is_none(),
        "no hold follows this failure, so nothing may be persisted as a hold reason"
    );
}

/// Issue #942 W2: the summary is BOUNDED before it leaves the worker. The
/// classifier already caps the provider detail, so this guards the other layer:
/// no call site may persist an unbounded body.
#[test]
fn the_hold_evidence_is_bounded() {
    let huge = anyhow::Error::new(DomainError::validation("x".repeat(50_000)));
    let evidence = super::hold_evidence(&huge);
    assert_eq!(
        evidence.summary.chars().count(),
        super::MAX_HOLD_SUMMARY_CHARS
    );
    assert_eq!(evidence.code.as_deref(), Some("domain.validation"));
}

#[tokio::test(start_paused = true)]
async fn a_breaker_that_opens_during_the_backoff_stops_before_the_next_call() {
    // The property the pre-sleep re-check exists for: another worker can open the
    // breaker while this loop is sleeping, and the loop must then NOT call again.
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let result: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            // The "other worker" opens the breaker after this failure.
            queue.set(ProviderBreakerState::Open);
            Err(transient())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the loop must re-check after the backoff and stop, not call into a dead endpoint"
    );
    let failure = result.expect_err("refused");
    let domain = failure.error;
    assert!(is_breaker_open(&domain));
    // Keep the sentinel helper honest: the refusal is not a retryable shape,
    // which is the bug the breaker removes.
    assert!(!matches!(domain, DomainError::ServiceUnavailable { .. }));
}

#[tokio::test(start_paused = true)]
async fn a_failing_breaker_read_admits() {
    // Fail open: the consult only ever SAVES money, so a database hiccup must
    // not stop the pipeline.
    let queue = BreakerQueue::unreadable();
    let gate = ProviderGate {
        queue: &queue,
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };
    assert!(
        gate.admits().await,
        "an unreadable breaker must admit, or one database hiccup stops every import"
    );
    // And the sentinel stays a distinct shape.
    assert!(is_breaker_open(&breaker_open_error()));
}

// ---------------------------------------------------------------------------
// Issue #871 review: the breaker's WRITE side. Without these, "the breaker can
// open from real traffic" was an untested claim.
// ---------------------------------------------------------------------------

fn provider_failure() -> anyhow::Error {
    anyhow::Error::new(DomainError::llm_provider_unavailable("HTTP 503"))
}

#[tokio::test(start_paused = true)]
async fn the_last_failure_of_a_chunk_is_recorded_too() {
    // The regression CodeRabbit caught: recording only inside the retry arm made
    // the FINAL failure invisible, so a deployment with `max_attempt_retries = 0`
    // never incremented the counter and the breaker could never open.
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 99, // never opens, so every failure must still be recorded
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(provider_failure())
        },
        0, // no in-attempt retries: exactly ONE attempt, which must be counted
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        queue.recorded(),
        vec![("failure", true)],
        "the single (and last) failure must reach the breaker counter"
    );
}

#[tokio::test(start_paused = true)]
async fn a_generic_service_outage_never_moves_the_counter() {
    // `is_transient` also matches the mapping DB, payload storage and the pricing
    // read model. Only the provider's own code may move the counter (D-A1).
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _: Result<(), CallFailure> = retry_bounded(
        || async {
            Err::<(), anyhow::Error>(anyhow::Error::new(DomainError::service_unavailable(
                "mapping DB",
            )))
        },
        2,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert!(
        queue.recorded().is_empty(),
        "a storage outage must not open a breaker for a healthy provider"
    );
    assert_eq!(
        queue.state.lock().unwrap().clone(),
        ProviderBreakerState::Closed
    );
}

#[tokio::test(start_paused = true)]
async fn a_successful_call_is_recorded_as_success() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _: Result<(), CallFailure> =
        retry_bounded(|| async { Ok(()) }, 2, &gate, None, &mut billed).await;
    assert_eq!(queue.recorded(), vec![("success", false)]);
    assert_eq!(
        queue.failures.load(Ordering::SeqCst),
        0,
        "a success resets the counter, so the next failure starts from zero"
    );
}

#[tokio::test(start_paused = true)]
async fn the_kill_switch_records_nothing() {
    // `AI_IMPORT_BREAKER_ENABLED=false`: no verdict, no counter, no hold.
    let queue = BreakerQueue::new(ProviderBreakerState::Open);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 1,
        enabled: false,
        trial: Some(false),
    };

    // Admits despite the open state, and records nothing at all.
    assert!(gate.admits().await);
    assert!(!gate.record_failure(None).await);
    gate.record_success().await;
    assert!(queue.recorded().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failure_that_opens_the_breaker_stops_the_loop_at_once() {
    // The branch the retry loop relies on: opening on THIS failure must return the
    // sentinel immediately instead of sleeping and calling again.
    let queue = Arc::new(BreakerQueue {
        state: std::sync::Mutex::new(ProviderBreakerState::Closed),
        fail_reads: false,
        recorded: std::sync::Mutex::new(Vec::new()),
        failures: std::sync::atomic::AtomicU32::new(0),
        pairs: std::sync::Mutex::new(std::collections::HashMap::new()),
        opens_after: 1,
    });
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let result: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(provider_failure())
        },
        5,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "no second call after the open"
    );
    let domain = result.expect_err("refused").error;
    assert!(is_breaker_open(&domain));
}

#[tokio::test(start_paused = true)]
async fn a_failure_that_opens_on_the_last_permitted_attempt_holds_the_job() {
    // The case CodeRabbit asked for explicitly: the budget is spent AND this very
    // failure opens the breaker. The sentinel must come back, so the worker takes
    // the held path instead of `mark_failed` — otherwise a job is charged a retry
    // for a call the breaker just proved pointless.
    let queue = Arc::new(BreakerQueue {
        state: std::sync::Mutex::new(ProviderBreakerState::Closed),
        fail_reads: false,
        recorded: std::sync::Mutex::new(Vec::new()),
        failures: std::sync::atomic::AtomicU32::new(0),
        pairs: std::sync::Mutex::new(std::collections::HashMap::new()),
        opens_after: 2, // the SECOND failure opens it
    });
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 2,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // max_retries = 1 ⇒ two attempts: the second is both the last permitted one
    // and the one that opens the breaker.
    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let result: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(provider_failure())
        },
        1,
        &gate,
        None,
        &mut billed,
    )
    .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "both permitted attempts ran"
    );
    assert_eq!(
        queue.recorded().len(),
        2,
        "both failures reached the counter — N of N+1 was the bug"
    );
    let domain = result.expect_err("refused").error;
    assert!(
        is_breaker_open(&domain),
        "the last-permitted failure must return the sentinel, not the raw error"
    );
}

// ---------------------------------------------------------------------------
// Hint-aware in-attempt backoff (issue #926)
// ---------------------------------------------------------------------------

/// A retryable provider failure that carries the wait the provider asked for.
fn rate_limited(wait: std::time::Duration) -> anyhow::Error {
    anyhow::Error::new(DomainError::llm_provider_unavailable_with_hint(
        format!(
            "LLM provider returned HTTP 429 and asked to wait {}s",
            wait.as_secs()
        ),
        Some(wait),
    ))
}

/// Run `retry_bounded` on a paused clock and report the **virtual** time it
/// spent sleeping plus the number of calls it made.
///
/// A paused tokio clock auto-advances while every task is idle, so the elapsed
/// `Instant` is exactly the sum of the sleeps — no wall-clock budget, no
/// tolerance window (AGENTS.md §4).
async fn retry_cost<F>(make_error: F, max_retries: usize) -> (std::time::Duration, usize)
where
    F: Fn() -> anyhow::Error,
{
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenCodeGo,
        model: "m",
        threshold: 3,
        enabled: true,
        trial: Some(false),
    };
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _: Result<(), CallFailure> = retry_bounded(
        || async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(make_error())
        },
        max_retries,
        &gate,
        None,
        &mut billed,
    )
    .await;
    (
        started.elapsed(),
        calls.load(std::sync::atomic::Ordering::SeqCst),
    )
}

#[tokio::test(start_paused = true)]
async fn a_provider_hint_above_the_computed_backoff_is_waited_out() {
    // The pre-#926 behaviour retried after the ~1 s the equal-jitter formula
    // yields for attempt 1, ignoring the 5 s the provider asked for.
    let (elapsed, calls) = retry_cost(|| rate_limited(std::time::Duration::from_secs(5)), 1).await;
    assert_eq!(calls, 2, "exactly one retry");
    assert_eq!(
        elapsed,
        std::time::Duration::from_secs(5),
        "the virtual clock must advance by the hint, not by the guessed backoff"
    );
}

#[tokio::test(start_paused = true)]
async fn a_provider_hint_below_the_computed_backoff_does_not_shorten_it() {
    // Attempt 1 of `EqualJitter { 500 ms, 30 s }` is 1000 ms + up to 250 ms of
    // jitter, so the window is analytic even though the jitter is random.
    let (elapsed, calls) =
        retry_cost(|| rate_limited(std::time::Duration::from_millis(1)), 1).await;
    assert_eq!(calls, 2);
    assert!(
        elapsed >= std::time::Duration::from_millis(1_000),
        "the hint is a floor, never a reduction: {elapsed:?}"
    );
    assert!(
        elapsed <= std::time::Duration::from_millis(1_250),
        "the computed backoff keeps its 25 % jitter cap: {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_absurd_provider_hint_is_clamped_to_the_permit_bound() {
    // `Retry-After: 3600` must not hold the concurrency permit for an hour. The
    // clamp is `core::ai::MAX_IN_ATTEMPT_HINT_SECS`, which is the number
    // `attempt_worst_case_secs` multiplies — this test is what keeps the
    // documented 22/28 min honest.
    let (elapsed, calls) =
        retry_cost(|| rate_limited(std::time::Duration::from_secs(3_600)), 1).await;
    assert_eq!(calls, 2);
    assert_eq!(
        elapsed,
        std::time::Duration::from_secs(breakdown_core::ai::MAX_IN_ATTEMPT_HINT_SECS),
        "a hint beyond the clamp waits the clamp and no longer"
    );
}

#[tokio::test(start_paused = true)]
async fn a_hint_less_failure_keeps_the_pre_926_timing() {
    // Byte-compatibility for every non-provider and hint-less failure: the same
    // analytic window as above, with nothing added.
    let (elapsed, calls) = retry_cost(transient, 1).await;
    assert_eq!(calls, 2);
    assert!(
        (std::time::Duration::from_millis(1_000)..=std::time::Duration::from_millis(1_250))
            .contains(&elapsed)
    );
}

#[tokio::test(start_paused = true)]
async fn a_hint_does_not_create_a_retry_the_budget_forbids() {
    // Zero in-attempt retries stays zero, even when the provider asks for a wait:
    // the hint schedules the EXISTING retries, it does not add any.
    let (elapsed, calls) = retry_cost(|| rate_limited(std::time::Duration::from_secs(5)), 0).await;
    assert_eq!(calls, 1, "no retry is granted by a hint");
    assert_eq!(elapsed, std::time::Duration::ZERO, "and nothing is slept");
}

/// Issue #927: a **terminal** provider verdict costs exactly one call, opens
/// nothing and records nothing.
///
/// A quota-exhausted `429` carries the provider code, so `is_provider_failure`
/// matches it. Recording it would let three such verdicts open the breaker, and
/// the hold that follows would park a job that has nothing left to wait for
/// instead of dead-lettering it — the exact opposite of what the verdict says.
#[tokio::test(start_paused = true)]
async fn a_quota_exhausted_provider_failure_is_terminal_and_does_not_move_the_breaker() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::OpenAI,
        model: "m",
        // Would open on the first recorded failure, so an unguarded
        // `record_failure` cannot hide behind a high threshold.
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);

    // The billed-call ledger sink of this attempt (issue #970).
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let error: CallFailure = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<(), anyhow::Error>(anyhow::Error::new(
                DomainError::llm_provider_quota_exhausted("HTTP 429 — insufficient_quota"),
            ))
        },
        2, // a retry budget that must NOT be spent
        &gate,
        None,
        &mut billed,
    )
    .await
    .expect_err("a quota exhaustion is a failure");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a terminal verdict must not consume in-attempt retries"
    );
    assert!(
        queue.recorded().is_empty(),
        "a terminal verdict must not move the breaker counter: {:?}",
        queue.recorded()
    );
    assert_eq!(
        queue.state.lock().unwrap().clone(),
        ProviderBreakerState::Closed
    );
    // The caller receives the TERMINAL error, not `breaker_open_error()` — that
    // is what lets the worker dead-letter it with the provider narrative.
    let domain = error.error;
    assert!(!domain.is_retryable());
    assert!(matches!(
        domain,
        DomainError::LlmProviderQuotaExhausted { .. }
    ));
}

/// Acceptance criterion 4 of issue #1013: breaker state is keyed
/// `(provider, model)`, so a failing VISION pair blocks only itself while the
/// assistant pair stays admitted — and the other way round.
///
/// This is the property the schedule worker's page loop relies on: it binds its
/// `ProviderGate` to the PAGE pair, so a page outage can never hold the flat
/// text path (and a text outage can never stop page images).
#[tokio::test(start_paused = true)]
async fn a_failing_vision_pair_does_not_close_the_assistant_pair() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    {
        // Seed both pairs as closed: an empty map means "use the single-state
        // mode", so both pairs must be present.
        let mut pairs = queue.pairs.lock().unwrap();
        pairs.insert(
            (LlmProvider::Ovhcloud, "qwen3-vl-30b-a3b".to_owned()),
            (ProviderBreakerState::Closed, 0),
        );
        pairs.insert(
            (LlmProvider::Neuralwatt, "deepseek-v4-flash".to_owned()),
            (ProviderBreakerState::Closed, 0),
        );
    }
    let vision_gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Ovhcloud,
        model: "qwen3-vl-30b-a3b",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    let text_gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "deepseek-v4-flash",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    assert!(vision_gate.admits().await, "the vision pair starts closed");
    assert!(text_gate.admits().await, "the text pair starts closed");

    // One retryable vision failure reaches the threshold of 1.
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let _: Result<(), CallFailure> = retry_bounded(
        || async { Err::<(), _>(transient()) },
        0,
        &vision_gate,
        None,
        &mut billed,
    )
    .await;

    assert!(
        !vision_gate.admits().await,
        "the failing vision pair must be blocked"
    );
    assert!(
        text_gate.admits().await,
        "the assistant pair must stay admitted — breaker state is per (provider, model)"
    );

    // …and the reverse direction: a text failure leaves the (already open)
    // vision pair's row untouched and blocks only the text pair.
    let _: Result<(), CallFailure> = retry_bounded(
        || async { Err::<(), _>(transient()) },
        0,
        &text_gate,
        None,
        &mut billed,
    )
    .await;
    assert!(
        !text_gate.admits().await,
        "the failing text pair must be blocked"
    );
    let pairs = queue.pairs.lock().unwrap();
    assert_eq!(
        pairs[&(LlmProvider::Ovhcloud, "qwen3-vl-30b-a3b".to_owned())].0,
        ProviderBreakerState::Open
    );
    assert_eq!(
        pairs[&(LlmProvider::Neuralwatt, "deepseek-v4-flash".to_owned())].0,
        ProviderBreakerState::Open
    );
}

// ---------------------------------------------------------------------------
// Issue #1079: the CLASSIFICATION decides retry-vs-dead-letter.
//
// The client maps a `200` body it cannot decode to a provider failure
// (`client::classify_undecodable_body`). That value only helps if the loop the
// chunk worker actually runs treats it as one — so this test drives the REAL
// client against a mock server that answers every request with a garbled `200`,
// through the same `retry_chat` the chunk loop calls, and watches the two
// observable consequences: a second paid attempt, and two breaker records.
//
// Wall clock is NOT paused here (unlike the rest of this module): wiremock runs
// a real server, and the loop's own in-attempt backoff is the ~1 s sleep this
// test is willing to pay for a truthful end-to-end assertion (AGENTS.md §4
// forbids gating on timing, not sleeping a known, analytic amount).
// ---------------------------------------------------------------------------

/// A `200` whose body is an HTML gateway page: valid HTTP, no completion.
fn garbled_body_server() -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200)
        .insert_header("content-type", "text/html")
        .set_body_string("<html><body>502 Bad Gateway</body></html>")
}

/// The request the worker builds for the pair under test.
fn chat_request_for(model: &str) -> breakdown_core::ai::LlmChatRequest {
    breakdown_core::ai::LlmChatRequest {
        provider: LlmProvider::Neuralwatt,
        model: model.to_owned(),
        prompt: "Extract the scenes.".to_owned(),
        source_text: "1. INT. KÜCHE - TAG".to_owned(),
        max_tokens: 8_192,
        response_schema: None,
        reasoning_effort: None,
    }
}

#[tokio::test]
async fn a_garbled_200_body_is_retried_and_counted_not_dead_lettered() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(garbled_body_server())
        .mount(&server)
        .await;

    let mut client = crate::ai::client::OpenAiCompatibleChatClient::with_http(
        reqwest::Client::new(),
        LlmProvider::Neuralwatt,
        "test-key".into(),
        std::time::Duration::from_secs(10),
    )
    .expect("with_http builds a client for a hosted provider");
    // Test seam (see the field's own doc): point the client at the mock server.
    client.endpoint = format!("{}/chat/completions", server.uri());

    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        threshold: 99, // never opens, so every failure must still be recorded
        enabled: true,
        trial: Some(false),
    };

    // ONE in-attempt retry: the pre-fix classification (`validation`) granted
    // ZERO, which is exactly how the job dead-lettered on its first garbled body.
    let failure = super::retry_chat(&client, chat_request_for("glm-5.3"), 1, &gate, None)
        .await
        .expect_err("a body that is not JSON can never decode");

    assert_eq!(
        queue.recorded(),
        vec![("failure", true), ("failure", true)],
        "every retryable provider failure must reach the breaker counter — including \
         the last one, and including a garbled-body failure"
    );
    let requests = server
        .received_requests()
        .await
        .expect("wiremock records the requests");
    assert_eq!(
        requests.len(),
        2,
        "one garbled body is retried, not turned into a permanent failure after ONE \
         paid request"
    );
    assert_eq!(
        failure.error.code().code,
        crate::ai::provider_watch::PROVIDER_UNAVAILABLE_CODE,
        "the terminal error must name the PROVIDER, not our own input: {}",
        failure.error
    );
}

// ---------------------------------------------------------------------------
// Issue #1092: the claim is re-checked BETWEEN tries.
//
// The breaker and the job claim are different facts. The breaker lives in its
// own table and can stay closed while the job row is already re-owned, so
// `gate.admits()` cannot answer "may I still spend on THIS job?". Before this
// guard the loop only asked the breaker: a lease that lapsed during the backoff
// bought a second paid request, and the ledger fence (`ensure_claim_owned`)
// refused its write — after the provider had charged for a call nobody recorded.
// ---------------------------------------------------------------------------

/// A worker whose claim was reclaimed while its first paid request was in flight
/// starts NO second request, and reports the claim, not the provider.
///
/// The assertion is a **count** (AGENTS.md §4): the clock is paused, so the only
/// thing measured is how many paid requests the fake client saw.
#[tokio::test(start_paused = true)]
async fn a_reclaimed_job_starts_no_second_paid_call() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        // Never opens: the breaker must not be the reason the loop stops.
        threshold: 99,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);
    // The fake queue's claim. It is handed to another worker mid-attempt, which
    // is exactly what a renewal answering `Conflict` does in production
    // (`heartbeat::tests::conflict_renewal_flags_the_claim_as_lost_and_stops`).
    let claimed_here = AtomicBool::new(true);
    let job_id = AiImportJobId::new();
    let claim = || {
        if claimed_here.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(claim_lost_error(job_id, "worker-a"))
        }
    };
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let usage = breakdown_core::ai::LlmCallUsage {
        tokens_in: 77,
        tokens_out: 13,
        cached_tokens_in: 0,
        energy_millijoules: 0,
    };
    let failure = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            // The reclaim happens while this paid request is in flight.
            claimed_here.store(false, Ordering::SeqCst);
            Err::<(), _>(anyhow::Error::new(
                DomainError::llm_provider_unavailable("HTTP 503").with_billed_usage(vec![usage]),
            ))
        },
        // Three retries are on offer: only the lost claim may end the loop.
        3,
        &gate,
        Some(&claim),
        &mut billed,
    )
    .await
    .expect_err("a lost claim is a failure, not a success");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a worker that no longer holds the job must not buy a second request — the \
         ledger fence would only refuse its write after the provider charged it"
    );
    assert!(
        failure.claim_lost,
        "the loop must report the claim, not a provider verdict: {}",
        failure.error
    );
    assert_eq!(
        failure.error.code().code,
        "domain.conflict",
        "a lost claim must surface as a conflict, not as `ai-import.llm-provider-*`: {}",
        failure.error
    );
    assert!(
        failure.evidence.is_none(),
        "a claim loss is our own state — no provider narrative may be attached to it"
    );
    assert_eq!(
        failure.usage.as_deref(),
        Some([usage].as_slice()),
        "the requests billed by the earlier attempt survive the claim loss so the caller can record them"
    );
}

/// …and a claim that is ALREADY gone costs zero paid requests: the guard is
/// consulted at the top of the iteration too, not only before the sleep.
#[tokio::test(start_paused = true)]
async fn an_already_lost_claim_costs_zero_paid_calls() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        threshold: 99,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);
    let job_id = AiImportJobId::new();
    let claim = || Err(claim_lost_error(job_id, "worker-a"));
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let failure = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<(), anyhow::Error>(())
        },
        3,
        &gate,
        Some(&claim),
        &mut billed,
    )
    .await
    .expect_err("a lost claim is a failure, not a success");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the claim is asked BEFORE the first paid request, exactly like the breaker"
    );
    assert!(failure.claim_lost);
    assert_eq!(failure.error.code().code, "domain.conflict");
}

/// …and a claim lost while the BREAKER was being read costs zero paid requests
/// too (CodeRabbit review PR #1103): `gate.admits()` is a database round trip,
/// and the heartbeat sets the lost flag from its own task, so the verdict read
/// before it can be stale by the time the request is about to go out.
#[tokio::test(start_paused = true)]
async fn a_claim_lost_after_the_breaker_read_costs_zero_paid_calls() {
    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        threshold: 99,
        enabled: true,
        trial: Some(false),
    };
    let calls = AtomicUsize::new(0);
    // The claim answers the pre-breaker question and is gone for the one asked
    // immediately before the request — the shape a renewal `Conflict` produces
    // while `gate.admits()` waits for PostgreSQL.
    let asks = AtomicUsize::new(0);
    let job_id = AiImportJobId::new();
    let claim = || {
        if asks.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(())
        } else {
            Err(claim_lost_error(job_id, "worker-a"))
        }
    };
    let mut billed: Vec<breakdown_core::ai::LlmCallUsage> = Vec::new();
    let failure = retry_bounded(
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<(), anyhow::Error>(())
        },
        3,
        &gate,
        Some(&claim),
        &mut billed,
    )
    .await
    .expect_err("a lost claim is a failure, not a success");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the claim must be asked again AFTER the awaited breaker read and before \
         the paid request — that is the last point at which a lost claim is free"
    );
    assert_eq!(
        asks.load(Ordering::SeqCst),
        2,
        "one ask before the breaker read, one immediately before the request"
    );
    assert!(failure.claim_lost);
    assert_eq!(failure.error.code().code, "domain.conflict");
}

// ---------------------------------------------------------------------------
// Issue #1205: the LAST ownership guard lives inside the guarded LLM client,
// after its per-request breaker read and immediately before the HTTP send.
// `retry_bounded` must route a guard error through `CallFailure::guard_failed`
// exactly like the pre-op guard: a lost claim abandons, a failed ownership read
// fails the job retryably, and neither counts as a provider failure.
// ---------------------------------------------------------------------------

/// A lost claim reported by the in-client guard arrives as a claim loss (not a
/// provider failure, not a breaker record, and zero paid requests).
#[tokio::test(start_paused = true)]
async fn a_guard_refusal_inside_the_client_abandons_without_a_provider_request() {
    let server = wiremock::MockServer::start().await;
    let mut client = crate::ai::client::OpenAiCompatibleChatClient::with_http(
        reqwest::Client::new(),
        LlmProvider::Neuralwatt,
        "test-key".into(),
        std::time::Duration::from_secs(10),
    )
    .expect("with_http builds a client for a hosted provider");
    client.endpoint = format!("{}/chat/completions", server.uri());

    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    // First two asks are retry_bounded's pre-op checks (before and after
    // `gate.admits`), the third is the client's last-moment guard before send.
    let asks = AtomicUsize::new(0);
    let job_id = AiImportJobId::new();
    let claim = || {
        if asks.fetch_add(1, Ordering::SeqCst) < 2 {
            Ok(())
        } else {
            Err(claim_lost_error(job_id, "worker-a"))
        }
    };

    let failure = super::retry_chat(&client, chat_request_for("glm-5.3"), 1, &gate, Some(&claim))
        .await
        .expect_err("the lost claim must refuse the paid request");

    assert!(
        failure.claim_lost,
        "a Conflict from the in-client guard is a claim loss, not a provider failure: {failure:?}"
    );
    assert_eq!(failure.error.code().code, "domain.conflict");
    assert_eq!(
        asks.load(Ordering::SeqCst),
        3,
        "the guard is asked at the two pre-op points and once inside the client"
    );
    assert!(
        queue.recorded().is_empty(),
        "a claim loss must never move the provider breaker counter"
    );
    assert!(
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty(),
        "the lost claim is detected before the billable HTTP request"
    );
}

/// A failed ownership read inside the client is a plain retryable failure, not
/// a claim loss, and does not burn the in-attempt provider retry budget.
#[tokio::test(start_paused = true)]
async fn a_guard_read_failure_inside_the_client_is_not_a_claim_loss_or_a_retry() {
    let server = wiremock::MockServer::start().await;
    let mut client = crate::ai::client::OpenAiCompatibleChatClient::with_http(
        reqwest::Client::new(),
        LlmProvider::Neuralwatt,
        "test-key".into(),
        std::time::Duration::from_secs(10),
    )
    .expect("with_http builds a client for a hosted provider");
    client.endpoint = format!("{}/chat/completions", server.uri());

    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        threshold: 1,
        enabled: true,
        trial: Some(false),
    };
    let asks = AtomicUsize::new(0);
    let claim = || {
        if asks.fetch_add(1, Ordering::SeqCst) < 2 {
            Ok(())
        } else {
            Err(DomainError::service_unavailable(
                "the ownership read failed (issue #1205 test)",
            ))
        }
    };

    let failure = super::retry_chat(&client, chat_request_for("glm-5.3"), 2, &gate, Some(&claim))
        .await
        .expect_err("the failed ownership read must fail the attempt");

    assert!(
        !failure.claim_lost,
        "a failed ownership read is neither proof of the claim nor proof of its loss"
    );
    assert_eq!(failure.error.code().code, "domain.service-unavailable");
    assert_eq!(
        asks.load(Ordering::SeqCst),
        3,
        "one attempt only: the guard read failure is not retried as a provider failure"
    );
    assert!(
        queue.recorded().is_empty(),
        "an ownership read failure must not move the provider breaker counter"
    );
    assert!(
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty(),
        "no provider request is sent after the failed ownership read"
    );
}

/// CodeRabbit review, PR #1206: a guard refusal AFTER a billed response keeps
/// that response's usage even when the refusal is a `Conflict` (which cannot
/// hold usage in `DomainError`). The client carries it separately; the retry
/// loop extends its sink from that payload and reports it on the claim-lost
/// failure so the caller records it before abandoning.
#[tokio::test]
async fn a_claim_loss_after_a_billed_response_keeps_that_usage_on_the_failure() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "id": "chatcmpl-empty",
                "model": "glm-5.3-flash",
                "choices": [{
                    "message": {"role": "assistant", "content": null, "reasoning_content": "thinking"},
                    "finish_reason": "length"
                }],
                "usage": {"prompt_tokens": 100, "completion_tokens": 8192}
            }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let mut client = crate::ai::client::OpenAiCompatibleChatClient::with_http(
        reqwest::Client::new(),
        LlmProvider::Neuralwatt,
        "test-key".into(),
        std::time::Duration::from_secs(10),
    )
    .expect("with_http builds a client for a hosted provider");
    client.endpoint = format!("{}/chat/completions", server.uri());

    let queue = BreakerQueue::new(ProviderBreakerState::Closed);
    let gate = ProviderGate {
        queue: queue.as_ref(),
        provider: LlmProvider::Neuralwatt,
        model: "glm-5.3",
        threshold: 99,
        enabled: true,
        trial: Some(false),
    };
    // Two retry-loop guards, then the client's first pre-send guard; the
    // client's second pre-send guard (before the truncation retry) refuses.
    let asks = AtomicUsize::new(0);
    let job_id = AiImportJobId::new();
    let claim = || {
        if asks.fetch_add(1, Ordering::SeqCst) < 3 {
            Ok(())
        } else {
            Err(claim_lost_error(job_id, "worker-a"))
        }
    };

    let failure = super::retry_chat(&client, chat_request_for("glm-5.3"), 1, &gate, Some(&claim))
        .await
        .expect_err("the lost claim must stop the truncation retry");

    assert!(
        failure.claim_lost,
        "the in-client Conflict is a claim loss, not a provider failure: {failure:?}"
    );
    assert_eq!(failure.error.code().code, "domain.conflict");
    assert_eq!(
        asks.load(Ordering::SeqCst),
        4,
        "two retry-loop guards, one pre-send guard, then the refusing pre-retry guard"
    );
    assert_eq!(
        server
            .received_requests()
            .await
            .expect("wiremock records the requests")
            .len(),
        1,
        "the refused truncation retry must not reach the provider"
    );
    assert_eq!(
        failure
            .usage
            .as_ref()
            .map(|calls| breakdown_core::ai::LlmCallUsage::total(calls).tokens_in),
        Some(100),
        "the billed response's usage survives the Conflict on the failure: {failure:?}"
    );
    assert!(
        queue.recorded().is_empty(),
        "a claim loss must never move the provider breaker counter"
    );
}
