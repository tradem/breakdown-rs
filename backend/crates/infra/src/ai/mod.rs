// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)

//! AI infrastructure adapters.
//!
//! The module is intentionally additive: transport, persistence, workers, and
//! document adapters can be added without making the core domain depend on
//! `reqwest`, `sqlx`, `schemars`, or subprocess APIs.

// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: mimo-v2.5 (opencode-go)

pub mod catalog;
pub mod chunk_store;
pub mod client;
pub mod concurrency;
pub mod credentials;
pub mod csv_schedule;
pub mod decision_client;
pub mod decision_scoring;
pub mod docling;
pub mod document_extractor;
pub mod events;
pub mod gdrive_source;
pub mod heartbeat;
pub mod mapping;
mod mapping_metrics;
mod markup;
pub mod merge_worker;
pub mod ollama;
pub mod outfit_continuity;
pub mod payload_cleanup;
pub mod payload_storage;
pub mod pdf_inspector;
pub mod pg_concurrency;
pub mod preview_store;
pub mod pricing;
pub mod pricing_refresh;
pub mod prompts;
pub mod provider_health;
pub mod provider_probe;
pub mod provider_registry;
pub mod provider_watch;
pub mod queue;
pub mod runtime;
pub mod schedule_apply;
pub mod shutdown;
pub mod transport;
mod user_agent;
pub mod worker_loop;
pub mod workers;

#[deprecated(since = "0.102.0", note = "import from breakdown_core")]
pub use breakdown_core::ai::{
    AiDocumentSource, AiDocumentStore, AiPreviewStore, AiUsageSpool, NullUsageSpool, SpooledUsage,
};
pub use catalog::OpenAiCompatibleModelCatalog;
pub use client::{OpenAiCompatibleChatClient, classify_http_status, classify_transport_error};
pub use concurrency::{AiConcurrencyLimiter, AiConcurrencyPermit};
pub use credentials::AiCredentialResolver;
pub use csv_schedule::parse_schedule_csv;
pub use decision_client::{HttpDecisionClient, decision_endpoint};
pub use docling::{
    DOCLING_CONVERT_PATH, DOCLING_PARSER_FINGERPRINT, DoclingBlock, DoclingHttpAdapter,
    blocks_from_docling_html, page_from_docling_html,
};
pub use document_extractor::{
    AI_DOCLING_ENDPOINT_ENV, AI_DOCUMENT_PARSER_ENV, ConfiguredDocumentExtractor, DocumentParser,
};
pub use events::{AiJobEventHub, JOB_EVENTS_CHANNEL, spawn_pg_job_event_listener};
pub use gdrive_source::{GDriveDocument, GDriveDocumentSource};
pub use heartbeat::{
    LeaseHeartbeat, apply_run_lease_window, renewal_interval, with_apply_run_lease,
};
pub use mapping::{CachedMappings, PgAiImportMappingRepository};
pub use merge_worker::{QueueMergeWorker, merge_loaded_schedule};
pub use ollama::OllamaChatClient;
pub use payload_cleanup::AiPayloadGcConfig;
pub use payload_storage::OpenDalAiPayloadStorage;
pub use pdf_inspector::{
    DEFAULT_BASELINE_TOLERANCE_PT, DEFAULT_MAX_ITEMS, DEFAULT_MAX_PAGES, MAX_RENDER_PIXELS,
    PDF_INSPECTOR_PARSER_FINGERPRINT, PdfInspectorExtractor,
};
pub use pg_concurrency::{
    DEFAULT_PERMIT_LEASE, PermitReclaimer, PgAiConcurrencyLimiter, PgAiConcurrencyPermit,
    RECLAIM_ATTEMPTS, RECLAIM_LOCK_TIMEOUT, permit_renewal_interval, reclaim_retry_budget,
};
pub use preview_store::{MemoryAiPreviewStore, UnconfiguredAiPayloadStore};
pub use pricing::PgAiModelPricingRepository;
pub use pricing_refresh::{AiPricingRefreshWorker, PricingRefreshConfig};
pub use prompts::{AiPromptDefaults, default_prompts};
pub use prompts::{default_flat_schedule_prompt, default_prompt};
pub use provider_registry::{
    PROVIDER_REGISTRY, ProviderInfo, curated_decision_model_ids, curated_decision_models,
    curated_image_model_ids, curated_image_models, curated_model_ids, curated_models,
    curated_vision_model_ids, curated_vision_models, is_decision_capable, list_providers,
    recommended_model, resolve_provider,
};
pub use queue::PgAiImportQueue;
pub use runtime::AiWorkerRuntime;
pub use schedule_apply::{
    AppliedDay, DayCreation, ScheduleApplyRequest, ScheduleApplyResult, ScheduleApplyWorker,
};
pub use shutdown::{AiJobGuard, AiWorkerLifecycle, DRAIN_TIMEOUT};
pub use transport::{
    curated_provider_redirect_policy, hosted_provider_redirect_policy, ollama_redirect_policy,
};
pub use worker_loop::{
    WorkerDeps, shutdown_signal, spawn_schedule_import_worker, spawn_script_import_worker,
};
pub use workers::{
    AppliedEpisodeIdentity, ApplyScriptRequest, ApplyWorker, MergeWorker, ScheduleImportWorker,
    ScriptApplyResult, ScriptImportWorker, UuidVersion, validate_chunk_count,
};
pub use workers::{DecisionPass, DecisionResolution, ScheduleVision};

use breakdown_core::ai::{AiImportBounds, CuratedLlmProvider, LlmProvider};

#[cfg(test)]
mod catalog_misc_tests;
#[cfg(test)]
mod payload_recovery_tests;
#[cfg(test)]
mod provider_url_tests;
#[cfg(test)]
mod scene_identity_tests;
#[cfg(test)]
mod tests;

/// Environment-gated rollout switch. It is off unless explicitly enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiImportFeature {
    pub enabled: bool,
    pub bounds: AiImportBounds,
}

impl AiImportFeature {
    pub fn from_env() -> Self {
        let enabled = std::env::var("AI_IMPORT_ENABLED").is_ok_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        });
        Self {
            enabled,
            bounds: AiImportBounds::from_env(),
        }
    }

    pub fn from_enabled_value(value: &str) -> Self {
        Self {
            enabled: matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            ),
            bounds: AiImportBounds::default(),
        }
    }
}

/// Curated provider URL registry. User input is never used for these values.
#[derive(Debug, Clone, Copy, Default)]
pub struct CuratedProviderUrls;

impl CuratedLlmProvider for CuratedProviderUrls {
    fn base_url(provider: LlmProvider) -> &'static str {
        match provider {
            LlmProvider::OpenAI => "https://api.openai.com/v1",
            LlmProvider::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            LlmProvider::OpenRouter => "https://openrouter.ai/api/v1",
            LlmProvider::EURouter => "https://api.eurouter.ai/api/v1",
            // Issue #968 — the EU pay-as-you-go vision fallbacks. Re-pinned
            // 2026-11-25 from the provider's own documentation; user input is
            // never accepted for these values, and the issue-#170 HTTPS-only +
            // same-origin-redirect + DNS-pinning policy covers them
            // automatically because `hosted_origin_host` derives from here.
            // Scaleway Generative APIs (Paris): the OpenAI-compatible base the
            // vision how-to page documents.
            // https://www.scaleway.com/en/docs/generative-apis/how-to/query-vision-models/
            LlmProvider::Scaleway => "https://api.scaleway.ai/v1",
            // OVHcloud AI Endpoints: the OpenAI-compatible base of the
            // `oai.endpoints.kepler.ai.cloud.ovh.net` cluster (EU-only).
            // https://www.ovhcloud.com/en/public-cloud/ai-endpoints/
            LlmProvider::Ovhcloud => "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1",
            // Nebius Token Factory: the base URL its own API reference uses.
            // https://docs.tokenfactory.nebius.com/api-reference/examples/vision-capabilities.md
            LlmProvider::Nebius => "https://api.tokenfactory.nebius.com/v1",
            LlmProvider::Neuralwatt => "https://api.neuralwatt.com/v1",
            LlmProvider::OpenCodeGo => "https://opencode.ai/zen/go/v1",
            LlmProvider::OpenCode => "https://opencode.ai/zen/v1",
            LlmProvider::Ollama => "http://ollama:11434/api",
            _ => "",
        }
    }
}
