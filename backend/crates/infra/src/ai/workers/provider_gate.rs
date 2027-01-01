// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use breakdown_core::ai::{
    AiImportQueue, LlmProvider, ProviderBreakerSnapshot, ProviderBreakerState,
};

/// A breaker consult bound to one `(provider, model)` pair and one queue
/// (issue #871, D-A5).
///
/// It is a thin adapter so the retry loop and the chunk loop can ask "may this
/// pair be called right now?" without knowing about SQL, and so a test queue
/// (whose default verdict is `closed`) keeps the pre-#871 behaviour.
pub(in crate::ai) struct ProviderGate<'a, Q: AiImportQueue + ?Sized> {
    pub(in crate::ai) queue: &'a Q,
    pub(in crate::ai) provider: LlmProvider,
    pub(in crate::ai) model: &'a str,
    /// The consecutive-failure threshold (`AI_IMPORT_BREAKER_FAILURE_THRESHOLD`).
    pub(in crate::ai) threshold: u32,
    /// `AI_IMPORT_BREAKER_ENABLED`. When false the gate admits everything and
    /// records nothing: the switch has to disable the breaker, not merely its
    /// log line.
    pub(in crate::ai) enabled: bool,
    /// Whether **this** job holds the `half_open` trial token (issue #942 W1).
    ///
    /// `Some(true)` runs the retry loop with exactly **one** request: the trial
    /// exists to answer "does the model's chat path work again?" and three
    /// 120 s timeouts answer it no better than one — they just cost 6 minutes of
    /// a held permit (and possibly three billed generations) per probe window.
    /// `Some(false)` is a known non-holder; `None` means the read that would
    /// establish the status failed (issue #1190): the gate still keeps the
    /// configured retry budget, and `half_open` must not refuse it, because a
    /// failed trial read may not demote the holder into a refusal.
    pub(in crate::ai) trial: Option<bool>,
}

impl<Q: AiImportQueue + ?Sized> ProviderGate<'_, Q> {
    /// The in-attempt retry budget for this attempt (issue #942 W1).
    ///
    /// A trial gets **zero** retries: one request, so a broken model costs
    /// `1 × request_timeout` per window instead of `(1 + max_retries) ×`.
    pub(in crate::ai::workers) const fn attempt_retries(&self, configured: usize) -> usize {
        if matches!(self.trial, Some(true)) {
            0
        } else {
            configured
        }
    }

    /// Whether a paid call may be started (issue #942 W1, issue #1190). A
    /// `closed` breaker admits every caller; `half_open` admits only the gate
    /// holding the trial token (`self.trial == Some(true)`, or `None` when the
    /// trial read failed — an unreadable breaker fails open). A failed read
    /// **admits**: this consult only ever saves money, so a database hiccup must
    /// not stop the pipeline.
    pub(in crate::ai::workers) async fn admits(&self) -> bool {
        if !self.enabled {
            return true;
        }
        let holds_trial = self.trial.unwrap_or(true);
        self.queue
            .provider_admits(self.provider, self.model, holds_trial)
            .await
            .unwrap_or(true)
    }

    /// Record one **retryable provider failure** (issue #871, D-A3) and report
    /// whether it opened the breaker.
    ///
    /// Without this the breaker could never open from real traffic: the counter
    /// is only ever incremented here, so an unwired worker would ship a breaker
    /// whose claim filter, holds and expiry machinery were all inert.
    pub(in crate::ai::workers) async fn record_failure(
        &self,
        retry_after: Option<std::time::Duration>,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        // Issue #926: the provider's own wait rides in the outcome, so the
        // breaker's `retry_at` — and with it the probe schedule and every hold's
        // `until` — already respects it. A hint-less failure reports `None` and
        // keeps the pre-#926 behaviour exactly.
        let decision = self
            .queue
            .record_provider_outcome(
                self.provider,
                self.model,
                breakdown_core::ai::ProviderOutcome::RetryableFailure { retry_after },
                self.threshold,
            )
            .await
            .unwrap_or_else(|error| {
                // Best-effort: a failed write must not fail the job.
                tracing::warn!(%error, "#871 provider breaker: could not record a failure");
                breakdown_core::ai::provider_health::BreakerDecision::unchanged(
                    breakdown_core::ai::provider_health::BreakerCounters {
                        state: ProviderBreakerState::Closed,
                        consecutive_failures: 0,
                        flap_count: 0,
                        closed_at: None,
                        retry_at: None,
                    },
                )
            });
        decision.opened
    }

    /// Record that a paid call **succeeded**: reset the counter and, when that
    /// closes a half-open breaker, release the pair's held jobs (D-A6 — a close
    /// on a paid call is as good as a close on a probe).
    pub(in crate::ai::workers) async fn record_success(&self) {
        if !self.enabled {
            return;
        }
        let decision = self
            .queue
            .record_provider_outcome(
                self.provider,
                self.model,
                breakdown_core::ai::ProviderOutcome::Success,
                self.threshold,
            )
            .await;
        match decision {
            Ok(decision) if decision.closed => {
                // The held rows must stop claiming a wait that is over.
                match self
                    .queue
                    .release_held_jobs(self.provider, self.model)
                    .await
                {
                    Ok(released) if !released.is_empty() => tracing::warn!(
                        provider = self.provider.as_str(),
                        model = self.model,
                        released = released.len(),
                        "#871 provider breaker: closed on a successful paid call — held jobs released"
                    ),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(
                        %error,
                        "#871 provider breaker: could not release held jobs after a close"
                    ),
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "#871 provider breaker: could not record a success");
            }
        }
    }

    /// The current verdict, for building the hold the worker parks the job with.
    pub(in crate::ai::workers) async fn breaker(&self) -> Option<ProviderBreakerSnapshot> {
        self.queue
            .provider_breaker(self.provider, self.model)
            .await
            .ok()
    }
}
