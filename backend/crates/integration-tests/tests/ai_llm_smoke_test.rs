// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Live smoke tests for the AI document-ingestion LLM path.
//!
//! This is the "nightly reads our documents with the LLM" check: it calls the
//! real configured provider (variable `AI_LLM_PROVIDER`, model `AI_LLM_MODEL`,
//! API key from secret `AI_LLM_API_KEY`) and asserts the response decodes as a
//! `ScriptContext`.
//!
//! Two levels, deliberately:
//!
//! 1. [`llm_reads_a_document_and_returns_script_context`] — a small canary. It
//!    isolates the wire contract (transport, `response_format` schema, decode)
//!    from everything document-shaped, so a red nightly says where to look.
//! 2. [`llm_reads_every_gdrive_script_fixture`] — the production path on the
//!    production documents: load the fixture PDF from GDrive, extract its text
//!    with the same `pdftotext` adapter and the same `-layout` invocation
//!    production uses, chunk it with the same deterministic splitter, and send
//!    two representative chunks per document through the **production prompt**
//!    at the **production output budget**: chunk 0 (the first request a fresh
//!    import ever makes — measured on `292.pdf`: 4 154 bytes, 40 chunks) and the
//!    document's LARGEST chunk (21 635 bytes on the same file — the worst case
//!    for the output ceiling).
//!
//! Level 2 exists because level 1 was the whole signal until 2026-11-20, and it
//! was wrong in three ways at once (see the incident note below): it sent a
//! hard-coded three-line prompt instead of the configured one, it sent a toy
//! three-scene snippet instead of a real screenplay page, and it was silently
//! green when the key was absent. All three gaps made a dead-lettering provider
//! answer look like a passing nightly.
//!
//! **Incident 2026-11-20.** A real import died with
//! `validation failed: LLM response contained no content`: the provider answered
//! `200` with `choices[0].message.content == null`, which the client classified
//! as a permanent *validation* failure — zero in-attempt retries, immediate dead
//! letter, no `tracing` line, no `finish_reason`/`usage`/request-id recorded, and
//! no breaker signal (so the provider surface still showed "healthy"). The unit
//! tests in `infra::ai::client` now pin that decision; these live tests are what
//! makes the class reproducible against a real provider.
//!
//! Both tests skip themselves when their secrets are unset, so local developers
//! and CI without the secrets are not blocked — but a skip is logged at WARN with
//! the missing variable, so a nightly that checks nothing says so.

mod fixtures;

use std::env;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use breakdown_core::ai::{
    AccountProbeRequest, AccountProbeStatus, AiImportBounds, CuratedLlmProvider,
    DEFAULT_MAX_RENDER_BYTES, DEFAULT_TARGET_DPI, DocumentKind, DocumentStructureExtractor,
    DraftScene, ExtractionOptions, LlmCallUsage, LlmChatRequest, LlmClient, LlmProvider,
    LlmVisionPageInput, LlmVisionRequest, ProbeCapability, ProviderAccountProbe,
    RejectedOutfitReason, RenderOptions, SceneChunk, ScheduleCarryOver, ScriptContext,
    character_identity, extract_scenes_from_structured, probe_capability,
    render_schedule_carry_over_context, render_schedule_page_spatial_hint,
    resolve_outfit_character_refs, verify_draft_outfits, vision_egress_compliant,
    vision_egress_policy_for_config,
};
use breakdown_core::error::DomainError;
use breakdown_core::settings::ports::{CredentialVault, GDriveCredentialBundle};
use breakdown_core::shared::UserId;
use infra::ai::provider_probe::KeyEndpointAccountProbe;
use infra::ai::{
    AiDocumentSource, ConfiguredDocumentExtractor, CuratedProviderUrls, DocumentParser,
    GDriveDocument, GDriveDocumentSource, OpenAiCompatibleChatClient, PdfInspectorExtractor,
    curated_model_ids, default_prompt, resolve_provider,
};
use uuid::Uuid;

/// Deployment defaults when the nightly variables are unset: the provider and
/// assistant model the dev/prod AI configuration currently uses. The model is
/// the curated eurouter recommendation since issue #950 (`mistral-large-4`
/// declares `reasoning_effort`, its predecessor did not).
const DEFAULT_PROVIDER: &str = "eurouter";
const DEFAULT_MODEL: &str = "mistral-large-4";

/// Per-request provider timeout, mirroring `AI_IMPORT_REQUEST_TIMEOUT_SECS`'s
/// default. A live call slower than this is a finding, not a flake.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// The production documents the nightly MUST read.
///
/// Declared rather than discovered: these are the scripts the pipeline exists
/// for, and a missing one is a red nightly with the available names in the
/// message — not a silent narrowing of the check to whatever happens to be
/// there. `292.pdf` is the document of the 2026-11-20 incident; `294.pdf` is the
/// ARD "SCRIPT REPORT" layout whose scene index column the splitter has to merge.
const REQUIRED_SCRIPTS: [&str; 5] = [
    "292.pdf",
    "293.pdf",
    "294.pdf",
    "Drehbuch_1.pdf",
    "Drehbuch_2.pdf",
];

/// Curated provider keys (mirror of the API handler's `parse_ai_provider`).
fn provider_from_key(key: &str) -> Result<LlmProvider> {
    match key {
        "openai" => Ok(LlmProvider::OpenAI),
        "openrouter" => Ok(LlmProvider::OpenRouter),
        "eurouter" | "openrouter_eu" | "openrouter-eu" => Ok(LlmProvider::EURouter),
        "neuralwatt" => Ok(LlmProvider::Neuralwatt),
        "opencode-go" | "opencode_go" => Ok(LlmProvider::OpenCodeGo),
        "opencode" => Ok(LlmProvider::OpenCode),
        "ollama" => Ok(LlmProvider::Ollama),
        other => Err(anyhow!("unknown AI_LLM_PROVIDER key: {other}")),
    }
}

/// The live provider triple, resolved once per test.
struct LiveLlm {
    api_key: String,
    provider: LlmProvider,
    model: String,
}

/// Resolve the provider/model/key, or `Ok(None)` when no key is configured (the
/// documented skip).
fn live_llm() -> Result<Option<LiveLlm>> {
    let Some(api_key) = env_non_empty("AI_LLM_API_KEY") else {
        return Ok(None);
    };
    let provider_key =
        env_non_empty("AI_LLM_PROVIDER").unwrap_or_else(|| DEFAULT_PROVIDER.to_owned());
    let model = env_non_empty("AI_LLM_MODEL").unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let provider = provider_from_key(&provider_key)
        .with_context(|| format!("invalid AI_LLM_PROVIDER {provider_key}"))?;
    Ok(Some(LiveLlm {
        api_key,
        provider,
        model,
    }))
}

/// The GDrive fixture credentials.
struct LiveGDrive {
    client_id: String,
    client_secret: String,
    refresh_token: String,
    root: String,
}

/// Resolve the GDrive fixture credentials, or `Ok(None)` when they are not
/// configured (the documented skip). A *partially* configured set is an error:
/// silently treating a typo'd secret as "not configured" is how a nightly check
/// stops checking anything.
fn live_gdrive() -> Result<Option<LiveGDrive>> {
    let Some(client_id) = env_non_empty("GDRIVE_CLIENT_ID") else {
        return Ok(None);
    };
    Ok(Some(LiveGDrive {
        client_id,
        client_secret: env::var("GDRIVE_CLIENT_SECRET")
            .context("GDRIVE_CLIENT_SECRET is required when the GDrive check is enabled")?,
        refresh_token: env::var("GDRIVE_REFRESH_TOKEN")
            .context("GDRIVE_REFRESH_TOKEN is required when the GDrive check is enabled")?,
        root: env::var("GDRIVE_ROOT")
            .context("GDRIVE_ROOT is required when the GDrive check is enabled")?,
    }))
}

/// Install the captured-output subscriber these live tests log through.
///
/// `tracing`, never `println!`/`eprintln!` — both are clippy-denied repo-wide.
/// A second installation in the same test binary is a harmless no-op, so both
/// tests call this before their first log line instead of sharing a guard.
fn init_logging() {
    let _installed = tracing_subscriber::fmt()
        .with_test_writer()
        .with_max_level(tracing::Level::INFO)
        .try_init();
}

const SMALL_SCRIPT: &str = r#"1. INT. KITCHEN - DAY
Rafael steht am Herd. Elias kommt herein.

2. EXT. HOSPITAL PARK - NIGHT
Karin und Ilja gehen über den Parkplatz.

3. INT. OFFICE - DAY
Marc liest eine Patientenakte."#;

/// How much of the model's answer must carry extracted content.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    /// Every returned scene (the toy canary: three hand-written scene bodies all
    /// have readable fields, so a null-heavy answer is a real signal).
    EveryScene,
    /// Only that the answer contains extraction at all. The real-document halves
    /// legitimately contain heading-only scene stubs (a numbered index entry
    /// whose body is empty), and demanding content from those made the check
    /// fail on a correct answer — the same trap the summary assertion fell into
    /// (nightly runs Aug 7-11, 2026).
    AtLeastOneScene,
}

/// Does this scene carry at least one extracted field?
fn scene_has_content(scene: &DraftScene) -> bool {
    scene.scene_number.is_some()
        || !scene
            .location
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
        || !scene.mood.as_deref().unwrap_or_default().trim().is_empty()
        || !scene
            .summary
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
        || !scene
            .script_day
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
        || !scene.characters.is_empty()
}

/// The answer must contain a decodable scene, and content at the requested
/// [`Coverage`].
fn scenes_carry_content(document: &str, context: &ScriptContext, coverage: Coverage) -> Result<()> {
    if context.scenes.is_empty() {
        return Err(anyhow!(
            "{document}: LLM returned a ScriptContext without scenes"
        ));
    }
    let empty: Vec<&str> = context
        .scenes
        .iter()
        .filter(|scene| !scene_has_content(scene))
        .map(|scene| scene.draft_ref.as_str())
        .collect();
    match coverage {
        Coverage::EveryScene => {
            if !empty.is_empty() {
                return Err(anyhow!(
                    "{document}: scenes {empty:?} carry no extracted content"
                ));
            }
            Ok(())
        }
        Coverage::AtLeastOneScene => {
            if empty.len() == context.scenes.len() {
                return Err(anyhow!(
                    "{document}: none of the {} returned scenes carries extracted content",
                    context.scenes.len()
                ));
            }
            Ok(())
        }
    }
}

/// Level 1: the wire contract, with the **production prompt**.
///
/// The prompt matters: the nightly sent a hard-coded three-liner until
/// 2026-11-20, so the configured prompt — the one that carries the strict
/// `draft_ref`/`characters`/`outfits` instructions — never met a live provider.
#[tokio::test]
async fn llm_reads_a_document_and_returns_script_context() -> Result<()> {
    init_logging();
    let Some(live) = live_llm()? else {
        tracing::warn!(
            "AI_LLM_API_KEY not configured — live LLM smoke SKIPPED (this test asserted nothing)"
        );
        return Ok(());
    };
    let provider = live.provider;
    let prompt = default_prompt(DocumentKind::Script).context("production script prompt")?;
    let client = OpenAiCompatibleChatClient::new(provider, live.api_key, REQUEST_TIMEOUT).await?;
    let outcome = client
        .chat_constrained(LlmChatRequest {
            provider,
            model: live.model.clone(),
            prompt,
            source_text: SMALL_SCRIPT.to_owned(),
            // Production parity: the per-request output-token ceiling is
            // `AiImportBounds::default().max_tokens_per_req` (8_192). A smaller
            // nightly budget truncated the JSON mid-object (finish_reason
            // "length", nightly 2026-08-13); the client now grows the budget on
            // truncation, but the smoke test should exercise the production
            // budget rather than the retry path.
            max_tokens: AiImportBounds::default().max_tokens_per_req,
            response_schema: None,
            reasoning_effort: None,
        })
        .await
        .context("live LLM call failed")?;
    // Issue #675: log the recorded usage so nightly runs surface real
    // token/energy telemetry from the live provider.
    tracing::info!(
        provider = %provider.as_str(),
        model = %live.model,
        tokens_in = outcome.usage().tokens_in,
        tokens_out = outcome.usage().tokens_out,
        cached_tokens_in = outcome.usage().cached_tokens_in,
        energy_millijoules = outcome.usage().energy_millijoules,
        "llm smoke usage"
    );
    scenes_carry_content("small script", &outcome.output, Coverage::EveryScene)
}

/// Everything one fixture extraction needs, so [`extract_one_script`] stays a
/// one-argument call instead of an eight-parameter one.
struct LiveExtraction<'a> {
    client: &'a OpenAiCompatibleChatClient,
    source: &'a GDriveDocumentSource,
    extractor: &'a PdfInspectorExtractor,
    documents: &'a [GDriveDocument],
    live: &'a LiveLlm,
    prompt: &'a str,
    bounds: &'a AiImportBounds,
}

/// Level 2: the production documents through the production path.
///
/// Two paid calls per fixture: chunk 0 — the first request a fresh import makes,
/// and the one the 2026-11-20 incident died on — and the document's LARGEST
/// chunk, the worst case for the output-token ceiling. Both are exactly the
/// shapes whose failure mode was "the provider spent everything it was allowed
/// and returned no content". Every failing fixture/chunk is reported together: a
/// red nightly should name all of them in one run, not one per night.
#[tokio::test]
async fn llm_reads_every_gdrive_script_fixture() -> Result<()> {
    init_logging();
    let Some(live) = live_llm()? else {
        tracing::warn!(
            "AI_LLM_API_KEY not configured — the GDrive script smoke SKIPPED (asserted nothing)"
        );
        return Ok(());
    };
    let Some(gdrive) = live_gdrive()? else {
        tracing::warn!(
            "GDRIVE_CLIENT_ID not configured — the GDrive script smoke SKIPPED (asserted nothing)"
        );
        return Ok(());
    };

    let bounds = AiImportBounds::default();
    let prompt = default_prompt(DocumentKind::Script).context("production script prompt")?;
    let client =
        OpenAiCompatibleChatClient::new(live.provider, live.api_key.clone(), REQUEST_TIMEOUT)
            .await?;
    // The pure-Rust engine is what production runs (issue #1024): the same
    // extractor and the same structured splitter must produce the same headings,
    // otherwise the smoke measures a different pipeline than the product.
    let extractor = PdfInspectorExtractor::default();
    let source = gdrive_source(&gdrive, bounds.max_document_bytes).await?;
    let documents = source
        .list_documents()
        .await
        .context("listing the GDrive fixture folder")?;
    tracing::info!(documents = documents.len(), "GDrive fixture folder listed");

    let smoke = LiveExtraction {
        client: &client,
        source: &source,
        extractor: &extractor,
        documents: &documents,
        live: &live,
        prompt: &prompt,
        bounds: &bounds,
    };
    let mut failures: Vec<String> = Vec::new();
    for name in REQUIRED_SCRIPTS {
        if let Err(error) = extract_one_script(&smoke, name).await {
            tracing::error!(
                document = %name,
                error = %format!("{error:#}"),
                "live script extraction FAILED"
            );
            failures.push(format!("{name}: {error:#}"));
        }
    }
    if !failures.is_empty() {
        return Err(anyhow!(
            "{} of {} GDrive script fixtures failed live extraction:\n- {}",
            failures.len(),
            REQUIRED_SCRIPTS.len(),
            failures.join("\n- ")
        ));
    }
    Ok(())
}

/// Load one fixture document and return its production chunks.
///
/// Shared by the extraction smoke (chunk 0 + largest) and the reasoning-effort
/// probe, so both measure the SAME chunks: the pure-Rust document engine and the
/// deterministic structured splitter are the production path (issue #1024), and a
/// probe that chunked differently would answer a different question.
async fn load_fixture_chunks(
    source: &GDriveDocumentSource,
    extractor: &PdfInspectorExtractor,
    documents: &[GDriveDocument],
    name: &str,
) -> Result<Vec<SceneChunk>> {
    let document = documents
        .iter()
        .find(|document| document.name == name)
        .ok_or_else(|| {
            let available: Vec<&str> = documents
                .iter()
                .map(|document| document.name.as_str())
                .collect();
            anyhow!("{name} not present in GDRIVE_ROOT; available documents: {available:?}")
        })?;
    let bytes = source
        .load(&document.handle)
        .await
        .with_context(|| format!("could not load {} from GDrive", document.name))?;
    let structured = extractor
        .extract(&bytes, ExtractionOptions::default())
        .await
        .with_context(|| {
            format!(
                "the document engine could not read {} ({} bytes)",
                document.name,
                bytes.len()
            )
        })?;
    let text = structured.flattened_text();
    let chunks = extract_scenes_from_structured(&structured).chunks;
    tracing::info!(
        document = %document.name,
        bytes = bytes.len(),
        text_chars = text.chars().count(),
        chunks = chunks.len(),
        "document chunked with the production splitter"
    );
    if chunks.is_empty() {
        return Err(anyhow!(
            "the extracted text ({} chars) contains no INT./EXT. scene heading — the \
             deterministic splitter, not the model, failed",
            text.chars().count()
        ));
    }
    Ok(chunks)
}

/// Load, extract, chunk and call one fixture document.
async fn extract_one_script(smoke: &LiveExtraction<'_>, name: &str) -> Result<()> {
    let chunks = load_fixture_chunks(smoke.source, smoke.extractor, smoke.documents, name).await?;
    let mut failures: Vec<String> = Vec::new();
    for index in chunks_to_probe(&chunks) {
        if let Err(error) = probe_chunk(smoke, name, &chunks, index).await {
            tracing::error!(
                document = %name,
                chunk = index,
                error = %format!("{error:#}"),
                "live chunk extraction FAILED"
            );
            failures.push(format!("{name} chunk {index}: {error:#}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow!("{}", failures.join("; ")))
    }
}

/// The deterministic shape of one paid call: `heading + "\n" + text`.
fn source_text_of(chunk: &SceneChunk) -> String {
    format!("{}\n{}", chunk.heading, chunk.text)
}

/// Chunk 0 and the largest chunk, deduplicated.
///
/// Chunk 0 is what a fresh import sends first (and where the incident died);
/// the largest one is the worst case for the output ceiling. Both are cheap and
/// together they cover "small input, no answer" and "biggest allowed output".
fn chunks_to_probe(chunks: &[SceneChunk]) -> Vec<usize> {
    let largest = chunks
        .iter()
        .enumerate()
        .max_by_key(|(_, chunk)| source_text_of(chunk).len())
        .map_or(0, |(index, _)| index);
    let mut probes = vec![0];
    if largest != 0 {
        probes.push(largest);
    }
    probes
}

/// One paid call: the given chunk through the production prompt and budget.
async fn probe_chunk(
    smoke: &LiveExtraction<'_>,
    document: &str,
    chunks: &[SceneChunk],
    index: usize,
) -> Result<()> {
    let chunk = chunks
        .get(index)
        .ok_or_else(|| anyhow!("chunk {index} vanished from the plan"))?;
    let source_text = source_text_of(chunk);
    let outcome = smoke
        .client
        .chat_constrained(LlmChatRequest {
            provider: smoke.live.provider,
            model: smoke.live.model.clone(),
            prompt: smoke.prompt.to_owned(),
            source_text,
            max_tokens: smoke.bounds.max_tokens_per_req,
            response_schema: None,
            reasoning_effort: None,
        })
        .await
        .with_context(|| {
            format!(
                "live extraction failed ({} bytes, heading {:?})",
                chunk.heading.len() + 1 + chunk.text.len(),
                chunk.heading
            )
        })?;
    tracing::info!(
        document = %document,
        chunk = index,
        chunk_bytes = chunk.heading.len() + 1 + chunk.text.len(),
        heading = %chunk.heading,
        scenes = outcome.output.scenes.len(),
        characters = outcome
            .output
            .scenes
            .iter()
            .map(|scene| scene.characters.len())
            .sum::<usize>(),
        tokens_in = outcome.usage().tokens_in,
        tokens_out = outcome.usage().tokens_out,
        energy_millijoules = outcome.usage().energy_millijoules,
        "live script extraction"
    );
    scenes_carry_content(document, &outcome.output, Coverage::AtLeastOneScene)
}

/// Build the production GDrive source over an ephemeral Vault, exactly as the
/// composition root does (credentials stay in the vault; the operator holds
/// only the resolved token).
async fn gdrive_source(
    credentials: &LiveGDrive,
    max_document_bytes: u64,
) -> Result<GDriveDocumentSource> {
    let vault = fixtures::spawn_vault().await?;
    let client = vault.client();
    let settings_id = Uuid::now_v7();
    let bundle = GDriveCredentialBundle::try_new(
        credentials.client_id.clone(),
        credentials.client_secret.clone(),
        credentials.refresh_token.clone(),
        Some(credentials.root.clone()),
    )?;
    let binding = client.store_gdrive(settings_id, bundle).await?;
    let source =
        GDriveDocumentSource::from_vault(&client, settings_id, &binding, max_document_bytes)
            .await?;
    Ok(source)
}

// ===========================================================================
// Reasoning-effort probe (2026-11-20 output-budget investigation)
//
// This test is a MEASUREMENT, not a pass/fail check: read the logged rows. Its
// question is whether pinning the provider-side `reasoning_effort` removes the
// pathology the 2026-11-20 nightly proved — a reasoning model that spends its
// whole output ceiling before emitting one content token (`finish_reason:
// length`, `content: null`, 8_192 billable output tokens, 70-85 s of upstream
// generation for a 4 KB scene).
//
// It runs against its OWN provider/model/key (`AI_LLM_PROBE_*`), not the
// production triple: the production guard above must keep guarding what ships,
// and one provider outage already silenced two checks on 2026-11-20.
// ===========================================================================

/// Provider the probe talks to when `AI_LLM_PROBE_PROVIDER` is unset.
///
/// Neuralwatt, because it publishes the facts the experiment needs and eurouter
/// does not: `capabilities.reasoning_effort`, `reasoning.mandatory`,
/// `reasoning.default_effort`, `reasoning.supported_efforts` and
/// `limits.max_output_tokens` (checked live against `GET /v1/models`).
const DEFAULT_EFFORT_PROVIDER: &str = "neuralwatt";

/// Models probed when `AI_LLM_PROBE_MODELS` is unset.
///
/// Chosen for CONTRAST, not for speed: `glm-5.3-flash` declares
/// `reasoning.mandatory = true` with `default_effort = "max"` (the widest
/// possible gap between the provider default and `low`), `deepseek-v4.1-flash`
/// declares `reasoning.mandatory = false` with `default_effort = "high"` and
/// publishes its output ceiling. A model that honours the knob should show it
/// here; one that ignores it cannot hide, because the two models differ in what
/// they claim.
const DEFAULT_EFFORT_MODELS: [&str; 2] = ["glm-5.3-flash", "deepseek-v4.1-flash"];

/// Variants compared when `AI_LLM_PROBE_EFFORTS` is unset.
///
/// `default` sends NO `reasoning_effort` field at all — it measures the
/// provider's own default, i.e. exactly what production does today. Every other
/// entry is sent verbatim.
const DEFAULT_EFFORT_VARIANTS: [&str; 2] = ["default", "low"];

/// Output budget of one probe call.
///
/// Deliberately far above the production `AI_IMPORT_MAX_TOKENS_PER_REQ` (8_192):
/// a capped probe would report the same `tokens_out` for every variant and the
/// comparison would measure the ceiling instead of the model. It also keeps the
/// client's bounded truncation retry out of the measurement, which would
/// otherwise double the billed tokens of a capped variant.
const DEFAULT_EFFORT_MAX_TOKENS: u32 = 32_768;

/// The measured result of one paid probe call.
#[derive(Debug)]
struct EffortOutcome {
    model: String,
    variant: String,
    wall_ms: u64,
    tokens_in: u64,
    tokens_out: u64,
    scenes: usize,
    /// `tokens_out` reached the budget: the variant was cut off, so its numbers
    /// are a lower bound, not its requirement.
    capped: bool,
}

/// Read a comma-separated environment list, falling back to `default`.
fn env_list(name: &str, default: &[&str]) -> Vec<String> {
    let from_env = env::var(name).ok().map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect::<Vec<String>>()
    });
    match from_env {
        Some(values) if !values.is_empty() => values,
        _ => default.iter().map(|value| (*value).to_owned()).collect(),
    }
}

/// Treat an EMPTY value as unset.
///
/// GitHub Actions passes an undefined *optional* variable as an empty string, so
/// `env::var(name).unwrap_or(default)` silently keeps `""` instead of the
/// default. That is exactly how the nightly of 2026-11-20 ended with an empty
/// document name (`Error:  not present in GDRIVE_ROOT`) and a 4.6 s red probe.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|raw| !raw.trim().is_empty())
}

/// [`non_empty`] over the process environment.
fn env_non_empty(name: &str) -> Option<String> {
    non_empty(env::var(name).ok())
}

/// The fixture document the probes read unless `AI_LLM_PROBE_DOCUMENT` names
/// one: the document of the 2026-11-20 incident.
const DEFAULT_PROBE_DOCUMENT: &str = "292.pdf";

/// Resolve the probe document from the raw variable value.
///
/// A workflow variable that is declared but has no value arrives as an EMPTY
/// string, so `env::var(..).unwrap_or(default)` silently keeps `""` and the
/// probe then looks for a document called nothing instead of reading the
/// default. Pure, so the call-site mistake stays testable without touching the
/// process environment.
fn probe_document_name(raw: Option<String>) -> String {
    non_empty(raw).unwrap_or_else(|| DEFAULT_PROBE_DOCUMENT.to_owned())
}

/// Output budget of one probe call (see [`DEFAULT_EFFORT_MAX_TOKENS`]).
fn effort_probe_max_tokens() -> u32 {
    let Some(raw) = env_non_empty("AI_LLM_PROBE_MAX_TOKENS") else {
        return DEFAULT_EFFORT_MAX_TOKENS;
    };
    match raw.trim().parse::<u32>() {
        Ok(value) if value > 0 => value,
        _ => {
            tracing::warn!(
                value = %raw,
                default = DEFAULT_EFFORT_MAX_TOKENS,
                "AI_LLM_PROBE_MAX_TOKENS is not a positive integer — using the default"
            );
            DEFAULT_EFFORT_MAX_TOKENS
        }
    }
}

/// Resolve the probe credential and model list, or `Ok(None)` when unset.
fn effort_probe_llm() -> Result<Option<(LiveLlm, Vec<String>)>> {
    let Some(api_key) = env_non_empty("AI_LLM_PROBE_API_KEY") else {
        return Ok(None);
    };
    let provider_key = env_non_empty("AI_LLM_PROBE_PROVIDER")
        .unwrap_or_else(|| DEFAULT_EFFORT_PROVIDER.to_owned());
    let provider = provider_from_key(&provider_key)
        .with_context(|| format!("invalid AI_LLM_PROBE_PROVIDER {provider_key}"))?;
    let models = env_list("AI_LLM_PROBE_MODELS", &DEFAULT_EFFORT_MODELS);
    let first_model = models.first().cloned().unwrap_or_default();
    Ok(Some((
        LiveLlm {
            api_key,
            provider,
            model: first_model,
        },
        models,
    )))
}

/// Does pinning `reasoning_effort` cut the output tokens (and with them the wall
/// clock) for a production document chunk?
///
/// One fixture document, one chunk, one paid call per (model, variant) — 2×2
/// calls by default, a few cents. The table is the deliverable; the assertions
/// only refuse to let a broken wire (`400` on the unsupported parameter, or an
/// empty answer) pass as a measurement.
#[tokio::test]
async fn reasoning_effort_trades_output_tokens_for_wall_clock() -> Result<()> {
    init_logging();
    let Some((live, models)) = effort_probe_llm()? else {
        tracing::warn!(
            "AI_LLM_PROBE_API_KEY not configured — the reasoning-effort probe SKIPPED (asserted nothing)"
        );
        return Ok(());
    };
    let Some(gdrive) = live_gdrive()? else {
        tracing::warn!(
            "GDRIVE_CLIENT_ID not configured — the reasoning-effort probe SKIPPED (asserted nothing)"
        );
        return Ok(());
    };

    let variants = env_list("AI_LLM_PROBE_EFFORTS", &DEFAULT_EFFORT_VARIANTS);
    let document_name = probe_document_name(env::var("AI_LLM_PROBE_DOCUMENT").ok());
    let chunk_index = env_non_empty("AI_LLM_PROBE_CHUNK")
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let max_tokens = effort_probe_max_tokens();

    let prompt = default_prompt(DocumentKind::Script).context("production script prompt")?;
    let bounds = AiImportBounds::default();
    let extractor = PdfInspectorExtractor::default();
    let source = gdrive_source(&gdrive, bounds.max_document_bytes).await?;
    let documents = source
        .list_documents()
        .await
        .context("listing the GDrive fixture folder")?;
    let chunks = load_fixture_chunks(&source, &extractor, &documents, &document_name).await?;
    let chunk = chunks.get(chunk_index).ok_or_else(|| {
        anyhow!(
            "{document_name} has {} chunks, chunk {chunk_index} does not exist",
            chunks.len()
        )
    })?;
    let source_text = source_text_of(chunk);
    tracing::info!(
        provider = %live.provider.as_str(),
        document = %document_name,
        chunk = chunk_index,
        chunk_bytes = source_text.len(),
        heading = %chunk.heading,
        models = ?models,
        variants = ?variants,
        max_tokens,
        "reasoning-effort probe plan (one paid call per row)"
    );

    let client =
        OpenAiCompatibleChatClient::new(live.provider, live.api_key.clone(), REQUEST_TIMEOUT)
            .await?;
    let mut outcomes: Vec<EffortOutcome> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for model in &models {
        for variant in &variants {
            // `default` is the sentinel for "send no field at all".
            let effort = if variant.eq_ignore_ascii_case("default") {
                None
            } else {
                Some(variant.clone())
            };
            let label = effort.clone().unwrap_or_else(|| "default".to_owned());
            let started = std::time::Instant::now();
            let result = client
                .chat_constrained(LlmChatRequest {
                    provider: live.provider,
                    model: model.clone(),
                    prompt: prompt.clone(),
                    source_text: source_text.clone(),
                    max_tokens,
                    response_schema: None,
                    reasoning_effort: effort,
                })
                .await;
            let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            match result {
                Ok(outcome) => {
                    let tokens_out = outcome.usage().tokens_out;
                    let scenes = outcome.output.scenes.len();
                    let capped = tokens_out >= u64::from(max_tokens);
                    tracing::info!(
                        model = %model,
                        variant = %label,
                        wall_ms,
                        tokens_in = outcome.usage().tokens_in,
                        tokens_out,
                        scenes,
                        capped,
                        "reasoning-effort row"
                    );
                    if let Err(error) = scenes_carry_content(
                        &format!("{model} / {label}"),
                        &outcome.output,
                        Coverage::AtLeastOneScene,
                    ) {
                        failures.push(format!("{model} / {label}: {error:#}"));
                    }
                    outcomes.push(EffortOutcome {
                        model: model.clone(),
                        variant: label,
                        wall_ms,
                        tokens_in: outcome.usage().tokens_in,
                        tokens_out,
                        scenes,
                        capped,
                    });
                }
                Err(error) => {
                    tracing::error!(
                        model = %model,
                        variant = %label,
                        wall_ms,
                        error = %error,
                        "reasoning-effort row FAILED"
                    );
                    failures.push(format!("{model} / {label}: {error}"));
                }
            }
        }
    }

    // The comparison line, per model: the provider default against the variant
    // that produced the fewest output tokens. The full row list rides along so a
    // doubled `tokens_in` (a client-side truncation retry) and a `capped` variant
    // are visible instead of silently skewing the ratio.
    for model in &models {
        let rows: Vec<&EffortOutcome> = outcomes
            .iter()
            .filter(|outcome| &outcome.model == model)
            .collect();
        let table = rows
            .iter()
            .map(|row| {
                format!(
                    "{}: in={} out={}{} scenes={} wall={}ms",
                    row.variant,
                    row.tokens_in,
                    row.tokens_out,
                    if row.capped { "(capped)" } else { "" },
                    row.scenes,
                    row.wall_ms
                )
            })
            .collect::<Vec<String>>()
            .join(" | ");
        let Some(baseline) = rows.iter().find(|row| row.variant == "default") else {
            tracing::info!(model = %model, %table, "reasoning-effort rows");
            continue;
        };
        let Some(cheapest) = rows.iter().min_by_key(|row| row.tokens_out) else {
            continue;
        };
        // `checked_div` yields `None` for a zero baseline instead of a panic, so
        // the ratio is simply omitted when the provider reports no usage.
        let output_ratio_pct = cheapest
            .tokens_out
            .saturating_mul(100)
            .checked_div(baseline.tokens_out);
        let wall_ratio_pct = cheapest
            .wall_ms
            .saturating_mul(100)
            .checked_div(baseline.wall_ms);
        tracing::info!(
            model = %model,
            %table,
            baseline_variant = %baseline.variant,
            baseline_tokens_out = baseline.tokens_out,
            baseline_wall_ms = baseline.wall_ms,
            cheapest_variant = %cheapest.variant,
            cheapest_tokens_out = cheapest.tokens_out,
            cheapest_wall_ms = cheapest.wall_ms,
            output_ratio_pct,
            wall_ratio_pct,
            "reasoning-effort comparison (cheapest vs provider default)"
        );
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(
            "{} of {} probe calls failed:\n- {}",
            failures.len(),
            models.len() * variants.len(),
            failures.join("\n- ")
        ))
    }
}

// ===========================================================================
// Document-level quality + cost probe (2026-11-20 investigation, step 2)
//
// The single-chunk probe above answers "does the knob cut tokens?". This one
// answers the two questions that decide whether the model may ship at all:
//
//   1. QUALITY — does an extraction pass over a WHOLE script still produce a
//      grounded preview? Measured deterministically, never by an LLM judging an
//      LLM: every returned `draft_ref` must equal the heading it was given, every
//      character name must occur in the chunk text, and every outfit quote is
//      verified against the chunk with the SAME `verify_draft_outfits` the
//      production worker runs.
//   2. COST — tokens and wall clock for one document, extrapolatable to a
//      preview: 292.pdf is 40 chunks, i.e. 40 sequential paid calls, exactly the
//      shape production pays.
//
// Run it with `--test-threads=1`: two probes hitting one provider in parallel
// would distort both the wall clock and the rate-limit behaviour they measure.
// ===========================================================================

/// One full-document pass at a single effort, aggregated over its chunks.
#[derive(Debug, Default)]
struct DocumentPass {
    model: String,
    variant: String,
    /// Every chunk the pass ATTEMPTED, counted before the request.
    ///
    /// Attempts, not successes: a rejected request still consumed a paid round
    /// trip, and this is the denominator [`ModelParityBand`] divides
    /// `chunks_with_content` by — counting only successes would let a model that
    /// loses a chunk per batch report 100 % content on the chunks it kept.
    chunks_sent: usize,
    chunks_failed: usize,
    /// Chunks whose answer carried at least one content-bearing scene.
    ///
    /// This is the per-chunk success criterion the docs assert, and it is not
    /// interchangeable with [`Self::scenes_with_content`]: that one is a SUM over
    /// all chunks, so a chunk answering two scenes and a chunk answering none
    /// ties with "one scene per chunk" and the empty chunk stays invisible. A
    /// pin that is cheap because it truncates must fail the probe, so the pass
    /// reports a count a surplus elsewhere cannot satisfy.
    chunks_with_content: usize,
    /// Rows the model returned across all chunks.
    scenes_returned: usize,
    /// Rows whose `draft_ref` equals the heading they were given — the identity
    /// the whole review/apply chain keys on.
    draft_ref_exact: usize,
    scenes_with_content: usize,
    scenes_without_characters: usize,
    characters_total: usize,
    /// Names that do not occur in the chunk text at all.
    characters_ungrounded: usize,
    outfits_total: usize,
    /// `source_quote` not found in the chunk (`verify_draft_outfits`).
    outfits_ungrounded_quote: usize,
    /// Outfit names a figure the same scene does not list.
    outfits_unlisted_character: usize,
    /// Outfits whose `character_ref` resolved to a cast entry of their own row
    /// (issue #1089, lever 1). The evidence that a model actually USES the
    /// self-reference: a model that ignores the field leaves this at 0 while
    /// `outfits_unlisted_character` stays where it was.
    ///
    /// `Option`, because the six published rows predate the column and an EMPTY
    /// cell ("not measured") is not the same statement as `0` ("measured, the
    /// model used no self-reference") — the same rule every other cell follows.
    outfits_bound_by_ref: Option<usize>,
    source_chars: usize,
    tokens_in: u64,
    tokens_out: u64,
    wall_ms: u64,
}

impl DocumentPass {
    /// Count one attempt, once, BEFORE the request goes out.
    ///
    /// Separate from [`Self::absorb_chunk`] on purpose: that one folds a
    /// *successful* answer, and the two counts differ exactly when a chunk fails.
    fn attempt_chunk(&mut self) {
        self.chunks_sent += 1;
    }

    /// Fold one decoded chunk answer into the aggregate.
    ///
    /// The attempt itself is counted by [`Self::attempt_chunk`] before the call,
    /// so a failed chunk is in `chunks_sent` and in `chunks_failed`.
    fn absorb_chunk(
        &mut self,
        heading: &str,
        source_text: &str,
        context: &ScriptContext,
        tokens_in: u64,
        tokens_out: u64,
        wall_ms: u64,
    ) {
        self.tokens_in = self.tokens_in.saturating_add(tokens_in);
        self.tokens_out = self.tokens_out.saturating_add(tokens_out);
        self.wall_ms = self.wall_ms.saturating_add(wall_ms);
        self.source_chars = self
            .source_chars
            .saturating_add(source_text.chars().count());
        let folded_source = fold_chunk(source_text);
        let expected = heading.trim();
        let mut chunk_has_content = false;
        for scene in &context.scenes {
            self.scenes_returned += 1;
            if scene.draft_ref.trim() == expected {
                self.draft_ref_exact += 1;
            }
            if scene_has_content(scene) {
                self.scenes_with_content += 1;
                chunk_has_content = true;
            }
            if scene.characters.is_empty() {
                self.scenes_without_characters += 1;
            }
            for character in &scene.characters {
                self.characters_total += 1;
                let identity = character_identity(&character.name);
                if !identity.is_empty() && !folded_source.contains(&identity) {
                    self.characters_ungrounded += 1;
                }
            }
            self.outfits_total += scene.outfits.len();
            // The production grounding check, run on a copy so the aggregate
            // never mutates what the next counter reads.
            let mut owned = scene.clone();
            // Issue #1089 (lever 1): count the self-references the answer actually
            // resolved BEFORE the check consumes them, so the matrix can tell
            // "the model does not use the field" from "the field does not help".
            let bound_by_ref =
                usize::try_from(resolve_outfit_character_refs(&mut owned)).unwrap_or(0);
            self.outfits_bound_by_ref = Some(
                self.outfits_bound_by_ref
                    .unwrap_or(0)
                    .saturating_add(bound_by_ref),
            );
            for rejected in verify_draft_outfits(&mut owned, source_text) {
                match rejected.reason {
                    RejectedOutfitReason::UngroundedQuote => self.outfits_ungrounded_quote += 1,
                    RejectedOutfitReason::UnlistedCharacter => {
                        self.outfits_unlisted_character += 1;
                    }
                }
            }
        }
        if chunk_has_content {
            self.chunks_with_content += 1;
        }
    }
}

/// Where the probe appends one machine-readable row per document pass.
///
/// The cross-model matrix (issue #1089, AC1) must be **produced** by the probe:
/// a table typed from a log cannot be re-derived, and a transcription error in it
/// is indistinguishable from a measurement. Setting this variable names the file;
/// the row layout is [`MATRIX_COLUMNS`], and the header is written when the file
/// does not exist yet, so two runs append to one file without repeating it.
const MATRIX_OUT_ENV: &str = "AI_LLM_PROBE_MATRIX_OUT";

/// The column layout of the checked-in matrix — ONE definition.
///
/// The header the probe writes, the file in `config/ai_model_parity.tsv` and the
/// reading instructions in `docs/ai/model-parity-band.md` all derive from this
/// list, so a column added here cannot silently shift a reader.
const MATRIX_COLUMNS: [&str; 24] = [
    "run_id",
    "measured_at",
    "provider",
    "model",
    "effort",
    "document",
    "chunks_sent",
    "chunks_failed",
    "chunks_with_content",
    "scenes_returned",
    "scenes_with_content",
    "draft_ref_grounding_pct",
    "scenes_without_characters",
    "characters_total",
    "characters_ungrounded",
    "character_grounding_pct",
    "outfits_total",
    "outfits_ungrounded_quote",
    "outfits_unlisted_character",
    "outfits_bound_by_ref",
    "tokens_in",
    "tokens_out",
    "wall_secs",
    "cost_micro_usd",
];

/// The run-independent context a [`DocumentPass`] does not carry itself: which
/// document, which provider, which run it came from, and at what price.
struct MatrixRow {
    run_id: String,
    measured_at: String,
    provider: String,
    document: String,
    price_in: Option<u64>,
    price_out: Option<u64>,
}

impl MatrixRow {
    /// The tab-separated row for one pass, in [`MATRIX_COLUMNS`] order.
    ///
    /// A percentage or a cost with no denominator stays EMPTY rather than `0`:
    /// `0 %` grounding and "no characters were extracted at all" are different
    /// statements, and only one of them is a defect.
    fn to_tsv(&self, pass: &DocumentPass) -> String {
        let cost = cost_micro_usd(
            pass.tokens_in,
            pass.tokens_out,
            self.price_in,
            self.price_out,
        );
        let draft_ref_grounding = percent(pass.draft_ref_exact, pass.scenes_returned);
        let character_grounding = percent(
            pass.characters_total - pass.characters_ungrounded,
            pass.characters_total,
        );
        let cells = [
            self.run_id.clone(),
            self.measured_at.clone(),
            self.provider.clone(),
            pass.model.clone(),
            pass.variant.clone(),
            self.document.clone(),
            pass.chunks_sent.to_string(),
            pass.chunks_failed.to_string(),
            pass.chunks_with_content.to_string(),
            pass.scenes_returned.to_string(),
            pass.scenes_with_content.to_string(),
            optional(draft_ref_grounding),
            pass.scenes_without_characters.to_string(),
            pass.characters_total.to_string(),
            pass.characters_ungrounded.to_string(),
            optional(character_grounding),
            pass.outfits_total.to_string(),
            pass.outfits_ungrounded_quote.to_string(),
            pass.outfits_unlisted_character.to_string(),
            pass.outfits_bound_by_ref
                .map_or_else(String::new, |bound| bound.to_string()),
            pass.tokens_in.to_string(),
            pass.tokens_out.to_string(),
            (pass.wall_ms / 1_000).to_string(),
            optional(cost),
        ];
        debug_assert_eq!(cells.len(), MATRIX_COLUMNS.len());
        cells.join("\t")
    }
}

/// `n` of `total` as a floored percentage, or `None` when there is no denominator.
fn percent(n: usize, total: usize) -> Option<u64> {
    let n = u64::try_from(n).ok()?;
    let total = u64::try_from(total).ok()?;
    n.checked_mul(100)?.checked_div(total)
}

/// An empty cell for an absent measurement, so `0` never impersonates "unknown".
fn optional(value: Option<u64>) -> String {
    value.map_or_else(String::new, |value| value.to_string())
}

/// Append `row` to the matrix file at `path`, writing the header first when the
/// file does not exist yet.
///
/// Returns `Result` instead of panicking because the probe runs unattended: a
/// matrix file that cannot be written must be a named failure of the measurement,
/// not a crash that looks like a provider problem.
fn append_matrix_row(path: &Path, row: &str) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {} for the matrix", parent.display()))?;
    }
    let is_new = !path.exists() || std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0);
    let mut body = String::new();
    if is_new {
        body.push_str(&MATRIX_COLUMNS.join("\t"));
        body.push('\n');
    }
    body.push_str(row);
    body.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {} for the matrix", path.display()))?;
    std::io::Write::write_all(&mut file, body.as_bytes())
        .with_context(|| format!("writing the matrix row to {}", path.display()))
}

/// The acceptance band every curated extraction model is held to (issue #1089,
/// AC2).
///
/// Derived from the cross-model matrix, not chosen: each floor and ceiling sits in
/// the gap the measurements leave, so the band excludes the model the matrix shows
/// to be outside it and tolerates the run-to-run swing the SAME model shows. The
/// justification per metric lives in `docs/ai/model-parity-band.md` — keep the two
/// in step, and treat this struct as the owner of the numbers (prose that disagrees
/// with this struct is the bug).
///
/// Two metrics the issue proposed are deliberately NOT banded, because the second
/// run refuted them (issue #1089 AC3 wants a rejected lever to carry its
/// measurement):
///
/// - `scenes_returned == chunks_sent`: the probe counts RAW rows per chunk, before
///   the merge folds them, so a model that splits a scene across rows legitimately
///   returns more rows than chunks (measured: 39 -> 51 rows for the same 40 chunks
///   and the same model, one run apart). The document's scene count is the corpus
///   gate's question, not the probe's.
/// - `scenes_without_characters`: its run-to-run swing on ONE model (9 -> 13 of 40,
///   22 % -> 32 %) is wider than the spread between models (1 -> 15), so it cannot
///   discriminate until lever (1) removes the free-text binding it is measuring. It
///   is reported in the matrix and read there; it is not a band.
struct ModelParityBand;

impl ModelParityBand {
    /// Chunks that answered with at least one content-bearing row, as a share of the
    /// chunks sent.
    ///
    /// This is the criterion the docs already assert per document ("a pin that is
    /// cheap because it truncates is worse than no pin"): a chunk that answers
    /// nothing needs a paid re-request in production. Measured: 40/40, 40/40 and
    /// 39/40 twice, so the floor tolerates one lost chunk in twenty and refuses a
    /// model that loses a row per scene batch.
    const CHUNKS_WITH_CONTENT_FLOOR_PCT: u64 = 95;

    /// The `draft_ref` identity the whole review/apply chain keys on, in percent.
    ///
    /// A tolerance, not equality: 1-3 of 40 rows differ by whitespace/case alone on
    /// two different provider families, and the counter here is the STRICT identity
    /// check. Stable across both measured runs (97/97/98 vs 92/92).
    const DRAFT_REF_GROUNDING_FLOOR_PCT: u64 = 95;

    /// Extracted character names that occur in the chunk text, in percent.
    ///
    /// 90, not 95: the two shipping GLM pairs measured 95-100 % and swung 3 points
    /// between runs, while the outlier measured 87-89 %. The floor sits in the gap,
    /// so it refuses invented cast with margin instead of re-deciding a borderline
    /// pair every night.
    const CHARACTER_GROUNDING_FLOOR_PCT: u64 = 90;

    /// Outfits naming a figure the same scene does not list, in percent of the
    /// outfits extracted.
    ///
    /// The free-text-reference defect lever (1) is meant to remove this class at
    /// its source, so the ceiling is deliberately where the best shipping models
    /// already are (measured: 1-3 of 27-29 outfits on `glm-5.3`, 0 of 20-21 on
    /// `glm-5.3-flash`), not where the weakest one is (7-9 of 23-25 = 30-36 %).
    const OUTFITS_UNLISTED_CEILING_PCT: u64 = 15;
}

/// Which band metrics `pass` violates, as `metric=value vs bound` strings, so a
/// gap names itself in the log instead of needing the row beside it.
///
/// A row with no denominator (no scene returned, no outfit extracted) cannot
/// violate a percentage bound — and an empty answer is already a hard failure
/// above (`scenes_with_content` vs `scenes_returned`), so it must not also be
/// reported as a grounding gap.
fn band_gaps(pass: &DocumentPass) -> Vec<String> {
    let mut gaps = Vec::new();
    if pass.chunks_failed != 0 {
        gaps.push(format!("chunks_failed={}", pass.chunks_failed));
    }
    // The per-CHUNK success criterion the docs assert, and the one an aggregate
    // cannot satisfy by surplus elsewhere.
    if let Some(actual) = percent(pass.chunks_with_content, pass.chunks_sent)
        && actual < ModelParityBand::CHUNKS_WITH_CONTENT_FLOOR_PCT
    {
        gaps.push(format!(
            "chunks_with_content={actual}% vs floor {}%",
            ModelParityBand::CHUNKS_WITH_CONTENT_FLOOR_PCT
        ));
    }
    // Structural, not statistical: a row that carries no scene number, location,
    // mood, summary or day is a preview card nobody can review.
    if pass.scenes_with_content != pass.scenes_returned {
        gaps.push(format!(
            "scenes_with_content={} vs scenes_returned={}",
            pass.scenes_with_content, pass.scenes_returned
        ));
    }
    if let Some(actual) = percent(pass.draft_ref_exact, pass.scenes_returned)
        && actual < ModelParityBand::DRAFT_REF_GROUNDING_FLOOR_PCT
    {
        gaps.push(format!(
            "draft_ref_grounding={actual}% vs floor {}%",
            ModelParityBand::DRAFT_REF_GROUNDING_FLOOR_PCT
        ));
    }
    if let Some(actual) = percent(
        pass.characters_total - pass.characters_ungrounded,
        pass.characters_total,
    ) && actual < ModelParityBand::CHARACTER_GROUNDING_FLOOR_PCT
    {
        gaps.push(format!(
            "character_grounding={actual}% vs floor {}%",
            ModelParityBand::CHARACTER_GROUNDING_FLOOR_PCT
        ));
    }
    if let Some(actual) = percent(pass.outfits_unlisted_character, pass.outfits_total)
        && actual > ModelParityBand::OUTFITS_UNLISTED_CEILING_PCT
    {
        gaps.push(format!(
            "outfits_unlisted_character={actual}% vs ceiling {}%",
            ModelParityBand::OUTFITS_UNLISTED_CEILING_PCT
        ));
    }
    gaps
}

/// One-line verdict per pass, in the exact shape the run summary greps.
///
/// The summary must STATE the verdict, not point at a log (issue #1089 AC2):
/// report-only is the default, so an outside-the-band model keeps the job green,
/// which is precisely the state a reader needs to see. The bounds come from
/// [`ModelParityBand`] through `gaps`, so the workflow never restates a threshold.
fn band_verdict(pass: &DocumentPass, gaps: &[String]) -> String {
    format!(
        "band verdict model={} effort={} gaps={} — {}",
        pass.model,
        pass.variant,
        gaps.len(),
        if gaps.is_empty() {
            "inside".to_owned()
        } else {
            gaps.join("; ")
        }
    )
}

/// Whether a band gap is fatal (`AI_LLM_PROBE_ENFORCE_BAND=1`) or reported.
///
/// Default REPORT: the band is the acceptance criterion (issue #1089, AC2), but the
/// levers that bring an outlier back inside it have not shipped yet, so a fatal
/// band would make every nightly red for a known and already-named gap — the
/// situation the roadmap forbids ("reporting, until the band is in force").
fn enforce_band() -> bool {
    env::var("AI_LLM_PROBE_ENFORCE_BAND").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

/// Whitespace-collapsed, lowercased text, so a name the model capitalised
/// differently still counts as grounded. Core keeps its twin (`grounded_text`)
/// private, and this is a test-side diagnostic, not the production check — the
/// production one is `verify_draft_outfits` below.
fn fold_chunk(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Parse a "USD per million tokens" figure (`0.15`) into nano-USD per million
/// tokens — the unit the repository's pricing read model uses — so the cost
/// arithmetic stays integral. `None` for anything that is not a plain
/// non-negative decimal with at most nine fractional digits.
fn parse_nano_per_mtok(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    // An empty figure is not "zero dollars" — it is a missing price, and a
    // missing price must never be mistaken for a free one.
    if raw.is_empty() {
        return None;
    }
    let (int_part, frac_part) = raw.split_once('.').unwrap_or((raw, ""));
    if frac_part.len() > 9
        || !int_part.chars().all(|c| c.is_ascii_digit())
        || !frac_part.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let int: u64 = if int_part.is_empty() {
        0
    } else {
        int_part.parse().ok()?
    };
    let mut frac: u64 = 0;
    for digit in frac_part.chars() {
        frac = frac
            .checked_mul(10)?
            .checked_add(u64::from(digit.to_digit(10)?))?;
    }
    let scale = 10_u64.checked_pow(u32::try_from(9usize.checked_sub(frac_part.len())?).ok()?)?;
    int.checked_mul(1_000_000_000)?
        .checked_add(frac.checked_mul(scale)?)
}

/// Optional USD-per-million-token prices so the pass reports money instead of
/// raw tokens. Absent prices are not an error: the tokens are still reported.
fn probe_price(name: &str) -> Option<u64> {
    let raw = env_non_empty(name)?;
    let raw = raw.trim();
    if let Some(value) = parse_nano_per_mtok(raw) {
        Some(value)
    } else {
        tracing::warn!(
            variable = name,
            value = %raw,
            "not a USD-per-million-token figure — the pass reports tokens without a cost"
        );
        None
    }
}

/// `None` unless BOTH prices are known — a half-priced estimate is a worse
/// answer than no estimate.
fn cost_micro_usd(
    tokens_in: u64,
    tokens_out: u64,
    price_in: Option<u64>,
    price_out: Option<u64>,
) -> Option<u64> {
    let price_in = price_in?;
    let price_out = price_out?;
    let nano = (u128::from(tokens_in) * u128::from(price_in)
        + u128::from(tokens_out) * u128::from(price_out))
        / 1_000_000;
    u64::try_from(nano / 1_000).ok()
}

/// Which chunks of the document to send: `all` (the production shape) or the
/// first `N` (a cheap manual run).
///
/// Takes the raw variable value instead of reading it, so the selection is
/// testable without touching the process environment.
fn document_chunks(total: usize, raw: Option<&str>) -> Vec<usize> {
    match raw.map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("all") => (0..total).collect(),
        Some(value) => match value.parse::<usize>() {
            Ok(count) if count > 0 => (0..total.min(count)).collect(),
            _ => {
                tracing::warn!(
                    value = %value,
                    "AI_LLM_PROBE_DOC_CHUNKS is neither `all` nor a positive count — sending all chunks"
                );
                (0..total).collect()
            }
        },
        None => (0..total).collect(),
    }
}

/// One extraction pass over a whole fixture document, plus its grounding and
/// cost — the numbers that decide whether a model/effort pair may ship.
#[tokio::test]
async fn reasoning_effort_document_quality_and_cost() -> Result<()> {
    init_logging();
    let Some((live, models)) = effort_probe_llm()? else {
        tracing::warn!(
            "AI_LLM_PROBE_API_KEY not configured — the document probe SKIPPED (asserted nothing)"
        );
        return Ok(());
    };
    let Some(gdrive) = live_gdrive()? else {
        tracing::warn!(
            "GDRIVE_CLIENT_ID not configured — the document probe SKIPPED (asserted nothing)"
        );
        return Ok(());
    };

    let document_name = probe_document_name(env::var("AI_LLM_PROBE_DOCUMENT").ok());
    let model = env_non_empty("AI_LLM_PROBE_DOC_MODEL")
        .or_else(|| models.first().cloned())
        .ok_or_else(|| anyhow!("AI_LLM_PROBE_MODELS is empty — nothing to probe"))?;
    let variants = env_list("AI_LLM_PROBE_DOC_VARIANTS", &["low"]);
    let price_in = probe_price("AI_LLM_PROBE_PRICE_IN_PER_MTOK");
    let price_out = probe_price("AI_LLM_PROBE_PRICE_OUT_PER_MTOK");

    let prompt = default_prompt(DocumentKind::Script).context("production script prompt")?;
    let bounds = AiImportBounds::default();
    let extractor = PdfInspectorExtractor::default();
    let source = gdrive_source(&gdrive, bounds.max_document_bytes).await?;
    let documents = source
        .list_documents()
        .await
        .context("listing the GDrive fixture folder")?;
    let chunks = load_fixture_chunks(&source, &extractor, &documents, &document_name).await?;
    let indexes = document_chunks(
        chunks.len(),
        env_non_empty("AI_LLM_PROBE_DOC_CHUNKS").as_deref(),
    );
    tracing::info!(
        provider = %live.provider.as_str(),
        model = %model,
        document = %document_name,
        chunks_total = chunks.len(),
        chunks_sent = indexes.len(),
        variants = ?variants,
        max_tokens = bounds.max_tokens_per_req,
        price_in_nano_per_mtok = price_in,
        price_out_nano_per_mtok = price_out,
        "reasoning-effort document probe plan (one paid call per chunk and variant)"
    );

    let client =
        OpenAiCompatibleChatClient::new(live.provider, live.api_key.clone(), REQUEST_TIMEOUT)
            .await?;
    let mut passes: Vec<DocumentPass> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for variant in &variants {
        let effort = if variant.eq_ignore_ascii_case("default") {
            None
        } else {
            Some(variant.clone())
        };
        let label = effort.clone().unwrap_or_else(|| "default".to_owned());
        let mut pass = DocumentPass {
            model: model.clone(),
            variant: label.clone(),
            ..DocumentPass::default()
        };
        for (position, index) in indexes.iter().enumerate() {
            let Some(chunk) = chunks.get(*index) else {
                continue;
            };
            let source_text = source_text_of(chunk);
            let started = std::time::Instant::now();
            // One attempt, counted before the request: `chunks_sent` is what the
            // content ratio divides by, so a failed chunk must be in it too.
            pass.attempt_chunk();
            let result = client
                .chat_constrained(LlmChatRequest {
                    provider: live.provider,
                    model: model.clone(),
                    prompt: prompt.clone(),
                    source_text: source_text.clone(),
                    max_tokens: bounds.max_tokens_per_req,
                    response_schema: None,
                    reasoning_effort: effort.clone(),
                })
                .await;
            let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            match result {
                Ok(outcome) => {
                    pass.absorb_chunk(
                        &chunk.heading,
                        &source_text,
                        &outcome.output,
                        outcome.usage().tokens_in,
                        outcome.usage().tokens_out,
                        wall_ms,
                    );
                    tracing::info!(
                        variant = %label,
                        chunk = index,
                        position = position + 1,
                        chunks_sent = indexes.len(),
                        scenes = outcome.output.scenes.len(),
                        tokens_in = outcome.usage().tokens_in,
                        tokens_out = outcome.usage().tokens_out,
                        wall_ms,
                        "reasoning-effort document chunk"
                    );
                }
                Err(error) => {
                    pass.chunks_failed += 1;
                    tracing::error!(
                        variant = %label,
                        chunk = index,
                        position = position + 1,
                        wall_ms,
                        error = %error,
                        "reasoning-effort document chunk FAILED"
                    );
                    failures.push(format!("{model} / {label} chunk {index}: {error}"));
                }
            }
        }

        let cost = cost_micro_usd(pass.tokens_in, pass.tokens_out, price_in, price_out);
        // Ratios are percentages of the returned rows, so they stay comparable
        // across models with different verbosity.
        let draft_ref_grounding_pct = pass
            .draft_ref_exact
            .saturating_mul(100)
            .checked_div(pass.scenes_returned);
        let character_grounding_pct = pass
            .characters_total
            .saturating_sub(pass.characters_ungrounded)
            .saturating_mul(100)
            .checked_div(pass.characters_total);
        tracing::info!(
            model = %pass.model,
            variant = %pass.variant,
            chunks_sent = pass.chunks_sent,
            chunks_failed = pass.chunks_failed,
            chunks_with_content = pass.chunks_with_content,
            scenes_returned = pass.scenes_returned,
            draft_ref_exact = pass.draft_ref_exact,
            draft_ref_grounding_pct,
            scenes_with_content = pass.scenes_with_content,
            scenes_without_characters = pass.scenes_without_characters,
            characters_total = pass.characters_total,
            characters_ungrounded = pass.characters_ungrounded,
            character_grounding_pct,
            outfits_total = pass.outfits_total,
            outfits_ungrounded_quote = pass.outfits_ungrounded_quote,
            outfits_unlisted_character = pass.outfits_unlisted_character,
            source_chars = pass.source_chars,
            tokens_in = pass.tokens_in,
            tokens_out = pass.tokens_out,
            wall_ms = pass.wall_ms,
            wall_secs = pass.wall_ms / 1_000,
            cost_micro_usd = cost,
            "reasoning-effort document pass"
        );
        // The checked-in matrix (issue #1089, AC1) is WRITTEN by the probe, never
        // typed from a log: a hand-copied row cannot be re-derived and a
        // transcription error in it is indistinguishable from a measurement.
        let gaps = band_gaps(&pass);
        if let Some(path) = env_non_empty(MATRIX_OUT_ENV) {
            let row = MatrixRow {
                run_id: env_non_empty("GITHUB_RUN_ID").unwrap_or_else(|| "local".to_owned()),
                measured_at: jiff::Timestamp::now().to_string(),
                provider: live.provider.as_str().to_owned(),
                document: document_name.clone(),
                price_in,
                price_out,
            };
            append_matrix_row(Path::new(&path), &row.to_tsv(&pass))?;
            tracing::info!(
                path = %path,
                model = %pass.model,
                variant = %pass.variant,
                band_gaps = ?gaps,
                "cross-model matrix row appended"
            );
        }
        // The verdict, on its own line and in one shape (issue #1089 review):
        // report-only is the default, so an outside-the-band model keeps the job
        // GREEN — which is exactly why the run summary has to state the verdict
        // instead of pointing at a log nobody opens. The bounds are read from
        // `ModelParityBand`, so the workflow that greps this line never
        // re-implements a threshold.
        tracing::info!("{}", band_verdict(&pass, &gaps));
        for gap in gaps {
            let message = format!(
                "{} / {}: the measured row is outside the acceptance band on {gap}",
                pass.model, pass.variant
            );
            if enforce_band() {
                return Err(anyhow!(
                    "{message} — the band in `ModelParityBand` (docs/ai/model-parity-band.md) is \
                     the acceptance criterion, so a run outside it is not a green run"
                ));
            }
            tracing::warn!(
                model = %pass.model,
                variant = %pass.variant,
                metric = %gap,
                "reasoning-effort band gap (reported, not enforced: set \
                 AI_LLM_PROBE_ENFORCE_BAND=1 to make it fatal)"
            );
        }
        passes.push(pass);
    }

    // With two variants the quality/cost trade-off is one line.
    if let (Some(first), Some(second)) = (passes.first(), passes.get(1)) {
        tracing::info!(
            model = %first.model,
            a_variant = %first.variant,
            a_tokens_out = first.tokens_out,
            a_wall_ms = first.wall_ms,
            a_draft_ref_grounding_pct = first
                .draft_ref_exact
                .saturating_mul(100)
                .checked_div(first.scenes_returned),
            b_variant = %second.variant,
            b_tokens_out = second.tokens_out,
            b_wall_ms = second.wall_ms,
            b_draft_ref_grounding_pct = second
                .draft_ref_exact
                .saturating_mul(100)
                .checked_div(second.scenes_returned),
            "reasoning-effort document comparison"
        );
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(
            "{} of {} document chunks failed:\n- {}",
            failures.len(),
            indexes.len() * variants.len(),
            failures.join("\n- ")
        ))
    }
}

// ===========================================================================
// The probe's own arithmetic, asserted offline.
//
// The live probe can only run in the nightly with a real key, so the parts that
// can be silently WRONG — the price parse and the cost division — are pinned
// here where every CI run sees them. A rounded-up or float-based cost figure
// would quietly misreport money in the very log line the decision is based on.
// ===========================================================================

/// The 2026-11-20 nightly failed in 4.6 s because an undefined optional workflow
/// variable arrives as an EMPTY string, not as "unset".
#[test]
fn an_empty_or_blank_setting_is_treated_as_unset() {
    assert_eq!(non_empty(None), None);
    assert_eq!(non_empty(Some(String::new())), None);
    assert_eq!(non_empty(Some("   ".to_owned())), None);
    assert_eq!(non_empty(Some("\t\n".to_owned())), None);
    // A real value is passed through untouched (no trimming of a file name).
    assert_eq!(
        non_empty(Some("292.pdf".to_owned())).as_deref(),
        Some("292.pdf")
    );
    assert_eq!(
        non_empty(Some("neuralwatt".to_owned())).as_deref(),
        Some("neuralwatt")
    );
}

#[test]
/// The call site of [`non_empty`] is what actually broke the nightly: the helper
/// was correct, but `env::var(..).unwrap_or(default)` never asked it. Testing the
/// RESOLVER keeps that mistake from coming back.
fn the_probe_document_falls_back_only_when_the_variable_carries_no_value() {
    assert_eq!(probe_document_name(None), DEFAULT_PROBE_DOCUMENT);
    assert_eq!(
        probe_document_name(Some(String::new())),
        DEFAULT_PROBE_DOCUMENT
    );
    assert_eq!(
        probe_document_name(Some("   ".to_owned())),
        DEFAULT_PROBE_DOCUMENT,
        "an undefined workflow `vars` entry arrives as an empty/blank string"
    );
    assert_eq!(probe_document_name(Some("293.pdf".to_owned())), "293.pdf");
    // The default must be a document the nightly actually requires, or the
    // fallback would name a fixture that is not there.
    assert!(
        REQUIRED_SCRIPTS.contains(&DEFAULT_PROBE_DOCUMENT),
        "the probe default must be one of the required fixtures"
    );
}

#[test]
fn nano_per_mtok_parses_plain_decimal_prices() {
    // The figures Neuralwatt publishes for the probed models.
    assert_eq!(parse_nano_per_mtok("0.15"), Some(150_000_000));
    assert_eq!(parse_nano_per_mtok("0.5"), Some(500_000_000));
    assert_eq!(parse_nano_per_mtok("1.45"), Some(1_450_000_000));
    assert_eq!(parse_nano_per_mtok("2"), Some(2_000_000_000));
    assert_eq!(parse_nano_per_mtok(" 0.15 "), Some(150_000_000));
    // Nine fractional digits is the nano-USD resolution, and one nano is the floor.
    assert_eq!(parse_nano_per_mtok("0.000000001"), Some(1));
    // Anything else is refused rather than guessed.
    assert_eq!(parse_nano_per_mtok(""), None);
    assert_eq!(parse_nano_per_mtok("   "), None);
    assert_eq!(parse_nano_per_mtok("abc"), None);
    assert_eq!(parse_nano_per_mtok("-1"), None);
    assert_eq!(parse_nano_per_mtok("0.1234567891"), None);
    assert_eq!(parse_nano_per_mtok("1.2.3"), None);
}

/// The measured `glm-5.3-flash`/`low` row of 2026-11-20: 3 822 in, 1 089 out at
/// $0.15 / $0.50 per million tokens is 1 117 µUSD — the figure that makes a
/// 40-chunk document ~$0.045.
#[test]
fn cost_reports_micro_usd_from_nano_per_million_prices() {
    assert_eq!(
        cost_micro_usd(3_822, 1_089, Some(150_000_000), Some(500_000_000)),
        Some(1_117)
    );
    // A half-known price is not an estimate — it is no estimate.
    assert_eq!(cost_micro_usd(1_000, 1_000, Some(150_000_000), None), None);
    assert_eq!(cost_micro_usd(1_000, 1_000, None, Some(500_000_000)), None);
    // Zero usage costs zero even with prices, and never divides by zero.
    assert_eq!(
        cost_micro_usd(0, 0, Some(150_000_000), Some(500_000_000)),
        Some(0)
    );
}

#[test]
fn document_chunks_defaults_to_every_chunk() {
    assert_eq!(document_chunks(3, None), vec![0, 1, 2]);
    assert_eq!(document_chunks(3, Some("all")), vec![0, 1, 2]);
    assert_eq!(document_chunks(3, Some("ALL")), vec![0, 1, 2]);
    assert_eq!(document_chunks(3, Some("2")), vec![0, 1]);
    // A count beyond the document is clamped, never an out-of-range index.
    assert_eq!(document_chunks(3, Some("99")), vec![0, 1, 2]);
    // Junk falls back to the production shape instead of sending nothing.
    assert_eq!(document_chunks(3, Some("0")), vec![0, 1, 2]);
    assert_eq!(document_chunks(3, Some("zwei")), vec![0, 1, 2]);
    assert_eq!(document_chunks(0, None), Vec::<usize>::new());
}

/// A probe row for [`DocumentPass`] with only the fields the counters read.
fn probe_scene(draft_ref: &str, summary: Option<&str>) -> DraftScene {
    DraftScene {
        draft_ref: draft_ref.to_owned(),
        summary: summary.map(str::to_owned),
        ..DraftScene::default()
    }
}

/// The criterion the docs assert is per CHUNK, and the aggregate it used to be
/// spelled with cannot express it: two chunks where the first answers two
/// content-bearing rows and the second answers a row with no content tie on
/// `scenes_with_content == chunks_sent`, while the empty chunk stays invisible.
/// `chunks_with_content` is the counter a surplus elsewhere cannot satisfy.
#[test]
fn a_pass_counts_content_per_chunk_not_per_scene() {
    let mut pass = DocumentPass::default();
    let two_with_content = ScriptContext {
        scenes: vec![
            probe_scene("1", Some("Anna am Fenster")),
            probe_scene("1", Some("Anna am Fenster, Fortsetzung")),
        ],
        ..ScriptContext::default()
    };
    let one_without_content = ScriptContext {
        scenes: vec![probe_scene("2", None)],
        ..ScriptContext::default()
    };

    pass.attempt_chunk();
    pass.absorb_chunk("1", "Anna am Fenster", &two_with_content, 10, 20, 1_000);
    pass.attempt_chunk();
    pass.absorb_chunk("2", "Regen, Nacht", &one_without_content, 10, 20, 1_000);

    assert_eq!(pass.chunks_sent, 2);
    assert_eq!(pass.chunks_failed, 0);
    assert_eq!(pass.scenes_with_content, 2);
    assert_eq!(
        pass.scenes_with_content, pass.chunks_sent,
        "the aggregate the criterion used to compare ties here — that is the gap"
    );
    assert_eq!(
        pass.chunks_with_content, 1,
        "chunk 2 answered a row without content and must not count"
    );

    let mut complete = DocumentPass::default();
    complete.attempt_chunk();
    complete.absorb_chunk("1", "Anna am Fenster", &two_with_content, 10, 20, 1_000);
    complete.attempt_chunk();
    complete.absorb_chunk("2", "Regen, Nacht", &two_with_content, 10, 20, 1_000);
    assert_eq!(
        complete.chunks_with_content, complete.chunks_sent,
        "every chunk answered content — the state the probe asks for"
    );
}

/// A failed request is an attempt the aggregate KNEW about (issue #1089 review):
/// the content ratio must divide by the chunks we paid for, not by the ones that
/// happened to answer, or a model losing a chunk per batch reports 100 %.
#[test]
fn a_failed_chunk_is_counted_as_sent_and_as_failed() {
    let mut pass = DocumentPass::default();
    let one_with_content = ScriptContext {
        scenes: vec![probe_scene("1", Some("Anna am Fenster"))],
        ..ScriptContext::default()
    };
    pass.attempt_chunk();
    pass.absorb_chunk("1", "Anna am Fenster", &one_with_content, 10, 20, 1_000);
    // The second attempt answered an error: only the attempt and the failure show.
    pass.attempt_chunk();
    pass.chunks_failed += 1;

    assert_eq!(pass.chunks_sent, 2, "both paid requests appear as sent");
    assert_eq!(pass.chunks_failed, 1);
    assert_eq!(
        percent(pass.chunks_with_content, pass.chunks_sent),
        Some(50),
        "one of two attempts answered content — not one of one"
    );
    assert!(band_gaps(&pass).iter().any(|gap| gap == "chunks_failed=1"));
}

/// The verdict line is the run summary's only verdict (issue #1089 review): it
/// must name the model, its effort and EVERY violated metric, in one shape the
/// workflow can grep — include the inside-the-band case, which prints no gaps.
#[test]
fn a_band_verdict_names_the_model_and_every_gap() {
    let inside = DocumentPass {
        model: "glm-5.3".to_owned(),
        variant: "low".to_owned(),
        ..DocumentPass::default()
    };
    assert_eq!(
        band_verdict(&inside, &band_gaps(&inside)),
        "band verdict model=glm-5.3 effort=low gaps=0 — inside"
    );

    let outside = DocumentPass {
        model: "deepseek-v4.1-flash".to_owned(),
        variant: "low".to_owned(),
        chunks_sent: 40,
        chunks_failed: 2,
        ..DocumentPass::default()
    };
    let gaps = band_gaps(&outside);
    let line = band_verdict(&outside, &gaps);
    assert!(
        line.starts_with("band verdict model=deepseek-v4.1-flash effort=low gaps=2 — "),
        "{line}"
    );
    for gap in &gaps {
        assert!(line.contains(gap.as_str()), "{line} must carry {gap}");
    }
}

#[test]
fn folded_text_matches_core_character_identity_folding() {
    // `character_identity` folds case and collapses whitespace; the chunk must be
    // folded the same way or every multi-line name would count as ungrounded.
    assert_eq!(
        fold_chunk("ANNA  (30,\n Pflegerin)"),
        "anna (30, pflegerin)"
    );
    assert_eq!(character_identity("  Anna "), "anna");
    assert!(fold_chunk("INT. KÜCHE - TAG\nANNA kommt herein.").contains("anna"));
}

/// Every pass below is a ROW OF THE CHECKED-IN MATRIX, copied field for field:
/// a band tested against round numbers proves nothing about the numbers the probe
/// writes. `glm-5.3` on `292.pdf`, `low`, 40 chunks — run 48618473618 (2026-12-10).
fn glm_run_one() -> DocumentPass {
    DocumentPass {
        model: "glm-5.3".to_owned(),
        variant: "low".to_owned(),
        chunks_sent: 40,
        chunks_failed: 0,
        chunks_with_content: 40,
        scenes_returned: 40,
        draft_ref_exact: 39,
        scenes_with_content: 40,
        scenes_without_characters: 9,
        characters_total: 115,
        characters_ungrounded: 2,
        outfits_total: 29,
        outfits_ungrounded_quote: 3,
        outfits_unlisted_character: 3,
        // The matrix row predates the lever-(1) column: the model was never
        // asked for `character_ref`, so the cell is EMPTY, not zero.
        outfits_bound_by_ref: None,
        source_chars: 83_983,
        tokens_in: 148_651,
        tokens_out: 15_987,
        wall_ms: 145_045,
    }
}

/// The SAME model, effort and document one day later — run 48822388215
/// (2026-12-11). Every number that moved, moved: 40 -> 41 rows, 9 -> 13 cast-less
/// scenes, 98 % -> 95 % character grounding.
fn glm_run_two() -> DocumentPass {
    DocumentPass {
        chunks_with_content: 40,
        scenes_returned: 41,
        draft_ref_exact: 40,
        scenes_with_content: 41,
        scenes_without_characters: 13,
        characters_total: 96,
        characters_ungrounded: 4,
        outfits_total: 27,
        outfits_unlisted_character: 1,
        // The matrix row predates the lever-(1) column: the model was never
        // asked for `character_ref`, so the cell is EMPTY, not zero.
        outfits_bound_by_ref: None,
        tokens_out: 15_629,
        wall_ms: 107_000,
        ..glm_run_one()
    }
}

/// The band is not a wish: both shipping pairs are inside it in BOTH measured
/// runs, including the run where `glm-5.3` cast-less rate swung 22 % -> 32 %.
///
/// This is the regression that keeps a future "tightening" honest — a floor raised
/// past these numbers would exclude a model the catalogue ships, and the swing is
/// exactly why `scenes_without_characters` is reported rather than banded.
#[test]
fn both_measured_runs_of_a_shipping_pair_are_inside_the_band() {
    assert_eq!(band_gaps(&glm_run_one()), Vec::<String>::new());
    assert_eq!(band_gaps(&glm_run_two()), Vec::<String>::new());

    // `glm-5.3-flash`, run two: 51 raw rows for 40 chunks (it splits a scene across
    // rows; the merge folds them), 1 cast-less, 0 unlisted, 29 196 output tokens.
    let flash = DocumentPass {
        model: "glm-5.3-flash".to_owned(),
        chunks_with_content: 39,
        scenes_returned: 51,
        draft_ref_exact: 50,
        scenes_with_content: 51,
        scenes_without_characters: 1,
        characters_total: 178,
        characters_ungrounded: 0,
        outfits_total: 21,
        outfits_unlisted_character: 0,
        // The matrix row predates the lever-(1) column: the model was never
        // asked for `character_ref`, so the cell is EMPTY, not zero.
        outfits_bound_by_ref: None,
        tokens_out: 29_196,
        wall_ms: 229_000,
        ..glm_run_one()
    };
    assert_eq!(band_gaps(&flash), Vec::<String>::new());
}

/// The weakest measured pair violates the band on every grounding metric, in both
/// runs — the exact shape the band exists to name (`deepseek-v4.1-flash`, run
/// 48822388215).
#[test]
fn the_weakest_measured_model_is_named_on_every_grounding_metric() {
    let weak = DocumentPass {
        model: "deepseek-v4.1-flash".to_owned(),
        chunks_with_content: 39,
        scenes_returned: 40,
        draft_ref_exact: 37,
        scenes_with_content: 40,
        scenes_without_characters: 15,
        characters_total: 68,
        characters_ungrounded: 7,
        outfits_total: 25,
        outfits_unlisted_character: 9,
        // The matrix row predates the lever-(1) column: the model was never
        // asked for `character_ref`, so the cell is EMPTY, not zero.
        outfits_bound_by_ref: None,
        tokens_out: 82_513,
        wall_ms: 334_000,
        ..glm_run_one()
    };
    let gaps = band_gaps(&weak);
    for expected in [
        "draft_ref_grounding=92% vs floor 95%",
        "character_grounding=89% vs floor 90%",
        "outfits_unlisted_character=36% vs ceiling 15%",
    ] {
        assert!(
            gaps.iter().any(|gap| gap == expected),
            "{expected} missing from {gaps:?}"
        );
    }
}

/// A metric the SECOND run refuted is not silently kept: `scenes_returned` counts
/// raw rows before the merge folds them, so it is not the document's scene count
/// and must not be banded against the chunk count (39 -> 51 rows for the same 40
/// chunks and the same model).
#[test]
fn raw_row_count_is_not_a_band_metric() {
    let over_split = DocumentPass {
        scenes_returned: 51,
        scenes_with_content: 51,
        draft_ref_exact: 50,
        chunks_sent: 40,
        chunks_with_content: 40,
        ..glm_run_one()
    };
    assert_eq!(
        band_gaps(&over_split),
        Vec::<String>::new(),
        "121 % of the chunk count is a folding question, not an acceptance gap"
    );
}

/// A pass with no denominator must not be reported as a GROUNDING gap: "no
/// character was extracted" is not "0 % of the characters were grounded".
#[test]
fn an_empty_answer_is_a_loss_not_a_grounding_gap() {
    let empty = DocumentPass {
        chunks_sent: 1,
        chunks_with_content: 0,
        ..DocumentPass::default()
    };
    let gaps = band_gaps(&empty);
    assert_eq!(
        gaps,
        vec!["chunks_with_content=0% vs floor 95%".to_owned()],
        "the lost chunk is the ONLY gap: 0 of 0 scenes with content is not a violation"
    );
    assert_eq!(percent(0, 0), None);
    assert_eq!(optional(None), "");
}

/// The checked-in matrix is written by the probe, so the row must be exactly one
/// line, in header order, with an empty cell (not a `0`) where the denominator is
/// absent.
#[test]
fn a_matrix_row_is_one_line_in_header_order() {
    let row = MatrixRow {
        run_id: "48618473618".to_owned(),
        measured_at: "2026-12-10T18:45:55Z".to_owned(),
        provider: "neuralwatt".to_owned(),
        document: "292.pdf".to_owned(),
        price_in: parse_nano_per_mtok("1.45"),
        price_out: parse_nano_per_mtok("4.50"),
    };
    let tsv = row.to_tsv(&glm_run_one());
    let cells: Vec<&str> = tsv.split('\t').collect();
    assert_eq!(cells.len(), MATRIX_COLUMNS.len());
    assert_eq!(cells[0], "48618473618");
    assert_eq!(cells[3], "glm-5.3");
    assert_eq!(cells[4], "low");
    assert_eq!(cells[11], "97", "draft_ref_grounding_pct");
    assert_eq!(cells[15], "98", "character_grounding_pct");
    assert_eq!(
        cells[19], "",
        "outfits_bound_by_ref — the row predates the lever-(1) column, and an \
         EMPTY cell is 'not measured', never 0"
    );
    assert_eq!(cells[22], "145", "wall_secs");
    assert_eq!(
        cells[23], "287485",
        "cost_micro_usd — the run that produced the published row"
    );
    assert!(
        !tsv.contains('\n'),
        "a row is one line or the TSV is corrupt"
    );

    // No denominator for the percentages => an EMPTY cell, never a misleading 0.
    let blank = row.to_tsv(&DocumentPass::default());
    let cells: Vec<&str> = blank.split('\t').collect();
    assert_eq!(cells[11], "", "no scene returned means no grounding ratio");
    assert_eq!(
        cells[15], "",
        "no character extracted means no grounding ratio"
    );
    assert_eq!(
        cells[22], "0",
        "zero tokens with a known price is zero cost, not an absent price"
    );
}

/// The header is written once, on the first row, and never repeated on the second
/// — the file this probe appends to IS the checked-in matrix.
#[test]
fn the_matrix_header_is_written_once() -> Result<()> {
    let directory = std::env::temp_dir().join(format!("ai-matrix-{}", Uuid::now_v7()));
    let path = directory.join("ai_model_parity.tsv");
    append_matrix_row(&path, "first\trow")?;
    append_matrix_row(&path, "second\trow")?;
    let body = std::fs::read_to_string(&path)?;
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], MATRIX_COLUMNS.join("\t"));
    assert_eq!(lines[1], "first\trow");
    assert_eq!(lines[2], "second\trow");
    std::fs::remove_dir_all(&directory)?;
    Ok(())
}

/// The checked-in matrix must be the file this probe WRITES, not a table someone
/// typed: same header, same width per row.
///
/// This is the guard that makes "produced by the probe, not hand-written" (issue
/// #1089, AC1) a build-time statement instead of a promise — a column added to
/// `MATRIX_COLUMNS` without re-measuring fails here, and a hand-edited row that
/// lost a cell fails here too.
#[test]
fn the_checked_in_matrix_matches_the_probe_columns() -> Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("config")
        .join("ai_model_parity.tsv");
    let body = std::fs::read_to_string(&path)?;
    let mut data = body
        .lines()
        .filter(|line| !line.trim_start().starts_with('#') && !line.trim().is_empty());
    let header = data
        .next()
        .ok_or_else(|| anyhow!("{} carries no header line", path.display()))?;
    assert_eq!(
        header,
        MATRIX_COLUMNS.join("\t"),
        "the checked-in header must be MATRIX_COLUMNS — re-measure, do not re-type"
    );
    let mut rows = 0;
    for (position, row) in data.enumerate() {
        // A second header is not a measurement: it has the right width, a
        // non-empty `run_id` ("run_id") and a non-empty `model` ("model"), so it
        // passes every other check here. Appending a whole generated artefact to
        // the file is the concrete way that happens.
        assert_ne!(
            row,
            header,
            "row {} is a duplicated header — an appended artefact carries one, and it is not a measurement",
            position + 1
        );
        let cells: Vec<&str> = row.split('\t').collect();
        assert_eq!(
            cells.len(),
            MATRIX_COLUMNS.len(),
            "row {} of the matrix has {} cells, the probe writes {}",
            position + 1,
            cells.len(),
            MATRIX_COLUMNS.len()
        );
        // A row without a run id or a model cannot be attributed, which is the one
        // thing the whole file exists for (AC6: "which model was measured").
        assert!(
            !cells[0].trim().is_empty(),
            "row {} has no run_id",
            position + 1
        );
        assert!(
            !cells[3].trim().is_empty(),
            "row {} has no model",
            position + 1
        );
        rows += 1;
    }
    assert!(rows > 0, "{} carries no measured row", path.display());
    Ok(())
}

// ===========================================================================
// Nightly live vision smoke (issue #974, ADR-041 `D2`/`D5`)
// ===========================================================================
//
// The page-image path had ZERO live coverage: the pre-egress gate, the strict
// JSON schema, the inner format fallback and the per-page billing were pinned
// only by unit tests against wiremock doubles, so a rotated model ID, a retired
// host or an API-contract change surfaced first in a customer's failed schedule
// import.
//
// These tests deliberately do NOT change what the nightly guards: the text pass
// above (`AI_LLM_*`) keeps following production. A nightly whose red verdict
// must answer "is our code correct?" runs the vision call against the most
// STABLE cheapest endpoint (`D1`) and treats the others as advisory signals:
//
// * a REQUIRED provider's failure is red;
// * an ADVISORY provider's failure is exactly one greppable
//   `vision-smoke advisory-degraded provider=… code=…` WARN line;
// * a missing credential is a SKIP + WARN naming the variable — never a silent
//   green;
// * a gate verdict that contradicts `vision_egress_policy_for_config` is always
//   red, because that is our code.
//
// `eurouter` never gets a paid vision call (`D2`): it is a reseller whose value
// is catalogue depth, not availability, so it gets the zero-token
// `GET {base}/key` read instead — the capability the registry already declares.

/// The must-pass canary when `AI_VISION_REQUIRED_PROVIDERS` is unset (`D1`).
///
/// `ovhcloud` / `qwen3-vl-30b-a3b`: a big EU operator on EU-only infrastructure
/// with a 99.5 %-SLA AI-Endpoints product, the cheapest verified VL endpoint
/// (≈ $0.0011 per page), purpose-built for dense tables — and the only one of
/// the three whose `/v1/models` answers WITHOUT credentials, so the catalogue
/// preflight costs nothing.
const DEFAULT_VISION_REQUIRED_PROVIDERS: [&str; 1] = ["ovhcloud"];

/// The advisory second voice when `AI_VISION_ADVISORY_PROVIDERS` is unset.
///
/// A different operator on different infrastructure (Paris). A Scaleway flap
/// must not look like a regression of ours, hence advisory (`D3`).
const DEFAULT_VISION_ADVISORY_PROVIDERS: [&str; 1] = ["scaleway"];

/// The shooting schedule the vision smoke renders. Declared, not discovered: a
/// missing fixture is a red nightly naming what IS there.
const REQUIRED_SCHEDULES: [&str; 1] = ["Drehplan_1.pdf"];

/// 1-based page the smoke renders when `AI_VISION_SMOKE_PAGE` is unset: page 1
/// is the `ROLLEN` legend, page 2 the first real multi-row grid.
const DEFAULT_VISION_SMOKE_PAGE: u32 = 2;

/// Deadline of one zero-token preflight read. Not [`REQUEST_TIMEOUT`]: the read
/// buys no tokens and must fail fast enough to precede the paid step.
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(30);

/// How many characters of a provider error body are echoed — never a credential
/// (the provider's own text only), and never unbounded.
const PROVIDER_BODY_ECHO_CHARS: usize = 200;

/// The ADR marker the pre-egress gate's refusal carries
/// (`OpenAiCompatibleChatClient::chat_vision_constrained`).
///
/// [`local_egress_refusal`] needs it because a `Validation` error alone does NOT
/// prove the gate ran: provider-side validation failures (“invalid LLM
/// response”, “vision LLM JSON did not match …”) are `Validation` too.
const VISION_GATE_MARKER: &str = "ADR-041 D2";

/// Whether `error` is the PRE-EGRESS gate's own refusal rather than a provider
/// failure that merely happened on a non-compliant provider (CodeRabbit review,
/// PR #993).
///
/// A `401`, a timeout or an exhausted quota is NOT evidence that the gate
/// refused the page — the request would first have had to reach the socket. Both
/// this helper and
/// [`nebius_vision_egress_is_refused_in_process_without_attestation`] therefore
/// assert the same two markers the gate writes: the `Validation` variant and the
/// policy/ADR text it names.
fn local_egress_refusal(error: &DomainError) -> bool {
    let message = format!("{error}");
    matches!(error, DomainError::Validation { .. })
        && message.contains("Zero Data Retention")
        && message.contains(VISION_GATE_MARKER)
}

/// The preferred vision model of one provider plus the rate card its cost line
/// is priced with (USD per million tokens).
///
/// Verified **2026-11-25** (issue #974); the figures are the providers' own list
/// prices and match the `ai_model_pricing` `curated_seed` rows. The table lives
/// in the test on purpose: a smoke must not open a DB connection to price one
/// page. The Scaleway figures are its EUR list price (≈ USD at parity), so its
/// `cost_usd` is a trend line, not an invoice. A provider WITHOUT a card still
/// runs (its first curated model) and prints `cost_usd=unknown` — never `0.0`.
struct VisionRateCard {
    model: &'static str,
    usd_in_per_mtok: &'static str,
    usd_out_per_mtok: &'static str,
}

/// Rate cards per curated provider key (see [`VisionRateCard`]).
const VISION_RATE_CARDS: [(&str, VisionRateCard); 2] = [
    (
        "ovhcloud",
        VisionRateCard {
            model: "qwen3-vl-30b-a3b",
            usd_in_per_mtok: "0.15",
            usd_out_per_mtok: "0.58",
        },
    ),
    (
        "scaleway",
        VisionRateCard {
            model: "mistral-small-3.2-24b-instruct-2506",
            usd_in_per_mtok: "0.15",
            usd_out_per_mtok: "0.35",
        },
    ),
];

/// What a failure of one matrix row does to the nightly (`D3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisionSeverity {
    /// Turns the run red.
    Required,
    /// Prints one `vision-smoke advisory-degraded …` WARN line and stays green.
    Advisory,
}

/// One row of the resolved nightly vision matrix.
struct VisionTarget {
    provider: LlmProvider,
    severity: VisionSeverity,
    /// The matrix credential (`AI_VISION_KEY_<PROVIDER>`), `None` when absent —
    /// which is a SKIP + WARN, never a silent pass.
    api_key: Option<String>,
}

/// `AI_VISION_KEY_<PROVIDER>`: upper-cased [`LlmProvider::as_str`], `-` → `_`.
///
/// The convention `AI_IMPORT_USER_AGENT_<PROVIDER>` already established — one
/// naming scheme, so an operator who can spell one can spell the other.
fn vision_key_env(provider: LlmProvider) -> String {
    format!(
        "AI_VISION_KEY_{}",
        provider.as_str().to_ascii_uppercase().replace('-', "_")
    )
}

/// Whether `provider` may NEVER be a row of the live vision matrix (`D2`).
///
/// The rule is enforced here instead of being left to the operator's repository
/// variables, because both exclusions are security/cost decisions rather than
/// taste (`D2`, and the `nebius` note in `D3`):
///
/// * `eurouter` is a reseller fronting many upstreams. Its value is catalogue
///   depth, and it gets the zero-token `GET {base}/key` read — never a paid
///   vision call. A row here would both spend money on the ambiguous oracle the
///   canary was moved away from AND route page images through an account whose
///   ZDR declaration nobody re-verifies;
/// * `nebius` is fail-closed until its account-level `ZDR Mode` is attested, so
///   `vision_egress_policy_for_config(nebius, false)` is deliberately
///   non-compliant. Listing it would turn the smoke into an assertion that the
///   gate MISSES a breach.
///
/// `ollama` is not excluded: it is compliant by construction (zero egress) and
/// has no `AI_VISION_KEY_*` credential, so it skips itself.
fn vision_matrix_excluded(provider: LlmProvider) -> bool {
    matches!(provider, LlmProvider::EURouter | LlmProvider::Nebius)
}

/// Resolve the matrix from `AI_VISION_REQUIRED_PROVIDERS` +
/// `AI_VISION_ADVISORY_PROVIDERS` (comma-separated provider keys).
///
/// Keys go through `infra::ai::resolve_provider`, never a local `match`: the
/// registry stays the single source of truth for keys AND aliases, and a second
/// table is how `ovh`/`ovhcloud` drift starts.
fn vision_targets() -> Result<Vec<VisionTarget>> {
    let required = env_list(
        "AI_VISION_REQUIRED_PROVIDERS",
        &DEFAULT_VISION_REQUIRED_PROVIDERS,
    );
    let advisory = env_list(
        "AI_VISION_ADVISORY_PROVIDERS",
        &DEFAULT_VISION_ADVISORY_PROVIDERS,
    );
    let mut targets: Vec<VisionTarget> = Vec::new();
    for (keys, severity) in [
        (required, VisionSeverity::Required),
        (advisory, VisionSeverity::Advisory),
    ] {
        for key in keys {
            let provider = resolve_provider(key.trim()).ok_or_else(|| {
                anyhow!(
                    "AI_VISION_REQUIRED_PROVIDERS/AI_VISION_ADVISORY_PROVIDERS names an \
                     unknown provider key: {key}"
                )
            })?;
            // A declared-but-forbidden provider is a CONFIGURATION error, not a
            // row to execute: `eurouter` would make a paid vision call the `D2`
            // decision forbids, and an unattested `nebius` row would assert a
            // gate breach. Failing here (before any request) keeps the night
            // free instead of quietly listing a provider the policy excludes.
            if vision_matrix_excluded(provider) {
                return Err(anyhow!(
                    "AI_VISION_REQUIRED_PROVIDERS/AI_VISION_ADVISORY_PROVIDERS names {}, which \
                     is never a vision provider: eurouter gets the zero-token `/key` read (D2) \
                     and nebius stays out of the matrix until its account ZDR is attested",
                    provider.as_str()
                ));
            }
            // Listed under BOTH variables: the stricter verdict wins, otherwise
            // a duplicate row silently downgrades a must-pass check to a warning.
            if let Some(existing) = targets
                .iter_mut()
                .find(|target| target.provider == provider)
            {
                if severity == VisionSeverity::Required {
                    existing.severity = VisionSeverity::Required;
                }
                continue;
            }
            targets.push(VisionTarget {
                api_key: env_non_empty(&vision_key_env(provider)),
                provider,
                severity,
            });
        }
    }
    Ok(targets)
}

/// Whether the nightly DECLARED its vision matrix.
///
/// The preflight needs no credential by design (`D4`), so it cannot use the
/// "skip without a secret" convention of the other live tests — yet it does need
/// a network, and a pull-request run of this binary must stay hermetic. The
/// DECLARATION is the trigger: the nightly workflow always sets both variables,
/// a plain `cargo test` does not.
fn vision_matrix_declared() -> bool {
    env_non_empty("AI_VISION_REQUIRED_PROVIDERS").is_some()
        || env_non_empty("AI_VISION_ADVISORY_PROVIDERS").is_some()
}

/// The rate card of `provider`, when the smoke knows one.
fn vision_rate_card(provider: LlmProvider) -> Option<&'static VisionRateCard> {
    VISION_RATE_CARDS
        .iter()
        .find(|(key, _)| *key == provider.as_str())
        .map(|(_, card)| card)
}

/// The model one page call uses: the card's preferred model, else the
/// provider's first curated one (which then reports `cost_usd=unknown`).
fn vision_model(provider: LlmProvider) -> Result<&'static str> {
    if let Some(card) = vision_rate_card(provider) {
        return Ok(card.model);
    }
    curated_model_ids(provider)
        .first()
        .copied()
        .ok_or_else(|| anyhow!("{} has no curated vision model", provider.as_str()))
}

/// The 1-based page to render, from the raw `AI_VISION_SMOKE_PAGE` value.
///
/// A declared-but-valueless workflow variable arrives as an EMPTY string, so the
/// resolver decides, not `env::var(..).unwrap_or(default)` — the 2026-11-20
/// lesson (see [`probe_document_name`]).
fn vision_smoke_page(raw: Option<String>) -> u32 {
    let Some(value) = non_empty(raw) else {
        return DEFAULT_VISION_SMOKE_PAGE;
    };
    match value.trim().parse::<u32>() {
        Ok(page) if page > 0 => page,
        _ => {
            tracing::warn!(
                value = %value,
                default = DEFAULT_VISION_SMOKE_PAGE,
                "AI_VISION_SMOKE_PAGE is not a positive page number — using the default"
            );
            DEFAULT_VISION_SMOKE_PAGE
        }
    }
}

/// The first [`PROVIDER_BODY_ECHO_CHARS`] characters of a provider body.
fn provider_body_head(body: &str) -> String {
    body.chars().take(PROVIDER_BODY_ECHO_CHARS).collect()
}

/// The requests an attempt already billed BEFORE it failed (issue #970): the
/// production client attaches them to the error and the next attempt seeds its
/// accounting from them, so a smoke that mapped the error to a bare code
/// silently dropped the night's spend for that provider.
struct VisionBilled {
    /// The summed counters of the billed responses, one entry per paid request
    /// in the client's ledger.
    usage: LlmCallUsage,
    /// `None` when the provider has no rate card in this harness — the same
    /// honest absence [`VisionRow::cost_micro_usd`] reports.
    cost_micro_usd: Option<u64>,
}

impl VisionBilled {
    /// `None` when the error carries no usable ledger (no billed response yet,
    /// or an error variant that cannot carry one).
    fn from_error(error: &DomainError, provider: LlmProvider) -> Option<Self> {
        let calls = error.billed_usage()?;
        let usage = LlmCallUsage::total(calls);
        if calls.is_empty() || usage == LlmCallUsage::default() {
            return None;
        }
        Some(Self {
            usage,
            cost_micro_usd: vision_cost_micro_usd(provider, usage),
        })
    }

    /// The `[billed …]` suffix of a failure line, empty when nothing was billed.
    fn note(billed: Option<&Self>) -> String {
        match billed {
            None => String::new(),
            Some(billed) => format!(
                " [already billed in={} out={} cost_usd={}]",
                billed.usage.tokens_in,
                billed.usage.tokens_out,
                cost_label(billed.cost_micro_usd)
            ),
        }
    }
}

/// One failed matrix row, with the severity that decides its verdict.
struct VisionFailure {
    severity: VisionSeverity,
    provider: LlmProvider,
    /// The model that was called, or a short subject (`models`, `key`).
    model: String,
    /// The rendered page, when the failure is about a page call.
    page: Option<u32>,
    /// The registered problem code of the client error, or a `smoke-…` token for
    /// a check this harness owns. Dashed, never dotted: registered codes are
    /// `{context}.{reason}`, so the two shapes cannot be confused in a grep.
    code: &'static str,
    detail: String,
    /// The spend that happened before the failure, when the error carried it.
    billed: Option<VisionBilled>,
}

/// A failed paid page: its code plus the provider's own detail, so a red run
/// names provider, model, page AND code without re-deriving anything.
struct VisionCallFailure {
    code: &'static str,
    detail: String,
    /// The spend the attempt already caused before it failed.
    billed: Option<VisionBilled>,
    /// Whether this failure must be RED whatever the row's declared severity.
    ///
    /// A gate verdict that contradicts the policy is a statement about OUR code,
    /// not about the provider's night, so an advisory row may not downgrade it to
    /// a WARN line.
    policy_contradiction: bool,
}

impl VisionCallFailure {
    /// A plain provider/decoding failure of this row — its severity is the
    /// row's, and nothing was necessarily billed.
    fn provider(code: &'static str, detail: String) -> Self {
        Self {
            code,
            detail,
            billed: None,
            policy_contradiction: false,
        }
    }
}

/// One successful paid page, as reported to the cost trend.
struct VisionRow {
    provider: LlmProvider,
    model: String,
    page: u32,
    tokens_in: u64,
    tokens_out: u64,
    wall_ms: u64,
    rows: usize,
    /// `None` when the model has no rate card: printed `cost_usd=unknown`.
    cost_micro_usd: Option<u64>,
}

/// `cost_usd=<f>` or `cost_usd=unknown` — never `cost_usd=0`, which would read
/// as "free" in a trend.
fn cost_label(micro_usd: Option<u64>) -> String {
    match micro_usd.and_then(|micro| u32::try_from(micro).ok()) {
        Some(micro) => format!("{:.6}", f64::from(micro) / 1_000_000.0),
        None => "unknown".to_owned(),
    }
}

/// What `usage` cost at the provider's rate card; `None` when the card is
/// missing or a price does not parse (printed `cost_usd=unknown`).
fn vision_cost_micro_usd(provider: LlmProvider, usage: LlmCallUsage) -> Option<u64> {
    let card = vision_rate_card(provider)?;
    let price_in = parse_nano_per_mtok(card.usd_in_per_mtok)?;
    let price_out = parse_nano_per_mtok(card.usd_out_per_mtok)?;
    cost_micro_usd(
        usage.tokens_in,
        usage.tokens_out,
        Some(price_in),
        Some(price_out),
    )
}

/// The `page=` field of a failure line (`-` when the failure has no page).
fn vision_page_label(page: Option<u32>) -> String {
    page.map_or_else(|| "-".to_owned(), |page| page.to_string())
}

/// Emit one greppable WARN per ADVISORY failure, then return `Err` naming every
/// REQUIRED one — the whole point of the `D3` split.
fn report_vision_failures(failures: &[VisionFailure]) -> Result<()> {
    for failure in failures
        .iter()
        .filter(|failure| failure.severity == VisionSeverity::Advisory)
    {
        tracing::warn!(
            "vision-smoke advisory-degraded provider={} code={} model={} page={} — {}{}",
            failure.provider.as_str(),
            failure.code,
            failure.model,
            vision_page_label(failure.page),
            failure.detail,
            VisionBilled::note(failure.billed.as_ref())
        );
    }
    let required: Vec<&VisionFailure> = failures
        .iter()
        .filter(|failure| failure.severity == VisionSeverity::Required)
        .collect();
    if required.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = required
        .iter()
        .map(|failure| {
            format!(
                "{} / {} / page {} / {}: {}{}",
                failure.provider.as_str(),
                failure.model,
                vision_page_label(failure.page),
                failure.code,
                failure.detail,
                VisionBilled::note(failure.billed.as_ref())
            )
        })
        .collect();
    Err(anyhow!(
        "{} required vision provider check(s) FAILED:\n- {}",
        required.len(),
        lines.join("\n- ")
    ))
}

/// Whether a provider's `/models` catalogue answers WITHOUT a credential.
///
/// Only OVHcloud's does (verified 2026-11-25, and again 2026-11-26 against the
/// live endpoint: 33 models). That is the whole free-preflight argument, so the
/// anonymous read is used *even when a key exists*: attaching a credential turns
/// the same request into a `401` on a token that is not allowed to perform the
/// AI-Endpoints actions on the tenant — a red "catalogue unreachable" for what
/// is really a credential question the PAID step already answers, with the
/// provider's own code.
fn catalogue_reads_anonymously(provider: LlmProvider) -> bool {
    provider == LlmProvider::Ovhcloud
}

/// `GET {base}/models` on the CURATED base URL, with an OPTIONAL credential.
///
/// Curated, never user-supplied (ADR-024 SSRF policy), and through the same
/// transport policy as every hosted provider call (`build_hosted_client`:
/// HTTPS-only, same-origin redirects, DNS pinning, no proxy). Zero tokens and
/// zero money, which is what makes the catalogue guard free (`D4`).
async fn fetch_catalogue_ids(provider: LlmProvider, key: Option<&str>) -> Result<Vec<String>> {
    let base = CuratedProviderUrls::base_url(provider);
    let url = reqwest::Url::parse(base)
        .with_context(|| format!("invalid curated base URL for {}: {base}", provider.as_str()))?;
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("curated base URL for {} has no host", provider.as_str()))?;
    let http = infra::ai::transport::build_hosted_client(host, PREFLIGHT_TIMEOUT)
        .await
        .map_err(|violation| {
            anyhow!(
                "the transport policy refused the {} catalogue read: {violation}",
                provider.as_str()
            )
        })?;
    let mut request = http.get(format!("{base}/models"));
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .with_context(|| format!("{} catalogue GET failed", provider.as_str()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .with_context(|| format!("{} catalogue body could not be read", provider.as_str()))?;
    if !status.is_success() {
        return Err(anyhow!(
            "{} answered {status} for GET {{curated base}}/models: {}",
            provider.as_str(),
            provider_body_head(&body)
        ));
    }
    let payload: serde_json::Value = serde_json::from_str(&body)
        .with_context(|| format!("{} catalogue body was not JSON", provider.as_str()))?;
    Ok(payload
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|rows| {
            rows.iter()
                .filter_map(|row| row.get("id").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect()
        }))
}

/// Zero-token preflight (`D4`): the curated catalogue IDs of every matrix
/// provider, plus the EURouter `/key` reachability read.
///
/// Runs BEFORE the paid step and even when the key secret is absent, so a
/// rotated catalogue is reported without spending anything. Fails only for the
/// REQUIRED list; an advisory provider degrades to a WARN.
#[tokio::test]
async fn vision_smoke_catalog_preflight() -> Result<()> {
    init_logging();
    if !vision_matrix_declared() {
        tracing::warn!(
            "AI_VISION_REQUIRED_PROVIDERS/AI_VISION_ADVISORY_PROVIDERS not declared — the \
             vision catalogue preflight SKIPPED (asserted nothing)"
        );
        return Ok(());
    }
    let targets = vision_targets()?;
    tracing::info!(
        targets = targets.len(),
        page = vision_smoke_page(env::var("AI_VISION_SMOKE_PAGE").ok()),
        "vision-smoke preflight plan (zero tokens: catalogue reads only)"
    );
    let mut failures: Vec<VisionFailure> = Vec::new();
    for target in &targets {
        let key_variable = vision_key_env(target.provider);
        let anonymous = catalogue_reads_anonymously(target.provider);
        if !anonymous && target.api_key.is_none() {
            tracing::warn!(
                "{key_variable} not configured — the {} vision catalogue check for {} SKIPPED (asserted nothing)",
                match target.severity {
                    VisionSeverity::Required => "required",
                    VisionSeverity::Advisory => "advisory",
                },
                target.provider.as_str()
            );
            continue;
        }
        let catalogue_key = if anonymous {
            None
        } else {
            target.api_key.as_deref()
        };
        match fetch_catalogue_ids(target.provider, catalogue_key).await {
            Ok(live) => {
                let curated = curated_model_ids(target.provider);
                let missing: Vec<&str> = curated
                    .iter()
                    .copied()
                    .filter(|id| !live.iter().any(|live_id| live_id == id))
                    .collect();
                if missing.is_empty() {
                    tracing::info!(
                        "vision-smoke preflight provider={} live_models={} curated={} status=ok",
                        target.provider.as_str(),
                        live.len(),
                        curated.len()
                    );
                } else {
                    // Catalogue rotation: reported BEFORE any paid call.
                    failures.push(VisionFailure {
                        severity: target.severity,
                        provider: target.provider,
                        model: "models".to_owned(),
                        page: None,
                        code: "smoke-catalogue-rotated",
                        detail: format!(
                            "curated model ID(s) missing from the live catalogue: {} — rotate \
                             `curated_model_ids` (and VISION_RATE_CARDS) before the next paid run",
                            missing.join(", ")
                        ),
                        billed: None,
                    });
                }
            }
            Err(error) => failures.push(VisionFailure {
                severity: target.severity,
                provider: target.provider,
                model: "models".to_owned(),
                page: None,
                code: "smoke-catalogue-unreachable",
                detail: format!("{error:#}"),
                billed: None,
            }),
        }
    }

    // `D2`: EURouter is a reseller (many upstreams, 164 models / 67
    // vision-capable on 2026-11-25) whose value is catalogue depth, not
    // availability. Its free authenticated `GET {base}/key` IS the canary, and
    // the production `KeyEndpointAccountProbe` — the same adapter the health read
    // uses — measures it. Never a paid vision call.
    match env_non_empty("AI_VISION_KEY_EUROUTER") {
        None => tracing::warn!(
            "AI_VISION_KEY_EUROUTER not configured — the EURouter /key preflight SKIPPED \
             (asserted nothing)"
        ),
        Some(key) => {
            let probe = KeyEndpointAccountProbe::new();
            let user = UserId::from_sub("vision-smoke");
            let snapshot = probe
                .probe_account(AccountProbeRequest {
                    user_id: &user,
                    provider: LlmProvider::EURouter,
                    // Not secret material: the cache identity the probe takes, and
                    // this caller has no vault reference at all.
                    vault_key_id: "vision-smoke",
                    key: Some(&key),
                })
                .await;
            match snapshot.status {
                AccountProbeStatus::Usable => tracing::info!(
                    "vision-smoke preflight provider=eurouter endpoint=key status={} cost_usd=0.000000",
                    snapshot.status.as_str()
                ),
                // The credential was REFUSED (401/402/403 or an exhausted
                // balance): actionable, and red — the deployment's own secret.
                AccountProbeStatus::NotUsable => failures.push(VisionFailure {
                    severity: VisionSeverity::Required,
                    provider: LlmProvider::EURouter,
                    model: "key".to_owned(),
                    page: None,
                    code: "smoke-eurouter-key-refused",
                    detail: "GET {curated base}/key refused the credential (401/402/403 or an \
                             exhausted balance) — rotate AI_VISION_KEY_EUROUTER (or AI_LLM_API_KEY \
                             when it is the fallback)"
                        .to_owned(),
                    billed: None,
                }),
                // A timeout/transport failure is the reseller having a bad night,
                // not a regression of ours (`D1`): one WARN, never red.
                AccountProbeStatus::Unknown => tracing::warn!(
                    "vision-smoke preflight provider=eurouter endpoint=key status=unknown — the \
                     endpoint did not answer; an unreachable reseller is not a regression of ours"
                ),
            }
        }
    }
    report_vision_failures(&failures)
}

/// Whether the decoded page was cut off at the provider's output ceiling.
///
/// The decision is made on the TERMINAL `finish_reason`, never on summed output
/// (CodeRabbit review, PR #993): the ledger sums every billed request of the
/// attempt, so a truncated first request plus a complete retry can reach
/// `max_tokens` while the answer that was decoded is whole.
///
/// `finish_reason == None` (a provider that reports no terminal status) is only
/// decidable for a single billed request — then the sum IS that response's own
/// output. With a retry in the ledger the sum cannot be attributed to any one
/// response, and a guess would be a false red.
fn page_was_truncated(
    finish_reason: Option<&str>,
    billed_calls: usize,
    tokens_out: u64,
    max_tokens: u32,
) -> bool {
    match finish_reason {
        Some(reason) => reason == "length",
        None => billed_calls == 1 && tokens_out >= u64::from(max_tokens),
    }
}

/// One real page through the production vision path, measured.
///
/// The gate verdict is asserted FIRST: for a provider whose policy is not
/// compliant without an attestation, a SUCCESSFUL call is a failure of this
/// harness ("gate admitted an unattested account"), and a refusal is the
/// declared behaviour — never "fixed" by setting the attestation in CI. Only a
/// refusal the gate itself produced counts as that declared behaviour: a
/// provider error is no proof that the request was stopped locally.
async fn vision_smoke_call(
    target: &VisionTarget,
    api_key: &str,
    model: &str,
    prompt: &str,
    user_context: &str,
    page: LlmVisionPageInput,
    max_tokens: u32,
) -> Result<VisionRow, VisionCallFailure> {
    let provider = target.provider;
    let page_number = page.page_number;
    let expected_to_egress =
        vision_egress_compliant(vision_egress_policy_for_config(provider, false));
    let client = OpenAiCompatibleChatClient::new(provider, api_key.to_owned(), REQUEST_TIMEOUT)
        .await
        .map_err(|error| VisionCallFailure {
            code: error.code().code,
            detail: format!("{error}"),
            billed: None,
            policy_contradiction: false,
        })?;
    let request = LlmVisionRequest {
        provider,
        model: model.to_owned(),
        prompt: prompt.to_owned(),
        user_context: user_context.to_owned(),
        page,
        max_tokens,
        // The production page path sends `None` (the client then uses its strict
        // `SchedulePageExtraction` schema) and no `reasoning_effort` unless the
        // AI config sets one.
        response_schema: None,
        reasoning_effort: None,
        // No attestation: the smoke must exercise the FAIL-CLOSED default, which
        // is what a fresh deployment runs.
        zdr_attested: false,
    };
    let started = std::time::Instant::now();
    let outcome = client.chat_vision_constrained(&request).await;
    let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if !expected_to_egress {
        // `D2`: the declared behaviour is a LOCAL refusal, so only a refusal the
        // gate itself produced proves anything. Both other arms are statements
        // about OUR code and stay RED whatever the row's severity:
        //
        // * a SUCCESS means the gate regressed and page images left the process;
        // * a provider/transport failure means the request was NOT stopped before
        //   the socket, so "refused as declared" would be a false comfort — a
        //   `401` or a timeout is not evidence that the gate ran.
        return Err(match outcome {
            Ok(success) => VisionCallFailure {
                code: "smoke-gate-regressed",
                detail: format!(
                    "a vision call to {} SUCCEEDED although `vision_egress_policy_for_config` \
                     is not compliant for it — the ADR-041 D2 gate regressed and page images \
                     left the process",
                    provider.as_str()
                ),
                billed: Some(VisionBilled {
                    cost_micro_usd: vision_cost_micro_usd(provider, success.usage()),
                    usage: success.usage(),
                }),
                policy_contradiction: true,
            },
            Err(error) if local_egress_refusal(&error) => VisionCallFailure {
                code: error.code().code,
                detail: format!(
                    "refused as declared ({} is not compliant without an attestation) — do not \
                     list it as a vision provider: {error}",
                    provider.as_str()
                ),
                billed: VisionBilled::from_error(&error, provider),
                policy_contradiction: false,
            },
            Err(error) => VisionCallFailure {
                code: "smoke-gate-not-enforced",
                detail: format!(
                    "the pre-egress gate produced no refusal for {}, a provider whose policy is \
                     not compliant without an attestation: the call failed on its own ({error}), \
                     so the page may have left the process — check the ADR-041 D2 gate before \
                     trusting this row",
                    provider.as_str()
                ),
                billed: VisionBilled::from_error(&error, provider),
                policy_contradiction: true,
            },
        });
    }
    let outcome = outcome.map_err(|error| VisionCallFailure {
        code: error.code().code,
        detail: format!("{error}"),
        billed: VisionBilled::from_error(&error, provider),
        policy_contradiction: false,
    })?;
    let usage = outcome.usage();
    if usage.tokens_in == 0 || usage.tokens_out == 0 {
        return Err(VisionCallFailure::provider(
            "smoke-zero-usage",
            format!(
                "the provider reported in={} out={} tokens — a billed page with no measured \
                 usage cannot be trended",
                usage.tokens_in, usage.tokens_out
            ),
        ));
    }
    if outcome.output.rows.is_empty() {
        return Err(VisionCallFailure::provider(
            "smoke-no-rows",
            format!(
                "the decoded SchedulePageExtraction carried 0 rows ({} legend entries)",
                outcome.output.legend_entries.len()
            ),
        ));
    }
    // Truncation is a property of the TERMINAL response, not of the summed
    // counters: `usage()` adds every billed request of the attempt, so a first
    // request that spends its whole output ceiling followed by a retry that
    // returns a complete page reaches `max_tokens` in the SUM while the answer
    // that was decoded is whole. (CodeRabbit review, PR #993.)
    let truncated = page_was_truncated(
        outcome.finish_reason(),
        outcome.calls().len(),
        usage.tokens_out,
        max_tokens,
    );
    if truncated {
        return Err(VisionCallFailure::provider(
            "smoke-truncated",
            format!(
                "the decoded page stopped at the {max_tokens} output-token ceiling \
                 (finish_reason={}): the page was cut off (billed in={} out={} over {} \
                 request(s))",
                outcome.finish_reason().unwrap_or("unreported"),
                usage.tokens_in,
                usage.tokens_out,
                outcome.calls().len()
            ),
        ));
    }
    let cost_micro_usd = vision_cost_micro_usd(provider, usage);
    Ok(VisionRow {
        provider,
        model: model.to_owned(),
        page: page_number,
        tokens_in: usage.tokens_in,
        tokens_out: usage.tokens_out,
        wall_ms,
        rows: outcome.output.rows.len(),
        cost_micro_usd,
    })
}

/// The paid half: one real page of the schedule fixture, through the production
/// `DocumentStructureExtractor` → `LlmVisionRequest` →
/// `chat_vision_constrained` path, for every matrix provider that has a key.
///
/// One page, not the document: a night's job is to prove the PATH works against
/// a live endpoint. A required failure is red and names provider, model, page
/// and code; an advisory one is a single WARN line.
#[tokio::test]
async fn vision_smoke_reads_a_schedule_page() -> Result<()> {
    init_logging();
    let targets = vision_targets()?;
    let page_number = vision_smoke_page(env::var("AI_VISION_SMOKE_PAGE").ok());
    let mut failures: Vec<VisionFailure> = Vec::new();
    // Report the matrix up front: which providers WILL be exercised, and which
    // have no credential (the workflow echoes the same, from the step's side).
    let mut exercised: Vec<&VisionTarget> = Vec::new();
    for target in &targets {
        if target.api_key.is_some() {
            exercised.push(target);
        } else {
            tracing::warn!(
                "{} not configured — the {} vision smoke for {} SKIPPED (asserted nothing)",
                vision_key_env(target.provider),
                match target.severity {
                    VisionSeverity::Required => "required",
                    VisionSeverity::Advisory => "advisory",
                },
                target.provider.as_str()
            );
        }
    }
    if exercised.is_empty() {
        tracing::warn!(
            "no AI_VISION_KEY_* credential configured — the live vision smoke SKIPPED (asserted \
             nothing)"
        );
        return Ok(());
    }
    let Some(gdrive) = live_gdrive()? else {
        tracing::warn!(
            "GDRIVE_CLIENT_ID not configured — the live vision smoke SKIPPED (asserted nothing)"
        );
        return Ok(());
    };

    let bounds = AiImportBounds::default();
    let extractor = ConfiguredDocumentExtractor::from_parser(DocumentParser::PdfInspector, &bounds)
        .context("building the production document extractor")?;
    let source = gdrive_source(&gdrive, bounds.max_document_bytes).await?;
    let documents = source
        .list_documents()
        .await
        .context("listing the GDrive fixture folder")?;
    let name = REQUIRED_SCHEDULES[0];
    let document_handle = documents
        .iter()
        .find(|document| document.name == name)
        .ok_or_else(|| {
            let available: Vec<&str> = documents
                .iter()
                .map(|document| document.name.as_str())
                .collect();
            anyhow!("{name} not present in GDRIVE_ROOT; available documents: {available:?}")
        })?;
    let bytes = source
        .load(&document_handle.handle)
        .await
        .with_context(|| format!("could not load {name} from GDrive"))?;
    // The production IR, the production renderer, the production DPI.
    let document = extractor
        .extract(&bytes, ExtractionOptions::default())
        .await
        .with_context(|| {
            format!(
                "the production spatial extractor could not read {name} ({} bytes)",
                bytes.len()
            )
        })?;
    let page_count = u32::try_from(document.page_count()).unwrap_or(u32::MAX);
    let page = document.page(page_number).ok_or_else(|| {
        anyhow!("{name} has {page_count} pages, so page {page_number} does not exist")
    })?;
    let rendered = extractor
        .render_page(
            &bytes,
            page_number,
            RenderOptions::new(DEFAULT_TARGET_DPI, DEFAULT_MAX_RENDER_BYTES),
        )
        .await
        .with_context(|| format!("rendering page {page_number} of {name} to PNG failed"))?;
    // The production user-context shape: carry-over (empty for a single page)
    // plus the page's spatial text hint, exactly as `extract_pdf_pages` sends it.
    let mut user_context =
        render_schedule_carry_over_context(&ScheduleCarryOver::default(), page_number, page_count);
    if let Some(hint) = render_schedule_page_spatial_hint(page) {
        user_context.push_str("\n<spatial-text-hint>\n");
        user_context.push_str(&hint);
        user_context.push_str("\n</spatial-text-hint>");
    }
    let prompt =
        default_prompt(DocumentKind::Schedule).context("production schedule page prompt")?;
    tracing::info!(
        document = %name,
        page = page_number,
        page_count,
        png_bytes = rendered.png_bytes.len(),
        context_chars = user_context.chars().count(),
        "vision-smoke page rendered through the production extractor"
    );

    let max_tokens = bounds.max_tokens_per_req;
    for target in exercised {
        let Some(api_key) = target.api_key.clone() else {
            continue;
        };
        let model = match vision_model(target.provider) {
            Ok(model) => model,
            Err(error) => {
                failures.push(VisionFailure {
                    severity: target.severity,
                    provider: target.provider,
                    model: "-".to_owned(),
                    page: Some(page_number),
                    code: "smoke-no-curated-model",
                    detail: format!("{error:#}"),
                    billed: None,
                });
                continue;
            }
        };
        // One owned page per provider and a fresh clone for the next: the request
        // consumes its image (ADR-041 `D1` keeps no copy) and `Arc` is banned
        // here, so a 2-provider matrix copies ≈ 200 KiB once.
        let page_input = LlmVisionPageInput {
            page_number,
            png_bytes: rendered.png_bytes.clone(),
            spatial_text_hint: None,
        };
        match vision_smoke_call(
            target,
            &api_key,
            model,
            &prompt,
            &user_context,
            page_input,
            max_tokens,
        )
        .await
        {
            Ok(row) => tracing::info!(
                "vision-smoke provider={} model={} page={} in={} out={} ms={} cost_usd={} rows={}",
                row.provider.as_str(),
                row.model,
                row.page,
                row.tokens_in,
                row.tokens_out,
                row.wall_ms,
                cost_label(row.cost_micro_usd),
                row.rows
            ),
            Err(failure) => failures.push(VisionFailure {
                // A policy contradiction is about OUR gate, so it is RED even on
                // an advisory row: an advisory provider that gets a page through
                // a regressed gate (or is not refused locally at all) is a
                // finding about the code, not about the provider's night.
                severity: if failure.policy_contradiction {
                    VisionSeverity::Required
                } else {
                    target.severity
                },
                provider: target.provider,
                model: model.to_owned(),
                page: Some(page_number),
                code: failure.code,
                detail: failure.detail,
                billed: failure.billed,
            }),
        }
    }
    report_vision_failures(&failures)
}

/// The unattested-account regression, caught in process (`D3`, rule 7).
///
/// `nebius` is deliberately listed NOWHERE in the vision matrix: its ZDR is an
/// account switch, so `vision_egress_policy_for_config(nebius, false)` is
/// non-compliant and the gate must refuse the page BEFORE any base64 encoding or
/// socket. `with_http` keeps this hermetic (`new` would resolve and pin the
/// host), and the gate runs first, so the injected client never sends anything.
#[tokio::test]
async fn nebius_vision_egress_is_refused_in_process_without_attestation() -> Result<()> {
    assert!(
        !vision_egress_compliant(vision_egress_policy_for_config(LlmProvider::Nebius, false)),
        "nebius must stay fail-closed without an attestation"
    );
    let client = OpenAiCompatibleChatClient::with_http(
        reqwest::Client::new(),
        LlmProvider::Nebius,
        "in-process-only-key".to_owned(),
        REQUEST_TIMEOUT,
    )?;
    let error = client
        .chat_vision_constrained(&LlmVisionRequest {
            provider: LlmProvider::Nebius,
            model: vision_model(LlmProvider::Nebius)?.to_owned(),
            prompt: "unused".to_owned(),
            user_context: "unused".to_owned(),
            page: LlmVisionPageInput {
                page_number: 1,
                // Never encoded: the gate rejects before the data URI is built.
                png_bytes: vec![0x89, b'P', b'N', b'G'],
                spatial_text_hint: None,
            },
            max_tokens: 64,
            response_schema: None,
            reasoning_effort: None,
            zdr_attested: false,
        })
        .await
        .err()
        .ok_or_else(|| {
            anyhow!(
                "the pre-egress gate admitted an UNATTESTED nebius page — the ADR-041 D2 gate \
                 regressed"
            )
        })?;
    assert!(
        matches!(error, DomainError::Validation { .. }),
        "the gate must refuse with a validation error, got {error:?}"
    );
    assert!(
        format!("{error}").contains("Zero Data Retention"),
        "the refusal must name the policy it enforced, got {error}"
    );
    // The SAME predicate `vision_smoke_call` uses to accept a refusal as the
    // declared behaviour (`D3`): a provider error must never be read as proof
    // that the gate refused, so both sites share one rule.
    assert!(
        local_egress_refusal(&error),
        "the refusal must be recognisable as the GATE's own, got {error}"
    );
    Ok(())
}

/// A gate contradiction is a statement about our code, so it may not be
/// downgraded by an advisory row — and a provider failure is not a refusal.
#[test]
fn a_gate_contradiction_is_distinguishable_from_a_provider_failure() {
    let gate = DomainError::validation(
        "provider Nebius does not declare Zero Data Retention, no training on inputs, and EU \
         data residency (or is missing the AI config's ZDR attestation); multimodal page-image \
         egress is refused (ADR-041 D2)",
    );
    assert!(
        local_egress_refusal(&gate),
        "the gate's own refusal must be recognised"
    );
    // A provider failure carries no gate marker: a `401`, a timeout or an
    // exhausted quota proves nothing about the gate having run.
    for provider_side in [
        DomainError::validation("invalid LLM response: expected value at line 1 column 1"),
        DomainError::service_unavailable("vision provider answered 503"),
        DomainError::service_unavailable("llm provider request timed out"),
    ] {
        assert!(
            !local_egress_refusal(&provider_side),
            "{provider_side} is a provider failure, not a gate refusal"
        );
    }
    // An advisory row keeps its severity for an ordinary provider failure, and a
    // policy contradiction is escalated to REQUIRED.
    let contradiction = VisionCallFailure {
        code: "smoke-gate-regressed",
        detail: "gate regressed".to_owned(),
        billed: None,
        policy_contradiction: true,
    };
    let escalated = if contradiction.policy_contradiction {
        VisionSeverity::Required
    } else {
        VisionSeverity::Advisory
    };
    assert_eq!(escalated, VisionSeverity::Required);
    assert!(
        !VisionCallFailure::provider("smoke-no-rows", "0 rows".to_owned()).policy_contradiction,
        "an ordinary failure must stay non-blocking on an advisory row"
    );
}

/// The capability registry, not this harness, is what makes `eurouter`'s
/// `/key` the right preflight (`D2`) — pinned here so a capability change cannot
/// silently turn the free read into a paid one.
#[test]
fn the_eurouter_preflight_reads_the_zero_token_key_endpoint() {
    assert_eq!(
        probe_capability(LlmProvider::EURouter),
        ProbeCapability::KeyEndpoint
    );
    assert_eq!(
        infra::ai::provider_probe::key_probe_url(LlmProvider::EURouter),
        "https://api.eurouter.ai/api/v1/key",
        "the /key read must stay on the curated base URL"
    );
}

/// Proven by the first recorded nightly (2026-11-26): with a credential attached,
/// OVHcloud's catalogue answered `401 "Your token is not allowed to perform the
/// required actions on any tenant"` — the anonymous read is what the free
/// preflight is built on, so it must not be conditional on a key being absent.
#[test]
fn the_ovhcloud_catalogue_is_read_without_a_credential() {
    assert!(catalogue_reads_anonymously(LlmProvider::Ovhcloud));
    assert!(!catalogue_reads_anonymously(LlmProvider::Scaleway));
    assert!(!catalogue_reads_anonymously(LlmProvider::Nebius));
    assert!(!catalogue_reads_anonymously(LlmProvider::EURouter));
}

/// `D2`/`D3`: the two providers that are declared OUT of the matrix stay out even
/// when an operator's repository variable names them, because both exclusions
/// are security/cost decisions rather than taste.
#[test]
fn the_vision_matrix_excludes_eurouter_and_nebius() {
    assert!(vision_matrix_excluded(LlmProvider::EURouter));
    assert!(vision_matrix_excluded(LlmProvider::Nebius));
    assert!(!vision_matrix_excluded(LlmProvider::Ovhcloud));
    assert!(!vision_matrix_excluded(LlmProvider::Scaleway));
    // Local, zero egress, and without an `AI_VISION_KEY_*` credential: it skips
    // itself instead of being an excluded row.
    assert!(!vision_matrix_excluded(LlmProvider::Ollama));
    // The defaults must never trip the exclusion at boot of the nightly.
    for key in DEFAULT_VISION_REQUIRED_PROVIDERS
        .iter()
        .chain(DEFAULT_VISION_ADVISORY_PROVIDERS.iter())
    {
        let provider = resolve_provider(key);
        assert!(
            provider.is_some(),
            "{key} is a default vision provider and must resolve"
        );
        let Some(provider) = provider else {
            continue;
        };
        assert!(
            !vision_matrix_excluded(provider),
            "{key} is a default vision provider and must stay inside the matrix"
        );
    }
}

/// Truncation is decided by the TERMINAL `finish_reason`, not by summed output
/// (CodeRabbit review, PR #993): the regression it prevents is a truncated first
/// request plus a complete retry, which sums to the output ceiling while the page
/// that was decoded is whole.
#[test]
fn truncation_follows_the_terminal_finish_reason_not_the_summed_output() {
    // The finding: 8 192 summed output tokens over two billed requests, terminal
    // status `stop` — the page is complete and must NOT be called truncated.
    assert!(!page_was_truncated(Some("stop"), 2, 8_192, 8_192));
    // The same sum with a single request is attributable, so the ceiling stands.
    assert!(page_was_truncated(None, 1, 8_192, 8_192));
    // A terminal `length` is the truncation, whatever the sum says.
    assert!(page_was_truncated(Some("length"), 1, 100, 8_192));
    assert!(page_was_truncated(Some("length"), 3, 9_000, 8_192));
    // Another terminal status on a single request is not truncation.
    assert!(!page_was_truncated(Some("stop"), 1, 100, 8_192));
    // No terminal status after a retry: undecidable, so never a false red.
    assert!(!page_was_truncated(None, 2, 20_000, 8_192));
}

#[test]
fn vision_key_env_follows_the_user_agent_convention() {
    assert_eq!(
        vision_key_env(LlmProvider::Ovhcloud),
        "AI_VISION_KEY_OVHCLOUD"
    );
    assert_eq!(
        vision_key_env(LlmProvider::Scaleway),
        "AI_VISION_KEY_SCALEWAY"
    );
    assert_eq!(
        vision_key_env(LlmProvider::EURouter),
        "AI_VISION_KEY_EUROUTER"
    );
    // The `-` → `_` branch the convention exists for.
    assert_eq!(
        vision_key_env(LlmProvider::OpenCodeGo),
        "AI_VISION_KEY_OPENCODE_GO"
    );
}

#[test]
fn the_vision_page_falls_back_only_without_a_positive_number() {
    assert_eq!(vision_smoke_page(None), DEFAULT_VISION_SMOKE_PAGE);
    assert_eq!(
        vision_smoke_page(Some(String::new())),
        DEFAULT_VISION_SMOKE_PAGE,
        "an undefined workflow `vars` entry arrives as an empty string"
    );
    assert_eq!(
        vision_smoke_page(Some("  ".to_owned())),
        DEFAULT_VISION_SMOKE_PAGE
    );
    assert_eq!(vision_smoke_page(Some("3".to_owned())), 3);
    assert_eq!(vision_smoke_page(Some(" 4 ".to_owned())), 4);
    assert_eq!(
        vision_smoke_page(Some("0".to_owned())),
        DEFAULT_VISION_SMOKE_PAGE
    );
    assert_eq!(
        vision_smoke_page(Some("zwei".to_owned())),
        DEFAULT_VISION_SMOKE_PAGE
    );
}

/// The drift guard: the canary's model must stay a CURATED model of its
/// provider (a rotated catalogue entry would otherwise leave the smoke pointing
/// at an ID the provider no longer serves) and its prices must stay parsable, so
/// the cost line never degrades to `unknown` for a carded provider.
#[test]
fn vision_defaults_resolve_to_priced_curated_providers() {
    for key in DEFAULT_VISION_REQUIRED_PROVIDERS
        .iter()
        .chain(DEFAULT_VISION_ADVISORY_PROVIDERS.iter())
    {
        let provider = resolve_provider(key);
        assert!(
            provider.is_some(),
            "{key} must resolve through the provider registry"
        );
        let Some(provider) = provider else {
            continue;
        };
        assert!(
            vision_rate_card(provider).is_some(),
            "{key} is a default vision provider and needs a rate card"
        );
    }
    for (key, card) in VISION_RATE_CARDS {
        let provider = resolve_provider(key);
        assert!(
            provider.is_some(),
            "{key} must be a registered provider key"
        );
        let Some(provider) = provider else {
            continue;
        };
        assert!(
            curated_model_ids(provider).contains(&card.model),
            "{} / {} must stay in `curated_model_ids`",
            key,
            card.model
        );
        assert_eq!(
            vision_model(provider).ok(),
            Some(card.model),
            "the card's model must be the one the smoke calls"
        );
        assert!(
            parse_nano_per_mtok(card.usd_in_per_mtok).is_some(),
            "{key} input price must be a USD-per-million decimal"
        );
        assert!(
            parse_nano_per_mtok(card.usd_out_per_mtok).is_some(),
            "{key} output price must be a USD-per-million decimal"
        );
    }
}

/// An unpriced model must print `cost_usd=unknown`, never a zero that reads as
/// "free" — and a priced one must print dollars, not micro-dollars.
#[test]
fn the_cost_label_never_reports_a_zero_for_an_unpriced_page() {
    assert_eq!(cost_label(None), "unknown");
    // 1 117 µUSD: the measured glm-5.3-flash row of 2026-11-20.
    assert_eq!(cost_label(Some(1_117)), "0.001117");
    assert_eq!(cost_label(Some(0)), "0.000000");
}
