// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::pin::Pin;
use utoipa::ToSchema;
use uuid::Uuid;
#[cfg(test)]
#[path = "ports_tests.rs"]
mod ports_tests;

use crate::error::DomainError;

use super::reasoning::ReasoningEffort;
use crate::shared::{AggregateVersion, BlockId, UserId};

use super::apply_run::{ApplyRunRequest, ClaimedApplyRun};

use super::document::{ExtractionOptions, RenderOptions, RenderedPage, StructuredDocument};

use super::preview::{SchedulePageExtraction, ScriptContext, ShootingSchedule};

use super::provider_health::{BreakerCounters, BreakerDecision, ProviderOutcome};

use super::views::{
    AiImportAttempt, AiImportJob, AiImportJobId, AiImportProgress, AiImportTarget, AppliedEpisode,
    ApplyImportSummary, ApplyProgress, ApplyRunId, ApplyRunState, DocumentKind, ModelPricing,
    ProviderBreakerState, ProviderHold, SourceFormat, Telemetry,
};

/// Curated providers. The enum is intentionally non-exhaustive so adding a
/// provider is additive and does not break downstream matches.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    #[serde(rename = "openai")]
    OpenAI,
    /// Google Gemini via its official OpenAI-compatible endpoint
    /// (issue #675). `"google"` is accepted as an alias on input so the
    /// provider can be addressed by either key; the canonical wire key is
    /// `"gemini"`.
    #[serde(rename = "gemini", alias = "google")]
    Gemini,
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "eurouter", alias = "openrouter_eu")]
    EURouter,
    /// Scaleway Generative APIs (Paris, France) — OpenAI-compatible, ADR-041
    /// `D2` production candidate (issue #968).
    #[serde(rename = "scaleway")]
    Scaleway,
    /// OVHcloud AI Endpoints (EU) — OpenAI-compatible, ADR-041 `D2`
    /// production candidate (issue #968).
    #[serde(rename = "ovhcloud")]
    Ovhcloud,
    /// Nebius Token Factory (EU) — OpenAI-compatible, ADR-041 `D2`
    /// production candidate (issue #968). Its ZDR guarantee is an
    /// ORGANIZATION-level account switch, so it is only satisfied with the
    /// operator's attestation (see [`vision_zdr_requires_attestation`]).
    #[serde(rename = "nebius")]
    Nebius,
    #[serde(rename = "neuralwatt")]
    Neuralwatt,
    #[serde(rename = "opencode-go")]
    OpenCodeGo,
    #[serde(rename = "opencode")]
    OpenCode,
    Ollama,
}

impl LlmProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Gemini => "gemini",
            Self::OpenRouter => "openrouter",
            Self::EURouter => "eurouter",
            Self::Scaleway => "scaleway",
            Self::Ovhcloud => "ovhcloud",
            Self::Nebius => "nebius",
            Self::Neuralwatt => "neuralwatt",
            Self::OpenCodeGo => "opencode-go",
            Self::OpenCode => "opencode",
            Self::Ollama => "ollama",
        }
    }

    /// Stable provider key used by infra's hardcoded URL registry. No URL is
    /// accepted from a user or stored in the core aggregate.
    pub const fn curated_base_url_key(self) -> &'static str {
        self.as_str()
    }

    pub const fn is_local(self) -> bool {
        matches!(self, Self::Ollama)
    }
}

/// The curated provider set in display order. Single source for the providers
/// and models endpoints; a new `LlmProvider` variant must be added to the
/// exhaustive `as_str` match above (compile-time) and to this list (curation).
pub const CURATED_PROVIDERS: [LlmProvider; 11] = [
    LlmProvider::OpenAI,
    LlmProvider::Gemini,
    LlmProvider::OpenRouter,
    LlmProvider::EURouter,
    LlmProvider::Scaleway,
    LlmProvider::Ovhcloud,
    LlmProvider::Nebius,
    LlmProvider::Neuralwatt,
    LlmProvider::OpenCodeGo,
    LlmProvider::OpenCode,
    LlmProvider::Ollama,
];

/// Pre-egress data-protection declarations required before any screenplay or
/// shooting-schedule page image is serialized to an external OpenAI-compatible
/// vision endpoint (ADR-041 `D2`, issue #960).
///
/// Unpublished screenplays and schedules are confidential production IP subject
/// to NDAs and GDPR. Every provider starts undeclared (fail-closed) until all
/// three guarantees are explicitly asserted here; local [`LlmProvider::Ollama`]
/// performs zero external egress.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VisionEgressPolicy {
    pub zero_data_retention: bool,
    pub no_training_on_inputs: bool,
    pub eu_data_residency: bool,
}

/// Look up the declared [`VisionEgressPolicy`] for `provider` (ADR-041 `D2`).
///
/// Fail-closed by construction: any provider without an explicit three-way
/// declaration returns `false` on at least one guarantee and is rejected before
/// any image part is serialized.
#[must_use]
pub const fn vision_egress_policy(provider: LlmProvider) -> VisionEgressPolicy {
    match provider {
        LlmProvider::EURouter => VisionEgressPolicy {
            zero_data_retention: true,
            no_training_on_inputs: true,
            eu_data_residency: true,
        },
        LlmProvider::Ollama => VisionEgressPolicy {
            zero_data_retention: true,
            no_training_on_inputs: true,
            eu_data_residency: true,
        },
        // --- Issue #968: EU pay-as-you-go vision fallbacks (ADR-041 `D2`) ---
        // Verified 2026-11-25 against the provider's own published policy.
        // Scaleway, "Data privacy" (reviewed 2025-10-03): "By default we apply
        // a Zero Data Retention Policy", inputs are not used for training and
        // "Your personal data may be stored in the following region: Paris,
        // France".
        //
        // `zero_data_retention: true` here is NOT the unqualified claim it looks
        // like: the same policy documents an exception that our calls are
        // subject to. "For Serverless ... only in the event of misuse ... such
        // as a request triggering a 500 HTTP error (1 out of a million
        // requests) ... Data is stored for up to two weeks ... This temporary
        // data storage does not apply to Dedicated Deployments." Serverless is
        // exactly what we call, so a synchronous request does NOT escape it —
        // an earlier revision of this comment claimed otherwise and was wrong.
        // The exception is ACCEPTED under `D2` with that scope (misuse/error
        // path — the provider's example is a `500`, quoted as ~1 in 10^6, and
        // it names no closed list of triggers, so a successful call is not
        // claimed to be exempt; ≤2 weeks, triage-only); the acceptance, its
        // scope and the Batch API's separate
        // 24 h input retention (we never use Batch) are recorded in ADR-041
        // `D2.1` → "Accepted exceptions". Changing either side means changing
        // both: this flag and the ADR paragraph.
        // https://www.scaleway.com/en/docs/generative-apis/reference-content/data-privacy/
        LlmProvider::Scaleway => VisionEgressPolicy {
            zero_data_retention: true,
            no_training_on_inputs: true,
            eu_data_residency: true,
        },
        // OVHcloud, "AI Endpoints" product page: "Zero data retention: We keep
        // only the data required for billing purposes", "Service hosted at
        // OVHcloud in the European Union" and "Your data is never used to
        // train our models".
        // https://www.ovhcloud.com/en/public-cloud/ai-endpoints/
        LlmProvider::Ovhcloud => VisionEgressPolicy {
            zero_data_retention: true,
            no_training_on_inputs: true,
            eu_data_residency: true,
        },
        // Nebius Token Factory: no training on prompts/inputs/outputs and EU
        // residency are declared by the provider, but ZERO DATA RETENTION is
        // an ORGANIZATION-level switch (`ZDR Mode` in the account settings,
        // admin-only, off by default). Nothing in this workspace can observe
        // it, so the ZDR requirement stays FALSE here — fail-closed, the state
        // the ADR calls "a correct `false`" rather than a TODO-shaped `true`.
        // `vision_egress_policy_for_config` lifts exactly this one flag when the
        // operator attests the setting on the AI config (`zdr_attested`); the
        // deployment prerequisite is documented in
        // `docs/operations/runbooks.md` → "AI import vision egress".
        //
        // `eu_data_residency: true` carries a documented caveat, also recorded
        // in ADR-041 `D2.1`: Nebius's legal guide states that PUBLIC endpoints
        // show `Region: Global` and that "the processing location is decided
        // dynamically, is not tied to any single data center, and can change at
        // any time without prior notice" — only a Dedicated Endpoint in a chosen
        // region is a contractual region commitment. What this flag therefore
        // asserts is the DATA-residency half: any retained copy lives in Finland
        // (EU) and the DPA/SCCs govern processing wherever it runs, while the
        // per-request processing region is NOT guaranteed. The owner accepted
        // that caveat for the vision path, where ZDR means no retained copy at
        // all; do not read this flag as "processing stays in the EU".
        LlmProvider::Nebius => VisionEgressPolicy {
            zero_data_retention: false,
            no_training_on_inputs: true,
            eu_data_residency: true,
        },
        LlmProvider::OpenAI
        | LlmProvider::Gemini
        | LlmProvider::OpenRouter
        | LlmProvider::Neuralwatt
        | LlmProvider::OpenCodeGo
        | LlmProvider::OpenCode => VisionEgressPolicy {
            zero_data_retention: false,
            no_training_on_inputs: false,
            eu_data_residency: false,
        },
    }
}

/// Whether `provider`'s zero-data-retention guarantee is an ACCOUNT-level
/// switch that this workspace cannot observe (issue #968).
///
/// For such a provider [`vision_egress_policy`] deliberately reports
/// `zero_data_retention: false`: a boolean the code cannot verify must never be
/// asserted as `true`. The operator attests the account setting per AI config
/// instead, and [`vision_egress_policy_for_config`] is the only place that
/// turns that attestation into an effective policy.
#[must_use]
pub const fn vision_zdr_requires_attestation(provider: LlmProvider) -> bool {
    matches!(provider, LlmProvider::Nebius)
}

/// The effective [`VisionEgressPolicy`] for ONE AI configuration (issue #968).
///
/// Identical to [`vision_egress_policy`] except for the single flag an operator
/// can attest: a provider whose ZDR is an account switch
/// ([`vision_zdr_requires_attestation`]) satisfies the ZDR requirement when
/// `zdr_attested` is set. The other two guarantees are ALWAYS taken from the
/// provider declaration — an attestation can never invent a no-training or
/// EU-residency promise, and it can never lift a provider the table does not
/// declare (a non-owner stays non-compliant whatever the config says).
#[must_use]
pub const fn vision_egress_policy_for_config(
    provider: LlmProvider,
    zdr_attested: bool,
) -> VisionEgressPolicy {
    let declared = vision_egress_policy(provider);
    VisionEgressPolicy {
        zero_data_retention: declared.zero_data_retention
            || (zdr_attested && vision_zdr_requires_attestation(provider)),
        no_training_on_inputs: declared.no_training_on_inputs,
        eu_data_residency: declared.eu_data_residency,
    }
}

/// Whether `policy` satisfies all three ADR-041 `D2` requirements for
/// multimodal page-image egress.
#[must_use]
pub const fn vision_egress_compliant(policy: VisionEgressPolicy) -> bool {
    policy.zero_data_retention && policy.no_training_on_inputs && policy.eu_data_residency
}

/// Infra supplies the hardcoded URL for a curated provider.
pub trait CuratedLlmProvider: Send + Sync {
    fn base_url(provider: LlmProvider) -> &'static str;
}

#[async_trait]
pub trait AiConfigCommands: Send + Sync {
    async fn create(
        &self,
        actor: UserId,
        command: super::commands::CreateAiConfig,
    ) -> Result<(Uuid, AggregateVersion), DomainError>;
    async fn update(
        &self,
        actor: UserId,
        command: super::commands::UpdateAiConfig,
    ) -> Result<AggregateVersion, DomainError>;
    async fn revoke(
        &self,
        actor: UserId,
        command: super::commands::RevokeAiConfig,
    ) -> Result<AggregateVersion, DomainError>;
}

#[async_trait]
pub trait AiConfigRepository: Send + Sync {
    async fn find_by_id(&self, id: Uuid) -> Result<super::views::AiConfigView, DomainError>;

    /// List the caller's configs, newest first (issue #337).
    ///
    /// Backs `GET /v1/ai-import/config`. The default empty impl keeps
    /// test-only backends compiling; production and API fakes override it.
    async fn list_for_user(
        &self,
        _user_id: &UserId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<super::views::AiConfigView>, DomainError> {
        Ok(Vec::new())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModelInfo {
    pub id: String,
    pub display_name: Option<String>,
    pub provider: LlmProvider,
    /// Whether the curated catalog designates this model as the provider's
    /// recommended default for a new AI-config creation (issue #471). Only
    /// set by the curated models endpoint (`curated_models`); models fetched
    /// live from a provider never carry the flag (`false`).
    ///
    /// `#[serde(default)]`: the flag is additive on the wire — a backend
    /// that predates the field deserializes it as `false`, so clients keep
    /// their "first model" fallback for pre-flag deployments (CodeRabbit
    /// review, PR #489).
    #[serde(default)]
    pub recommended: bool,
    /// Pricing snapshot from the `ai_import.ai_model_pricing` read model
    /// (issue #675). `None` for models without known pricing (e.g. local
    /// Ollama models) — never a fabricated zero-price object. Additive with
    /// `serde(default)` on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    /// Every `reasoning_effort` this model DECLARES, empty when it declares none
    /// (2026-11-20 output-budget investigation).
    ///
    /// Carried on the model list so a client can offer exactly the levels the
    /// selected pair accepts instead of discovering a `400` at import time —
    /// which is why the picker has to react to the model selection, not to one
    /// global list. Additive with `serde(default)`: a backend that predates the
    /// field (or a live provider catalogue we cannot read) yields an empty list,
    /// i.e. "no choosable level", never a guessed one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_reasoning_efforts: Vec<ReasoningEffort>,
    /// Whether this model is known to accept **page images** (issue #1013), so
    /// a client can filter its vision picker instead of offering a model that
    /// will answer `400` on the first page.
    ///
    /// `true` only for a model in a provider's verified vision catalogue
    /// (`core::ai::vision::curated_vision_model_ids`). Additive with
    /// `serde(default)`: a backend that predates the field, a live provider
    /// catalogue this workspace cannot verify, and every text/decision/image
    /// model report `false` — an unverified capability is never asserted.
    #[serde(default)]
    pub supports_vision: bool,
    /// Whether this model is measured **inside** the extraction-quality band
    /// (issue #1089, lever 5), so a client can hint that an import needs a model
    /// whose extraction was actually accepted.
    ///
    /// `true` only for a `(provider, model)` pair a corpus measurement found
    /// inside the band; an unmeasured pair reports `false` for the same reason
    /// the vision flag does — an unverified capability is never asserted. It is a
    /// **hint**, not a filter: the save edge refuses only a pair measured OUTSIDE
    /// the band, so a picker that hid every `false` row would hide models the
    /// server accepts.
    ///
    /// Additive with `serde(default)`: a backend that predates the field, a live
    /// provider catalogue this workspace never measured, and every
    /// decision/image/vision model report `false`.
    #[serde(default)]
    pub supports_script_extraction: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmChatRequest {
    pub provider: LlmProvider,
    pub model: String,
    pub prompt: String,
    pub source_text: String,
    pub max_tokens: u32,
    /// Serialized schema passed by infra to a constrained provider. Core does
    /// not generate or validate this provider-specific schema.
    pub response_schema: Option<serde_json::Value>,
    /// Provider-side reasoning effort (`reasoning_effort`), e.g. `"low"`.
    ///
    /// `None` sends no field at all, so the provider's own default applies — the
    /// behaviour of every call before this field existed. The capability is
    /// provider-declared and must not be assumed: Neuralwatt publishes
    /// `capabilities.reasoning_effort` plus `reasoning.default_effort`, and
    /// OpenRouter-style gateways list it in `supported_parameters`. Only send it
    /// to a model that advertises it; an unsupported parameter is answered with
    /// `400`.
    ///
    /// Introduced for the 2026-11-20 output-budget investigation: a reasoning
    /// model that spends its whole output ceiling before emitting its first
    /// content token answers `content: null` with `finish_reason: "length"`,
    /// which the client used to treat as a permanent failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

#[async_trait]
pub trait LlmModelCatalog: Send + Sync {
    async fn list(
        &self,
        provider: LlmProvider,
        vaulted_key: &str,
    ) -> Result<Vec<ModelInfo>, DomainError>;
}

/// Token and energy usage of one LLM call, extracted from the provider
/// response (issue #675). Accumulated across all chunks and bounded
/// truncation/parse retries of a job; persisted via `record_worker_telemetry`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmCallUsage {
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Prompt tokens served from the provider cache.
    pub cached_tokens_in: u64,
    /// Hardware energy reported by the provider (e.g. Neuralwatt), in
    /// millijoules.
    pub energy_millijoules: u64,
}

impl LlmCallUsage {
    /// Element-wise saturating accumulation across calls.
    pub fn accumulate(&mut self, other: Self) {
        self.tokens_in = self.tokens_in.saturating_add(other.tokens_in);
        self.tokens_out = self.tokens_out.saturating_add(other.tokens_out);
        self.cached_tokens_in = self.cached_tokens_in.saturating_add(other.cached_tokens_in);
        self.energy_millijoules = self
            .energy_millijoules
            .saturating_add(other.energy_millijoules);
    }

    /// The element-wise sum of a **per-request ledger** (issues #794, #970).
    ///
    /// This is the only honest way to collapse a ledger: the summed counters
    /// lose the request boundaries the energy cap is applied to, so every
    /// caller that persists or prices usage keeps the ledger and derives the
    /// totals from it here.
    #[must_use]
    pub fn total(calls: &[Self]) -> Self {
        let mut total = Self::default();
        for call in calls {
            total.accumulate(*call);
        }
        total
    }
}

/// One paid provider request on a job's billed-call ledger (issue #970,
/// CodeRabbit review PR #967 round 14).
///
/// The `(provider, model)` attribution travels **with** the request, not beside
/// the job: the pair a worker calls comes from configuration, so a re-drive can
/// run under a different pair than the attempt that paid for it (a changed
/// `AI_IMPORT` model, a different `AI_DOCUMENT_PARSER` path). The completion-time
/// cost snapshot must therefore price every persisted request with the rate card
/// that actually billed it, and the #794 energy cap stays per request *within*
/// each pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BilledCall {
    pub provider: LlmProvider,
    pub model: String,
    pub usage: LlmCallUsage,
    /// Which cost component the request belongs to (issue #1188, CodeRabbit
    /// review PR #1201).
    ///
    /// The completion cost snapshot prices every ledger entry with the
    /// `(provider, model)` pair it carries; the component records WHICH side of
    /// the import paid for it, so an attempt that records the Decision-Model
    /// calls it already bought before a retryable failure can seed the next
    /// attempt's decision accumulator instead of counting them as extraction
    /// usage. `#[serde(default)]`: every entry written before this field existed
    /// is an extraction request.
    #[serde(default)]
    pub component: BilledComponent,
}

/// The cost component one ledger entry belongs to (issue #1188, CodeRabbit
/// review PR #1201).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BilledComponent {
    /// Extraction requests — chunk, schedule page and zoning page calls. The
    /// default for every entry written before the field existed.
    #[default]
    Extraction,
    /// Decision-Model requests — chunk scoring (issue #722) and the Pass-2
    /// outfit-continuity pass (issue #768). Kept apart so a later attempt can
    /// restore them into the decision cost component with its own rate card.
    Decision,
}

impl BilledCall {
    /// The usages of a ledger, in billing order — what a re-drive seeds its
    /// accumulator from (the attribution stays on the ledger and is used by the
    /// cost snapshot).
    #[must_use]
    pub fn usages(calls: &[Self]) -> Vec<LlmCallUsage> {
        calls.iter().map(|call| call.usage).collect()
    }
}

/// One cost component's accumulated usage **plus** how many billable calls
/// produced it (issue #768) and the per-call usages themselves (issue #794).
///
/// The call count is tracked next to the counters instead of being inferred
/// from them: a successful provider answer may report no usage metadata at all,
/// so an all-zero [`LlmCallUsage`] is a recorded call with zero counters — not
/// an absent one. Only `calls == 0` means "this component spent nothing", which
/// is what keeps an unpriced Decision Model's component (and its honest
/// `incomplete` total) from being dropped.
///
/// `per_call` retains every billable call's own [`LlmCallUsage`] because a
/// provider may cap energy per **request** (Neuralwatt surge protection): the
/// honest figure is `Σ_calls min(raw_i, token_i)`, and
/// `Σ min(a_i, b_i) <= min(Σ a_i, Σ b_i)` — the aggregate cap is only an upper
/// bound and can overstate what was billed (issue #794). The ledger is bounded
/// by the job's request budget (`max_chunks_per_script` extraction calls plus
/// the bounded Decision-Model passes), i.e. a few hundred entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageAccumulator {
    /// Summed counters of every recorded call.
    pub usage: LlmCallUsage,
    /// Number of billable calls that produced `usage` (saturating).
    pub calls: u32,
    /// Per-call usage in call order, written only by [`Self::record`] (issue
    /// #794). `#[serde(default)]`: additive on any persisted payload.
    #[serde(default)]
    pub per_call: Vec<LlmCallUsage>,
}

impl UsageAccumulator {
    /// Record one call's usage: accumulate the counters, keep the entry for the
    /// per-request pricing of issue #794, and count the call, whatever the
    /// counters say.
    pub fn record(&mut self, usage: LlmCallUsage) {
        self.usage.accumulate(usage);
        self.calls = self.calls.saturating_add(1);
        self.per_call.push(usage);
    }

    /// Record every request of a per-request ledger, in order (issues #794,
    /// #970) — one entry per billed request, never one aggregate entry.
    pub fn record_all(&mut self, calls: &[LlmCallUsage]) {
        for call in calls {
            self.record(*call);
        }
    }

    /// The requests this component's cost is priced over (issue #794).
    ///
    /// Normally the retained per-call ledger. An accumulator whose counters were
    /// set without a ledger (a hand-built value, or a payload recorded before
    /// the ledger existed) prices as the single aggregate request — which is
    /// exactly the pre-#794 figure, never a zero.
    #[must_use]
    pub fn priced_calls(&self) -> &[LlmCallUsage] {
        if self.per_call.is_empty() {
            std::slice::from_ref(&self.usage)
        } else {
            &self.per_call
        }
    }
}

/// The parsed output of one LLM call plus its usage telemetry (design D3).
///
/// `usage` is the **per-request ledger** of the paid responses this outcome
/// consumed (issue #970, CodeRabbit review PR #967): one adapter call may
/// re-request an answer inside one attempt (truncation/empty-completion
/// retries, issue #925), and the provider bills every one of those requests.
/// Keeping them as separate entries is what lets the energy cap stay
/// per-request (issue #794) — an `LlmCallUsage` aggregate would only bound it.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmCallOutcome<T> {
    pub output: T,
    ledger: Vec<LlmCallUsage>,
    /// The `finish_reason` of the LAST billed response — the terminal status of
    /// the attempt, not of its first request (issue #974, CodeRabbit review
    /// PR #993).
    ///
    /// It exists because the summed [`Self::usage`] cannot answer "was the final
    /// answer cut off?": a truncated first request plus a complete retry reaches
    /// the per-request output ceiling in the SUM while the answer that was
    /// actually decoded is whole. `None` when the adapter's provider sends no
    /// terminal status, which a caller must treat as undecidable — never as
    /// "not truncated".
    finish_reason: Option<String>,
}

impl<T> LlmCallOutcome<T> {
    /// A single-request outcome — the shape of every adapter that issues
    /// exactly one paid request.
    pub fn new(output: T, usage: LlmCallUsage) -> Self {
        Self {
            output,
            ledger: vec![usage],
            finish_reason: None,
        }
    }

    /// An outcome built from the per-request ledger of the attempt's
    /// (re-)requests, in billing order.
    pub fn from_calls(output: T, ledger: Vec<LlmCallUsage>) -> Self {
        Self {
            output,
            ledger,
            finish_reason: None,
        }
    }

    /// Record the terminal status of the response whose content was decoded.
    #[must_use]
    pub fn with_finish_reason(mut self, finish_reason: Option<String>) -> Self {
        self.finish_reason = finish_reason;
        self
    }

    /// The requests this outcome was billed for, in call order.
    #[must_use]
    pub fn calls(&self) -> &[LlmCallUsage] {
        &self.ledger
    }

    /// The terminal `finish_reason` of the decoded response (`"stop"`,
    /// `"length"`, `"content_filter"`, …), when the provider reported one.
    ///
    /// `"length"` is the only value that means the answer was cut off at the
    /// output ceiling; the summed counters must not be used for that question
    /// because they include every discarded request of the attempt.
    #[must_use]
    pub fn finish_reason(&self) -> Option<&str> {
        self.finish_reason.as_deref()
    }

    /// The summed counters of the ledger.
    #[must_use]
    pub fn usage(&self) -> LlmCallUsage {
        LlmCallUsage::total(&self.ledger)
    }
}

/// Hexagonal port for document-structure extraction (ADR-041 `D1`, issue #958).
///
/// An adapter turns raw document bytes (a script or shooting-schedule PDF, or a
/// sidecar's answer) into the canonical
/// [`StructuredDocument`](super::document::StructuredDocument) IR — pages,
/// reading-order blocks, normalized geometry — instead of one flat `String`.
/// Both import workers are generic over this port
/// (`ScriptImportWorker<Q, C, E = PdfInspectorExtractor>`), so the adapter is
/// chosen ONCE at the composition root and dispatched statically: no
/// `Arc<dyn DocumentStructureExtractor>`, no vtable, no `#[async_trait]`
/// boxing. Adapters are small plain structs (`Copy` for the two in-process
/// ones, a cheap `Clone` over `reqwest`'s internally-`Arc` client for the HTTP
/// one) and are passed **by value**.
///
/// Two rules every implementation owes its callers:
///
/// 1. **`parser_fingerprint` is a stable identifier of the extraction
///    algorithm** (`"pdf-inspector-v1"`, `"docling-http-v1"`; the retired
///    Poppler adapters used `"poppler-spatial-v1"` and
///    `"legacy-pdftotext-v1"`). It enters the `#871` chunk fingerprint, so changing
///    it deliberately invalidates cached partial chunks; changing an adapter's
///    output without bumping it quietly resumes chunks cut by the old
///    algorithm.
/// 2. **No page images in the IR.** `extract` returns text and geometry only;
///    images come from [`Self::render_page`], which the caller invokes
///    immediately before one multimodal call and drops immediately after, so
///    retained image memory is bounded by one page rather than by document
///    length (ADR-041 `D1`).
pub trait DocumentStructureExtractor: Send + Sync {
    /// Stable identifier of this extraction algorithm, e.g.
    /// `"pdf-inspector-v1"`. Folded into the `#871` chunk fingerprint
    /// (ADR-041 `D7`), so a change of algorithm restarts extraction at chunk
    /// `0` instead of splicing chunks cut by two different parsers.
    fn parser_fingerprint(&self) -> &'static str;

    /// Extract the document structure.
    ///
    /// Returns `impl Future` (RPITIT) rather than a boxed future: the port is
    /// used through static dispatch only, and an implementation that needs no
    /// async work (a pure HTML transform) must not be forced to allocate.
    fn extract(
        &self,
        bytes: &[u8],
        options: ExtractionOptions,
    ) -> impl std::future::Future<Output = Result<StructuredDocument, DomainError>> + Send;

    /// Render exactly one page to PNG, on demand.
    ///
    /// Takes the **source bytes** again, not the document: the IR deliberately
    /// retains no page images and no copy of the source (ADR-041 `D1`), so the
    /// caller keeps the loaded document for the length of the page loop and
    /// hands it back here. Implementations must bound the render with
    /// `options.max_bytes` and a timeout, and must kill **and reap** a
    /// timed-out or oversized child process.
    fn render_page(
        &self,
        bytes: &[u8],
        page_number: u32,
        options: RenderOptions,
    ) -> impl std::future::Future<Output = Result<RenderedPage, DomainError>> + Send;
}

/// One rendered page image plus an optional spatial text hint from the digital
/// PDF layer for a multimodal vision call (ADR-041 `D2`/`D5`, issue #960).
///
/// `png_bytes` is owned and consumed by value per page iteration — never
/// wrapped in `Arc` and never retained across pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmVisionPageInput {
    pub page_number: u32,
    pub png_bytes: Vec<u8>,
    pub spatial_text_hint: Option<String>,
}

/// Multimodal vision extraction request for one shooting-schedule page
/// (ADR-041 `D2`/`D5`, issue #960).
#[derive(Debug, Clone)]
pub struct LlmVisionRequest {
    pub provider: LlmProvider,
    pub model: String,
    pub prompt: String,
    pub user_context: String,
    pub page: LlmVisionPageInput,
    pub max_tokens: u32,
    pub response_schema: Option<serde_json::Value>,
    pub reasoning_effort: Option<String>,
    /// The AI config's operator attestation that the provider ACCOUNT has
    /// zero data retention enabled (issue #968). Only consulted for providers
    /// whose ZDR is an account switch — see
    /// [`vision_egress_policy_for_config`], which is what the transport gate
    /// resolves before any page image is serialized.
    pub zdr_attested: bool,
}

/// The last-moment ownership check a billable LLM call awaits immediately
/// before it sends a provider request (issue #1205).
///
/// [`LlmClient`]'s `*_guarded` methods await this guard **after** the
/// per-request breaker read and **before** the HTTP request, with no further
/// `await` between the guard and the send: the ownership read is therefore the
/// last observable step before the provider is paid. A guard result retained
/// from an earlier check is not a lock (ADR-046 P1): the lease can lapse and
/// another worker can reclaim the job row while the attempt waits for the
/// breaker.
///
/// This is the same question as `AiImportQueue::claim_is_held`, asked at the
/// seam that actually spends the money. Test/in-memory closures that return
/// `Ok(())` or `Err(DomainError::conflict(..))` implement it through the
/// blanket `Fn` impl below.
#[async_trait]
pub trait ClaimGuard: Send + Sync {
    /// `Ok(())` while the worker still holds the claim; the claim-lost
    /// `Conflict` once it does not, or the failed-read error if the ownership
    /// read itself failed.
    async fn holds(&self) -> Result<(), DomainError>;
}

/// A synchronous guard is a whole verdict on its own, so it needs no await.
#[async_trait]
impl<F> ClaimGuard for F
where
    F: Fn() -> Result<(), DomainError> + Send + Sync,
{
    async fn holds(&self) -> Result<(), DomainError> {
        self()
    }
}

/// Error of a guarded billable LLM call (issue #1205).
///
/// Kept separate so the retry loop can tell a **guard** refusal (claim lost or
/// failed ownership read — never treated as a provider failure) from the
/// provider call's own failure, which keeps its classification unchanged.
#[derive(Debug)]
pub enum GuardedCallError {
    /// The pre-send ownership guard refused the request, or its read failed.
    Guard {
        /// The guard's own domain error: `Conflict` for a lost claim, any
        /// other error for a failed ownership read.
        error: DomainError,
        /// The requests already **billed** before the guard refused (issue
        /// #1202 review). Carried separately because a `Conflict` cannot hold
        /// usage in [`DomainError`]; the retry loop forwards this usage to
        /// accounting before the job is abandoned, without sending another
        /// provider request.
        usage: Box<[LlmCallUsage]>,
    },
    /// The provider call itself failed (the unguarded classification).
    Provider(DomainError),
}

impl GuardedCallError {
    /// Build a guard error carrying the requests already billed before the
    /// refusal (issues #1202, #1205).
    #[must_use]
    pub fn guard(error: DomainError, usage: Vec<LlmCallUsage>) -> Self {
        Self::Guard {
            error,
            usage: usage.into_boxed_slice(),
        }
    }

    /// The underlying domain error, whatever its origin.
    #[must_use]
    pub fn into_domain(self) -> DomainError {
        match self {
            Self::Guard { error, .. } | Self::Provider(error) => error,
        }
    }

    /// The requests already billed before this error, when it carries any.
    ///
    /// For [`Self::Guard`] this is the separate usage payload (which survives
    /// a `Conflict`); for [`Self::Provider`] it is the domain error's own
    /// billed-usage payload.
    #[must_use]
    pub fn billed_usage(&self) -> Option<&[LlmCallUsage]> {
        match self {
            Self::Guard { usage, .. } if !usage.is_empty() => Some(usage),
            Self::Guard { .. } => None,
            Self::Provider(error) => error.billed_usage(),
        }
    }
}

/// The provider's failure keeps its classification when a guarded call assigns
/// it to [`GuardedCallError::Provider`].
impl From<DomainError> for GuardedCallError {
    fn from(error: DomainError) -> Self {
        Self::Provider(error)
    }
}

#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn chat_constrained(
        &self,
        req: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ScriptContext>, DomainError>;

    /// [`Self::chat_constrained`] with a last-moment ownership guard the client
    /// awaits immediately before every billable request (issue #1205).
    ///
    /// The default forwards to [`Self::chat_constrained`] so every existing
    /// test/in-memory client keeps its behaviour; production transports
    /// override it and call the guard after their per-request breaker read and
    /// before the HTTP send.
    async fn chat_constrained_guarded(
        &self,
        req: LlmChatRequest,
        guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<ScriptContext>, GuardedCallError> {
        let _ = guard;
        self.chat_constrained(req)
            .await
            .map_err(GuardedCallError::Provider)
    }

    async fn extract_schedule(
        &self,
        req: LlmChatRequest,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, DomainError> {
        let _ = req;
        Err(DomainError::validation(
            "schedule extraction is not supported by this client",
        ))
    }

    /// [`Self::extract_schedule`] with a last-moment ownership guard
    /// (issue #1205).
    async fn extract_schedule_guarded(
        &self,
        req: LlmChatRequest,
        guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<ShootingSchedule>, GuardedCallError> {
        let _ = guard;
        self.extract_schedule(req)
            .await
            .map_err(GuardedCallError::Provider)
    }

    async fn chat_vision_constrained(
        &self,
        // Borrowed, NOT owned (CodeRabbit review, PR #967): the retry wrapper
        // around this port re-uses the SAME `LlmVisionRequest` across attempts,
        // so an 8 MiB page PNG is never duplicated per retry. Implementations
        // that need ownership clone internally.
        req: &LlmVisionRequest,
    ) -> Result<LlmCallOutcome<SchedulePageExtraction>, DomainError> {
        let _ = req;
        Err(DomainError::validation(
            "multimodal vision schedule extraction is not supported by this client",
        ))
    }

    /// [`Self::chat_vision_constrained`] with a last-moment ownership guard
    /// (issue #1205).
    async fn chat_vision_constrained_guarded(
        &self,
        req: &LlmVisionRequest,
        guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<SchedulePageExtraction>, GuardedCallError> {
        let _ = guard;
        self.chat_vision_constrained(req)
            .await
            .map_err(GuardedCallError::Provider)
    }

    async fn extract_schedule_page(
        &self,
        req: &LlmVisionRequest,
    ) -> Result<LlmCallOutcome<SchedulePageExtraction>, DomainError> {
        self.chat_vision_constrained(req).await
    }

    /// [`Self::extract_schedule_page`] with a last-moment ownership guard
    /// (issue #1205).
    async fn extract_schedule_page_guarded(
        &self,
        req: &LlmVisionRequest,
        guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<SchedulePageExtraction>, GuardedCallError> {
        self.chat_vision_constrained_guarded(req, guard).await
    }

    /// Ask the model for **zone labels only** on one rendered page (issue
    /// #1013) — the structural-zoning pass ADR-041 `D3` reserves for a template
    /// the deterministic Pass 0 cannot read.
    ///
    /// The answer may contain zone names, a confidence and block anchors; it may
    /// NOT contain prose, and [`crate::ai::document::ZoneLabelAnswer`] has no
    /// field to carry any. The document's own bytes stay the only source of
    /// chunk text, which is what keeps `verify_draft_outfits` verbatim.
    ///
    /// Defaulted to a `validation` error: a client without a vision transport
    /// simply cannot answer, and the caller treats that as "no structural
    /// helper" (fail-open) rather than a job failure.
    async fn chat_vision_zone_labels(
        &self,
        req: &LlmVisionRequest,
    ) -> Result<LlmCallOutcome<crate::ai::document::ZoneLabelAnswer>, DomainError> {
        let _ = req;
        Err(DomainError::validation(
            "vision zone labelling is not supported by this client",
        ))
    }

    /// [`Self::chat_vision_zone_labels`] with a last-moment ownership guard
    /// (issue #1205).
    async fn chat_vision_zone_labels_guarded(
        &self,
        req: &LlmVisionRequest,
        guard: Option<&dyn ClaimGuard>,
    ) -> Result<LlmCallOutcome<crate::ai::document::ZoneLabelAnswer>, GuardedCallError> {
        let _ = guard;
        self.chat_vision_zone_labels(req)
            .await
            .map_err(GuardedCallError::Provider)
    }
}

/// One `(provider, model)` pricing row of the read model (issue #675).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPricingRow {
    pub provider: LlmProvider,
    pub model: String,
    pub pricing: ModelPricing,
}

/// Read-model port over `ai_import.ai_model_pricing` (issue #675). The
/// API edge consumes `find_for_model` / `list_for_provider`; the pricing
/// refresh worker consumes `upsert_batch` (UPSERT-only — never deletes rows
/// that a live feed rotated out).
#[async_trait]
pub trait AiModelPricingRepository: Send + Sync {
    async fn find_for_model(
        &self,
        provider: LlmProvider,
        model: &str,
    ) -> Result<Option<ModelPricing>, DomainError>;

    /// All pricing rows of one provider; the model list endpoint attaches
    /// them to the returned `ModelInfo`s.
    async fn list_for_provider(
        &self,
        provider: LlmProvider,
    ) -> Result<Vec<ModelPricingRow>, DomainError>;

    /// UPSERT a batch of pricing rows keyed `(provider, model)`. Existing
    /// rows absent from the batch remain untouched (rotated-model retention).
    async fn upsert_batch(&self, entries: Vec<ModelPricingRow>) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiImportEnqueueRequest {
    pub id: AiImportJobId,
    pub user_id: UserId,
    pub document_kind: DocumentKind,
    pub source_format: SourceFormat,
    pub block_id: Option<BlockId>,
    /// The target the upload DECLARED, resolved at the API edge (issue #771).
    ///
    /// Persisted alongside [`Self::block_id`] as display metadata, not as a
    /// second write target: the apply path keeps pinning itself to `block_id`.
    /// `None` when the season's read metadata could not be resolved — an
    /// honest absence the wire renders as `null`, never a fabricated season.
    pub target: Option<AiImportTarget>,
    pub dedup_key: String,
    pub document_digest: String,
    pub source_handle: String,
    /// The uploaded document's own file name, already sanitized at the API
    /// edge (issue #763). `None` for an upload that carried no name, which the
    /// job row stores as `NULL` — never a fabricated or handle-derived value.
    pub source_file_name: Option<String>,
    /// The provider of the user's active AI config, snapshotted at the API edge
    /// (issue #871, D-A2b).
    ///
    /// Source of the value is the API edge — the only legitimate read-model
    /// consumer, exactly as for the `target` snapshot (#771) and
    /// `source_file_name` (#763). The claim predicate filters on this pair and
    /// runs *before* `resolve_config`, so a stale snapshot is refreshed at the
    /// config-change edge and re-checked (authoritatively) after resolution.
    /// `None` means "could not be resolved" — such a job is never
    /// breaker-filtered, which is the honest degradation.
    pub provider: Option<LlmProvider>,
    /// The model of the user's active AI config. See [`Self::provider`].
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiImportEnqueueResult {
    Enqueued(AiImportJobId),
    Existing(AiImportJobId),
}

#[async_trait]
pub trait AiImportQueue: Send + Sync {
    async fn enqueue(
        &self,
        request: AiImportEnqueueRequest,
    ) -> Result<AiImportEnqueueResult, DomainError>;
    async fn claim_next(&self, worker_id: &str) -> Result<Option<AiImportJob>, DomainError>;

    /// Claim only jobs for a worker's document kind. Production adapters must
    /// apply the filter atomically in SQL so a worker never claims a job for a
    /// different worker type.
    async fn claim_next_kind(
        &self,
        worker_id: &str,
        kind: DocumentKind,
    ) -> Result<Option<AiImportJob>, DomainError>;

    /// Claim the next runnable job **and** release the concurrency permit
    /// orphaned by the worker that previously held it (issue #180).
    ///
    /// A worker that dies mid-job leaves two leases behind: the job lease
    /// (recovered by the reclaim predicate, issue #177) and the permit lease
    /// (recovered only when it lapses, up to `AI_IMPORT_LEASE_SECS` later).
    /// The second one is capacity consumed by a job that is already running
    /// elsewhere. This method closes that gap by deleting the permit recorded
    /// on the job in the *same transaction* as the claim.
    ///
    /// The returned tuple is `(job, released_permit_id)`, where
    /// `released_permit_id` is `Some(orphan)` when this was a re-claim of an
    /// abandoned `running` job and `None` for a fresh `pending`/`failed`
    /// claim. Callers use the id for audit logging only — the release has
    /// already happened.
    ///
    /// Reconciliation is **exactly once**: only the worker that wins the
    /// `FOR UPDATE SKIP LOCKED` race observes a non-null orphan id, the
    /// DELETE is by primary key, and the job's `permit_id` is cleared by the
    /// same statement.
    ///
    /// The claim is left *without* a permit: the caller acquires capacity for
    /// [`AiImportJob::user_id`] next and records it with
    /// [`attach_permit`](Self::attach_permit). Freeing the orphan here rather
    /// than after the acquisition is deliberate — at a saturated ceiling the
    /// reclaiming worker would otherwise be refused the very slot the dead
    /// worker is still holding.
    ///
    /// The default implementation is for backends with no permit link
    /// (in-memory and test queues): it claims normally and reports no orphan.
    async fn claim_next_reconciling(
        &self,
        worker_id: &str,
    ) -> Result<Option<(AiImportJob, Option<Uuid>)>, DomainError> {
        Ok(self.claim_next(worker_id).await?.map(|job| (job, None)))
    }

    /// Kind-filtered variant of
    /// [`claim_next_reconciling`](Self::claim_next_reconciling) with identical
    /// permit-reconciliation semantics.
    async fn claim_next_kind_reconciling(
        &self,
        worker_id: &str,
        kind: DocumentKind,
    ) -> Result<Option<(AiImportJob, Option<Uuid>)>, DomainError> {
        Ok(self
            .claim_next_kind(worker_id, kind)
            .await?
            .map(|job| (job, None)))
    }

    /// Record the permit that now owns this worker's claim.
    ///
    /// Called after the permit was acquired for the job's own `user_id`, so
    /// the per-user ceiling is charged to the user whose work it is. The link
    /// is what lets a future reclaim release this permit if *this* worker dies
    /// (see [`claim_next_reconciling`](Self::claim_next_reconciling)).
    ///
    /// Owner-fenced like every other worker transition: a worker whose lease
    /// lapsed and whose job was reclaimed gets `DomainError::Conflict` rather
    /// than overwriting the new owner's permit link.
    ///
    /// The default implementation is a no-op for backends with no permit link.
    async fn attach_permit(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _permit_id: Uuid,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Return a claimed job to the runnable pool without counting an attempt.
    ///
    /// Used when a worker claimed a job but could not acquire capacity for it:
    /// the job never ran, so it must not be charged a retry, and it must not
    /// stay `running` until its lease lapses. Owner-fenced.
    ///
    /// The default implementation is a no-op: in-memory queues have no lease,
    /// so an unreleased claim cannot block a later one.
    async fn release_claim(&self, _id: AiImportJobId, _worker_id: &str) -> Result<(), DomainError> {
        Ok(())
    }

    /// The **per-request billed-call ledger** this job row already carries
    /// (issue #970, CodeRabbit review PR #967): one entry per paid provider
    /// request of EVERY earlier attempt of the job, in billing order.
    ///
    /// This — not the completion-time telemetry counters — is what a re-drive
    /// seeds its accumulator from. Two reasons, both CodeRabbit findings on PR
    /// #967 that the summed counters could not satisfy:
    ///
    /// * the energy cap of issue #794 is per **request**, and
    ///   `Σ min(raw_i, token_i) < min(Σ raw, Σ token)`: seeding one aggregate
    ///   entry overstates the billed energy of every prior request;
    /// * the completion-time write (`record_worker_telemetry`) already covers
    ///   the whole job, so seeding the same numbers again on top of the
    ///   stored-chunk replay double-counts a crashed attempt.
    ///
    /// Empty for a first attempt and for queues that do not track usage.
    async fn recorded_billed_calls(
        &self,
        _id: AiImportJobId,
    ) -> Result<Vec<BilledCall>, DomainError> {
        Ok(Vec::new())
    }

    /// Append billed requests to the RUNNING job row's ledger.
    ///
    /// Two callers, one storage shape: the worker appends each paid request as
    /// soon as it was billed (so a crash cannot lose it), and the hold/failure
    /// path appends the usage an error carried (a provider answer that was
    /// billed but whose output was discarded). Neither ever rewrites an entry
    /// — the ledger is append-only, which is what makes it safe to seed from
    /// on the next attempt. Queues without usage persistence treat this as a
    /// no-op.
    async fn append_billed_calls(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _calls: &[BilledCall],
        // Idempotency key (issue #970, CodeRabbit review PR #967 round 12):
        // ONE key per append site, reused verbatim across write retries, so a
        // lost acknowledgement after commit can never add the same calls a
        // second time.
        _key: Uuid,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn get(&self, id: AiImportJobId) -> Result<Option<AiImportJob>, DomainError>;

    /// List the caller's jobs, newest first (issue #337).
    ///
    /// Backs `GET /v1/ai-import/jobs`. The default empty impl keeps
    /// test-only backends compiling; production and API fakes override it.
    async fn list_for_user(
        &self,
        _user_id: &UserId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<AiImportJob>, DomainError> {
        Ok(Vec::new())
    }

    // --- Lifecycle transitions (owner-fenced) ------------------------------
    //
    // A claim can expire, so two workers may briefly run the same job: the
    // original worker is still executing while a second one has already
    // reclaimed it. Every worker-originated transition therefore carries the
    // claiming `worker_id`, and production adapters MUST reject the write when
    // the caller no longer owns the claim (`DomainError::Conflict`). Without
    // this fence a stale worker would silently overwrite the new owner's
    // result — e.g. stamping an outdated `preview_handle` over a fresh
    // success, or failing a job another worker just completed.

    /// The claim lease window, when the implementation has one.
    ///
    /// Workers derive their heartbeat interval from this so a long job keeps
    /// its claim alive. `None` (the default) means "no lease" — in-memory and
    /// test queues never expire a claim, so they need no heartbeat.
    fn lease_window(&self) -> Option<std::time::Duration> {
        None
    }

    /// Whether `worker_id` still owns the claim on job `id`, read from the
    /// authoritative job row (issues #1188, #1202).
    ///
    /// This is the **read-side** counterpart of the owner-fenced lifecycle
    /// writes below. The worker's own heartbeat flag is only a cache of what a
    /// renewal observed on an earlier tick, so it can be up to one renewal
    /// interval stale — long enough for a new owner to have reclaimed the row
    /// while the old owner still believes it holds the claim. Workers therefore
    /// ask this before every paid request, next to the heartbeat flag.
    ///
    /// `Ok(false)` means the row names another owner, or the job left
    /// `running`, or its lease deadline has passed (the job is reclaimable), or
    /// it is gone: the caller abandons the job instead of spending on work it
    /// no longer owns. An `Err` is a **failed read**, not a lost claim — the
    /// caller must propagate it as the read error it is, never treat it as
    /// proof of ownership or of loss.
    ///
    /// The default returns `Ok(true)` for backends without a lease: in-memory
    /// and test queues never expire a claim, so there is nothing to fence.
    async fn claim_is_held(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(true)
    }

    /// Re-affirm `running` and extend the claim lease (heartbeat).
    async fn mark_running(&self, id: AiImportJobId, worker_id: &str) -> Result<(), DomainError>;
    async fn mark_succeeded(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        preview_handle: &str,
    ) -> Result<(), DomainError>;
    /// Record one failed attempt and schedule the next one.
    ///
    /// `retry_after` is the wait the provider asked for (`Retry-After` /
    /// `X-RateLimit-Reset`, issue #926), carried from the failure's payload. When
    /// the job keeps its retry budget, the implementation uses it as a **floor**
    /// on `next_attempt_at` (clamped: a provider claiming `Retry-After: 86400`
    /// must not freeze the queue for a day) and leaves the ladder untouched when
    /// it is `None`. A waiting job holds no concurrency permit, which is why this
    /// wait may be minutes where the in-attempt one is capped at seconds.
    async fn mark_failed(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        error_summary: &str,
        error_code: Option<&str>,
        retryable: bool,
        retry_after: Option<std::time::Duration>,
    ) -> Result<(), DomainError>;

    /// Terminate the job as [`JobStatus::PayloadUnavailable`] (issue #181).
    ///
    /// Called when a worker finds that a durable payload the job needs — its
    /// source document or its preview blob — is *absent* from storage. The
    /// remaining retry budget is deliberately bypassed: every retry could only
    /// re-discover the same absence, while consuming a concurrency permit and
    /// a claim each time.
    ///
    /// Only absence leads here. A storage backend that is merely unreachable
    /// yields `DomainError::ServiceUnavailable` and must keep using
    /// [`mark_failed`](Self::mark_failed) with `retryable = true`, because the
    /// bytes may well still be there.
    ///
    /// Owner-fenced like every other worker transition.
    ///
    /// The default implementation records a non-retryable failure, which is
    /// the closest equivalent for backends without the distinct status
    /// (in-memory and test queues).
    async fn mark_payload_unavailable(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        error_summary: &str,
        error_code: Option<&str>,
    ) -> Result<(), DomainError> {
        self.mark_failed(id, worker_id, error_summary, error_code, false, None)
            .await
    }

    /// Park a claimed job on its provider's breaker **without** spending a
    /// retry (issue #871, D-A4).
    ///
    /// Deliberately not `mark_failed`:
    ///
    /// | | `mark_failed` | `mark_held` |
    /// |---|---|---|
    /// | `retries` | +1 | **unchanged** |
    /// | attempt row | appended | **one per hold series** (issue #942 W2) |
    /// | `status` | `failed` → maybe `dead_letter` | `failed` |
    /// | `next_attempt_at` | job backoff (1 min · 2^n) | the breaker's `retry_at` |
    /// | `last_error` | error summary | provider summary (old clients keep the #822 narrative) |
    /// | `progress` | kept on the retryable branch | kept |
    /// | `provider_hold` | cleared | set |
    ///
    /// The budget must not be consumed by an attempt that never reached the
    /// provider, and the attempt history must not fill with identical rows —
    /// that is the whole point of the separate write.
    ///
    /// **One row per hold *series* (issue #942 W2).** A hold that appends nothing
    /// left the most common real provider state — repeated failures ending in a
    /// hold — with zero diagnosable evidence: `last_error` held a bare problem
    /// `code`, and `ai_import_job_attempt` stayed empty, so an operator could not
    /// tell a client timeout from an HTTP status from a provider body. The
    /// implementation therefore appends **the first** hold of a series (the one
    /// that starts `provider_hold_series_started_at`) with the bounded failure
    /// narrative in `error_summary` and its registered code in `error_code`, and
    /// appends nothing for the re-holds of the same series. `retries` stays
    /// untouched either way — a hold still charges no retry.
    ///
    /// Owner-fenced like every other worker transition. The implementation also
    /// owns the hold **series clock** (`COALESCE(provider_hold_series_started_at,
    /// now())`) and therefore the `hold_deadline`, so a re-hold can never
    /// restart the expiry budget (D-C4).
    ///
    /// The default hands the job back through
    /// [`release_claim`](Self::release_claim) — the pre-existing "return a
    /// claimed job to the runnable pool **without** counting an attempt"
    /// transition. That is the honest fallback for a backend with no durable
    /// breaker: nothing is charged, and the job stays claimable. Falling back to
    /// [`mark_failed`](Self::mark_failed) would charge the very budget this
    /// write exists to protect.
    ///
    /// `hold_window_secs` is the configured
    /// `AI_IMPORT_MAX_PROVIDER_HOLD_SECS`: the deadline is derived from the
    /// job's own series clock plus this window, so it must be passed in rather
    /// than inferred from the hold's `hold_deadline - until` (that difference is
    /// short by the current open window, which grows to 30 min under flapping).
    async fn mark_held(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        _hold: ProviderHold,
        _hold_window_secs: u64,
        _evidence: Option<&HoldEvidence>,
    ) -> Result<(), DomainError> {
        self.release_claim(id, worker_id).await
    }

    /// Materialize a hold on every **runnable** job of a pair (issue #871,
    /// D-A4 writer 2).
    ///
    /// Runs on the `closed → open` transition: a job whose pair is already open
    /// is never claimed, so an owner-fenced write could not reach it — it would
    /// sit `pending` with no reason and no deadline, which is exactly the
    /// invisibility #822 removed. No claim, no owner, no provider call.
    ///
    /// Returns the ids it touched so the caller can notify each one through the
    /// existing hub.
    ///
    /// The default implementation is a no-op for backends with no job table.
    async fn hold_runnable_jobs(
        &self,
        _provider: LlmProvider,
        _model: &str,
        _hold: ProviderHold,
        _hold_window_secs: u64,
    ) -> Result<Vec<AiImportJobId>, DomainError> {
        Ok(Vec::new())
    }

    /// Re-point every held job of a pair at a new probe time (issue #871,
    /// D-A6 `half_open → open`).
    ///
    /// Without it a held job would display a resume time that has already
    /// passed while the claim predicate — which reads the **breaker**, not the
    /// job — keeps it unclaimable.
    ///
    /// The default implementation is a no-op for backends with no job table.
    async fn refresh_held_jobs(
        &self,
        _provider: LlmProvider,
        _model: &str,
        _until: jiff::Timestamp,
    ) -> Result<Vec<AiImportJobId>, DomainError> {
        Ok(Vec::new())
    }

    /// Rewrite the breaker-key snapshot of one job (issue #871, D-A2b).
    ///
    /// The snapshot is taken at enqueue, but the pair a job actually uses is
    /// resolved per attempt. When the two differ the resolved pair wins: the
    /// claim predicate must filter on the pair the next attempt will call, or a
    /// job could be filtered forever against a breaker it no longer uses.
    ///
    /// Owner-fenced: only the worker holding the claim may rewrite it, so a
    /// displaced worker cannot stamp a pair onto a job another worker is running.
    ///
    /// The default implementation is a no-op for backends without a snapshot.
    async fn stamp_breaker_pair(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _provider: LlmProvider,
        _model: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Rewrite the breaker-key snapshot of **every runnable job of one user**
    /// (issue #871, D-A2b layer 1).
    ///
    /// The config-change edge calls this: when a user switches provider or model,
    /// their queued jobs must be filtered against the breaker of the pair they
    /// will now use — not the one they were enqueued with. One statement, and it
    /// deliberately touches only `pending`/`failed` rows: a `running` job has an
    /// owner and its own attempt refreshes the snapshot authoritatively, and a
    /// terminal job will never be claimed again.
    ///
    /// `vision` carries the configured Vision slot when it is known (issues
    /// #1013, #1190): a page-streamed PDF schedule job is gated on that pair,
    /// not on the assistant pair, so its snapshot follows the Vision slot while
    /// every other runnable job follows `provider`/`model`. `Some(None)` means
    /// the config has no Vision slot (PDF schedules follow the assistant pair);
    /// outer `None` means the Vision slot could not be determined from the
    /// committed state (stale projection) and PDF schedule rows must be left
    /// untouched rather than stamped with a stale pair.
    ///
    /// The default implementation is a no-op for backends without a snapshot.
    async fn restamp_user_breaker_pair(
        &self,
        _user_id: &UserId,
        _provider: LlmProvider,
        _model: &str,
        _vision: Option<Option<(LlmProvider, &str)>>,
    ) -> Result<u64, DomainError> {
        Ok(0)
    }

    /// Release every held job of a pair because the breaker **closed**
    /// (issue #871, D-A6).
    ///
    /// A close means the endpoint answers again, so the wait is over: the rows
    /// drop `provider_hold` and become claimable through their own (now past)
    /// `next_attempt_at`. Without this the marker would linger until each job is
    /// claimed, and a client would keep rendering "waiting until X" for a job
    /// that is already runnable.
    ///
    /// The **hold series clock survives** (`provider_hold_series_started_at` is
    /// deliberately not touched): a short recovery must not hand the next
    /// incident a fresh 6 h budget, which is exactly the flapping hole D-C4
    /// closes. The clock is cleared on claim, or by the sweeper once the job has
    /// been un-held for the stable window.
    ///
    /// The default implementation is a no-op for backends with no job table.
    async fn release_held_jobs(
        &self,
        _provider: LlmProvider,
        _model: &str,
    ) -> Result<Vec<AiImportJobId>, DomainError> {
        Ok(Vec::new())
    }

    /// Expire held jobs whose own `hold_deadline` passed (issue #871, D-C4).
    ///
    /// The **only** path that can reach such a job: it is `failed` while its
    /// pair is open, so the claim predicate keeps it unclaimable, and
    /// [`mark_held`](Self::mark_held)'s owner fence needs a `running` row that
    /// no longer exists. A claim-free sweeper therefore performs it, keyed on
    /// the job's own deadline rather than on any claim.
    ///
    /// `retries` stays untouched — the document did not fail, the provider did,
    /// so the operator's "documents that failed" count must not be inflated by
    /// infrastructure — and `provider_hold` is kept with
    /// `state = expired`, the durable marker that separates an expiry from a
    /// spent retry budget.
    ///
    /// Returns the ids it dead-lettered.
    ///
    /// The default implementation is a no-op for backends with no job table.
    async fn expire_provider_holds(
        &self,
        _error_summary: &str,
        _error_code: Option<&str>,
    ) -> Result<Vec<AiImportJobId>, DomainError> {
        Ok(Vec::new())
    }

    /// The provider breaker's verdict for one `(provider, model)` pair
    /// (issue #871).
    ///
    /// Consulted by the worker at the **chunk boundary** and by the in-attempt
    /// retry loop before every attempt, which is how an outage stops costing
    /// money mid-run: the in-flight request is not aborted (an aborted HTTP
    /// request is not refunded), so the only honest saving is not *starting* the
    /// next one. The overspend bound is therefore exactly one chunk per worker.
    ///
    /// The default reports `closed` — a backend with no durable breaker admits
    /// everything, which is exactly the pre-#871 behaviour.
    async fn provider_breaker(
        &self,
        _provider: LlmProvider,
        _model: &str,
    ) -> Result<ProviderBreakerSnapshot, DomainError> {
        Ok(ProviderBreakerSnapshot::closed())
    }

    /// Record one paid-call outcome in the durable breaker (issue #871, D-A3).
    ///
    /// This is the **write** side of the breaker and the only thing that makes
    /// it real: without it `consecutive_failures` never moves, so a closed
    /// breaker can never open from actual traffic and the claim filter, the holds
    /// and the expiry machinery would all be inert.
    ///
    /// Only **retryable provider failures** may be recorded as
    /// [`ProviderOutcome::RetryableFailure`] — a revoked key or an entitlement 4xx
    /// is permanent (#637) and would convert one user's misconfiguration into an
    /// outage for everyone on the endpoint.
    ///
    /// Returns the transition, so the caller can act on it: `opened` means the
    /// caller holds its job, `closed` means the pair's held jobs may be released.
    ///
    /// The default reports "nothing changed" for backends without a breaker.
    async fn record_provider_outcome(
        &self,
        _provider: LlmProvider,
        _model: &str,
        _outcome: ProviderOutcome,
        _threshold: u32,
    ) -> Result<BreakerDecision, DomainError> {
        Ok(BreakerDecision::unchanged(BreakerCounters {
            state: ProviderBreakerState::Closed,
            consecutive_failures: 0,
            flap_count: 0,
            closed_at: None,
            retry_at: None,
        }))
    }

    /// Whether a paid call for this pair may be started right now.
    ///
    /// Derived from [`provider_breaker`](Self::provider_breaker) so there is one
    /// source of truth for "may this caller start a paid call". `holds_trial`
    /// says whether the caller holds the `half_open` trial token (issue #1190);
    /// a caller that does not know must not claim it. A **failed read fails
    /// open**: this consult only ever *saves* money, so a database hiccup must
    /// not silently stop the whole pipeline.
    async fn provider_admits(
        &self,
        provider: LlmProvider,
        model: &str,
        holds_trial: bool,
    ) -> Result<bool, DomainError> {
        // Issue #942 W1: `admits_paid_call`, not `admits_claim` — a `half_open`
        // breaker must let the single claimed trial job start its one call.
        Ok(self
            .provider_breaker(provider, model)
            .await
            .map_or(true, |snapshot| snapshot.admits_paid_call(holds_trial)))
    }

    /// Publish live extraction progress for a claimed job (issue #664).
    ///
    /// Owner-fenced like every other worker transition: a worker whose lease
    /// lapsed and whose job was reclaimed gets [`DomainError::Conflict`]
    /// rather than overwriting the new owner's progress — the displaced
    /// worker aborts before its next billable LLM call.
    ///
    /// Throttling contract (ADR-038 D3): called only at stage boundaries and
    /// once per completed chunk (`1..=chunks_total`), NEVER per generated
    /// LLM token.
    ///
    /// The default is a no-op for backends and test fakes that do not track
    /// progress.
    async fn mark_progress(
        &self,
        _id: AiImportJobId,
        _worker_id: &str,
        _progress: &AiImportProgress,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Claim (or steal) the **apply-run slot** of one job (issue #800).
    ///
    /// The apply path had no single-flight gate, so two accepted applies of one
    /// `succeeded` job could run at once: their counters overwrote each other
    /// and the first run to finish cleared the slot, closing the still-running
    /// run's stream. This is the atomic claim that makes the run unique.
    ///
    /// Returns `true` when `run_id` now owns the slot, `false` when a **live**
    /// run already does (the caller answers `409 ai-import.apply-in-flight`).
    /// A claim whose payload is older than
    /// [`ApplyProgress::STALE_AFTER`] belongs to a dead process and is stolen
    /// inside the same statement — the crash/release path needs no separate
    /// reaper.
    ///
    /// The claim also bumps the job's monotonic run counter
    /// ([`ApplyRunState::seq`]), which is what lets the apply stream tell "no run
    /// ever started" from "a run started and already ended".
    ///
    /// Production adapters MUST refuse the claim while the job is not
    /// `succeeded` (same predicate as [`mark_apply_progress`](Self::mark_apply_progress)).
    ///
    /// The default answers `true` for backends and test fakes that do not track
    /// the slot: an adapter with no slot has nothing to single-flight.
    async fn claim_apply_run(
        &self,
        _id: AiImportJobId,
        _run_id: ApplyRunId,
    ) -> Result<bool, DomainError> {
        Ok(true)
    }

    /// Read the apply-run slot of one job (issue #800): its owning run, the
    /// monotonic run counter, the owner's last published payload and the instant
    /// that owner was **last heard from** ([`ApplyRunState::owner_claimed_at`],
    /// issues #863/#911: the claim stamps it, and the owner's lease renewal
    /// re-stamps it while it executes).
    ///
    /// `None` when the job does not exist (the stream closes). The apply stream
    /// needs the counter, not just the payload: a run that starts and clears
    /// between two re-reads leaves no payload behind, and inferring "a run
    /// happened" from the frames it managed to emit is exactly the bug this
    /// read fixes.
    ///
    /// The claim instant is not decorative: the single-flight claim
    /// ([`claim_apply_run`](Self::claim_apply_run)) judges an owner that has
    /// published **nothing** by that owner-scoped stamp, so a refusal cannot
    /// report an age for that state without it — which is what left a run that
    /// died before its first frame unageable (issue #863).
    ///
    /// The default **mirrors [`get`](Self::get)** rather than reporting an
    /// empty slot: the stream ends when this returns `None`, so a default
    /// `None` would cut the stream off after its snapshot frame — with no final
    /// `null` frame — for every adapter that publishes progress and wake-ups but
    /// does not track a slot. Such an adapter has no counter to offer either, so
    /// `seq` stays `0` and the owner is derived from the payload it published:
    /// the pre-#800 behaviour (a run that starts and clears between two reads
    /// stays invisible) without losing the runs it *did* publish.
    async fn apply_run_state(
        &self,
        id: AiImportJobId,
    ) -> Result<Option<ApplyRunState>, DomainError> {
        Ok(self.get(id).await?.map(|job| {
            let progress = job.apply_progress;
            let owner = progress.as_ref().map(|frame| frame.run_id);
            ApplyRunState {
                owner,
                // The fallback has no separate attribution column; the job view
                // already answers "which run does this outcome belong to", which
                // is exactly what the reader needs.
                result_run_id: job.apply_run_id,
                seq: 0,
                // A job DTO carries no claim instant, and guessing one from the
                // row's `updated_at` is exactly what #863 review rejected: the
                // owner is derived from the payload here, so an age comes from
                // that payload anyway.
                owner_claimed_at: None,
                // The fallback adapter tracks no durable slot: it can report
                // the payload it published (#800) but not the state machine
                // #899 added, so `idle`/`None` is the honest answer — the same
                // "nothing comparable recorded" posture as the claim instant.
                state: job.apply_state,
                result: job.apply_result,
                progress,
            }
        }))
    }

    /// Publish (or clear, with `None`) the progress of one **apply run**
    /// (issues #762, #800).
    ///
    /// Fenced by the run identity, not by a worker lease: an apply runs against
    /// a job that is already terminal (`succeeded`), so there is no claim to
    /// fence on — the same contract as
    /// [`record_telemetry`](Self::record_telemetry), the other write the API
    /// edge performs. A write from a run that no longer owns the slot is a
    /// no-op, which is what keeps a superseded (stale-stealing) run from
    /// ending the current run's stream.
    ///
    /// `None` clears the payload **and** releases the slot: the run ended
    /// (successfully or not) and the dedicated apply stream closes on that
    /// signal instead of on a timeout. The run counter is never cleared, so the
    /// ended run stays provable. Every write is expected to wake
    /// [`subscribe`](Self::subscribe).
    ///
    /// The default is a no-op for backends and test fakes that do not track
    /// apply progress.
    async fn mark_apply_progress(
        &self,
        _id: AiImportJobId,
        _run_id: ApplyRunId,
        _progress: Option<&ApplyProgress>,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Persist a validated apply request and leave the slot **`requested`**
    /// (issue #899, design D2).
    ///
    /// This replaces "run the apply here" with "record that a run was asked
    /// for": the body is the resolved reviewer request (see
    /// [`ApplyRunRequest`]), the `run_id` is the identity the caller already
    /// answered to its client, and the state is what a worker loop polls. The
    /// claim itself keeps the #800 predicate unchanged — slot free, or the
    /// current owner demonstrably dead — so a second dispatch while a live run
    /// owns the slot still answers `409 ai-import.apply-in-flight` (issue #805)
    /// and the client's reaction stays *attach*, not *retry*.
    ///
    /// `false` means a live run owns the slot (the caller refuses); `true` means
    /// the slot is now `requested` under `run_id` and a worker may pick it up on
    /// **any** replica — including after a rolling deploy, because the request
    /// lives on the row instead of in the request that accepted it.
    ///
    /// The claim also clears any previous `apply_result`: a new run must never
    /// be readable as the outcome of the one before it.
    ///
    /// The default delegates to [`claim_apply_run`](Self::claim_apply_run) and
    /// discards the request: an adapter that does not track the slot (in-memory
    /// and test queues) keeps its old single-flight behaviour and simply has no
    /// durable work item to hand out.
    async fn request_apply_run(
        &self,
        id: AiImportJobId,
        run_id: ApplyRunId,
        _request: &ApplyRunRequest,
    ) -> Result<bool, DomainError> {
        self.claim_apply_run(id, run_id).await
    }

    /// Claim one **`requested`** (or stale-`running`) apply run for execution
    /// and flip it to `running` (issue #899, design D1/D3).
    ///
    /// One atomic transition, deliberately not two calls: the adopt case
    /// (`requested` → `running`) must keep the `run_id` the client was told
    /// about, while the takeover case (a `running` slot whose owner went silent
    /// for [`ApplyProgress::STALE_AFTER`]) must mint a **new** identity — the
    /// dead owner's late write has to fail the fence. `takeover_run_id` is what
    /// the caller supplies for the second case and what the return value
    /// reports as authoritative.
    ///
    /// `None` when the row is neither requested nor stale-running (another
    /// worker won the race, or the run already finished).
    ///
    /// The default reports no work item, which is the pre-#899 behaviour: a
    /// queue that has no durable slot has nothing to hand out.
    async fn begin_apply_run(
        &self,
        _id: AiImportJobId,
        _takeover_run_id: ApplyRunId,
    ) -> Result<Option<ClaimedApplyRun>, DomainError> {
        Ok(None)
    }

    /// Persist a successful run's outcome, clear the progress payload and land
    /// the slot in `done` (issue #899, design D4).
    ///
    /// Owner-fenced: a displaced owner (its slot was taken over) gets
    /// [`DomainError::Conflict`] instead of overwriting the new owner's state.
    /// This is the **only** success path that clears `apply_progress` — a
    /// dropped connection no longer can, because the run outlives the request.
    ///
    /// The default is a no-op for adapters without a durable slot.
    async fn complete_apply_run(
        &self,
        _id: AiImportJobId,
        _run_id: ApplyRunId,
        _summary: &ApplyImportSummary,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Persist a failed run's registered problem `code`, clear the progress
    /// payload and land the slot in `failed` (issue #899, design D4).
    ///
    /// The code — never a prose detail — is what the client branches on
    /// (ADR-031), and it is the only failure fact that survives the request.
    /// Owner-fenced like [`complete_apply_run`](Self::complete_apply_run).
    ///
    /// The default is a no-op for adapters without a durable slot.
    async fn fail_apply_run(
        &self,
        _id: AiImportJobId,
        _run_id: ApplyRunId,
        _code: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// List the job ids whose apply slot awaits execution (issue #899).
    ///
    /// Covers both recovery shapes in one poll: a `requested` row (nobody has
    /// picked it up yet — the crash-between-claim-and-dispatch case) and a
    /// `running` row whose owner has been silent for longer than
    /// [`ApplyProgress::STALE_AFTER`] (the crashed-worker case, the same window
    /// the single-flight steal uses, so the two can never disagree).
    ///
    /// The claim itself is [`begin_apply_run`](Self::begin_apply_run): this list
    /// is advisory, and a row another worker already took must not be executed
    /// twice — which is exactly what the atomic transition guarantees.
    ///
    /// The default returns nothing, so an adapter without a durable slot never
    /// spawns work.
    async fn requested_apply_runs(&self, _limit: i64) -> Result<Vec<AiImportJobId>, DomainError> {
        Ok(Vec::new())
    }

    /// Renew the lease of the run that currently owns one apply slot
    /// (issue #911).
    ///
    /// Every single-flight predicate above is **silence**-based: a `running`
    /// slot whose owner published nothing for [`ApplyProgress::STALE_AFTER`] may
    /// be taken over ([`claim_apply_run`](Self::claim_apply_run),
    /// [`request_apply_run`](Self::request_apply_run)), and
    /// [`requested_apply_runs`](Self::requested_apply_runs) hands that row to
    /// the next poll. That is enough for a **script** apply, whose row loop
    /// publishes progress frames continuously — and it is exactly wrong for a
    /// **schedule** apply, which is a single merge loop over the project's
    /// existing scenes and days and publishes no frames at all: a run that
    /// simply outlives the window looks like a dead owner and gets stolen
    /// *while it is still executing*.
    ///
    /// This is the run-scoped proof of life that closes the hole. The owner
    /// stamps its own claim instant while it executes, and every predicate
    /// compares that stamp with the published payload's own via `GREATEST` — so
    /// the renewal also covers the *between-frames* gap of a script apply (its
    /// trailing step publishes one `finalizing` frame and then works), not only
    /// the payload-less schedule case. A genuinely dead owner (killed replica,
    /// cancelled task) stops renewing with its task, which is what keeps the
    /// existing crash recovery unchanged: the window still expires.
    ///
    /// Owner-fenced like [`record_run_telemetry`](Self::record_run_telemetry):
    /// `false` means the slot moved on (the run was taken over, or it already
    /// reached its terminal transition and freed the slot), so the caller stops
    /// renewing instead of hammering a claim it provably lost.
    ///
    /// The default reports `true`: an adapter that tracks no durable slot has no
    /// lease that could lapse, and the caller's renewal loop stays a no-op.
    async fn renew_apply_run(
        &self,
        _id: AiImportJobId,
        _run_id: ApplyRunId,
    ) -> Result<bool, DomainError> {
        Ok(true)
    }

    /// Subscribe to wake-up notifications for one job (issue #664).
    ///
    /// Storage-agnostic push seam for the SSE endpoint: every adapter that
    /// changes a job's state or progress is expected to wake the stream — in
    /// PostgreSQL mode via `pg_notify` bridged into the in-process hub, in
    /// in-process modes (test fakes, future SQLite) by direct publication.
    /// The stream yields the job id itself; receivers always re-read the
    /// authoritative row via [`AiImportQueue::get`], so duplicate or lagged
    /// notifications are harmless.
    ///
    /// The default is an empty stream for backends without push distribution
    /// (existing in-memory fakes keep compiling and simply never wake — the
    /// SSE snapshot is still delivered).
    fn subscribe(&self, _id: AiImportJobId) -> Pin<Box<dyn Stream<Item = AiImportJobId> + Send>> {
        Box::pin(futures::stream::empty())
    }

    /// Insert a job that is ALREADY terminal (`succeeded`) and points at
    /// [preview_handle] — the storage seam for the `test-support`-only stored
    /// preview fixture (issue #748).
    ///
    /// Exists because the fixture must be *deterministic*: the ordinary
    /// lifecycle needs a worker claim (`enqueue` → `claim_next_kind` →
    /// `mark_succeeded`), and a claim is not addressable by id — it hands out
    /// the oldest runnable job, so a busy or worker-polled queue either wins the
    /// race or leaves the fixture's own `pending` row (and its blobs) behind.
    /// A row inserted straight into a terminal state can never be claimed and
    /// never occupies the runnable pool.
    ///
    /// Compile-time absent unless the `test-support` feature is enabled; the
    /// default refuses, so every existing adapter keeps compiling unchanged and
    /// an adapter that does not implement it fails loudly instead of writing a
    /// half-seeded job.
    #[cfg(feature = "test-support")]
    async fn seed_succeeded(
        &self,
        _request: AiImportEnqueueRequest,
        _preview_handle: &str,
    ) -> Result<(), DomainError> {
        Err(DomainError::ServiceUnavailable {
            code: &crate::error_registry::DOMAIN_SERVICE_UNAVAILABLE,
            reason: "seed_succeeded is not implemented by this AI import queue adapter".to_owned(),
            retry_after: None,
            usage: None,
        })
    }

    /// Record telemetry produced by a *worker* while it holds the claim.
    ///
    /// Owner-fenced like the other worker transitions: a displaced worker must
    /// not overwrite the telemetry of the worker that reclaimed the job. It is
    /// deliberately separate from [`record_telemetry`](Self::record_telemetry)
    /// because that one is called from the API apply path, where the job is
    /// already terminal and there is no claim to fence on.
    async fn record_worker_telemetry(
        &self,
        id: AiImportJobId,
        worker_id: &str,
        telemetry: Telemetry,
    ) -> Result<(), DomainError>;

    /// Record apply-time telemetry from the API boundary. Not owner-fenced:
    /// the job is terminal by then and no worker holds a claim.
    async fn record_telemetry(
        &self,
        id: AiImportJobId,
        telemetry: Telemetry,
    ) -> Result<(), DomainError>;

    /// Record apply-time telemetry **fenced to the run that owns the slot**
    /// (issue #899).
    ///
    /// The apply path is not owner-fenced the way a claim is: a run that went
    /// silent long enough to be taken over can still finish afterwards and
    /// reach the telemetry write last. Unfenced, that late write would stamp the
    /// **new** run's slot with the old run's accept signal and edit distance,
    /// and `applied` would describe a request the slot no longer holds. Hence
    /// the fence: the write only lands while `run_id` still owns the slot.
    ///
    /// Returns `false` when the slot moved on (the caller logs it and keeps the
    /// outcome it already persisted — telemetry is never part of the apply's
    /// success contract).
    ///
    /// The default delegates to [`record_telemetry`](Self::record_telemetry)
    /// and reports a landed write: a fake that does not model the slot keeps the
    /// pre-#899 behaviour.
    async fn record_run_telemetry(
        &self,
        id: AiImportJobId,
        _run_id: ApplyRunId,
        telemetry: Telemetry,
    ) -> Result<bool, DomainError> {
        self.record_telemetry(id, telemetry).await.map(|()| true)
    }

    /// List a job's recorded attempt history, newest first (issue #637).
    ///
    /// Backs the `attempts` field of `GET /ai-import/jobs/{id}` so the reason
    /// an earlier attempt failed stays retrievable after `last_error` was
    /// overwritten. `limit` is clamped by the adapter.
    ///
    /// The default returns no history for backends that do not persist
    /// attempts (in-memory and test queues).
    async fn list_attempts(
        &self,
        _id: AiImportJobId,
        _limit: i64,
    ) -> Result<Vec<AiImportAttempt>, DomainError> {
        Ok(Vec::new())
    }

    /// Delete a **terminal** job row (issue #671).
    ///
    /// Backs `DELETE /v1/ai-import/jobs/{id}`. Only terminal jobs
    /// (`succeeded`, `dead_letter`, `payload_unavailable` — the exact set of
    /// [`JobStatus::is_terminal`](super::views::JobStatus::is_terminal)) may
    /// be deleted: `pending`/`running`/`failed` rows are leased, queued or
    /// backed off, and removing one would corrupt the claim/permit machinery.
    /// The API handler refuses those with the registered
    /// `ai-import.job-not-deletable` 409 before this method is reached; the
    /// status predicate in the adapter's statement is the authoritative
    /// backstop, not the only defense.
    ///
    /// Returns `true` when a row was deleted, `false` when no terminal row
    /// existed for `id` (never existed, already gone, or non-terminal — the
    /// caller maps `false` to the established `ai-import.not-found` 404).
    /// Attempt-history and payload-cleanup rows go via their
    /// `ON DELETE CASCADE` foreign keys; the adapter MUST also remove the
    /// apply-idempotency mapping rows, which have no FK to the job row.
    ///
    /// The default reports "not deleted" for backends without row deletion
    /// (in-memory and test queues); production adapters MUST override it.
    async fn delete_terminal(&self, _id: AiImportJobId) -> Result<bool, DomainError> {
        Ok(false)
    }

    /// Attach the write target of a block-less job — **set-once** (issue #829).
    ///
    /// Backs `PUT /v1/ai-import/jobs/{id}/target`. The block id and the number
    /// the visible snapshot renders are written by ONE statement, so the guard
    /// value and the displayed target cannot drift; `target_season_id` stays
    /// what the upload resolved (the handler refuses a block of another season
    /// before this is reached).
    ///
    /// Set-once is enforced in the statement, not by a read-then-write in the
    /// handler: `WHERE block_id IS NULL AND accept_as_is IS NULL`. `accept_as_is`
    /// is the persisted "an apply landed" fact (`AiImportJob::applied` is derived
    /// from it), so a job whose rows already went into a block cannot be moved
    /// afterwards. A repeated attach of the SAME block is reported as
    /// [`TargetAttachOutcome::Unchanged`] and writes nothing.
    ///
    /// The default refuses loudly instead of returning a benign value: an
    /// adapter that cannot attach must not look like a successful no-op, because
    /// the caller would then render a target the job does not carry.
    async fn set_target_once(
        &self,
        _id: AiImportJobId,
        _block_id: BlockId,
        _block_number: i32,
    ) -> Result<TargetAttachOutcome, DomainError> {
        Err(DomainError::ServiceUnavailable {
            code: &crate::error_registry::DOMAIN_SERVICE_UNAVAILABLE,
            reason: "this AI import queue adapter cannot attach a target block".to_owned(),
            retry_after: None,
            usage: None,
        })
    }
}

/// What [`AiImportQueue::set_target_once`] did (issue #829).
///
/// Distinguishing these four is the whole contract: `Unchanged` is a successful
/// idempotent repeat, while `AlreadySet` and `AlreadyApplied` are refusals with
/// different user-facing narratives (the target is taken / the rows are already
/// written). Collapsing them would force the handler to re-read and re-diagnose
/// state the adapter already observed atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetAttachOutcome {
    /// The target was attached by this call.
    Attached,
    /// The job already carried exactly this block — nothing was written.
    Unchanged,
    /// A different block is already attached; the job is unchanged.
    AlreadySet {
        /// The block that won, so the client can render it.
        existing_block_id: BlockId,
    },
    /// An apply already recorded rows for this job; its target is frozen.
    AlreadyApplied,
    /// No such job (or it vanished between the read and the write).
    NotFound,
    /// The job carries no target **season**, so it cannot receive a block.
    ///
    /// The season is what the attach is authorized against and what the write
    /// keeps alongside the block number: storing one without the other would
    /// leave a row whose target no longer decodes. No path produces that state
    /// today (every upload resolves a season); the outcome exists so the
    /// adapter's refusal is truthful instead of borrowing another outcome's
    /// name.
    NoTargetSeason,
}

/// Idempotency mapping from a reviewed preview row to the aggregate it was
/// applied to.
///
/// One preview produces **several kinds of row**: the scene a draft row
/// describes, the figures that row names, and each of its costumes. They share
/// the row's `draft_ref`, so a mapping is addressed by the full key
/// `(preview_id, draft_ref, aggregate_kind, ordinal)` — without the kind and the
/// ordinal, the first costume of a scene would resolve to the scene's own
/// aggregate (design D4).
///
/// A figure is the exception, and deliberately so: a `Character` is a *season*
/// concept, not a scene concept, so its `draft_ref` is the preview-wide
/// [`crate::ai::character_mapping_ref`] of its normalised name rather than the
/// scene row that mentioned it. Keying it per scene row would create one
/// aggregate per mention (measured live: 268 mentions over 131 scenes) and
/// destroy the costume continuity the domain exists to manage.
///
/// A mapping exists in two states, discriminated by [`Self::is_reserved`]:
///
/// * **Reserved** (`aggregate_version == AggregateVersion(0)`) — the
///   `aggregate_id` is durable but the command has not been confirmed to have
///   appended yet. Written by [`AiImportMappingRepository::reserve`] *before*
///   command dispatch so a crashed apply retries onto the *same* aggregate id
///   instead of generating a fresh one (issue #179).
/// * **Confirmed** (`aggregate_version > 0`) — the command appended and the
///   resulting aggregate version is recorded.
///
/// `AggregateVersion(0)` is the established "no version yet" sentinel in this
/// codebase (an empty event stream maps to it), so a reservation needs no
/// extra column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiImportMapping {
    pub preview_id: AiImportJobId,
    pub draft_ref: String,
    pub aggregate_kind: String,
    /// Disambiguates rows that share `draft_ref` *and* `aggregate_kind` — the
    /// costumes of one figure in one scene. Every other kind carries
    /// [`PRIMARY_ORDINAL`].
    pub ordinal: i32,
    pub aggregate_id: Uuid,
    pub aggregate_version: AggregateVersion,
}

/// `aggregate_kind` discriminators of `projection_ai_import_mapping`. A new kind
/// is additive: the column is free text, the discriminator is what keeps the
/// per-row ordinals of one kind from colliding with another kind's.
pub mod mapping_kind {
    pub const SCENE: &str = "scene";
    pub const CHARACTER: &str = "character";
    /// One fundus `Piece` an AI apply created for a draft row. Addressed by the
    /// row's `draft_ref` plus the row-flat piece position (two figures may wear
    /// the same garment, so a per-outfit ordinal would collide).
    pub const PIECE: &str = "piece";
    /// One `Outfit` an AI apply created for a draft row. Addressed by the row's
    /// `draft_ref` plus the outfit's position in the row's outfit list.
    pub const OUTFIT: &str = "outfit";
    pub const SHOOTING_DAY: &str = "shooting_day";
    pub const SCENE_SHOOT: &str = "scene_shoot";
    /// One outfit beat the AI apply added to a draft row's scene (issue
    /// #546 §5.8). Addressed by the figure's preview-wide mapping reference
    /// (the same `draft_ref` the `character` rows use) plus the outfit's
    /// PER-FIGURE position — two figures of one row would otherwise share
    /// one row and the second figure's first beat would silently never be
    /// applied. `aggregate_id` is the scene the beat was added to.
    pub const SCENE_OUTFIT_BEAT: &str = "scene_outfit_beat";
    /// One `Outfit` an AI apply created for a reviewer's continuity selection
    /// (OpenSpec `ai-import-decision-outfit-continuity`). Separate from
    /// [`OUTFIT`] on purpose: a selection is request-carried, so its address
    /// cannot be a preview index — it is the row's `draft_ref` plus the figure's
    /// position in the draft's own character list, and its own kind keeps it from
    /// ever colliding with an extracted row's ordinal.
    pub const OUTFIT_CONTINUITY: &str = "outfit_continuity";
    /// One outfit beat for a reviewer-selected gap row. Same reasoning as
    /// [`OUTFIT_CONTINUITY`]: own kind, addressed by the row's `draft_ref` plus
    /// the figure's draft position.
    pub const SCENE_OUTFIT_BEAT_CONTINUITY: &str = "scene_outfit_beat_continuity";
    /// One episode an AI script apply created for a draft episode group
    /// (issue #581). Keyed by the group ref (`ep:<n>` / `ep-t:<title>`,
    /// [`breakdown_core::ai::DraftEpisode::group_key`]) with
    /// [`PRIMARY_ORDINAL`]; `aggregate_id` is the created Episode.
    pub const EPISODE: &str = "episode";
}

/// Ordinal of a mapping kind that has exactly one row per `draft_ref` — scenes,
/// figures and schedule rows. Only `piece` and `outfit` number their rows,
/// because one scene can carry several outfits per figure and several pieces per
/// outfit.
pub const PRIMARY_ORDINAL: i32 = 0;

impl AiImportMapping {
    /// Version sentinel marking a mapping whose aggregate id is durable but
    /// whose command has not been confirmed as appended.
    pub const RESERVED_VERSION: AggregateVersion = AggregateVersion(0);

    /// Build a reservation for `aggregate_id` (see [`Self::is_reserved`]).
    #[must_use]
    pub fn reservation(
        preview_id: AiImportJobId,
        draft_ref: String,
        aggregate_kind: String,
        ordinal: i32,
        aggregate_id: Uuid,
    ) -> Self {
        Self {
            preview_id,
            draft_ref,
            aggregate_kind,
            ordinal,
            aggregate_id,
            aggregate_version: Self::RESERVED_VERSION,
        }
    }

    /// `true` while the mapping only reserves an id (no confirmed append).
    #[must_use]
    pub fn is_reserved(&self) -> bool {
        self.aggregate_version == Self::RESERVED_VERSION
    }
}

#[async_trait]
pub trait AiImportMappingRepository: Send + Sync {
    /// Look one mapping row up by its full key. A draft scene and its first
    /// costume share a `draft_ref`; only `(kind, ordinal)` tells them apart.
    async fn find(
        &self,
        preview_id: AiImportJobId,
        draft_ref: &str,
        aggregate_kind: &str,
        ordinal: i32,
    ) -> Result<Option<AiImportMapping>, DomainError>;

    /// Durably reserve `mapping.aggregate_id` for
    /// `(preview_id, draft_ref, aggregate_kind, ordinal)` and return the
    /// **winning** row.
    ///
    /// Implementations SHALL be insert-if-absent: when a row already exists
    /// (a previous attempt reserved or confirmed it) that existing row is
    /// returned unchanged, so concurrent or retried applies converge on one
    /// aggregate id. The returned mapping is the one the caller must use —
    /// never the argument.
    ///
    /// Callers reserve *before* dispatching a create-style command, then call
    /// [`Self::insert`] with the real version to confirm (issue #179).
    async fn reserve(&self, mapping: AiImportMapping) -> Result<AiImportMapping, DomainError>;

    /// Upsert a confirmed mapping. Implementations SHALL only ever advance
    /// `aggregate_version` (monotonic), so a late duplicate cannot roll a row
    /// back — including back to a reservation.
    async fn insert(&self, mapping: AiImportMapping) -> Result<(), DomainError>;

    async fn list_by_preview(
        &self,
        preview_id: AiImportJobId,
    ) -> Result<Vec<AiImportMapping>, DomainError>;
}

/// One breaker row as the worker needs to read it (issue #871).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderBreakerSnapshot {
    pub state: ProviderBreakerState,
    pub consecutive_failures: u32,
    pub flap_count: u32,
    /// The next probe time; `None` while `closed`.
    pub retry_at: Option<jiff::Timestamp>,
    /// The **one** job allowed to run the half-open trial (issue #942 W1).
    ///
    /// `half_open` is entered twice: before a probe (lease held, no trial job)
    /// and after a passing preflight (lease released, one trial job). The claim
    /// predicate is the only authority on *which* job may run, because only SQL
    /// can compare the token against the candidate row.
    pub trial_job: Option<Uuid>,
}

impl ProviderBreakerSnapshot {
    /// A pair nobody has observed a failure for yet.
    #[must_use]
    pub const fn closed() -> Self {
        Self {
            state: ProviderBreakerState::Closed,
            consecutive_failures: 0,
            flap_count: 0,
            retry_at: None,
            trial_job: None,
        }
    }

    /// Whether a job of this pair may be claimed. Only `closed` admits a claim:
    /// `retry_at` is the probe schedule, never a claim gate (D-A2).
    ///
    /// Since issue #942 W1 this is **not** the same question as "may a paid call
    /// start": a `half_open` breaker admits exactly one job — the trial holder —
    /// and that fence lives in the claim SQL, which can compare the token with
    /// the candidate row. See [`Self::admits_paid_call`].
    #[must_use]
    pub const fn admits_claim(&self) -> bool {
        matches!(self.state, ProviderBreakerState::Closed)
    }

    /// Whether a **paid call** may start right now from a caller that holds
    /// the `half_open` trial token iff `holds_trial` (issue #942 W1, issue
    /// #1190).
    ///
    /// `closed` admits every caller. `half_open` admits only the trial holder:
    /// the claim predicate fences new claims, but it does not fence a job that
    /// is already running or an old owner whose lease lapsed, so the attempt
    /// boundary must consult the token itself.
    ///
    /// Gates that run *inside* an attempt this answer already admitted use
    /// [`Self::admits_in_attempt_request`].
    #[must_use]
    pub const fn admits_paid_call(&self, holds_trial: bool) -> bool {
        match self.state {
            ProviderBreakerState::Closed => true,
            ProviderBreakerState::HalfOpen => holds_trial,
            ProviderBreakerState::Open | ProviderBreakerState::Expired => false,
        }
    }

    /// Whether an **already-admitted attempt** may issue its next request
    /// (issues #942 W1, #1190).
    ///
    /// Called by the clients' per-request gates (`admits_billable_request`, the
    /// Ollama text/vision/zoning gates), which run after `ProviderGate::admits`
    /// let the attempt start and carry no trial token. `open` refuses; `closed`
    /// and `half_open` admit, because the admission decision — including the
    /// trial-token fence — belongs to the attempt boundary.
    #[must_use]
    pub const fn admits_in_attempt_request(&self) -> bool {
        matches!(
            self.state,
            ProviderBreakerState::Closed | ProviderBreakerState::HalfOpen
        )
    }

    /// Whether **this** job holds the half-open trial token (issue #942 W1).
    ///
    /// While `true` the caller must run **one** request: no in-attempt retries
    /// (`AI_IMPORT_MAX_ATTEMPT_RETRIES` is not applied), so a broken model costs
    /// `1 × request_timeout` per window instead of `3 ×`.
    #[must_use]
    pub fn is_trial_for(&self, job_id: AiImportJobId) -> bool {
        self.state == ProviderBreakerState::HalfOpen && self.trial_job == Some(job_id.as_uuid())
    }
}

/// A breaker row that is **not** closed, as the sweeper/probe task selects it
/// (issue #871, D-A3/D-C4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenBreaker {
    pub provider: LlmProvider,
    pub model: String,
    pub state: ProviderBreakerState,
    pub retry_at: Option<jiff::Timestamp>,
    /// The job currently holding the half-open trial token (issue #942 W1).
    /// `None` means the window has not granted one yet — which is exactly the
    /// condition under which the sweeper grants the next single trial.
    pub trial_job: Option<Uuid>,
    /// When the **outstanding probe lease** started, if one is held
    /// (issue #942 W1 follow-up).
    ///
    /// `None` is the only state in which a trial may be granted directly: a
    /// `half_open` row without a holder and without a lease is one whose last
    /// trial was consumed and whose window has elapsed. A `Some` value is
    /// either a probe **in flight** (the sweeper must leave the transition to
    /// it) or a **stale** lease left by a hung prober (the sweeper must recover
    /// it through `try_begin_probe`, whose takeover branch is exactly what the
    /// stale stamp dates). Without this field the sweeper cannot tell those two
    /// apart and would stamp a holder that the in-flight probe's own fenced
    /// result then clears — two paid trials inside one window.
    pub probe_started_at: Option<jiff::Timestamp>,
}

/// The fence of one probe attempt (issue #871, D-A6).
///
/// `probe_owner` alone is **not** the fence: the same worker (or task instance)
/// can reacquire the lease, and its earlier result would then still match. The
/// fence is `lease_id`, a fresh UUIDv7 written by the `open → half_open` CAS and
/// matched by the result write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeLease {
    pub provider: LlmProvider,
    pub model: String,
    pub owner: String,
    pub lease_id: Uuid,
}

/// What the preflight observed (issue #871 D-A3, capability-accurate since
/// issue #942 W1).
///
/// Still a verdict about the *endpoint and account*, never about a document: a
/// probe result never retires or terminalizes a job. But it is no longer
/// "did something answer": issue #942 F2 recorded that `GET {base}/models`
/// answers `200` for a **bogus** bearer token, so "the endpoint answered" is a
/// verdict that cannot protect the fleet. A `Usable` verdict means *this
/// credential may plausibly pay right now* — and even then it only opens the
/// single-trial door, never the breaker itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The preflight passed: the credential is accepted and (where the provider
    /// reports one) a positive budget remains. Grants **one** un-retried trial
    /// call, never a close (issue #942 W1 a/b).
    Usable,
    /// A rejection (`401`/`402`/`403`), an exhausted balance, a transport error
    /// or a timeout: the breaker stays `open` and the probe schedule advances.
    NotUsable,
}

/// How a provider's usability can be preflighted without paying for a call
/// (issue #942 W1).
///
/// Static, curated data next to [`CuratedLlmProvider`] — never configuration and
/// never a user-supplied URL (ADR-024 SSRF policy). The table is exhaustive over
/// [`LlmProvider`] via a `match` that has no catch-all arm, so adding a variant
/// fails the build until its capability is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeCapability {
    /// An authenticated zero-token `GET {base}/key`: verifies the credential
    /// (`401`/`403`/`402`) **and** reports the account's remaining budget.
    KeyEndpoint,
    /// The unauthenticated local `GET /api/tags` (Ollama: self-hosted, no
    /// account, no bearer token — sending one to a plain-HTTP origin would leak
    /// it, CWE-319).
    LocalTags,
    /// No **verified** zero-token endpoint: the breaker relies on the scheduled
    /// `open → half_open` single-trial transition alone. A public `/models` read
    /// is deliberately not an option here — it answers `200` for an invalid key,
    /// which is the blindness this issue fixes.
    NoPreflight,
}

/// The curated capability of each provider (issue #942 W1).
///
/// `eurouter`/`openrouter` expose `/key`; `ollama` exposes `/api/tags`. The
/// remaining hosted providers have no zero-token endpoint this workspace has
/// verified against a live response, and the #521 rule ("verify before
/// attributing") forbids curating a guess: they use the time-gated trial, which
/// costs **one** call per window instead of `1 + AI_IMPORT_MAX_ATTEMPT_RETRIES`.
#[must_use]
pub const fn probe_capability(provider: LlmProvider) -> ProbeCapability {
    match provider {
        LlmProvider::EURouter | LlmProvider::OpenRouter => ProbeCapability::KeyEndpoint,
        LlmProvider::Ollama => ProbeCapability::LocalTags,
        // Issue #968: the three EU fallbacks expose no zero-token `/key`
        // endpoint this workspace has verified against a live response, so
        // they take the time-gated trial like the other unproven providers.
        LlmProvider::OpenAI
        | LlmProvider::Gemini
        | LlmProvider::Scaleway
        | LlmProvider::Ovhcloud
        | LlmProvider::Nebius
        | LlmProvider::Neuralwatt
        | LlmProvider::OpenCode
        | LlmProvider::OpenCodeGo => ProbeCapability::NoPreflight,
    }
}

/// What a **zero-token account probe** observed about one credential
/// (issue #942 W4).
///
/// Deliberately three members and no free text: the status is what the client
/// renders and what the operator reads, so it must never carry an upstream
/// body (ADR-031 forbids raw provider `detail` on the wire). `Unknown` is a
/// first-class answer, not a failure: the provider may expose no verified
/// endpoint, or the read may time out — and an unknown account state must
/// never be rendered as "unusable" (`#816`: an unknown answer is not a
/// denial) nor admitted as "usable" by a paid-call gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountProbeStatus {
    /// The credential was accepted (and, where the provider reports one, a
    /// positive budget remains).
    Usable,
    /// A rejection (`401`/`402`/`403`) or an exhausted balance: the account
    /// cannot pay right now.
    NotUsable,
    /// No verdict: the provider exposes no verified zero-token endpoint, the
    /// request timed out, or the transport failed. The default, because nothing
    /// has been measured yet.
    #[default]
    Unknown,
}

impl AccountProbeStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Usable => "usable",
            Self::NotUsable => "not_usable",
            Self::Unknown => "unknown",
        }
    }
}

/// The account's remaining budget, as the provider itself reports it
/// (issue #942 W4).
///
/// Two levels of "no number" are deliberately distinct, because the client
/// must not fabricate a `0`:
///
/// * the whole snapshot is `None` — the provider exposes no budget read at all
///   (or there is no credential to read it with), so the surface says
///   "unbekannt";
/// * `remaining` is `None` — the provider answered and reports **no limit**
///   configured, which is the opposite of an exhausted account.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccountBudget {
    pub remaining: Option<f64>,
}

/// One account probe's observation: the verdict plus, where supported, the
/// remaining budget.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AccountProbeSnapshot {
    pub status: AccountProbeStatus,
    pub budget: Option<AccountBudget>,
}

impl AccountProbeSnapshot {
    /// No measurement — the value a provider without a verified endpoint, or
    /// one whose probe was never attempted, answers with.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            status: AccountProbeStatus::Unknown,
            budget: None,
        }
    }

    /// Whether the paid-call gate may resume. `Unknown` is **not** usable: the
    /// breaker must never spend money on an unknown (issue #942 W1).
    #[must_use]
    pub const fn admits_paid_call(self) -> bool {
        matches!(self.status, AccountProbeStatus::Usable)
    }
}

/// One account probe request: **the caller's own** credential (issue #942 W4).
///
/// The identity fields exist for the caching seam, not for the provider call:
/// a budget number is account-scoped, so a cache keyed by `provider` alone
/// would serve one user's balance to another. `key` is `None` for a provider
/// whose preflight carries no credential at all (the local Ollama read).
#[derive(Debug, Clone, Copy)]
pub struct AccountProbeRequest<'a> {
    pub user_id: &'a UserId,
    pub provider: LlmProvider,
    /// The opaque Vault reference the secret was read with — part of the cache
    /// identity, and never secret material itself.
    pub vault_key_id: &'a str,
    pub key: Option<&'a str>,
}

/// The account-usability seam of the recovery probe (issue #942 W4).
///
/// Split from [`ProviderProbe`] (infra) on purpose: the breaker's probe answers
/// "may this pair resume paying" for a **donor job's** credential, while this
/// port answers "is **this caller's** account usable, and how much budget is
/// left" for the HTTP read. Sharing one trait would put a user-readable read
/// and a fleet-wide gate on one signature, and the security rule that separates
/// them (a donor credential must never populate a user-visible response) would
/// live in a comment instead of in the type system.
#[async_trait]
pub trait ProviderAccountProbe: Send + Sync {
    /// Probe `request`'s credential. Never fails: every failure mode is an
    /// [`AccountProbeStatus`], because a health read must not turn a provider
    /// outage into an error page.
    async fn probe_account(&self, request: AccountProbeRequest<'_>) -> AccountProbeSnapshot;
}

/// The bounded evidence of the failure that put a job on a hold (issue #942 W2).
///
/// Owned and pre-bounded on purpose: the worker holds it across an `await`
/// (so no borrow of the error chain survives), and the persistence layer must
/// never receive an unbounded provider body. `code` is the registered problem
/// code of the failure that fired (`ADR-031 D2`), which is what an operator and
/// the attempt-history UI branch on — the summary is the human narrative.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HoldEvidence {
    /// The bounded narrative (`DomainError::to_string()`, capped by the
    /// classifier's 400-character detail budget).
    pub summary: String,
    /// The registered problem code of that failure, when it had one.
    pub code: Option<String>,
}

/// Durable provider-health state, one row per `(provider, model)` pair
/// (issue #871, D-A2).
///
/// The worker loop and the probe/sweeper tasks talk to this port instead of to
/// SQL, so the breaker is unit-testable against a fake and the queue stays
/// unaware of it — the claim predicate is the only place the two meet, and it
/// meets in SQL.
#[async_trait]
pub trait ProviderHealth: Send + Sync {
    /// The current verdict. A pair with no row is `closed` — never seen a
    /// failure, so nothing to hold for.
    async fn state(
        &self,
        provider: LlmProvider,
        model: &str,
    ) -> Result<ProviderBreakerSnapshot, DomainError>;

    /// Count one **retryable** provider failure (D-A1) and open the breaker at
    /// `threshold` consecutive failures.
    ///
    /// Only retryable failures may call this: a revoked key or an entitlement
    /// 4xx is permanent (#637) and would convert one user's misconfiguration
    /// into an outage for everyone on the endpoint.
    ///
    /// When the returned decision has `opened`, the caller materializes the
    /// holds through [`AiImportQueue::hold_runnable_jobs`].
    ///
    /// `retry_after` is the provider's own wait hint (issue #926). It extends the
    /// resulting `retry_at` when it is longer than the open window, which defers
    /// the probe — and, because `ProviderHold::until` is that same instant, the
    /// hold too — instead of re-discovering the same `429` immediately.
    async fn record_failure(
        &self,
        provider: LlmProvider,
        model: &str,
        threshold: u32,
        retry_after: Option<std::time::Duration>,
    ) -> Result<BreakerDecision, DomainError>;

    /// Record that the endpoint answered a **paid call**: reset the failure
    /// count and close. When the returned decision has `closed`, the caller
    /// releases the pair's held jobs through the queue.
    async fn record_success(
        &self,
        provider: LlmProvider,
        model: &str,
    ) -> Result<BreakerDecision, DomainError>;

    /// CAS `open → half_open` with a fresh lease, so exactly one prober runs per
    /// window. `None` when another task already holds the lease or the breaker
    /// is not open.
    async fn try_begin_probe(
        &self,
        provider: LlmProvider,
        model: &str,
        owner: &str,
    ) -> Result<Option<ProbeLease>, DomainError>;

    /// Write a probe result, **fenced to its lease**. `false` when the lease is
    /// stale (another task owns the state now) — the result is then discarded,
    /// which is the same `ensure_claim_owned` discipline every other
    /// owner-fenced write uses.
    ///
    /// Since issue #942 W1 the *success* branch does **not** close the breaker:
    /// a passing preflight only moves `open → half_open` and reports
    /// [`BreakerDecision::trial_due`]. Closing is reserved for
    /// [`Self::record_success`], i.e. a genuine paid call answered the model.
    async fn finish_probe(
        &self,
        lease: &ProbeLease,
        outcome: ProbeOutcome,
    ) -> Result<BreakerDecision, DomainError>;

    /// Every breaker that is not `closed`, for the probe task and the sweeper
    /// (bounded by the caller).
    async fn open_breakers(&self, limit: i64) -> Result<Vec<OpenBreaker>, DomainError>;

    /// Grant the single half-open trial to one waiting job (issue #942 W1).
    ///
    /// Picks the pair's longest-waiting held job, stamps it as the breakers
    /// `trial_job_id` and makes it claimable again. Returns the chosen job, or
    /// `None` when the pair is not `half_open`, already has a trial holder, or
    /// has nobody waiting.
    ///
    /// The default implementation returns `None`: a backend without the durable
    /// breaker has nothing to trial against, and inventing a job id would let a
    /// worker believe it holds a token that no claim predicate enforces.
    async fn begin_provider_trial(
        &self,
        _provider: LlmProvider,
        _model: &str,
    ) -> Result<Option<AiImportJobId>, DomainError> {
        Ok(None)
    }
}

/// One chunk result as the store keeps it (issue #871, D-B1/D-B3).
///
/// The stored unit is the **parsed chunk result** — exactly what one paid call
/// returned — not the applied scene rows. That is what makes the resume unit
/// equal the paid call, which is the only unit that matters for cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredChunk {
    /// 0-based chunk index.
    pub chunk_index: u32,
    /// The per-chunk extraction result.
    pub payload: ScriptContext,
    /// The usage that chunk's call(s) actually consumed.
    pub usage: LlmCallUsage,
    /// The bounded summary re-request's own answer, when this chunk needed one
    /// (issue #1081).
    ///
    /// A resume must not BUY the repair twice: the answer of the one bounded
    /// re-request is stored next to the answer it repairs, so a crash-resume
    /// replays it instead of paying for it again — and the stored artifact pair
    /// reproduces a repaired preview without a re-run. `payload` stays the FIRST
    /// paid call's raw parse (the store's unit is one paid call per slot), so the
    /// repair never overwrites what the merge folds.
    ///
    /// `#[serde(default)]` is mandatory: chunks stored before this field existed
    /// carry no `repair` key and must load as "no repair attempted yet" — the
    /// worker then takes the paid path, exactly as it would for a fresh chunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<ScriptContext>,
}

/// Durable per-chunk extraction results (issue #871, workstream B).
///
/// A retried attempt continues at the first chunk that never completed instead
/// of re-extracting from chunk 0: the issue's evidence is a 42-chunk document
/// that died at chunk 25 three times, i.e. the same ~25 chunks paid for three
/// times.
///
/// The port exists so `workers.rs` stays testable against a fake and the write
/// path never queries a read model.
#[async_trait]
pub trait AiImportChunkStore: Send + Sync {
    /// Every stored chunk of one job, in `chunk_index` order.
    ///
    /// Implementations MUST delete a tail that lies beyond a hole (an index that
    /// is missing while a later one exists) and log it: such a row is
    /// unreachable by construction — the merge pass is a prefix walk — so it can
    /// only ever be garbage.
    async fn load(&self, job_id: AiImportJobId) -> Result<Vec<StoredChunk>, DomainError>;

    /// Open an attempt's chunk set: compare-and-set the extraction fingerprint
    /// and drop the stored chunks when it changed (issue #871, D-B7).
    ///
    /// Implementations MUST run this in the same transaction and the same lock
    /// order as [`put`](Self::put) — job row first, chunk rows second — so an
    /// invalidation can never interleave with a chunk write from a worker that is
    /// about to lose its claim.
    ///
    /// The default reports `Compatible` for backends without a store.
    async fn begin_extraction(
        &self,
        _job_id: AiImportJobId,
        _worker_id: &str,
        _fingerprint: &ExtractionFingerprint,
        _key: &str,
    ) -> Result<ChunkSetState, DomainError> {
        Ok(ChunkSetState::Compatible)
    }

    /// Store one completed chunk, **claim-fenced**.
    ///
    /// The fence is a row lock on the job (`SELECT … FOR UPDATE`), not a
    /// predicate: under READ COMMITTED a bare `INSERT … SELECT … WHERE
    /// status = 'running'` can read the old owner and still commit after another
    /// worker reclaimed the job and invalidated the set (D-B3). Refused writes
    /// return [`DomainError::Conflict`], the same discipline as
    /// `mark_progress`/`mark_failed`.
    ///
    /// `ON CONFLICT (job_id, chunk_index) DO UPDATE` makes a chunk re-run after a
    /// lost write repair itself by overwriting, so resume stays idempotent
    /// without any per-row reservation machinery.
    async fn put(
        &self,
        job_id: AiImportJobId,
        worker_id: &str,
        extraction_key: &str,
        chunk: &StoredChunk,
    ) -> Result<(), DomainError>;

    /// Delete every stored chunk of one job (terminal transitions, GC, and the
    /// invalidation path).
    async fn clear(&self, job_id: AiImportJobId) -> Result<u64, DomainError>;
}

/// The resume cursor: the length of the **contiguous** stored prefix
/// (issue #871, D-B2).
///
/// Deliberately not `MAX(chunk_index) + 1`: over indices `0, 1, 3` that would
/// answer `4` and quietly omit chunk 2 from the preview. Deliberately not a
/// stored column either — a stored cursor can disagree with the rows after a
/// lost write, a derived one cannot.
///
/// `chunks` must be ordered by `chunk_index` (what
/// [`AiImportChunkStore::load`] returns).
#[must_use]
pub fn resume_cursor(chunks: &[StoredChunk]) -> u32 {
    let mut expected = 0u32;
    for chunk in chunks {
        if chunk.chunk_index != expected {
            break;
        }
        expected = expected.saturating_add(1);
    }
    expected
}

#[cfg(test)]
#[path = "chunk_resume_tests.rs"]
mod chunk_resume_tests;

/// The inputs of the extraction fingerprint (issue #871, D-B7).
///
/// Only what the **system** controls can invalidate a stored chunk set: the
/// document, the provider, the model, the effective prompt and the chunker. A
/// provider-side default change is deliberately out of reach — the preview's own
/// provenance stamp (`provider`/`model`, #675) covers that.
///
/// The components are kept next to the hash they produce, so an invalidation can
/// **name** what changed. A bare hash can only say *that* something did, and the
/// operator needs to know whether the restart was necessary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionFingerprint {
    /// The source document's digest — a different document is a different job,
    /// but a re-upload of the same bytes is the `dedup_key` path and shares it.
    pub document_digest: String,
    pub provider: LlmProvider,
    pub model: String,
    /// `sha256` of the prompt text actually sent: the user's **stored** prompt
    /// when one is configured, else the deployment default. Hashed rather than
    /// versioned because there is no prompt version anywhere in the system — the
    /// stored prompt is free text the user can edit.
    pub prompt_hash: String,
    /// Bumped by hand when the chunker changes what a chunk *is*. Without it a
    /// chunker change would silently resume with boundaries the new chunker
    /// never produced.
    pub chunker_version: u32,
    /// The `DocumentStructureExtractor::parser_fingerprint()` of the adapter
    /// that produced the text this chunk set was cut from (ADR-041 `D7`,
    /// issue #958).
    ///
    /// Two parsers disagree about page boundaries, block order and therefore
    /// chunk boundaries even when the bytes, provider, model and prompt are
    /// identical, so a stored prefix must never be resumed across them.
    ///
    /// `#[serde(default)]` is **mandatory**: chunk sets written before this
    /// field existed carry no `parser_fingerprint` key, and without the default
    /// every one of those rows would fail to deserialize — the resume path
    /// would error instead of invalidating. An empty string is treated as "not
    /// recorded" and compares unequal to every real fingerprint, which is the
    /// invalidation we want.
    #[serde(default)]
    pub parser_fingerprint: String,
    /// The digest of the accepted structural anchor plan (ADR-041 `D3`/`D7`,
    /// issue #959): the per-page zone labels plus the block anchors the chunker
    /// cut at, rendered canonically (`StructuralPlan::canonical_form`) and
    /// hashed by `chunk_store::structural_plan_digest`.
    ///
    /// Two chunkings cut under two different anchor plans must never be spliced
    /// into one `ScriptContext`, so the digest participates in
    /// [`fingerprint_key`](crate::ai::AiImportChunkStore) exactly like
    /// `parser_fingerprint` does. An empty string means "not recorded" — a chunk
    /// set written before this field existed, or the flat-text seam, which has no
    /// zoning plan at all — and compares unequal to every real digest, which is
    /// the invalidation we want.
    #[serde(default)]
    pub structural_plan_digest: String,
}

impl ExtractionFingerprint {
    /// The components that differ from `previous`, in a stable order.
    ///
    /// Drives the `#871 chunk resume invalidated: <components>` log line. Empty
    /// means the sets are compatible and the resume may proceed.
    #[must_use]
    pub fn changed_components(&self, previous: &Self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        if self.document_digest != previous.document_digest {
            changed.push("document_digest");
        }
        if self.provider != previous.provider {
            changed.push("provider");
        }
        if self.model != previous.model {
            changed.push("model");
        }
        if self.prompt_hash != previous.prompt_hash {
            changed.push("prompt");
        }
        if self.chunker_version != previous.chunker_version {
            changed.push("chunker_version");
        }
        if self.parser_fingerprint != previous.parser_fingerprint {
            changed.push("parser_fingerprint");
        }
        if self.structural_plan_digest != previous.structural_plan_digest {
            changed.push("structural_plan_digest");
        }
        changed
    }
}

/// What [`AiImportChunkStore::begin_extraction`] decided (issue #871, D-B7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkSetState {
    /// The stored set was produced by the same configuration (or there was
    /// none): the attempt may resume from its contiguous prefix.
    Compatible,
    /// The set belonged to a different configuration and was deleted; the
    /// attempt starts at chunk 0. Carries the components that changed, so the
    /// caller can log `#871 chunk resume invalidated: <components>`.
    Invalidated(Vec<&'static str>),
}

/// Read query for the applied-episode summary of AI import jobs (issue #864).
///
/// The summary is derived from the durable apply mappings and the scene/episode
/// projections at read time. The read edge owns that derivation so a cancelled
/// apply request cannot lose the summary; a consumer outside `infra::queries`
/// reaches it through this port instead of inline `projection_*` SQL.
#[async_trait]
pub trait AppliedEpisodeSummaryQuery: Send + Sync {
    /// Derive the applied-episode summary for `job_ids`, keyed by job id.
    ///
    /// A job with no applied scene mapping has no entry (an empty list, never a
    /// placeholder). Jobs are returned in the same order as the query: by job
    /// id and then episode number (`NULLS LAST`), episode id.
    async fn summarize_for_jobs(
        &self,
        job_ids: &[AiImportJobId],
    ) -> Result<HashMap<AiImportJobId, Vec<AppliedEpisode>>, DomainError>;
}

/// Storage port for AI import preview payloads.
///
/// The port lives in `core` so callers and workers depend on the domain
/// boundary; the S3/OpenDAL and in-memory adapters live in `infra`.
#[async_trait]
pub trait AiPreviewStore: Send + Sync {
    async fn put(&self, job_id: AiImportJobId, payload: Vec<u8>) -> Result<String, DomainError>;
    async fn get(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError>;
    /// Remove a stored payload. Used to clean up orphaned blobs when a
    /// duplicate upload is deduplicated after storage. Missing handles are a
    /// no-op (the caller treats removal as best-effort).
    async fn delete(&self, handle: &str) -> Result<(), DomainError>;

    /// The durable spool for billed calls whose ledger write failed
    /// (issue #1093).
    ///
    /// It lives next to the payloads because it must NOT share a failure mode
    /// with the ledger: the ledger is `ai_import.ai_import_job.billed_calls`,
    /// i.e. the same PostgreSQL database as the job row, so a long enough
    /// outage loses a paid call's accounting exactly when it happens. The
    /// object store is a different service and is mandatory for the AI import
    /// anyway (`main.rs` refuses to boot with `AI_IMPORT_ENABLED` and no
    /// payload storage), which is also why the spool is reached through THIS
    /// port instead of a field of its own on every worker.
    fn usage_spool(&self) -> &dyn AiUsageSpool {
        &NULL_USAGE_SPOOL
    }
}

/// One paid request (or one attempt's group of them) parked outside
/// PostgreSQL because its ledger write failed (issue #1093).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpooledUsage {
    /// The idempotency key the failed append used. The SAME key is used by
    /// every retry AND by the drain, so replaying it can never count the calls
    /// twice — the ledger records the key that appended each entry.
    pub key: Uuid,
    /// The calls the provider already billed, attributed to the pair that
    /// billed them (a re-drive may run under a different provider/model).
    pub calls: Vec<BilledCall>,
}

/// Durable, non-PostgreSQL parking space for a billed-call ledger write that
/// failed (issue #1093).
///
/// Semantics every implementation must keep:
///
/// * [`spool`](Self::spool) is **idempotent per key**: re-spooling an entry
///   that is already parked (the drain retrying an append it could not commit)
///   replaces it instead of adding a second copy;
/// * [`spooled`](Self::spooled) returns every parked entry of ONE job — the
///   drain appends them in key order, which is billing order because the keys
///   are UUIDv7;
/// * [`release`](Self::release) removes one entry after its append committed,
///   and a missing entry is a no-op. A release that fails therefore costs
///   nothing: the entry is re-appended under its own key and the ledger's
///   per-entry key guard drops it.
#[async_trait]
pub trait AiUsageSpool: Send + Sync {
    async fn spool(&self, job_id: AiImportJobId, usage: SpooledUsage) -> Result<(), DomainError>;
    async fn spooled(&self, job_id: AiImportJobId) -> Result<Vec<SpooledUsage>, DomainError>;
    async fn release(&self, job_id: AiImportJobId, key: Uuid) -> Result<(), DomainError>;
}

/// The spool of a store that has none. Refuses the WRITE loudly (a silent
/// accept would be the loss issue #1093 is about) and answers the reads and
/// releases with "nothing parked", so a drain in a build without a spool is a
/// no-op rather than a failure.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullUsageSpool;

const NULL_USAGE_SPOOL: NullUsageSpool = NullUsageSpool;

#[async_trait]
impl AiUsageSpool for NullUsageSpool {
    async fn spool(&self, job_id: AiImportJobId, _usage: SpooledUsage) -> Result<(), DomainError> {
        Err(DomainError::service_unavailable(format!(
            "the AI usage spool is not configured; the billed calls of job {} could not be parked \
             outside the primary database (issue #1093)",
            job_id.as_uuid()
        )))
    }

    async fn spooled(&self, _job_id: AiImportJobId) -> Result<Vec<SpooledUsage>, DomainError> {
        Ok(Vec::new())
    }

    async fn release(&self, _job_id: AiImportJobId, _key: Uuid) -> Result<(), DomainError> {
        Ok(())
    }
}

/// Store source documents (PDFs, CSVs) durably. Source documents are
/// distinct from preview payloads and must not overwrite them.
#[async_trait]
pub trait AiDocumentStore: Send + Sync {
    async fn put_source(
        &self,
        job_id: AiImportJobId,
        payload: Vec<u8>,
    ) -> Result<String, DomainError>;
    async fn get_source(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError>;
    async fn delete_source(&self, handle: &str) -> Result<(), DomainError>;
}

/// Load a stored source document by handle.
#[async_trait]
pub trait AiDocumentSource: Send + Sync {
    async fn load(&self, handle: &str) -> Result<Vec<u8>, DomainError>;
}
