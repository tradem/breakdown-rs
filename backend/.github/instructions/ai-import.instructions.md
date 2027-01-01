---
description: AI import - configuration, concurrency permits, payload storage, GC and restart recovery.
applyTo:
  - "crates/*/src/ai/**"
  - "crates/integration-tests/tests/ai*"
  - "config/default_ai_prompts.toml"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3 (neuralwatt) -->
<!-- Co-authored-by: space-bunny-free (opencode-go) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# AI import (`add-ai-script-and-schedule-import`)

#### AI import (`add-ai-script-and-schedule-import`)

- `AI_IMPORT_ENABLED` – enable AI import routes/workers (default: `false`; accepted values: `true`, `1`, `yes`).
- `AI_IMPORT_MAX_CHUNKS_PER_SCRIPT` – maximum script scene chunks per job (default: `128`; bounded to `1..=10000`).
- `AI_IMPORT_MAX_TOKENS_PER_REQ` – maximum output tokens per LLM request (default: `8192`; bounded to `1..=1000000`).
- `AI_IMPORT_MAX_CONCURRENT_JOBS_GLOBAL` – global in-flight job ceiling (default: `16`).
- `AI_IMPORT_MAX_CONCURRENT_JOBS_PER_USER` – per-user in-flight job ceiling (default: `2`).
- `AI_IMPORT_MAX_DOCUMENT_BYTES` – maximum source document size (default: `20971520`).
- `AI_IMPORT_REQUEST_TIMEOUT_SECS` – provider request timeout (default: `120`).
- `AI_IMPORT_MAX_RETRIES` – **job-level** retries before dead-lettering (default: `5`).
- `AI_IMPORT_MAX_ATTEMPT_RETRIES` – **in-attempt** retries of one chunk's provider call (default: `2`, bounded `0..=10`). Since issue #871 this is a *second* knob: one knob allowed `5 × 5 = 25` paid calls for a single chunk before anything surfaced, each holding a concurrency permit for up to `AI_IMPORT_REQUEST_TIMEOUT_SECS`. `1 + 2 = 3` attempts per chunk is enough to tell a blip from an outage. The analytic worst case of one attempt across **both** nested layers is `(1 + max_attempt_retries) × (1 + inner_retries) × request_timeout_secs + max_attempt_retries × max(30 s, MAX_IN_ATTEMPT_HINT_SECS)` = **22 min** hosted (`inner = 2`) / **28 min** Ollama (`inner ≤ 3`), because the clients re-request a truncated/malformed answer inside one attempt and, since issue #926, a provider-requested wait can raise each in-attempt pause from 30 s to 120 s (see "Provider retry hints").
- `AI_IMPORT_BREAKER_FAILURE_THRESHOLD` – consecutive retryable provider failures for one `(provider, model)` pair that open the breaker (default: `3`, bounded `1..=10`). Counted per **pair across all jobs, chunks and replicas**. A threshold above `1 + AI_IMPORT_MAX_ATTEMPT_RETRIES` is accepted but logged at startup: the breaker still opens, just more slowly, because one chunk then contributes one failure instead of up to three.
- `AI_IMPORT_BREAKER_ENABLED` – kill switch for the breaker (default: `true`; accepted spellings as `AI_IMPORT_ENABLED`). `false` restores the pre-#871 behaviour exactly.
- `AI_IMPORT_MAX_PROVIDER_HOLD_SECS` – how long one **hold series** may last before the job dead-letters with the provider narrative (default: `21600` = 6 h, bounded `60..=604800`). Measured from the first hold of the series, so a flapping provider cannot reset the budget one probe at a time.
- `AI_IMPORT_PROVIDER_SWEEP_ENABLED` – enable the provider watch (default: `true`).
- `AI_IMPORT_PROVIDER_SWEEP_INTERVAL_SECS` – provider-watch cadence in seconds (default: `60`, bounded `5..=3600`).
- `AI_IMPORT_LEASE_SECS` – worker claim lease in seconds (default: `900`). An out-of-range number is clamped to `30..=86400`; only absent/unparsable values fall back to the default. A claim records `worker_id` + `lease_expires_at`; once the lease expires another worker may reclaim the `running` job (crash recovery, issue #177). Long jobs keep their claim via a background heartbeat (`LeaseHeartbeat`, renewing at 1/3 of the window), so the lease does not need to cover a whole multi-chunk script run. All worker-originated lifecycle writes (`mark_running`, `mark_succeeded`, `mark_failed`, `record_worker_telemetry`) are **owner-fenced**: a worker whose lease lapsed gets `DomainError::Conflict` instead of overwriting the new owner's state. The fence is a *write* guard, so the read side asks the same question before every paid request: `ensure_claim_holds` sits before each chunk, each schedule page, each zoning page and each Pass-2 decision request, and since issue #1092 the in-attempt retry loop (`workers::retry_bounded`) takes it as an optional claim guard and consults it at the same two points it consults the breaker — top of every iteration and again before each backoff sleep — plus once more after `gate.admits()` and before entering the client call. Since issue #1205 the guarded LLM client methods ask the guard again after their per-request breaker read and immediately before every billable HTTP request, with no `await` between that read and the send — that awaited breaker read is itself long enough for the claim to be lost (the gap a #871-style single pre-await check leaves open). Since issue #1188 the guard reads the **job row** (`AiImportQueue::claim_is_held`, an owner-fenced `SELECT` on `ai_import.ai_import_job`): the local `LeaseHeartbeat` flag is only a cache the renewal task sets on its next tick, so it can stay `false` for up to one renewal interval (300 s at the default lease) after the lease expired and another worker reclaimed the row. Since issue #1202 the row read also compares the lease deadline (`lease_expires_at IS NOT NULL AND lease_expires_at > now()`, on the database clock), so a row whose lease lapsed refuses its old owner at the guard even while it still names that worker and before another worker reclaims it. The flag is asked first because it is free and already decisive when set; the row read is the authority, so a stale owner or an expired lease is refused before the next paid request. Since issue #1205 the **last** ownership read happens inside the guarded LLM client methods (`LlmClient::chat_constrained_guarded`, `extract_schedule_guarded`, `chat_vision_constrained_guarded`, `chat_vision_zone_labels_guarded`): the client awaits the per-request breaker read, then the claim guard, then sends the HTTP request with no `await` in between — the guard result retained from the retry loop is not a lock (protocol model P1, ADR-046). The remaining window is the database query round-trip between PostgreSQL evaluating `claim_is_held` and the client receiving `true`; the protocol model abstracts that read-result delivery and treats the bounded window as part of the accepted P7 one-chunk overspend bound. A guard refusal from the client is routed through `CallFailure::guard_failed` like the loop's own guard; the default guarded methods delegate to the unguarded ones for in-memory/test clients. A failed read is not a lost claim: the retry loop propagates it as the read error (`CallFailure::guard_failed`), the Pass-2 decision pass returns it instead of ending the pass as a lost claim, and the zoning pass propagates it rather than absorbing it into the widened fallback — so the job fails retryably instead of being abandoned or degraded. A lease can expire *during* a backoff (`ATTEMPT_BACKOFF`, raised to `MAX_IN_ATTEMPT_HINT_SECS` by a #926 hint), and the breaker cannot answer that (different table, still closed). A lost claim therefore ends the loop with `domain.conflict` and the worker ABANDONS the job: it neither fails nor holds it — the new owner is already redoing the work, and both writes would be fence-rejected. Completed paid requests still reach accounting before the abandon: the worker records them on the owner-fenced ledger (which an expired-but-unreclaimed row still accepts) or parks them in the durable usage spool for the new owner's next attempt when another owner already holds the row.
- `AI_IMPORT_DEFAULT_PROMPTS_PATH` – optional deployment override documented for prompt packaging; the built-in fallback is `config/default_ai_prompts.toml`.
- `AI_IMPORT_USER_AGENT` – global override for the `User-Agent` sent by every AI provider HTTP client (default: `breakdown-rs-backend/<version> (ai-import)`).
- `AI_IMPORT_USER_AGENT_<PROVIDER>` – per-provider override, e.g. `AI_IMPORT_USER_AGENT_OPENCODE_GO` or `AI_IMPORT_USER_AGENT_OPENCODE` (takes precedence over the global variable). An empty or header-invalid value is ignored and the next source applies.
- `AI_DOCUMENT_PARSER` – document-structure adapter (ADR-041 `D1`, issues #958/#1024): `pdf-inspector` (default) or `docling`. Read **once** at startup; an unknown value fails the boot instead of silently selecting another extraction path. Since issue #1024 the PDF engine is pure Rust and in-process (`pdf-inspector` for text + geometry, `hayro` for page renders), so the runtime image carries **no** `poppler-utils` and there is no `pdftotext`/`pdftocairo` subprocess left. The retired values `spatial` / `poppler-spatial` are accepted as aliases of `pdf-inspector` for one release window (a deployment that still sets them keeps booting and gets the new engine); `legacy-pdftotext` / `legacy` are gone — they named an adapter that no longer exists.
- `AI_DOCLING_ENDPOINT` – base URL of the `docling-serve` sidecar (e.g. `http://docling:5001/`). Required only when `AI_DOCUMENT_PARSER=docling`; missing or unparsable fails the boot.
- `AI_EVAL_CORPUS_DIR` – **test-only** (not read at runtime): directory of local PDF scripts/schedules for the Golden Corpus harness `cargo test -p infra --test ai_document_eval_corpus`. Unset ⇒ the harness skips; copyrighted broadcast PDFs never enter Git. Set ⇒ the run is **complete**: every document the manifest lists must be present, otherwise the sweep fails (a partial corpus is not a green corpus).
- `AI_EVAL_CORPUS_MANIFEST` – **test-only** override for the expectation manifest, default `backend/config/ai_eval_corpus.tsv`. The manifest is the ONE definition of the corpus (file, kind `script|schedule`, expected scene count, note, `cast=<name>:<category>,…`), so a local run and a CI run assert exactly the same numbers and cast verdicts: only the PDFs are out of tree, the expectations are not. The `cast` column is resolved through the production `resolve_character_category` against that document's parsed `CastDirectory`; a missing name, a wrong category or an emitted uncertainty fails the sweep. Verified against the GDrive fixture folder (issue #961): `292.pdf` 40, `293.pdf` 42, `294.pdf` 43, `Drehbuch_1.pdf` 42, `Drehbuch_2.pdf` 42, `Drehplan_1.pdf` schedule — 20/20 cast assertions.
- **Local corpus run** (from `backend/`, no external tooling needed): `AI_EVAL_CORPUS_DIR=~/Downloads/drive-download cargo test -p infra --test ai_document_eval_corpus -- --nocapture`. The CI runs the **identical** command; only the PDFs come from somewhere else: `crates/integration-tests/tests/ai_gdrive_corpus_materialize.rs` copies `GDRIVE_ROOT` into `AI_EVAL_CORPUS_DIR` (skips without `GDRIVE_CLIENT_ID`, default target `target/eval-corpus`), and the `integration-tests` workflow step "Golden Corpus (GDrive materialise + zone-aware sweep)" runs materialise + sweep together under the same trust gate as the GDrive smoke. Locally the same two commands work with `GDRIVE_*` in the environment, so a developer reproduces CI byte-for-byte.

#### The extraction-model band (`ModelInfo.supports_script_extraction`, issue #1089 lever 5)

Which curated model an operator picks decides price and latency, not whether the
import works — that is the band in `docs/ai/model-parity-band.md`, measured by the
probe into `config/ai_model_parity.tsv`. Lever (5) makes the catalogue enforce it:

- `core::ai::extraction_band` holds the measured verdicts (`InBand`, `OutOfBand`,
  `Unmeasured`) per `(provider, model)` pair. **Only `OutOfBand` refuses a save**,
  and only for a pair that actually CHANGED (`validate_extraction_model`, the
  `validate_vision_config` precedent) — a configuration saved before a measurement
  stays editable.
- The refusal is `422 ai-config.extraction-model-out-of-band` with the S1 `model`
  extension and a localized detail naming the model. It replaces the old failure
  mode of learning the same thing after 40 000 paid output tokens.
- `ModelInfo.supports_script_extraction` is `true` only for a measured in-band
  pair. It is a **hint, not a filter**: an unmeasured pair reports `false` and is
  still saveable, so a client that hid every `false` row would hide working models.
- No model is ever removed from the catalogue (#1079 AC5, #1089 non-goals). A model
  leaves `OutOfBand` by a new matrix run, never by renegotiating the ceiling.
- The generated client (`frontend-flutter/vendor/breakdown_api`) carries the field;
  regenerate it with ``task flutter:regen-client`` when the wire changes.

#### EU vision fallbacks (ADR-041 `D2`, issue #968)

Multimodal schedule extraction may only send page images to a provider whose policy declares
Zero Data Retention, no training on inputs and EU data residency; the gate
(`vision_egress_policy_for_config`) runs before any base64 encoding. Declared providers and their
curated vision models:

| Provider key | Base URL (curated, static) | `/models` catalogue | Policy |
|---|---|---|---|
| `eurouter` | `https://api.eurouter.ai/api/v1` | live feed (`CatalogSource::Eurouter`) | compliant |
| `scaleway` | `https://api.scaleway.ai/v1` | docs-verified (`qwen3.5-397b-a17b`, `mistral-small-3.2-24b-instruct-2506`) | compliant, one accepted exception (ADR-041 `D2.1`) |
| `ovhcloud` | `https://oai.endpoints.kepler.ai.cloud.ovh.net/v1` | live-verified (`qwen3-vl-30b-a3b`, `Mistral-Small-3.2-24B-Instruct-2506`) | compliant |
| `nebius` | `https://api.tokenfactory.nebius.com/v1` | models.dev feed (`Qwen/Qwen3.8-27B`, `deepseek-ai/DeepSeek-V4.1-Flash-1017`) | **fail-closed until `zdr_attested`** (residency caveat: EU retained copy, Global processing region) |
| `ollama` | local | local tags | compliant (zero egress) |

- **Credentials.** There is no provider-specific env var and no per-provider vault path: the API
  key is a SETTINGS credential (`ADR-027`) supplied by the client, and the AI config stores only the
  opaque `vault_key_id`. A blank or malformed reference fails at the vault read
  (`fetch_key`/`settings_id_from_binding_key`), i.e. before the first provider request — never on
  the first page of a paid import.
- **The vision slot (issue #1013).** `AiConfig` names the page-image pair separately from the text
  pair: `vision_provider` + `vision_model` + `vision_vault_key_id` (+ `vision_zdr_attested`),
  all-or-nothing like the `decision` triple. `vision_* = None` means "use the assistant pair", so a
  configuration written before the slot existed behaves byte-identically. `image_model` is NOT the
  vision slot — it is the diffusion *generation* seam (#673) and is read by no worker. Validation
  happens in `core::ai::aggregate::validate_vision_config` at **save** time: a provider that fails
  `vision_egress_compliant(vision_egress_policy_for_config(provider, vision_zdr_attested))` is
  refused with `422 ai-config.vision-provider-unsupported`, and the extraction key may be reused
  only when the vision provider IS the extraction provider (`422
  ai-config.vision-vault-key-mismatch` otherwise). The worker wiring (which client serves the page)
  follows in the next package of the same change.
- **The ZDR attestation.** `AiConfig.zdr_attested` is the operator's confirmation that the provider
  ACCOUNT keeps no data. It is collected in the client's AI-config screen and persisted with the
  config together with the key reference (never inside the vault: the vault holds secrets only).
  It lifts exactly the retention flag of a provider whose ZDR is an account switch (`nebius`); it
  can never lift the no-training/EU-residency requirements. **It is bound to the credential it was
  given for:** an update that changes `vault_key_id` (or the provider) clears a stored `true`
  unless the same request re-asserts it, because the replacement account's `ZDR Mode` is not
  observable. Runbook: `docs/operations/runbooks.md` §"AI import vision egress"; the accepted
  provider caveats: ADR-041 `D2.1` → "Accepted exceptions under D2".
- **Pricing.** `ai_model_pricing` carries `curated_seed` rows for every curated fallback model
  (migration `20261125000002`), so `#675`/`#794` cost snapshots price the page calls. A model
  without a row stays honest absence (`CostStatus` unknown), never a zero-cost snapshot.
- **Re-verification.** The policy and the catalogue are live data: a new provider or model needs
  the verification date plus its source link in ADR-041 `D2.1`, and only IDs that appear in the
  provider's own catalogue may be curated. `nebius` `/v1/models` requires a paid key, so that check
  is a deployment task in the runbook.

#### The VLM structural-zoning pass (ADR-041 `D3`, issue #1013)

The deterministic Pass 0 is the default and stays the default: for born-digital
broadcast PDFs it is cheaper, faster and byte-exact where a model would re-type
prose. The VLM pass exists for the one case the deterministic pass cannot answer:

- **Trigger.** Only when `classify_document_zones` returns a verdict with
  `fell_back_to_script_body()` (no page was recognised as `ScriptBody`). Never
  "always on". **The fallback trigger cannot add scene chunks.** The pass only
  decides *which pages count as body text*, while a chunk still opens only at a
  line the scene-heading detector recognises as a heading — and
  `fell_back_to_script_body()` means the document has no recognised heading at
  all, so the plan cannot invent one. On such a template the pass can therefore
  spend one page-image call per page (capped by `AI_IMPORT_MAX_ZONING_PAGES`)
  without changing the chunk list. The trigger correction is a design change,
  recorded in
  `openspec/changes/archive/2026-12-01-1013-ai-import-vision-slot/tasks.md` §5 — a
  contract change, not a behaviour change here.
- **Input.** One rendered page at a time (`extractor.render_page`) plus its
  spatial text hint; the PNG is moved into the request and dropped after the
  page. Bounded twice: by `AI_IMPORT_MAX_ZONING_PAGES` (default `12`, `0`
  disables the pass) and by `AI_IMPORT_MAX_RENDERED_TOTAL_BYTES`.
- **Output.** `ZoneLabelAnswer` — zone names, a confidence and block anchors,
  **never prose** (`D3`). The type has no field for text, so a model that
  transcribes the page cannot leak it into a chunk; the slicer keeps slicing the
  document's own bytes, which is what keeps `verify_draft_outfits` verbatim.
  `ZoneLabelAnswer::validate` refuses an unknown zone, a missing/duplicate page
  number and an anchor outside the document's `BlockAnchor` space.
- **Fail-open, never fail-closed.** A provider denial (egress gate), a timeout, a
  malformed or rejected answer, an exhausted budget or an adapter that cannot
  render the page all end in one `warn!` plus today's widened segmentation. A screenplay must never
  fail to import because the structural helper was unavailable. **One exception:
  a lost claim.** The pass runs under a `LeaseHeartbeat` and re-checks ownership
  before every paid page request, so a claim-lost `Conflict` abandons the job
  instead of falling back — the new owner is already redoing the work. Every
  page's usage goes on the job row's billed-call ledger, attributed to the
  **vision** pair, before the loop continues.
- **Diagnostic.** A widened verdict records ONE non-blocking
  `Uncertainty { field: "zone_detection" }` in the preview, so the client can say
  "Zonenerkennung unsicher — Fallback auf Gesamttext" instead of silently
  shipping a worse scene list. A successful VLM plan marks
  `StructuralPlan::source = vlm`; the source is diagnostic only and is NOT part
  of `canonical_form`, so it never perturbs the `#871` chunk fingerprint.

#### Nightly vision smoke (ADR-041 `D2`, issue #974)

`ai_llm_smoke_test` carries the live page-image coverage: `vision_smoke_catalog_preflight` (zero
tokens) and `vision_smoke_reads_a_schedule_page` (one page of `Drehplan_1.pdf`, ≈ $0.001 per
provider). Both run in `AI Import Nightly`; the register:

| Variable | Kind | Default | Meaning |
|---|---|---|---|
| `AI_VISION_REQUIRED_PROVIDERS` | `vars`, comma-separated | `ovhcloud` | must-pass rows — a failure is **red** |
| `AI_VISION_ADVISORY_PROVIDERS` | `vars`, comma-separated | `scaleway` | advisory rows — a failure is one `vision-smoke advisory-degraded provider=… code=…` WARN line |
| `AI_VISION_SMOKE_PAGE` | `vars` | `2` | 1-based page to render (page 1 is the `ROLLEN` legend) |
| `AI_VISION_KEY_<PROVIDER>` | `secret` | — | per-provider credential, upper-cased [`LlmProvider::as_str`] with `-` → `_` (the `AI_IMPORT_USER_AGENT_<PROVIDER>` convention); `AI_VISION_KEY_EUROUTER` falls back to `AI_LLM_API_KEY` when `AI_LLM_PROVIDER` is **unset** (the smoke's default provider is `eurouter`) or selects EURouter under any accepted alias (`eurouter`, `openrouter_eu`, `openrouter-eu`) |

Rules that come with it:

- **Required vs advisory (`D3`).** A missing credential ⇒ SKIP + WARN naming the variable (never a
  silent green). A required failure ⇒ red. An advisory failure ⇒ one greppable WARN line so a trend
  is visible without a provider flap turning the board red. A provider listed under both is
  **required**.
- **No paid EURouter vision call (`D2`).** `eurouter` is a reseller fronting many upstreams, so a red
  night there is ambiguous (our extractor vs. their outage). It gets the free authenticated
  `GET {base}/key` read (`ProbeCapability::KeyEndpoint`, via the production
  `KeyEndpointAccountProbe`) and is never listed as a vision provider.
- **`nebius` stays out of the matrix.** Its ZDR is an account switch, so
  `vision_egress_policy_for_config(nebius, false)` is deliberately non-compliant; the smoke asserts
  in-process that an unattested page is refused, so listing it would assert a gate breach.
- **Both exclusions are enforced, not documented** (`vision_matrix_excluded`): naming `eurouter` or
  `nebius` in either `AI_VISION_*_PROVIDERS` variable fails `vision_targets()` **before any request**,
  so a repository variable cannot buy a reseller vision call or assert a gate breach.
- **A policy contradiction is always RED.** A gate verdict that disagrees with
  `vision_egress_policy_for_config` (`smoke-gate-regressed`, or `smoke-gate-not-enforced` when the
  call was not refused locally at all) is a statement about OUR code, so it is escalated to
  `Required` even on an advisory row; an ordinary provider failure stays advisory. A refusal counts
  as the declared behaviour only when the gate itself produced it (`local_egress_refusal`).
- **Truncation is decided by the terminal `finish_reason`** (`LlmCallOutcome::finish_reason`), never by
  summed `usage.tokens_out`: the ledger sums every billed request of the attempt, so a truncated
  first request plus a complete retry reaches the output ceiling while the decoded page is whole.
  The summed counters stay the pricing input, and a failure's error-attached `billed_usage()` is
  reported as `[already billed in=… out=… cost_usd=…]` instead of being dropped.
- **The canary is the most stable endpoint, not the production one (`D1`).** Production fidelity is
  the text pass's job (`AI_LLM_*`, unchanged). Do not "align" `AI_VISION_*` with `AI_LLM_*`.
- **Zero-token preflight (`D4`).** `ovhcloud`'s `/v1/models` answers anonymously and its curated IDs
  are asserted there; a rotated ID is red before any money is spent. The read stays **anonymous even
  when the credential is set** (`catalogue_reads_anonymously`): an authenticated read of that endpoint
  answers `401` for a token without the AI-Endpoints action, so attaching the key would turn a free
  catalogue check into a credential verdict the paid step already delivers. Every read uses
  `CuratedProviderUrls::base_url` through `build_hosted_client` — never a user-supplied URL.
- **The paid step requires the preflight.** The workflow step is gated on
  `steps.vision-catalogue-preflight.outcome == 'success'` (plus `!cancelled()`), so a night whose
  required catalogue check already failed does not also spend money; an advisory failure still
  returns success and lets the page test run. Both steps select their test with `--exact` — the bare
  `vision_smoke` substring would re-run the preflight inside the paid step.
- **Cost reporting is a `const` table in the test** (`VISION_RATE_CARDS`, verified 2026-11-25; the
  Scaleway figures are its EUR list price). No DB read, no new pricing subsystem; an unpriced model
  prints `cost_usd=unknown`, never `0.0`.
- Switching provider / rotating a model: `docs/operations/runbooks.md` §"AI import vision egress" →
  "Nightly canary".

> **Descriptive `User-Agent` (issue #521).** The curated opencode / OpenCode-Go
> gateways triage requests on `User-Agent`; a blank, generic or reqwest-default
> agent (`reqwest/<version>`) is answered with `403`. Every provider client
> (catalog, Ollama, hosted chat) therefore sends the configured descriptive
> agent — additive transport metadata that leaves the issue #170 redirect /
> DNS-pin / no-proxy policy untouched. A `User-Agent` is not a credential.
>
> **Verify before attributing a `403`.** The same research note also links a
> `403` to model entitlement. When a real opencode-* call fails, capture the
> response body `code` and distinguish UA-triage from entitlement before
> changing the agent; do not commit to a one-cause fix without evidence.

> **Concurrency permits are cancellation-safe (issue #178).** The two
> `AI_IMPORT_MAX_CONCURRENT_JOBS_*` ceilings above are enforced by one owned
> row per permit in `ai_import.concurrency_permit`, not by an anonymous
> counter. `Drop` cannot `.await`, so a worker cancelled during shutdown could
> never run `release()`; recovery therefore lives in the permit itself. A
> permit's `Drop` hands its id to the in-process reclaimer task
> (`PgAiConcurrencyLimiter::spawn_reclaimer` — the fast path), and every row
> carries an `expires_at` lease that the next acquisition sweeps, so even a
> process kill self-heals within one lease window. Long holders renew via
> `PgAiConcurrencyPermit::renew` at `permit_renewal_interval` (1/3 of the
> window). All release paths are `DELETE ... WHERE id = $1`, so double-release
> is impossible.
>
> **The reclaim is bounded per permit (issue #528 follow-up).** A permit whose
> acquisition was cancelled mid-`commit` can still have its row locked by that
> transaction, so the reclaimer's delete is executed in a short transaction with
> `set_config('lock_timeout', …, true)` (`RECLAIM_LOCK_TIMEOUT`, 200 ms) and
> retried up to `RECLAIM_ATTEMPTS` (4) times with a linear backoff
> (`RECLAIM_BACKOFF_BASE`, 100 ms × attempt). Without the bound, one stuck row
> blocked the single reclaim loop head-of-line and delayed every later permit;
> without the retry, a single transient failure demoted the fast path to the
> lease floor (30 s). `reclaim_retry_budget()` is the analytic worst case per
> permit and is what integration tests budget against — never a guessed sleep.
> Only after the budget is exhausted is the row left to the lease.
>
> `AiWorkerRuntime::run_job` renews the permit while the operation runs, so a
> multi-hour script job cannot have its capacity swept out from under it (that
> would over-admit past the ceiling); a `Conflict` aborts the job rather than
> letting it run on capacity someone else now owns.
>
> **Composition-root wiring:** call `spawn_reclaimer()` and keep the returned
> `PermitReclaimer` alive for the process lifetime. Graceful shutdown has a
> required order, because every sender clone must be gone before the channel
> closes and permits hold one too: (1) cancel **and join** every task that may
> hold a permit, (2) drop every clone of the limiter, (3) await
> `PermitReclaimer::shutdown()`. Skipping a step leaves a live sender and the
> await hangs; dropping the handle instead aborts the task and silently
> downgrades those reclaims to lease-only — exactly the 900s capacity outage
> this design removes. Use `abort()` when the ordering cannot be guaranteed.

#### Document-structure extraction (ADR-041 `D1`/`D7`, issue #958)

The import workers do not read PDFs themselves. Both are generic over the
`DocumentStructureExtractor` port (`ScriptImportWorker<Q, C, E = LegacyPdfToTextAdapter>`,
`ScheduleImportWorker<Q, C, E>`), which returns the canonical
`core::ai::document::StructuredDocument` IR — 1-based pages, reading-order blocks,
normalized `0.0..=1.0` geometry, preserved `<table>` markup — instead of one flat
`String`. Segmentation is **zone-aware** since issue #959: `ScriptImportWorker::process`
hands the IR to `core::ai::extract_scenes_from_structured`, which classifies every
page (`classify_document_zones`) and emits `SceneChunk`s from `ScriptBody` prose
only. `flattened_text()` survives as the *flat-text seam*
(`SegmentedScript::from_flat_text`, used by `process_text` and the string-level
unit tests): it joins the blocks *that* parser produced, so the flattened view
differs from any earlier engine's in text and boundaries by design. Since issue
#1024 that engine is `pdf-inspector`, which segments a page into lines and then
into column cells before merging continuations (see the adapter list below).

- **Selection happens exactly once**, in `crates/api/src/composition.rs`:
  `ConfiguredDocumentExtractor::from_env(&bounds)` → `WorkerDeps.extractor` (by
  **value**). Never introduce `Arc<dyn DocumentStructureExtractor>`,
  `Arc<ConfiguredDocumentExtractor>`, `Arc<PdfInspectorExtractor>` or
  `Arc<reqwest::Client>`: `PdfInspector` is a `Copy` three-word config and
  `reqwest::Client`/`PgPool` are already internal `Arc`s.
- **Adapters:** `pdf-inspector` (`pdf-inspector-v1`, in-process: `pdf-inspector`
  text runs with geometry → baseline-clustered lines → column cells → vertically
  merged blocks, and `hayro` page renders; page boxes come from `hayro-syntax` so
  extraction and rendering cannot disagree), `docling` (`docling-http-v1`,
  `docling-serve` HTML with `colspan`/`rowspan`, page renders delegated to the
  same `hayro` renderer).
- **Scanned pages:** the adapter asks `pdf-inspector` for a FULL per-page
  classification and marks every page that needs OCR
  (`PageTextLayer::ImageOnly`, `PageZone::ImageOnly`). Such a page is never
  `ScriptBody` — it must not claim prose, and it must not make
  `fell_back_to_script_body()` look satisfied. A document whose body is a picture
  therefore reaches the VLM **zoning** fallback above. That is deliberately not
  OCR: the pass answers zone names and block anchors for pages that have text, so
  it cannot recover scene text from a page that has none, and a fully scanned
  script still has nothing for the slicer to cut. What the verdict buys is an
  honest state — "no text layer", instead of "prose we failed to read".
- **The IR carries no page images.** `render_page(bytes, page_number, RenderOptions)`
  renders one page on demand (bounded by `RenderOptions::max_bytes` and the adapter
  timeout) so a page-streaming caller keeps one page's PNG, not a document's worth
  (ADR-041 `D1`; the document-wide ceiling belongs to the page-streaming loop in
  issue #960).
- **`parser_fingerprint` is fingerprint, not decoration.** It enters
  `chunk_store::fingerprint_key` next to `CHUNKER_VERSION`, so switching
  `AI_DOCUMENT_PARSER` deletes the stored chunk prefix and restarts at chunk `0`
  instead of splicing chunks cut by two different parsers. Changing what an adapter
  *emits* therefore requires bumping its fingerprint — otherwise a stored prefix
  silently resumes under the old algorithm.
- **No subprocess, no temporary file.** Both engines are libraries called on a
  `spawn_blocking` task (they are CPU-bound; the workers run on a multi-thread
  runtime and the corpus harness on a current-thread one, where `block_in_place`
  would panic). The bounds are the in-process analogues of the old subprocess
  limits: `DEFAULT_MAX_ITEMS` text items per document, `DEFAULT_MAX_PAGES` pages,
  `MAX_RENDER_PIXELS` per rendered page (enforced **before** the pixmap is
  allocated), `RenderOptions::max_bytes` on the encoded PNG, and the configured
  `AI_IMPORT_REQUEST_TIMEOUT_SECS` on one engine call. The deadline is the honest
  part: a blocking task cannot be cancelled, so an expiry releases the job, its
  lease and its permit while the parse finishes in the background. Size ceilings
  bound the work, the deadline bounds our waiting for it.
- **Verification:** always-on synthetic fixtures in
  `crates/core/src/ai/document_tests.rs` and
  `crates/infra/src/ai/pdf_inspector_tests.rs`; the out-of-tree corpus harness runs
  only with `AI_EVAL_CORPUS_DIR` set and reads its expectations from
  `config/ai_eval_corpus.tsv`.
- **Two corpus harnesses, two questions (issue #1047).** The INFRA sweep
  (`crates/infra/tests/ai_document_eval_corpus.rs`, job "Golden Corpus" in
  `integration-tests.yml`) asks whether the *parser* segments a document as the
  manifest declares — scene-chunk count, label sequence, cast classification. The
  ROUND TRIP (`crates/api/tests/ai_import_corpus_live`, workflow
  `ai-import-corpus-round-trip.yml`) asks whether what the parser produced
  *reaches the read model*: upload → review → apply → read back → replay through
  the public HTTP API, against the operator's real provider
  (`AI_LLM_PROVIDER` / `AI_LLM_MODEL` / `AI_LLM_API_KEY`). Both read the SAME
  manifest, so the two contracts cannot drift; the PR-gate suite
  (`crates/api/tests/ai_import_round_trip`) stays on a hand-written PDF plus a
  local double and never leaves the machine.
- **The round trip holds every document to its END PARAMETERS (2026-12-10).**
  Beyond the declared scene count, the declared labels, "every gap names a scene
  that was written" and an idempotent replay, the corpus gate now asserts the
  five things a costume department actually works from, on the READ MODEL rather
  than on the apply's opinion of itself: (a) `SceneView.summary` non-blank, or the
  apply's completeness verdict names the blank under `field = "synopsis"` (the
  #1081/#1106 accepted stub rule), (b) `synopsis_score` present and in `0.0..=1.0` on
  every scene that HAS a synopsis (the star rating; a blank stub has nothing to
  score), (c) every
  figure the manifest's `cast=` column declares present **with its declared
  category** (`CharacterView.category`), (d) every figure a scene casts wears at
  least one look in that scene (`outfit_beats`), (e) exactly one shooting day per
  scene (`shooting_day_ids`). These are HARD assertions on a curated corpus: a
  deliberately tolerated leg of the old design ("only report the gap count") was
  dropped because a gate that stays green while figures stay undressed is not a
  gate. (b) is why the live binding also requires the Decision Model slot
  (`AI_LLM_DECISION_PROVIDER` / `AI_LLM_DECISION_MODEL`, curated ids only — for
  `neuralwatt` `clef-flash`): without the slot every score is honestly `None`, so
  the assertion would be about a missing configuration instead of a document. The
  pass costs one request per script chunk (~double the sweep) and is best-effort
  by contract, so an unscored chunk is reported by scene number, apart from an
  out-of-range score (a contract breach). `AI_EVAL_CORPUS_LIMIT` caps the sweep
  for a cheap local run; a redirect set in `AI_IMPORT_TEST_PROVIDER_BASE_URL` is
  honoured (so the path is provable without paying) and announced loudly.

#### Zone-aware segmentation (ADR-041 `D3`/`D4`/`D7`, issue #959)

A broadcast screenplay is not one text: cover page, cast directory, a two-page
`"SCRIPT REPORT"` index, five pages of `"SYNOPSIS"` prose, and only then the
script. Scanning that flat string from line 1 glued the synopsis onto the last
index entry — the model then invented scenes and dumped episode-wide characters
into the final one. Pass 0 fixes this before a single token is spent:

- **`core::ai::document::classify_document_zones(document, is_scene_heading)`**
  labels every page `TitlePage | CastList | SceneIndex | FrontMatter | ScriptBody`.
  Banners (`"SCRIPT REPORT"`, `"PERSONEN/ HAUPTCAST"`, `"SYNOPSIS"`,
  `"MEDIZINISCHE FÄLLE"`), heading/dialogue counts and the header/footer bands
  decide it; the caller **injects** the heading detector so zoning and chunking
  cannot disagree. A page with no scene signal *after* the body started stays
  `ScriptBody` (a scene running over a page break must not be dropped), and a
  document with **no** `ScriptBody` page widens to "all prose" instead of
  failing the import — that flag (`fell_back_to_script_body`) is the signal the
  VLM structural pass of issue #960 is meant to answer.
- **`zoned_lines` / `LineRole`** exclude `PageHeader`, `PageFooter` and
  `"<N> CONTINUED:"` / `"FORTSETZUNG"` banners (`is_continuation_marker`) from
  chunk text. Chunk text is sliced **verbatim** from the block text — never
  re-transcribed by a model, because `verify_draft_outfits` validates
  `source_quote` substrings against exactly those bytes.
- **`StructuralPlan`** is the accepted plan (page zones + the block anchors cut
  at) with a canonical rendering; `chunk_store::structural_plan_digest` hashes it
  into `ExtractionFingerprint::structural_plan_digest`, so a retry that accepts a
  different plan restarts at chunk `0` instead of splicing two plans.
- **`SceneIndex` reconciliation** compares the index labels with the body labels
  and emits a targeted `scene_number` `FieldAmbiguity` on a mismatch — never a
  cross-zone text merge. Since issue #1023 the index is the **contract** for the
  scene set, not a hint (see below).
- **`CHUNKER_VERSION` is `2`.** Bump it again whenever the segmentation changes
  what a chunk *is*, and remember that a change to the zone rules changes the
  plan for every document (the digest handles that, the version handles the
  chunking).

#### The scene index is the contract (issue #1023)

The real `SCRIPT REPORT` pages print the scene NUMBER as its own narrow block in
the left margin and every heading in ONE wide block beside it — the number and
its heading are never on the same line, and the number column is emitted
**before** the wide block. A reader that looked for a leading label on the
heading line therefore found **nothing**: measured on five production imports,
0 of 40/42/43/42/42 chunks carried a `scene_number`, the model filled the gap by
guessing (`4`, `25`, `40`) or by splitting one chunk into eleven rows, and a
40-scene document shipped 71 preview rows. Nothing reported the drift.

The rules that follow from it (all in `core::ai::preview`):

- **Two shapes, never mixed.** One-line rows (`1  A/T - ORT  Tag 1`) keep the
  pre-#1023 path. The two-block shape reads the numeric column and the wide
  heading column separately and **zips** them, in document order. Sibling
  headings that `pdftotext` merged into one `<line>` are split at the heading
  grammar (`split_index_headings`), which is why 38 entries are not read where
  the document lists 42.
- **The numeric column is filtered by sequence, not geometry.** The printed page
  number (`2` on the second index page) sits in the SAME header band as that
  page's first scene number, so `block_role` cannot separate them; the document's
  own ascending numbering can. A number that does not continue the run is page
  furniture.
- **The banner is dropped by name.** The `BL98/292 - SCRIPT REPORT` running header
  ends at 0.095 of the page height, i.e. just outside `HEADER_BAND_MAX_Y1` — the
  band never excluded it, `is_scene_index_banner` does.
- **Alignment, not geometry.** Body chunks are aligned to the index by a bounded
  **LCS** over `scene_heading_key` (label, day column, look-alike dashes and
  whitespace folded away; word content verbatim), and the gaps between two
  anchors are paired positionally when both sides agree on the count. **No
  anchors at all means no alignment**: a positional guess there would stamp the
  index's numbers onto scenes the document never equated, so the single
  document-level `could not be reconciled` finding stands instead. The LCS table
  is capped (`INDEX_ALIGNMENT_CELL_BUDGET`), so a crafted 10 000-heading document
  degrades to positional alignment instead of a quadratic stall.
- **The index day wins only where the body states none** — same doctrine as the
  `Ep.:` scan: server truth (the body) first, index second, model last.
- **A half-read index is a finding, not an empty list.** Numbers without headings,
  or a count mismatch between the two columns, becomes a blocking
  `UNCERTAINTY_FIELD_SCENE_NUMBER` `FieldAmbiguity`. `scene_index_uncertainties`
  may no longer return silently for a document that HAS an index zone.
- **`declared_scene_count`** (the index entry count) is what the job row reports
  as `scenes_detected`; the chunk count is only the fallback for a document
  without an index. `scenes_detected > scenes_extracted` is the shortfall the
  review panel already claimed to show.
- **One row per chunk.** The `<scenes>` prompt rule now forbids splitting a block,
  and the worker enforces it: a model row beyond the first that merely restates
  its chunk heading (`restates_chunk_heading`, including the observed `(2)` …
  `(11)` numbering suffix) is folded back and counted in `scenes_folded`.
  `scenes_extracted` keeps counting MODEL ROWS, so a fold stays visible in the
  job log instead of being silently undone.
- **The corpus gate asserts identity, not just the count.**
  `crates/infra/tests/ai_document_eval_corpus.rs` now also asserts that every
  script chunk carries a `scene_number`, that the document's index declares the
  manifest's scene count, and — via the manifest's `labels=1..40` column — that
  the ordered label sequence matches exactly. The pre-#1023 harness asserted the
  chunk count and the cast categories only, which is precisely how this
  regression shipped with a green corpus.
- **`CHUNKER_VERSION` is unaffected**: chunks are cut exactly as before (the
  scene *identity* changes, not the cut points), so no `#871` chunk-set
  invalidation is required.

#### Cast directory & deterministic categories (ADR-041 `D4`, issue #961)

The front-matter cast sheet is parsed once per extraction into a plain owned
`core::ai::CastDirectory` (`document::parse_cast_directory` over `CastList`
lines; the flat-text seam uses `parse_cast_directory_from_text`). Section
headers map through the `'static` `CAST_SECTION_MAPPING` slice — no `HashMap`,
`LazyLock` or `Arc`. Trailing `(44)` / `(8, OT)` / `(MT)` parentheticals are
stripped from `canonical_name` / `normalized_identity`; `inline_ot` records the
fact but never outranks the declared section. `SegmentedScript.cast_directory`
is borrowed by every chunk.

- **Role ladder:** `preview::resolve_character_category` returns the declared
  `CastDirectory` category first (unconditionally, including a listed
  `"Jonas Weber (8, OT)"` → `guest`), then a season `Character` category, then
  a strict inline background marker (`(OT)` / `(O.T.)` / `Off-Text` /
  `Statist` / `Komparse` → `extra`), then a zero-dialogue generic role, then
  `main_cast`. Exactly one `characters` uncertainty is added for a genuine
  two-section conflict; a missing signal and a marker are never doubts. The
  worker overwrites the model's category AFTER each chunk — the prompt is
  context, never the authority (zero hedging, zero `(OT)` → `guest` promotions).
- **Declared cast recovery:** `preview::recover_declared_cast` runs per row
  before category resolution and restores a `CastDirectory` entry the block
  prints on a cast/cue line of its own (issue #1107). After every chunk,
  `preview::recover_unplaced_declared_cast` restores a declared entry that no
  row carries when exactly one scene's text contains all of its distinctive
  words (honorifics and function words dropped, at least two), so a
  cast-sheet-only `KOMPARSEN` role such as `292.pdf`'s `Mutter mit Kind` still
  reaches the preview and the season read model.
- **Season cast boundary:** `WorkerDeps.character_repo` is
  `CharacterRepositoryImpl` **by value** (its `PgPool` is already an internal
  `Arc`). `script_worker_tick` calls `list_by_season` once for
  `job.target.season_id`, bounded and best-effort; a miss, an error or a missing
  target becomes an empty slice. No repository call in an adapter, saga or
  aggregate (`AGENTS.md` §1).
- **Kerning:** `document::normalize_kerning` joins whitespace-split runs only
  when they match a multi-character name in the same `CastDirectory` (`"Mik k
  o"` → `"Mikko"`); ordinary prose is untouched. The model sees the normalized
  view inside a trailing `<document-context>` block, while
  `verify_draft_outfits_with_normalized` accepts a `source_quote` against the
  raw AND the normalized scene text.
- **Continuity:** `neighbor_brackets` derives `previous_scene` / `next_scene`
  (number, location, mood, script day, `same_script_day`) from ordered chunks;
  Pass 1 renders them with the cast summary, Pass 2 adds the same pair to the
  `continuity_state` decision payload. A model split of one chunk gives every
  resulting preview row the same bracket. Both the bracket and the worker's
  blank-`location` backfill read `parse_location_from_heading`, which parses
  the place out of the short/long heading forms and never reads the long
  form's time-of-day tail as a location (issue #1113).

#### Page-streaming multimodal schedule extraction (ADR-041 `D2`/`D5`, issue #960)

A spatial PDF schedule is not one text blob: 8+ iText pages of borderless
multi-row grids, a two-column `"ROLLEN"` legend on page 1, full-width
shooting-day banners, `"Drehfrei"` rest days, and pick-up suffixes
(`"300.37N"`). `ScheduleImportWorker::process` therefore streams PDFs
PAGE BY PAGE (`extract_pdf_pages`):

- **Vision seam:** `LlmClient::chat_vision_constrained` /
  `extract_schedule_page` (core `ports`). The hosted transport's
  pre-egress gate (`vision_egress_compliant(vision_egress_policy(provider))`,
  ADR-041 `D2`) runs BEFORE any base64 encoding or HTTP call — fail-closed for
  every provider that has not declared ZDR + no-training + EU residency; only
  `EURouter` is declared, local `Ollama` needs no gate (zero external egress)
  and rides the PNG in its `images` array. One bounded plain-JSON fallback
  covers providers that reject `image_url` + strict `json_schema` bodies.
- **Carry-over:** a stack-owned `ScheduleCarryOver` (day label, date, legend)
  is borrowed by every page call and moved into `ShootingSchedule.cast_legend`
  at the end — no `Arc`, no map cloning. `"Drehfrei"` banners never emit rows
  and never overwrite the active day; a bottom-of-page banner travels to the
  next page via `end_of_page_shooting_day_label`.
- **Bounds & telemetry:** the document-wide rendered-byte ceiling
  (`AI_IMPORT_MAX_RENDERED_TOTAL_BYTES`, default 64 MiB, clamped to 512 MiB)
  aborts the job instead of accumulating `K` images; each page PNG is dropped
  before the next render; usage accumulates across ALL page calls so the
  `#675`/`#794` cost snapshot covers an 8-page schedule exactly; progress
  frames publish `chunk = page_idx`, `chunks_total = page_count` (`#664`).
- **Rollback:** there is no flat-text fallback any more (issue #1024). The loop
  engages for every PDF (`workers::streams_page_images` is purely a source-format
  question now); a PDF job without a page transport fails loudly instead of
  silently degrading to one flat request.
- **Wire metadata (additive, all `#[serde(default)]`):** `cast_legend`
  (`ScheduleLegendEntry` with `ScheduleRoleModifier`
  `none`/`dummy`/`voice_only`/`extra_ot`; truncated cells like `"(Dummy"` and
  `"(Nur Stimme"` classify), `shot_suffix` (`"300.37N"` → `Some("N")`;
  `"SB7.2"`/`"T3"` stay `(None, None)` and land in `unmatched_schedule_rows`),
  `cast_refs` (codes resolved against `cast_legend`; unknown codes are dropped
  silently). `ScheduleApplyWorker` dispatches ZERO `CharacterCommands` (`D6`).
- **Footer-band note:** schedule grids carry REAL rows in the bottom band
  (an iText export's page number lives in the TOP band), so the schedule page
  extractor strips only the header band — a footer-band filter drops the last
  rows of every page (found on `Drehplan_1.pdf`: day-6/11 banners and scene
  `300.16` sit below `y = 0.91`).
- **Verification:** the Golden Corpus harness asserts the schedule through the
  same deterministic `extract_schedule_from_structured` the worker feeds via
  `sched=` expectations in `config/ai_eval_corpus.tsv` (row floor, distinct
  day count, day-1 date, `300.37N`, `SB7.2`/`T3`, legend modifiers,
  zero-`"Drehfrei"`). Run it exactly like the script sweep with
  `AI_EVAL_CORPUS_DIR` set.

#### AI payload storage (durable source/preview blobs)

All three variables (`AI_PAYLOAD_S3_ENDPOINT`, `AI_PAYLOAD_S3_ACCESS_KEY`, `AI_PAYLOAD_S3_SECRET_KEY`) must be set to enable durable S3 storage for AI import payloads.

- `AI_PAYLOAD_S3_ENDPOINT` – S3 API endpoint for AI import payloads (e.g. `http://garage:3900`).
- `AI_PAYLOAD_S3_ACCESS_KEY` – S3 access key for AI payload storage.
- `AI_PAYLOAD_S3_SECRET_KEY` – S3 secret key for AI payload storage.
- `AI_PAYLOAD_S3_BUCKET` – S3 bucket name for AI payloads (default: `ai-import-payloads`).
- `AI_PAYLOAD_S3_TLS_ROOT_CERT` – optional PEM path of the pinned root CA for `https://` S3 endpoints.

> **Durable storage**: When all three required variables are set, AI import payloads survive API
> restarts. Pending jobs can resume, retries can reload source documents, and succeeded jobs
> continue serving previews.
>
> When `AI_IMPORT_ENABLED` is false, missing S3 variables are acceptable — the API wires
> `infra::ai::UnconfiguredAiPayloadStore`, which refuses every payload operation with
> `503` (never in-memory storage, which would accept payloads and drop them on restart;
> issue #181). When `AI_IMPORT_ENABLED` is true, all three S3 variables must be set or the
> API **fails to start** to prevent silent data loss.

> **Boot sequence**: Garage must be up and provisioned (bucket + access key) before the API
> starts. In dev, `task dev:enable-dev-ai-import` (issue #428) boots the AI overlay
> (`docker-compose.dev.ai.yml`), provisions the buckets/key and writes `.env.dev-ai.local` for the
> host-run API; the base dev Garage stays internal-only without the overlay. During first
> rollout set `PHOTO_GC_DRY_RUN=true` to observe orphan detection logs before enabling deletion.

#### AI payload GC (periodic cleanup)

- `AI_PAYLOAD_GC_ENABLED` – enable periodic cleanup (default: `true`).
- `AI_PAYLOAD_GC_INTERVAL_SECS` – sweep interval in seconds (default: `3600`).
- `AI_PAYLOAD_GC_MAX_AGE_SECS` – only cleanup payloads for jobs older than this (default: `604800` = 7 days).
- `AI_PAYLOAD_GC_BATCH_SIZE` – max terminal-state jobs per run (default: `1000`).
- `AI_PAYLOAD_GC_DRY_RUN` – log-only mode (default: `false`; set `true` for first rollout).

> **AI payload GC**: A periodic worker cleans up Garage payloads for terminal-state jobs
> after the configurable grace period. The worker uses a Postgres advisory lock to prevent
> concurrent sweeps. Set `AI_PAYLOAD_GC_DRY_RUN=true` for the first rollout to observe
> deletion logs before enabling actual cleanup.
>
> **Terminal means unclaimable (issue #181).** The sweep covers exactly
> `succeeded`, `dead_letter` and `payload_unavailable`. `failed` is **never**
> swept — it is the *retryable* backoff state, and sweeping it deleted the source
> document of jobs that were still scheduled to run.
>
> Do not "refine" this to sweep `failed` once `retries >= max_retries`. The claim
> predicates match `status = 'failed' AND (next_attempt_at IS NULL OR
> next_attempt_at <= now())` and **never consult `retries`**, so an exhausted
> `failed` row is still handed to the next worker. Nothing leaks as a result:
> `mark_failed` dead-letters a job in the same statement that exhausts its budget,
> so a `failed` row is by construction one that still has a future.
>
> **The sweep is stateful (issue #206).** Each deleted payload is recorded in
> `ai_import.ai_payload_cleanup`, keyed `(job_id, payload_kind)`, and the sweep
> anti-joins those marks so a job is selected only while it still owes a
> payload. Without the marks the oldest `batch_size` jobs were re-selected on
> every run forever: deletions are idempotent so nothing broke, but the S3
> round-trips were re-paid, the run-history counters re-counted the same
> deletions, and any job behind the `LIMIT` never got swept at all — retention
> silently stopped being enforced. The `LIMIT` is a rate limit, not a horizon.
>
> **Only real deletions may be marked.** A mark hides the payload from every
> future sweep, so it must never outrun the deletion:
> - deleted → marked;
> - **not found → marked** (the goal state holds, and a terminal job can never
>   be re-claimed to recreate the payload, so re-probing it is pure waste);
> - failed → **not** marked, so the next sweep retries it;
> - dry run → **not** marked, or observation mode would permanently hide the
>   very objects it was meant to report.
>
> Marks are flushed *before* the run-history row and *before* the early return
> on the first deletion error, so one failure cannot discard the marks its
> siblings in the batch earned. A sweep must never touch `updated_at` on the
> job row — that column is both the retention clock and the sweep's `ORDER BY`
> key, so writing it there would reset the window it measures.

#### AI import restart recovery (issue #181)

AI import payloads live in Garage (`AI_PAYLOAD_S3_*`), so a process restart does not
lose them. Behaviour per job status after a restart:

| Status | Behaviour |
|---|---|
| `pending` | Runnable; the next worker claims it and loads the source from durable storage. |
| `running` | Its worker is gone; the claim lease expires and another worker reclaims it, releasing the orphaned permit. |
| `failed` | Runnable once `next_attempt_at` is due — the claim predicate ignores `retries`. Payloads are **never** GC'd. |
| `dead_letter` | Terminal; payloads GC-eligible after retention. `mark_failed` lands a budget-exhausted job here directly. |
| `succeeded` | Preview served from durable storage; apply reloads it. GC-eligible after retention. |
| `payload_unavailable` | Terminal and **non-resumable**: never claimed, never retried. |

A worker that cannot load a payload because it is **absent** (`DomainError::NotFound`)
calls `AiImportQueue::mark_payload_unavailable`, which moves the job to
`payload_unavailable` immediately, bypassing the remaining retry budget — every retry
could only re-discover the same absence while consuming a claim and a concurrency
permit. A worker that cannot load it because storage is **unreachable**
(`ServiceUnavailable`) still fails retryably: that is transient, and the bytes may well
still be there. Never collapse these two cases.

The composition root must never hold an in-memory payload store: with AI import
disabled, the composition root wires `infra::ai::UnconfiguredAiPayloadStore`, which refuses every
operation with `ServiceUnavailable` (deliberately not `NotFound`, which would
dead-letter jobs). `MemoryAiPreviewStore` is test-only.

#### AI provider circuit breaker (issue #871)

Two nested retry layers exist and must not be confused:
**in-attempt** (`AI_IMPORT_MAX_ATTEMPT_RETRIES`, per chunk) and **job-level**
(`AI_IMPORT_MAX_RETRIES`, per job). They used to be one knob, which is how one
chunk could cost 25 paid calls.

A **durable** breaker per `(provider, model)` pair sits in front of both:

- **Only `closed` admits a claim.** The filter is one `NOT EXISTS` predicate on
  all four claim paths (`claim_next`, `claim_next_kind` and their reconciling
  variants). `retry_at` is deliberately **not** part of it: it is the probe
  schedule, not a claim gate — filtering on it would lift the filter the instant
  a probe became due and drain the queue instead of running one probe.
- **Only retryable provider failures count.** A revoked key, a bad model or an
  entitlement 4xx is `dependency.auth-failed`-class permanent (#637) and must
  never open a breaker: that would convert one user's misconfiguration into an
  outage for everyone on the endpoint.
- **A held job is `failed` with `retries` unchanged and one attempt row per hold
  *series* (issue #942 W2).** The wire carries an additive `provider_hold`
  (`provider`, `model`, `reason_code`, `state`, `until`, `hold_deadline`,
  `chunks_done`); `last_error` keeps #822's narrative so an older client still
  renders. `provider_hold` is cleared by every other lifecycle write, with
  exactly one exception: the hold-expiry write keeps it with `state = expired`,
  because that marker is the only durable signal separating an expiry from a
  spent retry budget.
  Do not "restore" the pre-#942 rule of appending **no** attempt row: it made the
  most common real provider state (repeated failures → hold) the one state with
  zero diagnosable evidence — `last_error` held a bare problem code and the
  attempt history stayed empty, so a client-timeout hold, an HTTP-status hold and
  a bounded-body hold were indistinguishable from Postgres alone. The row is
  written by the **first** hold of a series (`provider_hold_series_started_at`
  was NULL before it), carries the bounded failure narrative in `error_summary`
  and the fired registered code in `error_code`, and is `retryable = TRUE`
  (a hold resumes; a dead letter does not). "First of the series" is read under the
  row's `FOR UPDATE` lock in its **own** statement: a same-statement `before` CTE
  cannot see a pre-update value (the transaction's own `held` UPDATE is already
  visible to it), so it silently answered "not first" and wrote no row at all.
  A re-hold inside the same series
  appends nothing, and `retries` stays untouched on every path. The sweeper's
  `hold_runnable_jobs` path (a job enqueued while the breaker was already open)
  writes no row — it has no first-hand failure — so a held job may legitimately
  have none. `error_summary` is bounded twice (the classifier's 400-char detail
  and `LEFT(…, 1000)` in the insert), because `mark_held` is a public port method
  and the SQL must be safe on its own.
- **`attempt_no` is not unique per job; both history readers break the tie
  chronologically.** A hold numbers its row `retries + 1` without charging a retry,
  so the next `mark_failed` reuses that number. Ordering by `attempt_no` alone let
  the history `LIMIT` drop the newer evidence and mis-order the tied pair, so
  `list_attempts` and the jobs-list `newest_attempts` window order by
  `attempt_no DESC, created_at DESC, id DESC`.
- **Recovery is a two-stage probe, never elapsed time, and a probe never closes
  (issue #942 W1).** "Elapsed ⇒ closed" would resume paying into a still-broken
  endpoint. The preflight is **capability-accurate** (`probe_capability`,
  `core::ai::ports`), because the former `GET {base}/models` read was blindness
  in two directions: EURouter serves it *publicly* (`200` in 0.2 s for a bogus
  bearer token, so a dead key looked healthy), and a healthy account does not
  prove a healthy `(provider, model)` chat path (`GET /key` `200` while
  `POST /chat/completions` stalled at 120 s — `flap_count` reached 3 in 30 min).
  - `KeyEndpoint` (`eurouter`, `openrouter`): authenticated `GET {base}/key`,
    zero tokens. `200` with positive/absent `limit_remaining` ⇒ **usable**;
    `200` with `limit_remaining <= 0`, `401`/`402`/`403`, any other status,
    transport error or timeout ⇒ **not usable** (the breaker stays `open`).
  - `LocalTags` (`ollama`): unauthenticated `GET {base}/api/tags`, unchanged —
    the hosted deadline-bearing client would leak a token onto a plain-HTTP
    curated origin (CWE-319).
  - `NoPreflight` (the other five): **no** synthetic metadata probe. The elapsed
    window itself grants the single trial; a `200` from any public endpoint must
    never be treated as proof of usability.
  - A usable preflight moves `open → half_open` and grants **one** trial token
    (`provider_health.trial_job_id`), never `closed`. `closed` happens only when
    a real **paid call** answers (`record_success`), which also releases the
    pair's held jobs.
  - While `half_open`, the claim predicate admits exactly the token holder
    (`ph.trial_job_id = job.id`); every other job of the pair stays held. That
    fence is SQL-only for a reason: the in-process gates never see a job id, so
    they admit `half_open` and rely on the claim predicate to name the one job.
  - A trial run uses **0** in-attempt retries (`ProviderGate::attempt_retries`),
    so a broken model costs `1 × request_timeout` per window instead of
    `(1 + AI_IMPORT_MAX_ATTEMPT_RETRIES) ×`. A retryable trial failure re-opens
    the breaker **immediately with `flap_count + 1`** (a paid call failing right
    after a passing preflight is a new incident, not the same outage), which is
    what makes the window escalate instead of oscillating. Trial ownership is
    decided **per paid call**, not per attempt: a chunk loop re-reads it before
    each chunk, so the chunks after the one that closed the breaker get the
    ordinary retry budget back instead of running un-retried on a stale flag.
  - A trial consumed by a **terminal** failure (revoked key, exhausted quota)
    releases the holder **in the same statement that ends the job** (`mark_failed`
    / `mark_payload_unavailable`, fenced on the failing job's id) and leaves
    `half_open` with no holder; the sweeper then grants the next single trial when
    the window elapses (`begin_provider_trial`). Releasing the token touches no
    counter and no `retry_at`, so the pair still costs at most one paid call per
    window. Without that release the pair stayed `half_open` holding a token that
    named a dead job — and since a grant requires `trial_job_id IS NULL`, no other
    held job of the pair could ever run a trial again. The probe never retires or
    terminalizes a job.
  - **A grant needs "no holder" AND "no outstanding probe lease".** `half_open`
    with no holder has two meanings and only one is grantable: a finished probe
    (lease released — grant now) and a probe in flight (lease held — leave the
    transition to it, or its own fenced result clears the token it would stamp and
    grants a second trial in the same window). A **stale** lease is not grantable
    either: the recovery for a hung prober is the takeover branch of
    `try_begin_probe` (`open_breakers.probe_started_at` + `probe_lease_is_live` is
    what lets `run_probes` tell those three apart).
  - **A held-row refresh never delays the trial holder.** `refresh_held_jobs`
    excludes the job named by `trial_job_id`: the grant and the refresh happen in
    the same sweep tick, and re-pointing the holder at `now + min_open(…)` meant
    the trial it had just been granted could not be claimed until the next window.
- **The probe is a task, not a claimed job.** Only `closed` admits a claim, so no
  worker runs for the pair when the probe is due. It runs as lease CAS → request
  **outside any transaction** → fenced result, so a hung probe cannot hold the
  row lock and lock out the takeover its own lease exists to allow.
- **Mid-run abort happens at the chunk boundary.** The in-flight request is not
  aborted (an aborted HTTP request is not refunded), so the overspend bound is
  exactly one chunk per worker.
- **Quota exhaustion has its own code (issue #942 W3).** An upstream
  `402 Payment Required` (EURouter's budget/spend cap) and a `429` whose body
  matches the provider's quota markers both produce
  `DomainError::LlmProviderQuotaExhausted` → `ai-import.provider-quota-exhausted`
  (402), superseding #822 D-X1 / #927's reuse of
  `ai-import.llm-provider-unavailable`. The split is presentation-only: the
  variant stays `is_retryable() == false`, so it dead-letters immediately, and
  `retry_bounded` still refuses to count it toward the breaker — an empty account
  must never open the deployment-wide `(provider, model)` breaker for other
  users (#927's invariant, pinned by
  `provider_gate_tests::a_quota_exhausted_provider_failure_is_terminal_*`).
- **Operability:** the durable row plus the `#871 provider breaker` log marker;
  see `docs/operations/runbooks.md` §16. `GET /v1/health` gains **no** provider
  check (unauthenticated, 2 s timeout, no credential).
- **`GET /v1/ai-import/providers/{provider}/health?model=` is the user-facing
  read of the same facts (issue #942 W4), and it is a DIFFERENT read from the
  probe above — do not merge them.**
  - **The credential is the caller's own**, resolved from *their* `AiConfig`
    rows (`vault_key_id` / `decision_vault_key_id`) →
    `settings_id_from_binding_key` → an ownership check against *their* settings
    binding → the Vault read. The background probe's `donor_jobs` credentials
    are confined to its fleet-wide verdict and must **never** populate this
    response (that would publish another account's verdict and balance). A
    missing, foreign or unreadable binding degrades to
    `credential_configured: false`, never to `404`/`500` and never to an
    existence oracle.
  - **`(provider, model)`-shaped, never a single provider verdict:**
    `ai_import.provider_health` is keyed by the pair. The response carries the
    requested pair, else the caller's configured models, plus every non-`closed`
    row of the provider (an outage that holds the fleet is what a user needs to
    see before starting an import, and a row carries no tenant data).
  - **`trial_job_id` never crosses the wire.** It names a job that may belong to
    another user, so the DTO exposes `trial_granted: bool` instead.
  - **Three-valued budget, never a fabricated `0`:** absent `budget` = the
    provider reports no budget read (or there is no credential to read it with);
    `budget.remaining: null` = the provider answered and reports **no limit**; a
    number = a real figure (including a measured `0`).
  - **`unknown` is a first-class verdict.** No verified endpoint, a transport
    failure or a timeout answers `probe_status: unknown` — never `not_usable`
    (that would render an unmeasured state as a denial, `frontend-flutter`
    AGENTS §1/#816). The *breaker* mapping is the opposite direction and stays
    as it was: `Unknown ⇒ NotUsable` for the paid-call gate, so no money is
    spent on an unknown.
  - **The cache key is `(user_id, provider, vault_key_id)`** with a 60 s TTL
    (`CachedAccountProbe`). Keying by provider alone would serve one user's
    balance to another; including the Vault reference makes a key rotation a
    miss instead of a stale number.
  - **AUTHZ-GATE:** `authorize_credential_role` inside the handler (ADR-027; no
    new `*_in_season` predicate, ADR-035 B2), and `GET /v1/ai-import/configs`
    stays pure Postgres — the health route is the only one that may leave the
    process.

#### Chunk-level resume (issue #871, workstream B)

A retried attempt continues at the first chunk that never completed instead of
re-extracting from chunk 0. The issue's evidence is a 42-chunk document that died
at chunk 25 **three times**: the same ~25 chunks paid for three times.

- **The store.** `ai_import.ai_import_job_chunk` holds one row per completed chunk
  — the parsed `ScriptContext`-shaped result plus that call's usage. The stored
  unit is the **paid call**, which is the only unit that matters for cost. A
  table rather than a JSONB column because one bounded insert per chunk beats
  O(n²) bytes, and because `ai_import_job.updated_at` is load-bearing (retention
  clock, GC `ORDER BY`, ETA anchor) and must not be written once per chunk.
- **The cursor is derived, never stored**: the length of the contiguous stored
  prefix. `MAX(chunk_index) + 1` over `0, 1, 3` would answer 4 and quietly omit
  chunk 2 from the preview; a stored cursor can disagree with the rows after a
  lost write. A row beyond a hole is unreachable (the merge is a prefix walk), so
  it is deleted with `#871 chunk resume hole at <index>`.
- **Every chunk write is fenced by a row LOCK, not a predicate.** Under READ
  COMMITTED a bare `INSERT … SELECT … WHERE status = 'running' AND worker_id = $2`
  reads the job row without a lock, so another session can reclaim the job and
  rewrite `extraction_key` between the read and the commit — and the stale write
  lands anyway. `SELECT … FOR UPDATE` on the job row, and the invalidation path
  takes the same lock in the same order, so the two serialize.
- **The fingerprint is what makes resume safe.** `sha256(document_digest |
  provider | model | sha256(effective prompt) | chunker_version)`; a mismatch
  deletes the whole set and restarts at 0 (`#871 chunk resume invalidated:
  <components>`), because a preview must never mix two chunkings, two models or
  two prompts. The components are stored next to the hash so the log can *name*
  what changed. Bump `core::ai::preview::CHUNKER_VERSION` whenever
  `extract_scenes` changes what a chunk is.
- **Progress and ETA measure from the resume point.** `progress.resumed_from`
  carries "n chunks already stored"; `progress.chunk` keeps its documented
  meaning (1-based index of the last completed chunk **of this attempt**). A
  client derives the rate from `chunk - resumed_from` and the remaining count
  from `chunks_total - chunk` — using the absolute counter would read "25 chunks
  in one second" and then declare a healthy successor chunk stalled.
- **Cost: every paid call is counted once.** The chunk row carries its usage, and
  `ON CONFLICT … DO UPDATE` *replaces* a re-run chunk's usage instead of adding
  it, so the completion snapshot sums all chunks regardless of which attempt paid
  for them. **One case is deliberately uncounted:** a call whose response arrived
  but whose row never persisted (a kill between response and insert). Its spend is
  bounded by one chunk per crash, it appears in no other surface, and it is not
  guessed at.
- **Cleanup.** Terminal transitions (`mark_succeeded`, `mark_payload_unavailable`,
  the dead-letter branch of `mark_failed`) delete the job's chunk rows in the same
  statement; a job that merely backs off keeps them — that is the resume. The
  payload-GC sweep deletes them with the blobs (skipped in dry-run), and
  `dev_reset` registers the table before the job delete.
- A schedule import is ONE extraction unit, so it has no chunk resume; the port is
  only consulted by the script worker.

#### Retry precedence (issue #871, workstream C)

Two nested layers, and **which one wins is a rule, not an accident**:

| Situation | What happens | Why |
|---|---|---|
| A retryable provider failure, breaker still **closed** | `retry_bounded` retries in-attempt, `AI_IMPORT_MAX_ATTEMPT_RETRIES` times (default 2) | a blip is cheap to absorb; the permit stays held (releasing and re-acquiring per retry would let another job interleave between two calls of the same chunk) |
| The breaker **opens** (threshold consecutive failures for the pair) | every held/runnable job of that pair takes the **hold** path; `next_attempt_at` = the breaker's `retry_at` | the whole fleet re-probes at ONE instant instead of a per-job stagger, which is what makes the single CAS prober cheap and recovery fast |
| A **non-provider** retryable failure (mapping DB, payload storage, pricing read model) | the ordinary per-job curve `1 min · 2^retries`, capped at 6 h | that curve was designed for exactly these, and the breaker must not swallow them — they say nothing about the endpoint |
| The **hold expires** (`AI_IMPORT_MAX_PROVIDER_HOLD_SECS`) | `dead_letter` with the provider narrative, `retries` **unchanged**, exactly one attempt row | the document did not fail, the provider did; the operator's "documents that failed" count must not be inflated by infrastructure |

**The permit is held across in-attempt retries and released with the attempt.** A
hold *ends* the attempt, so a waiting job occupies no capacity. The window one
attempt can occupy a permit is therefore a computed number, not a guess:

```
(1 + AI_IMPORT_MAX_ATTEMPT_RETRIES) × (1 + inner_retries) × AI_IMPORT_REQUEST_TIMEOUT_SECS
  + AI_IMPORT_MAX_ATTEMPT_RETRIES × max(30 s, MAX_IN_ATTEMPT_HINT_SECS)
```

with `inner_retries = 2` for hosted providers (`HOSTED_INNER_RETRIES`) and `3` for
Ollama (`OLLAMA_INNER_RETRIES`) — the clients re-request a truncated/malformed
answer *inside* one attempt, so the two layers **multiply**. The backoff term is a
**ceiling over both** the computed cap (`MAX_ATTEMPT_BACKOFF_SECS`, 30 s) and the
server-hint clamp (`MAX_IN_ATTEMPT_HINT_SECS`, 120 s) introduced by issue #926,
because `retry_bounded` sleeps `max(computed, hint)`. With the defaults:
**22 min** hosted, **28 min** Ollama (pre-#926 these were 19/25 min, and a
`const` assertion in `bounds.rs` keeps the ceiling ≥ both clamps).
`AiImportBounds::attempt_worst_case_secs`
is the authoritative rendering and is asserted in `bounds_tests.rs`; the inner
counts are declared in `core` and read by the clients, so the arithmetic cannot
drift from the code it describes.

> **Intentional cost change (D-C1).** The in-attempt retry count dropped from
> **5 to 2** in issue #871. Before the split, one knob governed both layers, so a
> single chunk could cost `5 × 5 = 25` paid calls before anything surfaced, each
> holding a permit for up to `AI_IMPORT_REQUEST_TIMEOUT_SECS`. Three attempts per
> chunk is enough to tell a blip from an outage, and the breaker — not a long
> retry ladder — is what handles the outage. This is a deliberate behaviour and
> cost change, not a regression: an operator who wants the old ladder can set
> `AI_IMPORT_MAX_ATTEMPT_RETRIES`, and `AI_IMPORT_MAX_RETRIES` keeps its job-level
> meaning untouched.

#### Provider retry hints (issue #926)

Every hosted provider we integrate signals a rate limit with `429` plus
`Retry-After` / `X-RateLimit-*`. Since issue #926 that header is **acted on**:
the transport parses it into a `RetryHint`, the classification attaches `wait` to
the failing `DomainError::ServiceUnavailable` as `retry_after`, and the four
schedulers that already exist use it as a **minimum** delay.

**The one rule that must not be broken:** the hint is never slept through inside
the provider call. That call holds an `ai_import.concurrency_permit`, so an
in-request sleep would hold capacity for the hint's whole duration — the
nested-hold anti-pattern #871 removed (25 paid calls / 19–25 min permit-hold per
chunk). The hint propagates **up** as data instead.

| Scheduler | How the hint is used | Clamp |
|---|---|---|
| `workers::retry_bounded` (in-attempt chunk retry) | the wait becomes `max(computed backoff, hint)`; jitter stays on the computed backoff | `MAX_IN_ATTEMPT_HINT_SECS` = **120 s**, because the pause holds a permit |
| `queue::mark_failed` (job-level retry) | `next_attempt_at = now + max(1 min·2^retries, hint)` | **6 h**, the ladder's own literal cap; a larger hint is clamped and logged at `warn` |
| `core::ai::provider_health` (breaker probe schedule) | `retry_at = now + max(open window, hint)` — the probe selector already reads `retry_at <= now()`, so a hint-unexpired pair is not probed | `MAX_PROBE_DEFER_SECS` = `MAX_OPEN_SECS` (30 min): a probe is never deferred beyond the breaker's own maximum window |
| `ProviderHold.until` (hold series) | inherits `retry_at`, so a held job's `next_attempt_at` honours the hint too | bounded by `AI_IMPORT_MAX_PROVIDER_HOLD_SECS` for the whole series |

Notes that keep this honest:

- **No new environment knob.** Both clamps are constants named above; only a
  future *policy* change (not a deployment tweak) would justify a knob, and it
  would need bounds plus startup logging like the existing ones.
- **A hint never changes the classification.** It does not touch the variant,
  the registered code (`ai-import.llm-provider-unavailable`), the HTTP status or
  `is_retryable()`. The *body*, not the header, is what separates an exhausted
  quota from a burst — see "Quota exhaustion vs rate limit (issue #927)".
- **The narrative names the rate limit.** The attempt row's `error_summary`
  says "… asked to wait Ns", and both the text and the typed field come from the
  one `retry_after` input at the classification boundary — `core` builds no
  presentation string (ADR-031).
- **A bad hint is never an error.** An absent, unparsable or absurd header
  degrades to "no hint" (or the one-day `MAX_SERVER_HINT` cap in the parser), and
  the request keeps its ordinary outcome.
- **A hint-less failure never shortens a deferral an earlier hint earned.** The
  `retry_at` write is unconditional, so the deadline is data on the row and
  `BreakerCounters` carries it into the state machine: while it is unexpired the
  probe keeps the later of it and the newly computed time. Without that, the
  60 s open window of the next ordinary `503` would pull a 10-minute rate-limit
  deferral forward and the probe would fire into a provider that is still
  rate-limiting us. An **expired** stored deadline is discarded — nothing is left
  to protect.
- **Not honoured, deliberately:** the decision-scoring pass
  (`decision_scoring::decide_with_quick_retry`) and the pricing-catalog ticker.
  The first carries the hint into the job-level retry but keeps its own single
  fixed pause (its policy is a bounded two-call pass, not a scheduling loop); the
  second has no retry loop at all.

#### Quota exhaustion vs rate limit (issue #927)

A provider `429` is **two conditions**, and only the response body tells them
apart. A rate limit (RPM/TPM) is fixed by waiting; a quota exhaustion is not —
retrying burns paid calls that are answered `429` again, each holding a
concurrency permit for up to `AI_IMPORT_REQUEST_TIMEOUT_SECS`, and then spends
the whole job retry budget to learn what the first response already said.

`client::classify_provider_body(provider, body) -> RateLimitVerdict` decides on
**evidence from the provider's own error text** (the #521 rule: verify before
attributing), and `classify_http_status_rich(…, verdict)` maps the terminal
verdict to `DomainError::LlmProviderQuotaExhausted`. That variant keeps the
**existing** registered code (#822 D-X1: no new code for provider narratives) but
is non-retryable, so the job dead-letters on the first attempt with the provider
code in its narrative.

| Provider | Terminal markers | Everything else on `429` |
|---|---|---|
| `openai`, `neuralwatt`, `opencode`, `opencode-go` | `insufficient_quota`, `credit_balance_exhausted`, `billing_hard_limit_reached` | retryable |
| `gemini` | `perdayperproject`, `per_day_per_project` (the RPD quota id in `error.details[].metadata.quota_limit`) | retryable |
| `openrouter` | `free-models-per-day`, `free_models_per_day` | retryable |
| `eurouter` | *(none — budget caps are `402`, its `429` is plan RPM)* | retryable |
| `ollama` | *(none — self-hosted)* | retryable |

Rules that must not drift:

- **The table is curated `const` data in the transport layer**, next to
  `CuratedProviderUrls`, and is **not** user-configurable — the same trust rule
  as the curated URLs. A new provider ships retryable until its evidence has been
  verified against a live response.
- **The conservative default is retryable.** An empty body, an unparsable one (an
  HTML gateway page), a read that failed, or an unknown code stays
  `RateLimited` + `debug`. A wrong "non-retryable" verdict dead-letters a job a
  retry would have saved; a wrong "retryable" one costs one attempt.
- **The verdict only narrows a `429`.** A `5xx` carrying a quota-looking body is a
  gateway fault and must never dead-letter a job. `402`/`403` keep their existing
  non-retryable rejection (EURouter budget caps, opencode entitlement).
- **`X-RateLimit-Remaining: 0` is not evidence**: an RPM window reaches zero the
  same way. Header-only turnstiles stay retryable; the #926 hint still schedules
  the retry.
- **The body read is bounded in bytes AND in time**
  (`client::MAX_ERROR_BODY_BYTES` = 1 KiB, and a deadline of
  `client::error_body_budget(request_timeout)` = `min(ERROR_BODY_DEADLINE = 5 s,
  AI_IMPORT_REQUEST_TIMEOUT_SECS)` — the knob is configurable down to 1 s, so the
  read can never outlive the request it belongs to; streamed chunk by chunk,
  never `text()`/`bytes()`): a chatty or hostile error page must not stream while
  a permit is held, and a marker behind the bound is deliberately not seen
  (conservative default). Say it as **limiting** the permit hold, not as always
  ending it before the timeout — at the knob's 1–5 s floor the budget equals the
  timeout, so the read may last as long as the request itself.
- **An incomplete read is not evidence.** The reader returns
  `ErrorBody { text, complete }`; an IO error or the deadline leaves
  `complete = false`, which keeps the `429` retryable even when the bytes that
  arrived look like a quota code (a proxy-cut stream may have lost the part that
  changes the meaning). A stream that ends on its own end — or on the deliberate
  byte bound — classifies normally.
- **The narrative names the matched code.** The verdict carries the curated
  marker that fired (`QuotaExhausted { marker }`), so the attempt row says
  `… no quota left (insufficient_quota)` even when a long `error.message` pushes
  the raw code past the 400-character detail truncation.
- **A terminal verdict never moves the breaker counter.**
  `retry_bounded` records a provider failure only for a *retryable* one; counting
  a quota exhaustion would let three of them open the breaker, and the hold that
  follows would park a job that has nothing left to wait for.

#### Scene completeness of an apply (issue #1045, ASD-ST100)

An apply that ends in `done` with `unapplied_outfits: []` is **not** proof that the episode
is complete. `unapplied_outfits` only records outfits the extraction *produced* and the apply
could not bind; a figure the extraction never dressed leaves no entry at all. Measured on the
confidential corpus, one applied episode had 9 of 40 scenes without a synopsis and **85 of
126 cast links without a look**, and both completed applies carried zero
`continuity_selections` while offering 42 and 29 selectable gaps — the client left each gap
unselected, which by design means "no look", and the planner then had nothing to put in
`unapplied_outfits`.

`core::ai::completeness` is the single derivation. `scene_completeness(&ScriptApplyPlan)`
returns one `CompletenessGap` per violated item, in plan order and in field order:

| `CompletenessField` | Violated when |
|---|---|
| `Synopsis` | the scene applies without a non-blank synopsis (whitespace-only is blank — the extraction writes `" "` for a synopsis it could not ground) |
| `Cast` | the scene applies with no cast member at all. A genuinely cast-free scene is a legitimate outcome — the acceptance manifest must then declare it, because a deliberate omission and a lost one look identical in the read model |
| `CastLook` | a cast member of the scene has no planned outfit, so the apply writes no beat for that figure. `character`, `offered_candidates` and `offered_for_review` distinguish "the reviewer left an offer unselected" (actionable) from "the server had nothing script-grounded to offer" (an extraction defect) |
| `ShootingDay` | the scene applies unscheduled |

Rules that must not drift:

- **`ScriptApplyPlan.offered_gaps` is the only authority on what was offered.** It is filled
  by `plan_scene_apply` from `continuity_candidates` — the same derivation
  `validate_continuity_selections` accepts a selection against — so the report can never
  advertise a candidate the apply would refuse. Do not re-derive the offer list at another
  seam.
- **Report, never enforce — at the API.** The verdict rides the terminal result
  (`ApplyImportSummary.unresolved_completeness` on `apply_result`), it is not a gate. A blank
  synopsis or an unscheduled scene can be a legitimate reviewer decision, and rejecting the
  whole apply for one incomplete row would discard the complete ones and re-charge a paid
  import. `ensure_script_applyable` keeps the pre-review gate (unresolved *uncertainties*).
  The CORPUS GATE is the deliberate exception (2026-12-10): `tests/features_corpus_live`
  asserts cast, looks and shooting day on the READ MODEL as blocking conditions, because the
  corpus is curated and a gate that stays green while 101 of 126 cast links stay undressed is
  not a gate. For `Synopsis` it instead states the API's own accepted rule (issue #1106, the
  #1081 stub class): a blank synopsis is accepted exactly when the apply's verdict names the
  scene under `field = "synopsis"`, never silently; a scene WITH a synopsis must carry a
  `synopsis_score` in `0.0..=1.0`. The two stances do not conflict — the API keeps accepting an
  incomplete apply, and the acceptance suite refuses to call it good.
- **Never infer completeness from `unapplied_outfits`.** Branch on
  `ApplyImportSummary::is_complete()` (both lists empty), and let an acceptance test assert
  `unresolved_completeness` is empty *and* that the public API reads agree.
- **`Update` rows are checked like `Create` rows** — a re-applied row writes the same
  `SceneDetails`, so skipping updates would pass exactly the rows a corpus harness re-reads.
- **A schedule apply reports `[]`**: a merge writes no scenes of its own.

#### Every undressed cast figure is offered a look (issue #1108, ASD-ST100)

The live corpus sweep left 23–28 of 40–43 scenes with an undressed cast figure
in every document, even after the reviewer picked every offered candidate. Two
classes were invisible: a first appearance has no prior outfit, so
`continuity_candidates` offered nothing for it, and `outfit_continuity_gaps`
skipped scenes without plausible action while `scene_completeness` still
counted their cast as undressed.

- **`undressed_cast_gaps` is the complete dressing gap set**, in preview order,
  with no action filter. `outfit_continuity_gaps` stays the paid Decision-Model
  eligibility subset (`has_plausible_action`) and is derived from it.
- **A first appearance offers its scene context.** With no prior outfit, the
  only script-grounded candidate is the scene's own `Kontext-Look (<location>)`
  (the same look Option B produces — no pieces). With no location the list
  stays empty; an invented option is never offered.
- **Pass 2 pays only for plausible-action scenes.** A scene without action gets
  a non-blocking `outfits` uncertainty carrying the deterministic candidates
  (or the no-location note) with no Decision-Model call. The runner is called
  even when no Decision Model is configured or its initialization failed, and
  after a paid failure or lost claim it still emits those deterministic offers
  for every remaining undressed gap — the picker never goes empty while
  `offered_gaps` advertises a candidate.
- **Every stored offer is rebuilt against the FINAL preview** (after this
  pass's confident continuations/inferences attached), because that is the
  state `validate_continuity_selections` derives `undressed_cast_gaps` and
  `continuity_candidates` from. Paid decisions keep the original pre-attachment
  evidence; a paid Option-C confidence is carried onto the rebuilt candidates.
- **The preview report and the apply gate share one derivation.**
  `validate_continuity_selections` and `offered_continuity_gaps` both read
  `undressed_cast_gaps` + `continuity_candidates`, so a candidate the
  completeness verdict reports is exactly one the apply accepts.
- **`DraftOutfitCandidate.character_identity` addresses the gap figure**
  (additive, serde-default; `None` on previews stored before it). The client
  pairs an inferred-only offer directly by that key; a legacy inferred-only
  list without it stays an Option-B notice. Client version 1.16.1.

Rules that must not drift:

- **The corpus gate stays the oracle:** after the reviewer picks the first
  offered candidate of every gap, every figure in every scene wears a look —
  do not weaken `every figure in every scene wears at least one look` to make a
  run green.
- **The paid gate is still design D1:** an outline stub must never trigger a
  Decision-Model request; its candidates are deterministic only.
- **`offered_candidates: []` on a `cast_look` gap is the unresolvable signal**
  (no prior look and no scene location); never fill it with a fabricated option.
- **A blank extracted `location` is backfilled from its chunk heading (issue
  #1113).** The heading states the place (`I/T - NOTAUFNAHME / SCHOCKBOX 1`),
  so the worker fills a blank/whitespace model `location` on the first,
  heading-owned row of a chunk (`parse_location_from_heading`). A non-blank
  model value is never overridden; a heading stating no place stays `None` (the
  gap stays the honest unresolvable signal above).

#### A scene that arrives without a TL;DR or a cast (issues #1081, #1089, ASD-ST100)

The extraction used to accept a scene with no `summary` in silence: the row reached the preview with
`summary: null`, `synopsis_score: null`, no uncertainty and no log line. Measured over three runs of
the same `292.pdf` across **two provider families** (`glm-5.3-flash` 32/40 and 31/40, `deepseek-v4.1-flash`
27/40 scenes with a synopsis), the affected scene numbers moved from run to run except
`#10`, `#14`, `#39` — which are affected in all three.

**What it is not** (checked, do not re-investigate): not the #758 heading-rebuild fallback (no
`chunk produced no scenes` line in any run), not the #668 meta-summary guard (`synopsis_score` was
`None`, so the guard never ran for those rows), not a lost summary in the #1023 fold
(`merge_folded_row` fills a `None` summary from the folded row), and not truncation at the output
budget — `summary` sits BEFORE `characters`/`outfits` in the response schema, so a
`finish_reason=length` answer would lose the cast, while every affected row carried cast and day.

**The measured split** (two causes, two answers):

| Cause | Share | Answer |
|---|---|---|
| the model answered `null` on a block that STATES prose | ~half | ONE bounded re-request of the same chunk, then report |
| the block states no prose at all — a **cross-cut stub** (`Tag 1`, cast list, `Wechselschnitt mit Bild <n>`, `***`) | ~half | nothing: `null` is the correct answer, and the apply's `CompletenessField::Synopsis` names the row |

The corpus measurement that separates them: over the five corpus scripts (209 scene chunks), with
the cast-list and cut-reference lines EXCLUDED (see below), the stubs state at most **13** alphabetic
words of body text, while the SHORTEST real action block states **40** — nothing in the corpus falls
in between. `SUMMARY_PROSE_MIN_WORDS = 24` (`core::ai::block_body_states_prose`) sits in that gap.

The exclusion is not threshold tuning, it is the fix for a real counterexample: a stub that lists
**thirty** cast names and states no action passed a naive word count, so the worker paid for a repair
it could never satisfy and then reported a gap that was not one. `is_cast_or_reference_line` therefore
skips a day marker (`Tag 1`), a COMPLETE cut/picture reference (every alphabetic word from
`im/wechselschnitt/mit/szene/bild/foto` plus a number — so an action sentence that merely mentions a
cut or opens with `Foto …` keeps counting) and a numbered cast entry: at most five words, **no colon**
and **no sentence terminator** after the ordinal (`1. JULIA: Bleib bitte hier.` is short numbered
DIALOGUE; `2 Männer betreten den Raum.` is a short numbered ACTION sentence — both count).

**Two gates, two questions** (`block_body_states_prose` vs `block_body_states_action`): the paid
re-request needs `SUMMARY_PROSE_MIN_WORDS` (24) action words, while the REPORT needs only one action
SENTENCE. A four-word scene (`Ben prüft die Kostüme.`) is not worth a call but its blank TL;DR is
still a model gap the reviewer must see — and the note says which of the two happened (a re-request
that came back empty vs a block below the paid threshold, where no request was bought at all).

The sentence evidence is read ACROSS lines (`Ben prüft die` / `Kostüme.` is one sentence) and case is
evidence in neither direction (`JULIA RENNT LOS.` is a sentence). Measured on the same corpus: exactly
the **23** cross-cut stubs state no sentence at all — only names between markers, no terminator — and
no chunk with an action sentence falls below the paid threshold, so the two gates agree on every
measured document.

Rules that must not drift:

- **One definition of "the row has a summary"**: `core::ai::has_summary` (whitespace-only is blank,
  exactly like `CompletenessField::Synopsis`). Do not re-derive it per consumer.
- **The re-request is bounded, identical, and FIELD-DRIVEN (issue #1089 lever 3).** It sends the SAME
  `LlmChatRequest`, is never retried again, and its billed requests go on the job ledger like any
  other paid call. It fires only for prose blocks — paying for a stub would buy nothing.
  What the ONE call FILLS is `workers::REPAIRABLE_FIELDS`, not just `summary`: today the TL;DR and
  the scene's **cast**, and a new required field joins that list without adding a call. What the one
  call BUYS is still `needs_summary` alone — a cast-only gap is repaired for free whenever a TL;DR gap
  already bought the call (both are the same under-answering behaviour, so they co-occur), while
  letting a cast gap buy its own call would add up to one extra call per prose chunk, unmeasured
  money nobody has justified. `characters_retried` vs `character_gaps` in the job log is the pair
  that would decide it. Every field of the first answer that is NOT a repairable gap stays
  authoritative, and a field the re-request could not fill is reported under its own name
  (`Uncertainty.field = "summary"` / `"characters"`), never hidden behind the field that bought the
  call. A repaired cast is a normal cast: it still passes `verify_draft_characters` (#1080) and the
  category ladder below, so junk cannot ride in through the seam.
- **Rows are matched by IDENTITY, never by position** (`workers::retry_row_for`). The two answers
  are independent model outputs, so a multi-row chunk can answer `[A, B, C]` and then `[A, C, B]`; a
  positional copy would hand B the TL;DR of C. A wrong summary on the wrong scene is worse than a
  blank one, because the blank one is reported and the wrong one is silent. Match on the
  `scene_number` the document states, accept it only when the reply states it exactly once, and
  otherwise leave the row missing so the gap report names it. Position stands in for identity ONLY
  when the document's own scene index RECONCILED the cut (`identity_reconciled`: index read and equal
  to the cut count, no `SceneIndex`-vs-body drift, distinct numbers) AND the first answer is a single
  row. `one_scene_per_block` alone is not that statement — it only asks whether every chunk carries
  SOME number, a number can be read out of a body heading, and the flat-text seam declares no index
  at all. Whenever the condition does not hold, nothing is copied: the row stays blank and the gap is
  reported. The common case therefore rides the row's own `scene_number`; a document that prints no
  index whose model also omits the number gets a reported gap instead of a guess
  (`an_unnumbered_repair_is_not_copied_positionally_into_an_unreconciled_chunk`).
- **The repair is persisted, and replayed** (`StoredChunk::repair`, migration
  `20261211000001_ai_import_chunk_summary_repair`). It is a SECOND paid call for the same chunk, so it
  cannot live in `payload` — that column stays the first paid call's parse, which is what the merge
  folds. A resume replays the stored repair instead of buying it again, the pair `(payload, repair)`
  reproduces a repaired preview with no re-run, and `NULL` means "no repair attempted yet" (every
  older row), which takes the paid path exactly as a fresh chunk does.
- **A ledger write for a repair is NOT best-effort** (the #970 doctrine). The repair itself may fail
  without failing the job, but its billed requests must reach the job ledger — a resumed attempt reads
  its prior calls from there, so a silently missing entry under-reports a chunk that was paid for.
  The failure fails the attempt, like the primary path's — and the usage is NOT silently dropped:
  it first gets its own write window (`record_attempt_usage`, the bounded idempotency-keyed route the
  in-flight-chunk path uses before a hold, i.e. a second set of attempts against a database that may
  have recovered), and only then does the attempt fail. Continuing silently was round 1's defect;
  failing with the number unrecorded was round 2's. Both windows take the SAME idempotency key
  (`append_billed_calls_with_retry(…, key)`): the dangerous shape is not a failed write but a
  COMMITTED write whose acknowledgement is lost, and a fresh key in the second window would append
  the same usage twice (test:
  `a_lost_ledger_acknowledgement_does_not_double_count_the_repair`).
- **When BOTH windows fail before committing, the usage is parked, not lost (issue #1093).** The
  job row and its ledger are the same Postgres, so a `append_billed_calls_with_retry` whose last
  retry fails hands the calls to the **durable usage spool** — `AiUsageSpool` (reached through
  `AiPreviewStore::usage_spool`), one object per idempotency key under
  `ai-import/{job_id}/usage-spool/` in the SAME object store as the payloads, i.e. a different
  service. Every attempt drains it into the ledger (`workers::drain_usage_spool`) BEFORE it seeds
  the accumulator from `recorded_billed_calls`, appends each entry under ITS OWN key, and releases
  it only after that append committed. Idempotency is therefore per ENTRY, not per "last key":
  each stored ledger entry carries the `ledger_key` that appended it and the append asks the ledger
  (`EXISTS … entry->>'ledger_key' = $3`) before the transient `progress->>'partial_usage_key'`
  slot — the slot alone could not make a REPLAYED OLDER key a no-op, which is exactly what a drain
  after a hard outage produces (and a failed release produces it a second time). A dead-lettered
  job is never claimed again, so the drain also runs once, best-effort, immediately AFTER a park
  (`record_attempt_usage`): the three append retries carry no backoff, and a PostgreSQL that
  recovers before the caller's terminal `mark_failed` would otherwise leave the entry spooled
  forever (test: `a_ledger_that_recovers_inside_the_attempt_receives_the_parked_usage_at_once`).
  When an append window has an UNFILTERED sibling under the same key, the second window must pass
  the same list — a zero-usage response is still a billed call, and the key guard makes a shorter
  second write permanent. Do not regress
  either half: a ledger append that skips the spool loses accounting silently, and a spool drain
  that skips the per-entry key double-counts a paid call. A spool write that fails too is the only
  remaining loss, and it is `tracing::error!`-logged with both errors. The same seam carries an
  in-flight chunk's orphaned usage before a hold (#970) and the zoning pass (#1013) — one write
  path, no special case.
- **The reply is folded under the RECONCILED flag** (`identity_reconciled`, not `one_scene_per_block`):
  folding merges extra rows into the chunk's own row — including their SUMMARIES — so on an
  unreconciled chunk the fold itself could hand A the summary of B and the identity match would then
  copy it faithfully. Keeping the reply's rows distinct is what lets the matcher see that A is still
  blank (`a_second_numbered_row_in_the_retry_does_not_leak_its_summary_into_the_first`).
- **A stamped row's number is the DOCUMENT's**: the preview overwrites the first row's
  `scene_number`, so a row the model numbered 13 inside the document's scene 12 becomes scene 12 —
  and a reply numbered 13 may therefore not match it (review round 7).
- **The matcher refuses every ambiguous identity** (`workers::retry_row_for`, review rounds 1–5):
  the number must be unique among the RETAINED rows as well as in the reply (two rows claiming 12 are
  not an identity), a positional match needs RAW single-row answers on both sides plus a reconciled
  cut, and even then the reply must not state a number that contradicts the document's.
- **The gap is reported, not enforced.** `UNCERTAINTY_FIELD_SUMMARY` (`"summary"`) as a
  `DroppedRow` uncertainty naming the chunk index and heading: non-blocking, so the apply still
  runs. The job-level warn line carries `gaps` and `retried_filled`, which is the rate to watch.
  The previous stopgap — nothing at all — is not an option: a quarter of an episode's cards
  rendered blank and nothing said why.
- **A guard-nulled meta-summary is reported too.** `penalize` only explains the blank when a scoring
  pass actually ran; with no decision model configured the row used to reach the preview as
  `summary: null` + `synopsis_score: null` + no note — the same silent blank this change removes. So
  the gap report is not gated on `penalize`; the NOTE names the #668 guard as the cause, and the
  score stays `None` (unscored) versus `Some(0.0)` (scored and guard-nulled).
- **`None` and `Some(0.0)` stay distinguishable end to end** (#722 §3.2): `None` = the row has no
  summary / no scoring pass ran; `Some(0.0)` = the guard nulled a meta-summary, i.e. it WAS scored
  and found bad. The client renders no stars vs `★☆☆☆☆`. A fix that filled `Some(0.0)` to silence
  the gap would lie. Regression tests:
  `decision_scoring::tests::an_unscored_synopsis_stays_none_and_a_sanitized_one_scores_zero`
  (the scoring branch) and `decision::tests::synopsis_score_degrades_honestly` (the formula).
- **Forensics: the chunk answers are already durable.** `ai_import.ai_import_job_chunk` stores the
  raw parse per chunk (`chunk_store`), so a run's affected scene numbers are reproducible from that
  run's own rows; the `summary` uncertainty and the warn line name the chunk index, which is the
  join key. A stored answer that predates this fix still lacks its summary, so a resume re-runs the
  bounded re-request for that chunk — once per affected chunk, not once per attempt: the repair is
  stored with the chunk (`StoredChunk::repair`) and replayed by the next attempt.
- **The residual is the stub class, and it is deliberate.** `292.pdf` scenes 10, 14, 27 and 39 (the
  ones the field report saw in every run) are cross-cut stubs, and the only way to give them a
  synopsis would be a fabricated summary — which is a lie the #607/#668 prompt work exists to
  prevent. Since issue #1106 the corpus gate states the SAME accepted rule as the API instead of
  failing a state the API accepts by design: a blank synopsis is accepted **only when the apply's
  `unresolved_completeness` verdict names the scene under `field = "synopsis"`** (#1081's
  summary gap). A blank the verdict does NOT name is still a blocking failure (the silent loss),
  and a scene that HAS a synopsis must carry a `synopsis_score` in `0.0..=1.0` — a blank stub has
  nothing to score, so its absent rating is accepted by the same rule
  (`corpus::blank_synopsis_is_reported`, pinned by `ai_import_corpus_manifest`).

#### The answer references its own cast list (issue #1089, lever 1)

An outfit used to name its figure in free text that had to match a SEPARATELY extracted cast
list. Measured on `292.pdf` with `glm-5.3 @ low`: 20 outfits, of which **6 named a figure the
model's own answer never listed** (`outfits_unlisted_character`), and the whole
`outfits_unlisted_character` spread (0–36 % of outfits) tracks how tightly a model binds the two
lists — not how good it is. That is a representation defect, so the answer schema now references
itself:

- **`DraftOutfit.character_ref: Option<u32>`** — the 0-based position of the figure in the SAME
  row's `characters` list. Additive and optional: a model that does not emit it, and every preview
  stored before the field existed, keeps the free-text contract byte-identically
  (`#[serde(default, skip_serializing_if = "Option::is_none")]`, regression test
  `an_outfit_stored_before_character_ref_still_loads`).
- **`resolve_outfit_character_refs`** (`core::ai::preview`) is the join: it rewrites
  `character_name` from the referenced entry and CLEARS the ref, so every downstream consumer
  (apply, continuity, the reviewer's card) still reads one canonical name and a second call is a
  no-op. A resolving ref WINS over a disagreeing name — a self-reference is the stronger statement,
  and letting the name override it would preserve the defect. An out-of-range ref is IGNORED, never
  a rejection: the answer may number a list it then does not fully emit, and the free-text name
  remains the grounded fallback the existing checks apply.
- **The worker resolves BEFORE the #1080 cast guard.** The indices are the MODEL's own list, and
  that guard drops entries, so resolving afterwards would shift the index and put the look on a
  different figure. The grounding check calls the resolver again for callers that never did (the
  probe), which is free because it is idempotent. Regression test:
  `an_outfit_binds_to_its_character_ref_before_the_cast_guard_drops_debris`.
- **The prompt asks for it** in `<outfits>`: `character_ref` = the 0-based position in this
  scene's `characters`, emitted whenever the figure is in that list. A prompt change is adopted
  only with an A/B on ≥2 models (issue #1089, lever 4) — the A/B is the `AI Import Model Matrix`
  dispatch, and its evidence is the new `outfits_bound_by_ref` column: `outfits_unlisted_character`
  falling is only evidence if the models actually USE the ref.
- **The matrix carries the instrument.** `outfits_bound_by_ref` (probe counter
  `DocumentPass::outfits_bound_by_ref`) counts the outfits whose ref resolved. The six published
  rows carry an EMPTY cell — they were measured before the column existed — and EMPTY means "not
  measured", never zero, so no reader concludes the models refuse the field.

#### LLM debris in the character list (issue #1080, ASD-ST100)

A live import of `292.pdf` (`deepseek-v4.1-flash`, Golden Corpus run
[48496466766](https://github.com/tradem/breakdown-rs/actions/runs/48496466766)) wrote **nine "characters"
into the season that are not names**: punctuation (`:`, `:{`, `,`, `.`), truncated JSON (`}]}],`,
` }`), the extraction's own field vocabulary (`draft_ref`, `name_placeholder` — and `category_name` in
an earlier run of the same document) and a name with a JSON delimiter (`>LEYLA SHERBAZ`). Each became a
`projection_character` row, was cast in scenes, and took part in the completeness verdict as a
`cast_look` gap like a real figure.

**Root cause**: `DraftCharacter.name` is documented as "the name verbatim from the script" and nothing
refused a value that cannot name a person. The pipeline already owned the signal —
`core::ai::preview::identity_tokens` drops every token shorter than two characters, so `:`, `:{`, `.`
and `}]}],` produce an **empty** token list — but only `character_identity` (the case/whitespace fold)
was consulted, and it happily keys a fragment.

**The guard** (`core::ai::names_a_figure`, applied by `core::ai::verify_draft_characters` at the
preview boundary and again in `plan_scene_apply`). A value names a figure only when:

1. it carries no `JSON_DEBRIS` character (`{ } [ ] < >`). The comma, the colon and the quote are
   deliberately NOT in that set — a cast list prints `Müller, Hans`, a cue prints `ANNA:`, and a
   model echoing a value can wrap a REAL name in quotes (`"LEYLA"`);
2. it carries no underscore — a printed name carries none, so every snake_case value is a schema
   field (`draft_ref`, `category_name`) or a prompt placeholder (`name_placeholder`);
3. at least one alphanumeric run of **any** length is not the extraction's own vocabulary
   (`EXTRACTION_VOCABULARY`). Any length, and **case-sensitively**: `M` and `K` are roles a script
   prints, and a cast list capitalises a role (`KIND 1`, `Kind 2`) while the answer's own field names
   are lowercase (`kind`, `draft`, `ref`). Reusing `identity_tokens` here would drop the one-letter
   role, and matching the vocabulary case-insensitively would drop the German child role `KIND` —
   both are the false positive this predicate must never produce (CodeRabbit findings
   r4888650348/r4888650356).

The predicate errs towards keeping the value: a false negative is one junk cast row, a false positive
silently loses a real figure. `Dr. Leyla Sherbaz (8, OT)`, `O'Brien`,
`Anna-Katharina`, `Müller, Hans`, `ANNA:`, `PFLEGER 2`, `KIND 1`, `Kind 2` and `M` all answer `true`;
`LEYLA SHERBAZ` still applies normally while `>LEYLA SHERBAZ` is dropped, so the debris never takes
the real name with it.

Rules that must not drift:

- **Drop, do not fail** — one unusable character must not reject the row or the job. The drop is
  reported as the existing non-blocking `DroppedRow` uncertainty under `field = "characters"`, naming
  the offending value (capped at 40 characters, `workers::bounded_dropped_name`), so the reviewer sees
  that the extraction named something unusable instead of finding it in the cast list afterwards. The
  job-level warn line carries `dropped`, which is the prompt/model regression signal.
- **Per CHARACTER, not per row**: a row that names `LEYLA SHERBAZ` and `:` keeps the figure, its
  category and its looks and loses only the fragment. An outfit of a dropped value is removed by
  `verify_draft_outfits` right after — its figure is no longer listed — and reported under `outfits`.
- **The guard sits in the pipeline, never in the prompt.** A prompt rule ("never list a fragment as a
  name") is an instruction, not a guarantee, and would be untestable; the prompt is unchanged.
- **`plan_scene_apply` keeps a backstop**, because a preview STORED before this fix is immutable and
  re-appliable: it plans no figure for a value that names nobody, so an old preview cannot create the
  debris `Character` either. Second-order effect, by design: a scene whose only "figure" was debris
  applies cast-free and the completeness verdict reports a `Cast` gap for it (contract item 3), which
  is the honest reading — do not paper over it with a placeholder character.
- **Fixtures**: the observed values are pinned in
  `preview_tests::{every_observed_debris_value_names_no_figure, every_printable_name_survives_the_predicate}`,
  the two asymmetries in
  `preview_tests::{the_case_of_a_word_separates_a_role_from_the_answers_field_name, a_one_letter_role_still_names_a_figure}`,
  the stored-preview backstop in `preview_tests::a_stored_preview_fragment_plans_no_character` and the
  preview-boundary behaviour in
  `infra::ai::tests::script_worker_drops_a_cast_value_that_names_nobody`, so a future prompt or schema
  change cannot reintroduce the class unnoticed.

#### Durable apply run (issue #899)

The **apply** used to be request-scoped: `apply_ai_import` awaited
`ApplyWorker::apply_script` in the handler future, so a client that vanished
(Android Doze, Wi-Fi→cellular handover, a closed socket) dropped the future and
the run stopped mid-row. It is now a work item on the job row, exactly like the
preview job.

| Transition | Port method | Writes |
|---|---|---|
| dispatch | `request_apply_run(id, run_id, &ApplyRunRequest)` | `apply_state = requested`, `apply_request` (JSONB), `apply_result = NULL`, the claim (`apply_run_id`, `apply_claim_at`, `apply_run_seq + 1`) |
| worker claim | `begin_apply_run(id, takeover_run_id)` | `requested` → `running` **adopting** the dispatching run id, or a stale `running` → `running` under `takeover_run_id` (the dead owner's writes then fail the fence) |
| success / failure | `complete_apply_run(id, run_id, &summary)` / `fail_apply_run(id, run_id, code)` | `done`/`failed` + `apply_result` (`ApplyRunOutcome`), `apply_progress = NULL`, `apply_run_id = NULL` — owner-fenced, `Conflict` for a displaced run |
| poll | `requested_apply_runs(limit)` | the rows a worker may claim: `requested`, or `running` silent for `ApplyProgress::STALE_AFTER` (the same window the single-flight steal uses) |

Rules that must not drift:

- **The handler never executes a run.** `POST /apply` validates, persists and
  answers `202 ApplyRunAccepted`. Row work happens in
  `api::apply_runner::spawn_apply_run_worker` → `ApplyRunner::run_claimed`.
- **`apply_request` is the reviewer's decision set**, resolved at the API edge
  (target episode/season/block, mapping decisions, group targets, day decisions,
  acknowledgements, continuity selections, the season's category vocabulary, the
  episode labels). The worker must never re-derive it from a projection (CQRS
  boundary) and never read it back out to a client — it is not in the job DTO.
- **The outcome is persisted, not returned.** The terminal frame of
  `GET /jobs/{id}/apply-events` and `GET /jobs/{id}` serve it (`apply_state` +
  `apply_result`); a failed run carries the registered problem **code**.
- **`ApplyProgress` is cleared only by the terminal transitions.** A run killed
  mid-flight leaves `running` + a stale stamp, which the takeover path reclaims —
  do not re-introduce a drop guard on the dispatched path.
- **A live run renews its own claim** (`renew_apply_run`, issue #911). Every
  single-flight predicate above is silence-based, which a *script* apply satisfies
  with its progress frames and a *schedule* apply cannot: it is one merge loop
  over the project's existing scenes and days and publishes nothing, so before
  #911 a schedule run that outlived `ApplyProgress::STALE_AFTER` was taken over
  **while it was still executing**. `ApplyRunner::run_claimed` therefore runs the
  execute future under `infra::ai::with_apply_run_lease` (interval = a third of
  that window). The renewal rides the run's own future instead of a spawned task,
  so it dies with the task and a crashed replica still becomes stealable after one
  window. It writes `apply_claim_at` **only** — never the payload (that would
  invent progress), never `apply_run_seq`, never a `pg_notify` — and `false`
  (displaced, or the run already finished and freed the slot) stops the loop.
  All four silence predicates (both steals, the takeover and the poll) compare the
  **newer** of the payload's `updated_at` and that lease stamp
  (`COALESCE(GREATEST(…, apply_claim_at), updated_at)`), so the renewal also covers
  a script run that is between frames — a schedule run has none at all.
  `ApplyRunState::owner_silence_at` mirrors that `GREATEST`, because the age a
  client reads in the `409` must describe the same decision the server makes.
- **Shutdown joins**: the loop aborts-and-joins its in-flight runs before the
  pool teardown; an interrupted run is recovered by the staleness window, never
  rolled back (the protocol stays idempotent-and-converging).

#### Reasoning effort: the per-pair pin, and how to measure the next model (issues #950, #1079)

A reasoning model that is called with **no** `reasoning_effort` field uses the *provider's* default,
which for the Neuralwatt GLM family is high enough to spend the whole output ceiling on reasoning
and then answer with `finish_reason=length` and `content: null`. `AI_IMPORT_MAX_TOKENS_PER_REQ`
(default 8 192) is then the binding constraint, and **every** import of a real script fails — not
with an extraction problem but with an empty completion.

Resolution is ONE chain, in `infra::ai::workers::resolved_reasoning_effort`: the operator's explicit
`AiConfig.reasoning_effort`, else the curated pin
`infra::ai::provider_registry::default_reasoning_effort(provider, model)`, else no field at all
(send nothing, provider default). Both the script path and the schedule path call it — never inline
a second copy.

**The measured pins.** Only a pair with a measurement belongs in that table; everything else stays
`None` on purpose, so a newly curated model inherits "provider default" and pinning is a deliberate,
evidence-backed edit.

| Pair | Pin | Measured on | Output tokens | Wall clock |
|---|---|---|---|---|
| `neuralwatt/glm-5.3-flash` | `low` | 2026-11-20, nightly run 44700866404 | 7 370 → 1 089 (−85 %) | 25.3 s → 4.4 s (−82 %) |
| `neuralwatt/glm-5.3` | `low` | 2026-12-10, issue #1079 (runs 48590758853, 48592612916) | 22 890 → 870 on ONE chunk (−96 %); the whole 40-chunk `292.pdf` for 15 258 | 113.8 s → 5.1 s per chunk; 119 s for the document |

Notes that matter when re-reading those numbers:

- The `glm-5.3` baseline is **one 4 KB scene chunk** needing 22 890 output tokens — 2.8× the
  production ceiling. That is the mechanism of the outage, not a slow day: the answer was cut off
  before a single content token.
- `minimal` was measured too (765 tokens / 4.7 s vs `low`'s 870 / 5.1 s). The difference is inside
  run-to-run noise (a repeat `low` call of the same chunk returned 540 tokens), so the level the
  model *family* is already pinned at wins on the smaller evidence base.
- Both currents are pinned to the same level; do not "optimise" one without a measurement of both.

**Measuring a new pair** (no code change, no fixture in Git — the probe reads the GDrive folder):

1. `ai-import-nightly.yml` → step "Reasoning-effort probe", driven entirely by repository variables:
   `AI_LLM_PROBE_PROVIDER`, `AI_LLM_PROBE_MODELS`, `AI_LLM_PROBE_EFFORTS` (`default` = send no
   field), `AI_LLM_PROBE_DOC_MODEL`, `AI_LLM_PROBE_DOC_VARIANTS`, `AI_LLM_PROBE_DOC_CHUNKS`
   (`all` or a count), `AI_LLM_PROBE_DOCUMENT` (default `292.pdf`), plus the optional
   `AI_LLM_PROBE_PRICE_{IN,OUT}_PER_MTOK` so the pass reports money.
2. Read the log lines `reasoning-effort row` (per model × variant) and `reasoning-effort comparison`
   (cheapest vs provider default) — the table above is a transcription of those lines.
3. Confirm the full document, not just the first chunk: `AI_LLM_PROBE_DOC_CHUNKS=all` must report
   `chunks_failed=0` **and** `chunks_with_content` equal to `chunks_sent`. A pin that is cheap and
   truncates is worse than no pin. Read the pass line's `chunks_with_content`, never
   `scenes_with_content`: the latter is a SUM over all chunks, so one chunk answering two
   content-bearing scenes and another answering none ties with "one scene per chunk" and the empty
   chunk stays invisible in the aggregate. A chunk that returns no usable row is a chunk that will
   need a paid re-request in production, which is exactly what the pin is supposed to avoid.
4. Pin the winner in `default_reasoning_effort`, extend
   `pinned_reasoning_efforts_name_curated_models_only` (it refuses ids that are not curated), and
   record the numbers in the doc comment above the match — the row without its numbers is not
   reviewable.

`AI_IMPORT_MAX_TOKENS_PER_REQ` is deliberately NOT per model: it is one global cost ceiling, so
raising it for one chatty model would raise the bill for every pair. Prefer the effort pin; a
per-model budget needs its own measurement and its own decision.

**When an effort pin cannot fix a pair**, do not delete the model from the catalogue (issue #1079
acceptance criterion 5) and do not let a failing import be the user's only signal: decide it in
catalogue terms — a capability the client reads — and document the decision next to this table
(issue #1079 note 6).

#### Extraction model parity: the measured band (issue #1089, ASD-ST100)

**Which curated model an operator picks may decide price and latency, never whether the import
works or how good the result is.** That is a claim only a measurement can make, so the matrix and
the band are checked-in artefacts, not prose:

- **`config/ai_model_parity.tsv`** — the cross-model matrix. Its header is `MATRIX_COLUMNS` in
  `crates/integration-tests/tests/ai_llm_smoke_test.rs`, and the file is **written by the probe**
  (`AI_LLM_PROBE_MATRIX_OUT=<path>` appends one row per document pass), never typed from a log: a
  hand-copied row cannot be re-derived, and a transcription error in it is indistinguishable from a
  measurement. `the_checked_in_matrix_matches_the_probe_columns` refuses a checked-in file whose
  header or row width drifts from the probe.
- **`docs/ai/model-parity-band.md`** — what the matrix means, the band per metric with the
  measurement that justifies each floor/ceiling, the variance rule (`n ≥ 2` per model before any
  band decision), and the read-model half. Read it before "tightening" a number.
- **`ModelParityBand` + `band_gaps`** (same probe file) — the numbers and the check. Default is
  **report**: the one outlier has not been brought inside the band yet, and a nightly red for an
  already-named gap teaches everyone to ignore it. `AI_LLM_PROBE_ENFORCE_BAND=1` makes a gap fatal,
  which is what the matrix workflow passes when `enforce_band: true`. The band holds `chunks_failed`,
  `chunks_with_content`, `scenes_with_content`, `draft_ref_grounding`, `character_grounding` and
  `outfits_unlisted_character` — and deliberately NOT `scenes_returned == chunks_sent` (the probe
  counts raw rows before the merge folds them: 39 → 51 rows for the same 40 chunks and the same
  model) nor `scenes_without_characters` (its run-to-run swing on ONE model, 9 → 13, is wider than
  the 1 → 15 spread between models). Both were proposed by the issue and rejected by the second
  run; `band_gaps` has no branch for either, and the refutation is recorded in the band doc.
- **`.github/workflows/ai-import-model-matrix.yml`** — the dispatchable matrix run (no schedule on
  purpose: one 3-model pass measured ≈ $1.19, so the cadence is a decision, not a cron). It runs the
  one-chunk A/B, then one document pass per model, and publishes the probe's own TSV as the summary
  table plus an artifact. A new matrix row is **copied** from that artifact.
- **The corpus gate reports its own half.** `crates/api/tests/ai_import_corpus_live` prints one
  `[corpus-live] end-parameter row` line per document — provider, model and the read-model counters
  (`scenes_without_cast`, `scenes_without_synopsis`, `scenes_undressed`, `scenes_off_single_day`,
  `beats_for_uncast_figures`, `declared_cast_missing`) — and `ai-import-corpus-round-trip.yml` stores
  those lines in the run summary. They are REPORTED, never asserted (the end parameters are already
  asserted; a metric without an accepted band must not turn a paid run red), and they answer the one
  question the probe cannot: a synopsis rate or a looks rate is a property of what was PERSISTED.
  The synopsis row carries a stub bound — 23 of the corpus's 209 scene chunks are cross-cut stubs and
  can never carry a TL;DR, so blank scenes are legitimate only when the apply's
  `CompletenessField::Synopsis` verdict names them.

The two halves are deliberately separate harnesses and cannot be merged: the probe costs one paid
call per chunk and measures the answer, the gate measures the pipeline result. A model inside the
band on one half and outside on the other is a finding, not a contradiction.

Rules that must not drift:

- **Every row carries `run_id` and `measured_at`.** Sampling is not deterministic — the same model
  produced 32/40 and 31/40 synopses on the same document in two runs (#1081), and the same model's
  cast-less scenes swung 9 → 13 and its output tokens 17 488 → 29 196 between the two matrix runs —
  so `n` is part of the statement and a band decision needs `n >= 2` per model, same effort, same
  document. **A metric enters the band only if its run-to-run swing is narrower than the gap between
  models**; that is the test that rejected the two proposed metrics above.
- **Cost is reported, never capped**, and latency parity is not the goal: the band is about
  acceptance and completeness (issue #1089 non-goals).
- **No model is removed from the catalogue** by a band verdict. A pair that still cannot serve this
  prompt family after the levers becomes a catalogue capability the client reads and a config-save
  refusal naming the model (#1079 AC5, #1089 lever 5) — never a silent removal.

#### Which model the nightly sweep runs (issue #1090, ASD-ST100)

`AI_CORPUS_MODEL` is a **repository variable**, so the pin is not in the tree — the decision, its
measurement and its cost are:

| | value | why |
|---|---|---|
| `AI_CORPUS_PROVIDER` | `neuralwatt` | unchanged; the sweep spends the probe credential (`AI_LLM_PROBE_API_KEY`) |
| `AI_CORPUS_MODEL` | **`glm-5.3`** | cheapest model that is INSIDE the band in **both** matrix runs, and the curated Neuralwatt recommendation |
| effort | `low` (implicit) | the sweep sends no effort, so `default_reasoning_effort(Neuralwatt, "glm-5.3")` = `low` applies — exactly the condition the band was measured at |
| cost | **$0.286–0.287 per 40-scene document** (107 s–145 s, 15.6–16.0 k output tokens) | `292.pdf` / 40 chunks / `low`, printed by the probe (`cost_micro_usd`) |

The decision rule is the band's own (issue #1090): **cheapest candidate inside the band, tie broken
toward the curated recommendation.** From `config/ai_model_parity.tsv`, two runs per model:

| model | band gaps (run 1 / run 2) | cost per document (run 1 / run 2) | wall clock |
|---|---|---|---|
| `glm-5.3` | **0 / 0** | **$0.287 / $0.286** | 145 s / 107 s |
| `glm-5.3-flash` | 0 / 0 | $0.294 / $0.351 | 132 s / 229 s |
| `deepseek-v4.1-flash` (the previous pin) | **4 / 3** | $0.594 / $0.610 | 339 s / 334 s |

`glm-5.3-flash` is the nominally cheaper tier and still cost **more** on this document: the probe
charges all three pairs the same 1.45 in / 4.50 out USD per Mtok (so `cost_micro_usd` is a token
count), and the flash tier emitted 17 488 then 29 196 output tokens where the flagship emitted 15 987
then 15 629. `deepseek-v4.1-flash` was the pin before this issue: outside the band on
`draft_ref_grounding` (92 %), `character_grounding` (87 / 89 %) and `outfits_unlisted_character`
(30 % / 36 %) in BOTH runs, for ~2× the money and the slowest wall clock. That is why the old comment
here ("a weak model is arguably the harder test") was wrong in the only way that matters — a model
outside the band does not test the pipeline harder, it makes the acceptance artifact noisy.

Rules that must not drift:

- **The sweep runs a model that is inside the band, or names its gap.** A model outside it turns a
  green night into a statement about that model, not about the change under test (#1081's variance
  class is what the band exists to separate from a regression).
- **The sweep reports which model it measured** — three places, all verbatim: the step's
  `corpus round trip: provider=… model=…` log line, every `[corpus-live] end-parameter row`, and the
  run summary.
- **Changing the pin is a measured decision, not a config edit**: dispatch `AI Import Model Matrix`
  over ≥ 2 runs per candidate, compare against the band, then update (1) the repository variable,
  (2) the comment block beside `AI_LLM_MODEL` in `ai-import-corpus-round-trip.yml`, (3) this table.
  A cheaper tier is not automatically a cheaper night — compare `cost_micro_usd`, not the price list.
- **Nothing here is a catalogue or product default.** `provider_registry`'s curated lists and
  `recommended_model` are untouched by this pin; every candidate stays selectable for operators.
