// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (neuralwatt)
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use breakdown_core::ai::{LlmModelCatalog, LlmProvider, ModelInfo};
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::AI_CONFIG_EMPTY_VAULT_KEY;
use breakdown_core::settings::SecretValue;
use serde::Deserialize;

use super::client::{classify_http_status, classify_transport_error};
use super::transport::RedirectViolation;
use super::transport::curated_provider_redirect_policy;
use super::transport::{
    build_hosted_client_with_user_agent, hosted_base_url_override, hosted_provider_base_url,
    hosted_provider_base_url_for,
};
use super::user_agent::resolve_user_agent;
use super::{CuratedLlmProvider, CuratedProviderUrls};

/// Deadline for curated model-catalog requests. The catalog has no
/// caller-supplied timeout, so the bound is fixed here (the sibling chat
/// clients take a caller-supplied `Duration` instead).
const CATALOG_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The base URL a `/models` call targets.
///
/// Hosted providers follow [`hosted_provider_base_url_for`], i.e. the issue-#1045
/// test-support override when one is active. **Ollama does not**, and that is the
/// point: its catalogue call uses the *local* client
/// ([`OpenAiCompatibleModelCatalog::client_for`] returns `self.http` for it), so an
/// overridden URL would pair the local client with the double's address — the
/// request would leave for the mock instead of the curated Ollama endpoint, and a
/// test-support build would report a catalogue produced by the double.
fn catalog_base_url_for(override_url: Option<&str>, provider: LlmProvider) -> String {
    if provider == LlmProvider::Ollama {
        return CuratedProviderUrls::base_url(provider).to_owned();
    }
    hosted_provider_base_url_for(override_url, provider)
}

/// Model catalog backed by a curated allowlist. The allowlist is an operator
/// policy, not user input, and prevents arbitrary provider model selection.
pub struct OpenAiCompatibleModelCatalog {
    http: reqwest::Client,
    allowlist: HashSet<String>,
}

impl OpenAiCompatibleModelCatalog {
    /// Builds a catalog with its own HTTP client carrying the issue #170
    /// redirect policy and a fixed request deadline. The catalog serves both
    /// hosted and Ollama providers from one client, so the policy dispatches
    /// on the original request URL: the curated Ollama origin is local-only,
    /// everything else HTTPS-only.
    pub fn new() -> Result<Self, DomainError> {
        let http = reqwest::Client::builder()
            .timeout(CATALOG_REQUEST_TIMEOUT)
            .redirect(curated_provider_redirect_policy())
            // Descriptive agent so gateways do not triage the catalog request
            // as a bot (issue #521).
            .user_agent(resolve_user_agent(LlmProvider::Ollama))
            .build()
            // TLS backend / proxy configuration fault — a server-side problem,
            // not a client validation failure (503, not 422).
            .map_err(|error| {
                DomainError::service_unavailable(format!("invalid HTTP client: {error}"))
            })?;
        Ok(Self {
            http,
            allowlist: default_allowlist(),
        })
    }

    /// Test seam: inject a prebuilt client. Transport configuration is caller
    /// owned; the production path ([`Self::new`]) applies the policy.
    pub fn with_http(http: reqwest::Client) -> Self {
        Self {
            http,
            allowlist: default_allowlist(),
        }
    }

    /// Test seam: inject a prebuilt client and a custom allowlist.
    pub fn with_allowlist(
        http: reqwest::Client,
        allowlist: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            http,
            allowlist: allowlist.into_iter().collect(),
        }
    }

    pub fn is_allowed(&self, model: &str) -> bool {
        self.allowlist.contains(model)
    }

    /// Test seam: the production-built shared client, so wire tests can assert
    /// its default headers reach the request (issue #521 review).
    #[cfg(test)]
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Client for one catalog listing, chosen by regime: the curated Ollama
    /// origin is served by the shared client (its redirect policy restricts
    /// every hop to local destinations), while hosted providers get a
    /// per-call client that resolves + validates + pins the destination
    /// address (public-only, DNS-rebinding guard, issue #170). The catalog
    /// serves many hosts from one struct, so the pin cannot be set once at
    /// construction.
    async fn client_for(
        &self,
        provider: LlmProvider,
    ) -> Result<Cow<'_, reqwest::Client>, DomainError> {
        if provider == LlmProvider::Ollama {
            return Ok(Cow::Borrowed(&self.http));
        }
        let base = hosted_provider_base_url(provider);
        // The base URLs are operator configuration (curated literals, or the
        // issue-#1045 test double under test-support); a parse failure is a
        // server-side defect (503), not a client input error.
        let url = reqwest::Url::parse(&base).map_err(|error| {
            DomainError::service_unavailable(format!(
                "invalid curated base URL for {provider:?}: {error}"
            ))
        })?;
        let host = url.host_str().ok_or_else(|| {
            DomainError::service_unavailable(format!(
                "curated base URL for {provider:?} has no host"
            ))
        })?;
        let client = build_hosted_client_with_user_agent(
            host,
            CATALOG_REQUEST_TIMEOUT,
            resolve_user_agent(provider),
        )
        .await
        .map_err(|error| map_redirect_violation(&error))?;
        Ok(Cow::Owned(client))
    }
}

#[async_trait]
impl LlmModelCatalog for OpenAiCompatibleModelCatalog {
    async fn list(
        &self,
        provider: LlmProvider,
        vaulted_key: &str,
    ) -> Result<Vec<ModelInfo>, DomainError> {
        if vaulted_key.trim().is_empty() {
            return Err(DomainError::Validation {
                code: &AI_CONFIG_EMPTY_VAULT_KEY,
                reason: "LLM API key must not be empty".into(),
                usage: None,
            });
        }
        let key = SecretValue::new(vaulted_key.to_owned());
        let endpoint = format!(
            "{}/models",
            catalog_base_url_for(hosted_base_url_override().as_deref(), provider)
        );
        let response = self
            .client_for(provider)
            .await?
            .get(endpoint)
            .bearer_auth(key.as_str())
            .send()
            .await
            .map_err(|error| classify_transport_error(&error))?;
        let status = response.status();
        if !status.is_success() {
            return Err(classify_http_status(status));
        }
        let payload = response
            .json::<ModelsResponse>()
            .await
            // The upstream provider returned something that is not a
            // `ModelsResponse` — an upstream fault (503), never the caller's
            // request being invalid (422).
            .map_err(|error| {
                DomainError::service_unavailable(format!("invalid model catalog: {error}"))
            })?;
        Ok(payload
            .data
            .into_iter()
            .filter(|model| self.is_allowed(&model.id))
            .map(|model| ModelInfo {
                // The live catalogue is used only as a model LIST here; the
                // capability comes from the curated table, so a model whose
                // provider does not publish a declared effort set simply offers
                // none (never a guessed one).
                supported_reasoning_efforts: breakdown_core::ai::supported_reasoning_efforts(
                    provider, &model.id,
                )
                .map_or_default(<[breakdown_core::ai::ReasoningEffort]>::to_vec),
                // Issue #1013: the vision capability is curated, never inferred
                // from a live listing — a provider's `/models` response does not
                // say which entries accept images.
                supports_vision: breakdown_core::ai::is_curated_vision_model(provider, &model.id),
                // Issue #1089: an extraction-band verdict is a measurement on a
                // document at a pinned effort, so a live listing cannot assert
                // it — an unmeasured pair reports `false` and stays saveable.
                supports_script_extraction: breakdown_core::ai::supports_script_extraction(
                    provider, &model.id,
                ),
                id: model.id,
                display_name: None,
                provider,
                // Live provider catalogs never mark a recommendation — the
                // flag is curated-only (issue #471).
                recommended: false,
                // Live catalog listings carry no pricing; the API edge
                // enriches `ModelInfo.pricing` from the pricing read model
                // (issue #675).
                pricing: None,
            })
            .collect())
    }
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    data: Vec<ModelRecord>,
}

#[derive(Debug, Deserialize)]
struct ModelRecord {
    id: String,
}

/// Map a curated-client construction violation to a domain error.
///
/// Transient upstream/DNS faults are 503 (`service_unavailable`); permanent
/// security-guard rejections (the DNS-rebinding guard) stay `validation` per
/// the permanent-error classification (AGENTS.md §3). The `reason` string is
/// log-only — it never reaches the wire.
fn map_redirect_violation(violation: &RedirectViolation) -> DomainError {
    match &violation {
        RedirectViolation::DnsLookupFailed { host } => DomainError::service_unavailable(format!(
            "could not resolve curated provider host {host}"
        )),
        RedirectViolation::ClientBuildFailed { .. } => {
            DomainError::service_unavailable(violation.to_string())
        }
        RedirectViolation::InternalDestination { .. } => {
            DomainError::validation(violation.to_string())
        }
        other => DomainError::validation(other.to_string()),
    }
}

fn default_allowlist() -> HashSet<String> {
    [
        // --- current curated assistant models (issue #675 refresh) ---
        // Issue #1007 (researched 2026-11-26): every newly curated id is added
        // here, and no rotated-out id is ever removed — `default_allowlist` is
        // the gate a persisted `AiConfig` still resolves through.
        "gpt-6-luna",
        "gpt-6.1-terra",
        "openai/gpt-6-luna",
        "gpt-5.6-luna",
        "gpt-5.6-terra",
        "gpt-4.1-mini",
        "openai/gpt-5-mini",
        "deepseek/deepseek-v4-flash",
        "deepseek/deepseek-v4.1-flash",
        "nvidia/nemotron-3.5-lightning:free",
        "mistral-large-4",
        "mistral-small-4",
        "mistral-medium-3.5",
        "deepseek-v4-flash",
        "deepseek-v4-pro",
        // `deepseek-v4.1-flash` (Neuralwatt/OpenCode) was curated but missing
        // here — a divergence `every_curated_model_is_allowlisted` (issue #1007)
        // now refuses.
        "deepseek-v4.1-flash",
        // EURouter's structured-output successor of the rotated-out
        // `deepseek-v4-flash` — deliberately neither the older `-0731` build nor
        // the namespaced `deepseek/deepseek-v4.1-flash`.
        "deepseek-v4.1-flash-1017",
        "deepseek-v4.1-flash-flex",
        "glm-5.3",
        "glm-5.3-fast",
        "glm-5.3-flex",
        "glm-5.3-flash",
        "glm-5.3-flash-flex",
        "glm-5.3-short",
        "kimi-k3",
        "kimi-k3-fast",
        "kimi-k3-flex",
        "kimi-k3.1-pro",
        "kimi-k3.1-pro-flex",
        "qwen3.6-35b",
        "qwen3.6-35b-fast",
        "qwen3.6-35b-flex",
        "qwen-3.8-27b",
        "qwen-3.8-27b-flex",
        "minimax-m3",
        "minimax-m2.7",
        "mimo-v2.6-pro",
        "grok-4.5",
        "grok-4.6",
        "grok-4.7",
        "gemini-3.8-flash",
        "gemini-3.6-flash",
        "gemini-3.5-flash-lite",
        "gemini-3.1-pro-preview",
        "gemini-2.5-flash",
        "gemini-2.5-pro",
        // --- EU vision fallbacks (issue #968, ADR-041 `D2`) ---
        // The curated catalogue gate is a separate list from
        // `curated_model_ids` on purpose; a curated provider model that is
        // missing here is refused at the catalog boundary.
        "qwen3.5-397b-a17b",
        "mistral-small-3.2-24b-instruct-2506",
        "qwen3-vl-30b-a3b",
        "Mistral-Small-3.2-24B-Instruct-2506",
        "Qwen/Qwen3.8-27B",
        "deepseek-ai/DeepSeek-V4.1-Flash-1017",
        // --- curated image models (#673 preparation, issue #675) ---
        "gemini-3.1-flash-image",
        "gemini-3.1-flash-lite-image",
        "gemini-3-pro-image",
        "gemini-2.5-flash-image",
        "gpt-image-2",
        "gpt-image-1",
        // --- legacy curated models, rotated out of the curated set but still
        // --- referenced by persisted AiConfig records (issue #675; eurouter's
        // --- `mistral-large-3` joined them in #950) ---
        "mistral-large-3",
        "mistral-small-3.1",
        "nvidia/nemotron-3-nano:free",
        "glm-5.2",
        "glm-5.2-fast",
        "glm-5.2-flex",
        "glm-5.2-short",
        "kimi-k2.7-code",
        "kimi-k2.7-code-fast",
        "kimi-k2.7-code-flex",
        "mimo-v2.5",
        // --- curated Ollama models ---
        "qwen3.5:9b",
        "qwen3:8b",
        "llama3.2",
        "qwen2.5-coder:7b",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[cfg(test)]
mod catalog_base_url_tests {
    use super::*;

    /// Issue #1045 review: the test-support override repoints hosted providers
    /// only. Ollama's catalogue call runs on the **local** client (`client_for`
    /// returns `self.http`), so pairing it with the double's URL would produce a
    /// request to the mock while the curated endpoint stays untouched — a harness
    /// would then report a catalogue the double answered.
    #[test]
    fn the_override_never_repoints_the_ollama_catalogue() {
        let override_url = Some("http://127.0.0.1:8081");
        assert_eq!(
            catalog_base_url_for(override_url, LlmProvider::Ollama),
            CuratedProviderUrls::base_url(LlmProvider::Ollama)
        );
        assert_eq!(
            catalog_base_url_for(override_url, LlmProvider::OpenAI),
            "http://127.0.0.1:8081"
        );
        assert_eq!(
            catalog_base_url_for(None, LlmProvider::OpenAI),
            CuratedProviderUrls::base_url(LlmProvider::OpenAI)
        );
    }
}
