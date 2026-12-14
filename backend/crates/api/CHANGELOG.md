<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: space-bunny-free (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (neuralwatt) -->
<!-- Co-authored-by: longcat-2.0-free (opencode) -->
<!-- Co-authored-by: hy4-preview (opencode-go) -->
<!-- Co-authored-by: muse-spark-1.3-contributor (opencode-go) -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->
<!-- Co-authored-by: glm-5.3-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->
<!-- Co-authored-by: gemini-4-argon (opencode-go) -->

# Changelog

All notable changes to the `api` crate are documented here. Versioning
follows per-crate Semantic Versioning (ADR-020 D2); this changelog is the
crate-level companion to the release notes generated from conventional
commits (ADR-020 D5).

## [0.77.0] - Unreleased
### Added (issue #1089, lever 5)

- **`422 ai-config.extraction-model-out-of-band`, naming the model.** A new
  registered problem code (`extensions: &["model"]`) refuses an AI-config save that
  introduces an extraction model measured outside the band
  (`docs/ai/model-parity-band.md`): `create_ai_config`/`update_ai_config` translate
  the aggregate's refusal into `ApiError::AiConfigExtractionModelOutOfBand`, so the
  wire carries the offending model ID and a localized detail that names it, instead
  of a generic `domain.validation` after a paid import. New Fluent messages in `de`
  and `en`; `openapi.yaml` gains the `ModelInfo.supports_script_extraction` field and
  the code row. Dependency pins: `core` 0.89.0 → 0.90.0, `infra` 0.99.0 → 0.100.0
  (both places). `frontend-flutter/vendor/breakdown_api` is regenerated from the
  spec by `scripts/regen-client.sh` (client 1.14.1 → 1.15.0).

## [0.76.4] - Unreleased
### Changed (issue #1080)

- **Dependency pins only, plus the regenerated wire DESCRIPTION of one field.** `core` 0.86.0 →
  0.87.0 and `infra` 0.98.1 → 0.98.2 (both places: the normal and the `test-support` dependency).
  The only contract-surface change is the `DraftCharacter.name` description — the character-name
  guard of issue #1080 states its contract where the field is documented — so `openapi.yaml` gains
  prose and nothing else: no route, DTO field, problem code or status code moved.
  `frontend-flutter/vendor/breakdown_api` is regenerated from it with `scripts/regen-client.sh`
  (client 1.14.0 → 1.14.1, see that script's `CLIENT_VERSION`).

## [0.76.3] - Unreleased
### Added (issue #1047, live corpus round trip)

- **The Golden Corpus now round-trips through the public HTTP API, so the
  empty-episode defect has a gate that can see a real script.** The acceptance
  suite of issue #1045 shipped with a hand-written PDF and a model double; its
  harness doc-comment claimed a "live/nightly mode reads the manifest instead" that
  did not exist, and #1047's symptom (three uploaded scripts, three created
  episodes, zero persisted scenes) was therefore never asserted by anything. The
  new `ai_import_corpus_live` test target drives the SAME harness with
  `mode = None`: it uploads each script listed in `config/ai_eval_corpus.tsv` from
  `AI_EVAL_CORPUS_DIR` through the operator's own provider, and asserts what a real
  document can be held to — the manifest's declared scene count reaches the review,
  the review's rows all reach the read model (and not zero), the read model carries
  the manifest's label sequence, every completeness gap names a scene that was
  written, and replaying the same review changes nothing. Test-only change; no
  wire contract, no runtime path. `AI_EVAL_CORPUS_LIMIT` caps the sweep for a
  cheap local run.
- **…and it holds every document to its end parameters, not just its row count
  (2026-12-10).** The five assertions a costume department works from are now on
  the read model: every scene carries a non-blank synopsis (`SceneView.summary`),
  every synopsis carries a Decision Model star rating (`synopsis_score` in
  `0.0..=1.0`), every figure the manifest's `cast=` column declares is present
  **with its declared category**, every figure a scene casts wears at least one
  look in that scene (`outfit_beats`), and every scene sits on exactly one
  shooting day. Hard assertions on a curated corpus: the earlier "only report the
  gap count" leg is gone, because a gate that stays green while figures stay
  undressed is not a gate. The star rating is why the live binding now also
  requires the Decision Model slot (`AI_LLM_DECISION_PROVIDER` /
  `AI_LLM_DECISION_MODEL`; one request per chunk, ~double the sweep, best-effort
  by contract — an unscored chunk is reported per scene number, apart from an
  out-of-range score). Test-only change; no wire contract, no runtime path.
### Added (issue #1047)

- **Twelve expected apply-request refusals answer registered, branchable problem codes instead of
  the content-free `422 domain.validation`.** `POST /v1/ai-import/jobs/{id}/apply` used that one
  code for every malformed request, so the apply card could only render "the apply failed
  (domain.validation)": a reviewer with a 40-row preview had no way to tell which row, group, review
  question or number the server had rejected, and no recovery to try. Each branch now names itself
  and carries the offending entry as a declared S0 extension (all values are client-supplied in the
  request body; no aggregate id, no identity — ADR-031 D4):
  `ai-import.apply-contradictory-outcome` (`edit_distance`),
  `ai-import.apply-duplicate-mapping` (`draft_ref`),
  `ai-import.apply-mapping-count-exceeded` (`mapping_count`, `preview_scene_count`),
  `ai-import.apply-outfit-decision-count-exceeded` (`decision_count`, `preview_outfit_count`),
  `ai-import.apply-episode-group-count-exceeded` (`group_count`, `preview_group_count`),
  `ai-import.apply-duplicate-episode-group` (`episode_ref`),
  `ai-import.apply-unknown-episode-group` (`episode_ref`),
  `ai-import.apply-duplicate-create-number` (`number`),
  `ai-import.apply-unknown-acknowledgement` (`scene_index`, `field`),
  `ai-import.apply-shooting-day-group-count-exceeded` (`day_group_count`,
  `preview_day_group_count`), `ai-import.apply-duplicate-shooting-day-group` (`day_ref`) and
  `ai-import.apply-unknown-shooting-day-group` (`day_ref`). The "too many" branches and the
  self-contradicting submit are 422 (the request exceeds what the immutable preview carries, or
  contradicts itself); the duplicate/unknown branches are 409 (a stale screen). Rendering goes
  through one new
  `ApiError::AiImportApplyInvalidRequest { code, extensions }` arm, so an unregistered code cannot
  be emitted and an undeclared extension field is dropped loudly by the builder rather than put on
  the wire. ADR-031 preserved: clients branch on `code`, and every code has `en`+`de` Fluent text
  plus a golden snapshot.
### Changed (issue #1066)

- **`BootedApp` owns typed shutdown handles, and every supervised loop it holds is joined before
  `serve`/`shutdown` returns.** The 16 `ActorRef`s that used to sit in a
  `Vec<Box<dyn Any + Send + Sync>>` "keepalive" list are gone — that list could hold anything,
  including a bare `JoinHandle` whose `Drop` *detaches* the task, which is exactly how a
  projector outlived the app. Each spawner's `Supervisor` is now adopted into
  `BootedApp::supervisors` at creation, so the boot owns precisely the loops it started, and the
  single `teardown` path stops and joins them after the AI workers (whose commands the projectors
  must still project). `BOOT_LOCK` and the `BootScope` cancellation guard went with the registry:
  the supervisors are locals, so a cancelled boot aborts its own and nobody else's. No public
  signature changed — `build_app`, `BootedApp::serve` and `BootedApp::shutdown` are untouched.
### Changed (issue #1045, stack step 3a)

- **The composition root is a library seam.** `main` used to *be* the composition: the two
  Postgres pools, the SierraDB link, ~30 projectors, the photo/report sagas, the AI worker
  loops and the router were all constructed inline in one ~760-line function, so nothing
  outside the binary could reach the real backend composition. The AI-import acceptance
  harness of issue #1045 has to drive exactly that composition, and re-wiring it in a test
  would be a second composition to keep in sync. `api::composition::build_app()` now performs
  the identical construction and returns a `BootedApp` that owns the router, the state and —
  the part that matters — every supervisor whose `Drop` stops a background task
  (`Vec<Box<dyn Any + Send + Sync>>`, one line per `spawn_*`). `BootedApp::serve(listener)`
  keeps the previous `serve` + graceful-shutdown order: HTTP drains, the AI workers are
  joined in the order `PermitReclaimer::shutdown` requires, and only then are the supervisors
  dropped. `main` is now tracing init → `build_app` → bind → `serve`.
  **Behaviour neutral by construction:** the moved body is byte-identical apart from
  `api::`→`crate::` and the handle bindings losing their underscore (diff-checked: 762 lines
  against 762 lines). No env var, pool size, projector, saga or worker changed.
### Added (issue #1045)

- **The apply result carries the scene-completeness verdict.** `ApplyImportSummary` (the
  persisted `apply_result` served by `GET /v1/ai-import/jobs/{id}` and by the apply stream's
  terminal frame) gains `unresolved_completeness`, mapped straight from the worker's
  `ScriptApplyResult` — no re-derivation at the edge. Additive on the wire with a serde
  default (ADR-021), so a client written before the field existed keeps decoding; a schedule
  apply reports `[]`, because a merge writes no scenes of its own. `openapi.yaml` regenerated.
- **`ApplyImportSummary.completeness_recorded`** says whether that verdict was actually
  recorded. The list above is additive with a serde default, so a summary persisted by an
  earlier release deserializes with an **empty** list — the same value a measured, complete
  run carries. `is_complete()` now requires the flag, so a historical row can no longer
  report a verdict nobody computed (CodeRabbit review, PR #1059). Both apply paths set it;
  a schedule apply reports `true` with an empty list, because "no scenes to check" is its
  verdict. Additive on the wire (ADR-021); `openapi.yaml` and the Dart client regenerated.
### Changed (issue #1004) — dependency pins + pedantic cleanup

- **Consumes `core` 0.86.0 / `infra` 0.97.1 (unreleased) with the borrowed-parameter change**
  and is clean under the newly enabled `clippy::pedantic`. Only private items moved in this
  crate (`report_render_problem` takes `&ReportRenderError`, the hex encoders write into a
  pre-sized `String`), so **`openapi.yaml` is unchanged** and `openapi_drift` passes.

### Changed (issue #1003) — dependency pins only

- Consumes `core` 0.86.0 / `infra` 0.97.1: `DomainError`'s billed-usage ledger is a
  `Box<[LlmCallUsage]>` now (issue #1000 umbrella). The `api` crate never reads those
  fields directly and no handler/DTO signature moved, so `openapi.yaml` is unchanged.

## [0.76.2] - Unreleased
### Changed (issue #1024) — dependency bump only

- Consumes `infra` 0.97.0 / `core` 0.85.0: the AI import's PDF engine is the
  in-process `pdf-inspector` + `hayro` pair, so the deployment no longer needs
  `poppler-utils` and `AI_DOCUMENT_PARSER` defaults to `pdf-inspector` (the
  `spatial` spelling stays accepted as an alias for one release window). No route,
  wire, or `openapi.yaml` change.

## [0.76.1] - Unreleased
### Changed (security)

- **`jsonwebtoken` 11.1.0 → 12.0.0.** The upgrade moves the whole crypto chain
  from `ed25519-dalek 2.2` → `curve25519-dalek 4.1.3` to `ed25519-dalek 3.0` →
  `curve25519-dalek 5.1.0` (satisfying `RUSTSEC-2026-0620`), and from
  `p256/p384 0.13` → `elliptic-curve 0.14` → `crypto-bigint 0.7.11`
  (retiring the `RUSTSEC-2026-0387` ignore outright). No wire or public-API
  change: the `Algorithm` / `DecodingKey` / `Validation` / `decode` /
  `decode_header` surface we use is unchanged.
- Breaking API change adopted: `DecodingKey::from_secret` now rejects an EMPTY
  HMAC key and therefore returns `Result`. Only the two auth test helpers
  construct a secret key directly; production keys come from the IdP's JWKS
  (`DecodingKey::from_rsa_components` / `from_jwk`), which are unaffected.
- `CryptoProvider` resolution is unchanged in practice: with exactly one of
  `rust_crypto` / `aws_lc_rs` enabled, `jsonwebtoken` 12 still selects its
  built-in provider, so no installation call was needed. The full RS256
  sign → decode → verify round trip is covered by `--test contract` /
  `--test auth` (77 tests).

## [0.76.0] - Unreleased
### Added (issue #1013)

- `GET /v1/ai-import/providers/{provider}/vision-models` — the page-image
  catalogue, a sibling of the decision/image model routes (same
  credential-role gate, same pricing enrichment, `pricing: null` on an
  unseeded model). A provider whose catalogue cannot be verified serves an
  EMPTY 200 list, never the text catalogue.
- `ModelInfo.supports_vision` on every catalog response; the new problem code
  `ai-config.vision-model-unknown` with `de`/`en` Fluent texts.
- `openapi.yaml` regenerated; `CLIENT_VERSION` 1.13.0 → 1.14.0 and the Dart
  client regenerated (new `visionModels` operation + `supportsVision` field).

## [0.75.0] - Unreleased
### Changed (issue #1013)

- `GET /v1/ai-import/providers/{provider}/health` lists the configured VISION
  model as a bound `(provider, model)` pair, with the vision credential as its
  binding. Without it the operator saw a healthy text row while the model that
  actually bills the page images stayed invisible (and its outage unreported).

## [0.74.0] - Unreleased
### Added (issue #1013)

- `CreateAiConfigRequest` / `UpdateAiConfigRequest` gained the **Vision slot**
  (`vision_provider`, `vision_model`, `vision_vault_key_id`,
  `vision_zdr_attested`); the update side is tri-state via
  `deserialize_optional_nullable`, so an explicit `null` clears a configured
  slot and an omitted field keeps it. `AiConfigView` returns the slot.
- API-edge credential pre-check for the vision key: same-key reuse is allowed
  only within one provider (409 `ai-config.provider-mismatch`), a distinct key
  must be an owned, active credential of the vision provider (403
  `ai-config.vault-key-forbidden`). `validate_decision_vault_key` and the new
  `validate_vision_vault_key` now share one `validate_secondary_vault_key`
  body, so the two slots cannot drift.
- Five new problem codes with `de`/`en` Fluent texts:
  `ai-config.vision-incomplete`, `ai-config.vision-provider-unsupported`,
  `ai-config.vision-model-empty`, `ai-config.vision-vault-key-empty`,
  `ai-config.vision-vault-key-mismatch`.
- `openapi.yaml` regenerated; `CLIENT_VERSION` bumped 1.11.0 → 1.12.0 and the
  Dart client regenerated, including the tri-state serializer workaround for
  the three vision slot fields.
- Both config-write log lines carry the vision provider/model/key-binding, so
  "did my vision pair reach the backend?" is greppable like the decision triple
  (issue #769).

## [0.73.0] - Unreleased
### Added (issue #968)

- `CreateAiConfigRequest.zdr_attested` (`#[serde(default)]`, `false` =
  unattested) and `UpdateAiConfigRequest.zdr_attested` (`Option<bool>`: omitted
  keeps the stored attestation, `false` revokes it explicitly) carry the
  operator's zero-data-retention confirmation of the provider account.
- `openapi.yaml` regenerated: `LlmProvider` gained `scaleway`/`ovhcloud`/
  `nebius`, `AiConfigView` and both AI-config request DTOs gained
  `zdr_attested` (additive; the Dart client is regenerated at `1.11.0`).

### Changed (issue #968 review)

- `UpdateAiConfigRequest.zdr_attested` is bound to the credential: an update that
  changes `vault_key_id` (or the provider) CLEARS a stored `true` unless the same
  request re-asserts it. The description in `openapi.yaml` states the rule, so
  the contract no longer reads as "omitted always keeps it".

## [0.72.0] - Unreleased
### Changed (issue #960)

- `ShootingSchedule` / `ShootingScheduleRow` gained strictly additive optional
  schema fields (`cast_legend`, `shot_suffix`, `cast_refs`; new
  `ScheduleLegendEntry` / `ScheduleCastMember` / `ScheduleRoleModifier`
  schemas). The wire change is additive; the regenerated Dart client
  (`breakdown_api` 1.10.0) is committed with it.

## [0.71.3] - Unreleased
### Changed (issue #961)

- Composition root: `WorkerDeps` now carries the by-value character read model
  used once per script job for deterministic role resolution; the API's
  dependency pins move to `breakdown_core` 0.78.0 / `infra` 0.89.0. No wire or
  OpenAPI change.

## [0.71.2] - Unreleased
### Changed (issue #959)

- Dependency re-pin only (`breakdown_core` 0.77.0, `infra` 0.88.0): zone-aware
  script segmentation and the structural-plan chunk fingerprint arrive through
  the existing worker wiring, so no `api` code changed.

## [0.71.1] - Unreleased
### Changed (issue #958)

- Composition root: the document-structure adapter is selected once at startup
  from `AI_DOCUMENT_PARSER` (`spatial` default, `docling`, `legacy-pdftotext`)
  and handed to both import worker loops by value. An unknown value, or
  `docling` without `AI_DOCLING_ENDPOINT`, fails startup instead of surfacing on
  the first job. No wire change — `backend/openapi.yaml` is untouched.

### Added (issue #942 W4)

- `GET /v1/ai-import/providers/{provider}/health?model=` — the caller's own
  account usability, remaining budget and the `(provider, model)` breaker rows.
  Credentials resolve strictly from the caller's own `AiConfig` → settings
  binding → Vault (`donor_jobs` credentials never reach this route), the breaker
  list is pair-shaped, `trial_job_id` is published as `trial_granted: bool`, and
  the response is `no-store`.
- New schemas `AiProviderHealthView`, `AiProviderBreakerView`,
  `AiProviderBudgetView` (+ the re-exported `AccountProbeStatus`), so
  `openapi.yaml` gains one path and the Dart client one operation.

## [0.70.1] - Unreleased
### Changed (issue #942 W3)

- Localized `de`/`en` copy and a golden problem document for the new
  `ai-import.provider-quota-exhausted` (402) code. No route or schema change, so
  `openapi.yaml` gains only the `x-code-registry` entry.

## [0.70.0] - Unreleased

### Changed — BREAKING: `jiff` time types in the handler/DTO layer (issue #929, ADR-040)

- Cascading MAJOR from `core` 0.73.0 / `infra` 0.84.0 (ADR-020 D3): request
  and response types that carried `chrono::DateTime<Utc>` now carry
  `jiff::Timestamp`.
- **The HTTP contract is unchanged.** `openapi.yaml` is byte-identical after the
  migration (the `openapi_drift` test sees zero diff), including all 36
  `format: date-time` and 8 `format: date` properties. `utoipa` 6 ships only a
  `jiff_0_2` bridge; it resolves schemas by type name, which jiff 1.x keeps.
- `SceneShoot`'s `start_dt`/`end_dt` are `Option<jiff::Timestamp>` and are
  decoded by `deserialize_opt_instant_or_naive_utc` in `handlers/mod.rs`: both
  canonical RFC 3339 instants (`...Z` and `...+02:00`, converted to the exact
  UTC instant — what `format: date-time` and the generated Flutter client
  emit) and legacy naive wall-clock strings (`YYYY-MM-DDTHH:MM:SS`, pinned to
  UTC) are accepted; out-of-range values are rejected with 422 instead of
  falling back to `Timestamp::now()`. The published schema is unchanged
  (`type: [string, "null"]` + `format: date-time`, via the `jiff_0_2` bridge).
- `cargo deny check advisories` is green again **without** an ignore entry:
  `RUSTSEC-2026-0543`'s temporary ignore is removed.

### Fixed — a leftover `DEV_AUTH_SUB` can no longer defuse `AUTHZ_ENFORCE` (issue #935)

- `AuthorizationState::from_env_or_dev` no longer treats the mere presence of
  `DEV_AUTH_SUB` as dev mode. Its default comes from
  `auth::authorization_enforce_default`, which consults the same variables as the
  auth layer (`dev_auth_active`, `configured_oidc_vars`): log-only only for a
  **clean** dev boot (`DEV_AUTH_SUB` set, no `OIDC_*` variable at all), enforced
  otherwise. A deployment that verifies real OIDC JWTs and merely left
  `DEV_AUTH_SUB` set therefore enforces by default (`403` on policy denial)
  instead of silently dropping to log-only forwarding of block-scoped requests;
  a *partial* OIDC config (`OIDC_AUDIENCE`/`OIDC_JWKS_URL` without `OIDC_ISS`)
  keeps dev authentication but also enforces, so a half-finished OIDC migration
  no longer also downgrades authorization. `AUTHZ_ENFORCE=false` / `0` remains
  the explicit opt-out, in every mode.
- `main.rs` warns at startup (`mixed auth configuration`) when `OIDC_*` and
  `DEV_AUTH_*` are configured at once, describing which family won: with
  `OIDC_ISS` the dev override is ignored (the warning names the ignored
  variables); without it dev auth stays active while the OIDC variables are
  inert (`auth::mixed_dev_and_oidc_config`). The `AuthState` dev/`OIDC_*`
  selection itself is unchanged.

## [0.69.4] - Unreleased

### Changed — dependency pins only (issue #927)

- Pins `breakdown_core` 0.72.0 and `infra` 0.83.0 for the terminal
  `DomainError::LlmProviderQuotaExhausted` variant and the body-aware provider
  classification. **No wire change**: the variant renders the same
  `ai-import.llm-provider-unavailable` code and HTTP 503 as before, so the
  OpenAPI document, the problem registry and the Fluent texts are untouched. The
  attempt history's `retryable` flag is where the difference becomes visible.

## [0.69.2] - Unreleased

### Added — the preview fixture can name a target block, so a seeded preview can be applied (issue #900)

- `POST /v1/__fixtures/ai-import-preview` (test-support only) accepts optional
  `season_id` / `season_number` / `block_id` / `block_number` query parameters.
  All three identifying parts or none: a half-specified target would seed a job
  whose apply could never resolve its block — the state the real upload path
  refuses up front.
- Why: `POST /apply` refuses a block-less job (`ai-import.target-missing`) and
  the target attach authorizes against the season the job was created for, so a
  body-less fixture job could be *looked at* but never *applied*. The issue #900
  attribution benchmark needs the second, so it seeds the target together with
  the preview instead of mutating the job afterwards.
- The harness that consumes it — `scripts/bench-apply-attribution.py` — is the
  reproducible A/B for the pool lever: 49-scene plan, throwaway Postgres +
  SierraDB on spare ports, `PROJECTOR_DATABASE_MAX_CONNECTIONS` `0` vs `20`,
  printing both halves plus the p50/p95 of acquire vs. statement. Its measured
  result is recorded in `docs/operations/runbooks.md` §17 (M4).
- `crates/api/tests/common/mod.rs`: the `FakePorts` queue now persists `target`
  and `source_file_name` the way the Postgres adapter does, instead of
  hardcoding `None` — a fixture's target would otherwise be invisible to every
  test that reads the job back.

## [0.69.1] - Unreleased

### Changed — the read-model writers get their own Postgres pool (issue #900 M3)

- The composition root now opens **two** long-lived DML pools instead of one:
  the app pool (`DATABASE_MAX_CONNECTIONS`, default 20) keeps the request path,
  the AI-import workers (including the apply that takes ≈7 minutes) and the
  reservation reaper, while the projector pool
  (`PROJECTOR_DATABASE_MAX_CONNECTIONS`, default 20) serves only the read-model
  consumers — 16 aggregate projectors, 13 audit projectors and the
  season-seeding event reactor. An apply manufactures the projection backlog the projectors then
  write, so on one shared pool its `reserve → append → confirm` chain queued
  behind its own catch-up; that is the "pool wait dominates" row of issue #900's
  decision table.
- Each pool carries its role as Postgres `application_name`
  (`breakdown-api` / `breakdown-projector`), so `pg_stat_activity` shows the
  split without log correlation. Boot logs both sizes and their sum.
- `PROJECTOR_DATABASE_MAX_CONNECTIONS=0` keeps the pre-M3 topology for the
  still-pending A/B attribution run (measurement only). Sizing rules and the
  "projector lag must not get worse" checks: `docs/operations/runbooks.md` §17
  (M3).
- The knob's minimum is enforced at boot: `0` is the A/B switch and `≥ 20` is
  honoured, while `1..19` is reported and replaced by the default 20 — a
  separate pool smaller than the single one it replaced would leave the
  read-model writers with *fewer* connections than before the split, the one
  outcome the change must not have. Covered by boundary tests for `0`, `1`,
  `19` and `20`.
- No wire change, no dependency change, no new migration; the write paths,
  appends and retry policy are untouched.

## [0.66.0] - Unreleased

### Changed — the reset CLI documents its schema step (#770 follow-up)

- `reset-dev-data --help` gained a `SCHEMA:` block: every phase applies the
  pending PostgreSQL migrations before the plan (through
  `MIGRATOR_DATABASE_URL` when set, else `DATABASE_URL`), `--dry-run` included.

### Added — chunk store wired, `resumed_from` on the wire (issue #871, workstream B)

- Composition root builds `PgAiImportChunkStore` and hands it to both import
  workers.

## [0.65.0] - Unreleased

### Added — the provider breaker is wired (issue #871, workstream A)

- Composition root builds `PgProviderHealth`, the recovery probe and the provider
  watch, and spawns the watch (which hosts both the probe and the hold sweeper).

## [0.64.0] - Unreleased

### Added — `GET /v1/me/capabilities` publishes the two global predicates (issue #816)

- New route in the new `/me` namespace: the caller's own deployment-scoped
  capabilities as booleans — `has_active_credential_role` (settings /
  AI-configuration management, ADR-027) and `has_active_ops_role` (issue #409).
  The client needed it to state "Keine Berechtigung" *before* the tap: the
  credential gate is deployment-scoped and was not on the wire, and the
  season-scoped membership signal is a superset (`wardrobe_supervisor`) that
  also reads a stale scope as a denial.
- **200 with booleans, never 403.** The handler resolves both values through the
  injected `AuthorizationPolicy` — the same instance the middleware enforces
  with — so the report cannot drift from enforcement (the ops arm therefore
  honours `OPS_ADMIN_SUBS`) and a read-model failure surfaces as a server error
  instead of a fabricated `false`. `// AUTHZ-GATE:` on the resolution documents
  that the route *reports* a decision rather than enforcing one.
- Middleware classification: `Authenticated` (equality match on
  `/me/capabilities`, not a `/me` prefix), because a deployment-scoped
  capability says nothing about `X-Active-Block`.
- `backend/openapi.yaml` regenerated: one path + the `MyCapabilitiesResponse`
  schema. Additive for the Dart client (`breakdown_api` 1.4.0 → 1.5.0). No new
  problem code (the registry is unchanged) and no migration: the route reads two
  existing predicates.

## [0.63.0] - Unreleased

### Added — `ai-import.llm-provider-unavailable` reaches the wire (issue #822)

- Fluent messages `de`/`en` for the new code's localized `detail` (the bundle
  coverage test enforces the registry bijection).
- Golden problem document
  `tests/golden/problems/ai-import.llm-provider-unavailable.json`.
- `backend/openapi.yaml` regenerated: the `x-code-registry` entry plus the two
  view doc comments (attribution on `AiImportAttempt.code`, the list read on
  `AiImportJob.attempts`). Doc-only for the Dart client — no schema/property
  moved, so `breakdown_api` keeps its version.

## [0.60.0] - Unreleased

### Changed — the in-flight age now covers a run that published no frame (issue #863)

- `apply_ai_import` derives the refusal's `apply_run_age_seconds` from
  `ApplyRunState::owner_silence_at` instead of the published payload alone. A run
  that claimed the slot and died before its first frame is now aged by its own
  claim instant — the owner-scoped column the steal predicate reads for that
  state — so the client can reach its takeover affordance once the window has
  passed instead of waiting it out with no information. The extension is omitted
  only when the slot reports no claim instant at all (a claim made before the
  column existed), never emitted as `0`.
- `stale_after_seconds` is unchanged (`ApplyProgress::STALE_AFTER`), and the
  refusal keeps its status, code and extension names: no new problem code
  (registry stays at 112) and no `backend/openapi.yaml` change (the new claim
  column is internal to the queue adapter).
- The apply-stream handler's "adapter reports no slot" fallback reports no claim
  instant rather than substituting the job row's `updated_at` (review
  follow-up: a late write from a previous run can advance that column).

## [0.59.0] - Unreleased

### Added — `409 ai-import.apply-in-flight` names the blocking run (issue #805)

- `ApiError::AiImportApplyInFlight { age_seconds, stale_after_seconds }` renders
  the two S1 extensions of the registered refusal, so a client that meets a live
  apply run can tell it from a crashed one instead of waiting blindly. The
  handler catches the claim conflict from `ApplyWriter::apply_script`,
  re-reads the run slot (`apply_run_state`) for the owner's last publication and
  reports `ApplyProgress::STALE_AFTER` as the window — one definition, never a
  copy. A read failure omits the age rather than failing the refusal.
- `backend/openapi.yaml` regenerated (`x-code-registry` only: the extensions are
  untyped on the wire, so the generated Dart client is unchanged).

## [0.58.0] - Unreleased

### Added — `PUT /v1/ai-import/jobs/{id}/target` (issue #829)

- The one write that fills in a block-less job's target. Set-once and
  idempotent: the same block repeated is a `200` no-op, a different one is
  `409 ai-import.target-immutable` with the S1 `existing_block_id`, and a job
  whose apply already recorded rows answers the same code with `applied: true`.
  Only `succeeded` jobs accept a target (`409 domain.conflict` otherwise) and
  only a block of the job's target season (`409 ai-import.scope-mismatch`), so a
  caller authorized in season A cannot point a season-A job at a season-B block.
  The response is the updated job view, so the client learns the new block id and
  the target number from one round-trip.
- Registered code `ai-import.target-immutable` (`409`, S1 `existing_block_id` /
  `applied`) with de/en Fluent copy + golden snapshot; registry count 111 → 112.
- The job-gate scope fix and the apply's `ai-import.target-missing` precondition
  that make the block-less state safe moved **into PR 1** (see that entry), so
  this crate version carries the attach only.

## [0.57.0] - Unreleased

### Added — an AI upload may omit its target block and declare its season (issue #829)

- `X-Active-Block` is optional on both upload routes. When it is absent,
  `X-Declared-Season` becomes REQUIRED and is the upload's authorization scope:
  the handler resolves the season and evaluates
  `authorize_season_result(Action::Write)` on it — the identical season-typed
  predicate the block path evaluates on the block's owning season (the block was
  never the authorization scope, it selected one). The job is stored with
  `block_id = NULL` and a target that names the season and no block; the block is
  attached later. With `X-Active-Block` present everything behaves exactly as
  before, including the #771 declared-season agreement (`409
  ai-import.scope-mismatch`).
- Refusals stay on the established surfaces: neither header → `400` (the message
  now names both), a blank/unparsable declaration → `400` (with no block there is
  nothing to degrade to, unlike the advisory degradation on the block path), an
  unknown season → the registered `season.not-found` `404`, a season the caller
  holds no costume-dept role in → `403 ai-import.forbidden`. The block-less path
  therefore discloses nothing new about season existence: `GET /v1/seasons` is
  `Authenticated`-only and membership-unfiltered already.
- **The block-less state is guarded, not exempt.** Making a block-less job
  reachable would otherwise have opened a live authorization hole: the job gate
  ran the season policy only when a block existed, and `apply_ai_import` calls it
  as its ONLY authorization check — so any authenticated caller could apply into
  an episode of a season they hold no role in. `authorize_ai_job` now scopes on
  the job's TARGET season (the block's season only as the pre-#771 fallback), and
  the apply refuses an unattached target with `409 ai-import.target-missing`
  (S1 `season_id`) instead of skipping the CWE-639 guard. A PRESENT but unreadable
  or unparsable `X-Active-Block` is a `400`, never a silent fall-through to the
  block-less arm (CodeRabbit review).
- `AiImportTarget.block_number` is nullable on the wire (see `core` 0.58.0 →
  0.59.0); generated Dart client regenerated and bumped (`breakdown_api` 1.1.0 →
  1.2.0).

## [0.56.0] - Unreleased

### Added — `block_number` on the AI-import progress and the stored preview (issue #827)

- `AiImportProgress.block_number` and `ScriptContext.block_number` are on the
  wire, both nullable and both additive: the production block the SCRIPT states,
  rendered next to the episodes and kept separate from
  `AiImportTarget.block_number` (the block the import will write into), so a
  client can flag a script/target mismatch before the apply runs.
  `openapi.yaml` is regenerated in the same commit; a client that predates the
  field simply renders the target as the associated block.
- **0.55.3 → 0.56.0** (MINOR).

## [0.55.3] - Unreleased

### Changed — re-pin to core 0.57.1 / infra 0.67.1 and pin the issue #826 preview contract

- Re-pins `breakdown_core` (0.57.1) and `infra` (0.67.1): the canonical
  `characters` uncertainty field and the revised default script prompt.
- New fixture-level case
  `a_recorded_ot_cast_list_and_episode_suffix_preview_carries_no_blocking_uncertainty`
  (`tests/ai_import_fixture_test.rs`, `test-support` builds only): the recorded
  preview of an `(OT)` cast list with `Ep.: 292/15` / `Ep.: 292/16` page headers
  survives the stored-preview pipeline with zero blocking uncertainties, no
  server-side category conflict, an apply gate that passes without a tick, and
  exactly one episode group (`ep:292`).
- No wire change: the preview schema is untouched (the uncertainty `field` is a
  free-form string on the wire), so no client change is needed.

## [0.55.1] - Unreleased

### Fixed — `reset-dev-data` refuses an empty keep-list, asserts the replay and records it (issue #810)

- New `--allow-empty-keep-list` flag (`ResetOptions::allow_empty_keep_list`):
  without it a `business` export whose keep projections hold rows but whose
  streams carry no events aborts **before** the volume drop instead of exporting
  a keep-list that replays nothing.
- `--phase replay` now exits non-zero when it appended fewer events than the
  export expected and prints the recovery command with the backup path; it also
  writes `<backup>/replay-report.json`, which `--phase verify` compares against
  the export and the store.
- `--phase verify` accepts the new replay receipt and `--dry-run` prints the
  keep-list's per-category **event** counts (best effort when SierraDB is
  stopped).
- Consumes `infra 0.67.0`.

## [0.55.0] - Unreleased

### Fixed — the apply stream reports every run, including the ones it never saw (issue #800)

- `classify_apply_run` now takes the run slot (`owner`, `seq`, `progress`) and the
  run counter observed at subscribe time. A run that starts and clears between two
  re-reads leaves no payload behind; the counter delta turns it into the documented
  final `null` frame instead of a silent close that the client interprets as a
  dropped connection (`ai_import.watch_exhausted`).
- A claimed slot without a payload is a run that has **just** started (the claim
  lands before the worker's first frame) and keeps the stream waiting; a stale
  payload still means a dead process, but the heartbeat keeps a live run's payload
  fresh, so "slow row" can no longer look like "dead process".
- The frame watermark includes the run id, so a fast re-apply's frames are not
  dropped as duplicates of the previous run's.
- The apply route documents its `409 ai-import.apply-in-flight`
  (`openapi.yaml` regenerated), and the code carries localized problem copy (de/en)
  plus a golden snapshot.

## [0.54.0] - Unreleased

### Added — `GET /ai-import/jobs/{id}/apply-events` (issue #762)

- A dedicated SSE stream for the **apply run** of a preview. The job stream
  cannot carry it: an apply runs against a job that is already `succeeded`, so
  the job stream has closed by the time it starts.
- Same contract as the job stream — snapshot-first, push via the queue
  wake-up port, identical anti-buffering headers, and the same handler-internal
  AUTHZ-GATE (ownership + active piece-dept role) evaluated before the stream
  opens.
- The stream ends on the run's own end signal (the worker clears the payload)
  and is defensively bounded: it waits while no run started yet (a client
  subscribes a moment before its `POST` lands) and treats a payload older than
  `ApplyProgress::STALE_AFTER` as finished, so a crashed apply cannot pin a
  connection open.
- `backend/openapi.yaml` regenerated; the Dart client is regenerated from it.
- Consumes `breakdown_core` 0.55.0 and `infra` 0.64.0.
- Public API change: **0.53.0 → 0.54.0** (MINOR; additive route).

## [0.53.0] - Unreleased

### Added — ETA anchor and byte budget on the job wire (issue #762)

- `AiImportProgress` on the AI-import job wire now carries `started_at`,
  `done_bytes`, `total_bytes` and `written_at`, so the job-status screen can
  compute an honest, cadence-based ETA from the job's own frames instead of a
  client-side stopwatch — and measure the elapsed interval on the server's
  clock rather than on however long its own screen happened to be open.
- `backend/openapi.yaml` regenerated (`UPDATE_OPENAPI=1 cargo test -p api
  --test contract openapi_drift`); the Dart client is regenerated from it.
- Consumes `breakdown_core` 0.54.0 and `infra` 0.63.0.
- Public API change: **0.52.0 → 0.53.0** (MINOR; additive wire fields).

## [0.38.1] - Unreleased

### Changed — AI preview wire contract: chunk mood + schedule episode number (issue #721)

- `SceneChunk.mood` and `ShootingScheduleRow.episode_number` on the wire
  (additive, serde-default); `openapi.yaml` regenerated. Consumption-only
  change.
- `breakdown_core` 0.41.0 → 0.42.0, `infra` 0.46.0 → 0.47.0.

## [0.25.0] - Unreleased

### Changed — problem mapping reads `DomainError::code()` (issue #639)

- `domain_error_problem` derives the registry entry from `DomainError::code()`
  instead of a parallel match, so the HTTP problem `code` and the AI-import
  attempt code can never drift.
- `AiImportAttempt` on the wire gains `code`; the utoipa-derived
  `openapi.yaml` is regenerated.
- `breakdown_core` 0.26.0 → 0.27.0, `infra` 0.31.0 → 0.32.0.

## [0.24.0] - Unreleased

### Added — public `GET /v1/health` + AI job retry observability (issue #637)

- Public, unauthenticated `GET /v1/health` rendering a .NET-shaped
  `HealthReport` (Vault reachability + token validity, Postgres, SierraDB,
  Garage): `200` for `Healthy`/`Degraded`, `503` for `Unhealthy`. The route is
  classified `Public` by `requirement_for` and exempt from the auth/authz
  middleware.
- `AiImportJob` on the wire gains `next_attempt_at` and `attempts`; the
  utoipa-derived `openapi.yaml` is regenerated.
- `breakdown_core` 0.25.0 → 0.26.0, `infra` 0.30.0 → 0.31.0.
- New public route + types: **0.23.0 → 0.24.0** (MINOR).

## [0.23.0] - Unreleased

### Added — `GET /v1/characters/{id}/appearances` (issue #621)

- Per-character role extract: the character's scenes in script order, each
  with the character's own ordered costume beats (`Vec<CharacterAppearanceView>`
  on the wire). utoipa-derived `openapi.yaml` plus a regenerated Dart client.
- The route is `Authenticated` at the middleware (a narrow exception to the
  block-scoped `/characters/*` default) with a handler-internal
  `// AUTHZ-GATE:` over `has_active_costume_role_in_season`: `403` on denial,
  `404` for an unknown character.
- `breakdown_core` 0.24.0 → 0.25.0, `infra` 0.29.2 → 0.30.0.
- New public route + types: **0.22.2 → 0.23.0** (MINOR).

## [0.22.2] - Unreleased

### Changed — dependency re-pin only (issue #521)

- `infra` 0.29.1 → 0.29.2 (AI provider HTTP clients now send a descriptive,
  configurable `User-Agent` instead of reqwest's generic default; no `api`
  code, route, contract or `openapi.yaml` entry changes).
- No `api` API change: **0.22.1 → 0.22.2** (PATCH).

## [0.22.1] - Unreleased

### Changed — dependency re-pin only (issue #607)

- `infra` 0.29.0 → 0.29.1 (the embedded default AI-import script prompt no
  longer asks the model to comment on an empty outline-style block; no `api`
  code, route, contract or `openapi.yaml` entry changes).
- No `api` API change: **0.22.0 → 0.22.1** (PATCH).

## [0.19.1] - Unreleased

### Fixed — episode/season/block numbering + scene-shoot pair uniqueness enforced at the write boundary (ADR-036, issue #586)

- The advisory API-edge 409 pre-checks keep their exact problem codes; the
  underlying race window (two concurrent creates with the same key could both
  win 2xx with one unprojectable event) is closed infra-side via reservation
  streams — a racing command now answers the same registered 409 before
  touching its aggregate stream. No wire change (no new problem codes, no new
  routes); version bumped for the `infra` re-pin (0.26.0).


## [0.16.0] - Unreleased

### Added — aggregated Soll-Ist report routes (issue #571)

- `GET /v1/seasons/{id}/report/soll-ist` +
  `GET /v1/episodes/{id}/report/soll-ist` and their `.pdf` twins. Both JSON
  handlers and both PDF handlers carry a handler-internal `// AUTHZ-GATE:`
  over `has_active_costume_role_in_season` (season direct; episode via
  episode → block → season): a member who can read every day report can
  read the union — no new capability. Unknown ids answer the registered
  `season.not-found` / `episode.not-found` 404s before the gate; a scope
  with zero shooting days answers `200` with an empty report.
- `requirement_for` arm for the episode route (`Authenticated`, mirroring
  the day JSON reports; the season route is covered by the `/seasons`
  prefix) and the route-coverage inventory rows + total (83 → 87 path
  patterns).

## [0.15.0] - Unreleased

### Added — multi-episode script apply (issue #581)

- `ApplyAiImportRequest.episode_groups` (additive, `#[serde(default)]`):
  per-episode-group reviewer decisions keyed by the preview's group refs
  (`ep:<n>` / `ep-t:<title>`), each targeting an existing episode or a
  NEW one (`create` with number + name from the document's `Ep.:` marker).
  Absent/empty → the single-episode flow (backwards compatible).
- Validation before dispatch: a group the preview does not carry, a
  duplicate group ref, or two groups creating the same number is a 422
  `domain.validation`; a create number already taken in the series is a
  409 `episode.number-already-exists` API-edge pre-check (#404 doctrine —
  `idx_projection_episode_series_number` stays authoritative; the check
  fires before any write, so a 409 creates nothing).
- `ApplyAiImportResponse.created_episodes`: episodes the apply created for
  NEW groups (`0` for a schedule apply or a fully existing-target apply).
- The EU AI Act review gate is preserved: the preview payload carries each
  row's draft episode (which episode every row lands in is visible before
  the single explicit apply dispatch); apply stays one reviewed call.
- `openapi.yaml` regenerated.

## [0.14.0] - Unreleased

### Added — scene costume-beat routes (issue #546)

- Four routes under the existing scene route group (block-membership
  middleware applies — no handler-internal AUTHZ-GATE needed, in contrast
  to #543/#544's Authenticated-only routes):
  `POST /v1/scenes/{id}/costumes`,
  `PATCH /v1/scenes/{id}/costumes/{character_id}/{order}`,
  `DELETE /v1/scenes/{id}/costumes/{character_id}/{order}`, and
  `DELETE /v1/scenes/{id}/costumes/{character_id}` (clear = "no costume in
  this scene"). All return 200 `AggregateVersion`; 404 via
  `series_id_for_scene`, 409 version conflicts, 422 for the new aggregate
  errors.
- New request schemas `AddSceneCostumeBeatRequest { character_id,
  costume_id, note, version }` (deliberately **no** client `order` — the
  aggregate computes it) and `UpdateSceneCostumeBeatRequest { costume_id,
  note, version }`.
- New problem codes 422 `scene.character-not-in-scene` (extension
  `character_id`) and 422 `scene.beat-not-found` (extensions
  `character_id`, `order`) in the `problem_codes!` registry, Fluent texts
  in `de`/`en`, golden snapshots; route-coverage inventory updated (80 →
  83 path patterns).
- `openapi.yaml` regenerated (`UPDATE_OPENAPI=1`); vendored
  `frontend-flutter/vendor/breakdown_api/` regenerated via
  `frontend-flutter/scripts/regen-client.sh`.
- **No version bump:** the pending, still-unreleased 0.14.0 window already
  carries the MINOR bump for issue #543's additive API.

### Changed — apply report distinguishes a refused beat from the ungrounded drop (issue #546 §5.8)

- `UnappliedCostumeReason` gains the additive enum value `beat_rejected`: a
  costume that was created and bound but whose `AddCostumeBeat` was refused
  by the scene (e.g. a concurrent manual edit removed the figure). A
  reviewer now sees "the scene relation is missing" distinctly from the
  plan-time `character_not_planned` drop ("the costume never existed").
- `openapi.yaml` regenerated (`UPDATE_OPENAPI=1`); vendored
  `frontend-flutter/vendor/breakdown_api/` regenerated via
  `frontend-flutter/scripts/regen-client.sh`; Flutter reason copy
  (`aiApplyUnappliedReasonBeatRejected`, de/en) + switch arm in the apply
  screen.

### Added — costume detail edit + delete routes (issue #544)

- `PATCH /v1/costumes/{id}/details/{detail_id}` and
  `DELETE /v1/costumes/{id}/details/{detail_id}` (body `VersionRequest` =
  the costume aggregate's version echo). Both are new public endpoints and
  the new public `UpdateCostumeDetailRequest`.
- Both handlers carry an `// AUTHZ-GATE:` comment and call
  `authorize_costume_scoped` **inside** the handler body — the same seam as
  `set_costume_category` (#543), since the route hangs off
  `Authenticated`/`BlockMember` and the middleware cannot scope a costume to
  a season. The gate runs before dispatch, so a denied caller never reaches
  the command port.
- `PATCH` rejects a body `detail.id` that disagrees with the `detail_id` path
  parameter (422) — forwarding the body's id would let a typo rewrite the
  wrong row.
- `series_id` for the audit trail is resolved at the API edge
  (`series_id_for_costume`); the adapter only forwards the field.
- New problem code `costume-detail.not-found` (404) in the `problem_codes!`
  registry, with Fluent text in `de` and `en` and a golden snapshot.
- **No version bump:** the pending, still-unreleased 0.14.0 window already
  carries the MINOR bump for issue #543's additive API.

### Added — one costume = one category: `POST /costumes/{id}/category` (issue #543)

- New route **`POST /v1/costumes/{id}/category`** (`SetCostumeCategoryRequest
  { category_id: Option<Uuid>, version }`): sets or clears the costume's
  single category. The handler performs the API-edge pre-check of the
  cross-aggregate season invariant **before dispatch** — category exists
  (404 `costume-category.not-found`), not archived (409
  `costume-category.archived`), season in the costume's permitted set
  (repertoire ∪ character season; otherwise 409 **new**
  `costume-category.season-mismatch`, extension `category_id`) — plus the
  handler-internal `// AUTHZ-GATE:` (costume role in ANY season scope of the
  costume, reusing the #532 seam, now `authorize_costume_scoped`).
- New registry entry **409 `costume-category.season-mismatch`**
  (`COSTUME_CATEGORY_SEASON_MISMATCH`), Fluent texts en/de, golden file.
- **Wire break (0.3.x clean cut):** `AddCostumeDetailRequest.detail` becomes
  the new pure-description `CostumeDetailRequest { id, subject, text }` (no
  `categoryId`); `CostumeView` gains `category_id`/`category_name`;
  `CostumeDetailView` loses both. `openapi.yaml` regenerated; the vendored
  Dart client re-generated from it.
- **MINOR bump (ADR-020 D2):** new public route + wire change, re-pin
  `breakdown_core` 0.16.0 / `infra` 0.20.0 — **0.13.0 → 0.14.0**.

## [0.13.0] - Unreleased

### Fixed — settings credential rotate/revoke no longer trust the role alone (issue #555)

- `GET /settings/{id}`, `PATCH /settings/{id}/gdrive` and
  `DELETE /settings/{id}` now enforce **per-binding ownership** at the API
  edge (the only legitimate read-model consumer, CQRS boundary): the
  binding's `projection_settings.owner` (recorded once from the bind
  event's `EventMetadata.actor`, issue #552) must match the authenticated
  caller. A foreign binding — and a legacy row with an unknown owner, which
  fails closed exactly like one — surfaces the new scoped problem code
  **403 `settings.binding-forbidden`** (registered in `problem_codes!`,
  Fluent texts en/de), distinct from the credential-role denial
  `settings.forbidden` so the client can render "this credential is not
  yours".
- The pre-check runs **before** any Vault write and before the command
  dispatch, so a non-owner can neither rotate (replacing and destroying the
  superseded secret) nor revoke (destroying the secret) another user's
  credential, and cannot read its `vault_key_id`.
- Wire tests cover the foreign-owner and legacy-NULL-owner denial on all
  three handlers plus the owner-allowed path.
- `openapi.yaml` regenerated (403 responses on the three settings routes,
  new registry entry). The generated Dart client is unchanged — verified by
  regenerating from the pre- and post-change spec (byte-identical).
- **MINOR bump (ADR-020 D2):** new public `ApiError::SettingsBindingForbidden`
  variant; re-pinned `breakdown_core` 0.15.0 — **0.12.1 → 0.13.0**.

## [0.12.1] - Unreleased

### Fixed — AI config rejects a vault key the caller does not own (issue #552)

- `POST /ai-import/config` and `PATCH /ai-import/config/{id}` (introduced key
  only) now resolve the submitted `vault_key_id` at the API edge (the only
  legitimate read-model consumer, CQRS boundary) and require the binding to
  be owned by the authenticated caller. A foreign-but-valid binding, an
  unknown key, and a legacy binding with an unknown owner all surface the
  new scoped problem code **403 `ai-config.vault-key-forbidden`**
  (registered in `problem_codes!`, Fluent texts en/de) — one code on both
  paths, so the update route cannot distinguish "foreign" from "unknown"
  (no key-existence oracle). Revoked bindings and a key bound to another
  provider keep the #528 collapse into `ai-config.provider-mismatch` 409.
- The AI import worker keeps trusting the stored, edge-vetted
  `config.vault_key_id`; the fail-closed shape validation in
  `AiCredentialResolver` is unchanged.
- `openapi.yaml` regenerated (`SettingsView.owner`, new problem code).
- **PATCH bump (ADR-020 D2):** consumption only — re-pinned
  `breakdown_core` 0.14.0 / `infra` 0.19.0, no new public API: **0.12.0 →
  0.12.1**.

## [0.12.0] - Unreleased

### Added — Scene provenance in the wire contract (issue #517, EU AI Act Art. 50)

- `SceneView` responses (GET scene / scenes-by-episode / scenes-by-day /
  scenes-by-character) gain an additive optional `source` field (`Manual` |
  `AiExtracted { document_id, external_ref, confidence }`) so clients can
  render persistent AI badges — point-of-interaction transparency data, EU AI
  Act Art. 50. `Some(AiExtracted)` marks AI-imported scenes; `Some(Manual)`
  the user-created path; `None`/absent only legacy clients that predate the
  field (serde-`default`-backed, ADR-021 D3/D5 MINOR). `/v1` path version
  stays; `openapi.yaml` regenerated, wire fixture additively allowlisted.
- REST scene creation is unaffected: the handler records `Manual`; AI
  provenance is set server-side only by the import worker.
- **MINOR bump (ADR-020 D2):** additive optional response schema field plus
  re-pinned `breakdown_core` 0.13.0 / `infra` 0.18.0: **0.11.0 → 0.12.0**.

## [0.11.0] - Unreleased

### Fixed — photo upload returns a spurious 404 when the photo projector lags (issue #514)

- `POST /costumes/{id}/photos` previously built its 201 `PhotoView` response
  by synchronously reading the freshly-uploaded photo back from the
  projection (`photo_repo().find_by_id`). With any projector lag the just
  written photo was not yet indexed → `None` → a **404 `photo.not-found`**
  even though `PhotoUploaded` + `PhotoLinked` had been persisted (the write
  side raced the read side; the Flutter client then surfaced #513's generic
  "could not be saved" fallback).
- The handler now builds the 201 `PhotoView` entirely from the
  dispatch/command output: the generated `photo_id`, the request
  `content-type`/`size_bytes`, the `AggregateVersion` echo from
  `PhotoCommands::upload`, and the three `Pending` variants / `exif_stripped_at:
  None` / `binding` per the `PhotoUploaded` event contract (the thumbnail saga
  has not run yet). No photo-projection read-back remains on the upload path, so a
  lagging photo projector can never turn a successful write into a 404.
- Regression: `upload_costume_photo_returns_201_despite_projection_lag` in
  `handler_authz_batch2.rs` — an authorized upload returns **201** (with the
  response asserting it derives solely from the recorded `UploadPhoto`
  command) while `FakePhotoRepo::find_by_id` still returns not-found,
  simulating a frozen photo projector. This test fails on the pre-fix handler
  (404) and passes after.
- No wire-contract/API-surface change (`PhotoView` response schema
  unchanged; `openapi.yaml` untouched). Rides with the open 0.11.0 MINOR; no
  additional bump.

### Added — `AiConfigView` exposes the stored prompt texts (issue #490)

- The `AiConfigView` response schema now includes `prompts`
  (`{string: string}`, keys `script`/`schedule`) alongside `prompt_kinds`,
  so the configured/edit form renders the stored prompt texts and an
  untouched save preserves them. Additive wire field — `/v1` path version
  stays (ADR-021 D3); `openapi.yaml` regenerated.
- **MINOR bump (ADR-020 D2):** new required response field on
  `AiConfigView` plus re-pinned `breakdown_core` 0.12.0 / `infra` 0.17.0:
  **0.10.0 → 0.11.0**.

## [0.10.0] - Unreleased

### Added — AI-config dialog defaults + suggestion contract (issue #471)

- New `GET /v1/ai-import/defaults` reads the deployment's single-source
  prompt defaults (`infra::ai::default_prompts()`, honoring
  `AI_IMPORT_DEFAULT_PROMPTS_PATH`) and serves `{ script, schedule }`
  (`AiImportDefaults`). Gated exactly like the provider/model catalog reads:
  credential-role policy (403 `ai-config.forbidden`) + `AI_IMPORT_ENABLED`
  (404 `ai-import.disabled`) — no new registry codes.
- `GET /v1/ai-import/providers/{key}/models` now flags the curated
  recommendation on each `ModelInfo.recommended` (additive, `#[serde(default)]`
  response field, so pre-flag backends deserialize it as `false`), giving the
  dialog a deterministic suggested model to preselect.
- The defaults endpoint treats a broken/absent `AI_IMPORT_DEFAULT_PROMPTS_PATH`
  (or invalid built-in TOML) as a deployment fault: the prompt-file read/parse
  error is mapped to 500 `http.internal-error` (`map_prompt_defaults_error`,
  reason is log-only), never a client 422; the route's OpenAPI responses
  declare 500 and 503 (the gate's transient membership-repo failure).
  Wire-level authz tests for the defaults gate (allow/deny/repo-failure,
  success shape) in `handler_ai_import_authz.rs`; `openapi.yaml` regenerated
  (new route + `ModelInfo.recommended`).
- **No additional bump:** additive route + additive response field — rides
  with the open 0.10.0 MINOR (same convention as #470/#481).

### Added — scoped AI-import/AI-config error codes for the client's non-forbidden switches (issue #481)

- The AI import upload handlers (`upload_ai_script`, `upload_ai_schedule`,
  and the shared `enqueue_ai_upload` content-type fallback) now reject an
  unsupported document `Content-Type` with the new scoped code
  `ai-import.unsupported-media-type` (415, `ApiError::AiImportUnsupportedMediaType`)
  instead of the generic `http.unsupported-media-type`.
- A missing/oracle-hidden AI import job (`get_ai_import_job`,
  `get_ai_import_preview`, `apply_ai_import`) surfaces the new scoped code
  `ai-import.not-found` (404, `ApiError::AiImportNotFound`) instead of
  `domain.not-found`.
- A stale optimistic-lock `version` on `PATCH /ai-import/config/{id}` /
  `POST /ai-import/config/{id}/revoke` emits the new scoped code
  `ai-config.version-mismatch` (409, `ApiError::AiConfigVersionMismatch`)
  with the typed `expected_version`/`current_version` extensions preserved
  — translated from `DomainError::VersionConflict` at the API edge — instead
  of the generic `concurrency.version-mismatch`.
- The 413 oversize-document surface is intentionally still the generic
  `http.payload-too-large`: the shared pre-handler `Bytes`/body-limit
  extractor rejects an oversized request before the handler runs, so a
  scoped code there would be unreachable in production (client aligns,
  not scoped).
- Wire-level tests: `upload_ai_script`/`upload_ai_schedule` wrong
  content-type → `ai-import.unsupported-media-type`; missing job →
  `ai-import.not-found`; config edit version conflict →
  `ai-config.version-mismatch` (+ extensions) in
  `handler_ai_import_ports.rs`.
- **No additional bump:** additive `ApiError` variants + registry codes —
  rides with the open 0.10.0 MINOR (same convention as #470).

### Added — create-with-repertoire-season costume flow (issue #453)

- `POST /v1/costumes` body extends from empty `{}` to
  `{ season_id: Option<SeasonId> }`: when present, the costume joins that
  season's costume stream while unassigned — the API edge resolves the
  `series_id` audit metadata from the season projection (404 on an unknown
  season, mirroring `create_character`). Combined with the widened
  `list_by_season` union (#453, infra) this restores the UI path to a
  costume's first assignment that the Flutter widget contract
  (`assign-costume-<id>-none` rows) already assumes.
- **No additional bump:** request-body extension (optional field, old
  clients sending `{}` keep working) — rides with the open 0.10.0 MINOR.

### Added — deterministic fault injection for E2E tests (issue #443)

- New cfg-gated module `fault_injection`: a process-global one-shot latch
  armed via `POST /v1/__faults/block-conflict` (test-support builds only)
  short-circuits the FIRST `POST /v1/blocks` with the REAL registry problem
  (409 `block.number-already-exists`) rendered through the standard
  `ApiError` path — byte-identical to the advisory pre-check's conflict.
  The in-session retry passes through to the real handler.
- Entire module (middleware + control route) lives behind
  `#[cfg(feature = "test-support")]` — compile-time absence in release
  binaries. The control route is deliberately NOT in the utoipa derive
  (`openapi_drift` guards this) and the auth requirement classification
  (`/__faults` → `Authenticated`) costs production nothing.
- Motivation: the season-setup-wizard Gherkin partial-failure scenario
  previously arranged failure only client-side; the wizard derives block
  numbers from the projections (`max + 1`), so a real deterministic 409
  needs an injectable server-side failure point.
- 3 latch unit tests + 5 router-integration tests
  (`--features test-support --test fault_injection_test`).
- **No additional bump:** dev/test-only surface with no public API change —
  rides with the open 0.10.0 MINOR.

### Fixed — graceful shutdown joined AI workers twice (found via issue #428)

- `shutdown_ai_import` re-awaited each worker `JoinHandle` after the bounded
  join-budget timeout had already polled it to completion — a completed
  `JoinHandle` re-poll panics the main task ("JoinHandle polled after
  completion"), so every graceful shutdown that joined a worker normally
  (Ctrl-C with AI import enabled) crashed the API instead of exiting cleanly.
  The post-abort join (issue #214 permit-drop proof) is unchanged and still
  happens — only on the abort path, where the handle is genuinely unpolled.
- The join loop is extracted into `join_worker_with_budget` with three
  regression tests (normal completion, worker panic, stuck-worker abort).
- Found while wiring the dev AI-import one-liner (issue #428), which makes
  AI import trivially reachable in host-run dev sessions.
- **No additional bump:** behavior bugfix with no public API change — rides
  with the open 0.10.0 MINOR.

### Added — `ApiError::FeatureDisabled` variant + `ai-import.disabled` code (issue #422)

- The AI import endpoints (`POST /ai-import/{scripts,schedules}`, provider
  and model discovery) return 404 `ai-import.disabled` instead of the
  overloaded generic `domain.not-found` when `AI_IMPORT_ENABLED` is unset —
  the client can now branch on the stable `code` and render a dedicated
  "not enabled here" state without a futile retry affordance (issue #422).
- New `ApiError::FeatureDisabled(&'static str)` variant maps to the new
  registry code through the single problem builder; the three handler call
  sites switched, the disabled-state test now asserts the code, and
  `openapi.yaml` declares the 404 on the two discovery routes (regenerated,
  drift-checked).
- **No additional bump:** additive public-API extension — rides with the
  open 0.10.0 MINOR.

### Added — scoped forbidden `ApiError` variants for the AI/settings gates (issue #470)

- Three new `ApiError` variants map the handler-internal authz-gate denials
  through the single problem builder to scoped per-aggregate codes instead
  of the generic `domain.forbidden`: `AiConfigForbidden` →
  `ai-config.forbidden` (AI-config management create/get/list/update/revoke
  + provider/model discovery, credential-role gates), `AiImportForbidden` →
  `ai-import.forbidden` (AI import job upload block-scope / status / preview
  / apply season-role and ownership gates), and `SettingsForbidden` →
  `settings.forbidden` (settings-credential create/rotate/update/revoke,
  credential-role gates). `forbidden_ai_config()` now renders
  `ai-config.forbidden`; a new `forbidden_ai_job()` renders
  `ai-import.forbidden`; the five settings credential handlers switched to
  `SettingsForbidden`. The `list_ai_import_jobs` visibility filter matches
  the new `AiImportForbidden` variant (foreign/scope-denied jobs are still
  skipped, not surfaced).
- Handler-level tests now assert the scoped codes (issue #470 req. "wire
  contract can't drift again") in `handler_ai_import_authz.rs`,
  `handler_ai_import_ports.rs`, `handler_authz_batch2.rs` and the
  `ai_import_tests.rs` unit; `openapi.yaml` `x-code-registry` refreshed.
- **No additional bump:** additive public-API extension — rides with the
  open 0.10.0 MINOR.

### Fixed — OpenAPI nullability for optional `Decimal` / `NaiveDate` fields (issue #423)

- Regenerated `backend/openapi.yaml` after the core fix (issue #423):
  `CharacterMeasurements` (all seven properties) and `BlockView` /
  `CreateBlock` / `UpdateBlockTimeSpan` date fields now render as
  `type: [string, 'null']` and are no longer listed under `required` —
  the wire contract now matches the runtime serialization (`None` → JSON
  `null`). The previously dishonest, non-nullable contract broke the
  generated Dart client on every character list read with unset
  measurements.
- The regenerated `vendor/breakdown_api` Dart client (frontend-flutter)
  now declares `String?` for all affected fields and omits nulls on
  serialize.
- **No additional bump:** artifact + generated-client change only — the
  public Rust API is unchanged; rides with the open 0.10.0 MINOR.

### Added — `GET /v1/ops/projector-health` ops endpoint (issue #409)

- New deployment-scoped ops surface over the #37 dead-letter + checkpoint
  tables: returns `ProjectorHealthSnapshot` (`dead_letter_count`,
  `dead_letters` bounded by `limit` 1–500 default 100, `checkpoints`).
- Authorization (the #409 decision): handler-internal `// AUTHZ-GATE:` via
  `AuthorizationPolicy::authorize_ops` — active `ops_admin` membership in any
  block **or** the `OPS_ADMIN_SUBS` bootstrap allowlist (comma-separated
  trusted OIDC subs, resolved once at state construction; empty by default).
  Route classified `Authenticated` (`requirement_for("/ops")`); failures map
  to existing registered codes (`domain.forbidden`, `http.bad-query-param`,
  `http.internal-error`) — no new problem codes.
- Ops escalation guard: `invite_member` / `grant_role` reject
  `role: ops_admin` from callers without ops access (403) — block-scoped
  costume roles can never self-escalate into the ops capability.
- `Ports` gains `ProjectorHealthRepo` (+ accessor); `test-support` fakes
  updated. utoipa schemas registered; `openapi.yaml` regenerated.
- Rides with the open 0.10.0 MINOR; no additional bump.

### Fixed — 409 pre-checks for cross-aggregate uniqueness invariants (issue #404)

- `POST /shooting-days/{day_id}/scenes/{scene_id}/scene-shoots`,
  `POST /seasons`, `POST /blocks`, `POST /episodes`: the handlers now check
  the corresponding read-model lookup **before** dispatch (the only
  legitimate CQRS consumer — AGENTS.md §1) and answer a violation with a
  clean 409 (`scene-shoot.pair-already-exists`,
  `season.number-already-exists`, `block.number-already-exists`,
  `episode.number-already-exists`) instead of the old 2xx whose
  `*Created`/`SceneShootPlanned` event became a projector-killing poison
  event (23505). Pre-checks are advisory — the projection unique
  constraints remain authoritative against races. Fluent texts in both
  locales, golden snapshots updated.
- Rides with the open 0.10.0 MINOR; no additional bump.

> **Note (release owner):** this section bundles the entries that accumulated
> under `[Unreleased]`. Two of them were written as “no version bump”
> (#29, test-only) / “PATCH bump” (#270); they ship with the **D3 cascade**
> that the series-scoped audit gate (#342) triggers from `core` 0.10.0, so the
> released version is **0.8.1 → 0.9.0**. The per-entry notes below keep their
> original reasoning. Issue #337 below adds new public routes on top, moving
> the release to **0.10.0**.

### Added — `GET /v1/seasons` series-scoped seasons list (issue #377)

- `list_seasons` serves `SeasonRepository::list_by_series` when `series_id`
  is given and the new `SeasonRepository::list_all` port otherwise, over a
  dedicated `SeasonListParams` (`limit`/`offset` + optional `series_id`;
  sibling scopes stay out of the contract, issue #377 review). Negative
  `limit`/`offset` fail with `400 http.bad-query-param` at the API edge
  (documented as `minimum: 0` in the spec) instead of reaching the
  projection query. No scope parameter is required —
  unlike the episode/scene lists — so the client's parameterless
  `fetchSeasonsList()` reconciliation confirms a created id regardless of
  the series it was filed under, and the full-snapshot cache write
  (`applySnapshot`, which deletes missing ids) stays coherent. The route
  keeps the `Authenticated`-only requirement (`/seasons` prefix already
  classifies that way); no handler-internal auth gate applies, matching the
  sibling collection lists.
- `backend/openapi.yaml` regenerated (`operationId: list_seasons`). The
  wire contract is additive, so the `/v1` path version stays (ADR-021 D1).
  The generated Dart client regenerates Flutter-side (unblocks the client's
  `seasonsListFetch` seam and the 4.1 on-device smoke below seasons).
- New `crates/api/tests/handler_season_list.rs`: unscoped list returns every
  series, `series_id` narrows + number ordering, and an `api_doc()`
  assertion that `GET /v1/seasons` exposes `series_id`. `FakeSeasonRepo`
  gains a map-backed `seasons` store so `list_all`/`list_by_series`
  filter/sort/paginate like the production projector queries.
- Rides with the open 0.10.0 MINOR; no additional bump.

### Fixed — `PATCH /v1/shooting-days/{id}` explicit date/label clear (issue #372)

- `UpdateShootingDayRequest.date` / `.label` are presence-tracked
  (`Option<Option<..>>` with `#[serde(default, deserialize_with = …)]`): an
  absent field means "no update", an explicit JSON `null` (`Some(None)`)
  clears the value (unschedule / rename-to-null), and a value
  (`Some(Some(v))`) sets it. Previously both fields were plain `Option<T>`,
  so serde collapsed explicit `null` and absent identically to `None` and
  every clear fell through to `422 no update field provided` — the
  unschedule/rename-to-null affordance was inexpressible end to end. The
  handler dispatches `Some(date)` (including `None`) to `reschedule` and
  `Some(label)` (including `None`) to `rename`; `order_key` is unchanged.
- `backend/openapi.yaml` regenerated: `date` / `label` are nullable
  (`type: [string, 'null']`), optional, with the three-state semantics in the
  schema description, so the regenerated Dart client can express the clear
  (client regeneration itself stays Flutter-side, per the issue non-goals).
- New `crates/api/tests/handler_shooting_day.rs`: serde three-state cases
  plus handler dispatch cases (reschedule with date, unschedule with explicit
  null, rename with label, rename-to-null, and the 422 no-field case).
- Rides with the open 0.10.0 MINOR; no additional bump.

### Added — AI import discovery routes + typed preview (issue #337)

- `GET /v1/ai-import/config`: the caller's configs, newest-first
  (`ListParams` pagination), behind the credential-role `// AUTHZ-GATE:`.
- `GET /v1/ai-import/jobs`: the caller's jobs, newest-first (`ListParams`
  pagination), owner-scoped with per-row season-gate filtering (denied rows
  are skipped, infra errors propagate).
- `GET /v1/ai-import/jobs/{id}/preview` now serves the typed
  `AiImportPreviewResponse` envelope (`script` / `schedule` / `merged`
  union); corrupt blobs are `422 domain.validation`.
- **MINOR bump (ADR-020 D2):** new public routes + response type:
  **0.9.0 → 0.10.0**.

### Fixed — AI import review follow-ups (issue #337)

- `GET /v1/ai-import/jobs` paginates the gate-filtered (visible) rows: the
  per-row season gate now runs before `LIMIT`/`OFFSET`, so denied rows ahead
  of the window can no longer punch holes into (or empty out) the page. The
  store is scanned in bounded 100-row windows until the visible window is
  full or exhausted.
- `GET /v1/ai-import/jobs` and `GET /v1/ai-import/config` return
  `Cache-Control: no-store` via the shared `no_store_json` helper, matching
  the single-item AI endpoints (`GET …/jobs/{id}`, `…/preview`).
- `GET /v1/ai-import/jobs/{id}/preview` declares the reachable `422
  domain.validation` response for corrupt preview blobs in `openapi.yaml`
  (the Dart client regenerates byte-identical: error-only changes emit no
  client code).
- Rides with the 0.10.0 MINOR above; no additional bump.

### Fixed — Dev-auth fallback gated on OIDC_ISS absence (issue #270)

- `AuthState::from_env_or_dev()` no longer falls back to unverified-token dev
  mode on a partial/misconfigured OIDC config. Dev mode is now entered only
  when `OIDC_ISS` is absent **and** `DEV_AUTH_SUB` is present; when `OIDC_ISS`
  is set, a missing `OIDC_AUDIENCE`/`OIDC_JWKS_URL` fails the boot loudly
  instead of silently disabling token verification. PATCH bump (ADR-020 D2).

### Added — OpenAPI review artifact & drift check (issue #29)

- **Test-only:** `crates/api/tests/openapi_drift.rs` renders `api_doc()` as
  canonical YAML and diffs it against the checked-in review artifact
  `backend/openapi.yaml` (`UPDATE_OPENAPI=1` regenerates). No public API
  change; no version bump.

### Added — `GET /v1/episodes` accepts an optional `block_id` filter (issue #335)

- A dedicated `EpisodeListParams` type carries an optional
  `block_id: Option<BlockId>` query parameter for `list_episodes` only, so
  sibling list operations no longer advertise a filter they ignore (issue
  #335 review). `list_episodes` serves it from the existing
  `EpisodeRepository::list_by_block` port (limit/offset apply per block);
  without `block_id` the handler keeps requiring `series_id` and serving
  `list_by_series`, so existing callers (no filter, `series_id`) are
  unaffected. Missing both `block_id` and `series_id` still fails with
  `400 http.bad-query-param`.
- `backend/openapi.yaml` regenerated (`block_id` is documented only on
  `GET /v1/episodes`). The wire contract is additive, so the `/v1` path
  version stays (ADR-021 D1). No crate version bump.

### Changed — `PlanSceneShootRequest` drops redundant path identifiers (issue #346)

- `POST /v1/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots` no longer
  takes `scene_id` / `shooting_day_id` in the request body: both identifiers
  come from the path only, and the two body/path equality checks (plus the
  `400` mismatch response they produced) are removed. The body is now
  `{ planned_order }` only. The core `PlanSceneShoot` command is unchanged —
  it still carries both ids, populated at the API edge from the path.
- `backend/openapi.yaml` regenerated and
  `frontend-flutter/vendor/breakdown_api/` regenerated (only
  `plan_scene_shoot_request.{dart,g.dart}` change).
- **Pre-release-cleanup exception to ADR-021 (no `/v2`):** the route family
  was only just exported in #344 (issue #333) and no shipped client sends
  these fields yet, so there is no deployed consumer to protect with a
  deprecation window. Once a client ships against a contract, ADR-021
  D2/D3 apply in full. No crate version bump beyond the open 0.10.0.

### Changed — `GET /v1/audit` is series-scoped, not block-scoped (issue #342)

- **Authorization classification (behavior change):** `requirement_for()` now
  returns `Authenticated` for the exact path `/audit`. The journal is filtered
  by the `series_id` **query parameter**, so the caller's active block
  (`X-Active-Block`) is unrelated to the series being read and the previous
  `BlockMember` classification gave false assurance: any caller with an
  active membership in *any* block could read the journal of *any* series.
- `get_audit_history` now performs the membership check itself behind an
  `// AUTHZ-GATE:` comment — `MembershipRepository::has_active_membership_in_series`
  — and returns `403 domain.forbidden` on denial. It fails closed: a
  repository error denies. The predicate is role-agnostic: any *active*
  membership in the series grants access.
- The block-scoped twin `/blocks/{id}/audit` keeps `Requirement::BlockMember`.
- `backend/openapi.yaml` regenerated: the operation documents the `400`
  (missing `series_id`) response alongside `403`, and both descriptions now
  name the actual condition. Additive contract change — the `/v1` path
  version stays (ADR-021 D1).

### Changed — Version cascade (ADR-020 D3)

- **MAJOR (cascade):** re-pinned to `breakdown_core` 0.10.0 and `infra`
  0.15.0; `api` bumps **0.8.1 → 0.9.0**. On its own this change would need no
  bump at all (behaviour + additive contract), but D3 makes every consumer of
  the broken `core` API carry a MAJOR.

### Fixed — Export the served scene-shoot / continuity-photo / wrap / JSON-report routes (issue #333)

- `backend/openapi.yaml` was missing 19 served, `#[utoipa::path]`-annotated
  operations: the `SceneShoot` execution endpoints (plan / replan / get /
  list / start / actual-order / finish / skip), the scene-shoot note endpoints,
  the continuity-photo endpoints, `POST /shooting-days/{id}/wrap`, the three
  JSON report routes (`dispo`, `shoot-day`, `soll-ist`) and `GET /v1/audit`.
  They are now registered in `ApiDoc`'s `paths(...)`/`components(schemas(...))`,
  so the generated Dart client (`vendor/breakdown_api/`) covers them.
- Declared path parameters for all operations whose handler uses a
  single-value `Path(id): Path<Newtype>` extractor (utoipa only infers tuple
  `Path` extractors): this also completes the four pre-existing report routes
  (`dispo.pdf`, `shoot-day.pdf`, `planned-vs-actual.pdf`, `report/archive`).
  `VersionRequest` now derives `IntoParams` so `Query<VersionRequest>` handlers
  document their `version` query parameter.
- **Authorization classification (behavior change):** `requirement_for()` now
  returns `Authenticated` for the JSON report routes (matching their `.pdf`
  twins, which already relied on the handlers' internal `AUTHZ-GATE`) and for
  the continuity-photo routes (they spell the segment `/continuity-photos`,
  which the `contains("/photos")` test missed, so they fell through to
  `BlockMember` although their handlers follow the authenticated-only +
  handler-internal-gate pattern mandated by AGENTS.md §7).
- No Rust public API change; the wire contract is additive, so the `/v1` path
  version stays (ADR-021 D1). No crate version bump.

### Fixed — `POST /v1/costumes/{id}/unassign` declares `VersionRequest` body (issue #336)

- The `unassign_costume` handler deserializes `VersionRequest` (`version` only)
  but the `#[utoipa::path]` annotation declared `UpdateCostumeNotesRequest`
  (`notes` + `version`), forcing generated clients to send a meaningless
  `notes` echo. The annotation now references `VersionRequest`;
  `backend/openapi.yaml` regenerated. No Rust public API change; the wire
  contract sheds an ignored required field, so the `/v1` path version stays
  (ADR-021 D1). No crate version bump.

### Added — Per-operation RFC 9457 error responses in the OpenAPI contract (issue #343)

- Every operation now declares its failure surface with `body = ProblemDetails`
  (rewritten to `application/problem+json` by `api_doc()`), following per-verb
  minimum sets: 422+409 for POST creates, 404+422+409 for PATCH/PUT, 404+409
  for DELETE, 404 for id-addressed GETs, 400 for collection GETs with required
  query params, 403 where an `AUTHZ-GATE` exists. Collection list operations
  also carry an operation `description` naming the conditional scope-parameter
  requirement (`series_id`/`season_id`/`episode_id`; `series_id` only without
  `block_id` on `GET /v1/episodes`).
- New `openapi_drift` regression test: every operation must document at least
  one non-2xx `application/problem+json` response typed as `ProblemDetails`,
  and every declared non-2xx response must carry that typed body.
- `backend/openapi.yaml` regenerated. Docs-only: no Rust public API change,
  no wire behavior change (generated Dart client byte-identical), so the
  `/v1` path version stays (ADR-021 D1). No crate version bump.

## [0.8.0] - 2026-08-23

### Changed — Bump MSRV to 1.98 (issue #257)

- **Breaking (MAJOR, ADR-020 D2/D3):** `rust-version` raised from `1.94` to `1.98` (workspace floor + Dockerfile builder `rust:1.98-bookworm`). Re-pinned to `breakdown_core` 0.9.0 and `infra` 0.14.0 (cascade).

## [0.7.1] - 2026-08-13

### Changed — Publish documentation assets via draft release (immutable releases)

- Re-release to attach the versioned architecture PDF/HTML to the GitHub
  Release: `docs.yml` now creates the release as a draft with the assets
  attached inline and publishes afterwards (`gh release edit --draft=false`),
  because GitHub immutable releases (2025+) reject post-hoc asset uploads
  (HTTP 422) and lock the tag once published. No code changes; version bump
  only (ADR-020 D6, PATCH).

## [0.7.0] - 2026-08-13

### Added — RFC 9457 problem-detail error surface (issue #230)

Every error response is now an `application/problem+json` document with a
stable `{context}.{reason}` code, `trace_id`, typed S0/S1 extension fields
and an `Accept-Language`-localized `detail` (Fluent, `de` default / `en`).
Handlers propagate with `?`; status mapping lives in the single problem
builder (`crates/api/src/problems`) fed by the registry
(`crates/core/src/error_registry.rs`, 73 codes).

- **Breaking:** response bodies change from `{message}` to the problem
  envelope; domain-validation failures return 422 instead of 400 (ADR-031).
  Clients must branch on `code` — see `docs/errors/` for the migration
  guide and the full code catalogue.
- New runtime deps: `fluent`, `fluent-bundle`, `unic-langid`,
  `accept-language` (server-side i18n; core stays dependency-free);
  `indexmap` (registry-woven OpenAPI docs); `http-body-util` promoted from
  dev-dependencies (the `Json` extractor collects limited request bodies).
- Bundle-coverage lint + golden snapshots enforce the surface; the S2
  ast-grep rule bans person identifiers in problem-builder code.
- **Breaking (cascade):** re-pinned to `breakdown_core` 0.8.0 (ADR-020 D3);
  api bumps 0.6.1 → 0.7.0.

## [0.6.1] - Unreleased

### Changed — Persist the declared AI import source format (issue #221)

- `POST /ai-import/schedules` persists the upload's declared format
  (`text/csv` → `csv`, `application/pdf` → `pdf`, `text/plain` →
  `plain_text`) on the job. The schedule worker now routes CSV natively and
  PDF/plain-text through the LLM extraction path; PDF schedules are extracted
  to text before the LLM call, so `application/pdf` schedule uploads work
  end-to-end for the first time.

### Changed — Wire the AI concurrency limiter into the composition root (issue #214)

`main.rs` now constructs the AI import concurrency limiter and workers when
`AI_IMPORT_ENABLED` is set, so the `AI_IMPORT_MAX_CONCURRENT_JOBS_*` ceilings
are actually enforced at runtime and jobs consume capacity through
`AiWorkerRuntime`.

- `PgAiConcurrencyLimiter` is built from `AiImportBounds`, `.spawn_reclaimer()`
  is called, and the `PermitReclaimer` is held for the process lifetime.
- The script + schedule import worker loops are spawned and their
  `JoinHandle`s stored.
- Graceful shutdown is added: `axum::serve(...)` uses `with_graceful_shutdown`
  driven by SIGTERM/SIGINT. On signal the process signals the workers to stop,
  runs the bounded `AiWorkerRuntime::drain()` (bounded by `DRAIN_TIMEOUT`, 15s),
  joins the worker tasks (aborting any that exceed the join budget), drops all
  limiter clones, then awaits `PermitReclaimer::shutdown()`. The whole sequence
  is bounded so shutdown cannot hang.
- The whole path is gated behind `AI_IMPORT_ENABLED`; the default deployment
  is unaffected.

### Changed — No in-memory AI payload store in the composition root (issue #181)

- `main.rs` no longer constructs a `MemoryAiPreviewStore`. When AI payload
  storage is unconfigured (only reachable with AI import *disabled* — the boot
  gate from #174 already refuses the enabled-without-storage combination), the
  AI payload ports are filled with `infra::ai::UnconfiguredAiPayloadStore`,
  which refuses every operation with `503`. The in-memory store accepted
  payloads and dropped them on restart, so a persisted job row could outlive
  its own payload.
- The job-status response can now carry `"payload_unavailable"` for a job whose
  durable payload is gone. Applying such a job already returned `409` (apply
  requires `succeeded`); this makes the reason visible to the client instead of
  it appearing as a generic dead-letter.

### Changed — Re-pin `infra` to 0.12.0

- Consumes the new AI import permit-reconciliation API — `AiImportQueue`'s
  `claim_next_reconciling` / `attach_permit` / `release_claim` and the
  `run_once_with_permit` worker entry points (issue #180). No public API
  change.

## [0.6.0] - Unreleased

### Changed — Idempotent scene scheduling (issue #179)

- `POST /scenes/{id}/shooting-days` now returns `200 OK` with the unchanged
  aggregate version when the scene already links the given shooting day; it
  previously returned `409 Conflict`. This follows the Scene aggregate becoming
  state-idempotent for `ScheduleSceneOnShootingDay`, which is what lets a
  crashed AI schedule-apply converge on retry instead of stranding its
  idempotency mapping. A **stale** `version` still returns `409`, so
  optimistic-concurrency clients are unaffected.
- No `api` code change otherwise: the new `AiImportMappingRepository::reserve`
  method is consumed entirely inside `infra`'s `ScheduleApplyWorker`; only the
  test fake implements it.

### Changed

- Re-pins `breakdown_core` to 0.7.0 and `infra` to 0.11.0 (AI import worker
  leases + owner-fenced lifecycle writes, issue #177). No `api` code change:
  the composition root keeps building `PgAiImportQueue::new` (which now reads
  the lease window from `AI_IMPORT_LEASE_SECS`), and the AI handlers only call
  `record_telemetry`, which is not owner-fenced. The MINOR bump reflects the
  `AiImportQueue` port change surfacing through `Ports::AiImportQueue`: any
  external `Ports` implementor with its own queue must add the `worker_id`
  parameter.

## [0.5.0] - Unreleased

### Changed

- **Breaking (source):** `Ports` now exposes the AI import dependencies
  through the hexagonal seam (issue #176). Seven associated types
  (`AiConfigCommands`, `AiConfigRepo`, `AiImportQueue`, `AiImportMappingRepo`,
  `AiPreviewStore`, `AiDocumentStore`, `AiDocumentSource`) and their accessors
  were added, so every `Ports` implementor must supply them. The three payload
  types are `?Sized` so production keeps its boot-time
  `Arc<dyn AiPreviewStore>` choice (durable S3 vs. in-memory) behind one port.
  The command ports used by the AI apply workers (`SceneCommands`,
  `ShootingDayCommands`, `SceneShootCommands`) gained a `+ Clone` bound —
  the handlers hand owned clones to `ApplyWorker` / `ScheduleApplyWorker`.
- **Breaking (source):** `ProductionPorts::new` takes a single `AiPorts` value
  instead of the seven trailing AI parameters. `AiPorts` is a pure parameter
  bundle (no behavior, no defaults); the composition root in `main.rs` is the
  only caller and behavior is unchanged.
- All twelve AI import handlers (`upload_ai_script`, `upload_ai_schedule`,
  `get_ai_import_job`, `get_ai_import_preview`, `apply_ai_import`,
  `create_ai_config`, `get_ai_config`, `update_ai_config`, `revoke_ai_config`
  and the internal `authorize_ai_block` / `authorize_ai_job` /
  `enqueue_ai_upload` helpers) are now generic over `P: Ports` instead of
  being hard-wired to `AppState<ProductionPorts>`. The routes bind
  `::<ProductionPorts>` explicitly, matching every other handler. Tests can
  now drive the AI routes with fakes — no PostgreSQL-backed adapter required,
  including `apply_ai_import` (the handler that clones the command ports into
  `ApplyWorker` / `ScheduleApplyWorker` and holds the cross-block IDOR gate).
- Removed the inherent `ProductionPorts::ai_*` getters; they are superseded by
  the `Ports` trait accessors of the same names.
- AI import authorization gates (`authorize_ai_block`, `authorize_ai_job`,
  `credential_role_gate`, `list_ai_providers`, `list_ai_models`) now route
  through the `AuthorizationPolicy` held by `AppState` instead of calling
  `membership_repo()` directly (issue #175). `AppState` gains a public
  `authorization_policy: Arc<dyn AuthorizationPolicy>` field, constructed
  once from the membership read model; `main.rs` shares it with the
  middleware instead of rebuilding a second policy. Behavior is preserved:
  `403` on denial, `// AUTHZ-GATE:` comments retained, and read-model
  failures stay mapped errors (never silent denial).
- Re-pins `breakdown_core` to 0.6.0 (fallible policy checks, issue #175).

## [0.4.7] - Unreleased

### Changed

- The `REQUIRE_IN_TRANSIT_TLS` startup gate (ADR-024) now also validates the
  AI payload storage link: `AI_PAYLOAD_S3_ENDPOINT` must use `https://` and,
  when it does, `AI_PAYLOAD_S3_TLS_ROOT_CERT` must be set so the OpenDAL
  client is pinned to the internal step-ca root (issue #201).

## [0.4.6] - Unreleased

### Changed

- Re-pins `infra` to 0.10.0 (AI payload cleanup worker; issue #198).

## [0.4.5] - Unreleased

### Changed

- AI import upload handlers now use `AiDocumentStore::put_source` for
  storing source documents, separating them from preview payloads.
- Re-pins `infra` to 0.9.0 (consumes the new `AiDocumentStore` trait and
  `OpenDalAiPayloadStorage`; under major-zero semver this is a MINOR bump,
  ADR-020 D2/D3).

## [0.4.4] - Unreleased

### Changed

- `list_ai_providers` and `parse_ai_provider` now delegate to the
  centralized provider registry (`infra::ai::provider_registry`). The
  duplicated provider metadata in handler code is removed; adding a
  provider no longer requires touching the API handler module.
- Re-pins `infra` to 0.8.0 (consumes the new `provider_registry` module;
  under major-zero semver this is a MINOR bump, ADR-020 D2/D3).

## [0.4.3] - Unreleased

### Changed

- Ships the CQRS-safe merge refactor (issue #172) in the `api` image:
  `core` is re-pinned to 0.5.0 and `infra` to 0.7.0. The AI merge worker
  no longer queries read-model projections; scene context is prepared as an
  immutable `MergeInput` at the API boundary. PATCH release (ADR-020 D6):
  no crate API or HTTP wire-contract change; HTTP path version stays `/v1`
  (ADR-021 D2).

## [0.4.2] - 2026-08-07

### Fixed

- Ships the AI import telemetry fix (issue #171) in the `api` image: `core`
  is re-pinned to 0.4.0 and `infra` to 0.6.0, which record never-applied
  jobs with `edit_distance = NULL` (`NotApplied`) instead of a misleading
  `0`, while applied zero-edit outcomes keep `edit_distance = 0`. PATCH
  release (ADR-020 D6): no crate API or HTTP wire-contract change
  (`ApplyAiImportRequest` still carries `accept_as_is` + `edit_distance`);
  HTTP path version stays `/v1` (ADR-021 D2).

## [0.4.1] - 2026-08-06

### Fixed

- Ships the AI import transport security fix (issue #170) via the `api`
  image: `infra` is re-pinned to 0.5.0, which enforces an HTTPS-only policy
  for hosted AI providers, restricts Ollama to local addresses, and adds a
  DNS-rebinding guard (hosted destinations must resolve to globally routable
  addresses; validated addresses are pinned). PATCH release (ADR-020 D6):
  no crate API change, HTTP path version stays `/v1` (ADR-021 D2).

### Internal

- Follow-up refinements to the ADR-020/ADR-021 path-versioning rollout
  (versioning layer, route wiring, auth test coverage).

### Dependency updates (ADR-020 D7 bookkeeping)

- sha2 0.10 → 0.11 (plus workspace-level bumps released with `infra` 0.5.0:
  aes-gcm, base64, getrandom, opendal, rand_core, redis, schemars, serde)
