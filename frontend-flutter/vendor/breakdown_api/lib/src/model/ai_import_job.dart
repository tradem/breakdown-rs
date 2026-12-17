// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:breakdown_api/src/model/document_kind.dart';
import 'package:breakdown_api/src/model/applied_episode.dart';
import 'package:breakdown_api/src/model/source_format.dart';
import 'package:breakdown_api/src/model/ai_import_progress.dart';
import 'package:breakdown_api/src/model/cost_breakdown.dart';
import 'package:breakdown_api/src/model/ai_import_attempt.dart';
import 'package:breakdown_api/src/model/apply_state.dart';
import 'package:breakdown_api/src/model/job_telemetry_summary.dart';
import 'package:breakdown_api/src/model/llm_provider.dart';
import 'package:breakdown_api/src/model/job_status.dart';
import 'package:built_collection/built_collection.dart';
import 'package:breakdown_api/src/model/apply_run_outcome.dart';
import 'package:breakdown_api/src/model/decision_telemetry.dart';
import 'package:breakdown_api/src/model/provider_hold.dart';
import 'package:breakdown_api/src/model/ai_import_target.dart';
import 'package:breakdown_api/src/model/apply_progress.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'ai_import_job.g.dart';

/// Operational job row. Preview blobs and errors are represented by opaque handles/summaries; credentials and document bytes are deliberately absent.
///
/// Properties:
/// * [applied] - Whether this preview has ever been **applied** (issue #800). Additive with `serde(default)`: `false` for a job no apply has run for yet, and for every job created before the field existed.  Derived server-side from the persisted apply telemetry (`TelemetryApplyState::Applied`), never inferred from [`Self::applied_episodes`] — that summary is empty for a schedule apply by design, so it cannot answer \"was this imported?\". Its purpose is the honest \"already imported\" badge and the re-apply confirmation: a second apply stays *possible* (idempotent recovery of an interrupted run), but it must never look like a first one.
/// * [appliedEpisodes] - The episodes a successful **script** apply landed this job's rows in (issue #763), so the jobs list can name the import's target instead of only its date. Additive with `serde(default)`: empty for a job no apply has run for yet, and for a schedule apply (which merges onto the project's existing scenes and days and therefore has no single target episode).  **Derived at the read edge from the durable apply mappings** (issue #864), never written by the apply path: every applied scene row owns a `projection_ai_import_mapping` row whose `aggregate_kind` is `scene`, and the scene's own `episode_id` says where it landed. An apply that commits rows therefore leaves the summary resolvable **even when the client disconnected mid-run** and no handler code ever ran to completion — the property the previous best-effort column could not offer, because a cancelled handler future simply never reached its post-apply write.  Consequences of deriving instead of recording:  * the `number`/`name` labels are the persisted episode's own, i.e.   authoritative rather than the request's target. A row reconciled onto   an existing scene is attributed to **that** scene's episode, not to the   episode the request named; * the list is ordered by episode number (id as the tiebreak), so two   reads of an unchanged job agree; * empty means \"no **scene** row of this job is mapped to a projected   scene\" — NOT \"this job applied nothing\". A schedule apply is the   standing example of the difference: it does commit work (shooting days,   scene-shoot links) while naming no episode, so its list is empty by   design. An empty list is also what a job no apply has run for answers,   and what an apply cancelled before its first scene commit leaves   behind.  The derivation is display metadata: a failure to read it degrades to an empty list (the client renders its kind/date copy) and never makes the job unreachable — so an empty list can also mean \"the derivation could not be read just now\". A client therefore never treats empty as proof that no work happened, only as \"no target to name\".
/// * [applyProgress] - Live progress of an **apply run** for this (already `succeeded`) job (issue #762). Additive with `serde(default)`: `None` whenever no apply is in flight — for every job created before the field existed, for a preview nobody has applied yet, and again once a run has finished (the run clears the column, so a stale \"applying 3/57\" can never outlive its run).  Advisory, so `None` alone is **not** proof that nothing is running: every progress write (the run's first one included) is best-effort — a failed write must never abort an apply — so an active run can be invisible here until the next throttled write lands, and for a whole run if the store keeps failing. A client therefore renders `None` as \"no progress published\", never as \"idle\" (issue #762).  Its presence is what keeps the apply stream open: the job itself is terminal the whole time, because an apply is a POST against a job that already succeeded.
/// * [applyResult] - The persisted outcome of the last apply run that **finished** (issue #899). Additive with `serde(default)`.  `Some` exactly when [`Self::apply_state`] is terminal, so a client never has to distinguish \"no result yet\" from \"a result of `idle`\". A failed run carries its registered problem code here, not a prose detail — the client branches on `code` like it does for every other apply failure (ADR-031).
/// * [applyRunId] - The run this job's outcome is attributable to (issue #899), `None` before the first dispatch.  While a run is live this is its owner id; once it finished it is the run recorded next to [`Self::apply_result`], because ownership is released at the terminal transition (the slot must free up immediately) while the attribution has to survive.  A slot is single-flight per job but **not** immutable: run A can finish and run B take the slot before A's client re-subscribes. Without this field that client cannot tell \"my run's outcome\" from \"someone else's later run\", so it would report B's counters as A's result.
/// * [applyState] - Lifecycle state of this job's **apply slot** (issue #899). Additive with `serde(default)`: every pre-#899 row decodes as [`ApplyState::Idle`].  This is the field a re-entering client decides from (design D5): `idle` offers an apply, `requested`/`running` means \"attach to the live run\" (the `POST` no longer does the work — it dispatches), and `done`/`failed` means the run is over and [`Self::apply_result`] holds what it committed. Without it, a screen that was away when the run finished had no way to learn the outcome except by re-applying.
/// * [attempts] - Per-attempt failure history, newest first (issue #637).  `last_error` is overwritten by every `mark_failed`, so the reason an *earlier* attempt failed is lost. This list keeps each attempt's outcome retrievable. Populated on the single-job read (`GET /ai-import/jobs/{id}`) with the full history limit, and — since issue #822 — on the list read (`GET /ai-import/jobs`) with **the same** per-job bound, so a client derives an identical aggregate (repeated provider failures, keyed on `AiImportAttempt::code`) from either read without opening a job. A shorter list window would make the compact row undercount what the status card shows. Empty in claim contexts, and empty for a job no attempt was recorded for, so it stays additive on the wire.
/// * [blockId] - Opaque identifier for a `Block` aggregate.
/// * [cost] - Immutable per-import cost snapshot persisted at completion time (issue #675). Never recomputed when pricing changes later.
/// * [createdAt]
/// * [decisionTelemetry] - What the optional Decision Model scoring pass actually did for this job (issue #767). Additive with `serde(default)`: `None` for every job recorded before the field existed, so an older client reading a newer view — and a newer client reading an older view — still deserializes.  The reported defect was an import that produced no star ratings and no explanation: \"no decision model configured\", \"the decision client could not be built\", \"the scoring call failed\" and \"the provider answered partially\" all collapsed into the same empty space. The per-row rubric only explains the last two *after* a preview exists; this field is the job-level answer (\"did the worker use my Decision Model at all?\") that survives even when no row was ever scored.
/// * [dedupKey]
/// * [documentDigest]
/// * [documentKind]
/// * [id] - Opaque identifier for an operational AI import job.
/// * [lastError]
/// * [maxRetries]
/// * [model] - The model this job is bound to. See [`Self::provider`].
/// * [nextAttemptAt] - When a retryable `failed` job becomes claimable again (issue #637).  `None` for every other state: `pending`/`running` have no backoff, and a terminal job never retries. The column always existed; the wire view omitted it, so neither the UI nor operators could explain a stalled import (\"why is this job not running yet?\").
/// * [previewHandle]
/// * [progress] - Live extraction progress of a **running** job, when the worker already published it (issue #664). `None` for pending jobs, for freshly re-claimed retry attempts (the claim SQL resets stale progress) and — since issue #763 — for every terminal job: the queue clears the column in the same statement that lands `succeeded`/`dead_letter`/ `payload_unavailable`, so a finished job never advertises the stage it died at (the last frame is always `storing_preview`).
/// * [provider] - The provider this job is bound to, snapshotted at **enqueue** time (issue #871, D-A2b). `None` for every pre-#871 row and for an upload whose AI config could not be resolved at the API edge.  The claim predicate filters on this pair, and the predicate runs *before* `resolve_config` — which is why the snapshot is refreshed at the config-change edge and re-checked (authoritatively) after the config is resolved. A `None` pair is never breaker-filtered: the honest degradation, because there is nothing to compare a breaker against.
/// * [providerHold] - Why this job is waiting on its provider, when it is (issue #871).  `Some` while the job is **held** for a degraded `(provider, model)` pair: `retries` was deliberately not charged, no attempt row was appended, and `next_attempt_at` mirrors the breaker's probe time. A job that never reached the provider therefore never burns its retry budget.  Cleared by every other lifecycle write, except the hold-expiry write — which keeps it with `state = expired` (see [`ProviderHold`]). Additive with `serde(default)`: older clients ignore the field entirely and keep rendering `#822`'s banner from `last_error`.
/// * [retries]
/// * [sourceFileName] - The uploaded document's own file name, as the client picked it (issue #763). Additive with `serde(default)`: `None` for every job created before the field existed and for every upload that carried no name.  The value is display metadata only — it is sanitized at the API edge (`sanitize_source_file_name`: basename, no control characters, bounded) and is deliberately **not** derived from [`Self::source_handle`], which is an opaque storage coordinate and never a name.
/// * [sourceFormat]
/// * [sourceHandle]
/// * [status]
/// * [target] - The production target this job imports INTO, snapshotted at dispatch time (issue #771). `None` for every job created before the field existed (pre-#771 rows carry no target) and for any upload whose season/block read metadata could not be resolved at the API edge.  The authoritative write target stays [`Self::block_id`] — the block named by the required `X-Active-Block` header, which the apply path pins itself to (the CWE-639 guard). This field exists so the visible target and the write target can be compared after the fact: the reported defect was an import that silently landed in the *previously* active season because nothing named where it would go.
/// * [telemetry] - Content-free operational telemetry recorded for this job (issue #675). `None` until a worker or the API apply path records telemetry; additive on the wire.
/// * [updatedAt]
/// * [userId] - Opaque identifier for a user, wrapping the OIDC `sub` claim.  `UserId` references the authenticated principal without ever decoding, storing, or dereferencing identity attributes in `core`. The backend only trusts the IdP-issued `sub`; account lifecycle lives exclusively in the OIDC provider (ADR-010). Unlike the hierarchy ids, `UserId` is *not* a UUIDv7 — it is the raw string subject the IdP assigns.
@BuiltValue()
abstract class AiImportJob implements Built<AiImportJob, AiImportJobBuilder> {
  /// Whether this preview has ever been **applied** (issue #800). Additive with `serde(default)`: `false` for a job no apply has run for yet, and for every job created before the field existed.  Derived server-side from the persisted apply telemetry (`TelemetryApplyState::Applied`), never inferred from [`Self::applied_episodes`] — that summary is empty for a schedule apply by design, so it cannot answer \"was this imported?\". Its purpose is the honest \"already imported\" badge and the re-apply confirmation: a second apply stays *possible* (idempotent recovery of an interrupted run), but it must never look like a first one.
  @BuiltValueField(wireName: r'applied')
  bool? get applied;

  /// The episodes a successful **script** apply landed this job's rows in (issue #763), so the jobs list can name the import's target instead of only its date. Additive with `serde(default)`: empty for a job no apply has run for yet, and for a schedule apply (which merges onto the project's existing scenes and days and therefore has no single target episode).  **Derived at the read edge from the durable apply mappings** (issue #864), never written by the apply path: every applied scene row owns a `projection_ai_import_mapping` row whose `aggregate_kind` is `scene`, and the scene's own `episode_id` says where it landed. An apply that commits rows therefore leaves the summary resolvable **even when the client disconnected mid-run** and no handler code ever ran to completion — the property the previous best-effort column could not offer, because a cancelled handler future simply never reached its post-apply write.  Consequences of deriving instead of recording:  * the `number`/`name` labels are the persisted episode's own, i.e.   authoritative rather than the request's target. A row reconciled onto   an existing scene is attributed to **that** scene's episode, not to the   episode the request named; * the list is ordered by episode number (id as the tiebreak), so two   reads of an unchanged job agree; * empty means \"no **scene** row of this job is mapped to a projected   scene\" — NOT \"this job applied nothing\". A schedule apply is the   standing example of the difference: it does commit work (shooting days,   scene-shoot links) while naming no episode, so its list is empty by   design. An empty list is also what a job no apply has run for answers,   and what an apply cancelled before its first scene commit leaves   behind.  The derivation is display metadata: a failure to read it degrades to an empty list (the client renders its kind/date copy) and never makes the job unreachable — so an empty list can also mean \"the derivation could not be read just now\". A client therefore never treats empty as proof that no work happened, only as \"no target to name\".
  @BuiltValueField(wireName: r'applied_episodes')
  BuiltList<AppliedEpisode>? get appliedEpisodes;

  /// Live progress of an **apply run** for this (already `succeeded`) job (issue #762). Additive with `serde(default)`: `None` whenever no apply is in flight — for every job created before the field existed, for a preview nobody has applied yet, and again once a run has finished (the run clears the column, so a stale \"applying 3/57\" can never outlive its run).  Advisory, so `None` alone is **not** proof that nothing is running: every progress write (the run's first one included) is best-effort — a failed write must never abort an apply — so an active run can be invisible here until the next throttled write lands, and for a whole run if the store keeps failing. A client therefore renders `None` as \"no progress published\", never as \"idle\" (issue #762).  Its presence is what keeps the apply stream open: the job itself is terminal the whole time, because an apply is a POST against a job that already succeeded.
  @BuiltValueField(wireName: r'apply_progress')
  ApplyProgress? get applyProgress;

  /// The persisted outcome of the last apply run that **finished** (issue #899). Additive with `serde(default)`.  `Some` exactly when [`Self::apply_state`] is terminal, so a client never has to distinguish \"no result yet\" from \"a result of `idle`\". A failed run carries its registered problem code here, not a prose detail — the client branches on `code` like it does for every other apply failure (ADR-031).
  @BuiltValueField(wireName: r'apply_result')
  ApplyRunOutcome? get applyResult;

  /// The run this job's outcome is attributable to (issue #899), `None` before the first dispatch.  While a run is live this is its owner id; once it finished it is the run recorded next to [`Self::apply_result`], because ownership is released at the terminal transition (the slot must free up immediately) while the attribution has to survive.  A slot is single-flight per job but **not** immutable: run A can finish and run B take the slot before A's client re-subscribes. Without this field that client cannot tell \"my run's outcome\" from \"someone else's later run\", so it would report B's counters as A's result.
  @BuiltValueField(wireName: r'apply_run_id')
  String? get applyRunId;

  /// Lifecycle state of this job's **apply slot** (issue #899). Additive with `serde(default)`: every pre-#899 row decodes as [`ApplyState::Idle`].  This is the field a re-entering client decides from (design D5): `idle` offers an apply, `requested`/`running` means \"attach to the live run\" (the `POST` no longer does the work — it dispatches), and `done`/`failed` means the run is over and [`Self::apply_result`] holds what it committed. Without it, a screen that was away when the run finished had no way to learn the outcome except by re-applying.
  @BuiltValueField(wireName: r'apply_state')
  ApplyState? get applyState;
  // enum applyStateEnum {  idle,  requested,  running,  done,  failed,  };

  /// Per-attempt failure history, newest first (issue #637).  `last_error` is overwritten by every `mark_failed`, so the reason an *earlier* attempt failed is lost. This list keeps each attempt's outcome retrievable. Populated on the single-job read (`GET /ai-import/jobs/{id}`) with the full history limit, and — since issue #822 — on the list read (`GET /ai-import/jobs`) with **the same** per-job bound, so a client derives an identical aggregate (repeated provider failures, keyed on `AiImportAttempt::code`) from either read without opening a job. A shorter list window would make the compact row undercount what the status card shows. Empty in claim contexts, and empty for a job no attempt was recorded for, so it stays additive on the wire.
  @BuiltValueField(wireName: r'attempts')
  BuiltList<AiImportAttempt>? get attempts;

  /// Opaque identifier for a `Block` aggregate.
  @BuiltValueField(wireName: r'block_id')
  String? get blockId;

  /// Immutable per-import cost snapshot persisted at completion time (issue #675). Never recomputed when pricing changes later.
  @BuiltValueField(wireName: r'cost')
  CostBreakdown? get cost;

  @BuiltValueField(wireName: r'created_at')
  DateTime get createdAt;

  /// What the optional Decision Model scoring pass actually did for this job (issue #767). Additive with `serde(default)`: `None` for every job recorded before the field existed, so an older client reading a newer view — and a newer client reading an older view — still deserializes.  The reported defect was an import that produced no star ratings and no explanation: \"no decision model configured\", \"the decision client could not be built\", \"the scoring call failed\" and \"the provider answered partially\" all collapsed into the same empty space. The per-row rubric only explains the last two *after* a preview exists; this field is the job-level answer (\"did the worker use my Decision Model at all?\") that survives even when no row was ever scored.
  @BuiltValueField(wireName: r'decision_telemetry')
  DecisionTelemetry? get decisionTelemetry;

  @BuiltValueField(wireName: r'dedup_key')
  String get dedupKey;

  @BuiltValueField(wireName: r'document_digest')
  String get documentDigest;

  @BuiltValueField(wireName: r'document_kind')
  DocumentKind get documentKind;
  // enum documentKindEnum {  script,  schedule,  };

  /// Opaque identifier for an operational AI import job.
  @BuiltValueField(wireName: r'id')
  String get id;

  @BuiltValueField(wireName: r'last_error')
  String? get lastError;

  @BuiltValueField(wireName: r'max_retries')
  int get maxRetries;

  /// The model this job is bound to. See [`Self::provider`].
  @BuiltValueField(wireName: r'model')
  String? get model;

  /// When a retryable `failed` job becomes claimable again (issue #637).  `None` for every other state: `pending`/`running` have no backoff, and a terminal job never retries. The column always existed; the wire view omitted it, so neither the UI nor operators could explain a stalled import (\"why is this job not running yet?\").
  @BuiltValueField(wireName: r'next_attempt_at')
  DateTime? get nextAttemptAt;

  @BuiltValueField(wireName: r'preview_handle')
  String? get previewHandle;

  /// Live extraction progress of a **running** job, when the worker already published it (issue #664). `None` for pending jobs, for freshly re-claimed retry attempts (the claim SQL resets stale progress) and — since issue #763 — for every terminal job: the queue clears the column in the same statement that lands `succeeded`/`dead_letter`/ `payload_unavailable`, so a finished job never advertises the stage it died at (the last frame is always `storing_preview`).
  @BuiltValueField(wireName: r'progress')
  AiImportProgress? get progress;

  /// The provider this job is bound to, snapshotted at **enqueue** time (issue #871, D-A2b). `None` for every pre-#871 row and for an upload whose AI config could not be resolved at the API edge.  The claim predicate filters on this pair, and the predicate runs *before* `resolve_config` — which is why the snapshot is refreshed at the config-change edge and re-checked (authoritatively) after the config is resolved. A `None` pair is never breaker-filtered: the honest degradation, because there is nothing to compare a breaker against.
  @BuiltValueField(wireName: r'provider')
  LlmProvider? get provider;
  // enum providerEnum {  openai,  gemini,  openrouter,  eurouter,  scaleway,  ovhcloud,  nebius,  neuralwatt,  opencode-go,  opencode,  ollama,  };

  /// Why this job is waiting on its provider, when it is (issue #871).  `Some` while the job is **held** for a degraded `(provider, model)` pair: `retries` was deliberately not charged, no attempt row was appended, and `next_attempt_at` mirrors the breaker's probe time. A job that never reached the provider therefore never burns its retry budget.  Cleared by every other lifecycle write, except the hold-expiry write — which keeps it with `state = expired` (see [`ProviderHold`]). Additive with `serde(default)`: older clients ignore the field entirely and keep rendering `#822`'s banner from `last_error`.
  @BuiltValueField(wireName: r'provider_hold')
  ProviderHold? get providerHold;

  @BuiltValueField(wireName: r'retries')
  int get retries;

  /// The uploaded document's own file name, as the client picked it (issue #763). Additive with `serde(default)`: `None` for every job created before the field existed and for every upload that carried no name.  The value is display metadata only — it is sanitized at the API edge (`sanitize_source_file_name`: basename, no control characters, bounded) and is deliberately **not** derived from [`Self::source_handle`], which is an opaque storage coordinate and never a name.
  @BuiltValueField(wireName: r'source_file_name')
  String? get sourceFileName;

  @BuiltValueField(wireName: r'source_format')
  SourceFormat get sourceFormat;
  // enum sourceFormatEnum {  csv,  pdf,  plain_text,  };

  @BuiltValueField(wireName: r'source_handle')
  String get sourceHandle;

  @BuiltValueField(wireName: r'status')
  JobStatus get status;
  // enum statusEnum {  pending,  running,  succeeded,  failed,  dead_letter,  payload_unavailable,  };

  /// The production target this job imports INTO, snapshotted at dispatch time (issue #771). `None` for every job created before the field existed (pre-#771 rows carry no target) and for any upload whose season/block read metadata could not be resolved at the API edge.  The authoritative write target stays [`Self::block_id`] — the block named by the required `X-Active-Block` header, which the apply path pins itself to (the CWE-639 guard). This field exists so the visible target and the write target can be compared after the fact: the reported defect was an import that silently landed in the *previously* active season because nothing named where it would go.
  @BuiltValueField(wireName: r'target')
  AiImportTarget? get target;

  /// Content-free operational telemetry recorded for this job (issue #675). `None` until a worker or the API apply path records telemetry; additive on the wire.
  @BuiltValueField(wireName: r'telemetry')
  JobTelemetrySummary? get telemetry;

  @BuiltValueField(wireName: r'updated_at')
  DateTime get updatedAt;

  /// Opaque identifier for a user, wrapping the OIDC `sub` claim.  `UserId` references the authenticated principal without ever decoding, storing, or dereferencing identity attributes in `core`. The backend only trusts the IdP-issued `sub`; account lifecycle lives exclusively in the OIDC provider (ADR-010). Unlike the hierarchy ids, `UserId` is *not* a UUIDv7 — it is the raw string subject the IdP assigns.
  @BuiltValueField(wireName: r'user_id')
  String get userId;

  AiImportJob._();

  factory AiImportJob([void updates(AiImportJobBuilder b)]) = _$AiImportJob;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(AiImportJobBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<AiImportJob> get serializer => _$AiImportJobSerializer();
}

class _$AiImportJobSerializer implements PrimitiveSerializer<AiImportJob> {
  @override
  final Iterable<Type> types = const [AiImportJob, _$AiImportJob];

  @override
  final String wireName = r'AiImportJob';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    AiImportJob object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    if (object.applied != null) {
      yield r'applied';
      yield serializers.serialize(
        object.applied,
        specifiedType: const FullType(bool),
      );
    }
    if (object.appliedEpisodes != null) {
      yield r'applied_episodes';
      yield serializers.serialize(
        object.appliedEpisodes,
        specifiedType: const FullType(BuiltList, [FullType(AppliedEpisode)]),
      );
    }
    if (object.applyProgress != null) {
      yield r'apply_progress';
      yield serializers.serialize(
        object.applyProgress,
        specifiedType: const FullType.nullable(ApplyProgress),
      );
    }
    if (object.applyResult != null) {
      yield r'apply_result';
      yield serializers.serialize(
        object.applyResult,
        specifiedType: const FullType.nullable(ApplyRunOutcome),
      );
    }
    if (object.applyRunId != null) {
      yield r'apply_run_id';
      yield serializers.serialize(
        object.applyRunId,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.applyState != null) {
      yield r'apply_state';
      yield serializers.serialize(
        object.applyState,
        specifiedType: const FullType(ApplyState),
      );
    }
    if (object.attempts != null) {
      yield r'attempts';
      yield serializers.serialize(
        object.attempts,
        specifiedType: const FullType(BuiltList, [FullType(AiImportAttempt)]),
      );
    }
    if (object.blockId != null) {
      yield r'block_id';
      yield serializers.serialize(
        object.blockId,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.cost != null) {
      yield r'cost';
      yield serializers.serialize(
        object.cost,
        specifiedType: const FullType.nullable(CostBreakdown),
      );
    }
    yield r'created_at';
    yield serializers.serialize(
      object.createdAt,
      specifiedType: const FullType(DateTime),
    );
    if (object.decisionTelemetry != null) {
      yield r'decision_telemetry';
      yield serializers.serialize(
        object.decisionTelemetry,
        specifiedType: const FullType.nullable(DecisionTelemetry),
      );
    }
    yield r'dedup_key';
    yield serializers.serialize(
      object.dedupKey,
      specifiedType: const FullType(String),
    );
    yield r'document_digest';
    yield serializers.serialize(
      object.documentDigest,
      specifiedType: const FullType(String),
    );
    yield r'document_kind';
    yield serializers.serialize(
      object.documentKind,
      specifiedType: const FullType(DocumentKind),
    );
    yield r'id';
    yield serializers.serialize(
      object.id,
      specifiedType: const FullType(String),
    );
    if (object.lastError != null) {
      yield r'last_error';
      yield serializers.serialize(
        object.lastError,
        specifiedType: const FullType.nullable(String),
      );
    }
    yield r'max_retries';
    yield serializers.serialize(
      object.maxRetries,
      specifiedType: const FullType(int),
    );
    if (object.model != null) {
      yield r'model';
      yield serializers.serialize(
        object.model,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.nextAttemptAt != null) {
      yield r'next_attempt_at';
      yield serializers.serialize(
        object.nextAttemptAt,
        specifiedType: const FullType.nullable(DateTime),
      );
    }
    if (object.previewHandle != null) {
      yield r'preview_handle';
      yield serializers.serialize(
        object.previewHandle,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.progress != null) {
      yield r'progress';
      yield serializers.serialize(
        object.progress,
        specifiedType: const FullType.nullable(AiImportProgress),
      );
    }
    if (object.provider != null) {
      yield r'provider';
      yield serializers.serialize(
        object.provider,
        specifiedType: const FullType.nullable(LlmProvider),
      );
    }
    if (object.providerHold != null) {
      yield r'provider_hold';
      yield serializers.serialize(
        object.providerHold,
        specifiedType: const FullType.nullable(ProviderHold),
      );
    }
    yield r'retries';
    yield serializers.serialize(
      object.retries,
      specifiedType: const FullType(int),
    );
    if (object.sourceFileName != null) {
      yield r'source_file_name';
      yield serializers.serialize(
        object.sourceFileName,
        specifiedType: const FullType.nullable(String),
      );
    }
    yield r'source_format';
    yield serializers.serialize(
      object.sourceFormat,
      specifiedType: const FullType(SourceFormat),
    );
    yield r'source_handle';
    yield serializers.serialize(
      object.sourceHandle,
      specifiedType: const FullType(String),
    );
    yield r'status';
    yield serializers.serialize(
      object.status,
      specifiedType: const FullType(JobStatus),
    );
    if (object.target != null) {
      yield r'target';
      yield serializers.serialize(
        object.target,
        specifiedType: const FullType.nullable(AiImportTarget),
      );
    }
    if (object.telemetry != null) {
      yield r'telemetry';
      yield serializers.serialize(
        object.telemetry,
        specifiedType: const FullType.nullable(JobTelemetrySummary),
      );
    }
    yield r'updated_at';
    yield serializers.serialize(
      object.updatedAt,
      specifiedType: const FullType(DateTime),
    );
    yield r'user_id';
    yield serializers.serialize(
      object.userId,
      specifiedType: const FullType(String),
    );
  }

  @override
  Object serialize(
    Serializers serializers,
    AiImportJob object, {
    FullType specifiedType = FullType.unspecified,
  }) {
    return _serializeProperties(serializers, object,
            specifiedType: specifiedType)
        .toList();
  }

  void _deserializeProperties(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
    required List<Object?> serializedList,
    required AiImportJobBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'applied':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(bool),
          ) as bool?;
          if (valueDes == null) continue;
          result.applied = valueDes;
          break;
        case r'applied_episodes':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(AppliedEpisode)]),
          ) as BuiltList<AppliedEpisode>?;
          if (valueDes == null) continue;
          result.appliedEpisodes.replace(valueDes);
          break;
        case r'apply_progress':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(ApplyProgress),
          ) as ApplyProgress?;
          if (valueDes == null) continue;
          result.applyProgress.replace(valueDes);
          break;
        case r'apply_result':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(ApplyRunOutcome),
          ) as ApplyRunOutcome?;
          if (valueDes == null) continue;
          result.applyResult.replace(valueDes);
          break;
        case r'apply_run_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.applyRunId = valueDes;
          break;
        case r'apply_state':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(ApplyState),
          ) as ApplyState?;
          if (valueDes == null) continue;
          result.applyState = valueDes;
          break;
        case r'attempts':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(AiImportAttempt)]),
          ) as BuiltList<AiImportAttempt>?;
          if (valueDes == null) continue;
          result.attempts.replace(valueDes);
          break;
        case r'block_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.blockId = valueDes;
          break;
        case r'cost':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(CostBreakdown),
          ) as CostBreakdown?;
          if (valueDes == null) continue;
          result.cost.replace(valueDes);
          break;
        case r'created_at':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(DateTime),
          ) as DateTime;
          result.createdAt = valueDes;
          break;
        case r'decision_telemetry':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(DecisionTelemetry),
          ) as DecisionTelemetry?;
          if (valueDes == null) continue;
          result.decisionTelemetry.replace(valueDes);
          break;
        case r'dedup_key':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.dedupKey = valueDes;
          break;
        case r'document_digest':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.documentDigest = valueDes;
          break;
        case r'document_kind':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(DocumentKind),
          ) as DocumentKind;
          result.documentKind = valueDes;
          break;
        case r'id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.id = valueDes;
          break;
        case r'last_error':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.lastError = valueDes;
          break;
        case r'max_retries':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.maxRetries = valueDes;
          break;
        case r'model':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.model = valueDes;
          break;
        case r'next_attempt_at':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(DateTime),
          ) as DateTime?;
          if (valueDes == null) continue;
          result.nextAttemptAt = valueDes;
          break;
        case r'preview_handle':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.previewHandle = valueDes;
          break;
        case r'progress':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(AiImportProgress),
          ) as AiImportProgress?;
          if (valueDes == null) continue;
          result.progress.replace(valueDes);
          break;
        case r'provider':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(LlmProvider),
          ) as LlmProvider?;
          if (valueDes == null) continue;
          result.provider = valueDes;
          break;
        case r'provider_hold':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(ProviderHold),
          ) as ProviderHold?;
          if (valueDes == null) continue;
          result.providerHold.replace(valueDes);
          break;
        case r'retries':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.retries = valueDes;
          break;
        case r'source_file_name':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.sourceFileName = valueDes;
          break;
        case r'source_format':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(SourceFormat),
          ) as SourceFormat;
          result.sourceFormat = valueDes;
          break;
        case r'source_handle':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.sourceHandle = valueDes;
          break;
        case r'status':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(JobStatus),
          ) as JobStatus;
          result.status = valueDes;
          break;
        case r'target':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(AiImportTarget),
          ) as AiImportTarget?;
          if (valueDes == null) continue;
          result.target.replace(valueDes);
          break;
        case r'telemetry':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(JobTelemetrySummary),
          ) as JobTelemetrySummary?;
          if (valueDes == null) continue;
          result.telemetry.replace(valueDes);
          break;
        case r'updated_at':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(DateTime),
          ) as DateTime;
          result.updatedAt = valueDes;
          break;
        case r'user_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.userId = valueDes;
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  AiImportJob deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = AiImportJobBuilder();
    final serializedList = (serialized as Iterable<Object?>).toList();
    final unhandled = <Object?>[];
    _deserializeProperties(
      serializers,
      serialized,
      specifiedType: specifiedType,
      serializedList: serializedList,
      unhandled: unhandled,
      result: result,
    );
    return result.build();
  }
}
