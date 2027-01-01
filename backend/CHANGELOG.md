<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3-flash-flex (neuralwatt) -->
<!-- Co-authored-by: glm-5.3-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Changelog

All notable changes to the Breakdown backend will be documented in this
file. The shipped artifact is the `api` Docker image (ADR-020 D6), tagged
by Git tag `api-vX.Y.Z` where `X.Y.Z` is the `api` crate version at the
release commit; the entry version below is therefore the **api image
release**. Companion crates (`core`, `infra`) carry their own independent
versions per ADR-020 D1; the versions at this release are noted in the
entry.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

**Release policy (ADR-020 D9):** development after a cut accumulates under
`## [Unreleased]` — version bumps land on `main` per PR (at least one crate
version per behaviour change, dependency-order lockstep `core → infra → api`)
and are recorded as a `Changed` bullet. A release means: turn `[Unreleased]`
into a dated `## [api-vX.Y.Z] – Released <date>` section and cut the image
tag. Never edit a released entry afterwards. The **release body** is resolved by
`devtool release-notes` (`task dev:release-notes`): the curated prose file at
`backend/RELEASE-NOTES/<tag>.md` when one is checked in (used verbatim), else the
tag's own section rendered under a mechanical preamble. The tag-push workflow
attaches it together with the arc42 PDF/HTML artifacts
(`.github/workflows/docs.yml`) and **fails when neither source exists** — GitHub's
generated notes are never used.

## [Unreleased]

### Added

- **PostgreSQL projector runner (issue #1145, ADR-044 Wave 3.3).**
  `infra::pg_projectors::PgProjectorRunner` reads `event_store.es_events` in
  strict `global_position` order behind an `event_store.es_checkpoints` row
  lock, wakes on `pg_notify('es_events')` with a polling fallback, and preserves
  `#404` savepoint-skip and `#37` dead-letter behavior (retry budget 5,
  `projection_dead_letter` + checkpoint advance in the same transaction) plus
  `ProjectorHealthRepository::event_store_checkpoint_progress` for the
  PostgreSQL cursors. `run` drains pending batches bounded to the events
  pending when shutdown was observed before returning on `ShutdownSignal`, and
  disables the listener on a one-connection pool so the polling fallback still
  projects. Transient handler errors roll the batch back immediately without
  consuming the permanent-error retry budget. `PgEventStore` appends hold a
  global transaction advisory lock (`APPEND_ORDER_LOCK_KEY`) from position
  allocation through commit so a projector cursor cannot advance past a
  still-uncommitted lower `global_position`. Existing
  `kameo_es::PostgresProcessor` projectors are untouched (Wave 4 owns the
  cutover). Versions: `core` 0.97.0 (none), `infra` 0.105.0 → 0.106.0 (MINOR),
  `api` 0.78.6 → 0.78.7 (PATCH).

- **PostgreSQL event store write engine (issue #1144, ADR-044 Wave 3.2).**
  `infra::pg_event_store::PgEventStore` implements `breakdown_core::es::EventStore`
  on the `event_store` schema: single-transaction append with stream row
  lock/`ExpectedVersion` validation, zero-based `stream_version`s, UUIDv7 events,
  `current_version` advance and `pg_notify('es_events', ...)`, plus
  `read_stream`/`stream_version` with `jiff` decoding via `db_time`.
  `PgAggregateExecutor` adds atomic ADR-036 uniqueness claims (registered 409
  codes, idempotent holder retry) and the same-database wrap-finality guard
  (`pg_advisory_xact_lock` on the shared `lock_key` derivation + authoritative
  `ShootingDayWrapped` stream probe inside the append transaction). Deterministic
  two-transaction integration tests cover Lost Update, all four uniqueness keys,
  Write Skew and a 20-event atomic batch. Every append also holds
  `APPEND_ORDER_LOCK_KEY` (`pg_advisory_xact_lock`) through commit so
  `global_position` allocation and visibility order match across streams
  (issue #1145 review). `composition.rs` still uses SierraDB.
  Versions: `core` 0.97.0 (none), `infra` 0.104.0 → 0.105.0 (MINOR), `api`
  0.78.5 → 0.78.6 (PATCH).

### Changed

- **Rust toolchain / MSRV floor 1.100 → 1.101 (issue #1167, ADR-020 D2).**
  `[workspace.package] rust-version` is now `1.101`, the CI `msrv` job pins
  `1.101.0` instead of `1.100.0`, and the production image now builds on
  Debian 13 (trixie) with the official `rust-lang/docker-rust` Debian 13
  recipe at commit `79d8ef656bee` (Rust 1.101.0) inlined into
  `backend/Dockerfile` because Docker Hub does not publish `rust:1.101-*`
  yet (`docker-library/official-images#23122` is still open); the runtime
  stage moved to `debian:trixie-slim` to match the builder's glibc. Follow-up
  issue #1169 switches the builder back to the official `rust:1.101-trixie`
  image once published. Per ADR-020 D2 an MSRV bump is a **MAJOR** change per
  crate; no crate is published and no deployment contract changes yet, so this
  is bookkeeping only — the crate versions are unchanged (ADR-020 D3 lockstep,
  `core → infra → api`, single coordinated workspace change). The stale
  `COPY .patches ./.patches` line in `backend/Dockerfile` is removed (the
  directory was deleted in issue #1148), which unbreaks the production image
  build.
- **PostgreSQL event-store schema expands beside SierraDB (issue #1143, ADR-044).**
  Migration `20261217000001` creates the `event_store` schema (`es_streams`,
  `es_events` with `UNIQUE (stream_id, stream_version)` and `UNIQUE event_id`,
  `es_checkpoints`, `es_uniqueness_claims`) and the `read_models` schema with
  its first derived view `v_unarchived_wrapped_shooting_days`; a `CHECK`
  constraint `es_events_payload_is_json_object` validates UTF-8 JSON objects
  with SQL/JSON `IS JSON OBJECT` (accepting valid `\u0000` escapes that JSONB
  rejects); no existing `projection_*` table or
  `sierradb_event_checkpoints` changes. Bootstrap defaults grant only
  `SELECT, INSERT` in `event_store` (mutable tables get explicit grants), the
  migration revokes `UPDATE`/`DELETE` on `event_store.es_events` inside its own
  transaction, and the composition root reconciles/fails closed on that revoke
  instead of continuing after hardening fails. Versions:
  `core` 0.97.0 (none), `infra` 0.104.0 (none), `api` 0.78.5 (none) — no crate
  API change.
- **`crates/core` is fully decoupled from the Event Sourcing framework
  (issues #1141, #1142, ADR-044 Wave 2).** All 15 aggregates migrate to
  `breakdown_core::es` (`Aggregate`/`HandleCommand`/`DomainEvent`/`CommandName`)
  and the actor-framework dependencies are removed from `crates/core`; the
  command adapters, projectors, sagas and dev-reset dispatchers reach the
  aggregates through `infra::event_store::kameo_bridge` while SierraDB stays
  active until Wave 5. `crates/architecture` locks the core dependency rule
  (no actor framework, no `sierradb-client`/`redis`). Versions: `core` 0.96.0 →
  0.97.0 (MINOR), `infra` 0.103.0 → 0.104.0 (MINOR), `api` 0.78.4 → 0.78.5
  (PATCH).
- **Framework-free Event Sourcing ports in `core` and `kameo_es` bridge
  (issue #1140, ADR-044).** `crates/core/src/es.rs` defines `Aggregate`,
  `DomainEvent`, `CommandName`, `HandleCommand`, `ExpectedVersion`,
  `StoredEvent`, `AppendResult`, `EventStore` and `GivenAggregate` with no
  `kameo`/`kameo_es`/`sqlx`/`Arc` imports;
  `infra::event_store::kameo_bridge` adapts migrated aggregates back to
  `kameo_es` for the Wave 2 parallel change, tracking the applied-event domain
  version and forwarding trusted command metadata. Versions: `core` 0.95.0 → 0.96.0
  (MINOR), `infra` 0.102.0 → 0.103.0 (MINOR), `api` 0.78.3 → 0.78.4 (PATCH).
- **Domain ports moved to `core` and multi-query read models snapshot
  consistently (issue #1139, ADR-044).** `AiPreviewStore`, `AiDocumentStore`,
  `AiDocumentSource`, `AiUsageSpool` and `ReportDataLoader` now live in
  `breakdown_core::ai` / `breakdown_core::reporting` with deprecated `infra`
  re-exports; the report and piece/outfit/scene read repositories execute their
  statements inside one `REPEATABLE READ READ ONLY` transaction, closing the
  Read Skew window. Versions: `core` 0.94.0 → 0.95.0 (MINOR), `infra` 0.101.0
  → 0.102.0 (MINOR), `api` 0.78.2 → 0.78.3 (PATCH).
- **Projection reads are confined to `infra::queries` (issue #1138, ADR-044).**
  The AI-import applied-episode summary, report-archival candidates, photo
  reference counts, reservation-reaper candidates and the database health probe
  now go through core Query Ports and adapters under
  `crates/infra/src/queries/internal_queries.rs`; the piece projector no longer
  reads `projection_costume_category` (its name is joined at read time), and the
  new `projection-read-boundary` ast-grep rule fails CI on inline
  `projection_*` SELECT/JOIN SQL outside `queries/`.
- **AI import: a blank extracted `location` is backfilled from the scene
  heading (issue #1113, ASD-ST100).** `core::ai::parse_location_from_heading`
  reads the place from the German short form and the long forms; the script
  worker fills a blank model `location` for the chunk's heading-owned row, so
  a first-appearance figure with no prior outfit still gets its
  `Kontext-Look (<location>)` candidate instead of `offered_candidates = []`.
  `neighbor_brackets` shares the parser (a long-form `- DAY` tail is no longer
  read as a location). Versions: `core` 0.92.0 → 0.93.0 (MINOR), `infra`
  0.100.2 → 0.100.3 (PATCH), `api` 0.78.0 → 0.78.1 (PATCH).

- **AI import: every cast figure is dressed, offered a candidate, or named by
  the completeness gap (issue #1108, ASD-ST100).** The live corpus sweep left
  23–28 of 40–43 scenes with an undressed cast figure even after the reviewer
  picked every offered wardrobe candidate, because `outfit_continuity_gaps`
  only offered a first-appearance figure nothing (no prior look) and skipped
  scenes without plausible action entirely. `core::ai::undressed_cast_gaps` is
  now the complete dressing gap set; `continuity_candidates` offers the
  scene's context look for a first appearance when the scene states a location;
  Pass 2 emits deterministic candidate offers for the stub scenes it never
  spends a paid call on, runs those offers even without a configured Decision
  Model or after a paid failure, and rebuilds every stored offer against the
  final preview after attachments; and
  `DraftOutfitCandidate.character_identity` lets the
  client address an inferred-only offer to its figure. Versions: `core`
  0.91.0 → 0.92.0 (MINOR: new public function + additive wire field), `infra`
  0.100.1 → 0.100.2 (PATCH: worker behaviour), `api` 0.77.0 → 0.78.0 (MINOR:
  additive OpenAPI field), client 1.15.0 → 1.16.1. `integration-tests`,
  `fuzz-targets` and `test_support` keep their versions and only re-pin.

- **AI import: the cast sheet restores a declared figure the extraction omitted (issue #1107,
  ASD-ST100).** The live corpus sweep reported two declared `extra` figures absent from the read
  model: `Monika Koch` (`293.pdf`) and `Heiko Neubert` (`Drehbuch_1.pdf`). Both documents DO declare
  them — `KOMPARSEN` on page 2 — and both print them on the cast-list line of their scene (293 p. 93
  scene 40 `MONIKA KOCH (OT)`; `Drehbuch_1` p. 96 scene 39 `HEIKO NEUBERT (OT)`), and the parsed
  `CastDirectory` already carries both as `extra`. The live model omitted them from the preview rows,
  and the #961 ladder only classified names the model returned: nothing ever added a declared entry.
  New `core::ai::recover_declared_cast` scans the chunk's cast/cue lines and appends a declared
  directory entry (with its declared category) when the block names it; prose mentions never add a
  figure and an existing row suppresses the duplicate. The worker calls it before category
  resolution and outfit grounding, so the figure survives into the preview and the apply creates it
  in the season read model. Corpus run 49402933236 then left `292.pdf`'s `Mutter mit Kind` absent:
  declared on p. 2 `KOMPARSEN` and described only in scene 28's action line, never on a cast/cue
  line. The new after-chunk `core::ai::recover_unplaced_declared_cast` restores such an entry only
  when no row carries it and exactly one scene contains all of its distinctive words (at least two,
  honorifics/function words dropped), so the figure reaches the preview and read model with the
  declared category without guessing at ambiguous mentions. Versions: `core` 0.90.0 → 0.91.0 (MINOR: new public function); `infra`
  0.100.0 → 0.100.1 (PATCH: worker behaviour, no public API change); `api`, `integration-tests`,
  `fuzz-targets` and `test_support` keep their versions and only re-pin it. No wire change, so
  `openapi.yaml` is untouched.

- **AI import: an extraction model measured outside the band is refused at config save (issue #1089,
  lever 5, ASD-ST100).** The band (`docs/ai/model-parity-band.md`) measured three curated pairs on the
  same document at their pinned effort: both GLM pairs inside it, `deepseek-v4.1-flash` outside in
  both runs (`outfits_unlisted_character` 29 % and 27 % against a 15 % ceiling, `character_grounding`
  straddling the 90 % floor). Lever (1) moved that class from its 30 % / 36 % baseline and did not
  remove it, so the
  catalogue now says what the measurement says: `core::ai::extraction_band` holds a three-valued
  verdict per pair (`InBand` / `OutOfBand` / `Unmeasured`), and only `OutOfBand` refuses a save —
  `422 ai-config.extraction-model-out-of-band`, carrying the S1 `model` extension and a localized
  detail that names it, instead of a generic `domain.validation` after 40 000 paid output tokens. An
  UNCHANGED pair is never revalidated, so a configuration stored before the measurement stays fully
  editable, and no model is removed from the catalogue (#1079 AC5). `ModelInfo` gains
  `supports_script_extraction` (true only for a measured in-band pair) as a picker hint — not a
  filter, because an unmeasured pair reports `false` and still saves. Versions: `core` 0.90.0,
  `infra` 0.100.0, `api` 0.77.0; the Dart client is regenerated (1.15.0).

- **AI import: a paid call's usage survives a PostgreSQL outage (issue #1093, ASD-ST100).** The
  billed-call ledger (`ai_import.ai_import_job.billed_calls`) and the job row it belongs to are the
  SAME database, so the two write windows the #1081 summary repair gave its usage (its own append,
  then `record_attempt_usage` under the same idempotency key) could both fail during an outage that
  outlives the bounded retry — and then nothing recorded that a request was paid for. The attempt
  still failed (correct), but the retry resumed its accounting from a ledger that never saw the call,
  so the job's cost snapshot was silently too low. The issue generalises beyond the repair: the same
  window exists wherever a paid request's usage is written after the money was spent, so the fix is
  one write path, not a special case. `append_billed_calls_with_retry` now parks the calls in a
  **durable usage spool outside PostgreSQL** when its last retry fails — the AI import's existing
  OpenDAL/S3 (Garage) payload store, which is a different service and mandatory for the feature
  anyway (`main.rs` refuses to boot with `AI_IMPORT_ENABLED` and no payload storage) — and every
  attempt DRAINS that spool into the ledger **before** it seeds the cost accumulator
  (`workers::drain_usage_spool`, at the top of both workers, ahead of `recorded_billed_calls`). The
  spool is reached through the existing port (`AiPreviewStore::usage_spool` → `AiUsageSpool`:
  `spool`/`spooled`/`release`), so no worker gained a field. Second, the idempotency guard moved
  from one transient slot to the ledger itself: `progress->>'partial_usage_key'` remembers only the
  LAST key, so it could not make a REPLAYED OLDER key a no-op — and a replay of an older key is
  exactly what a drain performs (a parked entry is drained by a later attempt, and a release that
  failed presents it twice). Each stored entry now carries the key that appended it
  (`ledger_key`, written at serialization time so `BilledCall` stays a pure domain DTO), and the
  append asks the ledger (`EXISTS … entry->>'ledger_key' = $3`) before falling back to the transient
  slot; the two-arm guard keeps pre-change rows working with no schema change. A spool write that
  fails too is `tracing::error!`-logged with both errors — that, and only that, loses the accounting.
  Two tests: the worker test arms the fake ledger to refuse all six writes (three per window),
  asserts the call is parked (77 tokens, one entry, nothing in the ledger) and then runs a SECOND
  attempt that counts it exactly once and releases the entry; the Postgres test
  `an_append_replaying_an_older_key_appends_nothing` moves the transient slot two appends past a
  parked key and shows the replay still appends nothing. Versions: `infra` 0.98.5 → 0.99.0;
  `api`, `integration-tests` and `test_support` keep their versions and only re-pin it. No wire
  change, so `openapi.yaml` is untouched.

- **AI import: a worker that lost its job during a retry backoff no longer starts another paid
  request (issue #1092).** The bounded in-attempt retry loop (`workers::retry_bounded`, the seam every
  paid call runs through since #871) consulted the provider BREAKER before each try but never the job
  CLAIM — two different tables, and only one of them says whether this worker may still spend. The
  window the loop opens by itself was therefore unguarded: the first paid call of a chunk fails
  transiently (503, timeout), `ATTEMPT_BACKOFF` sleeps — up to `MAX_IN_ATTEMPT_HINT_SECS` when the
  provider sent a `Retry-After` hint (#926) — a lease whose renewal is stuck (the database is gone,
  so the 900 s claim lease expires while the capacity permit survives) is reclaimed by another
  worker, and `gate.admits()` still answers yes. The retry was then sent and charged by the provider,
  and the ledger fence (`ensure_claim_owned`) refused the write afterwards: cost without accounting,
  one request per remaining retry instead of the D-A5 one-request-in-flight bound. The loop now takes
  one optional claim hook (`Fn() -> Result<(), DomainError>`) and consults it at the same two points
  it consults the breaker — top of every iteration, and again before each backoff sleep — plus a
  third one after `gate.admits()` returns and immediately before the request, because that await is
  a breaker read against PostgreSQL during which the heartbeat can flag the claim as lost. One seam,
  three callers: the primary chunk extraction and the #1081 summary repair (`retry_chat`), the flat
  schedule extraction (`retry_schedule`) and the page-streaming one (`retry_schedule_page`), each
  wiring it to the existing `ensure_claim_holds(&heartbeat, …)`. A lost claim stops the loop at once
  with the claim's own `domain.conflict` — never `ai-import.llm-provider-*`, and never a provider
  narrative — and the call sites abandon the job instead of holding or failing it: `mark_failed`
  would charge the NEW owner's attempt a retry for a job this worker never lost, a hold would park a
  row it no longer owns, and both writes are fence-rejected anyway. The `Conflict` reaches the
  worker loop's edge, which leaves such a job to the owner that already redoes the work (#222).
  Measured as a call COUNT, not as time (AGENTS.md §4): `a_reclaimed_job_starts_no_second_paid_call`
  shows one paid request and then the claim failure, `an_already_lost_claim_costs_zero_paid_calls`
  shows zero — the loop also asks at the top, exactly like the breaker. The #871 breaker tests, the
  hold tests and the #926 hint tests stay green (26 call-count tests in that module). Versions:
  `infra` 0.98.4 → 0.98.5; `api`, `integration-tests` and `test_support` keep their versions and only
  re-pin it. No wire change, so `openapi.yaml` is untouched.

- **AI import: a preview row's mapping reference is unique, so a preview the reviewer can decide is a
  preview the apply accepts (issue #1097, ASD-ST100).** `293.pdf` round-tripped the extraction and
  then failed the FIRST apply with `409 ai-import.apply-duplicate-mapping`: two preview rows carried
  one `draft_ref`. The value is a *label* to the preview (`draft_row_ref` returns the extracted
  heading) but a *key* to the apply (the mapping list is keyed by it, and a repeat has no defined
  winner), so a client sending one decision per row — the only payload it can send, and what the
  Flutter client and the corpus harness both send — could never apply that document: deciding every
  row tripped the refusal, and its stated remedy (reload the preview) reproduced the same two rows.
  The producer was the defect: `stable_draft_ref(scene_ordinal, heading, index_in_chunk)` builds the
  reference from the chunk's **heading**, and the `scene_ordinal` counter was only advanced for a
  chunk the model answered with NO rows (#758) — every normally extracted row of every chunk carried
  ordinal `0`, so two chunks whose heading is the same produced the same reference (measured: both
  rows came out `0. I/T - KLINIKUM / OP`). Two changes: the ordinal is now **derived** from the
  preview's own row count (`chunk_first_scene + 1`) instead of counted by hand, and the new
  `ensure_unique_draft_refs` in `core::ai::preview` guarantees the 1:1 relation at the preview
  boundary — the first row of a reference keeps it verbatim and every repeat is suffixed `#2`, `#3`,
  … (idempotent, and a nonzero rename count is logged as a producer regression). The pass runs before
  the Pass-2 continuity scan, which stamps provenance with the references it reads. No wire shape
  changes and `openapi.yaml` is untouched: the value stays an opaque string to the client, and
  `ai-import.apply-duplicate-mapping` still refuses a genuinely duplicated decision (two decisions
  for one row), which remains a client bug. Regression tests:
  `script_worker_keeps_two_rows_of_one_heading_apart` and
  `script_apply_dispatches_two_create_commands_for_two_rows_of_one_heading` in `infra`
  (both fail on the pre-fix code — the apply dispatched ONE create command) and three
  `ensure_unique_draft_refs` cases in `core`. The read model itself is asserted by the tier-4
  `script_apply_keeps_two_rows_of_one_heading_apart` in `crates/integration-tests` (real
  `SceneCommandsImpl` + scene projector + read adapter, both `projection_scene` rows queried).
  Versions: `core` 0.88.0 → 0.89.0 (new public function), `infra` 0.98.3 → 0.98.4;
  `api` keeps its version and only re-pins both.

- **AI import: the extraction answer references its OWN cast list (issue #1089 lever 1, ASD-ST100).**
  An outfit named its figure in free text that had to match a **separately extracted** cast list —
  measured on `292.pdf` with `glm-5.3 @ low`, 6 of 20 outfits named a figure the model's own answer
  never listed, and the cross-model spread of that counter (0–36 %) tracks binding tightness rather
  than model quality. The schema now references itself: `DraftOutfit.character_ref` (0-based position
  in the same row's `characters`, additive and optional, `openapi.yaml` regenerated) plus
  `resolve_outfit_character_refs` in `core::ai::preview`, which rewrites `character_name` from the
  referenced entry and clears the ref so every downstream consumer still reads one canonical name.
  A resolving ref **wins** over a disagreeing name; an out-of-range ref is ignored (never a
  rejection) and the free-text name stays the grounded fallback, so a pre-lever answer and a stored
  pre-lever preview behave byte-identically. The refs are consumed on each **original** row inside
  `fold_chunk_rows`, before any two rows are merged: the fold appends a folded row's cast AFTER the
  retained row's, so a ref settled after the merge reads one answer's index against another answer's
  list (retained `[ANNA]` + folded `[BEN]` with `character_ref = 0` bound BEN's look to ANNA, and the
  grounding check accepted it because the quote was present and ANNA was listed) — pinned by
  `a_folded_rows_ref_binds_its_own_cast_and_not_the_retained_rows` and
  `an_out_of_range_ref_leaves_the_fold_consumed`, which also pins that a ref that does not bind is
  consumed rather than left for a later pass to give a meaning. That also keeps the worker's own
  resolution ahead of the #1080 cast guard, which would otherwise drop entries and shift the index. The prompt asks for the
  field in `<outfits>`; per lever 4 that prompt change is adopted only with an A/B on ≥2 models, and
  the matrix now carries the instrument for it — the new `outfits_bound_by_ref` column, EMPTY in the
  six published rows (measured before the column, so "not measured", never `0`). Acceptance
  criterion 3's cross-model before/after is the `AI Import Model Matrix` dispatch, and it ran —
  **two passes per model with the adopted wording** (49001211068, 49002853059):
  **31/31 · 22/22** (glm-5.3), **25/25 · 33/33** (glm-5.3-flash) and 15/21 · 19/26
  (deepseek-v4.1-flash) outfits used the self-reference, and `outfits_unlisted_character` equals
  the **ref-less remainder** — `outfits_total` minus `outfits_bound_by_ref` — in all **six**
  measured passes (two runs × three models: 0 · 0 · 6 = 21−15 · 0 · 0 · 7 = 26−19), so the defect
  class is removed exactly where the field arrives. No metric the lever targets regressed, but one
  band row did go outside in the FIRST adopted run and is named: `scenes_with_content ==
  scenes_returned` failed for both GLM pairs — one empty row each, 39 of 40 and 53 of 54 — and the
  second run closed it (40 / 40, 64 / 64). Neither baseline run had an empty row for those pairs,
  so this is the one number that moved the wrong way. deepseek's `character_grounding` (93 / 89) is
  where its pre-lever 87 / 89 was heading — 87 / 89 was BELOW the 90 % floor in both runs, 93 / 89
  clears it in one and holds the baseline in the other. Its non-band `scenes_without_characters`
  also moved (14 / 15 → 16 / 17, against the same pair's narrow pre-lever 14 / 15) and is named
  rather than smoothed over: the column has swung 9 → 13 for `glm-5.3` on the same document one day
  apart with no code change, so a 1–2 scene move is smaller than that demonstrated noise and cannot
  be attributed — hence reported, never asserted.
  Three passes are deliberately NOT the measurement: runs 48993507751 / 48995550000 reported 0 and
  measured a HARNESS defect (the strict provider mirror lacked the field, and `strict: true` sends
  `additionalProperties: false` with every property required, so the models were forbidden to answer
  it — the mirror now declares it and `the_outfit_mirror_declares_every_answerable_core_field` keeps
  it honest, with server-assigned `origin`/`provenance` excluded on purpose); and run 48997436899
  measured a **rejected** wording — declaring the field REQUIRED dropped deepseek's
  `character_grounding` 97 → 60 %, because a mandatory index gives a model a reason to pad
  `characters` so it has something to point at. The conditional phrasing was restored, adoption went
  up and the metric recovered, so the mandatory variant is documented by run id in
  `docs/ai/model-parity-band.md` instead of entering the matrix (whose columns cannot record the
  prompt variant).
  `core` 0.87.0 → 0.88.0 (**MINOR**: new public `DraftOutfit` field + public resolver), `infra`
  0.98.2 → 0.98.3 (**PATCH**: worker wiring and the repair seam below), `api` 0.76.4 → 0.76.5
  (**PATCH**: re-pin + regenerated `openapi.yaml`).

- **AI import: the bounded repair pass is a SEAM, not a summary special case (issue #1089 levers 3/4,
  ASD-ST100).** #1081 answered "a scene arrives without a TL;DR" with at most ONE extra paid call
  per chunk. That call now repairs every field in `workers::REPAIRABLE_FIELDS` — the TL;DR **and the
  scene's cast** — and reports whatever it could not fill under the field's OWN name
  (`Uncertainty.field = "characters"` alongside `"summary"`), so a cast gap can no longer hide
  behind the gap that bought the call. Three deliberate choices, each with its reason in the code:
  (1) what the call **buys** is still `needs_summary` alone — a cast-only gap is repaired for free
  when a TL;DR gap already paid for the call, because both are the same under-answering behaviour
  and co-occur, while letting a cast gap buy its own call would add up to one extra call per prose
  chunk of unmeasured money; `characters_retried` vs `character_gaps` (new job-log warn pair) is the
  measurement that would decide it. (2) A repaired cast is a normal cast — it still passes
  `verify_draft_characters` (#1080) and the deterministic category ladder, so junk cannot ride in
  through the seam. (3) A field the re-request could not fill is reported, never invented: the note
  names the chunk, the row and which of the two causes applied (re-request came back empty vs block
  below the paid threshold), non-blocking, exactly like the TL;DR gap. Two counters make the lever
  falsifiable offline (`script_worker_repairs_the_cast_from_the_same_bounded_re_request`: two calls,
  two fields; `script_worker_reports_a_cast_gap_the_retry_could_not_fill`: one field filled, the
  other reported). This is the model-agnostic half of the lever and needs no prompt A/B, so its
  measurement is the **corpus gate**, not the matrix — and it ran twice (PR label `run-ai-corpus`,
  `glm-5.3`, `292.pdf`). Both runs logged the same **job-level** pair (the counters accumulate over
  the whole document, not per chunk):

  `12 scenes reach the preview without a cast member (4 recovered by the bounded re-request)` with
  `gaps=12 retried_filled=4`.

  The two halves are read together and in that order: `gaps` is what is still a gap after the repair,
  `retried_filled` what the repair supplied. The first run (49005293064) counted the fill at the seam,
  so its 4 were **candidate fills** — a value the #1080 verifier removes would have been counted as
  recovered. The second run (49012127928) ran the counter this release ships, after
  `verify_draft_characters`, and repeated 4: those fills survived the verifier, so the job had 16 cast
  gaps and the call a TL;DR gap already paid for closed **4 of them at no added cost**. The read model
  reads `scenes_without_cast` 16 → 14 → **13** and `declared_cast_missing` 1 → 0 against the previous
  `main` gate run (48881677841), whose cast assertion these runs pass. `n = 2` on a metric the band
  reports rather than asserts, so it is stated as a mechanism proof, not as a band statement.
  The crate-internal seam changes no public API and no wire detail (`openapi.yaml` untouched);
  the version bump it shares with the entry above is recorded there.

- **AI import: the cross-model extraction matrix is produced, not transcribed (issue #1089,
  ASD-ST100).** The published matrix came from a job that existed only on a throw-away branch
  (`chore/1089-xmodel-matrix`, sha a08bd12d): the numbers survived in one run log, the job did not,
  so no later run could reproduce it. Three things replace it. (1) The probe writes its own row —
  `AI_LLM_PROBE_MATRIX_OUT=<path>` appends one TSV line per document pass in `MATRIX_COLUMNS` order,
  with an EMPTY cell where a denominator is absent so `0 %` can never impersonate "nothing
  extracted"; `config/ai_model_parity.tsv` is copied from that file and
  `the_checked_in_matrix_matches_the_probe_columns` fails on a header or row-width drift. (2)
  `ModelParityBand` states the acceptance band with the measurement behind each floor and ceiling,
  and `band_gaps` names every violated metric; it is REPORTED by default and fatal under
  `AI_LLM_PROBE_ENFORCE_BAND=1`, because the levers that bring the one outlier (deepseek-v4.1-flash
  on `292.pdf`) inside it are the next package of this issue. The band was measured over **two runs
  per model** for exactly this reason: the second run (48822388215) rejected two of the metrics the
  issue proposed — `scenes_returned == chunks_sent` compares rows against chunks (39 → 51 raw rows
  for the same 40 chunks and the same model, because the probe counts before the merge folds) and
  `scenes_without_characters` — whose run-to-run swing on ONE model (9 → 13) is wider than the 1 → 15
  spread between models. Both are reported in the matrix and carried by no band branch. (3)
  `.github/workflows/ai-import-model-matrix.yml` is the dispatchable matrix run — one-chunk A/B, then
  one document pass per model, probe TSV as summary + artifact — deliberately NOT a nightly step
  (one 3-model pass measured ≈ $1.19). The corpus gate gains the other half of the band: each
  document prints one `[corpus-live] end-parameter row` (provider, model and the read-model counters
  `scenes_without_cast`, `scenes_without_synopsis`, `scenes_undressed`, `scenes_off_single_day`,
  `beats_for_uncast_figures`, `declared_cast_missing`), and `ai-import-corpus-round-trip.yml` stores
  those lines in the run summary — so the band is tracked over time instead of rediscovered from a
  log per discussion. Reported, never asserted: the end parameters are already asserted and a metric
  without an accepted band must not turn a paid run red. Band, column meanings and the variance rule
  (`n ≥ 2` per model): `backend/docs/ai/model-parity-band.md`. Test/CI/docs only — **no crate version
  bump**: no public `core`/`infra`/`api` API moved and `openapi.yaml` is unchanged (the counter is a
  test-binary log line, not a DTO field).

- **AI import: the nightly corpus sweep measures `glm-5.3`, not the weakest and most expensive
  candidate (issue #1090, ASD-ST100).** The Golden Corpus gate runs exactly one model per night, and
  the repository variable pointed it at `deepseek-v4.1-flash` — outside the #1089 band on
  `draft_ref_grounding` (92 %), `character_grounding` (87 / 89 %) and `outfits_unlisted_character`
  (30 % / 36 %) in **both** matrix runs, for ~2× the money ($0.594–0.610 against $0.286–0.287 per
  40-scene document) and the slowest wall clock (334–339 s). Because the sweep is the acceptance
  artifact for every AI-import change, a model outside the band made the gate noisier, not stricter.
  `AI_CORPUS_MODEL` is now `glm-5.3`: zero band gaps in both runs, the cheapest of the two in-band
  candidates, and the curated Neuralwatt recommendation (`recommended_model`), measured at the `low`
  effort its pin already implies. `glm-5.3-flash` is inside the band too but cost *more* on this
  document ($0.294 → $0.351) — at the flat per-token prices the probe charges, cost is a token count,
  and the flash tier emitted 17 488 → 29 196 output tokens against the flagship's 15 987 → 15 629.
  The sweep now names the model it measured in three verbatim places (the step log line, every stored
  `end-parameter row`, the run summary), and the decision rule, the two-run evidence and the cost
  baseline ($0.286–0.287 per document ⇒ ≈ $1.50 for the 209-chunk manifest) sit beside the variable
  and in `docs/ai/model-parity-band.md` + `ai-import.instructions.md`. No catalogue or product
  default moved — every candidate stays selectable. Variable + CI comment + docs only — **no crate
  version bump**: no code changed.

### Fixed

- **AI import: LLM debris no longer becomes a character of the season (issue #1080, ASD-ST100).**
  A live import of `292.pdf` wrote nine "characters" into the season that are not names — punctuation
  (`:`, `:{`, `,`, `.`), truncated JSON (`}]}],`) and the extraction's own field vocabulary
  (`draft_ref`, `name_placeholder`) — and each one became a `projection_character` row, was cast in
  scenes and was reported by the apply's completeness verdict as a `cast_look` gap like a real
  figure. The pipeline already owned the signal (`identity_tokens` drops every token shorter than two
  characters, so punctuation yields an EMPTY token list) and never consulted it. `core::ai::
  names_a_figure` now decides, `core::ai::verify_draft_characters` applies it at the preview boundary,
  and the drop is reported as a non-blocking `DroppedRow` uncertainty under `characters` naming the
  value — the reviewer sees "this named nobody" instead of finding a fragment in the cast list
  afterwards. The drop is per character: a row naming both `LEYLA SHERBAZ` and `:` keeps the real
  figure, its category and its looks. `plan_scene_apply` keeps the same predicate as a backstop for
  previews stored before the guard existed. The predicate errs on the side that keeps a name: the
  alphanumeric run may be of any length and the schema vocabulary matches case-sensitively, so a
  one-letter role (`M`) and a capitalised child role (`KIND 1`) stay in the cast while the answer's own
  `kind`/`draft_ref` do not. The prompt is unchanged — the rule is enforced in the pipeline, where it
  is testable.
- **Crate versions (issue #1080):** `core` 0.86.0 → 0.87.0 (MINOR: two new public functions,
  `names_a_figure` and `verify_draft_characters`), `infra` 0.98.1 → 0.98.2 (PATCH: the extraction
  worker drops and reports the debris; no public `infra` API change), `api` 0.76.3 → 0.76.4 (PATCH:
  dependency pins only). `integration-tests`, `test_support` and `fuzz-targets` re-pin `core`/`infra`
  accordingly. The wire CONTRACT did not move — no route, DTO field, problem code or status code —
  but the `DraftCharacter.name` DESCRIPTION did (the contract of the guard is documented where the
  field is), so `openapi.yaml` was regenerated together with the Flutter client
  (`frontend-flutter/vendor/breakdown_api`, client 1.14.0 → 1.14.1).

### Security

- **`pin-project-lite` 0.2.17 → 0.2.19: the locked version was yanked upstream.** The
  `Audit` and `cargo-deny` gates turned red on every branch — `main` included, before
  any branch touched it — with `error[yanked]: detected yanked crate` for
  `backend/Cargo.lock`. The crate is a transitive dependency of `tokio`, `futures-util`
  and `tower` and was not selected by any change in this repository: 0.2.17 was yanked
  on crates.io after the last green run. `cargo update -p pin-project-lite` moves the
  lock to 0.2.19 (PATCH, no API change), and `cargo deny check advisories bans licenses
  sources` reports `advisories ok, bans ok, licenses ok, sources ok`. Lockfile only — no
  source, wire or public-API change, so no crate version bump and `openapi.yaml` is
  untouched.

- **`jsonwebtoken` 11.1.0 → 12.0.0 fixes `RUSTSEC-2026-0620` at the root instead
  of ignoring it.** The advisory ("Scalar Multiplication Arithmetic Bug in
  AVX-512 Backend") had turned the `Audit` and `cargo-deny` gates red on every
  branch — `main` included, before any branch touched it (main's Security Audit
  run 46474430404, 2026-11-30) — because `jsonwebtoken` pinned
  `ed25519-dalek 2.2` → `curve25519-dalek 4.1.3`, and the advisory is patched
  only in `>= 5.1.0` with no 4.x fix. The upgrade lands `ed25519-dalek 3.0` →
  `curve25519-dalek 5.1.0` and `p256/p384 0.14` → `elliptic-curve 0.14` →
  `crypto-bigint 0.7.11`, so `backend/deny.toml` no longer needs a
  `RUSTSEC-2026-0620` entry at all and the `RUSTSEC-2026-0387` (`crypto-bigint`)
  ignore is **deleted** — cargo-deny reported it as `advisory-not-detected`. The
  `RUSTSEC-2023-0071` (`rsa 0.9`) entry was kept at that point and stated what it
  was: a **dev-dependency** of `api` used by the auth tests to generate a
  throw-away key pair (`jsonwebtoken` 12 moved its own RSA path to `rsa 0.10`,
  which is not affected). No wire or public-API change; the one API break that
  reaches us is `DecodingKey::from_secret` rejecting an EMPTY HMAC key, which
  touches the two auth test helpers only. `cargo deny check` →
  advisories/bans/licenses/sources all ok. Crate version: `api` 0.76.1.

- **`rsa` 0.9 → 0.10 in the `api` auth tests, and `RUSTSEC-2023-0071` is gone with
  it.** The dependency bump (`3406b8c1`) broke the two auth test helpers: rand_core
  0.10 dropped `OsRng` from the crate root, `crypto-bigint` 0.7 replaced
  `n().to_bytes_be()` with the trimmed `PublicKeyParts::n_bytes()`/`e_bytes()`, and
  `RsaPrivateKey` is a deprecated alias of `PrivateKey`. Key generation now uses the
  crate's own OS-RNG entry point (`Generate::try_generate`), so no RNG is threaded
  through the helpers any more; the JWT signing/key-derivation assertions are
  unchanged. With no `rsa 0.9` left in the graph, the retained
  `RUSTSEC-2023-0071` ignore in `backend/deny.toml` matched nothing and was
  **deleted** (`advisory-not-detected`). Tests only — no production path, no wire or
  public-API change, so `openapi.yaml` is untouched and the crate versions stay as
  they are (`api` 0.76.1).

### Fixed

- **AI import: a scene that arrives without a TL;DR is repaired once, then reported (issue #1081).**
  Roughly one scene in four or five reached the preview with `summary: null`, `synopsis_score: null`
  and nothing else — no uncertainty, no log line — and the affected scene numbers moved from run to
  run (three runs of `292.pdf`: 32/40, 31/40 and 27/40 scenes with a synopsis across two provider
  families). Measured against the corpus: about half of those blocks are **cross-cut stubs** (day
  marker, cast list, `Wechselschnitt mit Bild <n>`) whose `null` is CORRECT — they state at most 17
  alphabetic words of body text, the shortest real action block states 40 — and the other half are
  prose blocks the model simply answered `null` for. A prose block now gets ONE bounded re-request
  of the same chunk (only the missing `summary` is taken from the second answer, the billed call
  goes on the ledger, it is never retried again); if that does not supply one, a non-blocking
  `DroppedRow` uncertainty under `field = "summary"` names the chunk and heading, and the job-level
  warn line carries `gaps` and `retried_filled`. Stubs are neither re-requested nor reported. The
  repair is persisted with the chunk (`ai_import.ai_import_job_chunk.repair`, migration
  `20261211000001`) so a crash-resume replays it instead of buying it again, rows are matched on the
  document's `scene_number` rather than on position (a reordered second answer must not hand one
  scene another's summary — a wrong TL;DR is worse than a blank one, because only the blank one is
  reported), and a meta-summary the #668 guard nulled is reported too when no scoring pass explains
  it. The `None` (unscored) vs `Some(0.0)` (guard-nulled meta-summary) distinction is unchanged and
  now has a regression test on the scoring branch.
- **AI import: `neuralwatt/glm-5.3` imports a real script again (issue #1079).** Selecting that
  curated model made EVERY import fail: the pair had no measured reasoning-effort pin, so the
  provider's own (high) default applied, the model reasoned through its whole output budget, and
  every chunk came back `finish_reason=length` with no content — three chunks, four paid attempts,
  ~40 000 output tokens and ~7 minutes, then a dead letter. It is now pinned to `low`, like its
  `-flash` sibling. Measured 2026-12-10 on the fixture `292.pdf` (issue #1079, probe runs
  48590758853 and 48592612916): one scene chunk drops from 22 890 to 870 output tokens and from
  113.8 s to 5.1 s (−96 % / −95 %), and the whole 40-chunk document completes for 15 258 output
  tokens and 119 s with no failed chunk and a content-bearing answer on every chunk of the aggregate
  (the probe now reports that per chunk as `chunks_with_content`: a sum over scenes cannot prove per
  chunk content, and the documented criterion said it did). `minimal` measured 765 tokens /
  4.7 s — inside run-to-run noise, so the level the model family already uses wins. The measurement
  recipe (and the two pinned rows, with their numbers) is in
  `.github/instructions/ai-import.instructions.md` §"Reasoning effort: the per-pair pin", so the
  next model addition copies a recipe instead of rediscovering this. No model was removed from the
  catalogue and no wire/API surface changed; the pin ships inside the `infra` `0.98.1` bump
  recorded below rather than adding a version of its own.

- **The read model no longer dead-letters a child row whose parent projector is merely lagging
  (issue #1074).** Three projection tables referenced rows that OTHER projectors write
  (`projection_scene_shoot` → `projection_scene` / `projection_shooting_day`,
  `projection_scene_shooting_day` → `projection_shooting_day`). Projectors have independent
  checkpoints, so no order exists between them: the child insert answered 23503, the retry budget
  ran out in single-digit seconds, and the class-23 classification then dead-lettered the event —
  the child row was dropped with one log line as the only evidence. The Golden Corpus gate
  measured **76** such violations in ONE 40-scene import (run `48363321738`), all recovered by the
  backoff: latent loss, not observed loss. Migration `20261128000001_projection_cross_projector_fks`
  drops those three constraints plus `projection_continuity_photo_scene_shoot_id_fkey` (same
  defect class), so a child event is projected the moment it arrives and the read model converges
  when the parent lands — no timer. The `ON DELETE CASCADE` moved into the parent's `*Deleted`
  handler (children first) and `dev_reset`'s wipe. Recorded cost: the database no longer refuses a
  genuinely dangling reference, because no FK can distinguish it from lag — ADR-042 fixes the
  convention (a projection FK may only span tables ONE projector owns both sides of), and
  lag-vs-loss is answered by counting against the apply's own counters after settle. No wire
  change, no public Rust API change (`infra` 0.98.0 → 0.98.1).
- **AI import: a `200` whose body is not JSON is retried, not dead-lettered (issue #1079).** The
  envelope decode mapped ANY non-JSON body — a body cut off mid-stream, a garbled proxy answer, a
  gateway page served with `200` — to `DomainError::validation`, which is non-retryable AND
  breaker-neutral. One such body therefore permanently failed a job that had already paid for 39 of
  its 40 chunks: the measured run (`AI_LLM_MODEL=glm-5.3`, `292.pdf`, three chunks, ~40 000 paid
  output tokens) dead-lettered on attempt 1 with `validation failed: invalid LLM response: error
  decoding response body`. Both decode sites (script/schedule and vision page path) now share one
  classifier, `client::classify_undecodable_body`, which answers
  `ai-import.llm-provider-unavailable` — the retryable `ServiceUnavailable` shape, attributed to
  the provider so the `(provider, model)` breaker counts the attempt — and carries the provider's
  own request id into `ai_import_job.last_error`. A decode failure is not a truncation, so it
  earns no in-attempt budget growth; the retry is the scheduler's. The CONTENT parse one layer
  down (`LLM JSON did not match <schema>`) keeps its own classification: there the envelope
  arrived intact and the model's answer is at fault. Provider-independent — this fixes every
  model, not `glm-5.3`. No wire or public-API change (`openapi.yaml` untouched), and no crate
  version of its own (`infra` ships it inside the `0.98.1` bump recorded above).
- **AI import: a recovered day creation is no longer counted as a created day (issue #1061).**
  An applied script with ONE shooting-day group reported `created_days: 2` (1, 2 or 3 depending
  on timing) next to exactly one day in `GET /v1/episodes/{id}/shooting-days`. The script apply
  runs its rows concurrently and keeps its day cache row-local, so the row that reaches `create`
  after a sibling already appended its `ShootingDayCreated` does not fail — it RECOVERS the
  current version ("the race path is the crash path") — and the counter incremented on "I took
  the create branch", counting that recovery as a creation. The day path now takes the `appended`
  half of the dispatch (`resolve_day` uses `created_now`, the signal figures, pieces, outfits,
  outfit beats and episodes already used), so the script apply's counter equals the number of day
  aggregates it created and is reproducible: one day group, one created day. The two apply paths
  need two different answers and now get them from one place — `AppliedDay.creation:
  DayCreation { Appended | Recovered | Existing }`: the schedule apply keeps counting a day group
  its run RECOVERED (its run-level day cache resolves each group once, so nothing can double
  count, and a retry that finds the day a crashed attempt appended must still report it), while
  the script apply counts appends only. `planned_scene_shoots` keeps its meaning, the read model
  was correct throughout — only the report lied. No aggregate, projection or wire change
  (`ApplyImportSummary.created_days` keeps its name and type, `openapi.yaml` untouched); the
  issue #1045 round-trip scenario now asserts the counter. `infra` 0.97.1 → 0.98.0 (MINOR: the
  `pub` `AppliedDay` field `created: bool` became `creation: DayCreation`; no in-tree consumer).

- **AI import: a label match no longer silences a contradictory heading (issue #1033).** A
  body that numbers every heading never reaches the ordered alignment, so the scene-index
  reconciliation compared LABELS only. The index row `1 INT. OP` and the body heading
  `1 INT. LABOR` agreed on `1`, the counts agreed, and no finding occurred — the preview
  then carried a scene with a place the document never connects to that number. A
  label-matched pair now also compares the layout-free heading key: when both sides state
  one and they differ, the reviewer gets a blocking `scene_number` finding naming both
  headings. The comparison form folds the SEPARATOR typography — the index joins set
  fragments with `+` where the body prints `/`, and a wrapped slug carries whitespace
  where the other side carries a separator, so all three fold into one separator with the
  padding around it dropped; the words themselves stay verbatim, so `… / OP` and
  `… / LABOR` still differ. A side that states no key (a bare `1` row) reports nothing.
  The path for rows WITHOUT numbers (the ordered alignment) is untouched. Internal only —
  no wire or public API change, so `openapi.yaml` is untouched. Three synthetic
  `SCRIPT REPORT` fixtures printed `I/T - ORT n` in the index while their body printed
  `I/T - DREHORT n`; the fixture text now matches the body it describes, so every asserted
  result of those tests is unchanged. Golden Corpus 6/6 ok.

- **AI import: the scene index and the script body are reconciled one-to-one (issue
  #1032).** The reconciliation compared MEMBERSHIP: an index row answered "this label
  exists" for every body chunk that printed it, so one row could identify two chunks
  and a doubled preview looked reconciled. With the index `1/OP`, `2/HOF` and the body
  `OP`, `1/LABOR`, `HOF`, the chunk `1/LABOR` matched the label of the row `1/OP` that
  the `OP` chunk already used, and no finding was raised; with an unscoped row for
  scene `1` and that scene in two episodes, equal counts hid the drift as well. The
  comparison is an ASSIGNMENT now — one row identifies one chunk, one chunk is
  identified by one row — and every unmatched row or chunk is a blocking
  `scene_number` finding naming its row — including a row whose label the index lists
  only through entries that already identify another scene, so a body scene left
  unmatched is reported on its own row even when both totals agree. The
  document-level count finding needs differing totals AND a drift the row findings do
  not already cover, plus one exception: an unmatched body row whose label was already
  consumed is reported together with the count (index `1` against the body `1`, `1`),
  while a missing entry alone stays a single row finding (index `1`, `2` against body
  `1`). Internal only — no wire or public API change, so `openapi.yaml` is untouched;
  the finding texts are unchanged.

- **AI import: the merged index line splits at every heading prefix again (issue
  #1031).** Two boundary rules of the `SCRIPT REPORT` heading-column splitter were
  wrong in opposite directions, and both are silent: a label printed behind a leader
  hid the heading behind it (`INT. HOF ---- 12A-EXT. STREET` read as ONE row), and a
  number that ends the previous heading became a boundary of its own (`I/T - RAUM 7
  I/N - FLUR` produced a third piece `7`, which shifted the number/heading column
  pairing by one row and dropped the room number from its heading). Each heading
  prefix now yields exactly one boundary, no boundary falls inside a heading's own
  text, and a run's verdict is reused only for the label parse it was judged with.
  Where a boundary falls behind a printed leader, only the leader is cut — a number
  the heading prints before it (`I/T - RAUM 7 ---- 12A-EXT. STREET`) stays with its
  heading. Internal only — no wire or public API change, so `openapi.yaml` is
  untouched.

- **AI import: scene numbers are no longer lost, and the document's own scene
  index is the contract (issue #1023).** The `SCRIPT REPORT` layout prints the
  scene number as its own block in the left margin, so no body heading carried
  one: five production imports landed with `scene_number` set on 1–7 of 40/42/43
  scenes, the model invented or omitted the rest, and single chunks were split
  into up to eleven preview rows (a 40-scene document produced 71 rows). The
  document's printed scene index is now read in its two-block shape and the body
  chunks are aligned against it, so every scene carries the number the document
  states, a count drift becomes a blocking `scene_number` finding instead of an
  empty list, `scenes_detected` reports what the document declares (40, not 71),
  and rows that merely repeat their chunk's heading are folded back and counted.
  The Golden Corpus harness now asserts the identity, not only the count.

### Changed

- **Clippy and rustfmt enforce the Google Rust Style Guide / Microsoft Pragmatic Rust
  Guidelines mechanically now (issue #1002, umbrella #1000).** Three config files plus seven
  previously allow-by-default lints make the style rules a build failure instead of a review
  comment: `backend/rustfmt.toml` (stable-only options, `edition = "2024"`, `max_width = 100` —
  no nightly knobs such as `imports_granularity`), a populated `backend/clippy.toml`
  (`std::rc::Rc` and `std::thread::spawn` disallowed) and a crate-local
  `backend/crates/core/clippy.toml` banning `Arc`/`Rc`/`RefCell` in pure domain logic. Clippy
  loads only the *nearest* `clippy.toml` — a crate-local file replaces the workspace one instead
  of merging — so the core file repeats the `Rc`/`thread::spawn` entries; a comment in both files
  says so, because dropping them would silently un-ban them in `core`. `[workspace.lints.clippy]`
  raises `disallowed_types`, `disallowed_methods`, `rc_buffer`, `redundant_allocation`,
  `clone_on_ref_ptr`, `wildcard_imports` and `redundant_clone` to `deny`, so they are hard errors
  locally and in CI. Verified to fire, not just to exist: a temporary `Arc` in `crates/core/src`
  and a temporary `Rc`/`std::thread::spawn` in `crates/infra/src` each fail `cargo clippy`, and
  `use inner::*;` fails in a scratch production module while `use super::*;` in a `#[cfg(test)]`
  module stays allowed (Clippy's own exemption for test modules — no per-module allow needed).
  Fixing the ~100 resulting findings was mechanical and behaviour-free: every refcount clone is
  now `Arc::clone(&x)` (101 sites, so a refcount bump is visually distinct from a deep clone), 16
  provably redundant `.clone()` calls are gone, and the one `rc_buffer` hit — the PDF bytes handed
  to `spawn_blocking` in `crates/infra/src/ai/pdf_inspector.rs` — is an `Arc<[u8]>` instead of
  `Arc<Vec<u8>>` (one allocation, one indirection fewer, same single copy per call). Twelve
  `#[allow]`s are all test-scoped and justified in place: eleven `clippy::disallowed_methods` for
  the stub HTTP/Vault servers that deliberately run on a plain OS thread, and one
  `clippy::disallowed_types` in `crates/core/tests/proptest.rs` because proptest's `prop_oneof!`
  names `std::sync::Arc` inside its own expansion. **No production `#[allow]` was added.**
  Tooling only: no wire contract, no persisted event payload, no problem code and no behaviour
  changed, and no crate version bump is owed (nothing in the workspace's public API or its
  compile-time output moved) — `api`, `core` and `infra` keep their versions.

- **`core` no longer uses `Arc<T>`: `DomainError`'s billed-usage ledger is a
  `Box<[LlmCallUsage]>` (issue #1003, umbrella #1000).** A domain error is a uniquely owned
  value, not shared concurrent state, so the per-request usage ledger of `Validation`,
  `ServiceUnavailable`, `LlmProviderQuotaExhausted` (`Option<Box<[LlmCallUsage]>>`) and
  `BreakerOpen` (`Box<[LlmCallUsage]>`) now sits behind one fat pointer and one allocation
  instead of `Arc` → `Vec` header → buffer. `with_billed_usage` / `billed_usage` keep their
  signatures, so only the field types moved; the breaker sentinel in `infra` builds and reads
  the boxed slice with the same values and ordering. Cost, recorded instead of hidden: the
  enum grows 56 → 64 bytes on a 64-bit target, because a fat pointer replaces the thin
  `Arc<Vec<_>>` pointer — pinned by `crates/core/tests/error_billed_usage.rs`, which also
  round-trips the ledger on every carrying variant. This is the baseline cleanup that lets
  the mechanical gates from the rest of #1000 land on a clean tree (`crates/core/clippy.toml`
  banning `Arc`/`Rc`, the `no-arc-in-core` ast-grep rule, `rc_buffer`).
  Two smaller cleanups ride along: `queries::ai_config::resolve_prompt` takes `Option<&str>`
  instead of `Option<&String>` (Google Rust Style Guide: accept the flexible borrowed input),
  and the `costume_category`, `outfit`, `photo` and `piece` aggregates name the command/event
  types they use instead of `use super::commands::*;` / `use super::events::*;` (production
  glob imports are the `wildcard_imports` lint's target in #1002). No wire contract, no
  persisted event payload, no problem code and no error semantics changed.

- **Crate versions (issue #1003):** `core` 0.85.0 → 0.86.0 (MINOR: breaking change to public
  `DomainError` field types — a 0.x crate takes breaking changes in the MINOR slot), `infra`
  0.97.0 → 0.97.1 (PATCH: consumes the new `core` types, no public `infra` API change), `api`
  0.76.2 → 0.76.3 (PATCH: dependency pins only). `integration-tests`, `test_support` and
  `fuzz-targets` are re-pinned to `core` 0.86.0 / `infra` 0.97.1 without a version bump.
  `openapi.yaml` is untouched — the error taxonomy on the wire is unchanged.

- **AI import: Poppler is retired — the PDF engine is pure Rust (issue #1024).**
  `pdf-inspector` (MIT) extracts script/schedule text **with geometry** and `hayro`
  (Apache-2.0 OR MIT, `#![forbid(unsafe_code)]`) rasterises page renders, so the
  runtime image no longer installs `poppler-utils`, `ai::subprocess` is deleted, and
  no `pdftotext`/`pdftocairo` subprocess is spawned anywhere in the workspace. The
  motivation is not only "no external binary": the engine returns **one item per text
  run with its own box**, so a scene number, its heading and the day column arrive as
  separate items on the same visual line instead of as one unattributable block.
  Golden Corpus, measured, release parity with the Poppler adapter it replaces:
  identical scene-chunk counts and label sequences (`292` 40, `293` 42, `294` 43,
  `Drehbuch_1` 42, `Drehbuch_2` 42 — every chunk numbered 1..N), identical zone
  verdicts on all six documents (94/98/95/104/93 pages + the 8-page schedule), and
  byte-identical scene headings for four of the five scripts (the fifth keeps the
  heading Poppler truncated). `AI_DOCUMENT_PARSER` now accepts `pdf-inspector`
  (default) and `docling`; the old `spatial`/`poppler-spatial` spellings are accepted
  as aliases for one release window, `legacy-pdftotext`/`legacy` are gone. The
  `#871` chunk fingerprint changes to `pdf-inspector-v1`, so a partially completed
  import restarts at chunk `0` instead of splicing two engines' chunks.
  **Rollback is a crate-version pin**, not a second engine: the flat-text path and
  the Poppler CLIs no longer exist.
  Four behaviours the subprocess adapter had for free and the in-process engine has
  to state: (a) **the engine call is bounded by the configured
  `request_timeout_secs`** — a blocking task cannot be `kill()`ed, so the deadline
  releases the job, its lease and its permit while the parse finishes in the
  background, and the size ceilings stay in place to bound the work itself;
  (b) **a predominantly rotated page's box is turned with its items**
  (`extract_text_with_positions_and_rotations_mem`), because `PositionFrame::Sheet`
  reports such a page in a swapped frame and the band thresholds would otherwise
  move; (c) **painter's-order deduplication is one linear pass** over a running
  widest edge instead of a containment search per kept run (a 100 000-run baseline
  would have cost ~5·10⁹ comparisons inside one job); (d) **an engine-carried space
  at a run boundary survives the join** — `pdf-inspector` keeps `"for "`'s space in
  the run's text and its advance covers it, so trimming the text alone produced
  `LeylaSherbaz`.
  Crate versions: `core` 0.84.4 → 0.85.0 (MINOR: `PageTextLayer` on `StructuredPage`
  and the `PageZone::ImageOnly` verdict), `infra` 0.96.0 → 0.97.0 (MINOR: adapter
  swap), `api` 0.76.1 → 0.76.2 (PATCH: dependency pins only). `openapi.yaml` is
  unchanged — the import wire contract did not move.

- **Crate versions (issue #1033):** `core` 0.84.3 → 0.84.4 (PATCH: bug fix in the
  index reconciliation, no public API change). `infra` and `api` need no bump and no
  re-pin — their `^0.84.0` requirement already accepts `0.84.4`, and no wire contract
  changed.

- **Crate versions (issue #1032):** `core` 0.84.2 → 0.84.3 (PATCH: bug fix in the
  index reconciliation, no public API change). `infra` and `api` need no bump and no
  re-pin — their `^0.84.0` requirement already accepts `0.84.3`, and no wire contract
  changed.

- **Crate versions (issue #1031):** `core` 0.84.0 → 0.84.1 (PATCH: bug fix in the
  index-line splitter, no public API change). `infra` and `api` need no bump and no
  re-pin — their `^0.84.0` requirement already accepts `0.84.1`, and no wire
  contract changed.

- **Crate versions (issue #1023):** `core` 0.83.0 → 0.84.0 and `infra` 0.95.0 →
  0.96.0 (MINOR both: new public API in `core`, behaviour change in `infra`).
  `api` is re-pinned to both and keeps its `0.76.1` (no further bump: no wire
  change, so `openapi.yaml` is untouched).

### Added

- **AI import: a real vision slot (issue #1013, part 1/4).** The AI
  configuration can now name the provider/model/credential that carries **page
  images** (`vision_provider`, `vision_model`, `vision_vault_key_id`,
  `vision_zdr_attested`), separately from the text assistant pair. Until now the
  page-streaming schedule extractor rendered a page PNG and sent it to
  `assistant_model`: a text-only assistant model made every Drehplan import fail
  on its first paid page call, and a vision-capable one billed the 100+ text
  chunks of a Drehbuch at image rates. `vision_* = None` keeps today's
  behaviour byte-identically; a vision provider that cannot legally carry page
  images is refused at **save** time (`422 ai-config.vision-provider-unsupported`)
  instead of on the first page. The worker wiring follows in part 2/4.
  Crate versions: `core` 0.81.0, `infra` 0.92.0, `api` 0.74.0.

### Added

- **AI import: the VLM structural-zoning pass is built (issue #1013, part 4/4).**
  The seam `DocumentZones::fell_back_to_script_body` named is finally wired: when
  the deterministic Pass 0 recognises no script page, the worker asks the
  configured vision pair to label the pages (zone names, confidence and block
  anchors — never prose, `D3`), bounded by page count and rendered bytes and
  fail-open on every failure mode. A widened verdict now records a non-blocking
  `zone_detection` diagnostic instead of widening silently, and a successful plan
  records `source = vlm` without perturbing the chunk fingerprint.
  Crate versions: `core` 0.83.0, `infra` 0.95.0.
- **AI import: a vision catalogue and a declared capability (issue #1013, part
  3/4).** `GET /v1/ai-import/providers/{provider}/vision-models` serves the
  models this workspace has verified as image-capable (Scaleway, OVHcloud,
  Nebius), and every `ModelInfo` now carries `supports_vision` so a picker can
  filter instead of offering a text model that fails on the first paid page.
  A configuration naming an uncurated model for a provider WITH a verified
  catalogue is refused at save time (`422 ai-config.vision-model-unknown`); a
  provider whose catalogue cannot be verified here (a local `ollama` tag, a
  reseller) still accepts what the operator names. Crate versions: `core`
  0.82.0, `infra` 0.94.0, `api` 0.76.0.

### Changed

- **AI import: the worker sends pages to the vision pair (issue #1013, part
  2/4).** With a vision slot configured, the page-streaming schedule extractor
  renders each page and sends it to the VISION provider/model with that
  account's own attestation; the flat-text path keeps the assistant pair. The
  `(provider, model)` breaker, the trial token, the billed-call ledger and the
  cost snapshot all follow the pair that actually billed, so a page outage can
  never hold a text job (and pages are never priced with the text model's rate
  card). Without a vision slot nothing changes. Crate versions: `infra` 0.93.0,
  `api` 0.75.0.
- **AI catalogue rotation (issue #1007).** The curated assistant-LLM and
  Decision-Model catalogues were re-checked on **2026-11-26 (UTC)** and
  rotated. Verification is not uniform, and the difference matters for the next
  refresh: OpenRouter, EURouter, Neuralwatt, `opencode`/`opencode-go` and
  Ollama answered their live `/models` catalogues anonymously, while OpenAI and
  Gemini do not (an anonymous first-party `GET /models` answers 401/403), so
  those ids rest on the official model documentation plus the models.dev feed —
  an authenticated first-party check of OpenAI and Gemini is still pending.
  Rotated: OpenAI gained `gpt-6-luna` and
  `gpt-6.1-terra` (rotating `gpt-5.6-terra`/`gpt-4.1-mini` out of
  *new-configuration* curation), Gemini `gemini-3.8-flash`, OpenRouter
  `openai/gpt-6-luna` (Decision: `liquid/d1` → `liquid/d1.2`), EURouter
  `deepseek-v4.1-flash-1017` plus the now-listed Decision model `clef`,
  Neuralwatt six flex/successor ids, and Ollama `qwen3.5:9b`. `opencode` and
  `opencode-go` no longer share one arm — their live catalogues differ
  (`mimo-v2.6-pro` is Go-only, `minimax-m2.7` is OpenCode-only), and so does the
  reasoning metadata (`kimi-k3` advertises `low|high` on OpenCode and only the
  provider-only `max` on Go). Every recommendation and every
  `default_reasoning_effort` is unchanged (#950: a version number is not
  quality evidence). **Legacy configurations remain valid:** no rotated-out id
  lost its `default_allowlist` entry or its `curated_seed` pricing row, only
  new-configuration curation moved; migration `20261126000001` seeds the 21 new
  pricing rows and its down migration removes exactly those. No transport,
  prompt, scoring-rubric, image-model or ADR-041 egress change.

- **Rust toolchain / MSRV floor 1.99 → 1.100 (issue #995, ADR-020 D2).**
  `[workspace.package] rust-version` is now `1.100`, the production builder
  image moved to `rust:1.100-bookworm` (the floor keeps matching the builder,
  as the `backend/Cargo.toml` comment requires), and the CI `msrv` job pins
  `1.100.0` instead of `1.99.0`. Per ADR-020 D2 an MSRV bump is a **MAJOR**
  change per crate; no crate is published and no deployment target exists yet,
  so this is bookkeeping only — the crate versions at this release are
  unchanged (ADR-020 D3 lockstep, `core → infra → api`, single coordinated
  workspace change). The vendored `kameo_es` patches keep `rust-version =
  "1.99"`: a dependency floor below the workspace floor is compatible and the
  patches are not ours to bump.

### Removed

- **Four dependencies cargo 1.100's new `unused_dependencies` lint flagged**
  (issue #995) — dead weight, not a behaviour change, no crate version bump:
  `api`'s `fluent` umbrella crate (every call site uses `fluent-bundle` /
  `fluent-syntax` directly), `infra`'s `rust-embed` (report templates are
  embedded with `include_str!` since #642, `RustEmbed` is used nowhere), and
  the `architecture_tests` link-time dependencies `api`, `infra` and
  `breakdown_core` — that crate's `src/lib.rs` is a comment block and its
  boundary checks read those manifests as text, so what little it links
  (`rust_arkitect`, `toml`) now sits in `[dev-dependencies]`.

### Fixed

- **CodeRabbitAI review, PR #993 (issue #974, nightly live vision smoke):**
  - **EURouter key fallback.** `AI_VISION_KEY_EUROUTER` now falls back to
    `AI_LLM_API_KEY` when `AI_LLM_PROVIDER` is UNSET (the smoke's default
    provider is `eurouter`) or names EURouter under an accepted alias
    (`openrouter_eu`, `openrouter-eu`) — the raw-value comparison skipped all
    three, so the free `/key` preflight reported as skipped with a key present.
  - **The paid page step requires a green preflight.** It is gated on
    `steps.vision-catalogue-preflight.outcome == 'success'`, so a night whose
    required catalogue check already failed does not also spend money; an
    advisory failure still returns success. Both steps select their test with
    `--exact` — the bare `vision_smoke` substring re-ran the preflight inside
    the paid step.
  - **The matrix exclusions are enforced in code.** Naming `eurouter` or
    `nebius` in `AI_VISION_*_PROVIDERS` now fails `vision_targets()` before any
    request, instead of buying a reseller vision call or asserting a gate
    breach from a repository variable.
  - **A policy contradiction is red on an advisory row.** A gate that admits an
    unattested page (`smoke-gate-regressed`) — or does not refuse it locally at
    all (`smoke-gate-not-enforced`, reported when a provider error was mistaken
    for the gate working) — is escalated to `Required`; ordinary provider
    failures stay advisory.
  - **Truncation follows the terminal `finish_reason`.**
    `LlmCallOutcome::finish_reason` exposes the status of the DECODED response,
    so a truncated first request plus a complete retry no longer fails the
    canary on the summed counters, which stay the pricing input. A failure's
    error-attached `billed_usage()` is reported instead of being dropped.

- CodeRabbitAI review, PR #967 (issue #960 multimodal schedule streaming):
  - **Flat schedule path prompt.** The legacy-PDF / plain-text import path no
    longer reuses the page-streaming vision prompt: a new `[schedule_flat]`
    default (also exposed as `schedule_flat` on `GET /v1/ai-import/defaults`
    and via the `"schedule_flat"` stored-prompt key) describes its actual
    contract — flattened text in, whole-document `ShootingSchedule` out.
  - **Shooting-day transition rule.** All three day-banner paths (standalone
    banner row, day-labelled row, end-of-page banner) now share one rule in
    `ScheduleCarryOver::apply_page`: a fresh date always updates, the SAME day
    continuing without a date keeps its date (day identity is the day NUMBER
    for `"N. Drehtag"`, not the raw label text), and a DIFFERENT day starting
    without a date clears the carried date instead of leaking it.
  - **Cast legend finalization.** Raw cast codes are kept per row
    (`ScheduleCarryOver` pending list) and resolved against the COMPLETE
    document legend by `ScheduleCarryOver::finalize_cast_refs` — both the
    structured extractor and the vision page loop call it after the last page,
    so a legend defined on a later page also resolves earlier pages' rows.
    Codes that remain unknown at finalization are dropped, as before.
  - **Legend/scene mixed pages.** `extract_spatial_schedule_rows` no longer
    drops a whole page because a `ROLLEN` marker exists: the legend REGION is
    excluded and scene rows above it survive; a legend-only page still returns
    no rows. The inline legend fallback also reads lines inside the `ROLLEN`
    heading block (parsers may merge `ROLLEN\n2 = Ben` into one block).
  - **Cast-cell row assignment.** Each right-column cast cell is assigned to
    its NEAREST scene row (± 0.015 window), so two rows closer than the window
    can no longer both inherit the same cast members.
  - **Vision transport.** `LlmClient::chat_vision_constrained` now borrows
    `&LlmVisionRequest`, so the retry wrapper re-uses one PNG allocation
    instead of cloning it per attempt.
  - **Vision decoder.** The hosted and Ollama vision paths decode through the
    provider-facing `SchedulePageExtractionSchema`: an unrelated JSON object
    without `rows` now FAILS instead of decoding as an empty page, and a
    schema-permitted modifier (`null` / free strings like `"Nur Stimme"`)
    normalizes via `ScheduleRoleModifier::parse_tag` instead of failing the
    page.
  - **Format-fallback eligibility.** The vision `response_format` fallback only
    triggers on an explicit unsupported-format rejection with status 400/422 —
    a `429` mentioning `response_format` keeps its Retry-After on the
    classification path instead of immediately re-sending the image.
  - **Permit-hold bound.** `AiImportBounds::vision_attempt_worst_case_secs`
    accounts for the one extra request the vision fallback path can send
    (hosted: 22 min + 120 s = 24 min); Ollama keeps the shared bound.
  - **Gate tests.** The compliant-provider vision test now verifies against a
    local wiremock (one expected POST, valid page answer; zero requests for a
    refused provider) instead of the live EURouter URL and a 1 ms deadline.
  - **In-process breaker gates use `admits_paid_call`** (CodeRabbit review,
    PR #967 round 8): a `half_open` breaker admits the claim-fenced trial
    holder inside the hosted and Ollama clients, so the trial actually runs
    its recovery probe.
  - **Trial ownership refreshes per page** in the vision loop (mirroring the
    script chunk loop): a closed-after-page-1 breaker restores the full retry
    budget for the later pages.
  - **Provider failures carry billed usage** (issue #970 round 8):
    `DomainError::ServiceUnavailable` gained an optional `usage` payload
    (`with_billed_usage`), and every post-response failure path of the hosted
    and Ollama clients attaches the attempt's accumulated counters, so a hold
    persists the usage of a billed malformed response followed by a provider
    failure.
  - **Accounting reads are fail-closed**: a failed billed-call read propagates
    before any paid work instead of continuing from zero (which would let the
    completion-time overwrite erase the persisted total).
  - **Usage across breaker holds (issue #970).** The only seed of a re-drive is
    the job row's **per-request billed-call ledger**
    (`ai_import_job.billed_calls`, migration `20261124000001`):
    `AiImportQueue::append_billed_calls` appends one entry per paid provider
    request right after the call returned (and, before a hold or a terminal
    failure, the entries an error carried), and
    `AiImportQueue::recorded_billed_calls` seeds the next attempt from them.
    Three properties are deliberate:
    1. **Per request, never an aggregate.** The provider caps energy per
       request (issue #794), and `Σ min(raw_i, token_i) <= min(Σ raw, Σ token)`
       — seeding the summed counters as one entry overstated the billed energy
       of every prior request.
    2. **Independent of the completion counters.** `tokens_in`/`energy_millijoules`
       stay the completion total written by `record_worker_telemetry`, so a
       worker that died between that write and `mark_succeeded` no longer makes
       the re-drive count the stored-chunk replay on top of a total that
       already covered it.
    3. **Append-only.** The ledger is never rewritten or cleared: every entry is
       a request the provider actually billed, which stays true across a retry,
       a re-drive and a chunk-set invalidation.
    Stored chunks now replay their payload only (their usage is already on the
    ledger), the appends are owner-fenced and idempotent per key, and a FAILED
    read propagates before any paid work — an unknown accounting state is never
    treated as zero.
  - **A completion total from before the crash is reported once (issue #971).**
    The window CodeRabbit reported on PR #967 round 8 — the worker crashes
    between `record_worker_telemetry` (the completion total) and
    `mark_succeeded` — is closed by the ledger seed above, not by a second
    storage column and not by folding the two writes into one transaction: no
    read path consumes the completion counters, so a re-drive that finds a
    COMPLETE chunk set (zero paid calls) reports the ledger total — 100 for a
    100-token script, never 200. Pinned by
    `a_completion_total_from_before_the_crash_is_reported_once`
    (`crates/infra/src/ai/tests.rs`), the fresh-call variant
    `a_crashed_attempts_completion_total_is_not_counted_twice`, and the DB-seam
    test `the_completion_telemetry_does_not_touch_the_ledger`
    (`crates/integration-tests/tests/ai_import_billed_calls.rs`).
  - **Every ledger entry carries the pair that billed it** (issue #970 round
    14). The `(provider, model)` a worker calls comes from configuration, so a
    re-drive can run under a different pair than the attempt that paid for a
    request; the completion snapshot therefore prices each `(provider, model)`
    group with **its own** rate card
    (`core::ai::cost::cost_breakdown_grouped`, per-request energy caps inside
    each group) instead of pricing old requests with the current card. A
    mixed-pair job reports the summed figure and withholds the rate detail
    blocks (one rate set cannot describe two cards); an unpriced group or a
    currency mix makes the component unpriced. The ledger appends of the success
    path are retried with one stable key (a transient error must not drop a paid
    request), and both worker loops now re-check the claim right before every
    paid call (`ensure_claim_holds`) — the page loop included, which previously
    could pay for a page after `render_page` while another worker already owned
    the job. The `Uuid` parameter of the append statement is cast to
    `text` on both sides of the idempotency comparison: without the cast the
    server inferred `TEXT` for a UUID-typed bind and every append failed with
    SQLSTATE 22P03 (`an_append_is_idempotent_per_key` in
    `crates/integration-tests/tests/ai_import_billed_calls.rs` is the
    regression).

## [api-v0.71.0] – Released 2026-11-21

- Shipped artifact: `ghcr.io/<owner>/<repo>:api-v0.71.0` (immutable,
  SHA-pinned digest) plus the moving tags `api-v0.71` and `api-v0`.
- Companion crate versions at this release: `core 0.75.0`,
  `infra 0.86.0`, `api 0.71.0`.
- Covers everything since the last tagged image release `api-v0.14.0`;
  28 additive Postgres migrations ship with this image.
- **Client compatibility:** the read model and the wire contract say
  `project_id` (29 OpenAPI properties), the wardrobe is `Piece` +
  `Outfit`, and an AI-import apply is asynchronous (`202` + run). A client
  built against the `api-v0.14.0` read models is not compatible.

### Added

- **AI import is a durable, resumable operation (issues #800, #805, #863,
  #864, #899, #911, #912):** `POST /v1/ai-import/jobs/{id}/apply`
  dispatches (`202`) instead of running the row loop inside the request. A
  run has an identity, a liveness signal and a single-flight gate, renews
  its lease while it executes, and a refused apply names the run that
  blocks it. A run that died before its first progress frame no longer
  blocks the next apply, and a completed apply can no longer lose its
  target-episode summary.
- **AI import — provider breaker, held jobs and an honest retry policy
  (issues #822, #871, #925, #926, #927, #942, #945):** a deployment-wide
  `(provider, model)` circuit breaker with held jobs that persist the
  failure that parked them; one retry core shared by the five
  provider-HTTP call sites; a provider's own `Retry-After` /
  `X-RateLimit-*` is honoured as a **minimum** delay in all four
  schedulers (never while a concurrency permit is held); a quota-exhausted
  `402`/`429` is terminal and carries its own
  `ai-import.provider-quota-exhausted` code instead of the outage code,
  with a provider health/budget read beside it; a failed attempt carries
  the code-keyed failure reason and its next-retry ETA (issue #639);
  chunk-level resume with a derived cursor and a measured ETA; and an
  empty completion is a provider failure, not a validation failure.
- **AI-import cost and telemetry (issues #675, #767, #834, #887, #888,
  #900, #909, #910, #923, #924):** per-import cost transparency;
  Decision-Model token
  and energy usage priced on the Decision Model's own rate card with the
  energy cap applied per provider request; Decision-Model scene scores
  persisted (`projection_scene_scores`) and exposed on the wire; and the
  apply's own numbers — Postgres time attributed (pool wait vs.
  statement), append count and `WRONGVER` conflicts per run, plus a
  dedicated read-model pool so an apply no longer queues behind its own
  projection backlog.
- **Event-store append cost (issue #901):** the append tail is named (the
  `1 + N` fsync path), the SierraDB idle sync interval is pinned to 4 ms in
  both compose runtimes, and an append baseline is committed.
- **Apply throughput (issues #887, #888):** the mapping table is read once
  per apply run instead of per aggregate, and draft rows are applied
  concurrently against a measured bound.
- **Per-config `reasoning_effort` (issues #946, #948, #949):** `AiConfig`
  gains an optional `reasoning_effort` — additive and optional by design,
  `None` sends no field — plus a curated per-`(provider, model)` default,
  the per-config override, and a nightly probe that prices the
  output-token/wall-clock trade.
- **AI-import targets (issues #763, #771, #827, #829):** an upload may
  target a **season** instead of a block, a block-less import receives its
  target block later, the target is frozen once the review commits, a
  contradictory target is refused, and a job identifies itself by uploaded
  file name and imported episode(s). The import also reads and publishes
  the script's own **block** instead of whichever block happens to be
  active.
- **Extraction coverage (issues #581, #677, #695, #706; OpenSpec changes
  `ai-import-outfit-and-pieces`, `ai-import-decision-outfit-continuity`):**
  the script import extracts episodes, shooting days (preview, apply and
  scene→day scheduling), character categories and `DraftOutfit`s with
  derived `DraftPiece`s, plus a second pass that keeps outfits continuous
  across scenes. Cross-row character-category conflicts surface as
  extraction uncertainties instead of a silent merge; scene `(OT)`/`Ep.`
  markers, set-shorthand moods, the Dispo TL;DR and the
  `Episode.Scene` schedule syntax are parsed rather than guessed (issues
  #721, #826), and the extraction schema is hardened for strict Structured
  Outputs (issue #726).
- **ES-native reservation streams (issue #586, ADR-036):** the four
  cross-aggregate uniqueness invariants (episode/season/block numbering per
  `(series_id, number)` and `scene_shoot` pair-uniqueness) claim a synthetic
  `reservation-*` stream (`ExpectedVersion::Empty`) **before** the aggregate
  append, so a racing command answers the invariant's registered `409` with
  no losing aggregate event. Claim → append → compensate: a handle-rejected
  command releases inline, an unknown append state is left to the reaper,
  and the reaper resolves candidates strictly against the event store
  (realized → consumed, crash orphan → released).
- **Project-scoped costume roles** (OpenSpec change
  `project-scoped-membership`): a costume-department role is held
  block-scoped **or** project-scoped (`projection_project_membership`, one
  stream per project, bootstrapped on season creation), and every
  season-scoped check resolves the effective role fail-closed through
  `MembershipRepository::effective_costume_role_in_season` instead of
  re-implementing the precedence.
- **Per-character appearances read model (issue #621):** `GET
  /v1/characters/{id}/appearances` serves every scene the character appears
  in, in script order, with that character's own ordered costume beats
  (backing the Cast view's "Ring binder per role", issue #611).
- **Provider discovery wire (issues #732, #736):** `AiProviderInfo` gains
  an additive decision capability, and a dedicated image-generation model
  catalog is served by
  `GET /v1/ai-import/providers/{provider}/image-models`.
- **Wardrobe split — `Piece` (fundus) and `Outfit` (character look)**
  (OpenSpec change `separate-piece-and-outfit-domain`): one `Costume`
  aggregate becomes a fundus garment with one optional category and a
  character's composed, layered look with `variant_of` forks; scenes cast
  outfits, never bare pieces.
- **`SeriesId` → `ProjectId`, layers 1–3 (issues #591, #599, ADR-035):**
  the tenant container is a `Project`, the projection columns and indexes
  say `project_id` (migration `20261008000001_projection_project_id` with
  an exact inverse), and the 29 OpenAPI `series_id` properties and
  `?series_id=` parameters are `project_id`. Persisted event payloads keep
  `series_id`, deliberately and permanently.
- **Season lifecycle and repertoire (issues #533, #534, #535):**
  `ArchiveSeason` + `SeasonArchived` + `archived` in `projection_season`;
  season repertoire as real aggregate state (`AddCostumeToSeason` /
  `RemoveCostumeFromSeason`); series-level costume-photo authorization.
- **Reports, meta and operations:** season-/episode-scoped aggregated
  Soll-Ist reports (issue #571); `GET /v1/meta/versions` (issue #656) and
  `GET /v1/meta/credits` (issue #655); `GET /v1/me/capabilities` with an
  exact pre-tap credential gate (issue #816); a descriptive, configurable
  `User-Agent` on the provider HTTP clients (issue #521); streamed
  AI-import progress with a cadence-based ETA (issue #762).
- **Episodes, characters and job hygiene:** create-or-assign recovery on
  `episode.number-already-exists` (issue #665); cross-block episode-number
  conflicts that name their location and offer a navigable recovery
  (issue #705); resolvable `field_ambiguity` uncertainties with dedicated
  apply-gate problem codes (issue #663); editable character role type via
  `PATCH /v1/characters/{id}/category` (issue #678); and
  `DELETE /v1/ai-import/jobs/{id}` (issue #671).
- **Dev runtime and build hygiene:** a safe, repeatable dev data reset that
  preserves the configuration (issue #770); `scripts/reclaim-disk.sh`
  (AGENTS.md §8 / issue #631); a repairable lapsed Vault app token; and no
  incremental compilation in the dev/test profiles.

### Fixed

- **AI import:** a script import can no longer lose scenes silently (issue
  #758); Word→PDF export artifacts and the `SCRIPT REPORT` text column no
  longer break scene recognition or the scene numbers; the inline `(OT)`
  marker and the `Ep.`-suffix rules resolve in the prompt (issue #826); the
  deterministic meta-summary guard holds (issue #668) and the outline-block
  summary boilerplate is suppressed at the prompt source (issue #607); one
  acknowledgement per `(scene_index, field)` pair (issue #821); preview
  rows no longer render "?" for a number the document states; and a
  finished import no longer shows "Vorschau wird gespeichert …" forever.
- **Vault and dev tooling:** Vault auth failures are classified, the app
  token is renewed and the retry path is observable (issue #637), and the
  keep-list export refuses an empty export, verifies the replay and
  self-restores (issue #810).
- **Decision Model:** the System One wire contract was wrong in both
  directions, the scoring pass reaches EURouter again, and the round trip
  is verified before success is reported (issues #767, #769).
- **Reconciliation:** the overlay drop is version-fenced for update
  overlays (issue #917), and the projection pass retries when the fetched
  row lags the acked version (issue #916).
- **Authorization:** handler-internal `AUTHZ-GATE` predicate errors surface
  as `500` instead of a swallowed `403` across all 19 membership gates
  (issue #537), and a leftover `DEV_AUTH_SUB` no longer defuses
  `AUTHZ_ENFORCE` (issue #935).
- **Reports:** PDF downloads work again — real font discovery instead of a
  flat `ttf`-only scan with no silent empty-renderer fallback (issue #642),
  no `500` for any non-empty report (issue #764), and Soll-Ist rows render
  values instead of a model dump (issue #766).
- **Dev:** the dev reset no longer dies on a stale dev schema, and a
  `business` reset no longer destroys the preserved configuration.
- **Security:** `rustls 0.23.46` and `hickory-proto 0.26.3` close the
  advisories published since the last cut; `cargo deny check advisories`
  is green without a workspace ignore.

### Changed

- **BREAKING (internal Rust API): `jiff` replaces `chrono` —
  `RUSTSEC-2026-0543` (issue #929, ADR-040).** `chrono` was unmaintained for
  every published version with no safe upgrade, and it serialized every
  persisted aggregate timestamp. The workspace now uses `jiff` 1.x, with
  `jiff-sqlx` as the `timestamptz`/`date` bridge in the new
  `infra::db_time` module and `utoipa`'s `jiff_0_2` feature on the schema
  side. **No wire contract moved:** `jiff`'s serde rendering is
  byte-identical to chrono's, `openapi.yaml` is unchanged, and
  `pre_migration_timestamps_round_trip_byte_identically` +
  `legacy_offset_spellings_still_replay` replay pre-migration spellings
  through JSON **and** CBOR. The `RUSTSEC-2026-0543` ignore is removed.
- **Version bumps (ADR-020 D9, dependency-order lockstep):**
  `core 0.16.1 → 0.75.0`, `infra 0.20.1 → 0.86.0`,
  `api 0.14.1 → 0.71.0` — the accumulated per-PR bumps since
  `api-v0.14.0`; this cut ships whatever the tree carries.
- **Dependencies:** `rustls 0.23.46`, `hickory-proto 0.26.3`,
  `redis 1.8.1`, `utoipa`'s `jiff_0_2` feature, plus the assorted
  Dependabot cargo/actions group bumps; the workspace MSRV was raised
  (issue #605).
- **Docs and tooling:** the arc42 documentation was refreshed and reworded
  per ASD-STE100 (issue #934); SPDX headers are enforced by `--check` in CI
  and the pre-commit hook (issue #814); code-aware discovery (the
  `codebase-memory` graph) is documented as the default path for meaning
  questions.

## [api-v0.14.0] – Released 2026-10-04

- Shipped artifact: `ghcr.io/<owner>/<repo>:api-v0.14.0` (immutable,
  SHA-pinned digest) plus the moving tags `api-v0.14` and `api-v0`.
- Companion crate versions at this release: `core 0.16.0`,
  `infra 0.20.0`, `api 0.14.0`.
- Covers everything since the last tagged image release `api-v0.7.1`.

### Added

- **Scene costume casting (issue #546):** ordered costume beats per
  `(scene, character)` pair — scene-side costume casting with sequence
  ordering, plus the AI-import persistence of the extracted scene
  relation via `AssignCharacter` + `AddCostumeBeat` mapping-row phases.
- **Costume details (issues #544, #545):** create, edit, and delete
  costume details.
- **One costume = one category:** `category_id` moves onto the costume,
  replacing the many-to-many association; costume category picker
  support in the API surface.
- **Season repertoire (issue #453):** unassigned costumes become visible
  in their season's costume stream.
- **AI import:** provider replacement (issue #528); combined input and
  config editing improvements; dedicated `ai-import.disabled` problem
  code for the feature flag; scoped forbidden wire codes.
- **EU AI Act compliance:** Art. 50 AI provenance on scenes and Art. 4/50
  transparency surfaces (point-of-interaction disclosure).
- **Reliability / cross-aggregate invariants (issues #404, #37):**
  uniqueness enforced at the API edge with projector savepoint-skip for
  the authoritative constraints; generic projection dead-letter
  (durable `projection_dead_letter` row, checkpoint advance, health
  signal) so a permanent constraint violation never kills the projector;
  authenticated projector-health ops endpoint.
- **Dev runtime:** Vault overlay + credential-role bootstrap; one-liner
  to enable AI import for the host-run dev API; deterministic
  block-conflict fault injection for the wizard Gherkin suites;
  dev-flavor `DEFAULT_SERIES_ID` bootstrap guard + fault injection.
- **ADR-031:** extraction-rejection regression tests + wizard fail-fast.
- **Tier-4:** DB-backed regression test for the #404 numbering-projector
  path; CommandService-driven CreateScene round-trip restored.

### Fixed

- **Photos:** `photo_thumbnail_saga` no longer crash-loops on aggregate
  misses; the upload 201 response is built from command output instead
  of a projection read; photo commands allowed on repertoire-scoped
  costumes; photo commands gated on character assignment.
- **Settings / credentials:** the binding owner is verified on credential
  rotate/revoke; a `vault_key_id` the caller does not own is rejected.
- **Queries:** scene read-model fan-out deduplicated over joined pivots.
- **Concurrency:** stale-version writes emit `409
  concurrency.version-mismatch` instead of a generic 422
  aggregate-version error across remaining aggregates.
- **Error surface:** AI-import and settings-credential errors key on
  scoped wire codes the backend actually emits; OpenAPI `value_type`
  overrides carry `Option` nullability.

### Changed

- **Dependencies:** utoipa 5 → 6 and utoipa-swagger-ui 9 → 10 in
  lockstep; OpenTelemetry crate family 0.33 in lockstep; opendal 0.59;
  redis 1.7; assorted cargo minor/patch bumps via Dependabot groups.

## [api-v0.7.1] – 2026-08-13

Patch image release; see git history for details.

## [api-v0.7.0] – 2026-08-13

Minor image release; see git history for details.
