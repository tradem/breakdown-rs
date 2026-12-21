<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: space-bunny-free (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4-flash (opencode-go) -->
<!-- Co-authored-by: longcat-2.0-free (opencode) -->
<!-- Co-authored-by: hy4-preview (opencode-go) -->
<!-- Co-authored-by: muse-spark-1.3-contributor (opencode-go) -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->
<!-- Co-authored-by: gemini-4-argon (opencode-go) -->

# Changelog

All notable changes to the `infra` crate are documented here. Versioning
follows per-crate Semantic Versioning (ADR-020 D2); this changelog is the
crate-level companion to the release notes generated from conventional
commits (ADR-020 D5).

## [0.109.0] - Unreleased

### Removed (issue #1148, ADR-044 Wave 5.1 — BREAKING)

- **Contract wave: legacy event-store infrastructure removed.** Deleted
  `infra::event_store::kameo_bridge`, `infra::reservations`, the
  `event_store_migration` module and the `legacy-ES-bridge`/`SierraDB-client`/`redis`
  dependencies, along with `.patches/legacy-ES-bridge`. The `*CommandsImpl` adapters now
  dispatch exclusively over `CommandBackend` (PostgreSQL) and expose only
  `new_postgres(pool)`; `event_store::Event`/`EntityEventHandler` replace the
  external event-handler types for projection handlers and sagas.
- **Contract migration `20261218000001_drop_SierraDB_legacy`** drops
  `SIERRADB_EVENT_CHECKPOINTS` and `PROJECTION_NUMBER_RESERVATION`;
  `projection_dead_letter` and `projection_audit` remain active.
- **`dev_reset` migrated to PostgreSQL:** keep-list export/replay uses
  `PgEventStore`; the `business` wipe clears `event_store.*` tables itself and
  the level no longer needs an external volume drop.

## [0.108.0] - Unreleased
### Added (issue #1147, ADR-044 Wave 4.2)

- **Backend-switchable command adapters.** New `pg_event_store::command_backend`
  (`CommandBackend`, `BackendExecuteExt`, `CommandOutcome`) lets every
  `*CommandsImpl` adapter run over either the PostgreSQL event store or the
  legacy SierraDB `CommandService`. Every adapter gains a `new_postgres(pool)`
  constructor; the four ADR-036 creates/plan route through
  `append_with_uniqueness_claim`, `ShootingDayCommands::wrap` and the SceneShoot
  execution commands route through `append_shooting_day_wrap` /
  `append_with_day_wrap_guard` inside the append transaction.
- **PostgreSQL projector and saga wiring.** New `pg_projectors` adapters
  (`PgBridgeHandler`, typed `spawn_pg_*_projector` + audit spawners,
  `spawn_all_pg_domain_projectors`, `spawn_all_pg_audit_projectors`) reuse the
  existing SQL handlers on `PgProjectorRunner`. `SeasonSeedingSaga`, the four
  photo sagas and the continuity deletion saga gain `*_postgres` constructors
  and supervised `PgEventHandler` spawners.
- **PostgreSQL tier-4 test fixture.** `test_support::containers` defaults to
  PostgreSQL 16 (required by the event-store migration's `IS JSON OBJECT`
  payload guard) and exposes `pg_append_event*` / `pg_read_stream` helpers.

### Changed

- `EventStoreBackend::DEFAULT` in the API composition root is now `postgres`
  (issue #1147); `EVENT_STORE_BACKEND=SierraDB` remains the rollback path.
- Tier-4 integration suites (command adapters, round trips, projector/audit/
  saga suites) now run against a single PostgreSQL container.

## [0.107.0] - Unreleased
### Added (issue #1146, ADR-044 Wave 4.1)

- **`event_store_migration`: SierraDB -> PostgreSQL event-store backfill and
  parity verifier.** `backfill` enumerates every domain stream from the read
  model (`infra::queries::event_store_migration::domain_stream_ids`: the category
  projection tables plus `projection_audit`, which keeps the ids of deleted
  aggregates), reads each stream with `ESCAN`, translates the compact-CBOR
  payload and `legacy-ES-bridge` metadata envelope into the canonical JSON wire form
  (a 16-byte CBOR byte string is a `serde`-compact UUID and renders as its
  hyphenated string; every other byte string is a hard error), and inserts the
  events in causal order into `event_store.es_streams` / `es_events` with
  `ON CONFLICT (event_id) DO NOTHING` inside one transaction. `reservation-*`
  bookkeeping streams are never copied; `es_uniqueness_claims` is derived from
  the realized `SeasonCreated`, `BlockCreated`, `EpisodeCreated` and
  `SceneShootPlanned` events with the canonical ADR-036 key builders.
  `verify` runs five read-only checks: per-stream event parity (count, version,
  event id, event type, `es_streams.current_version`), the
  `projection_audit.event_key` sets derived from the SierraDB CBOR payloads, the
  `event_store` JSON payloads and the live `projection_audit` table, the derived
  uniqueness claims against the stored rows, the `reservation-*` exclusion, and
  the row counts of the 13 entity-owned `projection_*` tables against the live
  entities the backfilled events imply (the `SceneShoot` cascades included). No
  HTTP, S3 or Vault client is called and nothing is written to SierraDB.

## [0.106.0] - Unreleased
### Added (issue #1145, ADR-044 Wave 3.3)

- **`pg_projectors`: PostgreSQL-native projector runner with `global_position`
  ordering, `LISTEN/NOTIFY` wake-ups, `#404` savepoint-skip and `#37`
  dead-lettering.** `PgProjectorRunner` locks one
  `event_store.es_checkpoints` row per projector (`FOR UPDATE`), fetches
  `event_store.es_events` for the handler's categories in strict
  `global_position` order, and runs each event inside `SAVEPOINT sp_event`.
  A 23505 on one of the four authoritative ADR-036 projection constraints rolls
  back the savepoint, logs a `warn!` and skips the event without a dead-letter
  row; any other permanent error (SQLSTATE `22*`/`23*` or a `Decode` payload
  failure) is retried up to 5 times, then recorded in `projection_dead_letter`
  (fixed `partition_id = 0`, `sequence = global_position`) and logged at
  `error!` with the `#37` marker while the checkpoint advances. Transient
  errors roll the batch back immediately (no in-batch retry) and propagate to
  the supervisor. `run` subscribes a `PgListener` to `es_events` with a polling
  fallback (`2 s` production default, `TEST_POLL_INTERVAL` 50 ms); a
  one-connection pool disables the listener, and shutdown drains are bounded to
  the events pending when shutdown was observed before `run` returns `Ok(())`.
  `with_batch_size` rejects limits below 1.
  `ProjectorHealthRepository::event_store_checkpoint_progress` reads the
  PostgreSQL cursors. `PgEventStore` appends now hold
  `APPEND_ORDER_LOCK_KEY` from position allocation through commit so a
  projector checkpoint cannot skip a still-uncommitted lower
  `global_position`. Existing `legacy-ES-bridge::PostgresProcessor` projectors and
  compositions stay unchanged.

## [0.105.0] - Unreleased
### Added (issue #1144, ADR-044)

- **`pg_event_store` implements `breakdown_core::es::EventStore` on
  PostgreSQL (`PgEventStore`) plus the transactional write controls
  (`PgAggregateExecutor`).** `append_to_stream` locks/creates the
  `event_store.es_streams` row, validates `ExpectedVersion` (`Empty`,
  `Exact`, `Any`), inserts the event batch with consecutive zero-based
  `stream_version`s and UUIDv7 event ids, advances `current_version`, emits
  `pg_notify('es_events', '{category}:{last_global_position}')` and commits
  in one transaction (`DomainError::VersionConflict` on mismatch, with
  `UNIQUE (stream_id, stream_version)` as the authoritative backstop);
  `read_stream`/`stream_version` decode `recorded_at` through `db_time`.
  `append_with_uniqueness_claim` inserts the ADR-036 claim row in the same
  transaction and maps a competing holder to the invariant's registered 409
  (`season`/`block`/`episode.number-already-exists`,
  `scene-shoot.pair-already-exists`); `append_with_day_wrap_guard` and
  `append_shooting_day_wrap` take the per-day `pg_advisory_xact_lock` (5 s
  `lock_timeout`, identical `lock_key` derivation to `WrapFinalityGate`) and
  reject `SceneShoot` execution appends on a wrapped `shooting_day` stream
  with `DomainError::ShootingDayWrapped`. `event_store::lock_key` is now
  public for the shared derivation. `composition.rs` still wires SierraDB
  (Wave 4 owns the switch).

## [0.104.0] - Unreleased
### Added (issue #1143, ADR-044)

- **Expand migration `20261217000001_postgresql_event_store` adds the
  PostgreSQL event store (`event_store.es_streams`, `es_events`,
  `es_checkpoints`, `es_uniqueness_claims`) and the `read_models` schema with
  `read_models.v_unarchived_wrapped_shooting_days`.** A `CHECK` constraint
  (`event_store.payload_is_json_object(payload)`) uses SQL/JSON `IS JSON OBJECT`
  to reject non-JSON or non-object bytes while accepting valid JSON objects
  (including `\u0000` escapes JSONB cannot represent). Bootstrap defaults grant
  only `SELECT, INSERT` in `event_store`; mutable tables get explicit grants,
  and the migration revokes `UPDATE`/`DELETE` on `event_store.es_events` in its
  own transaction. Existing projections and `SierraDB_event_checkpoints` are
  untouched.
### Changed (issues #1141, #1142, ADR-044)

- **All command adapters, projectors, sagas and dev-reset dispatchers drive the
  migrated aggregates through `event_store::kameo_bridge`.** Every
  `*CommandsImpl` adapter, the 13 projectors (`EntityEventHandler`), the
  photo/reporting/season-seeding sagas and `dev_reset::imports` now dispatch and
  subscribe via `KameoEntityBridge<Aggregate>`, `KameoEventBridge<Event>` and
  `KameoCommandBridge<Command>`; the external framework dependency stays in
  `infra` until Wave 5 (SierraDB removal). No wire-format, error-type or
  projection-schema change; event payloads remain byte-identical.

## [0.103.0] - Unreleased
### Added (issue #1140, ADR-044)

- **`event_store::kameo_bridge`: compatibility bridge from `core::es` to
  `legacy-ES-bridge`.** `KameoEntityBridge<A>` implements `legacy-ES-bridge::Entity`,
  `legacy-ES-bridge::Apply` and `legacy-ES-bridge::Command` by delegating to
  `Aggregate`/`HandleCommand`; `KameoEventBridge`/`KameoCommandBridge` satisfy
  the framework trait bounds without an orphan-rule or core-dependency leak
  (the event wrapper is serde-transparent so payloads stay byte-identical).
  The bridge tracks the canonical domain version (number of events applied
  through `Apply`) for both core hooks and forwards trusted `EventMetadata`
  from the `legacy-ES-bridge` command context. Existing aggregates are not migrated yet.

## [0.102.0] - Unreleased
### Changed (issue #1139, ADR-044)

- **Multi-query read models run in a `REPEATABLE READ READ ONLY` snapshot.**
  `SceneShootReportRepositoryImpl` (Dispo, Shoot Day, Soll-Ist, Season/Episode
  Soll-Ist), `PieceRepositoryImpl::find_by_id`/`list_by_season`,
  `OutfitRepositoryImpl::find_by_id`/`list_by_character` and
  `SceneRepositoryImpl::find_by_id` now execute all their `SELECT`s through
  `queries::snapshot::begin_read_snapshot`, so each read observes one consistent
  snapshot (no Read Skew). The AI payload and report-loader traits moved to
  `breakdown_core`; `infra` implements them and keeps `#[deprecated]`
  re-exports at the old paths.

## [0.101.0] - Unreleased
### Changed (issue #1138, ADR-044)

- **All projection reads now live under `infra::queries`.** The new
  `queries::internal_queries` module implements `PgAppliedEpisodeSummaryQuery`,
  `PgArchivalCandidateQueries`, `PgPhotoReferenceCountQuery`,
  `PgReservationCandidateQuery` and `PgDatabaseHealthCheck`; the AI import queue,
  report-archival ticker, photo repository, reservation reaper and API health
  check call those adapters instead of spelling `projection_*` SQL. The piece
  projector no longer reads `projection_costume_category`; `PieceRepositoryImpl`
  and the outfit-piece enrichment resolve `category_name` with a `LEFT JOIN` at
  read time. The photo and projector-health read adapters moved under
  `queries/` with compatibility re-exports at the old paths, and the ADR-042
  child deletes in the scene/shooting-day projectors use `DELETE ... USING`
  instead of a `SELECT` subquery. A new ast-grep rule
  (`projection-read-boundary`) enforces the boundary in CI.

## [0.100.3] - Unreleased
### Fixed (issue #1113, ASD-ST100)

- **A preview row's `location` is backfilled from its chunk heading when the
  extraction left it blank.** The worker treated the model's `location` as the
  only source, so a scene whose heading states the place (`292.pdf` #11, `293.pdf`
  #2) reached `continuity_candidates` with no location and a first-appearance
  figure had no script-grounded candidate (`offered_candidates = []`). The
  heading parser (`parse_location_from_heading`) now fills a blank/whitespace
  `location` for the first, heading-owned row of a chunk and never overrides a
  non-blank model value. Dependency pin: `core` 0.92.0 → 0.93.0.

## [0.100.2] - Unreleased
### Fixed (issue #1108)

- **Pass 2 offers a script-grounded candidate for every undressed cast figure,
  without paying for stub scenes.** The runner iterates
  `undressed_cast_gaps`; a scene without plausible action still buys no
  Decision-Model call (design D1) but emits a non-blocking `outfits` gap with
  the deterministic candidates, so its cast figures are no longer silently
  left without a look. The worker now calls the pass even when no Decision
  Model is configured or its resolution failed, and a paid failure / lost claim
  still leaves deterministic offers for every remaining gap; all stored offers
  are rebuilt against the final preview after attachments, so the picker's
  candidates match what `validate_continuity_selections` accepts. Dependency
  pin: `core` 0.91.0 → 0.92.0.

## [0.100.1] - Unreleased
### Fixed (issue #1107)

- **A declared `KOMPARSEN` extra the model omitted now reaches the preview and
  the read model.** The script worker runs `recover_declared_cast` on every scene
  row before category resolution and outfit grounding, so `Monika Koch`
  (`293.pdf`, scene 40, p. 93) and `Heiko Neubert` (`Drehbuch_1.pdf`, scene 39,
  p. 96) — both declared under `KOMPARSEN` on page 2 and printed on their scene's
  cast-list line — are restored with category `extra` instead of being dropped by
  the extraction. The after-chunk `recover_unplaced_declared_cast` fallback also
  restores a declared entry named only in a scene's action line when exactly one
  scene contains all of its distinctive words, which puts `292.pdf`'s
  `Mutter mit Kind` (declared p. 2 `KOMPARSEN`, scene 28 action line) into the
  preview and read model. Dependency pin: `core` 0.90.0 → 0.91.0.

## [0.100.0] - Unreleased
### Added (issue #1089, lever 5)

- **`ModelInfo.supports_script_extraction` is populated from the measured band.**
  `curated_models` sets it through `breakdown_core::ai::supports_script_extraction`
  (`true` only for a pair a corpus measurement found inside the band), and the
  decision/image/vision builders plus the live provider catalogue report `false` —
  an unverified capability is never asserted, and a live `/models` listing cannot
  carry a band measurement. Dependency pin: `core` 0.89.0 → 0.90.0.

## [0.99.0] - Unreleased
### Added (issue #1093)

- **A durable usage spool outside PostgreSQL, so a paid call's accounting cannot be lost with the
  database that refused the write.** `AiUsageSpool` (`spool`/`spooled`/`release`, plus
  `SpooledUsage { key, calls }`) lives next to the payload ports and is reached through
  `AiPreviewStore::usage_spool`, whose default is a `NullUsageSpool` — a spool that REFUSES the
  write loudly and answers the read/release with "nothing parked". Two implementations:
  `OpenDalAiPayloadStorage` (one object per idempotency key under
  `ai-import/{job_id}/usage-spool/{key}.json`, listed and sorted by key — the keys are UUIDv7, i.e.
  billing order) and `MemoryAiPreviewStore` (the double every worker harness already uses, with a
  map of its own so `handle_count_for_test` keeps counting payload blobs only). One object per key,
  not one array per job: `spool` must be idempotent per key (the drain may re-park the entry it could
  not append), and a read-modify-write of a shared object would open a lost-update window.

### Fixed (issue #1093)

- **`append_billed_calls` is idempotent per ENTRY, not only for the most recent key, and a failed
  append keeps the usage.** Every stored ledger entry now carries the key that appended it
  (`ledger_key`, added at serialization time — `breakdown_core::ai::BilledCall` is untouched, and
  `recorded_billed_calls` keeps decoding because serde ignores the extra field), and the guard asks
  the ledger (`EXISTS (… entry->>'ledger_key' = $3)`) before the transient
  `progress->>'partial_usage_key'` slot. The old slot only remembered the LAST key, so a REPLAYED
  OLDER key appended the same usage a second time — the shape the spool produces whenever a drain
  runs on a later attempt or a release failed. Keeping both arms means a row written before this
  change still dedupes with no migration. `workers::append_billed_calls_with_retry` parks the calls
  in the spool under the SAME key when its last retry fails (and still returns the error, so no
  caller's control flow changes); `workers::drain_usage_spool` appends each parked entry under its
  own key at the TOP of an attempt, before `recorded_billed_calls` seeds the cost accumulator, and
  releases it only after the append committed. Fails closed on the read and the append; a failed
  release is a warning (the entry is re-appended, and the per-entry guard drops it).
## [0.98.5] - Unreleased
### Fixed (issue #1092)

- **A worker that lost the job during a retry backoff no longer starts another paid request.**
  `workers::retry_bounded` consulted the provider breaker before every try but never the job claim,
  so the window the loop opens by itself was unguarded: `ATTEMPT_BACKOFF` (raised to
  `MAX_IN_ATTEMPT_HINT_SECS` by a `Retry-After` hint) can outlast a lease whose renewal is stuck —
  the permit survives the database, the lease does not — another worker reclaims the `running` row,
  `gate.admits()` still answers yes (the breaker is a different table), and the retry is sent and
  charged while the ledger fence (`ensure_claim_owned`) refuses the write afterwards. The loop now
  takes one optional claim hook (`Fn() -> Result<(), DomainError>`) and consults it at the same two
  points it consults the breaker — the top of every iteration and before each backoff sleep — and
  once more after `gate.admits()` and immediately before the request, since that awaited breaker
  read is long enough for the heartbeat to flag the claim as lost. One
  seam, three callers: the primary chunk extraction and the #1081 summary repair (`retry_chat`), the
  flat schedule extraction (`retry_schedule`) and the page-streaming one (`retry_schedule_page`),
  each wiring it to `ensure_claim_holds(&heartbeat, …)`. A lost claim stops the loop with the claim's
  own `domain.conflict` (never `ai-import.llm-provider-*`, never a provider narrative) and the call
  sites abandon the job instead of holding or failing it — `fail` would charge the new owner's
  attempt a retry for a job this worker never lost, and both are fence-rejected anyway. Measured by
  a call COUNT, not by time: a reclaimed job answers exactly one paid request, an already-lost claim
  zero.

## [0.98.2] - Unreleased
### Fixed (issue #1080)

- **LLM debris no longer becomes a character of the season.** The script worker applies
  `core::ai::verify_draft_characters` to every draft row before the category ladder and the outfit
  grounding run, so a value that cannot name a figure (punctuation, a truncated JSON fragment, the
  extraction's own field vocabulary) is removed from the row and reported as a non-blocking
  `DroppedRow` uncertainty under `field = "characters"` naming the offending value (bounded to 40
  characters). The drop is per character, never per row: a row that names `LEYLA SHERBAZ` and `:`
  keeps the figure, its category and its looks, and the fragment's own outfit is removed by the
  existing outfit guard (its figure is gone) and reported under `outfits`. A job-level warn line
  carries the job's `dropped` count — the prompt/model regression signal. Measured failure: nine such
  values in one `292.pdf` import, each a `projection_character` row and a `cast_look` gap.

## [0.98.1] - Unreleased
### Fixed (issue #1081)

- **A chunk answer that omits the scene's TL;DR is repaired once and then reported, instead of
  being accepted in silence.** Measured over three runs of `292.pdf` across two provider families
  (32/40, 31/40 and 27/40 scenes with a synopsis; the affected scene numbers moved from run to run
  except `#10`, `#14` and `#39`). Two causes, two answers, both in the script worker:
  a **prose block** the model answered `null` for now gets exactly ONE bounded re-request of the
  SAME `LlmChatRequest` — only the missing `summary` is taken from the second answer, its billed
  requests go on the ledger, and it is never retried again; if that does not supply one, a
  non-blocking `DroppedRow` uncertainty under `field = "summary"` names the chunk and heading, so
  the reviewer reads "the model could not summarise this scene" instead of an empty card. A
  **cross-cut stub** (day marker, cast list, `Wechselschnitt mit Bild <n>`) is neither re-requested
  nor reported: the script states no action, so `null` is correct and the apply's
  `CompletenessField::Synopsis` verdict is where such a scene surfaces. Four properties keep that
  honest, each with its own test: rows are matched on the `scene_number` the document states and
  never on position (a reordered second answer must not hand one scene another's TL;DR; an ambiguous
  match leaves the row blank so the gap is reported), the repair is PERSISTED with the chunk
  (`ai_import.ai_import_job_chunk.repair`, migration `20261211000001`) and replayed on resume instead
  of being bought again, a ledger write for a repair is not best-effort (the #970 doctrine — the
  resumed attempt reads its prior calls from that ledger), and a TL;DR the #668 guard nulled is
  reported too when no scoring pass explains it, with the score left `None` rather than a fabricated
  `0.0`. The job-level warn line
  carries `gaps` and `retried_filled`, and `None` (unscored) stays distinguishable from
  `Some(0.0)` (a guard-nulled meta-summary) end to end.
### Fixed (issue #1074)

- **The read model no longer asserts a relation two projectors write, so a lagging parent can
  no longer drop a child row.** Three projection tables referenced rows that OTHER projectors
  write, so a child event could reach its handler before its parent row existed: the insert
  answered SQLSTATE 23503, `legacy-ES-bridge` retried it 5× (single-digit seconds), and past that budget
  the class-23 classification called it PERMANENT — the event was dead-lettered and the child row
  was silently dropped with one log line as the only evidence. Measured on the Golden Corpus gate
  (40-scene broadcast import through the real provider, run `48363321738`): **76** such
  violations in ONE run (42 × `projection_scene_shoot_scene_id_fkey`, 26 ×
  `projection_scene_shooting_day_shooting_day_id_fkey`, 8 ×
  `projection_scene_shoot_shooting_day_id_fkey`), every one recovered by the backoff — latent
  data loss, not observed. Migration `20261128000001_projection_cross_projector_fks` drops those
  three plus `projection_continuity_photo_scene_shoot_id_fkey` (the same defect class, found
  during discovery) and asserts none survived; a child row is now valid the moment its own event
  arrives and the projection converges when the parent lands — no timer, no dead letter. The
  `ON DELETE CASCADE` they carried moved into the projectors that own the parent rows
  (`SceneDeleted`, `ShootingDayDeleted`, `SceneShootDeleted`, children first) and into
  `dev_reset`'s wipe, which now clears the two joins that own no aggregate category. Recorded
  cost: the database stops refusing a genuinely dangling reference, because no FK can tell it
  from lag — ADR-042 documents the convention (a projection FK may only span tables ONE projector
  owns), the four constraints that stay, and that lag-vs-loss is a counting question after settle
  (`AGENTS.md` §1, runbooks §8). No public Rust API change, no wire change.

### Fixed (issue #1079)

- **A `200` whose BODY is not JSON is a retryable provider failure, not `domain.validation`.**
  Both envelope decodes (`request_decoded` for scripts and schedules, `request_vision_decoded` for
  page images) mapped ANY body that would not decode into `ChatCompletionResponse` — a body cut
  off mid-stream, a garbled proxy answer, a gateway page served with `200` — to
  `DomainError::validation`, which is non-retryable AND breaker-neutral. One such body therefore
  permanently failed a job that had already paid for 39 of its 40 chunks: issue #1079's measured
  run (`AI_LLM_MODEL=glm-5.3`, `292.pdf`, three chunks, ~40 000 paid output tokens) dead-lettered
  on attempt 1 with `validation failed: invalid LLM response: error decoding response body`.
  The two sites now share `client::classify_undecodable_body`, which answers
  `ai-import.llm-provider-unavailable` (retryable `ServiceUnavailable`, provider-attributed so
  `workers::is_provider_failure` counts it against the `(provider, model)` breaker) and keeps the
  provider's own request id in the narrative, so the failed call stays findable in its dashboard.
  Deliberately NOT merged with the CONTENT parse one layer down (`LLM JSON did not match
  <schema>`): there the envelope arrived intact and the model's own answer is at fault, which
  keeps its own bounded-budget recovery and its own classification. No in-attempt budget growth
  is granted for a decode failure — the retry belongs to the scheduler that already bounds it.
  No public-API change, so this entry rides the `0.98.1` bump above rather than adding its own.

### Fixed (issue #1079) — the `glm-5.3` reasoning-effort pin

- **`neuralwatt/glm-5.3` is pinned to `ReasoningEffort::Low`, because without the pin EVERY import
  of a real script fails.** The curated table carried a measured pin only for the `-flash`
  sibling, so this pair resolved to `None`, the wire body carried no `reasoning_effort` field, and
  the provider's own (high) default applied: one 4 KB scene chunk needed **22 890** output tokens
  — 2.8× the production ceiling `AI_IMPORT_MAX_TOKENS_PER_REQ` (8 192) — and answered
  `finish_reason=length` with `content: null`, so the chunk was retried with a doubled budget,
  paid for again, and finally dead-lettered. Measured 2026-12-10 (issue #1079, probe runs
  48590758853 and 48592612916, fixture `292.pdf`): the same chunk at `low` costs **870** output
  tokens and 5.1 s against 22 890 tokens and 113.8 s at the provider default (−96 % / −95 %), and
  the whole **40-chunk document** then completes for 15 258 output tokens and 119 s with no failed
  chunk and a content-bearing answer on every chunk of the aggregate (the probe now reports that
  per chunk as `chunks_with_content`, because a sum over scenes cannot prove it). `minimal` was
  measured too (765 tokens / 4.7 s) and rejected
  as inside run-to-run noise of `low` (a repeat `low` call of the same chunk returned 540 tokens);
  the level the model family is already pinned at wins on the smaller evidence base. The pin test
  covers the pair and its `-flex` routing variant (still unmeasured, therefore still `None`).
  No wire or public-API change: `default_reasoning_effort` is an internal profile read by
  `workers::resolved_reasoning_effort`, and `curated_models` already published all four efforts
  for this model. Recipe and numbers: `.github/instructions/ai-import.instructions.md`
  §"Reasoning effort: the per-pair pin".

## [0.98.0] - Unreleased
### Changed (issue #1066)

- **A projector spawner hands its `Supervisor` back instead of pushing it into a process-global
  registry.** `supervisor::register`/`take_supervisors` and the `static Mutex<Vec<Supervisor>>`
  behind them are gone; the 27 `spawn_*_projector` functions now return
  `projectors::ProjectorHandle<A>` (`ActorRef<A>` + the `Supervisor` of its loop, `Deref` to the
  actor) and the four photo-saga spawners return `Result<Supervisor>`. Registration is therefore
  something the *caller* does by owning the value: a boot can no longer take — or abort on its
  error path — a supervisor another caller (a test, a second composition) started, which the
  registry could not prevent because the spawners are `pub` and callable outside a boot.
  `spawn_all_audit_projectors` grew a `&mut AuditProjectorHandles` out-parameter for the same
  reason: a failure half-way now leaves the handles with the caller, which is the only place that
  can stop and join them. An audit slot is written **once**: both spawners refuse a collection that
  already holds a supervisor for the category, because re-storing would drop that supervisor — which
  *aborts* its loop instead of stopping and joining it, leaving a loop nobody can reach.
  `test-support`-gated `supervisor::live_loops::count()` and `live_loops::epochs()` make "the
  teardown joined everything" measurable (issue #1066's acceptance criterion): the loop counter
  cannot see an epoch task that was asked to abort but has not been scheduled yet, and that task
  keeps its projector `ActorRef` clone and its subscription alive.
  **Breaking (in-tree consumers only):** the return types above and the removed registry
  functions — no out-of-tree consumer can reach them, and the change lands inside the not yet
  released `0.98.0` MINOR, so no separate bump.
- **`tasks::AbortOnDrop` documents which teardown guarantee a loop gets.** "Killed" (abort, no
  wait) is acceptable exactly where a loop owns nothing worth flushing; the doc now states the
  rule and the `Supervisor` / `StoppableTask` / `AbortOnDrop` split next to it, so a new loop can
  be classified instead of guessed.

### Fixed (issue #1061)

- **A recovered day creation is no longer reported as a script apply's created day.** The
  script apply runs its rows concurrently and keeps its day cache row-local, so the row that
  reaches `create` after a sibling already appended `ShootingDayCreated` recovers the current
  version instead of failing — and `resolve_day` reported that recovery as
  `AppliedDay.created = true`, because it took the create branch. One applied day group was
  therefore reported as two (or three, timing-dependent) created days. `resolve_day` now takes
  the `appended` half of the dispatch from `created_now` (moved next to `recover_version` in
  `ai::schedule_apply`, where the other create paths already use it) and reports it as
  `AppliedDay.creation: DayCreation { Appended | Recovered | Existing }` — one `bool` could not
  serve both apply paths, because the schedule apply's run-level day cache makes its counter
  mean "day groups this run drove into a day" (a retry that recovers a crashed attempt's append
  must still report it) while the script apply must count appends only. `created_now` is now
  generic over the id the command returns, so the shooting-day path needs no `(_, version)` map.
  The script apply's `created_days` equals the number of day aggregates it created and is
  reproducible; the schedule apply's counters, `planned_scene_shoots`, the aggregates, the
  projections and the wire contract are untouched.
  **Breaking (in-tree consumers: none):** `AppliedDay.created: bool` is replaced by
  `AppliedDay.creation`, hence the MINOR bump.

## [0.97.1] - Unreleased
### Added (issue #1045)

- **`ScriptApplyResult.unresolved_completeness`.** The script apply reports the plan's
  completeness verdict — every accepted row that applies without a synopsis, without cast,
  with a cast member that has no look, or without a shooting-day assignment — computed once
  from the plan via `core::ai::scene_completeness` before the plan is consumed. It is a
  separate field on purpose: `unapplied_outfits` only records looks the extraction
  *produced* and the apply could not bind, so a figure the extraction never dressed (85 of
  126 cast links in one measured corpus episode) left no trace at all. The verdict is
  reported, never enforced — a blank synopsis or an unscheduled scene can be a legitimate
  reviewer decision, and failing the whole apply for one incomplete row would discard the
  complete ones and re-charge a paid model import.
### Changed (issue #1004)

- **Borrowed error/row/parameter types in the adapter layer (deliberate breaking change).**
  The row mappers (`map_*_row`) take `&sqlx::postgres::PgRow`, the error mappers
  (`classify_transport_error`, `map_storage_error`, `map_opendal_error`, `map_sqlx_error`)
  take their error by reference, and the `parse_*` helpers take `&str` instead of `String` —
  none of them consumes the value, which is what `clippy::pedantic`'s
  `needless_pass_by_value` reports. `VaultClient::for_test` takes `&str`.
  `run_with_restart_with_config` is no longer `async` (it only spawns the supervisor loop),
  so callers drop one `.await`. Everything else keeps its signatures; the two remaining
  by-value parameters carry a scoped `#[expect(…, reason = "…")]` (the sqlx error is
  consumed into the `DomainError` message, and the ticker config is moved into the spawned
  task).
- **`clippy::pedantic` is enabled and cleaned up** — the bulk here is the AI/projection/
  reporting adapter code (`map_unwrap_or`, `format_collect` hex encoders now write into one
  pre-sized buffer, `needless_continue`, `elidable_lifetime_names` on the `Transaction<'_,
  Postgres>` helpers, `unused_async`, `missing_fields_in_debug` via `finish_non_exhaustive`,
  `default_trait_access`). Allow-list entries with reasons live in `backend/Cargo.toml`.

### Changed (issue #1003)

- **Consumes `core` 0.86.0** and adapts to the new billed-usage representation: the breaker
  sentinel builds `Box<[LlmCallUsage]>` (`breaker_open_error_with_usage`) and
  `orphaned_usage` reads it back as a `Vec` for the caller's accounting — same values, same
  ordering, no behaviour change. Both functions keep their signatures.
- **`queries::ai_config::resolve_prompt` takes `Option<&str>` instead of `Option<&String>`**
  (Google Rust Style Guide: accept the flexible borrowed input; the body drops the
  `.map(|prompt| prompt.as_str())` hop). The read path's precedence — stored non-blank
  prompt wins, otherwise the deployment default — is untouched.

## [0.97.0] - Unreleased
### Changed (issue #1024) — Poppler retired, pure-Rust document engine

- **`PdfInspectorExtractor` (`pdf-inspector-v1`) replaces both Poppler adapters.**
  `pdf-inspector` (MIT) reads the document into **one item per text run with its own
  box**; `hayro` (Apache-2.0 OR MIT, `#![forbid(unsafe_code)]`) rasterises pages and
  `hayro-syntax` supplies the page boxes, so extraction normalisation and rendering
  cannot disagree about the page. No subprocess, no temporary file, no
  `poppler-utils` in the runtime image; the engine runs on a `spawn_blocking` task
  and is bounded analytically (`DEFAULT_MAX_ITEMS`, `DEFAULT_MAX_PAGES`,
  `MAX_RENDER_PIXELS` before the pixmap is allocated) plus the encoded-PNG ceiling.
- **The adapter segments a page in three documented steps:** baseline-clustered
  lines (tolerance `DEFAULT_BASELINE_TOLERANCE_PT`), then column cells on gaps wider
  than `DEFAULT_CELL_GAP_EM`, then a band-restricted vertical merge of
  continuations (`DEFAULT_LINE_MERGE_EM`). One block per visual line was measured and
  rejected: the shooting schedule's grid row is five columns on ONE baseline, and
  the scene index pairs a number column with a heading column.
- **`DESCENT_EM`: the glyph box includes a nominal descent.** The IR's band
  constants were calibrated on Poppler's boxes (`[baseline − 0.78 em,
  baseline + 0.21 em]`); a baseline-anchored box without the descent shaves ~0.2 em
  off every line's bottom edge, which flips a top-of-page line across the 0.09
  header threshold — it cost day 1 of a 16-day shooting schedule in the corpus.
- **Removed:** `ai::spatial_pdf` (`SpatialPdfExtractor`, `parse_bbox_layout`,
  `SPATIAL_PARSER_FINGERPRINT`), `ai::pdf` (`LegacyPdfToTextAdapter`,
  `pages_from_layout_text`, `LEGACY_PARSER_FINGERPRINT`) and `ai::subprocess`
  (`run_bounded`, `render_page_png`). `AI_DOCUMENT_PARSER` now accepts
  `pdf-inspector` (default) and `docling`; `spatial`/`poppler-spatial` stay accepted
  as aliases for one release window, `legacy-pdftotext`/`legacy` do not.
- **`workers::streams_page_images` takes only the source format.** Every PDF adapter
  renders pages now, so the former `legacy-pdftotext` exception is gone; a PDF
  schedule job without a page transport fails loudly instead of degrading to one
  flat request.

## [0.96.0] - Unreleased
### Changed (issue #1023)

- **`scenes_detected` is what the DOCUMENT declares.** The script worker reports
  `segmented.declared_scene_count` (the scene-index entry count) instead of the
  chunker's cut count, falling back to the chunk count only for a document
  without an index. Before this the two were the same number by construction, so
  `40 detected / 71 produced` was visible in the job row and alarmed nobody.
- **One row per chunk is enforced server-side.** A model row beyond the first
  that merely restates its chunk heading (`restates_chunk_heading`, covering the
  observed `(2)` … `(11)` numbering suffix) is folded back into the first row and
  counted in `scenes_folded`, logged on the job. `scenes_extracted` keeps
  counting MODEL ROWS, so the fold stays visible instead of being silently
  undone — the prompt alone is an instruction, not a guarantee (same doctrine as
  the #668 meta-summary guard).
- Follows `core` 0.84.0: every script chunk now carries the scene number and the
  shooting day the document's own index states.

## [0.95.0] - Unreleased
### Added (issue #1013)

- The bounded VLM structural-zoning pass in the script worker: when the
  deterministic Pass 0 recognises no `ScriptBody` page
  (`DocumentZones::fell_back_to_script_body`), the worker asks the configured
  vision pair to LABEL the pages — one rendered page at a time, bounded by
  `AI_IMPORT_MAX_ZONING_PAGES` (default 12, `0` disables) and by
  `AI_IMPORT_MAX_RENDERED_TOTAL_BYTES`.
- Fail-open by contract: a denial, a timeout, a rejected answer, an exhausted
  budget or an adapter that cannot render (`AI_DOCUMENT_PARSER=legacy-pdftotext`
  refuses `render_page` by name) ends in one `warn!` and today's widened
  segmentation. A successful plan marks `StructuralPlan::source = vlm`.
- `chat_vision_zone_labels` implemented in both transports (OpenAI-compatible
  with the same pre-egress gate as the schedule page path, Ollama local with a
  fail-closed provider check). `request_vision_decoded` now takes the fallback
  schema as a parameter, because it serves two answer shapes.
- The zoning pass runs under the job's `LeaseHeartbeat` and re-checks ownership
  before every paid page request (`process_with_cast` now covers the extraction
  and zoning phase, which used to sit between the source-load heartbeat's stop
  and the chunk loop's own start). A lost claim is the ONE refusal that is not
  fail-open: it abandons the job with `DomainError::Conflict` instead of
  widening the segmentation.
- Each zoning page's usage goes on the job row's billed-call ledger before the
  loop continues, attributed to the VISION pair, and the usage an error carries
  is recorded before the fallback runs — so the cost snapshot and the per-model
  pricing see the zoning spend and a later page's failure cannot discard the
  pages billed before it.
- `chat_vision_zone_labels` on the Ollama client now applies the provider
  breaker before its paid request, like `chat_constrained` and
  `chat_vision_constrained`; a refusal returns the breaker sentinel with empty
  usage. The zoning loop has no `ProviderGate` of its own, so without the guard a
  page the pair already fails on was re-sent once per page.

## [0.94.0] - Unreleased
### Added (issue #1013)

- `provider_registry::curated_vision_model_ids` / `curated_vision_models` — a
  THIRD curated list (text / image-generation / vision), a pure re-export of
  `core::ai::vision`. `curated_image_model_ids` is deliberately not overloaded:
  a diffusion generator produces images, a vision model reads them.
- Every `ModelInfo` constructor now sets `supports_vision`: `true` for the
  vision catalogue, and for a text-catalogue entry only when the model is in the
  verified vision list (a live `/models` listing never asserts the capability —
  a provider's response does not say which entries accept images).

## [0.93.0] - Unreleased
### Changed (issue #1013)

- `AiWorkerConfig` gained `vision: Option<AiWorkerVisionConfig>` — the
  provider/model/credential that carries PAGE IMAGES, resolved all-or-nothing
  in `find_worker_config`. A partially-set projection row degrades to `None`
  with a warning, i.e. the assistant-pair fallback, never a half-configured
  page client.
- `ScheduleImportWorker` gained `vision: Option<ScheduleVision>` and the
  page-streaming path now sends its pages to the VISION pair: the transport
  (`Arc<dyn LlmClient>`, because the vision provider can have a different
  concrete client type), the `(provider, model)` breaker gate, the trial token,
  the billed-call ledger attribution and the request's `zdr_attested` all follow
  that pair. The flat-text path keeps the assistant pair unchanged.
- The config's `reasoning_effort` is NOT forwarded to a distinct vision pair:
  it was validated against the assistant model, so the page call defers to the
  vision provider's own default instead of risking a `400`.
- `compute_cost_snapshot` now takes this attempt's requests ALREADY attributed
  to the pair that billed them (`&[BilledCall]`), so one schedule attempt can
  span two rate cards — pages priced from the vision row, flat text from the
  assistant row. An unpriced vision pair degrades the extraction component to
  `unknown` instead of borrowing the assistant price.

## [0.92.0] - Unreleased
### Changed (issue #1013)

- Migration `20261127000001_ai_config_vision_slot` adds four nullable/defaulted
  columns to `ai_import.projection_ai_config` (`vision_provider`,
  `vision_model`, `vision_vault_key_id`, `vision_zdr_attested`) — the read-model
  half of the Vision slot. A row without the slot is indistinguishable from a
  pre-#1013 row.
- `projectors::ai_config` writes the four columns in both the `Created` upsert
  and the `Updated` assignment (the aggregate emits the whole resolved slot, so
  a cleared slot projects as NULL/NULL/NULL + FALSE).
- `queries::ai_config::{find_by_id, list_for_user}` project the slot back into
  `AiConfigView`; an unknown `vision_provider` string degrades to `None` with a
  warning instead of failing the read (same posture as `decision_provider`).

## [0.91.0] - Unreleased
### Changed (issue #1007)

- `ai::provider_registry::curated_model_ids` rotated against the catalogues read
  on 2026-11-26 (sources in the function's doc comment): OpenAI, Gemini,
  OpenRouter, EURouter, Neuralwatt and Ollama moved to their successors, and
  `opencode` / `opencode-go` got SEPARATE arms because their live catalogues
  differ (`mimo-v2.6-pro` is Go-only, `minimax-m2.7` is OpenCode-only). The
  registry tests now pin the exact ordered list per provider instead of
  asserting non-emptiness. `recommended_model` is unchanged (#950: a version
  number is not quality evidence).
- `ai::catalog::default_allowlist` gained every newly curated id — plus
  `deepseek-v4.1-flash`, which was curated but missing, so the catalogue gate
  refused a model the picker offered. NO rotated-out id was removed: a persisted
  `AiConfig` and a historical cost snapshot still resolve. Regression gates:
  `every_curated_model_is_allowlisted` and
  `rotated_out_ids_stay_in_the_legacy_allowlist`.
- Migration `20261126000001` seeds the 21 new `curated_seed` pricing rows of the
  rotation (decision models keep `output_nano_per_million = 0`; Neuralwatt keeps
  its energy billing). No existing row is deleted or repriced — that stays the
  live pricing refresh worker's job — and the down migration removes exactly the
  rows the up migration introduces.

### Added (issue #968)

- `CuratedProviderUrls::base_url` serves the three EU vision fallbacks of
  ADR-041 `D2` — `https://api.scaleway.ai/v1`,
  `https://oai.endpoints.kepler.ai.cloud.ovh.net/v1`,
  `https://api.tokenfactory.nebius.com/v1` (re-pinned 2026-11-25 from the
  providers' own documentation). The issue-#170 HTTPS-only + same-origin
  redirect + DNS-pinning policy covers them automatically, because
  `hosted_origin_host` derives from these values.
- `PROVIDER_REGISTRY` gained the matching entries (`scaleway`,
  `ovhcloud` + alias `ovh`, `nebius` + aliases `token-factory`/`token_factory`),
  `curated_model_ids` the verified vision models of each provider,
  `recommended_model` the vision-capable flagship of each, and
  `default_allowlist` every new curated id.
- `projection_ai_config.zdr_attested` (migration `20261125000001`) plus the
  projector/read-model plumbing, and `AiWorkerConfig.zdr_attested` feeding
  `LlmVisionRequest.zdr_attested` into the pre-egress gate.
- `ai_model_pricing` `curated_seed` rows for the six curated fallback models, so
  `compute_cost_snapshot` prices their page calls instead of reporting honest
  absence (migration `20261125000002`).

### Changed (issue #968)

- The vision egress gate resolves `vision_egress_policy_for_config(provider,
  req.zdr_attested)`: a provider whose ZDR is an account switch is refused
  until the AI configuration attests it.

## [0.90.0] - Unreleased
### Added (issue #960)

- `ai::client::OpenAiCompatibleChatClient` implements
  `chat_vision_constrained` / `extract_schedule_page`: the ADR-041 `D2`
  pre-egress policy gate runs before any base64 encoding or HTTP call, the
  page PNG rides as an `image_url` data URI next to the text context part,
  and the text path's bounded retry semantics carry over (breaker consult per
  billable request, usage accumulation, truncation-budget growth) plus ONE
  bounded plain-JSON fallback for providers that reject combined
  `image_url` + strict `json_schema` bodies.
- `ai::ollama::OllamaChatClient` implements the multimodal transport with the
  page PNG in Ollama's `images` array (zero Vault lookup, local-only policy,
  same bounded parse retries).
- `ScheduleImportWorker::process` streams spatial PDF schedules PAGE BY PAGE
  (`extract_pdf_pages`): render-on-demand → one vision call per page with the
  `<carry-over>` + `<spatial-text-hint>` context → `ScheduleCarryOver` merge
  → drop the PNG. Enforces the document-wide rendered-byte ceiling, publishes
  per-page progress frames (`chunk = page_idx`, `chunks_total = page_count`),
  accumulates usage across ALL page calls for the `#675`/`#794` cost
  snapshot, and holds cleanly on breaker open. The
  `AI_DOCUMENT_PARSER=legacy-pdftotext` rollback target keeps the pre-#960
  single flat-text request, and native CSV / plain-text paths are untouched.
- The Golden Corpus harness (`ai_document_eval_corpus`) asserts the schedule
  pipeline through the same deterministic extraction the worker feeds:
  `sched=` expectations (row floor, distinct day count, day-1 date, `300.37N`
  shot suffix, `SB7.2`/`T3` non-episode preservation, legend modifiers,
  zero-`"Drehfrei"`).

### Changed

- `ShootingSchedule` / `ShootingScheduleRow` constructors gained the additive
  `cast_legend` / `shot_suffix` / `cast_refs` fields (`#[serde(default)]`,
  wire-compatible).

## [0.89.0] - Unreleased
### Added (issue #961)

- `WorkerDeps.character_repo` (`CharacterRepositoryImpl`, by value) lets the
  script worker load the target season's existing cast ONCE at the read boundary
  (bounded, best-effort; a miss or error becomes an empty slice) and pass it to
  `ScriptImportWorker::process_with_cast` as a borrowed slice. No write-side
  projection read, no `Arc` wrapper around the pool-backed repository.
- `ScriptImportWorker::process_with_cast` / `process_segmented_with_cast` apply
  the deterministic category resolver after each chunk, inject the compact
  `<document-context>` (cast summary + neighbor scenes) into the Pass-1 prompt,
  and verify outfits against both raw and kerning-normalized scene text.
- Pass 2 receives one neighbor bracket per preview row; `continuity_state`
  therefore sees `previous_scene` / `next_scene` transition metadata.

## [0.88.0] - Unreleased
### Added (issue #959)

- `ai::chunk_store::structural_plan_digest(&StructuralPlan) -> String` — the
  `sha256` of the plan's canonical form (empty for an empty plan), the value
  `ExtractionFingerprint::structural_plan_digest` carries. It lives here rather
  than in `core` because `sha2` is forbidden to `breakdown_core` (ADR-017):
  `core` owns the canonical rendering, `infra` owns the hashing.
- `ScriptImportWorker::process_segmented(job, worker_id, &SegmentedScript)` —
  the LLM loop over an already segmented script, so the PDF/segmentation seam and
  the paid-call loop can be tested apart.

### Changed (issue #959)

- `ScriptImportWorker::process` segments the extracted `StructuredDocument`
  through `core::ai::extract_scenes_from_structured` instead of flattening it:
  only `ScriptBody` prose becomes a chunk, so the cast list, the `SCRIPT REPORT`
  index and the multi-page `SYNOPSIS` can no longer glue themselves onto the last
  scene. `process_text` stays as the flat-text seam
  (`SegmentedScript::from_flat_text`) for the existing worker tests.
- `open_chunk_set` folds the accepted plan's digest into the `#871` chunk-set
  fingerprint next to `parser_fingerprint`, so a retry that accepted a different
  zone/anchor plan restarts at chunk `0` instead of splicing two plans.
- Scene-index reconciliation findings from the segmentation are appended to
  `ScriptContext.uncertainties` of the stored preview.
- `fingerprint_key` now also hashes `structural_plan_digest` (both components are
  appended at the end; an empty value sorts unequal to every real one, which is
  the invalidation).
- The Golden Corpus harness (`tests/ai_document_eval_corpus.rs`) additionally
  asserts zone-aware chunking, continuation-banner stripping, zero
  scene-index/body drift and the exact scene count per document, and it reads the
  expectations from the in-repo manifest `config/ai_eval_corpus.tsv`
  (`AI_EVAL_CORPUS_MANIFEST` overrides the path). The manifest is the single
  definition of the corpus, so a local run and a CI run assert the same numbers;
  a listed document missing from `AI_EVAL_CORPUS_DIR` fails the sweep, and a
  `kind = schedule` document is exempt from the script-segmentation assertions
  instead of being segmented as a screenplay.

## [0.87.0] - Unreleased
### Added (issue #958)

- `ai::pdf::LegacyPdfToTextAdapter` replaces `PdfTextExtractor` and implements
  the new `DocumentStructureExtractor` port (`parser_fingerprint =
  "legacy-pdftotext-v1"`): the same `pdftotext -q -layout` subprocess, split on
  the form feed into 1-based pages so `flattened_text()` is byte-identical to
  the old flat string. It is the `spatial` rollback target and refuses
  `render_page` by name.
- `ai::spatial_pdf::SpatialPdfExtractor` (`"poppler-spatial-v1"`): Poppler
  `-bbox-layout` XHTML → `StructuredDocument` with normalized geometry,
  `PageHeader`/`PageFooter` bands and dense `BlockAnchor`s, plus an on-demand
  `render_page` via `pdftocairo` (bounded per page). The `-layout` text is
  unchanged in behaviour — only the same page text is now carried as blocks.
- `ai::docling::DoclingHttpAdapter` (`"docling-http-v1"`): optional
  `docling-serve` sidecar adapter preserving `<table>` `colspan`/`rowspan`
  markup, with a hard response-byte ceiling and transient/permanent error
  classification.
- `ai::document_extractor::{ConfiguredDocumentExtractor, DocumentParser}`: the
  `Clone` enum selected **once** in the composition root from
  `AI_DOCUMENT_PARSER` (`spatial` default, `docling`, `legacy-pdftotext`),
  stored by value in `WorkerDeps` and `match`-dispatched (no
  `Arc<dyn DocumentStructureExtractor>`, no double `Arc`).
- `ScriptImportWorker<Q, C, E = LegacyPdfToTextAdapter>` and
  `ScheduleImportWorker<Q, C, E = LegacyPdfToTextAdapter>` are generic over the
  port; `chunk_store::fingerprint_key` folds `parser_fingerprint` into the
  `#871` key.
- `crates/infra/tests/ai_document_eval_corpus.rs`: the env-gated
  `AI_EVAL_CORPUS_DIR` Golden Corpus harness (ADR-041 `D8`), which skips
  cleanly when unset — copyrighted broadcast PDFs never enter Git.

### Changed (issue #950)

- `ai::provider_registry::curated_model_ids(EURouter)` and
  `recommended_model(EURouter)` point at `mistral-large-4` (the only eurouter
  successor that declares `reasoning_effort`; the live catalogue was re-read on
  2026-11-21). `mistral-large-3` stays in `ai::catalog::default_allowlist` and
  the `ai_model_pricing` seed — a pure catalogue refresh must not invalidate
  persisted `AiConfig` records.
- `the_eurouter_recommendation_publishes_an_effort` is the regression gate: it
  fails if the recommendation is ever rotated back onto a model without the
  parameter. `mistral-large-4` is deliberately NOT pinned in
  `default_reasoning_effort` — declaring the knob is a capability, not a
  measured saving; the measurement this issue owes is still outstanding
  (eurouter answered `503`/timeouts through 2026-11-21).

### Added (issue #942 W4)

- `KeyEndpointAccountProbe`: the user-facing account read (`GET {base}/key` for
  the hosted providers, the unauthenticated `GET /api/tags` for Ollama), built on
  the same curated redirect/proxy/User-Agent policy and the same short
  `probe_timeout()` as the breaker probe.
- `CachedAccountProbe`: a 60 s TTL cache keyed `(user_id, provider, vault_key_id)`
  — keyed by provider alone it would serve one user's balance to another, and the
  Vault reference makes a key rotation a miss instead of a stale number.
- The `/key` verdict table is now ONE shared read (`read_key_endpoint`), so the
  breaker's gate and the health display cannot disagree; the breaker maps
  `Unknown ⇒ NotUsable`, the display keeps `unknown`.

### Fixed (2026-11-20 empty-completion incident)

- **An LLM answer with no content is a provider failure, not a validation
  failure.** A `200` whose `choices[0].message.content` was `null` (or blank)
  became `DomainError::validation("LLM response contained no content")`:
  `is_retryable() == false`, so `retry_bounded` granted **zero** in-attempt
  retries and `mark_failed` dead-lettered the job after ONE paid request — while
  the truncation retry beside it (`next_truncation_budget`) would have retried
  the same class of answer with a doubled output budget. Production hit this on
  a real import (`292.pdf`, chunk 0 = 4 154 bytes, ~71 s response): the job
  dead-lettered instantly and nothing said why. The decision now lives in
  `step_for_response` (pure, unit-tested): content ⇒ decode, no content ⇒ grow
  the budget and re-request (bounded by `MAX_TRUNCATION_RETRIES`), and once the
  bound is spent ⇒ `DomainError::llm_provider_unavailable`, i.e. retryable and
  counted by the `(provider, model)` breaker, so a persistently empty endpoint
  is HELD with the real narrative instead of dead-lettering the job.
- **The empty completion is diagnosable.** The failure text now names
  `finish_reason`, `tokens_in`/`tokens_out`, `reasoning_content_chars` (a
  reasoning model that spends its whole output ceiling emits no content token),
  `refusal`, `completion_id`, the model the provider actually SERVED, plus the
  identifying response headers `request_id` / `upstream_ms` / `server` captured
  before the body read. That last one is the difference between "the provider
  says nothing" and "we cannot even name the call": the incident's request was
  not identifiable in the provider's own dashboard. The text is bounded
  (`MAX_COMPLETION_DETAIL_CHARS`) because it is persisted in
  `ai_import_job.last_error` and rendered by the client.
- A whitespace-only `content` takes the same path (it used to reach the JSON
  parser and fail as "LLM JSON did not match …" after bounded retries).

### Changed (test harness)

- The nightly `ai_llm_smoke_test` now reads the **production prompt** instead of  a hard-coded three-liner, and gained
  `llm_reads_every_gdrive_script_fixture`: the five real fixture scripts
  (`292.pdf`, `293.pdf`, `294.pdf`, `Drehbuch_1.pdf`, `Drehbuch_2.pdf`) through
  the production path — GDrive → `pdftotext -layout` → `extract_scenes` — with
  two paid calls per document (chunk 0, which a fresh import sends first, and the
  document's largest chunk). Reason: the previous smoke sent a toy three-scene
  snippet with its own prompt, so every green nightly since said nothing about
  whether the product can read our documents.

### Changed (2026-11-20 output-budget investigation)

- The hosted chat client sends `reasoning_effort` **only when the caller asks for
  one** (`LlmChatRequest::reasoning_effort`, `core` 0.75.0). Production still
  passes `None`, so the request body is unchanged; the field exists so a provider
  that declares the capability can be driven deliberately instead of on its
  default. Reason: the nightly of 2026-11-20 showed every fourth paid call hitting
  `finish_reason=length` with `content: null` and 8 192 output tokens in 70–85 s
  for a 4 KB scene chunk — the model's reasoning, not its answer.
- New nightly probe `reasoning_effort_trades_output_tokens_for_wall_clock`
  (own `AI_LLM_PROBE_*` credential and provider, so one provider outage cannot
  silence the production guard too): one fixture chunk, one paid call per
  (model, effort variant), logging `tokens_in`/`tokens_out`/wall-clock per row and
  a per-model comparison against the provider default. It is a measurement, not a
  gate — its assertions only refuse to let a broken wire (`400` on the parameter,
  or an empty answer) pass as a result.
- New `infra::ai::provider_registry::default_reasoning_effort(provider, model)`:
  the curated `reasoning_effort` default per `(provider, model)`, `None` = send no
  field (the provider's own default). Only pairs with a MEASURED saving are
  pinned — `neuralwatt/glm-5.3-flash` (−85 % output tokens, −82 % wall clock) —
  so a new curated model inherits the safe "provider default" automatically and
  pinning an effort stays a deliberate, evidence-backed edit. `eurouter/mistral-
  large-3` is deliberately NOT pinned: its `supported_parameters` contains no
  `reasoning_effort` (only `mistral-large-4` and `mistral-small-4` do), and the
  70–85 s per chunk it costs cannot be reduced through this parameter. The worker
  passes the result into `LlmChatRequest::reasoning_effort` on both extraction
  paths.
- New nightly probe `reasoning_effort_document_quality_and_cost`: one extraction
  pass over a WHOLE fixture script (292.pdf = 40 chunks = the production shape),
  aggregating what decides whether a model/effort pair may ship —
  `draft_ref` identity (returned ref equals the heading it was given),
  character grounding (name occurs in the chunk), outfit quotes verified with the
  production `verify_draft_outfits`, scenes without characters, plus tokens, wall
  clock and an optional `cost_micro_usd` from `AI_LLM_PROBE_PRICE_*`. Quality is
  measured deterministically, never by an LLM judging an LLM.

## [0.85.0] - Unreleased
### Changed (issue #942 W1/W2/W3)

- The recovery probe is capability-accurate: `GET {base}/key` for
  `eurouter`/`openrouter`, the unchanged unauthenticated `GET /api/tags` for
  Ollama, and no synthetic preflight for the remaining providers (a public
  `/models` read answers `200` for an invalid key and is never proof).
- A passing preflight grants **one** trial
  (`provider_health.trial_job_id`, migration `20261119000001`) and only the token
  holder is claimable while `half_open`; a trial runs one un-retried request.
- `mark_held` appends one `ai_import_job_attempt` row per hold series with the
  bounded failure narrative and its registered code.
- `402 Payment Required` classifies as the terminal
  `ai-import.provider-quota-exhausted` verdict.

## [0.84.0] - Unreleased

### Changed — BREAKING: `jiff` time types and the `db_time` bridge (issue #929, ADR-040)

- Cascading MAJOR from `core` 0.73.0 (ADR-020 D3): every public adapter,
  projection row and `AiImportQueue`/`ReportArchivalQueue` signature that
  carried `chrono::DateTime<Utc>` now carries `jiff::Timestamp`.
- `sqlx` 0.9 has no `jiff` feature and the orphan rule forbids implementing
  `Type`/`Encode`/`Decode` for `jiff::Timestamp` here, so the mapping lives in
  the new module `infra::db_time`, backed by the `jiff-sqlx` companion crate
  (published from the `jiff` repository, tracks `sqlx ^0.9`). It is the single
  place a temporal column crosses between row and domain type:
  `ts`/`ts_opt`/`date`/`date_opt` for decoding, `sql_ts`/`sql_ts_opt`/
  `sql_date`/`sql_date_opt` for binds, and the `PgRowTimeExt` trait
  (`row.get_ts("…")`) so row mappings read like the rest of the adapter code.
  The `sqlx` "chrono" feature is gone; columns keep their native
  `timestamptz`/`date` types and microsecond precision.
- `convert_to_timezone` keeps its `(i32, u8, u8, u8, u8)` signature and its
  fixed CET (+01:00) behaviour, now expressed with `jiff::tz::Offset::constant`.
- The vendored `legacy-ES-bridge` patch (`.patches/legacy-ES-bridge`) moved with us: its
  `Event::timestamp`, `Context::time` and `AppendedEvent::timestamp` are
  `jiff::Timestamp`, and its `chrono`→`SystemTime` `From` conversions became two
  fallible helpers feeding the pre-existing `InvalidTimestamp` variants (a
  `Timestamp` spans ±9 999 years, `SystemTime`'s range is platform-defined).
  Its optional `bson` dependency no longer enables `chrono-0_4`.

## [0.83.0] - Unreleased

### Changed — a quota-exhausted `429` is terminal, a rate-limited one is not (issue #927)

- `ai::client::classify_provider_body(provider, body) -> RateLimitVerdict`
  (`RateLimited` | `QuotaExhausted`) decides on the provider's own error text, not
  on the status: OpenAI-shaped `insufficient_quota` /
  `credit_balance_exhausted` / `billing_hard_limit_reached`, Gemini's per-day
  quota id (`…PerDayPerProject…`, inside
  `error.details[].metadata.quota_limit`), OpenRouter's `free-models-per-day`.
  The curated marker table is `const` data next to `CuratedProviderUrls` and is
  not user-configurable; `eurouter` (budget caps are `402`) and `ollama`
  (self-hosted) have no markers at all.
- **The conservative default is `RateLimited`**: an empty body, an unparsable one
  (an HTML gateway page), a failed read or an unknown code keeps today's
  behaviour plus a `debug` line. A wrong "non-retryable" verdict dead-letters a
  job a retry would have saved.
- `client::read_error_body(&mut Response)` is the one bounded body read, shared
  by the hosted-chat and decision adapters (the decision adapter's local copy of
  the same loop is gone). It is bounded in **bytes** (`MAX_ERROR_BODY_BYTES`
  = 1 KiB) and in **time** (`error_body_budget(request_timeout)` = at most
  `ERROR_BODY_DEADLINE` = 5 s and never more than the configured request
  timeout, which allows as little as 1 s — so the bounds *limit* the permit hold
  rather than always ending it before the timeout), streams with
  `Response::chunk()` (never `text()`/`bytes()`) and returns
  `ErrorBody { text, complete }`. An incomplete read — IO error or deadline — is
  **not** evidence: `ErrorBody::verdict` keeps it retryable while the arrived
  bytes still reach the narrative.
- `RateLimitVerdict::QuotaExhausted` carries the curated `marker` that fired, and
  the quota narrative always names it, so a provider code hidden behind a long
  `error.message` still appears in the attempt row (the detail itself stays
  truncated).
- `client::classify_http_status_rich` takes the verdict as a fourth argument and
  maps `QuotaExhausted` — **for a `429` only** — to
  `DomainError::llm_provider_quota_exhausted`. A `5xx` carrying a quota-looking
  body stays retryable, and `402`/`403` keep their existing rejection.
- The hosted-chat adapter now reads the bounded error body on **any** non-2xx and
  forwards it as the classification detail (the #767 lesson: a status alone
  cannot be acted on), instead of discarding it.
- `workers::retry_bounded` records a provider failure only when the failure is
  **retryable**: a terminal quota verdict must not move the breaker counter,
  because three of them would open the breaker and the resulting hold would park
  a job that has nothing left to wait for. `AiImportRuntime::fail` marks the job
  with `error.is_retryable()` instead of a variant `match!`, so the taxonomy has
  one owner.

## [0.82.0] - Unreleased

### Changed — the provider's retry hint now drives four schedulers (issue #926)

- `retry::effective_in_attempt_delay(planned, hint)` — pure and clock-free:
  `max(planned, min(hint, MAX_IN_ATTEMPT_HINT_SECS))`, so a server-requested wait
  is a **floor** on the in-attempt backoff (jitter stays on the computed delay)
  and is clamped at 120 s, because that pause holds an
  `ai_import.concurrency_permit`. `retry::retry_hint_of(&anyhow::Error)` reads
  the hint back out of the error payload; `workers::retry_bounded` uses both.
- `client::classify_http_status_rich(status, detail, retry_after)` is the
  hint-aware classification: same variant, same registered code, same
  retryability, plus the `retry_after` payload and a narrative that names the
  rate limit. Every provider site (hosted chat, decision adapter, Ollama, pricing
  catalog) now reads the hint from the headers **before** consuming the body and
  attaches it there.
- `PgAiImportQueue::mark_failed` takes the hint and sets
  `next_attempt_at = now + GREATEST(ladder, LEAST(hint, 6 h))`. The `COALESCE` is
  load-bearing: Postgres' `LEAST`/`GREATEST` ignore NULLs, so a bare `LEAST` on a
  NULL hint would have produced the opposite of the intent.
- `PgProviderHealth::record_failure` passes the hint into the pure state machine,
  which is what defers the probe while a hint is unexpired — no schema change, the
  `retry_at` column already carried the probe schedule.

## [0.79.0] - Unreleased

### Fixed — an inline `(OT)` marker outranks the cast section it stands in

- The default script prompt classified a figure that stands under
  `Darsteller`/`Hauptrollen` **and** carries an inline `(OT)` as a genuine
  conflict, so the section won: the marker was demoted to a hint (the live
  import answered "… is marked as (OT), which may indicate an extra or guest
  role"), the figure fell back to `main_cast` and the reviewer got a blocking
  uncertainty for a classification the document plainly states. An inline marker
  ATTACHED TO THE NAME now outranks the section — `(OT)`/`(O.T.)`/`Off-Text` is
  always `extra`, with no uncertainty, no fallback to `main_cast`, and no hedged
  wording (the rule names "may indicate" as forbidden). A name **without** a
  marker keeps following its section, so the grounded `main_cast` default is
  untouched where the document says nothing about the figure itself. The
  regression guard in `catalog_misc_tests.rs` was flipped accordingly (it used to
  *require* the conflict); the prompt file's deployment note still applies — a
  deployment with a stored script prompt only picks the wording up after that
  prompt is updated or cleared.

## [0.78.0] - Unreleased

### Fixed — the dev reset applies the pending migrations before its plan (#770 follow-up)

- `dev_reset` now brings the schema to the head of `crates/infra/migrations`
  before `ResetPlan::build` counts it. The plan enumerates tables **by name**, so
  a dev database behind the migrations failed with
  `relation "ai_import.ai_import_job_chunk" does not exist` (migration
  `20261110000002`) — the wrapper stops the API, which is otherwise the only
  caller of `sqlx::migrate!`. `DevEnvironment` carries
  `MIGRATOR_DATABASE_URL` (schema owner under role separation; the guard refuses
  a non-loopback target) with the `DATABASE_URL` fallback `main.rs` uses, and the
  applied `version_description`s are the report's first line.

### Changed — the retry counts come from `core` (issue #871, workstream C)

- `MAX_TRUNCATION_RETRIES` and the Ollama parse-retry cap now read
  `breakdown_core::ai::HOSTED_INNER_RETRIES` / `OLLAMA_INNER_RETRIES` instead of
  declaring their own literals. The permit bound multiplies these two numbers, so
  the value the clients use and the value the bound is computed from must be one
  value — a silent change on either side would invalidate the arithmetic in
  `AiImportBounds::attempt_worst_case_secs`.

## [0.77.0] - Unreleased

### Added — durable chunk store and resume-on-retry (issue #871, workstream B)

- Migration `20261110000002_ai_import_chunk_resume`:
  `ai_import.ai_import_job_chunk` (PK `(job_id, chunk_index)`, FK cascade) plus
  `extraction_key` and `extraction_key_components` on the job row. A table rather
  than a JSONB column: one bounded insert per chunk instead of O(n²) bytes, and
  `updated_at` stays untouched — it is the retention clock, the payload-GC
  `ORDER BY` key and the ETA anchor `started_at` (#762).
- `PgAiImportChunkStore`: every write takes the job row `FOR UPDATE` first,
  because under READ COMMITTED a bare `INSERT … SELECT … WHERE status = 'running'`
  can read the old owner and still commit after another worker reclaimed the job
  and invalidated the set. The invalidation path takes the same lock in the same
  order. `ON CONFLICT (job_id, chunk_index) DO UPDATE` makes a chunk re-run repair
  itself by overwriting, so resume is idempotent and the usage sum counts one paid
  call per chunk.
- `load` deletes a tail beyond a hole (`#871 chunk resume hole at <index>`) and
  returns the prefix; `begin_extraction` compare-and-sets the fingerprint and
  deletes the whole set when it changed (`#871 chunk resume invalidated`).
- Terminal lifecycle writes delete the job's chunk rows in the SAME statement; a
  job that merely backs off keeps them — that is the resume. The payload-GC sweep
  deletes them with the blobs; `dev_reset` registers the table.
- The script import worker opens the chunk set, publishes `resumed_from`, feeds a
  stored chunk through the SAME merge body instead of re-requesting it, and `put`s
  a fresh chunk before the merge consumes it.
- Review follow-up from PR A: a `ProviderBreakerOpen` sentinel that arrives as an
  error (the client-internal guard can refuse a request inside an attempt) takes
  the HELD path instead of `mark_failed`.

## [0.76.0] - Unreleased

### Added — durable provider breaker, probe and hold sweeper (issue #871, workstream A)

- Migration `20261110000001_ai_import_provider_health`: the
  `ai_import.provider_health` table (one row per `(provider, model)`, three-value
  state CHECK, flap/`closed_at`/probe-lease columns) plus the additive job
  columns `breaker_provider`, `breaker_model`, `provider_hold` and
  `provider_hold_series_started_at`. The breaker key gets its own pair rather
  than the existing `provider`/`model` columns: those are the **telemetry**
  provenance of the attempt that produced the result, and `has_telemetry` is
  derived from `provider IS NOT NULL` — an enqueue-time snapshot there would make
  a job that recorded nothing report a telemetry summary of zeros.
- All four claim paths carry one predicate: only a `closed` breaker admits a
  claim. `retry_at` is deliberately not part of it (it is the probe schedule, not
  a claim gate).
- `mark_held` (retries untouched, no attempt row, breaker `retry_at` as
  `next_attempt_at`, series clock + derived `hold_deadline` in SQL), hold
  materialization/refresh, and the claim-free expiry that dead-letters at the
  job's own deadline with `state = expired` and exactly one attempt row.
- `infra::ai::provider_health::PgProviderHealth`: the core state machine applied
  as read → pure decision → compare-and-set, so the arithmetic has one source of
  truth. Every committed transition logs the `#871 provider breaker` marker.
- `infra::ai::provider_probe`: the recovery probe (catalog read for hosted
  providers with a donor job's own vaulted key, unauthenticated `/api/tags` for
  Ollama), lease → request outside any transaction → fenced result.
- `infra::ai::provider_watch`: the claim-free sweeper (materialize the holds the
  open-time write cannot reach + expire the overdue ones) under one advisory
  lock, `AI_IMPORT_PROVIDER_SWEEP_INTERVAL_SECS` (default 60).
- `dev_reset` registers `provider_health` before the job delete.

## [0.75.0] - Unreleased

### Changed — provider failures are provider-attributed, and the jobs list carries attempt history (issue #822)

- `classify_http_status_with_detail` (HTTP 429/5xx) and
  `classify_transport_error` (timeout/connect) now answer
  `llm_provider_unavailable` → `ai-import.llm-provider-unavailable`. Both are
  provider calls, so the recorded attempt names the dependency instead of "a
  service". The bounded provider-detail suffix is preserved, and the variants
  keep `ServiceUnavailable`, so retryability and the backoff schedule are
  untouched.
- Every non-provider dependency of the import pipeline keeps
  `domain.service-unavailable` (mapping DB, pricing read model, payload storage,
  and the catalog's own parse/client/DNS classifications). The catalog's and
  Ollama's provider HTTP/transport faults inherit the new code, because they
  genuinely are provider failures — a test pins both sides.
- `PgAiImportQueue::list_for_user` populates each row's `attempts` (newest first)
  for the whole page from ONE windowed query — **the same**
  `ATTEMPT_HISTORY_LIMIT` the single-job read uses, no N+1 — so a client derives
  the same degraded-provider state from a list row as from the single-job read.
  The shared bound is a correctness requirement: a client counts the consecutive
  newest provider-attributed attempts, so a shorter list window would make the
  compact row report fewer failures than the status card for the same job. A failed read serves empty histories with
  a warning (explanatory metadata never fails the list), matching the #864
  applied-episode derivation.
- Tests: the retryable statuses, the transport fault and the detail-carrying
  classification all pin the new code; a real-Postgres case records two
  consecutive provider attempts and one generic failure through `mark_failed` and
  asserts the list read publishes exactly those codes.

## [0.72.0] - Unreleased

### Changed — the apply claim gets an owner-scoped stamp (issue #863)

- Migration `20261106000002_ai_apply_claim_stamp` adds
  `ai_import_job.apply_claim_at TIMESTAMPTZ`: the instant the current run took
  the slot, written by the claim (and by a stealing claim) and by NOTHING else.
  The row's `updated_at` was the tempting shortcut — the claim stamps it too —
  but every run-scoped write bumps it, including a previous apply's post-apply
  summary, which lands after that apply released the slot. Judging the next
  owner by it understates a dead run's silence by the gap to that write and
  delays the steal by the same amount (review follow-up).
- `claim_apply_run` stamps `apply_claim_at` and its unpublished-owner branch now
  compares it: `OR (apply_progress IS NULL AND COALESCE(apply_claim_at,
  updated_at) < $3)`. The `COALESCE` is the rolling-deploy fallback: a claim made
  before the column existed keeps NULL there and is judged by the stamp it always
  used, so it is never more stealable than before. The payload branch
  (`apply_progress->>'updated_at'`) is untouched.
- `PgAiImportQueue::apply_run_state` selects `apply_claim_at` into
  `ApplyRunState::owner_claimed_at`, so the refused age and the steal decision
  read the same owner-scoped instant.
- Covered against real Postgres by three cases in
  `ai_import_job_progress.rs`: a late run-scoped write cannot extend a claim's
  window (new), a pre-stamp claim reports no age but stays protected (new), and
  the existing unpublished-claim steal test now forces the claim stamp.

## [0.70.0] - Unreleased

### Changed — the set-once statement is total and idempotent (review of #829)

- `set_target_once` now also requires `target_season_id IS NOT NULL`: a block
  number stored without its season pair would leave a target that no longer
  decodes. The state is unreachable today (every upload resolves a season), but
  the statement is the last line and is now total.
- The same block repeated is an idempotent success **before** the applied state
  is considered: a retry after the rows landed asks for nothing that is not
  already true, so it must not answer `AlreadyApplied` (a 409 the client renders
  as "target frozen").
- The adapter is covered by a real-Postgres suite
  (`crates/integration-tests/tests/ai_import_job_target.rs`) — until now only the
  in-memory fake exercised the rule, so the predicate could have been dropped
  without a red test.


### Added — `set_target_once` as one atomic statement (issue #829)

- `PgAiImportQueue::set_target_once` attaches a block-less job's write target
  with ONE conditional `UPDATE`:
  `SET block_id = $2, target_block_number = $3, updated_at = now() WHERE id = $1
  AND block_id IS NULL AND accept_as_is IS NULL`. No read-then-write window
  exists, so two racing attaches cannot both win, and `accept_as_is IS NULL`
  (the persisted fact `AiImportJob::applied` derives from) freezes the target of
  a job whose rows already landed. The block id and the number the visible
  snapshot renders move together — the guard value and the displayed target
  cannot drift. A refusal (or an idempotent repeat) is diagnosed with one
  follow-up read; a successful attach emits the same hub wake-up as the other
  job writes, so a watching client sees the attached target without reconnecting.

## [0.69.0] - Unreleased

### Changed — a target snapshot may carry its season without a block (issue #829)

- `decode_import_target` keeps the SEASON pair's all-or-nothing rule and lets
  `target_block_number` stay `NULL` on its own: a block-less upload persists the
  season pair from the first frame and gains the block number when the target is
  attached. The new migration `20261106000001_ai_import_target_block_optional` is
  comment-only — the three `target_*` columns were nullable from the start, so no
  schema change (and therefore no backfill or data risk) is involved.
- The enqueue binding already wrote what it was given; only its comment claimed
  "all three columns stay NULL together", which is no longer true.

## [0.68.0] - Unreleased

### Added — the script's block number reaches the job progress (issue #827)

- The script worker publishes `AiImportProgress::block_number` from the
  deterministic `Block:` page-header scan on its FIRST frame (no extra LLM
  tokens) and falls back to the model's answer only when the scan found no
  marker — the two-source discipline the episode metadata follows. The scan's
  value also SEEDS `ScriptContext::block_number` before the chunk loop, so the
  stored preview carries the block the document states even when the model
  repeats none (CodeRabbit review of PR #850: the seed used to live only on the
  progress frames).
- `ScriptContextSchema` — the provider-facing strict mirror — declares
  `block_number`. Without it the prompt rule would be unreachable under
  `strict` Structured Outputs: the model cannot emit a property the schema does
  not define (the reason the older per-scene `episode` rule never arrives).
- The default script prompt gains a `<block>` element that states the marker
  rules: leading digits only, repeated page headers are not a conflict, a
  missing marker is no uncertainty, and a location name inside a scene heading
  is not a block number.
- **0.67.1 → 0.68.0** (MINOR).

## [0.67.1] - Unreleased

### Fixed — the default script prompt resolves `(OT)` and the `Ep.: <n>/<suffix>` marker (issue #826)

- `config/default_ai_prompts.toml`, `<characters>`: `OT` / `(OT)` / `(O.T.)` /
  `Off-Text` are named as inline background notes ⇒ `extra` with **no**
  uncertainty — a plain `(OT)` is a stated signal, not an ambiguity. The prompt
  also states which reading this pipeline uses (Off-TEXT = a figure without
  dialogue, i.e. a Komparse; never the off-screen voice "Off-Ton"), and keeps the
  grounded-only discipline: a figure the document ALSO lists under
  "Darsteller"/"Hauptrollen" stays a genuine conflict.
- `<episode>`: `Ep.: <n>/<suffix>` names episode `<n>`; everything after the `/`
  is a scene/page/block index INSIDE it and is discarded — exactly what the
  deterministic `episode_marker` scan in `crates/core/src/ai/preview.rs` already
  does. `Ep.: 292/15` and `Ep.: 292/16` are one episode, and the glued page-header
  shape `Block: 098/Ep.: 294` is covered. A dissenting suffix is no longer read as
  a second candidate episode and needs no uncertainty.
- New `<uncertainties>` element: the canonical `field` vocabulary (`characters`,
  `episode`, `location`, `mood`, `scene_number`, `script_day`, `summary`,
  `outfits`), an explicit ban on nested paths and synonyms (`characters.category`,
  `character_category`, `category`, `role_type`), and at most one uncertainty per
  `(scene_index, field)`.
- Regression tests `script_prompt_classifies_ot_markers_as_extras_without_an_uncertainty`,
  `script_prompt_ignores_the_suffix_after_the_episode_number` and
  `script_prompt_names_one_canonical_uncertainty_field_per_concept`
  (`ai::catalog_misc_tests`) pin the wording per prompt element. They read
  `EMBEDDED_PROMPT_FILE`, so a deployment override cannot fail them, and the
  existing outline-style test still passes.
- Deployment note: this file is the fallback, not a lock. A deployment with a
  stored configuration prompt keeps serving that stored text and must update or
  clear it once (`POST/PATCH /v1/ai-import/config`, or the app's per-prompt
  reset) to pick the revised wording up.
- No public API change: **0.67.0 → 0.67.1** (PATCH).

## [0.67.0] - Unreleased

### Fixed — a `business` reset can no longer silently destroy the preserved configuration (issue #810)

The level-`business` reset is documented as *preserving* `ai_config`, `settings`
and `membership`. On 2026-11-03 it destroyed the AI configuration (Decision Model
and credential binding included), and **both runs exited 0**: a run that failed
right after the SierraDB volume was dropped left an empty event store, and the
next run exported that store as `10 streams / 0 events` and "replayed" nothing.
Four guards close the failure path:

- `dev_reset::events::export_keep_list` now takes `allow_empty_keep_list` and
  **refuses** an export whose keep projections hold rows while every keep stream
  carries zero events (`ensure_events_exported`); that combination is only
  explainable by an already-lost store. `--allow-empty-keep-list` is the
  explicit override, and the wrapper demands the stricter confirmation phrase
  `business-empty` for it.
- `KeepListExport::category_counts` / `business::keep_event_summary` expose the
  **event** counts beside the row counts, so `plan --dry-run` (best effort with
  the store down), the export phase and the wrapper's pre-drop summary show
  `0 event(s)` before the volume goes.
- `replay_phase` asserts its own result: the appended count must equal
  `export.event_count()`, every keep stream is re-read and compared exactly, and
  `<backup>/replay-report.json` (`backup::ReplayReport`, per-stream
  expected/appended, bound to the export's `created_at`) records what happened.
  A mismatch is a failure entry, a non-zero exit and a printed recovery command.
- `verify_phase` compares that receipt against the export and the store, so a
  later post-loss export cannot pass as the original one; and
  `require_empty_event_store` no longer *skips* when the export is empty — it
  probes the streams the projections still name and fails on a mismatch.

Tests: unit coverage for the export refusal (with the 10-streams/0-events
fixture), the replay receipt and the zero-event summary; a Tier-4 round trip
(`crates/integration-tests/tests/dev_reset_replay.rs`) that exports from a real
store, replays into a **second** (fresh) SierraDB container and asserts
byte-verbatim restoration plus the strict-versioning refusal of a second replay;
and a daemon-free wrapper test
(`scripts/tests/reset-dev-data-wrapper-test.sh`) that injects a wipe failure and
asserts the automatic restore.

Review follow-ups (same issue, all four independently exploitable):

- `ensure_events_exported` is **per category**, not on the total: an eventless
  `ai_config` beside a non-empty `settings` used to pass, after which the wipe
  deleted its projection and the replay skipped its empty stream.
- The export **never overwrites** a `keep-list.json` that still holds events with
  an empty one (after a failed replay *and* a failed restore the projections are
  empty too, so a re-run exported `0 events` over the only remaining copy).
- `recovery_hint` prints a runnable command (`--env dev` plus the `.env.local`
  sourcing the guard requires) and no longer suggests re-running `business`,
  which would hit the new overwrite guard.
- The wrapper turns **SIGTERM/SIGHUP** into exit 143/129: bash runs the EXIT trap
  with `$? = 0` after a signal, so the restore used to be skipped — the store
  stayed empty when a CI timeout or a closed terminal killed the run. The
  per-stream re-read in the replay now also reports a recovery hint instead of
  leaving the phase with `?`, and the `verify` receipt message names the volume
  reset the replay needs.

## [0.66.0] - Unreleased

### Fixed — the Decision Model adapter speaks the System One contract in both directions (issue #808)

Issue #803 fixed the *route*; the **bodies** were wrong in both directions, so a
correctly configured `eurouter` / `clef-flash` pair still scored nothing
(`decision_telemetry = {outcome: scoring_failed, failed_rows: 54}` on a 54-scene
import).

- **Request.** `decide` now emits `instructions` on every question and `criteria`
  for `score` (the label ladder) and `choice` (`name -> description`); the
  pre-#808 names `description` / `options` / `levels` are gone. One question is
  the unit of rejection — the provider answers the whole body with
  `400 {"error":{"details":[{"path":"questions.q.instructions", …}]}}` — so
  `question_payload` also refuses an unbuildable question (blank instruction, a
  one-level ladder, duplicate labels, a duplicated or descriptionless option)
  *before* the request leaves the process. `core 0.56.0 → 0.57.0` carries the
  model that makes the ladder expressible.
- **Response.** `score` is the scalar **mean** and `choice` the winning
  **label**; the mass rides under `probabilities` (level index → probability / 
  option name → probability) and `legend` echoes the ladder that was sent. The
  adapter now maps `probabilities` → the internal distribution and keeps the
  mean out of the answers. A `legend` that is not the sent ladder, a
  distribution that does not sum to ~1.0, a mean outside the level axis, an
  empty map or a winning label outside its own map is a **hard** error: silent
  mis-scaling is worse than a failed pass. CodeRabbit review hardening adds the
  contradictions that survived that first cut: a `probabilities` map shorter
  than its own `legend` (two entries under a five-label legend inflated
  `expected_score`), a mean that does not match the mass (`Σ level ×
  probability` — live-verified to ≤ 0.0003 on 2026-11-03, so a mean of 4 over
  mass on level 0 is now rejected), a `choice` key the question never declared
  (the resolver would compare zeroes and quietly degrade to a gap), `choice`
  mass that does not sum to 1.0 (the resolver compares raw values against
  `CONTINUITY_MIN_CONFIDENCE`), a `choice` label that is not its own
  highest-probability option, and a `noul` outside `0.0..=1.0`. Each rejection
  has its own test, and the live smoke test still passes against EURouter with
  the stricter validation in place.
- **Tests that could have caught it.** `testdata/decision_wire/` holds the
  captured provider bodies (the `400 details[]`, the `noul` / `score` /
  `choice` 200 envelopes, plus a legend-mismatch and an empty-mass case) and
  request goldens rendered from the *production* rubric; the unit mock is now a
  **strict** System One (rejects a body without `instructions`/`criteria` with
  the real 400 shape and builds its answers from the criteria it was sent), and
  `score_script_chunk` is exercised against it end to end:
  `scoring_failed == false`, `failed_rows == 0`, every row scored. An
  `#[ignore]`-gated live smoke test (`DECISION_LIVE_KEY`, see
  `docs/operations/runbooks.md`) is the only artifact that detects a
  *provider-side* schema change; the module docs record the probed live shapes
  with their date (2026-11-03).

## [0.65.0] - Unreleased

### Added — apply runs have an identity, a heartbeat and a drop guard (issue #800)

- Migration `20261104000001_ai_apply_run_identity` adds
  `ai_import.ai_import_job.apply_run_id` (the owning run, released with the
  payload) and `apply_run_seq` (monotonic, never cleared — the start/completion
  signal that survives a re-read). No backfill: a pre-#800 run cannot be
  reconstructed.
- `PgAiImportQueue::claim_apply_run` is the single-flight gate: one conditional
  `UPDATE` either wins a free slot or steals one whose owner is demonstrably dead
  (its payload is older than `ApplyProgress::STALE_AFTER`, computed in Rust from
  that constant so the window has one definition). `mark_apply_progress` is
  conditional on `apply_run_id`, so a superseded run can neither publish nor
  clear, and `apply_run_state` exposes owner + counter + payload to the stream.

### Fixed — a live apply is no longer mistaken for a dead one (issues #800 #3/#4)

- `ApplyWorker::apply_script` claims the slot, generates the run id and installs a
  run-scoped **drop guard**: a client disconnect (hyper dropping the handler
  future) now clears that run's payload instead of leaving `applying 12/57` behind
  for the whole staleness window. The clear is conditional on the run identity, so
  a deferred clear can never remove a newer run's progress; the apply itself is
  never detached.
- A run-scoped **heartbeat** refreshes the payload's `updated_at` at a quarter of
  the staleness window while the row phase and the trailing work run. Staleness
  now means "the process is gone" rather than "this row is slow": a single scene
  with several character/outfit creates no longer makes the stream declare a live
  run finished mid-apply.
- The worker's progress writes carry the run id, so every frame of one apply is
  attributable to one run.

## [0.64.0] - Unreleased

### Added — the apply worker reports its own progress (issue #762)

- Migration `20261103000001`: `ai_import.ai_import_job.apply_progress` (JSONB,
  nullable). `NULL` means "no apply in flight": every pre-#762 row, a preview
  nobody applied yet, and a finished run. The progress writes are advisory, so
  `NULL` is also the state of a running apply whose write has not landed yet —
  a reader must never treat it as proof that nothing is running.
- `PgAiImportQueue::mark_apply_progress` writes the payload only while the job
  is `succeeded` — it never touches the claim, the lease or the status — and
  every write wakes the job's subscription, so the apply stream pushes frames
  without polling.
- `ApplyWorker::apply_script` publishes the run: an anchor and the plan's row
  count up front, one frame per completed row through a bounded stride (always
  the last row), a `finalizing` boundary for the trailing work, and an explicit
  clear on **every** exit path — a failed apply that left "applying 12/57"
  behind would keep the client's stream open until the staleness window.
- Progress writes are advisory here: a failed write is logged and swallowed
  (the rows already dispatched are committed), the opposite trade-off from the
  owner-fenced worker writes that must abort before the next billable call.
- Consumes `breakdown_core` 0.55.0.
- Public API change: **0.63.0 → 0.64.0** (MINOR).

## [0.63.0] - Unreleased

### Added — ETA anchor and byte budget on the published progress frames (issue #762)

- The script worker publishes `started_at` (the claim stamp of the current
  attempt) and a byte budget on every `mark_progress` frame, and advances
  `done_bytes` once per completed chunk. The anchor is read from the claimed
  job's `updated_at`, which `claim_next*` stamps in the same statement that
  clears the stale counters — so anchor and counters always belong to the same
  attempt and a retry restarts the estimate instead of inheriting the previous
  attempt's rate.
- The byte budget counts exactly the bytes the model is handed
  (`heading` + `\n` + `text` per chunk), so the published fraction tracks the
  work that is actually left.
- Every published frame is stamped with `written_at` in `publish_progress` —
  the single funnel all worker frames go through — so the stamp always describes
  the write it travels with and no call site can forget it.
- The schedule and merge workers publish the anchor only; a schedule job is a
  single extraction unit and a merge is a single deterministic join, so their
  byte pair stays `None` rather than inventing a numerator.
- Consumes `breakdown_core` 0.54.0.
- Public API change: **0.62.0 → 0.63.0** (MINOR).

## [0.55.0] - Unreleased

### Fixed — PDF reports returned HTTP 500 for every non-empty report (issue #764)

- All five embedded Typst templates (`dispo`, `shoot-day`,
  `planned-vs-actual`, `season-soll-ist`, `episode-soll-ist`) passed raw JSON
  values as table cells. Typst requires `content`, so any row with a scene
  number (or `notes.len()`) aborted compilation with `expected content, found
  integer`, surfacing as an opaque 500 once scenes were assigned to a day.
- New shared snippet `templates/reports/_helpers.typ` defines
  `cell(v)` (none → empty, str/content unchanged, everything else → `repr`).
  `embedded_templates()` prepends it to every template — the restricted world
  serves only `main.typ` + `report.json`, so no `#import` is possible. Every
  table cell is now wrapped in `cell(...)`, including the previously unsafe
  Soll-Ist flag columns.
- Compiler-failure diagnostics now carry the report kind
  (`<kind>: expected content, found integer`), so the single logged 500 is
  actionable without correlating the request; no wire-contract change.
- Regression guard: per-kind render tests with representative rows (numbered +
  unnumbered scenes, `null` `actual_order`, notes present/absent, all diff
  flags, German location with `/ ( ) ·`) plus a direct `cell()` scalar test,
  all rendered on deterministic bundled fonts (`typst-assets`, feature
  `fonts`, dev-dependency) so they never skip on fontless hosts. The previous
  coverage only asserted that each embedded template source was non-empty.
- Public API change: **0.54.0 → 0.55.0** (MINOR: `embedded_templates()` and
  `embedded_template_helpers()` are public so the render tests exercise the
  exact bytes the production renderer embeds).

## [0.47.0] - Unreleased

### Added — set-shorthand mood backfill, Episode.Scene schedule parsing, LLM schedule decode (issue #721)

- `ScriptImportWorker` backfills `DraftScene.mood` from `SceneChunk.mood` on
  the first scene of a chunk when the model leaves it empty (same
  server-truth doctrine as `scene_number`, `episode`, `shooting_day`).
- `parse_schedule_csv` accepts dot-separated `<Episode>.<Scene>` scene
  references (`"294.10"` → episode 294, scene 10 — never decimal `294.1`); an
  unparseable reference leaves the row without a scene number (unmatched for
  review) instead of failing the whole import. `order` keeps strict
  validation.
- `OpenAiCompatibleChatClient` now implements `LlmClient::extract_schedule`
  (schema-constrained, same truncation-retry and usage semantics as
  `chat_constrained`): the schedule row's scene reference is accepted as a
  string or number and decoded losslessly via `parse_schedule_scene_ref`,
  `block_id` is never taken from model output, and an unparseable date
  degrades to `None`.
- `merge_loaded_schedule` / `MergeWorker::merge` take the episode-numbers map
  (prepared at the API boundary) and pass it into the episode-aware merge.
- Public API change: **0.46.0 → 0.47.0** (MINOR).

## [0.32.0] - Unreleased

### Changed — persist the AI-import attempt failure code (issue #639)

- Migration `20261011000001_ai_import_attempt_error_code` adds
  `ai_import.ai_import_job_attempt.error_code`; `mark_failed` and
  `mark_payload_unavailable` persist `DomainError::code()` in the same statement
  as the lifecycle write, and `list_attempts` decodes it into
  `AiImportAttempt.code`.
- The AI-import workers pass the error code at every failure site.

## [0.31.0] - Unreleased

### Added — Vault token renewal + auth classification, attempt history (issue #637)

- `VaultClient::send` now classifies 401/403 from Vault as
  `DomainError::DependencyAuthFailed` (non-retryable) instead of the generic
  `ServiceUnavailable`; new `token_valid`, `renew_token` and
  `spawn_token_renewal` keep a long-running API's periodic app token alive
  across the 24 h TTL.
- Migration `20261010000001_ai_import_job_attempt`; `mark_failed` and
  `mark_payload_unavailable` append a per-attempt row in the same statement as
  the lifecycle write, and `get` populates the job's attempt history.
- `OpenDalAiPayloadStorage::health_check` backs the Garage readiness probe.
- `breakdown_core` 0.25.0 → 0.26.0; **0.30.0 → 0.31.0** (MINOR).

## [0.30.0] - Unreleased

### Added — per-character appearances query (issue #621)

- `CharacterRepositoryImpl::character_appearances` reads
  `projection_scene_character` → `projection_scene` in script order
  (**episode number first**, then the episode-local `scene_number` NULLS LAST,
  id tie-break) and attaches the character's own
  `projection_scene_costume_assignment` beats (category resolved by join)
  through a correlated scalar subquery, so the one-to-many costume list cannot
  fan out the scene rows.
- Migration `20261009000001` adds the covering index
  `idx_projection_scene_character_character_scene (character_id, scene_id)`
  backing the filter + join. A literal `(character_id, scene_number)` index is
  impossible across the two tables (`scene_number` lives on
  `projection_scene`).
- `breakdown_core` 0.24.0 → 0.25.0; new trait-method implementation
  (additive): **0.29.2 → 0.30.0** (MINOR).

## [0.29.2] - Unreleased

### Changed — descriptive, configurable `User-Agent` on the AI provider HTTP clients (issue #521)

- New private `ai::user_agent` module resolves the `User-Agent` every AI
  provider client sends: default `breakdown-rs-backend/<version> (ai-import)`,
  overridable globally (`AI_IMPORT_USER_AGENT`) or per curated provider
  (`AI_IMPORT_USER_AGENT_<PROVIDER>`, e.g. `AI_IMPORT_USER_AGENT_OPENCODE_GO`).
  reqwest's generic `reqwest/<version>` fallback is the agent opencode /
  OpenCode-Go anti-abuse filters flag as a bot (403).
- Applied to the model-catalog client, the shared Ollama client, and every
  hosted-regime client built by `transport::build_hosted_client` (plus the new
  `pub(crate) build_hosted_client_with_user_agent` for per-provider agents).
  The issue #170 redirect / DNS-pin / no-proxy policy is unchanged; the agent
  is additive transport metadata. A `User-Agent` is not a credential, so no
  secret handling applies (gitleaks-safe).
- No public API change (`build_hosted_client` keeps its signature): **0.29.1 → 0.29.2** (PATCH).

## [0.29.1] - Unreleased

### Fixed — default script prompt no longer asks the model to comment on an empty block (issue #607)

- `config/default_ai_prompts.toml`, `<grounding>`: an outline-style block
  (heading + day marker only) is answered with empty `characters`/`costumes`
  **and a null `summary`** — the previous "return empty lists for it and say
  so in `summary`" instruction made every such block carry a boilerplate
  sentence ("Outline-style block with heading and day marker only; no
  characters, costumes, or props described.") into the preview, which renders
  `summary` verbatim.
- `<summary>` additionally forbids meta-information in the field: content
  only, never the shape of the block, its emptiness, or what the model did or
  did not extract; a block whose body states nothing gets `summary` null.
- No frontend blacklist/regex was added (the issue explicitly rejects it as
  brittle symptom-hiding); suppression happens at the prompt source.
- Regression test `script_prompt_leaves_summary_empty_for_an_outline_style_block`
  (`ai::catalog_misc_tests`) pins both the removal of the old instruction and
  the null-`summary` rule.
- Deployment note: the file is the fallback, not a lock. A deployment with a
  stored configuration prompt (editable in the app, `AI_IMPORT_DEFAULT_PROMPTS_PATH`)
  keeps serving the stored text and must update/clear it once to pick this up.
- No public API change: **0.29.0 → 0.29.1** (PATCH).

## [0.22.0] - Unreleased

### Added — aggregated Soll-Ist read adapter + render kinds (issue #571)

- `SceneShootReportRepositoryImpl::season_soll_ist_report` /
  `episode_soll_ist_report`: static-literal SQL over
  `projection_scene_shoot` × day/episode/block/season joins (non-archived
  days only), one day-count summary query per scope (never vacuously final),
  rows ordered by day `order_key` then planned order, `reshot_candidate`
  computed from the fetched set (scope-true semantics).
- Two embedded Typst templates (`season-soll-ist.typ`,
  `episode-soll-ist.typ`) registered on the aggregate `ReportKind`s;
  both render-only kinds are explicitly rejected by the archival data
  loader (never archivable).
- Tier-4 round-trip test `aggregate_soll_ist_report_episode_and_season_scopes`
  (scopes, finality rule, archived exclusion, reshot semantics).

## [0.26.0] - Unreleased

### Added — ES-native reservation streams: atomic cross-aggregate uniqueness at the write boundary (ADR-036, issue #586)

- `infra::reservations` (new module): atomic uniqueness claims for the four
  #404 invariants — episode/season/block numbering `(series_id, number)` and
  scene_shoot pair-uniqueness `(scene_id, shooting_day_id)` — on synthetic
  SierraDB streams (`reservation-*`, category `reservation`). `ReservationStore::reserve`
  appends `ReservationReserved` with `ExpectedVersion::Empty`; a competing
  claim fails the version condition in the event store and surfaces the
  invariant's registered 409 BEFORE any aggregate append. After a
  `ReservationReleased` the key is re-claimable via CAS; a claim held by the
  same `aggregate_id` is recovered instead of conflicted (idempotent AI-apply
  crash recovery, issue #182 mirror).
- Command adapters (season/block/episode `create`, scene_shoot `plan`) now
  claim → append → compensate: a handle-rejected command releases inline;
  unknown append state (version conflict / database error) leaves the claim
  to the reaper — the reaper probes the event store (never a projection), so
  projector lag can never cause a false release (ADR-036 §3.2).
- `ReservationProjector` + `projection_number_reservation` (migration
  `20261007000001`): claim-lifecycle mirror for observability and reaper
  candidate selection. `spawn_reservation_projector` in the composition root.
- `infra::reservations::reaper`: periodic claim-compensation worker
  (`RESERVATION_REAPER_ENABLED`, `RESERVATION_REAPER_INTERVAL_SECS`,
  `RESERVATION_CLAIM_TTL_SECS`, `RESERVATION_REAPER_BATCH_SIZE`), advisory-
  lock-single-flight. It consumes realized claims whose aggregate's first
  persisted create event matches the claim key (`ReservationConsumed`), and
  releases both crash orphans and mismatched phantom claims
  (`ReservationReleased` — a re-driven attempt can claim a different key
  under the same derived aggregate id; the reaper verifies the realized key
  against the claimed aggregate's create event before consuming).
- The four #404 projector savepoint-skips stay as documented backstop; the
  projection unique constraints remain the last authority.

## [0.21.0] - Unreleased

### Added — AI apply creates episodes for draft episode groups (issue #581)

- `ApplyWorker` gains an `EpisodeCommands` port and `ApplyScriptRequest`
  gains `block_id` + `episode_groups` (both resolved at the API edge — the
  write side never queries a projection, CQRS boundary). A group mapped to
  a NEW episode is created through `create_episode_reserved`, mirroring the
  scene reservation protocol: the mapping row
  `(preview_id, episode_ref, 'episode', 0)` is reserved before dispatch, a
  crashed attempt re-drives onto the same derived aggregate id via
  `created_now`, and the confirm finishes the interrupted attempt. Every
  row of a group converges on ONE episode; a retry re-creates nothing.
- The script import worker stamps each draft row with the deterministic
  `Ep.:` episode scan of the document; the LLM's `episode` field (new
  prompt rule in `config/default_ai_prompts.toml`) only fills in when the
  scan found no marker for the chunk — the scan wins.
- `ScriptApplyResult.created_episodes`: episodes THIS apply created (a
  group an earlier attempt created is not counted again).

## [0.20.0] - Unreleased

### Added — AI apply persists the scene relation (issue #546 §5.8)

- `ApplyWorker::apply_script` drives, per accepted draft row, the chain
  `CreateScene` → `AssignCharacter`×n → `AddCostumeBeat`×m: one
  `AssignCharacter` per figure of the row BEFORE any beat (a beat may only
  exist for a figure in `assigned_characters`), then one `AddCostumeBeat`
  per costume whose `Costume` chain fully succeeded, in per-figure plan
  order (`scene_beat_lanes` re-grouping).
- `scene_costume_beat` mapping rows with the mapping-row phase protocol of
  `CostumePhases` applied to the SCENE stream: the row's `scene` mapping row
  and its beat rows hold versions of the SAME aggregate stream — recovery
  reads the MAX across all of the row's rows, confirms stay
  only-moves-forward, and every chain step appends exactly one event
  (pinned by `scene_apply_chain_appends_exactly_one_event_per_step`). A
  confirmed beat row skips the dispatch, so a re-apply adds no second beat;
  a version conflict on the first dispatch re-dispatches once at the
  reached version so a concurrent stream move can never settle an absent
  beat silently; the identical-last guard settles the crash window between
  an append and its confirm.
- `ScriptApplyResult.created_costume_beats` (infra-internal reporting) and
  `UnappliedCostumeReason::BeatRejected` for the refused-beat report —
  distinct from the plan-time ungrounded drop.
- **No additional bump:** rides with the open, still-unreleased 0.20.0
  window.

### Added — scene costume-beat projection + adapters (issue #546)

- Migration `20261003000001_projection_scene_costume_assignment`:
  `projection_scene_costume_assignment` with
  `PRIMARY KEY (scene_id, character_id, "order")` (structural backstop for
  one costume per beat, beats uniquely ordered per character), FK cascade
  to `projection_scene`, reverse index on `costume_id` for "in which
  scenes is this costume worn?" lookups. No cascade to
  `projection_costume` (a costume is never deleted).
- `SceneProjector`: four new branches (`CostumeBeatAdded`/`Updated`/
  `Removed`/`BeatsCleared`), idempotent upsert/delete style matching the
  file, each guarded by the shared parent-version guard (`guard_parent`:
  claim `WHERE version < $N` first, skip the mutation on same-or-newer
  redelivery — a replayed older add cannot recreate a removed beat);
  removal deletes exactly one row and never renumbers survivors; the
  audit projector covers the new variants.
- `SceneCommandsImpl`: `add_costume_beat` / `update_costume_beat` /
  `remove_costume_beat` adapters (`check_nonzero_version`,
  `ExpectedVersion::Exact`, `series_id` only from the command field).
- `SceneRepositoryImpl` + `ShootingDayRepositoryImpl` scene reads:
  `SceneView.costume_beats` read fan-out-free (correlated jsonb subquery,
  issue-#550 pattern) and enriched by LEFT JOIN to
  `projection_character`/`projection_costume` (best-effort names).
- **No version bump:** the pending, still-unreleased 0.20.0 window already
  carries the MINOR bump for issue #543's additive API.

### Added — costume detail edit/delete adapters and projection (issue #544)

- `update_detail` command adapter (same version-fence + `EventMetadata`
  shape as `add_detail`); `series_id` is audit metadata resolved at the API
  edge and is never re-queried here (CQRS boundary).
- The costume projector gains a `DetailUpdated` arm onto the **existing**
  `projection_costume_detail` upsert plus `touch_parent` — no migration, no
  new query. It deliberately skips the `DetailAdded` category-derivation
  block: an edit can only be produced by the PATCH route, whose wire request
  carries no category (issue #543 made details pure description), and an
  edit must never change the costume's own category.
- `CostumeAuditProjector` learns the new event variant (entity-id match).
- **No version bump:** the pending, still-unreleased 0.20.0 window already
  carries the MINOR bump for issue #543's additive API.

### Added — costume-level category projection (issue #543)

- Migration `20261002000001_projection_costume_category`: `projection_costume`
  gains nullable `category_id UUID` / `category_name TEXT` (down drops both).
  `projection_costume_detail.category_id/category_name` deliberately stay for
  legacy replay; a later migration cleans them up.
- The costume projector: a `CostumeCategorySet` branch (best-effort
  `category_name` resolution — a dangling reference stays `NULL`, audit
  metadata never blocks) and the **first-wins derivation rule** in the
  `CostumeCreated`/`DetailAdded` branches, identical to the aggregate's
  `apply` so a replayed legacy stream yields the same category in aggregate
  and projection (parity test mandatory).
- The costume_category projector retargets rename propagation **from**
  `projection_costume_detail.category_name` **to**
  `projection_costume.category_name`.
- The costume query adapter reads `CostumeView.category_id/category_name`
  from `projection_costume`; the detail enrichment no longer resolves the
  detail category.
- `CostumeCommands` adapter gains `set_category` (version fence, audit
  metadata from the command field).
- **MINOR bump (ADR-020 D2):** migration + projector behavior + additive
  port method, re-pin `breakdown_core` 0.16.0 — **0.19.0 → 0.20.0**.

## [0.19.0] - Unreleased

### Added — credential-binding owner projection (issue #552)

- Migration `20261001000001_projection_settings_owner`: `projection_settings`
  gains a nullable `owner TEXT` column + `idx_projection_settings_owner`
  (down drops both). The settings projector populates it from the persisted
  `EventMetadata.actor` on `CredentialBound`; `SettingsRepositoryImpl` reads
  it into `SettingsView.owner`. Rotation deliberately does not touch the
  owner (the settings rotate/revoke handlers do not verify the rotating
  actor against the binding owner — a rotation backfill would let any
  credential-role member claim a legacy NULL-owner binding).
- **MINOR bump (ADR-020 D2):** additive projection column + projector
  behavior and re-pin `breakdown_core` 0.14.0 (`SettingsView.owner`):
  **0.18.0 → 0.19.0**.

## [0.18.0] - Unreleased

### Added — Scene AI provenance projection + honest day confidence (issue #517, EU AI Act Art. 50)

- Migration `20260926000001_projection_scene_source`: `projection_scene` gains
  `source JSONB NOT NULL DEFAULT '{"Manual":null}'` (down drops it). The scene
  projector writes the event's `SceneSource` on `SceneCreated` (insert +
  redelivery update), the scene/shooting-day query mappers deserialize it into
  `SceneView.source`.
- AI script apply (`ApplyWorker::create_scene_reserved`) now dispatches
  `CreateScene` with `SceneSource::AiExtracted { document_id: job_id,
  external_ref: draft_ref, confidence: None }` — AI-imported scenes are
  distinguishable from manual ones and the recorded confidence is honest
  (no invented value), same for the schedule apply's `ShootingDaySource`.
- **MINOR bump (ADR-020 D2):** additive projection column + projector behavior
  and re-pin `breakdown_core` 0.13.0 (`SceneSource`, `Option<f32>` confidence):
  **0.17.0 → 0.18.0**.

### Fixed — scene/shooting-day read queries fan out over joined one-to-many pivots (issue #550)

- `SceneRepositoryImpl::{find_by_id, list_by_episode, scenes_by_character}` and
  `ShootingDayRepositoryImpl::scenes_by_shooting_day` joined
  `projection_scene_character` × `projection_scene_shooting_day` side-by-side
  and aggregated each list with a bare `array_agg`, so the independent joins
  multiplied (`c·d` rows; `c·c·d` in `scenes_by_character`, which joined the
  character pivot twice) and `assigned_characters` / `shooting_day_ids` came
  back with one duplicated element per multiplied row. The pivots themselves
  were correct (composite PKs rule out duplicate rows) — only the SELECT was
  wrong.
- Both lists now read through correlated scalar subqueries scoped to a single
  pivot per scene (fan-out-free by construction, no `array_agg(DISTINCT …)`
  mask, no `GROUP BY`), with deterministic element order (sorted by id; the
  previous order was join-order-dependent and unspecified). The filter-only
  joins (`scenes_by_character`'s duplicate-join smell,
  `scenes_by_shooting_day`'s `link` join) became `WHERE EXISTS`.
- Read-only fix: no migration, no projector change, no wire-format change.
  Regression coverage (fan-out-triggering 2×2 fixture + aggregate-vs-query
  cross-check): `crates/integration-tests/tests/scene_query_fanout_regression.rs`.

## [0.17.0] - Unreleased

### Fixed — photo thumbnail saga crash-loop on aggregate version conflict (issue #515)

- `PhotoThumbnailSaga::process_upload` maps each `PhotoAggregate::execute`
  result with a saga-tolerant mapper (`map_saga_execute`) that treats the
  idempotent no-op outcome (`Executed(vec![])`) as success instead of failing
  with `command produced no events`. Combined with the idempotent aggregate
  commands (core), a redelivery of `PhotoUploaded` after the aggregate has
  advanced stabilizes and produces the thumb/medium variants instead of
  crash-looping with a version conflict.
- `GenerateVariant` now carries the real generated thumb/medium byte sizes
  (previously hardcoded `0`), so the read model reports actual variant sizes.

### Added — `AiConfigView` exposes the stored prompt texts (issue #490)

- `map_config_row` now passes the parsed `prompts` JSONB map through into
  `AiConfigView.prompts` (previously only its keys surfaced as
  `prompt_kinds`), so every read view carries the stored prompt texts.
- **MINOR bump (ADR-020 D2):** re-pins `breakdown_core` 0.12.0 (its
  `AiConfigView` gained a required `prompts` field): **0.16.0 → 0.17.0**.

## [0.16.0] - Unreleased

### Added — AI prompt defaults + curated recommendation (issue #471)

- `prompts::default_prompts()` returns both document-kind prompt defaults
  (`AiPromptDefaults { script, schedule }`) from one read of the configured
  `AI_IMPORT_DEFAULT_PROMPTS_PATH` (or the built-in fallback), so the wire
  endpoint and the per-kind worker seeding can never drift; `default_prompt`
  now delegates to it.
- `provider_registry::recommended_model(provider)` designates the curated
  recommendation (must be one of `curated_model_ids`); `curated_models` flags
  exactly that model `recommended: true` on `ModelInfo`.
- **No additional bump:** additive functions + curated metadata — rides with
  the open 0.16.0 MINOR.

### Added — costume season repertoire projection + query (issue #453)

- New migration `20260216000001_costume_season_repertoire`:
  `projection_costume_season (costume_id, season_id)` join table + season
  index. A costume can sit in **several** seasons' repertoires (main
  characters reuse costumes across seasons) — the join is many-to-many, not
  an ownership.
- Costume projector: `CostumeCreated` with `season_id: Some(_)` inserts the
  repertoire row (idempotent via PK); old events (`None`) skip it.
- `CostumeRepositoryImpl::list_by_season` now returns the **union** of
  costumes assigned to a character of the season (LEFT JOIN, previously
  INNER) and costumes in repertoire for the season (EXISTS) — unassigned
  seasonal costumes are visible, fixing the invisible-first-assignment bug.
- **No additional bump:** additive migration + widened query result — rides
  with the open 0.16.0 MINOR.

### Added — projector-health port implementation + ops predicate (issue #409)

- `MembershipRepositoryImpl::has_active_ops_role`: static-SQL predicate over
  `projection_membership` (`role = 'ops_admin' AND state = 'active'`, any
  block).
- `projectors::ProjectorHealthRepository` now implements the
  `breakdown_core::ops::ProjectorHealthRepository` port (row mirrors keep the
  `sqlx::FromRow` derives infra-side; DTOs moved to `core::ops` and are
  re-exported unchanged).
- Rides with the open 0.16.0 MINOR; no additional bump.

### Added — projector dead-letter + health signal (issue #37)

- New migration `20260815000001_projection_dead_letter`: durable poison-event
  table (`projection_id, partition_id, sequence` PK, stream id, event name,
  SQLSTATE, constraint name, error message, `attempts`, timestamps).
- legacy-ES-bridge `PostgresProcessor` (vendored path patch): permanent errors
  (SQLSTATE class 23/22, event deserialization) that survive the 5× retry
  budget are dead-lettered and the projector checkpoint advances past the
  event in one transaction — no more infinite supervisor restart loop per
  stalled category; transient errors keep the restart behavior. New
  `EventErrorClassify` trait (`is_permanent_event_error`,
  `permanent_error_details`) implemented for `sqlx::Error`; classification
  unit tests included.
- New `infra::projectors::ProjectorHealthRepository` (module
  `projectors::health`): `list_dead_letters`, `dead_letter_count`,
  `checkpoint_progress` — the operator-facing health signal; psql variants
  documented in `docs/operations/runbooks.md` → "Projector dead-letter
  health (issue #37)".
- Stream-layer coverage (issue #411): Sierra messages whose payload/metadata
  cannot be decoded are dead-lettered by the `EventHandlerStream` via the new
  `EventProcessor::dead_letter_undecodable` (raw coordinates preserved in
  `TryFromSierraEventError`); processors without a durable DLQ surface (photo
  sagas, report triggers) keep the restart behavior via the default impl.
- Tier-4 regression tests `projector_dead_letter_tests.rs` (FK-violation
  repro of the original #37 report; corrupt-payload stream-layer repro).
- Rides with the open 0.16.0 MINOR; no additional bump (0.16.0 unreleased).
  The vendored `legacy-ES-bridge` path patch is bumped `0.1.0` → `0.2.0` (new public
  `EventErrorClassify` trait + dead-letter path; not published to crates.io,
  the bump is for traceability of the vendored patch).

### Fixed — projectors skip permanent invariant violations instead of crashing (issue #404)

- `SeasonProjector` / `BlockProjector` / `EpisodeProjector` / `SceneShootProjector`:
  a permanent 23505 on the authoritative uniqueness constraints
  (`idx_projection_*_series_number`, `uq_projection_scene_shoot_pair`) is a
  poison event that previously panic-killed the projector worker/coordinator
  (batch transaction aborted). The guarded inserts now run inside a
  SAVEPOINT (`crates/infra/src/projectors/invariant_skip.rs`): the violating
  event is classified, logged (`tracing::warn!`), rolled back to the
  savepoint, and acknowledged — the projection keeps the authoritative row.
  Full DLQ/poison-table mechanics remain in #37.
- Rides with the open 0.16.0 MINOR; no additional bump.

### Added — season list-all projection query (issue #377)

- `SeasonRepositoryImpl::list_all`: every row of `projection_season`
  (`ORDER BY number, id`, `LIMIT`/`OFFSET` bound, static SQL) reusing
  `map_season_row`.
- Rides with the open 0.16.0 MINOR; no additional bump.

### Added — AI import discovery list queries (issue #337)

- `AiConfigRepositoryImpl::list_for_user`: caller's configs from
  `ai_import.projection_ai_config` (`WHERE user_id`, newest-first,
  `LIMIT`/`OFFSET` clamped in Rust over static SQL).
- `PgAiImportQueue::list_for_user`: caller's jobs from
  `ai_import.ai_import_job` (`WHERE user_id`, newest-first) reusing
  `map_job_row`.
- **MINOR bump (ADR-020 D2):** additive read-model surface: **0.15.0 → 0.16.0**.

### Fixed — Script apply reserves the scene id before creating (issue #338)

- `ApplyWorker::apply_script` read the draft→aggregate mapping before
  `SceneCommands::create` but never reserved it, so two concurrent applies
  for the same job both observed "no mapping yet" and created two scenes
  per draft (a client retry after an ambiguous timeout duplicated scenes).
- The script path now mirrors the schedule apply path: a deterministic id
  derived from `(preview_id, draft_ref)` is reserved via
  `AiImportMappingRepository::reserve` before dispatch and the command runs
  against the winning reservation; a `VersionConflict` on the reserved
  stream is recovered via `recover_version`, so concurrent duplicates
  converge on one scene per draft with a stable `applied_count`.
- A confirmed mapping makes a repeated apply a no-op returning the stored
  id/version (re-dispatching an `Update` would fail in production:
  identical details are rejected as unchanged). A reservation wins over a
  changed client decision so a crashed create is never orphaned.
- No public API change (`derive_id` / `recover_version` are shared
  `pub(crate)`); no version bump beyond the unreleased 0.15.0.

### Fixed — Membership projection stores plain `role` / `state` tokens (issue #342)

- `projectors::membership` wrote `serde_json::to_string(&role)` and
  `serde_json::to_string(&state)`, so the columns contained
  `"costume_assistant"` and `"active"` — while every membership authorization
  predicate compares `m.state = 'active'` and
  `m.role IN ('costume_designer', 'wardrobe_supervisor', 'costume_assistant')`.
  **No row could ever match**, so `has_active_costume_role_in_season`,
  `has_active_report_archive_role_in_season` and
  `has_active_credential_role` always returned `false` and every photo,
  continuity-photo, PDF/JSON report, manual-archive, AI-import and credential
  handler denied every caller with `403`.
- The projector now writes the bare token (`Role::as_str` /
  `MembershipStateKind::as_str`) and `map_membership_row` parses it with
  `from_token`, rejecting unknown values loudly instead of defaulting. The
  SQL predicates are unchanged and now match.
- **No data migration:** the backend is not in production, so development
  databases are re-seeded. Rows written by the previous projector are
  rejected by `from_token` rather than mis-read.

### Added — `has_active_membership_in_series` (issue #342)

- `MembershipRepositoryImpl` implements the new series-scoped predicate: a
  single join `projection_membership → projection_block` on the indexed
  `projection_block.series_id`, filtered to `state = 'active'`. Static SQL,
  all values bound.

### Changed — Version cascade (ADR-020 D3)

- **MAJOR (cascade):** re-pinned to `breakdown_core` 0.10.0 (the series-scoped
  audit gate adds a required method to the `MembershipRepository` trait, which
  `infra` implements); `infra` therefore bumps **0.14.0 → 0.15.0**. The two
  functional changes above would each be PATCH-class on their own (no public
  API change), but D3 makes the crate carry the cascade.

## [0.14.0] - 2026-08-23

### Changed — Bump MSRV to 1.98 (issue #257)

- **Breaking (MAJOR, ADR-020 D2/D3):** `rust-version` raised from `1.94` to `1.98` (workspace floor + Dockerfile builder `rust:1.98-bookworm`). Re-pinned to `breakdown_core` 0.9.0 (cascade).

## [0.13.0] - 2026-08-13

### Changed — Consume the structured `DomainError` surface (issue #230)

Adapters, projectors and sagas construct `DomainError` with the typed
registry-carrying variants instead of interpolated strings; read-model 404s
are upgraded to per-context codes (e.g. `character.not-found`). No
behavioural change beyond the error identity.

- **Breaking (cascade):** re-pinned to `breakdown_core` 0.8.0 (ADR-020 D3);
  infra bumps 0.12.0 → 0.13.0.

### Changed — Retry LLM responses truncated at the output-token budget

`OpenAiCompatibleChatClient` now inspects the provider `finish_reason`: a
response cut off at the caller's `max_tokens` ceiling (`finish_reason:
"length"`, unparseable JSON) is retried in-loop with a doubled output-token
budget, bounded by `MAX_TRUNCATION_RETRIES` (2). Previously such a response
failed permanently although a larger budget would have succeeded — this is
what broke the AI Import Nightly smoke on 2026-08-13 (`EOF while parsing an
object at line 1 column 1158`). Genuinely malformed JSON (`finish_reason:
"stop"` or absent) is still a permanent validation error: re-paying a paid
call on arbitrary malformed output is a cost risk, not a recovery. Budget
growth saturates at the `u32` ceiling, so the worst-case spend of one call
stays bounded (budgets `B, 2B, 4B` at most).

## [0.12.0] - Unreleased

### Added — Route non-CSV schedule imports through the LLM (issue #221)

- `ScheduleImportWorker` derives the extraction path from the job's persisted
  `source_format` instead of a caller-supplied `native_csv` flag: CSV stays on
  the native parser, `plain_text` goes straight to the LLM, and `pdf` is
  extracted to text with the same bounded `PdfTextExtractor` as the script
  worker before the LLM call. The flag is gone from `process`, `run_once` and
  `run_once_with_permit` — the worker loop and the processor cannot disagree
  anymore.
- New column `ai_import.ai_import_job.source_format` (NOT NULL, CHECK
  `('csv','pdf','plain_text')`). Legacy schedule rows backfill to `csv` (their
  previous routing) and script rows to `pdf`, so the claim path keeps working
  across the migration.
- **Breaking:** `ScheduleImportWorker` gains a required `extractor:
  PdfTextExtractor` field.

### Added — AI import worker loops wired through the concurrency limiter (issue #214)

The `PgAiConcurrencyLimiter` / `AiWorkerRuntime` were public API that nothing
constructed; jobs never consumed a permit and the `AI_IMPORT_MAX_CONCURRENT_JOBS_*`
ceilings were documentation only. This change adds the worker-loop side:

- New module `ai::worker_loop` with `spawn_script_import_worker` /
  `spawn_schedule_import_worker`. Each loop claims a job (reconciling orphaned
  permits via `claim_next_kind_reconciling`), resolves the job's per-user AI
  config + vaulted API key, builds the provider-matching LLM client, and routes
  the job through `AiWorkerRuntime::run_job_as` so the permit lifecycle
  (acquire → renew → release) and the `AiJobGuard` tracked for `drain()` are
  managed in one place. A saturated ceiling returns the claim unrun instead of
  acquiring first.
- `AiConfigRepositoryImpl::find_worker_config` resolves the active AI config
  (provider, model, prompt, vault reference) for a user + document kind — the
  job carries `user_id` but not a config id.
- `ScriptImportWorker` / `ScheduleImportWorker` no longer generic over the
  preview store (`S`); `previews` is now `Arc<dyn AiPreviewStore>`, which is
  what the production composition root already holds.

### Added — Per-payload cleanup state for the AI payload GC sweep (issue #206)

The sweep now records a completion mark per payload, so it makes progress
instead of re-selecting the same head of the queue on every run.

- New table `ai_import.ai_payload_cleanup`, keyed `(job_id, payload_kind)`.
  Each row records a *cleanup outcome* for one payload: a successful deletion
  **and** a not-found result (the goal state — the object is gone — holds for
  both, and a terminal job can never be re-claimed to recreate it). The row
  stores the `handle` that was targeted, the `run_id` of the sweep that
  recorded the mark, and `cleaned_at`. A job's two payloads are tracked
  independently, so a sweep that deleted the source but hit a 503 on the
  preview comes back for the preview only.
- `TERMINAL_JOBS_SQL` anti-joins the marks and selects a job only while it
  still owes a payload. Previously it returned the oldest `batch_size`
  terminal jobs unconditionally: deletions are idempotent so nothing was
  corrupted, but every run re-paid the S3 round-trips, re-counted the same
  deletions into `projection_ai_payload_gc_run`, and never advanced past the
  `LIMIT` — a job behind that parked head could outlive its retention window
  indefinitely.
- Marks are written only for deletions that actually happened. A **dry run**
  marks nothing (a mark hides the payload from every future real sweep, so
  marking in observation mode would leak exactly the objects being previewed),
  and a **failed** deletion marks nothing (so it is retried). A **not-found**
  result *is* marked: the goal state holds, and a terminal job can never be
  re-claimed to recreate the payload.
- Marks are flushed before the run-history row and before the early return on
  the first deletion error, so one failure in a batch cannot discard the marks
  its siblings earned.
- `run_gc_sweep` / `spawn_gc_scheduler` / `delete_payload` are now generic over
  `AiPreviewStore + AiDocumentStore` instead of taking the concrete
  `OpenDalAiPayloadStorage`. This is the port dependency the sweep always
  should have had, and it is what lets the partial-batch test inject a
  per-handle deletion failure — Garage accepts every malformed key and reports
  a delete of a nonexistent object as success, so the failure cannot be
  produced through the real adapter without failing the whole batch.
- New migration pair `20260813000001` (table) and `20260813000002` (partial
  index `idx_ai_import_job_retention` on `(updated_at)` covering only
  `status IN ('succeeded', 'dead_letter', 'payload_unavailable')`, built
  `CONCURRENTLY` in its own `-- no-transaction` file). The sweep previously had
  no usable index for its `updated_at` ordering; that was tolerable only while
  it re-read a parked head.

### Changed — Deterministic schedule-apply ids close the retry crash window (issue #182)

`ScheduleApplyWorker` now derives `ShootingDayId` and `SceneShootId`
deterministically from `(preview_id, draft_ref)` via SHA-256 (truncated to
128 bits, tagged with the version-7 / variant-10 bits) instead of generating
random UUIDs. A retry after a command succeeds but its mapping write fails now
re-derives the *same* id, so the aggregate's `ExpectedVersion::Empty` guard
rejects the duplicate (`VersionConflict { current }`, recovered as success by
`recover_version`). Previously the mapping projection was the only duplicate
guard, so a lost reservation row let a retry create a duplicate aggregate. The
mapping projection is preserved as the retry lookup and audit record. This is
the one documented exception to the repository UUIDv7 rule (AGENTS.md §3): a
time-based UUIDv7 cannot be derived from static inputs. Three deterministic
tests cover both crash-window paths (day + scene-shoot) and verify id stability
independent of the mapping projection.

### Added — AI import restart-recovery semantics (issue #181)

Durable payload storage (#174) made a restart survivable; this release defines
what happens when a payload is nonetheless missing, and stops cleanup from
causing that case.

- `PgAiImportQueue::mark_payload_unavailable`: owner-fenced terminal transition
  to `payload_unavailable`. `retries` is left untouched and no
  `next_attempt_at` is set — this is not an attempt that failed, it is the
  discovery that there is nothing left to attempt. Claim, lease and permit link
  are cleared like on every other terminal path, so no reclaim can resurrect
  the job. The claim predicates enumerate `pending` / `failed` /
  expired-`running`, so the new status is unclaimable by construction.
- `ScriptImportWorker` / `ScheduleImportWorker`: a payload load that fails with
  `NotFound` now terminates the job as `payload_unavailable` instead of
  consuming a retry. `ServiceUnavailable` (storage unreachable, bytes probably
  still there) stays retryable — the distinction is the whole point.
- `QueueMergeWorker`: **behaviour change.** A missing schedule preview blob was
  marked `retryable = true`, so a permanently lost payload burned the entire
  retry budget before dead-lettering. It is now terminated as
  `payload_unavailable` on the first attempt.
- **Payload GC retention fix.** The sweep matched `status IN ('succeeded',
  'failed', 'dead_letter')`, but `failed` is the *retryable* state: a job sits
  there with a backoff and is claimed again once it is due. The sweep therefore
  deleted the source document of jobs that were still scheduled to run,
  manufacturing the missing-payload case above. The sweep now matches exactly
  `succeeded`, `dead_letter` and `payload_unavailable`.
  `failed` is excluded **unconditionally**, not merely while it has retry
  budget left: the claim predicates match `status = 'failed' AND
  (next_attempt_at IS NULL OR next_attempt_at <= now())` and never consult
  `retries`, so even a budget-exhausted `failed` row is still claimable.
  Nothing leaks, because `mark_failed` dead-letters a job in the same statement
  that exhausts its budget.
- `UnconfiguredAiPayloadStore`: null-object `AiPreviewStore` / `AiDocumentStore`
  / `AiDocumentSource` that refuses every operation with `ServiceUnavailable`
  (never `NotFound`, which is the signal that permanently dead-ends a job). It
  replaces `MemoryAiPreviewStore` in the composition root when AI import is
  disabled, so a production process can no longer hold a store that accepts
  payloads and silently drops them on restart. `MemoryAiPreviewStore` remains,
  for unit tests only.
- Two new migrations extend the `status` CHECK constraint **without blocking
  writes**, split deliberately across files because sqlx wraps each migration
  in one transaction:
  `20260812000001_ai_import_payload_unavailable` adds the widened constraint
  `NOT VALID` (a fast catalog-only change) and commits, releasing the
  ACCESS EXCLUSIVE lock that `ADD CONSTRAINT` takes;
  `20260812000002_ai_import_payload_unavailable_validate` then runs
  `VALIDATE CONSTRAINT` in its own transaction — verified to take only
  `ShareUpdateExclusiveLock`, so enqueue, claim and lifecycle writes continue
  during deployment — and swaps the constraint names. Validating in the same
  file would have held the exclusive lock across the scan, defeating the point.
  The `002` down migration folds `payload_unavailable` rows into `dead_letter`
  — the closest pre-#181 state that is both terminal and unclaimable — before
  restoring the narrow constraint.

### Added — AI import permit reconciliation (issue #180)

A worker that dies mid-job leaves two leases behind: the job lease (recovered
by the reclaim predicate, #177) and the concurrency permit lease (recovered
only when it lapses, up to `AI_IMPORT_LEASE_SECS` later). The second one is
capacity consumed by a job that is already running elsewhere. This release
closes that gap.

- `AiImportQueue::claim_next_reconciling` / `claim_next_kind_reconciling`:
  claim the next runnable job **and** delete the permit orphaned by the worker
  that previously held it, as data-modifying CTEs of one statement. Returns
  `(job, released_orphan_id)`. Reconciliation is exactly-once — only the
  winner of the `FOR UPDATE SKIP LOCKED` race sees a non-null orphan id and
  the DELETE is by primary key. Both have default implementations that claim
  normally and report no orphan, so backends with no permit link (in-memory,
  test queues) need no change.
- `AiImportQueue::attach_permit`: link the acquired permit to the claim.
  Owner-fenced, so a displaced worker cannot overwrite the new owner's link
  and cause a later reclaim to delete a *live* permit.
- `AiImportQueue::release_claim`: hand a claimed job back unrun without
  charging a retry, used when the concurrency ceiling is saturated. Prevents a
  full ceiling from walking a valid job to `dead_letter`, and makes the job
  runnable immediately rather than after its lease lapses. Owner-fenced.
- `ScriptImportWorker::run_once_with_permit` /
  `ScheduleImportWorker::run_once_with_permit`: **claim, then acquire**, with
  both leases renewed for the whole run — the permit lease via
  `run_with_renewal`, the job claim via a `LeaseHeartbeat` started *before*
  the source load, so a slow document fetch cannot expire the claim underneath
  a working worker. The
  permit is charged to the job's own `user_id`, so
  `AI_IMPORT_MAX_CONCURRENT_JOBS_PER_USER` actually binds; acquiring first
  would mean acquiring before the owning user is known. The orphan is freed by
  the claim, *before* the acquisition, so a reclaiming worker is not refused
  the very slot the dead worker is still holding.
- Every claim path now clears `permit_id`, and every terminal write
  (`mark_succeeded`, `mark_failed`, `release_claim`) clears it again, so the
  link never outlives the claim it describes. This matters most on
  `mark_failed`'s retryable branch: the job stays claimable, so a stale id
  would be read by the next reclaim and deleted — freeing a permit the worker
  already released, and whose id may since belong to someone else. Otherwise a legacy reclaim would carry the dead worker's permit id
  forward and a later reconciling reclaim would delete a permit the current
  owner never attached.
- `ai_import_job` gained a nullable `permit_id UUID` column. No FK: the
  referenced permit may already have been freed by the lease sweep, and an FK
  would turn that ordinary race into a constraint violation.
- New migration `20260811000000_ai_import_claim_with_permit.{up,down}.sql`.

### Fixed — Retry-safe schedule-side scene-shoot apply (issue #179)

- `ScheduleApplyWorker` wrote its idempotency mapping only *after*
  `CreateShootingDay` / `PlanSceneShoot` succeeded. A crash (or a failing
  mapping write) in between left no mapping, so the retry minted a fresh
  `SceneShootId` and dispatched a **second** `PlanSceneShoot`. Because scene
  shoots are keyed by stream identity, the aggregate's `PairAlreadyExists`
  invariant did not catch it — the duplicate only surfaced later at the
  `uq_projection_scene_shoot_pair` constraint, i.e. after the duplicate event
  was already business truth. `resolve_day` had the identical window.
- The worker now follows a **reserve → command → confirm** protocol. The
  aggregate id is persisted as a reservation row (`aggregate_version = 0`)
  *before* the command, so every retry re-drives the *same* aggregate. Both
  commands dispatch with `ExpectedVersion::Empty`, so re-driving an
  already-appended stream returns `VersionConflict { current }` — the worker
  recovers `current` as the version the mapping needs and confirms. A conflict
  reporting version 0 (a genuinely empty stream) is **not** treated as
  recovery and propagates as an error. A still-reserved mapping no longer
  counts as applied work, so the row is re-driven rather than skipped.
- `PgAiImportMappingRepository::reserve` implements the insert-if-absent
  semantics with `ON CONFLICT ... DO UPDATE ... RETURNING` (a plain
  `DO NOTHING` returns no row on conflict, which would force a second round
  trip racing a concurrent confirm). The checked `u64 -> i64` version
  conversion is factored into `version_to_db` and shared with `insert`.

### Fixed — Cancellation-safe AI concurrency permits (issue #178)

- `AiWorkerRuntime::run_job` holds a permit across `operation().await`, which
  is a cancellation point. `Drop` cannot `.await`, so a worker cancelled during
  shutdown never ran `PgAiConcurrencyPermit::release()` and the anonymous
  `ai_import.concurrency_counter` stayed incremented forever. Because the
  increment had no owner, a leaked unit of capacity was indistinguishable from
  a busy one — later AI import jobs were refused admission until an operator
  repaired the row by hand.
- Capacity is now one owned row per permit in the new table
  `ai_import.concurrency_permit` (migration
  `20260810000001_ai_concurrency_permit`), which replaces and drops
  `concurrency_counter`. Owned rows make two reclaim paths possible:
  - **Reclaimer (fast path).** `PgAiConcurrencyLimiter::spawn_reclaimer`
    starts a background task; every permit's `Drop` pushes its id onto an
    unbounded channel (synchronous, non-blocking — the only thing `Drop` can
    do) and the task performs the `DELETE`. Task cancellation therefore returns
    capacity within milliseconds. `PermitReclaimer::shutdown` **drains** the
    queue before returning: shutdown is when workers are cancelled en masse, so
    the queue is fullest exactly when the reclaimer ends, and aborting there
    would push those reclaims back onto the 900s lease. Shutdown order:
    every sender clone must be gone before the channel closes, and permits
    hold one too — so the composition root (1) cancels **and joins** every
    task that may hold a permit, (2) drops every limiter clone, (3) awaits
    `shutdown()`. Skipping a step leaves a live sender and the call would wait
    forever; `abort()` and `Drop` remain for callers that cannot guarantee the
    ordering or cannot await.
  - **Lease (crash safety).** Each row carries `expires_at`. If the process
    dies the reclaimer dies with it, so acquisition first deletes every expired
    row and then counts. The leak is bounded by one lease window with no
    operator action; `PgAiConcurrencyPermit::renew` (interval from
    `permit_renewal_interval`, 1/3 of the window, mirroring `LeaseHeartbeat`)
    keeps legitimately long holders alive. Expiry is **irreversible**: `renew`
    is guarded by `AND expires_at > now()`, so a delayed holder cannot claw
    back a lease the limiter is already entitled to sweep and then hold
    capacity past its own deadline — it gets `Conflict` instead.
  All three paths are `DELETE ... WHERE id = $1`, so double-release is
  impossible by construction. `release()` disarms the drop hook only after a
  *confirmed* delete — its `await` is itself a cancellation point, and an early
  disarm would strand the row until the lease expired.
- `AiWorkerRuntime::run_job` renews the permit while the operation runs
  (`permit_renewal_interval`, 1/3 of the lease). A script job makes one LLM
  call per scene chunk — at defaults up to 128 calls of up to 120s — so without
  renewal the sweep would reclaim a *healthy* holder's row and admit a second
  job on top of it, over-admitting past the very ceiling the limiter enforces.
  The renewal is a `select!` loop in the operation's own task rather than a
  spawned heartbeat: it needs only a `&` borrow (no `Arc`/clone) and is
  inherently cancellation-correct, with nothing to join or abort. A `Conflict`
  aborts the operation — continuing would run on capacity the limiter has
  already handed to someone else. A transient renewal error is retried, but
  **only inside the lease the last confirmed renewal bought**: the loop tracks
  the confirmed deadline, never sleeps past it, bounds the renewal call itself
  with `timeout_at`, and aborts *before* it rather than after — otherwise a run
  of slow failures would carry the job past the point where its row becomes
  reclaimable. The state machine is unit-tested on tokio's paused clock (renews
  across five intervals, aborts on `Conflict`, survives a blip, extends the
  deadline on every confirmation, aborts before expiry under sustained slow
  failures, and never renews for a job shorter than one interval).
- New `PgAiConcurrencyPermit::deadline` exposes the lease deadline, so a holder
  can check its remaining headroom and operational tooling can surface
  "capacity at risk" without reading the table.
- All lease decisions use `clock_timestamp()`, not `now()`. `now()` is fixed at
  transaction start, and the acquisition transaction begins *before* the
  advisory-lock wait — under contention it would judge leases against a stale
  instant, missing rows that have since expired and issuing permits whose
  window silently started before the caller held the lock.
- The permit (and therefore its reclaim hook) is constructed **before**
  `tx.commit()`. `commit()` is an await point and a cancellation there is not
  benign: the COMMIT may already have reached PostgreSQL, so constructing the
  permit afterward would leave a durable row with no local owner — the exact
  leak this module removes, reintroduced at the last possible instant.
- Admission is serialised with `pg_advisory_xact_lock`: counting rows and
  inserting the new one must be atomic, and a row-level lock cannot cover a row
  that does not exist yet, so two concurrent acquisitions could otherwise both
  observe `count < limit` and over-admit.
- Both lease bounds derive from one named `LEASE_UNIT_SECS` (mirroring the
  claim-lease constants in `ai::queue`), with two compile-time assertions: the
  floor/default ordering, and that a renewal still fits strictly inside even
  the *shortest* permitted lease — so raising `RENEWALS_PER_LEASE` or lowering
  the floor cannot silently invert the relationship.
- New additive API: `PgAiConcurrencyLimiter::{spawn_reclaimer, with_lease,
  lease, try_acquire_as, in_flight}`, `PgAiConcurrencyPermit::{id, lease, renew}`,
  `AiWorkerRuntime::run_job_as`, `PermitReclaimer::{shutdown, abort}`,
  `permit_renewal_interval`, `DEFAULT_PERMIT_LEASE`,
  `PgAiConcurrencyPermit::deadline`. `try_acquire`, `release` and `run_job`
  keep their signatures; `run_job` additionally renews the lease it holds.
- Covered by `integration-tests/tests/ai_concurrency_permit_cancellation.rs`:
  a task aborted after acquisition leaves no permit row and the next job
  acquires the capacity; the lifecycle guard does not survive cancellation;
  normal completion and operation errors both release exactly once with the
  result/error preserved; an expired lease is reclaimed by the next
  acquisition; `renew` moves a live deadline forward but reports `Conflict`
  once the permit is expired or swept; `PermitReclaimer::shutdown` drains
  queued reclaims rather than discarding them; and cancelling `try_acquire`
  itself strands no permit. The last test sweeps 40 increasingly late
  cancellation points as best-effort *coverage* of the commit window, not as a
  timing assertion: the invariant it checks (capacity returns without a lease
  wait) must hold for every cancellation point, so no iteration has to land in
  a particular microsecond. Lease expiry is written into the past rather
  than slept out, keeping the suite timing-safe.

### Changed

- Re-pins `breakdown_core` to 0.7.0 (owner-fenced `AiImportQueue` lifecycle
  methods, issue #177).
- **Breaking (source):** `ScriptImportWorker::process` / `::process_text` and
  `ScheduleImportWorker::process` take the claiming `worker_id`, which they
  forward to the now owner-fenced lifecycle writes. `run_once` is unchanged
  (it already received `worker_id`).

### Added — Lease heartbeat for long AI import jobs (issue #177)

- New `ai::heartbeat` module (`LeaseHeartbeat`). A script job makes one LLM
  call per scene chunk — at defaults up to 128 calls of up to 120s, i.e. ~4.3h
  — while the lease is 900s, so the claim would lapse after roughly seven
  chunks and another worker would redo all the paid LLM work. The heartbeat
  renews the claim via the owner-fenced `mark_running` at 1/3 of the lease
  window (two spare renewals absorb a transient database blip).
- The renewal task is stopped before the terminal write and aborted on `Drop`,
  so an early `?` return cannot leak it. Because renewal is owner-fenced it can
  never resurrect a lost claim — it stops and flags `claim_lost`, and the
  script loop then aborts with `Conflict` instead of spending on an LLM call
  for a job it no longer owns.
- The heartbeat is skipped where it cannot help: native-CSV schedule parsing
  and the pure in-process merge are not long-running.
- The `claim_lost` state machine is unit-tested against a scripted queue on
  tokio's paused clock (`start_paused` + `time::advance`), so renewal ticks are
  driven instantly instead of slept out: a `Conflict` renewal flags the claim
  and stops further renewals, a transient error does neither, and `stop()`
  ends renewals before a terminal write. The tests synchronise on a renewal
  notification rather than on a `yield_now()` budget, so they cannot pass or
  fail on scheduler timing.

### Added — Owner fencing for AI import lifecycle writes (issue #177)

- `mark_running`, `mark_succeeded` and `mark_failed` fence their UPDATE on
  `status = 'running' AND worker_id = $N` and return `DomainError::Conflict`
  when no row matches. Reclaiming an expired lease means two workers can
  briefly run the same job; without the fence the displaced worker would
  overwrite the new owner's result (stale `preview_handle`, or failing a job
  another worker just completed). The rejection is logged with the job and
  worker id rather than silently swallowed.
- Because the claim is released on completion, the fence also makes a
  duplicate completion of an already-terminal job a `Conflict` instead of a
  silent overwrite.
- Worker telemetry is fenced too, via the new `record_worker_telemetry`. The
  unfenced `record_telemetry` is retained for the API apply path (terminal job,
  no claim). Both share one `TelemetryValues` conversion so their range checks
  cannot drift.
- `PgAiImportQueue` implements `lease_window()`, which is how workers obtain
  the interval for their heartbeat.

### Added — Worker leases for AI import jobs (issue #177)

- `PgAiImportQueue` now persists the claiming `worker_id` and a
  `lease_expires_at` deadline on every claim. A job whose worker crashed no
  longer stays in `running` forever: once the lease expires, `claim_next` and
  `claim_next_kind` reclaim it atomically (same `FOR UPDATE SKIP LOCKED`
  statement that flips the status), while an unexpired lease keeps a second
  worker out.
- `mark_running` doubles as a lease heartbeat; `mark_succeeded` and
  `mark_failed` release the claim (`worker_id`/`lease_expires_at` set to NULL)
  so `running` stays the only leased state.
- New builder `PgAiImportQueue::with_lease` plus accessor
  `PgAiImportQueue::lease` (MINOR, additive API).
- New environment variable `AI_IMPORT_LEASE_SECS`. An out-of-range *number* is
  clamped to the nearest bound (`30..=86400`); only an absent or unparsable
  value falls back to the `900` default.
- The three bounds derive from one named `LEASE_UNIT_SECS` constant (the
  report-archival recovery horizon) with a compile-time ordering assertion, so
  retuning the horizon cannot silently invert the range.
- Migration `20260809000001_ai_import_worker_lease` adds the two columns and
  expires pre-existing `running` rows so legacy strays become recoverable on
  the first claim. The follow-up migration
  `20260809000002_ai_import_lease_index` builds the
  `(status, lease_expires_at)` index with `CREATE INDEX CONCURRENTLY` so the
  build never blocks writes to `ai_import_job`. It is a separate,
  `-- no-transaction` migration on purpose: sqlx sends a migration file as one
  multi-statement simple query, which Postgres wraps in an implicit
  transaction, and `CONCURRENTLY` cannot run inside a transaction block.

## [0.10.0] - Unreleased

### Changed

- Re-pins `breakdown_core` to 0.6.0 (fallible `AuthorizationPolicy` checks,
  issue #175). No `infra` code change.

### Added — AI payload cleanup worker (issue #198)

- New `ai::payload_cleanup` module with periodic garbage collection for
  AI import payloads in Garage. Deletes source documents and preview
  payloads for terminal-state jobs (succeeded/failed/dead_letter) after
  a configurable grace period (default: 7 days).
- Advisory-locked sweep prevents concurrent cleanup runs.
- Dry-run mode for safe initial rollout (`AI_PAYLOAD_GC_DRY_RUN=true`).
- History table `projection_ai_payload_gc_run` tracks cleanup runs.
- New `AiPayloadGcConfig` type for cleanup configuration.
- Environment variables: `AI_PAYLOAD_GC_ENABLED`, `AI_PAYLOAD_GC_INTERVAL_SECS`,
  `AI_PAYLOAD_GC_MAX_AGE_SECS`, `AI_PAYLOAD_GC_BATCH_SIZE`, `AI_PAYLOAD_GC_DRY_RUN`.
- Re-pins `infra` to 0.10.0 (new ai::payload_cleanup module; MINOR bump).

## [0.9.0] - Unreleased

### Added — Durable AI payload storage (issue #174)

- New `ai::payload_storage` module with `OpenDalAiPayloadStorage` adapter
  that stores source documents and preview payloads in S3-compatible
  object storage (Garage). Replaces `MemoryAiPreviewStore` in production.
- New `AiDocumentStore` trait with `put_source`, `get_source`,
  `delete_source` methods for storing source documents separately from
  preview payloads.
- Source documents and preview payloads now survive API restarts: pending
  jobs can resume, retries can reload source documents, and succeeded
  jobs continue serving previews.
- Environment variables: `AI_PAYLOAD_S3_ENDPOINT`, `AI_PAYLOAD_S3_ACCESS_KEY`,
  `AI_PAYLOAD_S3_SECRET_KEY`, `AI_PAYLOAD_S3_BUCKET`, `AI_PAYLOAD_S3_TLS_ROOT_CERT`.
- Integration test `ai_payload_storage_round_trip` verifies restart-recovery
  behavior and payload lifecycle.

## [0.8.0] - Unreleased

### Added — Centralized LLM provider metadata (issue #173)

- New `ai::provider_registry` module with an exhaustive `PROVIDER_REGISTRY`
  table that maps each `LlmProvider` variant to its canonical key and
  supported aliases. Adding a provider now requires exactly one entry here
  plus a matching arm in core's `as_str` match — no other files change.
- `ai::list_providers()` returns curated provider info for the
  `/ai-import/providers` endpoint.
- `ai::resolve_provider(value)` resolves a user-supplied key or alias to
  its canonical `LlmProvider` variant.
- `ai::curated_models()` and `ai::curated_model_ids()` moved from the
  module-level `curated_models` function into the registry (re-exported
  from `ai`).
- Unit tests covering registry completeness, canonical-key resolution,
  alias resolution, unknown-value rejection, list ordering, model
  coverage, and alias-vs-key non-collision.

### Changed — AI merge worker no longer queries read-model projections (issue #172)

- `QueueMergeWorker` simplified from `QueueMergeWorker<Q, E, S, P>` to
  `QueueMergeWorker<Q, P>`: removed `EpisodeRepository` and `SceneRepository`
  generic parameters. The worker now reads an immutable `MergeInput` blob
  (schedule + pre-loaded scenes) from the preview store and calls
  `merge_from_input()` — never querying a read-model projection at runtime.
- Re-pins `breakdown_core` to 0.5.0 (consumes the new `MergeInput` type;
  under major-zero semver this is a MINOR bump, ADR-020 D2/D3).

## [0.6.0] - 2026-08-07

### Fixed — AI import telemetry: never-applied jobs have NULL edit_distance (issue #171)

- The `ai_import.ai_import_job.edit_distance` column is now **nullable**
  (migration `20260807000001_ai_import_not_applied`). Jobs that never reach
  apply are recorded with `accept_as_is = NULL` and `edit_distance = NULL`;
  an applied job accepted with zero edits keeps `edit_distance = 0` — the two
  outcomes are no longer conflated, so acceptance/edit-rate calculations can
  exclude `NotApplied` jobs.
- The script/schedule/merge workers record `TelemetryApplyState::NotApplied`
  at preview time; the apply path records `Applied { accept_as_is,
  edit_distance }` via the API edge.
- `record_telemetry` binds the apply state as `Option<bool>` / `Option<i32>`
  (NULL for `NotApplied`).

### Changed

- Re-pins `breakdown_core` to 0.4.0 (consumes the new `Telemetry`
  apply-state contract; under major-zero semver this is a MINOR bump,
  ADR-020 D2/D3).

## [0.5.0] - 2026-08-06

### Security fix — AI import provider transport (issue #170)

- Hosted AI providers (OpenAI-compatible) are now reachable over **HTTPS
  only**, and the Ollama endpoint is restricted to **local addresses**.
  Outgoing requests carry a curated redirect policy
  (`curated_provider_redirect_policy`) that blocks redirects to
  non-`https:` hosts for hosted providers and to non-local hosts for Ollama,
  preventing SSRF / credential-exfiltration via redirects.
- **DNS-rebinding guard (hosted regime):** every hosted destination is
  resolved before connecting and rejected unless **all** resolved addresses
  are globally routable — private, loopback, link-local, unique-local,
  CGNAT, multicast, documentation, the 0.0.0.0/8 "this network" range,
  the RFC 2544 benchmarking range (198.18.0.0/15), the Class E reserved
  range (240.0.0.0/4) and the deprecated site-local prefix fec0::/10 are
  blocked even when the hostname and scheme are otherwise allowed;
  IPv4-compatible IPv6 forms (`::a.b.c.d`) are classified by the IPv4 policy
  (`transport::validate_public_resolution`). The validated addresses are
  pinned for the whole request chain (initial request + same-origin
  redirects) via `ClientBuilder::resolve_to_addrs` and system proxies are
  disabled on the hosted client (they would resolve the CONNECT target
  outside the pin) (`transport::build_hosted_client`) — a rebinding attacker
  cannot point the connection at an internal service after validation.
- `OpenAiCompatibleModelCatalog::new` now builds its own HTTP client with the
  redirect policy and a fixed 30-second request deadline. **Breaking change:**
  the `new(http: reqwest::Client) -> Self` signature was replaced by
  `new() -> Result<Self, DomainError>` (under major-zero semver this is
  released as a minor bump; no in-tree caller used the old signature). A
  test seam `with_http(client)` remains for injected clients.
- `OpenAiCompatibleChatClient::new` is now **`async`** (it performs the
  resolution guard and pins the validated provider address). **Breaking
  change:** `new(provider, api_key, timeout)` must now be awaited.

### Added (additive public API)

- New `ai::transport` module with the redirect-policy constructors
  `curated_provider_redirect_policy`, `hosted_provider_redirect_policy` and
  `ollama_redirect_policy` (re-exported from `ai`).
- New `ai::transport::validate_public_resolution` (async DNS resolution
  guard for the hosted regime) and `ai::transport::build_hosted_client`
  (validated + pinned hosted client builder).

### Internal

- Follow-up refinements to the ADR-020/ADR-021 versioning rollout: projector
  `projector_version` guards, event/wire fixture contract tests and
  integration-test fixtures aligned with the released projection schema.

### Dependency updates (ADR-020 D7 bookkeeping)

- opendal 0.52 → 0.58 (S3 / GDrive storage)
- aes-gcm 0.10 → 0.11, base64 0.22 → 0.23, getrandom 0.3 → 0.4,
  rand_core 0.6 → 0.10, redis 1.4 → 1.5, schemars 1.2.1 → 1.2.2,
  serde 1.0.228 → 1.0.229, sha2 0.10 → 0.11
