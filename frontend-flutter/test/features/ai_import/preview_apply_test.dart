// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// Tier-1 + Tier-2 tests for the preview + apply features
// (`flutter-ai-import-workflow` tasks 4.3/4.4): the typed-preview
// rendering (script/schedule/merged + unknown-`kind` degraded + empty),
// the mapping-request builder (Create / Update-from-picked-DTO / skip;
// verbatim `draft_ref`s), the apply round-trip against a fake (incl. the
// ambiguous-timeout reconciliation), the episode context for fresh-job
// AND remembered-job entry (incl. the missing-context → picker-required
// path), 409/403 branches, and goldens.

import 'dart:async';

import 'package:breakdown_api/breakdown_api.dart';
import 'package:built_collection/built_collection.dart';
import 'package:drift/native.dart';
import 'package:frontend_flutter/data/cache/clock.dart';
import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fpdart/fpdart.dart';
import 'package:one_of/one_of.dart';

import 'package:frontend_flutter/app_config.dart';
import 'package:frontend_flutter/auth/auth_providers.dart';
import 'package:frontend_flutter/core/problem_error.dart';
import 'package:frontend_flutter/core/result.dart';
import 'package:frontend_flutter/data/ai_import_providers.dart';
import 'package:frontend_flutter/data/block_repository.dart';
import 'package:frontend_flutter/features/blocks/blocks_controller.dart';
import 'package:frontend_flutter/features/ai_import/import_jobs/import_target.dart';
import 'package:frontend_flutter/features/episodes/episodes_controller.dart';
import 'package:frontend_flutter/l10n/app_localizations_delegates.dart';
import 'package:frontend_flutter/l10n/generated/app_localizations.dart';
import 'package:frontend_flutter/data/ai_import_repository.dart';
import 'package:frontend_flutter/data/cache/ai_import_jobs_cache_dao.dart';
import 'package:frontend_flutter/data/cache/cache_database.dart';
import 'package:frontend_flutter/data/cache/hierarchy_cache_dao.dart';
import 'package:frontend_flutter/data/cache/cache_generation.dart';
import 'package:frontend_flutter/data/cache/seasons_cache_providers.dart';
import 'package:frontend_flutter/data/episode_repository.dart';
import 'package:frontend_flutter/domain/reconciliation/reconciliation_scheduler.dart';
import 'package:frontend_flutter/features/ai_import/import_jobs/apply_controller.dart';
import 'package:frontend_flutter/features/ai_import/import_jobs/job_status_controller.dart';
import 'package:frontend_flutter/features/ai_import/import_jobs/preview_screen.dart';
import 'package:frontend_flutter/features/ai_import/import_jobs/script_block_scope.dart';
import 'package:frontend_flutter/features/scenes/scenes_controller.dart';

// --- Fixtures ---------------------------------------------------------------

const devAuthConfig = AppConfig(
  flavor: Flavor.dev,
  apiBase: 'http://10.0.2.2:3000',
  oidcIss: '',
  devAuthSub: 'dev-user',
  oidcAudience: '',
  oidcClientId: '',
  oidcRedirectUri: '',
  devIdpInsecure: '',
  appVersion: '1.0.0+1',
  defaultProjectId: 'series-1',
);

/// The configured naming fixture the naming line renders (issue #608).
///
/// [decisionModel] defaults to a CONFIGURED Decision Model slot (issue #722) so
/// the preview header's "no Decision Model configured" warning (issue #760)
/// stays out of every test that is not about it; `decisionModel: null`
/// exercises that warning.
AiConfigView _namingConfig({
  String model = 'assistant-model-1',
  String? decisionModel = 'decision-model-1',
  LlmProvider? decisionProvider = LlmProvider.openai,
}) => AiConfigView(
  (b) => b
    ..id = 'config-1'
    ..userId = 'dev-user'
    ..assistantModel = model
    ..provider = LlmProvider.openai
    ..vaultKeyId = 'vk-1'
    ..prompts.replace(BuiltMap<String, String>())
    ..promptKinds.replace(BuiltList<DocumentKind>())
    ..revoked = false
    ..version = 1
    // The optional Decision Model slot (issue #722, additive): both fields
    // null = no Decision Model configured.
    ..decisionModel = decisionModel
    ..decisionProvider = decisionProvider,
);

DraftScene _draft(
  String ref, {
  int? number,
  List<DraftOutfit> pieces = const [],
  DraftEpisode? episode,
  double? sceneScore,
  double? synopsisScore,
  DraftShootingDay? shootingDay,
  DecisionRubric? scoring,
}) => DraftScene((b) {
  b
    ..draftRef = ref
    ..sceneNumber = number
    ..summary = 'Scene $ref'
    ..characters.replace(const <DraftCharacter>[])
    ..outfits.replace(pieces);
  // A complex built_value field is set through its builder; an absent
  // marker stays UNSET (null on the wire — the single-episode flow).
  if (episode != null) b.episode.replace(episode);
  // Decision Model scores (issue #723): absent = unscored (no decision
  // model configured / failed pass) — renders no stars, never fabricated.
  if (sceneScore != null) b.sceneScore = sceneScore;
  if (synopsisScore != null) b.synopsisScore = synopsisScore;
  if (shootingDay != null) b.shootingDay.replace(shootingDay);
  // The structured rubric (issue #767): a row whose own scoring request failed
  // carries `scoringFailed` here — the per-row signal the preview renders.
  if (scoring != null) b.scoring.replace(scoring);
});

/// The `Ep.:` marker metadata a draft row carries (issue #581).
DraftEpisode _episodeMeta(int? number, String? title) => DraftEpisode(
  (b) => b
    ..number = number
    ..title = title,
);

EpisodeView _cachedEpisode(String id, {int number = 2}) => EpisodeView(
  (b) => b
    ..id = id
    ..blockId = 'block-1'
    ..number = number
    ..projectId = 'series-1'
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = 1,
);

DraftOutfit _piece(String character, String description, {String? quote}) =>
    DraftOutfit(
      (b) => b
        ..characterName = character
        ..name = description
        ..notes = description
        ..notes = description
        ..sourceQuote = quote ?? 'trägt $description',
    );

SceneView _scene(String id, {int version = 1, int? number}) => SceneView(
  (b) => b
    ..id = id
    ..episodeId = 'ep-1'
    ..assignedCharacters.replace(const <String>[])
    ..isScheduleSet = false
    ..sceneNumber = number
    ..shootingDayIds.replace(const <String>[])
    ..summary = 'Existing $id'
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = version,
);

ShootingScheduleRow _scheduleRow(String ref) => ShootingScheduleRow(
  (b) => b
    ..rowRef = ref
    ..sceneNumber = 12
    ..order = 1,
);

/// Wraps script draft rows into the typed preview payload's `OneOf` variant 3.
/// (The oneOf nesting is deep enough that inlining it per test hurts readability.)
AiPreviewPayload _scriptPayloadWith(
  List<DraftScene> scenes, {
  List<Uncertainty> uncertainties = const [],
}) => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf(
            (b) => b
              ..kind = AiPreviewPayloadOneOfKindEnum.script
              ..data.replace(
                ScriptContext(
                  (b) => b
                    ..title = 'Pilot'
                    ..scenes.replace(scenes)
                    ..uncertainties.replace(uncertainties),
                ),
              ),
          ),
        ),
);

/// A script payload carrying the server-derived reconciliation counters
/// (issue #758): the document stated [detected] scenes, the model produced
/// [extracted] rows, [synthesized] rows were rebuilt from document metadata.
AiPreviewPayload _reconciledScriptPayload({
  required int detected,
  required int extracted,
  required int synthesized,
}) => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf(
            (b) => b
              ..kind = AiPreviewPayloadOneOfKindEnum.script
              ..data.replace(
                ScriptContext(
                  (b) => b
                    ..title = 'Erlösung'
                    ..scenes.replace([
                      for (var i = 0; i < detected; i++) _draft('draft-$i'),
                    ])
                    ..uncertainties.replace(BuiltList<Uncertainty>())
                    ..scenesDetected = detected
                    ..scenesExtracted = extracted
                    ..scenesSynthesized = synthesized,
                ),
              ),
          ),
        ),
);

/// The script payload. [blockNumber] is the block the DOCUMENT states (issue
/// #827) — `null` keeps the pre-#827 shape (the header named no block).
AiPreviewPayload _scriptPayload({int? blockNumber}) => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf(
            (b) => b
              ..kind = AiPreviewPayloadOneOfKindEnum.script
              ..data.replace(
                ScriptContext(
                  (b) => b
                    ..title = 'Pilot'
                    ..blockNumber = blockNumber
                    ..scenes.replace([_draft('draft-1'), _draft('draft-2')])
                    ..uncertainties.replace([
                      Uncertainty(
                        (u) => u
                          ..field = 'location'
                          ..note = 'Unknown stage'
                          ..sceneIndex = 1,
                      ),
                    ]),
                ),
              ),
          ),
        ),
);

AiPreviewPayload _mergedPayload() => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf2(
            (b) => b
              ..kind = AiPreviewPayloadOneOf2KindEnum.merged
              ..data.replace(
                MergedPreview(
                  (b) => b
                    ..scenes.replace([
                      MergedScene(
                        (m) => m
                          ..scene.replace(_scene('sc-1', number: 12))
                          ..scheduleRows.replace([_scheduleRow('row-1')]),
                      ),
                    ])
                    ..unmatchedScheduleRows.replace([_scheduleRow('row-x')])
                    ..unmatchedScriptScenes.replace(
                      BuiltList(const <SceneView>[]),
                    ),
                ),
              ),
          ),
        ),
);

AiPreviewPayload _preMergePayload() => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf1(
            (b) => b
              ..kind = AiPreviewPayloadOneOf1KindEnum.schedule
              ..data.replace(
                ShootingSchedule(
                  (b) => b..rows.replace([_scheduleRow('row-1')]),
                ),
              ),
          ),
        ),
);

AiImportPreviewResponse _previewResponse(AiPreviewPayload payload) =>
    AiImportPreviewResponse(
      (b) => b
        ..jobId = 'job-1'
        ..documentKind = DocumentKind.schedule
        ..status = JobStatus.succeeded
        ..preview.replace(payload),
    );

// --- Cast legend + shot suffix fixtures (issue #969) -------------------------

/// One `"ROLLEN"` legend entry (`code → character name (+ modifier)`).
ScheduleLegendEntry _legendEntry(
  String code,
  String name, {
  ScheduleRoleModifier? modifier,
}) => ScheduleLegendEntry(
  (b) => b
    ..code = code
    ..characterName = name
    ..modifier = modifier,
);

/// One resolved cast member of a schedule row.
ScheduleCastMember _castMember(
  String code,
  String name, {
  ScheduleRoleModifier? modifier,
}) => ScheduleCastMember(
  (b) => b
    ..code = code
    ..characterName = name
    ..modifier = modifier,
);

/// A schedule row carrying the additive cast metadata of #960 (issue #969):
/// the codes that RESOLVED against the legend and the pick-up/insert suffix.
ShootingScheduleRow _castScheduleRow(
  String ref, {
  int? sceneNumber,
  String? shotSuffix,
  List<ScheduleCastMember> castRefs = const <ScheduleCastMember>[],
}) => ShootingScheduleRow((b) {
  b
    ..rowRef = ref
    ..sceneNumber = sceneNumber ?? 37
    ..order = 1;
  if (shotSuffix != null) b.shotSuffix = shotSuffix;
  if (castRefs.isNotEmpty) b.castRefs.replace(castRefs);
});

/// The legend the #960 fixture document carries: numeric codes, one entry per
/// production role, modifiers in the extraction's own vocabulary.
BuiltMap<String, ScheduleLegendEntry> _castLegend() {
  final entries = [
    _legendEntry(
      '1040',
      'Rafael Schmitz',
      modifier: ScheduleRoleModifier.voiceOnly,
    ),
    _legendEntry('2', 'Ben Ahlbeck'),
    _legendEntry('150', 'Zoe', modifier: ScheduleRoleModifier.dummy),
    _legendEntry(
      '33',
      'Physiotherapeutin',
      modifier: ScheduleRoleModifier.extraOt,
    ),
  ];
  return BuiltMap<String, ScheduleLegendEntry>({
    for (final entry in entries) entry.code: entry,
  });
}

/// A pre-merge SCHEDULE payload with the `ROLLEN` legend and resolved cast
/// (issue #969). `legend`/`rows` are overridable so the absent-field cases of a
/// pre-`[P4]` stored preview stay expressible.
AiPreviewPayload _legendSchedulePayload({
  BuiltMap<String, ScheduleLegendEntry>? legend,
  List<ShootingScheduleRow>? rows,
}) => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf1(
            (b) => b
              ..kind = AiPreviewPayloadOneOf1KindEnum.schedule
              ..data.replace(
                ShootingSchedule(
                  (b) => b
                    ..castLegend =
                        (legend ?? BuiltMap<String, ScheduleLegendEntry>())
                            .toBuilder()
                    ..rows.replace(
                      rows ??
                          [
                            _castScheduleRow(
                              '300.37',
                              castRefs: [
                                _castMember('2', 'Ben Ahlbeck'),
                                _castMember(
                                  '150',
                                  'Zoe',
                                  modifier: ScheduleRoleModifier.dummy,
                                ),
                              ],
                            ),
                            _castScheduleRow(
                              '300.37N',
                              shotSuffix: 'N',
                              castRefs: [_castMember('2', 'Ben Ahlbeck')],
                            ),
                            _castScheduleRow('300.38'),
                          ],
                    ),
                ),
              ),
          ),
        ),
);

/// A MERGED payload in which both `300.37` and `300.37N` land on Scene 37
/// (#960 acceptance) — the double-row case the review must make readable.
AiPreviewPayload _mergedCastPayload() => AiPreviewPayload(
  (b) => b
    ..oneOf =
        OneOf.fromValue3<
          AiPreviewPayloadOneOf,
          AiPreviewPayloadOneOf1,
          AiPreviewPayloadOneOf2
        >(
          value: AiPreviewPayloadOneOf2(
            (b) => b
              ..kind = AiPreviewPayloadOneOf2KindEnum.merged
              ..data.replace(
                MergedPreview(
                  (b) => b
                    ..scenes.replace([
                      MergedScene(
                        (m) => m
                          ..scene.replace(_scene('sc-37', number: 37))
                          ..scheduleRows.replace([
                            _castScheduleRow(
                              '300.37',
                              castRefs: [
                                _castMember('2', 'Ben Ahlbeck'),
                                _castMember(
                                  '150',
                                  'Zoe',
                                  modifier: ScheduleRoleModifier.dummy,
                                ),
                              ],
                            ),
                            _castScheduleRow(
                              '300.37N',
                              shotSuffix: 'N',
                              castRefs: [
                                _castMember(
                                  '1040',
                                  'Rafael Schmitz',
                                  modifier: ScheduleRoleModifier.voiceOnly,
                                ),
                              ],
                            ),
                          ]),
                      ),
                    ])
                    ..unmatchedScheduleRows.replace(
                      const <ShootingScheduleRow>[],
                    )
                    ..unmatchedScriptScenes.replace(
                      BuiltList(const <SceneView>[]),
                    ),
                ),
              ),
          ),
        ),
);

/// Block-write fake for the silent target adoption (issue #829 follow-up).
///
/// The card CREATES the script's block when the target season does not have it,
/// so the preview's tests need the write path offline. `createResult` is what
/// that silent create answers; `createCalls`/`lastCreateRequest` are the proof
/// that the adoption asked for the number the script states.
class _FakePreviewBlockRepository extends BlockRepository {
  _FakePreviewBlockRepository(super.api, super.cache);

  Result<IdVersionResponse>? createResult;
  int createCalls = 0;
  CreateBlockRequest? lastCreateRequest;

  @override
  Future<Result<IdVersionResponse>> create(CreateBlockRequest request) async {
    createCalls++;
    lastCreateRequest = request;
    return createResult ??
        const Left<ProblemError, IdVersionResponse>(
          ProblemError(code: 'block.number-already-exists'),
        );
  }
}

/// Episode-repository fake for the card's one-tap episode provisioning
/// (beta.59 report): the reviewer's preview names episodes the target block
/// does not have yet, so "Episoden jetzt anlegen" creates them through this
/// seam. `listBySeries` answers no rows (nothing exists), `create` records the
/// numbers it was asked for.
class _FakeEpisodes extends EpisodeRepository {
  _FakeEpisodes(super.api, super.cache);

  final List<int> createdNumbers = [];

  /// A number that already exists in the job's block (the adopt branch).
  EpisodeView? existingInBlock;

  /// The load-time auto-creation's realistic failure (offline, a rejected
  /// create): the group stays on its create target and the card has to explain
  /// what is missing (beta.59 report).
  bool failCreate = false;

  @override
  Future<Result<List<EpisodeView>>> listBySeries(
    String projectId, {
    Clock clock = Clock.system,
    CacheWriteFence? fence,
  }) async => Right(<EpisodeView>[?existingInBlock]);

  @override
  Future<Result<IdVersionResponse>> create(CreateEpisodeRequest request) async {
    if (failCreate) return const Left(ProblemError(code: 'transport.timeout'));
    createdNumbers.add(request.number);
    return Right(
      IdVersionResponse(
        (b) => b
          ..id = 'ep-${request.number}'
          ..version = 1,
      ),
    );
  }
}

/// Repository fake with scripted, QUEUED apply outcomes (the
/// reconciliation round-trip driver).
class FakeAiImportRepository extends AiImportRepository {
  FakeAiImportRepository(super.api, super.cache);

  final List<Result<ApplyImportSummary>> applyQueue = [];
  final List<ApplyAiImportRequest> applyRequests = [];
  Result<AiImportJob>? jobResult;

  /// The beta.59 report: an exception on the dispatch path used to be swallowed
  /// by the button's async callback (both `setState`s land before the next
  /// frame), leaving an ENABLED button that provably did nothing. Throwing here
  /// is how that regression is pinned.
  bool throwOnApply = false;

  ApplyAiImportRequest? lastRequest;

  /// Every `(jobId, blockId)` the preview's target card attached — the actions
  /// are driven through widget taps, so the call is the assertion.
  final List<(String, String)> attachCalls = [];

  @override
  Future<Result<AiImportJob>> attachTarget(
    String jobId, {
    required String blockId,
    Clock clock = Clock.system,
  }) async {
    attachCalls.add((jobId, blockId));
    return getJobAndCache(jobId, clock: clock);
  }

  @override
  Future<Result<ApplyRunAccepted>> apply(
    String jobId,
    ApplyAiImportRequest request,
  ) async {
    if (throwOnApply) {
      throw StateError('dispatch exploded before the request left');
    }
    applyRequests.add(request);
    lastRequest = request;
    if (applyQueue.isNotEmpty && applyQueue.first.isLeft()) {
      return Left(applyQueue.removeAt(0).getLeft().toNullable()!);
    }
    return Right(_acceptedRun());
  }

  /// Issue #899: the `POST` dispatches now, so the fake answers the descriptor
  /// and hands the scripted outcome over through [awaitRunOutcome].
  ApplyRunAccepted _acceptedRun() => ApplyRunAccepted(
    (b) => b
      ..runId = 'run-1'
      ..stage = ApplyStage.applying
      ..startedAt = DateTime.utc(2026, 11, 2, 10)
      ..applyState = ApplyState.requested,
  );

  /// The scripted OUTCOME (issue #899): `apply` reports dispatch failures, this
  /// reports what the run left behind. Only a queued `Right` is an outcome — a
  /// queued `Left` is the next dispatch's refusal, so it stays queued.
  @override
  Future<ApplyReconciliation?> awaitRunOutcome(
    String jobId, {
    String? expectedRunId,
    Future<ProblemError?> Function()? gate,
  }) async {
    final index = applyQueue.indexWhere((event) => event.isRight());
    if (index < 0) return null;
    return ApplySucceeded(applyQueue.removeAt(index).getRight().toNullable()!);
  }

  @override
  Future<Result<AiImportJob>> getJobAndCache(
    String id, {
    Clock clock = Clock.system,
  }) async {
    final job = jobResult;
    if (job != null) {
      final view = job.getRight().toNullable();
      if (view != null) {
        await cache.upsertAll([view], clock.now());
        return Right(view);
      }
    }
    return Left(const ProblemError(code: 'ai-import.not-found'));
  }
}

/// One season block as the list route would return it (issue #829 picker).
BlockView blockView({
  required String id,
  required String seasonId,
  required int number,
}) => BlockView(
  (b) => b
    ..id = id
    ..seasonId = seasonId
    ..projectId = 'project-1'
    ..number = number
    ..version = 1
    ..updatedAt = DateTime.utc(2026, 1, 1),
);

/// One season row — the shared create-block form pre-fills its ids from it.
SeasonView seasonView(String id, {int number = 2}) => SeasonView(
  (b) => b
    ..id = id
    ..number = number
    ..projectId = 'project-1'
    ..title = 'Season'
    ..archived = false
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = 1,
);

AiImportJob _succeededJob(
  String id, {
  DecisionTelemetry? decisionTelemetry,
  JobTelemetrySummary? telemetry,

  /// The import TARGET's block number (issue #771) — `null` keeps a job that
  /// recorded no target at all.
  int? targetBlockNumber,

  /// The target SEASON (issue #829): a block-less upload carries its season
  /// while `blockNumber` stays null until the block is attached. When set with
  /// no [targetBlockNumber] the job is exactly that state.
  String? targetSeasonId,

  /// Whether an apply already recorded rows (issue #829) — freezes the target.
  bool applied = false,
}) => AiImportJob((b) {
  b
    ..id = id
    ..userId = 'dev-user'
    ..status = JobStatus.succeeded
    ..documentKind = DocumentKind.schedule
    ..sourceFormat = SourceFormat.csv
    ..dedupKey = 'dedup-$id'
    ..documentDigest = 'digest-$id'
    ..sourceHandle = 'handle-$id'
    ..retries = 0
    ..maxRetries = 3
    // Issue #899: a confirmed-free apply slot. `null` means "unknown", and the
    // reconciliation refuses to re-dispatch from an unknown slot (review of
    // #899) — so the fixture states the fact instead of leaving it absent.
    ..applyState = ApplyState.idle
    ..createdAt = DateTime.utc(2026, 1, 1)
    ..updatedAt = DateTime.utc(2026, 1, 1);
  // The job-level Decision Model outcome (issue #767) is absent unless a test
  // records one — an old job carries no outcome and renders no line.
  if (decisionTelemetry != null) b.decisionTelemetry.replace(decisionTelemetry);
  // The content-free operational telemetry (issue #831): the provider/model the
  // preview header names as USED. Absent for a pre-#609 job, which then names
  // no used pair at all.
  if (telemetry != null) b.telemetry.replace(telemetry);
  if (targetBlockNumber != null || targetSeasonId != null) {
    b.target.replace(
      AiImportTarget(
        (t) => t
          ..seasonId = targetSeasonId ?? 'season-1'
          ..seasonNumber = 1
          ..blockNumber = targetBlockNumber,
      ),
    );
  }
  if (applied) b.applied = true;
});

/// The `JobTelemetrySummary` identity pair (issue #831) — the SAME pair the job
/// status screen renders as chips, and the one the preview header names as
/// USED.
JobTelemetrySummary _jobTelemetry({
  LlmProvider provider = LlmProvider.eurouter,
  String model = 'mistral-large-3',
}) => JobTelemetrySummary(
  (b) => b
    ..cachedTokensIn = 0
    ..chunkCount = 1
    ..energyMillijoules = 0
    ..latencyTotalMs = 0
    ..tokensIn = 0
    ..tokensOut = 0
    ..model = model
    ..provider = provider,
);

/// The `409 ai-import.apply-in-flight` refusal as the server emits it since
/// issue #805: the owning run's published age and the server's own window ride
/// in the problem's S1 extensions, so the client can classify the block.
ProblemError _applyInFlight({
  required int ageSeconds,
  required int staleAfterSeconds,
}) => ProblemError(
  code: 'ai-import.apply-in-flight',
  status: 409,
  extensions: <String, dynamic>{
    'apply_run_age_seconds': ageSeconds,
    'stale_after_seconds': staleAfterSeconds,
  },
);

ApplyImportSummary _outcome({
  int appliedCount = 2,
  int createdDays = 1,
  int plannedSceneShoots = 3,
  int createdCharacters = 0,
  int createdPieces = 0,
  int createdOutfits = 0,
  // issue #581 backend: episodes a NEW draft-episode group created. The
  // single-episode fixtures of this suite exercise no group targets, so the
  // fixture pins the empty case explicitly.
  int createdEpisodes = 0,
  List<UnappliedOutfit> unappliedOutfits = const [],
}) => ApplyImportSummary(
  (b) => b
    ..appliedCount = appliedCount
    ..createdDays = createdDays
    ..plannedSceneShoots = plannedSceneShoots
    ..createdCharacters = createdCharacters
    ..createdPieces = createdPieces
    ..createdOutfits = createdOutfits
    ..createdEpisodes = createdEpisodes
    ..unappliedOutfits.addAll(unappliedOutfits),
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('AiApplyState — mapping-request builder (task 4.3)', () {
    test('all-Create is accept_as_is with edit_distance 0', () {
      final state = AiApplyState(
        rows: const [
          PreviewRow(draftRef: 'd1', label: 'A'),
          PreviewRow(draftRef: 'd2', label: 'B'),
        ],
      );
      expect(state.acceptAsIs, isTrue);
      expect(state.editDistance, 0);
      final mappings = state.buildMappings();
      expect(mappings, hasLength(2));
      // The draft_ref is VERBATIM.
      expect(mappings.map((m) => m.draftRef), ['d1', 'd2']);
      // Create serializes as the bare "Create" string.
      // Create serializes as the bare "Create" string variant.
      expect(mappings.first.decision.oneOf.value, 'Create');
      expect(mappings.first.draftRef, 'd1');
    });

    // Tasks 2.x/7.4 (`ai-import` — pieces are decided independently of the
    // scene row): only REJECTIONS travel. An absent ordinal reads as accepted
    // server-side, so an untouched row's request stays byte-identical to a
    // pre-piece client's.
    test('an accepted piece sends NO decision; a rejected one sends its '
        'ordinal with accepted=false', () {
      final state = AiApplyState(
        rows: [
          const PreviewRow(
            draftRef: 'd1',
            label: 'A',
            outfits: [
              PreviewOutfit(
                ordinal: 0,
                characterName: 'Renee',
                name: 'Blue linen dress',
                sourceQuote: 'trägt das blaue Leinenkleid',
              ),
              PreviewOutfit(
                ordinal: 1,
                characterName: 'Renee',
                name: 'Leather coat',
                sourceQuote: 'greift zum Ledermantel',
              ),
            ],
          ),
        ],
      );
      expect(
        state.buildMappings().single.outfitDecisions,
        isNull,
        reason: 'default-accepted rows are not noise on the wire',
      );

      final vetoed = AiApplyState(
        rows: [state.rows.single.withOutfitDecision(1, false)],
      );
      final rejected = vetoed.buildMappings();
      final decisions = rejected.single.outfitDecisions!;
      expect(decisions, hasLength(1));
      expect(decisions.single.ordinal, 1);
      expect(decisions.single.accepted, isFalse);
    });

    test('a rejected piece is an EDIT: accept_as_is must not be claimed '
        'over a row whose extraction the reviewer vetoed', () {
      const rows = [
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          outfits: [
            PreviewOutfit(
              ordinal: 0,
              characterName: 'Renee',
              name: 'Blue linen dress',
              sourceQuote: 'q',
            ),
          ],
        ),
      ];
      expect(AiApplyState(rows: rows).acceptAsIs, isTrue);
      expect(AiApplyState(rows: rows).editDistance, 0);

      final vetoed = AiApplyState(
        rows: [rows.single.withOutfitDecision(0, false)],
      );
      expect(vetoed.editDistance, 1);
      expect(vetoed.acceptAsIs, isFalse);
    });

    test('an unknown piece ordinal is ignored, never fabricating a row the '
        'payload does not carry', () {
      const row = PreviewRow(
        draftRef: 'd1',
        label: 'A',
        outfits: [
          PreviewOutfit(
            ordinal: 0,
            characterName: 'Renee',
            name: 'Blue linen dress',
            sourceQuote: 'q',
          ),
        ],
      );
      expect(row.withOutfitDecision(7, false).outfits.single.accepted, isTrue);
    });

    test('Update carries the picked aggregate id + version; skip is '
        'EXCLUDED from the mappings', () {
      final state = AiApplyState(
        rows: [
          const PreviewRow(draftRef: 'd1', label: 'A'),
          const PreviewRow(
            draftRef: 'd2',
            label: 'B',
          ).withDecision(const UpdateDecision(aggregateId: 'sc-9', version: 4)),
          const PreviewRow(
            draftRef: 'd3',
            label: 'C',
          ).withDecision(const SkipDecision()),
        ],
      );
      expect(state.acceptAsIs, isFalse);
      expect(state.editDistance, 2, reason: 'update + skip are user edits');
      final mappings = state.buildMappings();
      expect(mappings, hasLength(2), reason: 'the skipped row is excluded');
      // The Update variant carries the externally-tagged decision with
      // the picked aggregate id + version.
      final updateVariant =
          mappings.last.decision.oneOf.value as ApplyMappingDecisionOneOf;
      expect(updateVariant.decisionUpdate.aggregateId, 'sc-9');
      expect(updateVariant.decisionUpdate.version, 4);
    });
  });

  group('AiApplyState — draft-episode groups (issue #581)', () {
    test(
      'group ref derivation mirrors the backend group_key byte-for-byte',
      () {
        // The backend derives `ep:<n>` / `ep-t:<trimmed title>`; a ref the
        // backend does not derive would 422 the whole apply.
        expect(draftEpisodeGroupRef(_episodeMeta(3, 'Titel')), 'ep:3');
        expect(
          draftEpisodeGroupRef(_episodeMeta(null, '  Sommer ')),
          'ep-t:Sommer',
        );
        expect(draftEpisodeGroupRef(_episodeMeta(null, '   ')), isNull);
        expect(draftEpisodeGroupRef(_episodeMeta(null, null)), isNull);
        // The number wins over the title.
        expect(draftEpisodeGroupRef(_episodeMeta(7, 'Titel')), 'ep:7');
      },
    );

    test('groupRefs are first-appearance ordered and deduplicated; rows '
        'without metadata never produce a ref', () {
      final state = AiApplyState(
        rows: [
          const PreviewRow(draftRef: 'd1', label: 'A'),
          PreviewRow(
            draftRef: 'd2',
            label: 'B',
            episode: _episodeMeta(3, 'Titel'),
          ),
          PreviewRow(
            draftRef: 'd3',
            label: 'C',
            episode: _episodeMeta(3, 'Anders'),
          ),
          PreviewRow(
            draftRef: 'd4',
            label: 'D',
            episode: _episodeMeta(5, null),
          ),
          const PreviewRow(draftRef: 'd5', label: 'E'),
        ],
      );
      expect(state.groupRefs, ['ep:3', 'ep:5']);
      expect(state.episodeOfGroup('ep:3')!.title, 'Titel');
      expect(state.episodeOfGroup('ep:missing'), isNull);
    });

    test('targetFor defaults to create-new pre-filled from the heading; an '
        'explicit pick wins', () {
      final state = AiApplyState(
        rows: [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(3, 'Titel'),
          ),
        ],
      );
      final defaultTarget = state.targetFor('ep:3');
      expect(defaultTarget, isA<CreateEpisodeGroupTarget>());
      final create = defaultTarget as CreateEpisodeGroupTarget;
      expect(create.number, 3);
      expect(create.name, 'Titel');

      final picked = AiApplyState(
        rows: state.rows,
        groupTargets: const {
          'ep:3': ExistingEpisodeGroupTarget(episodeId: 'ep-9'),
        },
      );
      expect(picked.targetFor('ep:3'), isA<ExistingEpisodeGroupTarget>());
    });

    test('the episode-side blocker splits into creatable and incomplete groups '
        '(beta.59 report: the card must NAME what keeps apply disabled)', () {
      final state = AiApplyState(
        rows: [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(292, 'Auftakt'),
          ),
          PreviewRow(
            draftRef: 'd2',
            label: 'B',
            episode: _episodeMeta(null, 'Sommer'),
          ),
          PreviewRow(
            draftRef: 'd3',
            label: 'C',
            episode: _episodeMeta(3, 'Titel'),
          ),
          const PreviewRow(draftRef: 'd4', label: 'D'),
        ],
        groupTargets: const {
          'ep:3': ExistingEpisodeGroupTarget(episodeId: 'ep-9'),
        },
      );

      // Every group is create-new except the picked one → apply stays locked.
      expect(state.hasResolvedGroupTargets, isFalse);
      // …and the card can name both halves of the reason:
      expect(state.creatableGroupRefs, [
        'ep:292',
      ], reason: 'a number is all one tap needs');
      expect(state.creatableGroupNumbers, [292]);
      expect(
        state.incompleteGroupRefs,
        ['ep-t:Sommer'],
        reason: 'without a number nothing can be created — the editor owns it',
      );

      // Once every group resolves, both lists are empty (the notice disappears).
      final resolved = AiApplyState(
        rows: state.rows,
        groupTargets: const {
          'ep:292': ExistingEpisodeGroupTarget(episodeId: 'ep-292'),
          'ep-t:Sommer': ExistingEpisodeGroupTarget(episodeId: 'ep-7'),
          'ep:3': ExistingEpisodeGroupTarget(episodeId: 'ep-9'),
        },
      );
      expect(resolved.hasResolvedGroupTargets, isTrue);
      expect(resolved.creatableGroupRefs, isEmpty);
      expect(resolved.incompleteGroupRefs, isEmpty);
    });

    test('a group-target deviation is an edit: accept_as_is stays honest', () {
      final rows = [
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          episode: _episodeMeta(3, 'Titel'),
        ),
      ];
      expect(AiApplyState(rows: rows).editDistance, 0);
      expect(AiApplyState(rows: rows).acceptAsIs, isTrue);

      // Switching to an existing episode is an edit.
      final switched = AiApplyState(
        rows: rows,
        groupTargets: const {
          'ep:3': ExistingEpisodeGroupTarget(episodeId: 'ep-9'),
        },
      );
      expect(switched.editDistance, 1);
      expect(switched.acceptAsIs, isFalse);

      // Editing the pre-filled number is an edit, too.
      final renumbered = AiApplyState(
        rows: rows,
        groupTargets: const {
          'ep:3': CreateEpisodeGroupTarget(number: 4, name: 'Titel'),
        },
      );
      expect(renumbered.editDistance, 1);

      // Re-entering the EXACT heading values is not an edit.
      final same = AiApplyState(
        rows: rows,
        groupTargets: const {
          'ep:3': CreateEpisodeGroupTarget(number: 3, name: 'Titel'),
        },
      );
      expect(same.editDistance, 0);
    });

    test('apply gates: a create target without its wire-required number and '
        'two groups on one number keep the dispatch disabled', () {
      final titleOnly = PreviewRow(
        draftRef: 'd1',
        label: 'A',
        episode: _episodeMeta(null, 'Sommer'),
      );
      final incomplete = AiApplyState(
        rows: [titleOnly],
        context: const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
      );
      expect(incomplete.hasCompleteGroupTargets, isFalse);

      final numbered = AiApplyState(
        rows: [titleOnly],
        context: const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
        groupTargets: const {
          'ep-t:Sommer': CreateEpisodeGroupTarget(number: 7, name: 'Sommer'),
        },
      );
      expect(numbered.hasCompleteGroupTargets, isTrue);

      // Two groups creating the same number mirror the backend 422
      // client-side — caught before the wire.
      final twoGroups = [
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          episode: _episodeMeta(3, 'Titel'),
        ),
        PreviewRow(
          draftRef: 'd2',
          label: 'B',
          episode: _episodeMeta(null, 'Sommer'),
        ),
      ];
      final colliding = AiApplyState(
        rows: twoGroups,
        context: const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
        groupTargets: const {
          'ep-t:Sommer': CreateEpisodeGroupTarget(number: 3, name: 'Sommer'),
        },
      );
      expect(colliding.hasDuplicateCreateNumbers, isTrue);
    });

    test('buildEpisodeGroups: existing sends kind existing + episode_id; '
        'create sends kind create + number; no metadata → empty '
        '(single-episode flow)', () {
      final grouped = AiApplyState(
        rows: [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(3, 'Titel'),
          ),
          const PreviewRow(draftRef: 'd2', label: 'B'),
        ],
        groupTargets: const {
          'ep:3': ExistingEpisodeGroupTarget(episodeId: 'ep-9'),
        },
      );
      final groups = grouped.buildEpisodeGroups();
      expect(groups, hasLength(1));
      expect(groups.single.episodeRef, 'ep:3');
      final existing = groups.single.target.oneOf.value as EpisodeTargetOneOf;
      expect(existing.episodeId, 'ep-9');
      expect(existing.kind, EpisodeTargetOneOfKindEnum.existing);

      // A title-only group with a reviewer-entered number.
      final created = AiApplyState(
        rows: [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(null, 'Sommer'),
          ),
        ],
        groupTargets: const {
          'ep-t:Sommer': CreateEpisodeGroupTarget(number: 7, name: 'Sommer'),
        },
      );
      final createGroups = created.buildEpisodeGroups();
      final create =
          createGroups.single.target.oneOf.value as EpisodeTargetOneOf1;
      expect(create.number, 7);
      expect(create.name, 'Sommer');
      expect(create.kind, EpisodeTargetOneOf1KindEnum.create);

      // No metadata anywhere → empty list → the apply request leaves
      // episode_groups ABSENT (byte-identical single-episode flow).
      const flat = AiApplyState(
        rows: [PreviewRow(draftRef: 'd1', label: 'A')],
      );
      expect(flat.buildEpisodeGroups(), isEmpty);
    });
  });

  group('Apply round-trip against a fake (task 4.3)', () {
    late CacheDatabase db;
    late FakeAiImportRepository repo;
    late ProviderContainer container;

    setUp(() {
      db = CacheDatabase(NativeDatabase.memory());
      repo = FakeAiImportRepository(BreakdownApi(), AiImportJobsCacheDao(db));
      container = ProviderContainer(
        overrides: [
          appConfigProvider.overrideWithValue(devAuthConfig),
          aiImportRepositoryProvider.overrideWithValue(repo),
          reconciliationSchedulerProvider.overrideWith(
            (ref) => const _ImmediateScheduler(),
          ),
        ],
      );
      addTearDown(container.dispose);
      addTearDown(db.close);
    });

    Future<Result<ApplyImportSummary>> seedAndApply() async {
      final controller = container.read(
        aiApplyControllerProvider('job-1').notifier,
      );
      controller.seedRows(const [
        PreviewRow(draftRef: 'd1', label: 'A'),
        PreviewRow(draftRef: 'd2', label: 'B'),
      ], const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'));
      return controller.apply();
    }

    test('a 200 apply invalidates the episode/block fetch families '
        '(issue #666 — the new episode reaches the pill navigation)', () async {
      // Both fetch families are counted independently (CodeRabbit #691):
      // removing EITHER invalidate below must fail this test.
      var episodeFetchCount = 0;
      var blockFetchCount = 0;
      final scoped = ProviderContainer(
        overrides: [
          appConfigProvider.overrideWithValue(devAuthConfig),
          aiImportRepositoryProvider.overrideWithValue(repo),
          reconciliationSchedulerProvider.overrideWith(
            (ref) => const _ImmediateScheduler(),
          ),
          episodesListFetchProvider('b-1', 's-1').overrideWith((ref) async {
            episodeFetchCount++;
            return Right<ProblemError, List<EpisodeView>>(const []);
          }),
          blocksListFetchProvider('s-1').overrideWith((ref) async {
            blockFetchCount++;
            return Right<ProblemError, List<BlockView>>(const []);
          }),
        ],
      );
      addTearDown(scoped.dispose);
      final applyController = scoped.read(
        aiApplyControllerProvider('job-1').notifier,
      );
      applyController.seedRows(const [
        PreviewRow(draftRef: 'd1', label: 'A'),
      ], const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'));
      // The stale cache-first reads: one fetch per family.
      await scoped.read(episodesListFetchProvider('b-1', 's-1').future);
      await scoped.read(blocksListFetchProvider('s-1').future);
      expect(episodeFetchCount, 1);
      expect(blockFetchCount, 1);

      repo.applyQueue.add(Right(_outcome()));
      final res = await applyController.apply();
      expect(res.getRight().toNullable(), isNotNull);

      // The successful apply invalidated BOTH families — the next reads
      // refetch (the created episode becomes visible without leaving the
      // flow; the refetch rewrites the block's Drift cache rows).
      await scoped.read(episodesListFetchProvider('b-1', 's-1').future);
      await scoped.read(blocksListFetchProvider('s-1').future);
      expect(episodeFetchCount, 2);
      expect(blockFetchCount, 2);
    });

    test('immediate 200 → the outcome summary', () async {
      repo.applyQueue.add(Right(_outcome()));
      final res = await seedAndApply();
      expect(res.getRight().toNullable()!.appliedCount, 2);
      // The request echoed the controller-built payload.
      expect(repo.lastRequest!.episodeId, 'ep-1');
    });

    test(
      'definitive 403 surfaces immediately (no retry, no re-read)',
      () async {
        repo.applyQueue.add(
          const Left(ProblemError(code: 'ai-import.forbidden', status: 403)),
        );
        final res = await seedAndApply();
        expect(res.getLeft().toNullable()!.code, 'ai-import.forbidden');
        expect(repo.applyRequests, hasLength(1));
      },
    );

    test('ambiguous timeout re-reads the job FIRST, then bounded-retries '
        '(server-side idempotency — never a blind re-dispatch)', () async {
      repo.applyQueue.addAll([
        const Left(ProblemError(code: 'transport.connectionTimeout')),
        Right(_outcome(appliedCount: 1)),
      ]);
      repo.jobResult = Right(_succeededJob('job-1'));
      final res = await seedAndApply();
      expect(res.getRight().toNullable()!.appliedCount, 1);
      // Request order: apply → job re-read → apply.
      expect(repo.applyRequests, hasLength(2));
    });
  });

  group('Episode context (task 4.3 — fresh-job AND remembered-job entry)', () {
    late CacheDatabase db;
    late AiImportJobsCacheDao dao;
    late ProviderContainer container;

    setUp(() async {
      db = CacheDatabase(NativeDatabase.memory());
      dao = AiImportJobsCacheDao(db);
      container = ProviderContainer(
        overrides: [
          appConfigProvider.overrideWithValue(devAuthConfig),
          aiImportRepositoryProvider.overrideWithValue(
            FakeAiImportRepository(BreakdownApi(), dao),
          ),
        ],
      );
      addTearDown(container.dispose);
      addTearDown(db.close);
      await container.read(authSessionControllerProvider.notifier).signIn();
    });

    test('remembered-job entry: the persisted context is read from the '
        'job record, never from the navigation stack', () async {
      await dao.upsertWithEpisodeContext(
        _succeededJob('job-1'),
        DateTime.utc(2026, 1, 1),
        episodeId: 'ep-1',
        projectId: 'series-1',
      );
      final context = await container.read(
        aiJobContextProvider('job-1').future,
      );
      expect(context!.episodeId, 'ep-1');
      expect(context.projectId, 'series-1');
    });

    test('missing context (a job id from an older build) → the picker is '
        'REQUIRED; apply never dispatches a guessed episode_id', () async {
      await dao.upsertAll([_succeededJob('job-2')], DateTime.utc(2026, 1, 1));
      final context = await container.read(
        aiJobContextProvider('job-2').future,
      );
      expect(context, isNull);
    });
  });

  group('Preview + apply widget tests (task 4.4)', () {
    late CacheDatabase db;
    late FakeAiImportRepository repo;
    late _FakePreviewBlockRepository blockRepo;
    late _FakeEpisodes episodesRepo;
    late AiImportJobsCacheDao dao;
    late ValueNotifier<Result<AiImportPreviewResponse>> preview;
    late ValueNotifier<Result<List<SceneView>>> scenes;
    late ProviderContainer container;

    Future<void> setupContainer({
      Result<AiImportPreviewResponse>? previewValue,
      Result<List<SceneView>>? scenesValue,
      bool withPersistedContext = true,
      List<Result<ApplyImportSummary>>? applyQueue,

      /// Overrides [cacheDatabaseProvider] so the episode-picker's legacy
      /// cache-wide fallback reads THIS test's in-memory Drift (the test
      /// seeds rows via [EpisodeCacheDao] after setup).
      bool withCacheDatabase = false,

      /// The configured-naming fixture the naming line renders (issue
      /// #608); `false` exercises the honest unconfigured degradation.
      bool naming = true,

      /// `false` keeps a configured account but leaves the Decision Model slot
      /// empty (issue #760): the preview header must then warn about the
      /// skipped Pass-2 continuity suggestions and ratings.
      bool decisionModel = true,

      /// `true` makes the configuration DISCOVERY fail (a failed read, which is
      /// not the same fact as "nothing configured", issue #760).
      bool namingDiscoveryFails = false,

      /// `true` reports the job's preview as already imported (issue #800):
      /// the apply button switches to its re-apply copy and asks first.
      bool alreadyImported = false,

      /// Models the third state of the applied read: the cached row is missing
      /// or the read failed, so the client does not KNOW whether this preview was
      /// applied (issue #800 review).
      bool appliedStateUnreadable = false,

      /// The job's content-free telemetry (issue #831): the provider/model the
      /// preview header names as USED. `null` keeps the pre-#831 shape — a job
      /// that recorded none, so the header names only the CONFIGURED pair.
      JobTelemetrySummary? telemetry,

      /// The import target's block number (issue #827). `null` keeps a job
      /// without a recorded target.
      int? targetBlockNumber,

      /// The block the SCRIPT states (issue #827), carried on the default
      /// script payload. `null` keeps the pre-#827 payload shape.
      int? scriptBlockNumber,

      /// The target SEASON of the job (issue #829) — set it to model a
      /// block-less import (season known, block not chosen yet).
      String? targetSeasonId,

      /// Whether the job was already applied (issue #829): its target is frozen.
      bool applied = false,

      /// The target season's block list, for the picker sheet (issue #829).
      Result<List<BlockView>>? seasonBlocks,

      /// Successive block-list answers, one per read (the last one repeats) —
      /// the picker's retry path (CodeRabbit review of #857): a failed FIRST
      /// read must be followable by a successful retry, which one fixed
      /// [seasonBlocks] answer cannot express. Factories rather than `Result`s
      /// because the retry also models a THROWN read, not only an `Err`.
      /// Takes precedence over [seasonBlocks].
      List<Future<Result<List<BlockView>>> Function()>? seasonBlocksSequence,

      /// The target season row the shared create-block form pre-fills from.
      SeasonView? seasonRow,

      /// The answer of the block CREATE the silent adoption issues when the
      /// target season lacks the script's block (issue #829 follow-up). `null`
      /// keeps the realistic refusal (`block.number-already-exists`), which is
      /// what leaves the manual create affordance reachable.
      Result<IdVersionResponse>? createResult,

      /// `true` makes the job read FAIL (issue #827 review): the block scope
      /// then cannot know the target, which must not render as "not recorded".
      bool jobReadFails = false,

      /// Parks the block-scope read in flight, so the loading arm can be
      /// asserted (nothing rendered — no claim while the answer is missing).
      bool blockScopePending = false,

      /// Pins the app clock (issue #805 review): the blocked-run notice's age
      /// and its live→abandoned flip are time-based, so a test advances time
      /// instead of waiting for it.
      Clock? clock,

      /// The apply-run stream a blocked-run notice listens to (issue #805
      /// review). `null` keeps the production provider, which stays pending in
      /// these tests (no membership), so a notice survives as long as the test
      /// needs it.
      Stream<AiApplyRunState>? applyRunStates,

      /// Overrides the episode repository so the card's one-tap episode
      /// provisioning (beta.59 report) runs against the in-test fake instead of
      /// the generated client. Its `create` calls ARE the assertion.
      bool withEpisodeRepository = false,

      /// Answers the job's block anchor — the precondition of every episode
      /// creation (`ensureGroupEpisodeResolved` refuses without a block).
      bool withJobBlockAnchor = false,

      /// `true` makes the POST-APPLY navigation read fail (CodeRabbit review,
      /// PR #951): the apply succeeded, so the outcome must survive a throwing
      /// navigation path instead of being reported as a dispatch failure.
      bool postImportReadFails = false,
    }) async {
      db = CacheDatabase(NativeDatabase.memory());
      addTearDown(db.close);
      dao = AiImportJobsCacheDao(db);
      episodesRepo = _FakeEpisodes(BreakdownApi(), EpisodeCacheDao(db));
      repo = FakeAiImportRepository(BreakdownApi(), dao);
      blockRepo = _FakePreviewBlockRepository(BreakdownApi(), BlockCacheDao(db))
        // The silent adoption (issue #829 follow-up) CREATES a block when the
        // target season lacks the script's one, so this group needs the block
        // write path faked: the default answer is the realistic refusal (the
        // number is taken), which is also the state in which the manual create
        // form stays reachable.
        ..createResult = createResult;
      // The preview screen reads its job's Decision-Model outcome line (issue
      // #767). A reachable preview means the job EXISTS, so the fixture answers
      // `getJobAndCache` — that keeps these tests on the line's silent state
      // (the job recorded no outcome) instead of its read-failure state, which
      // has its own tests in decision_outcome_test.dart. The SAME answer feeds
      // the naming card's used-pair read (issue #831).
      repo.jobResult = jobReadFails
          ? Left(const ProblemError(code: 'ai-import.read-failed'))
          : Right(
              _succeededJob(
                'job-1',
                telemetry: telemetry,
                targetBlockNumber: targetBlockNumber,
                targetSeasonId: targetSeasonId,
                applied: applied,
              ),
            );
      if (applyQueue != null) repo.applyQueue.addAll(applyQueue);
      preview = ValueNotifier(
        previewValue ??
            Right(
              _previewResponse(_scriptPayload(blockNumber: scriptBlockNumber)),
            ),
      );
      scenes = ValueNotifier(scenesValue ?? Right([_scene('sc-9')]));
      // ONE mutable queue shared by every read: the override runs per read, not
      // per container, so a per-call copy would make the retry answer the same
      // (failed) answer again.
      final blockListQueue = seasonBlocksSequence == null
          ? null
          : List.of(seasonBlocksSequence);
      container = ProviderContainer(
        overrides: [
          appConfigProvider.overrideWithValue(devAuthConfig),
          aiImportRepositoryProvider.overrideWithValue(repo),
          reconciliationSchedulerProvider.overrideWith(
            (ref) => const _ImmediateScheduler(),
          ),
          aiPreviewProvider.overrideWith((ref, jobId) async => preview.value),
          if (clock != null) clockProvider.overrideWithValue(clock),
          if (applyRunStates != null)
            aiApplyRunProvider('job-1').overrideWith((ref) => applyRunStates),
          aiJobContextProvider.overrideWith((ref, jobId) async {
            if (!withPersistedContext) return null;
            return const AiJobContext(episodeId: 'ep-1', projectId: 'series-1');
          }),
          scenesListFetchProvider.overrideWith((ref, episodeId) async {
            return scenes.value;
          }),
          if (withCacheDatabase) cacheDatabaseProvider.overrideWithValue(db),
          if (withEpisodeRepository)
            episodeRepositoryProvider.overrideWithValue(episodesRepo),
          if (withJobBlockAnchor)
            // The job's OWN block scope: the episode creation reads it from the
            // job row (ids never guessed), so the card's bulk action needs it.
            aiJobBlockInfoProvider('job-1').overrideWith(
              (Ref ref) async => (blockId: 'block-1', projectId: 'series-1'),
            ),
          // Issue #800: the server-owned "already imported" fact, read from
          // the cached row in production — overridden here so the apply
          // section's copy/gate is testable without a seeded Drift row.
          aiJobAppliedProvider.overrideWith((ref, jobId) async {
            if (appliedStateUnreadable) {
              final Future<bool> failed = Future.error(
                StateError('applied state unreadable'),
              );
              return failed;
            }
            return alreadyImported;
          }),
          if (postImportReadFails)
            // `resolvePostImportTarget`'s FIRST read once the apply answered —
            // a throw here is the navigation failure, never the apply's.
            aiJobAppliedEpisodesProvider('job-1').overrideWith((ref) {
              final Future<List<AppliedEpisode>> failed = Future.error(
                StateError('applied-episode summary unreadable'),
              );
              return failed;
            }),
          // The preview + apply screens render the configured naming line
          // (issue #608) — a deterministic override keeps the tests off
          // the real discovery path and the goldens stable.
          // Issue #827 review: the scope read's in-flight arm.
          if (blockScopePending)
            aiJobBlockScopeProvider.overrideWith(
              (ref, jobId) => Completer<ScriptBlockScope?>().future,
            ),
          if (blockListQueue != null)
            blocksListFetchProvider(targetSeasonId ?? 'season-1').overrideWith(
              (ref) => blockListQueue.length > 1
                  ? blockListQueue.removeAt(0)()
                  : blockListQueue.first(),
            )
          else if (seasonBlocks != null)
            blocksListFetchProvider(targetSeasonId ?? 'season-1')
                .overrideWith((ref) async => seasonBlocks),
          if (seasonRow != null)
            aiImportSeasonViewProvider(targetSeasonId ?? 'season-1')
                .overrideWith((ref) async => seasonRow),
          blockRepositoryProvider.overrideWithValue(blockRepo),
          configuredAiNamingProvider.overrideWith((ref) {
            if (namingDiscoveryFails) {
              final Future<AiConfigView?> failed = Future.error(
                StateError('discovery down'),
              );
              return failed;
            }
            return Future.value(
              naming
                  ? _namingConfig(
                      decisionModel: decisionModel ? 'decision-model-1' : null,
                      decisionProvider: decisionModel
                          ? LlmProvider.openai
                          : null,
                    )
                  : null,
            );
          }),
        ],
      );
      addTearDown(container.dispose);
      await container.read(authSessionControllerProvider.notifier).signIn();
      if (withPersistedContext) {
        await dao.upsertWithEpisodeContext(
          _succeededJob('job-1'),
          DateTime.utc(2026, 1, 1),
          episodeId: 'ep-1',
          projectId: 'series-1',
        );
      }
    }

    Future<void> pumpPreview(WidgetTester tester) async {
      tester.view.physicalSize = const Size(800, 1400);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const MaterialApp(home: AiPreviewScreen(jobId: 'job-1')),
        ),
      );
      // Seed is fire-and-forget; pump until the rows land.
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }
    }

    testWidgets('an already-imported preview says so on the button and asks '
        'before a second apply (issue #800)', (tester) async {
      await setupContainer(alreadyImported: true);
      await pumpPreview(tester);

      // Mis-tap protection: the second apply is a different affordance, not a
      // repeat of the first tap.
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-apply-submit')),
          matching: find.text('Apply again'),
        ),
        findsOneWidget,
      );

      // Acknowledge the review so the button is actually pressable, then tap it.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pump();

      expect(
        find.byKey(const Key('ai-apply-reapply-dialog')),
        findsOneWidget,
        reason: 'the confirmation is what keeps a re-apply from being silent',
      );

      // Cancelling dispatches NOTHING.
      await tester.tap(find.byKey(const Key('ai-apply-reapply-cancel')));
      await tester.pump();
      expect(find.byKey(const Key('ai-apply-reapply-dialog')), findsNothing);
      expect(
        repo.applyRequests,
        isEmpty,
        reason: 'a cancelled confirmation must never reach the server',
      );
    });

    testWidgets('an UNREADABLE applied state still asks before applying '
        '(issue #800 review)', (tester) async {
      await setupContainer(appliedStateUnreadable: true);
      await pumpPreview(tester);

      // The button keeps the first-apply copy — the client does not know this is
      // a re-apply — but the confirmation still runs: a silent repeat apply is
      // exactly what must not happen.
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-apply-submit')),
          matching: find.text('Apply import'),
        ),
        findsOneWidget,
      );
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pump();

      expect(
        find.byKey(const Key('ai-apply-reapply-dialog')),
        findsOneWidget,
        reason: 'an unknown state is not a "never applied" state',
      );
      // … and its body says the state could not be read instead of claiming an
      // import that may not exist.
      expect(find.textContaining('could not be read'), findsOneWidget);
      await tester.tap(find.byKey(const Key('ai-apply-reapply-cancel')));
      await tester.pump();
      expect(repo.applyRequests, isEmpty);
    });

    testWidgets('a first apply needs no confirmation (issue #800)', (
      tester,
    ) async {
      await setupContainer();
      await pumpPreview(tester);

      expect(
        find.descendant(
          of: find.byKey(const Key('ai-apply-submit')),
          matching: find.text('Apply import'),
        ),
        findsOneWidget,
      );
    });

    testWidgets('a dispatch that THROWS is surfaced, never swallowed '
        '(beta.59 report: an enabled button that did nothing)', (tester) async {
      await setupContainer();
      repo.throwOnApply = true;
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 8; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }

      // The tap produced a code-keyed narrative in the card — the one outcome
      // the report proved impossible: no spinner, no text, no navigation.
      expect(
        find.byKey(const Key('ai-apply-error')),
        findsOneWidget,
        reason: 'an exception must never leave the button inert',
      );
      expect(
        find.textContaining('ai_import.apply_dispatch_failed'),
        findsOneWidget,
      );
      expect(find.textContaining('could not be started'), findsOneWidget);
      // … and the section is not stuck: the button is pressable again, its
      // spinner gone, so a retry is one tap away.
      final button = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(button.onPressed, isNotNull);
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-apply-submit')),
          matching: find.byType(CircularProgressIndicator),
        ),
        findsNothing,
      );
    });

    testWidgets('a successful apply keeps its outcome when the POST-APPLY '
        'navigation throws (CodeRabbit review, PR #951)', (tester) async {
      await setupContainer(
        applyQueue: [Right(_outcome())],
        // The navigation path's own read fails: the apply itself succeeded.
        postImportReadFails: true,
      );
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();

      // The IMPORT completed, so its outcome stays on screen…
      expect(
        find.byKey(const Key('ai-apply-outcome')),
        findsOneWidget,
        reason: 'a navigation failure must not delete a completed apply',
      );
      // …and the navigation failure is NOT dressed up as a dispatch failure
      // (`reportDispatchFailure` clears the outcome and claims the import's
      // fate is unknown).
      expect(find.byKey(const Key('ai-apply-error')), findsNothing);
      expect(
        find.textContaining('ai_import.apply_dispatch_failed'),
        findsNothing,
      );
    });

    testWidgets('a refused apply that names an ABANDONED run says so and '
        'offers the explicit takeover (issue #805)', (tester) async {
      await setupContainer(
        applyQueue: [
          // The blocking run published 700 s ago — past the server's 600 s
          // window, so the server itself considers that payload abandoned.
          Left(_applyInFlight(ageSeconds: 700, staleAfterSeconds: 600)),
          Right(_outcome()),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }

      expect(find.byKey(const Key('ai-apply-in-flight-stale')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsNothing);
      // The copy names the run's own silence (server-measured 700 s = 11 min)
      // and the consequence — never the generic "something is in flight".
      expect(find.textContaining('11 min ago'), findsOneWidget);
      expect(find.textContaining('counts as abandoned'), findsOneWidget);
      // This is a decision, not a failure: no apply-error narrative.
      expect(find.byKey(const Key('ai-apply-error')), findsNothing);
      expect(
        repo.applyRequests,
        hasLength(1),
        reason:
            'a dead claim is never stolen automatically — the takeover is the '
            "user's call",
      );

      // The explicit way out, one tap, no second dialog (the card IS the
      // confirmation) — and no app restart.
      await tester.tap(find.byKey(const Key('ai-apply-in-flight-takeover')));
      for (var i = 0; i < 8; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }
      expect(repo.applyRequests, hasLength(2));
      expect(find.byKey(const Key('ai-apply-in-flight-stale')), findsNothing);
    });

    testWidgets('a LIVE run still blocks: the card names it, the apply stays '
        'disabled and no takeover is offered (issue #805)', (tester) async {
      await setupContainer(
        applyQueue: [
          // Past the review screen's bounded budget (`kMaxApplyAttempts`), all
          // answered with the SAME live refusal (published 30 s ago, inside the
          // 600 s window).
          for (var i = 0; i < 3; i++)
            Left(_applyInFlight(ageSeconds: 30, staleAfterSeconds: 600)),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 8; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }

      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-in-flight-stale')), findsNothing);
      expect(find.textContaining('just now'), findsOneWidget);
      expect(find.textContaining('Takeover possible in'), findsOneWidget);
      expect(
        find.byKey(const Key('ai-apply-in-flight-takeover')),
        findsNothing,
        reason: 'the server would refuse a takeover inside its own window',
      );
      // A second apply cannot succeed while the run is live: the button is
      // disabled instead of producing the same refusal again.
      expect(
        tester
            .widget<FilledButton>(find.byKey(const Key('ai-apply-submit')))
            .onPressed,
        isNull,
      );
      // And the exhausted budget is reported as "a run is live", never as
      // "outcome unknown".
      expect(find.textContaining('unbekannt'), findsNothing);
    });

    testWidgets('a live blocked run flips to abandoned once the server window '
        'passes — and never dispatches on its own (issue #805 review)', (
      tester,
    ) async {
      var now = DateTime.utc(2026, 1, 1, 12);
      await setupContainer(
        clock: Clock(() => now),
        // The whole review-screen budget (`kMaxApplyAttempts`) meets the SAME
        // live refusal — the client waits inside its bound instead of blocking.
        applyQueue: [
          for (var i = 0; i < 3; i++)
            Left(_applyInFlight(ageSeconds: 30, staleAfterSeconds: 60)),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }

      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsOneWidget);
      expect(
        find.byKey(const Key('ai-apply-in-flight-takeover')),
        findsNothing,
      );

      // The window passes while the card stays mounted: the ticker (1 s) is all
      // that drives the flip — no request, no re-post.
      final dispatchedWhileLive = repo.applyRequests.length;
      now = now.add(const Duration(seconds: 40));
      await tester.pump(const Duration(seconds: 1));

      expect(find.byKey(const Key('ai-apply-in-flight-stale')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsNothing);
      expect(
        find.byKey(const Key('ai-apply-in-flight-takeover')),
        findsOneWidget,
      );
      expect(
        repo.applyRequests,
        hasLength(dispatchedWhileLive),
        reason: 'the flip itself must not dispatch anything',
      );
    });

    testWidgets('a refusal WITHOUT an age offers a way out instead of locking '
        'the apply (issue #805 review)', (tester) async {
      await setupContainer(
        // The owner claimed the slot but published no frame: the server sends
        // the window only, so there is no age to classify. One per budget
        // attempt, because the loop keeps waiting rather than blocking.
        applyQueue: [
          for (var i = 0; i < 3; i++)
            const Left(
              ProblemError(
                code: 'ai-import.apply-in-flight',
                status: 409,
                extensions: <String, dynamic>{'stale_after_seconds': 600},
              ),
            ),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }

      expect(
        find.byKey(const Key('ai-apply-in-flight-unaged')),
        findsOneWidget,
      );
      // The copy claims neither liveness nor abandonment, and there is no
      // fabricated age — the countdown slot carries the honest hint instead.
      expect(
        find.textContaining('without reporting any progress'),
        findsOneWidget,
      );
      expect(find.textContaining('cannot be derived'), findsOneWidget);
      // The escape exists — and the apply button is NOT locked by a block the
      // client cannot prove.
      expect(
        find.byKey(const Key('ai-apply-in-flight-takeover')),
        findsOneWidget,
      );
      expect(
        tester
            .widget<FilledButton>(find.byKey(const Key('ai-apply-submit')))
            .onPressed,
        isNotNull,
      );
    });

    testWidgets("the run's own END frame clears the blocked-run notice "
        '(issue #805 review)', (tester) async {
      final runs = StreamController<AiApplyRunState>.broadcast();
      addTearDown(runs.close);
      await setupContainer(
        applyRunStates: runs.stream,
        applyQueue: [
          for (var i = 0; i < 3; i++)
            Left(_applyInFlight(ageSeconds: 30, staleAfterSeconds: 600)),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }
      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsOneWidget);

      // The blocking run ends: the server sends the apply stream's final frame,
      // so the countdown is no longer the only truth and the block is gone.
      runs.add(
        AiApplyRunFinished(
          ApplyProgress(
            (b) => b
              ..stage = ApplyStage.applying
              ..applied = 6
              ..total = 6
              ..startedAt = DateTime.utc(2026, 1, 1, 11, 59)
              ..updatedAt = DateTime.utc(2026, 1, 1, 12),
          ),
        ),
      );
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }

      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsNothing);
      expect(find.byKey(const Key('ai-apply-in-flight-stale')), findsNothing);
      expect(
        tester
            .widget<FilledButton>(find.byKey(const Key('ai-apply-submit')))
            .onPressed,
        isNotNull,
        reason: 'a settled run must release the apply action again',
      );
    });

    testWidgets('a progress frame re-anchors the notice, so a working run is '
        'never labelled abandoned by a stale countdown (issue #805 review)', (
      tester,
    ) async {
      var now = DateTime.utc(2026, 1, 1, 12);
      final runs = StreamController<AiApplyRunState>.broadcast();
      addTearDown(runs.close);
      await setupContainer(
        clock: Clock(() => now),
        applyRunStates: runs.stream,
        applyQueue: [
          for (var i = 0; i < 3; i++)
            Left(_applyInFlight(ageSeconds: 30, staleAfterSeconds: 60)),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }
      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsOneWidget);

      // The run keeps working: fresh progress after the window would have
      // passed re-anchors the local silence instead of declaring it abandoned.
      now = now.add(const Duration(seconds: 50));
      runs.add(
        AiApplyRunRunning(
          ApplyProgress(
            (b) => b
              ..stage = ApplyStage.applying
              ..applied = 12
              ..total = 59
              ..startedAt = DateTime.utc(2026, 1, 1, 11, 55)
              ..updatedAt = DateTime.utc(2026, 1, 1, 11, 59, 30),
          ),
        ),
      );
      for (var i = 0; i < 4; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }
      now = now.add(const Duration(seconds: 30));
      await tester.pump(const Duration(seconds: 1));

      expect(find.byKey(const Key('ai-apply-in-flight-live')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-in-flight-stale')), findsNothing);
      expect(
        find.byKey(const Key('ai-apply-in-flight-takeover')),
        findsNothing,
        reason: 'a run that published 30 s ago is inside the 60 s window',
      );
    });

    testWidgets('the preview names the block the SCRIPT states next to the '
        'import target (issue #827)', (tester) async {
      await setupContainer(targetBlockNumber: 2, scriptBlockNumber: 2);
      await pumpPreview(tester);

      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-block-scope')))
            .data,
        'Script: Block 2 · Import target: Block 2',
      );
      expect(
        find.byKey(const Key('ai-preview-block-scope-mismatch')),
        findsNothing,
      );
    });

    testWidgets('a script/target block mismatch is flagged non-blocking '
        '(issue #827)', (tester) async {
      await setupContainer(
        targetBlockNumber: 1,
        scriptBlockNumber: 2,
        applyQueue: [Right(_outcome())],
      );
      await pumpPreview(tester);

      expect(
        find.byKey(const Key('ai-preview-block-scope-mismatch')),
        findsOneWidget,
      );
      expect(find.textContaining('block 2'), findsWidgets);
      expect(find.textContaining('block 1'), findsWidgets);
      // Non-blocking: the apply stays reachable (the server's cross-block guard
      // remains authoritative).
      expect(find.byKey(const Key('ai-apply-submit')), findsOneWidget);
    });

    testWidgets('a script that states no block renders the target as the '
        'ASSOCIATED block with explicit wording (issue #827)', (tester) async {
      await setupContainer(targetBlockNumber: 3);
      await pumpPreview(tester);

      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-block-scope')))
            .data,
        'Target block — taken from the import target: Block 3',
      );
      expect(
        find.byKey(const Key('ai-preview-block-scope-mismatch')),
        findsNothing,
      );
    });

    testWidgets('an unreadable job read names the script block and calls the '
        'target UNKNOWN — never "not recorded" (issue #827 review)', (
      tester,
    ) async {
      await setupContainer(jobReadFails: true, scriptBlockNumber: 2);
      await pumpPreview(tester);

      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-block-scope')))
            .data,
        'Script: Block 2 · import target unknown',
      );
      // No mismatch claim: an unread target is not a conflicting one.
      expect(
        find.byKey(const Key('ai-preview-block-scope-mismatch')),
        findsNothing,
      );
    });

    testWidgets('while the job read is in flight the scope line renders '
        'nothing — it never guesses the target away (issue #827 review)', (
      tester,
    ) async {
      await setupContainer(blockScopePending: true, scriptBlockNumber: 2);
      await pumpPreview(tester);

      expect(find.byKey(const Key('ai-preview-block-scope')), findsNothing);
      expect(
        find.byKey(const Key('ai-preview-block-scope-mismatch')),
        findsNothing,
      );
    });

    testWidgets('a job without any block value renders no scope line — never '
        'a blank field (issue #827)', (tester) async {
      await setupContainer();
      await pumpPreview(tester);

      expect(find.byKey(const Key('ai-preview-block-scope')), findsNothing);
      expect(
        find.byKey(const Key('ai-preview-block-scope-mismatch')),
        findsNothing,
      );
    });

    testWidgets('script preview renders typed rows + uncertainties; the '
        'missing-context path requires the explicit episode pick (apply '
        'disabled)', (tester) async {
      await setupContainer(withPersistedContext: false);
      await pumpPreview(tester);

      expect(find.text('Script preview'), findsOneWidget);
      expect(find.byKey(const Key('ai-preview-row-draft-1')), findsOneWidget);
      expect(find.byKey(const Key('ai-preview-row-draft-2')), findsOneWidget);
      // The uncertainty is an info row (excluded from the decisions).
      expect(find.textContaining('Uncertainty (location)'), findsOneWidget);
      // The apply section: the missing-context notice + disabled button.
      expect(find.byKey(const Key('ai-apply-context-missing')), findsOneWidget);
      // Issue #831: the picker affordance lives WITH the notice it resolves —
      // it is the recovery path for `state.context == null`.
      expect(find.byKey(const Key('ai-apply-pick-episode')), findsOneWidget);
      final apply = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(apply.onPressed, isNull);
      await tester.pump();
    });

    testWidgets('a RESOLVED apply context renders NO episode-picker affordance '
        'under the submit button (issue #831)', (tester) async {
      await setupContainer();
      await pumpPreview(tester);

      // The context is resolved (the fixture persisted it), so the notice and
      // its picker are both absent — the stray control the issue reported was
      // this button rendering unconditionally.
      expect(find.byKey(const Key('ai-apply-context')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-context-missing')), findsNothing);
      expect(find.byKey(const Key('ai-apply-pick-episode')), findsNothing);
      // … and nothing sits between the submit button and the card's end.
      expect(find.byKey(const Key('ai-apply-submit')), findsOneWidget);
      await tester.pump();
    });

    testWidgets('scored rows render Scene/Synopsis/Day star ratings and the '
        'scored Art. 50 note; unscored rows render none (issue #723)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft(
                'draft-1',
                number: 1,
                sceneScore: 0.9,
                synopsisScore: 0.4,
                shootingDay: DraftShootingDay(
                  (b) => b
                    ..number = 1
                    ..label = 'Tag 1'
                    ..score = 0.75,
                ),
              ),
              _draft('draft-2', number: 2),
            ]),
          ),
        ),
      );
      await pumpPreview(tester);

      // Scored banner note (machine-evaluated stars framing).
      expect(
        find.byKey(const Key('ai-preview-ai-banner-note-scored')),
        findsOneWidget,
      );
      // draft-1: scene 0.9 → 5★, synopsis 0.4 → 2★, day 0.75 → 4★.
      expect(
        find.byKey(const Key('ai-preview-row-scene-score-draft-1')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-row-synopsis-score-draft-1')),
        findsOneWidget,
      );
      expect(
        find
            .descendant(
              of: find.byKey(const Key('ai-preview-row-scene-score-draft-1')),
              matching: find.byKey(const Key('ai-score-star-5')),
            )
            .evaluate(),
        isNotEmpty,
      );
      expect(
        find
            .descendant(
              of: find.byKey(
                const Key('ai-preview-row-synopsis-score-draft-1'),
              ),
              matching: find.byKey(const Key('ai-score-star-1')),
            )
            .evaluate(),
        isNotEmpty,
      );
      // draft-2 is unscored: no stars, and the honest banner note.
      expect(
        find.byKey(const Key('ai-preview-row-scene-score-draft-2')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('a row whose scoring request failed renders the explicit '
        'failure state; a scored row and an unscored row do not (issue #767)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft(
                'draft-1',
                number: 1,
                scoring: DecisionRubric(
                  (b) => b
                    ..decisionProvider = LlmProvider.neuralwatt
                    ..decisionModel = 'glm-5.3'
                    ..scoringFailed = true,
                ),
              ),
              _draft('draft-2', number: 2, sceneScore: 0.9),
              _draft('draft-3', number: 3),
            ]),
          ),
        ),
      );
      await pumpPreview(tester);

      // draft-1's own scoring request failed: the row STATES it — no stars,
      // no unexplained empty space.
      expect(
        find.byKey(const Key('ai-preview-scoring-failed-draft-1')),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-preview-row-draft-1')),
          matching: find.text('Scoring failed — no stars.'),
        ),
        findsOneWidget,
      );
      // … and it fabricates no rating for the failed row.
      expect(
        find.byKey(const Key('ai-preview-row-scene-score-draft-1')),
        findsNothing,
      );
      // A scored row keeps its stars and gets NO failure note.
      expect(
        find.byKey(const Key('ai-preview-row-scene-score-draft-2')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-scoring-failed-draft-2')),
        findsNothing,
      );
      // An unscored row (no rubric at all: the pass never ran) renders
      // nothing extra — the honest silence of "no Decision Model".
      expect(
        find.byKey(const Key('ai-preview-scoring-failed-draft-3')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('the preview header names the effective Decision Model, or '
        'why the import ran without one (issue #767)', (tester) async {
      await setupContainer();
      repo.jobResult = Right(
        _succeededJob(
          'job-1',
          decisionTelemetry: DecisionTelemetry(
            (b) => b
              ..outcome = DecisionOutcome.scoringFailed
              ..provider = LlmProvider.neuralwatt
              ..model = 'glm-5.3'
              ..failedRows = 2,
          ),
        ),
      );
      await pumpPreview(tester);

      expect(find.byKey(const Key('ai-decision-outcome')), findsOneWidget);
      expect(
        find.text(
          'Scoring failed — 2 rows without stars (neuralwatt / glm-5.3).',
        ),
        findsOneWidget,
      );
      await tester.pump();
    });

    testWidgets('a job without a recorded decision outcome renders no header '
        'line — the client never guesses a class (issue #767)', (tester) async {
      await setupContainer();
      repo.jobResult = Right(_succeededJob('job-1'));
      await pumpPreview(tester);

      expect(find.byKey(const Key('ai-decision-outcome')), findsNothing);
      await tester.pump();
    });

    testWidgets('the low-score filter narrows the VISIBLE rows only — the '
        'apply payload keeps every row (issue #723, design D3)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft('draft-1', number: 1, sceneScore: 0.9, synopsisScore: 0.9),
              _draft('draft-2', number: 2, sceneScore: 0.2, synopsisScore: 0.2),
              _draft('draft-3', number: 3),
            ]),
          ),
        ),
      );
      await pumpPreview(tester);

      // The filter bar shows both chips with their counts: 1 low row
      // (draft-2), 3 total. Unscored rows are NOT low.
      expect(find.byKey(const Key('ai-preview-filter-bar')), findsOneWidget);
      expect(find.text('All scenes (3)'), findsOneWidget);
      expect(find.text('Low score ≤ ★★★ (1)'), findsOneWidget);

      // Before filtering: three visible row cards.
      expect(find.byKey(const Key('ai-preview-row-draft-1')), findsOneWidget);
      expect(find.byKey(const Key('ai-preview-row-draft-2')), findsOneWidget);
      expect(find.byKey(const Key('ai-preview-row-draft-3')), findsOneWidget);

      await tester.tap(find.byKey(const Key('ai-preview-filter-low-score')));
      await tester.pump();

      // Only the low row stays visible.
      expect(find.byKey(const Key('ai-preview-row-draft-1')), findsNothing);
      expect(find.byKey(const Key('ai-preview-row-draft-2')), findsOneWidget);
      expect(find.byKey(const Key('ai-preview-row-draft-3')), findsNothing);

      // VIEW-ONLY: the apply controller still carries ALL seeded rows —
      // filtering the list never drops rows from the apply request.
      expect(container.read(aiApplyControllerProvider('job-1')).rows.length, 3);
      await tester.pump();
    });

    testWidgets('an unscored preview renders no filter bar and the honest '
        'no-confidence banner note (issue #723)', (tester) async {
      await setupContainer();
      await pumpPreview(tester);

      expect(find.byKey(const Key('ai-preview-filter-bar')), findsNothing);
      expect(
        find.byKey(const Key('ai-preview-ai-banner-note')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-ai-banner-note-scored')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('the preview + apply section name the configured '
        'provider/model and carry the collapsible EU AI Act panel '
        '(issue #608)', (tester) async {
      await setupContainer();
      await pumpPreview(tester);

      // The preview's header card. The fixture job recorded NO telemetry, so
      // the card names the CONFIGURED pair once — explicitly labelled as
      // configured, and claiming no used model (issue #831).
      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-naming-disclosure')))
            .data,
        'Currently configured: provider openai, model assistant-model-1.',
      );
      expect(find.byKey(const Key('ai-preview-naming-used')), findsNothing);
      // The pair is named ONCE — no second configured line (issue #831).
      expect(
        find.byKey(const Key('ai-preview-naming-configured-differs')),
        findsNothing,
      );

      // The apply section's labelling line + collapsed Act panel.
      expect(find.byKey(const Key('ai-apply-naming')), findsOneWidget);
      final panel = find.byKey(const Key('ai-apply-act-panel'));
      expect(panel, findsOneWidget);
      // Collapsed by default: the full body is hidden behind the
      // affordance (compact review section — no layout regression: the
      // review checkbox and submit stay in place below).
      expect(find.byKey(const Key('ai-apply-act-body')), findsNothing);
      expect(find.byKey(const Key('ai-apply-review-checkbox')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-submit')), findsOneWidget);

      await tester.tap(panel);
      await tester.pumpAndSettle();
      expect(
        find.byKey(const Key('ai-apply-act-body')),
        findsOneWidget,
        reason: 'expanding the panel reveals the full Art. 4/Art. 50 copy',
      );
      expect(
        tester.widget<Text>(find.byKey(const Key('ai-apply-act-body'))).data,
        contains('2024/1689'),
      );
    });

    testWidgets('the naming lines degrade honestly when AI is '
        'unconfigured (never an invented name) (issue #608)', (tester) async {
      await setupContainer(naming: false);
      await pumpPreview(tester);

      const degraded = 'No AI configuration is set up for this account.';
      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-naming-disclosure')))
            .data,
        degraded,
      );
      // No invented name in the header either: the used pair needs job
      // telemetry (there is none) and the configured pair needs a
      // configuration (there is none) — so only the degradation copy renders.
      expect(find.byKey(const Key('ai-preview-naming-used')), findsNothing);
      expect(
        find.byKey(const Key('ai-preview-naming-configured-differs')),
        findsNothing,
      );
      expect(
        tester
            .widget<Text>(
              find.descendant(
                of: find.byKey(const Key('ai-apply-naming')),
                matching: find.byType(Text),
              ),
            )
            .data,
        degraded,
      );
    });

    testWidgets('the preview header is a header card and stays silent about '
        'the Decision Model when one is configured (issue #760)', (
      tester,
    ) async {
      await setupContainer();
      await pumpPreview(tester);

      // The header is a CARD above the payload, not a `bodySmall` line.
      expect(find.byKey(const Key('ai-preview-naming')), findsOneWidget);
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-preview-naming')),
          matching: find.byType(Card),
        ),
        findsOneWidget,
      );
      // No telemetry on this job → the card names the configured pair once, in
      // the explicit "currently configured" wording (issue #831 retired the
      // model/provider/caption triple that named the same pair twice).
      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-naming-disclosure')))
            .data,
        'Currently configured: provider openai, model assistant-model-1.',
      );
      // A configured Decision Model means NO warning.
      expect(
        find.byKey(const Key('ai-preview-decision-model-warning-title')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('the preview header names the USED pair from the job telemetry '
        'and the configured pair only when it differs (issue #831)', (
      tester,
    ) async {
      await setupContainer(telemetry: _jobTelemetry());
      await pumpPreview(tester);

      // Primary line = what actually produced the rows.
      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-naming-used')))
            .data,
        'Model used: mistral-large-3 (eurouter)',
      );
      // Secondary line = the configured pair, because it differs.
      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-preview-naming-configured-differs')),
            )
            .data,
        'Currently configured, differing model: assistant-model-1 (openai)',
      );
      // Nothing repeats the configured pair as a caption.
      expect(
        find.byKey(const Key('ai-preview-naming-disclosure')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('a configuration without a Decision Model warns '
        'non-blockingly and the apply stays enabled (issue #760)', (
      tester,
    ) async {
      await setupContainer(
        decisionModel: false,
        applyQueue: [Right(_outcome())],
      );
      await pumpPreview(tester);

      // The two factual consequences, and ONLY those.
      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-preview-decision-model-warning-title')),
            )
            .data,
        'No Decision Model configured',
      );
      final body = tester
          .widget<Text>(
            find.byKey(const Key('ai-preview-decision-model-warning-body')),
          )
          .data;
      expect(body, contains('Pass 2'));
      expect(body, contains('skipped'));
      // The affordance into the AI configuration.
      expect(
        find.byKey(const Key('ai-preview-decision-model-warning-action')),
        findsOneWidget,
      );

      // NOT blocking: the dispatch is reachable as soon as the review is
      // acknowledged (the warning adds no gate).
      FilledButton submit() =>
          tester.widget<FilledButton>(find.byKey(const Key('ai-apply-submit')));
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(
        submit().onPressed,
        isNotNull,
        reason: 'the Decision Model warning never blocks the apply',
      );
      await tester.pump();
    });

    testWidgets('a FAILED configuration discovery degrades to the '
        'unconfigured copy and never claims a missing Decision Model '
        '(issue #760)', (tester) async {
      await setupContainer(namingDiscoveryFails: true);
      await pumpPreview(tester);

      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-naming-disclosure')))
            .data,
        'No AI configuration is set up for this account.',
      );
      // A failed READ is not the fact "no Decision Model is set".
      expect(
        find.byKey(const Key('ai-preview-decision-model-warning-title')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('merged preview: matched rows actionable; unmatched rows '
        'render as excluded info cards (no silent coercion)', (tester) async {
      await setupContainer(
        previewValue: Right(_previewResponse(_mergedPayload())),
      );
      await pumpPreview(tester);

      expect(find.text('Merged preview'), findsOneWidget);
      expect(find.byKey(const Key('ai-preview-row-sc-1')), findsOneWidget);
      expect(
        find.textContaining('Unmatched schedule row: row-x'),
        findsOneWidget,
      );
      // Only the matched row carries a decision control.
      expect(find.byKey(const Key('ai-row-decision-sc-1')), findsOneWidget);
      await tester.pump();
    });

    testWidgets('pre-merge schedule preview: informative rows only (no '
        'decision chips)', (tester) async {
      await setupContainer(
        previewValue: Right(_previewResponse(_preMergePayload())),
      );
      await pumpPreview(tester);

      expect(find.text('Schedule preview (pre-merge)'), findsOneWidget);
      expect(find.byKey(const Key('ai-row-decision-row-1')), findsNothing);
      await tester.pump();
    });

    testWidgets('the picker sheet lists the season\'s blocks and attaches the '
        'picked one (review finding: the sheet could not open)', (
      tester,
    ) async {
      // `_pick` used to read the list with `ref.watch` from a tap handler, which
      // asserts outside `build` — the sheet never opened. Driving the tap is the
      // only way to see that. The payload states NO block number: a script block
      // is adopted silently (issue #829 follow-up), so the manual picker is the
      // state a block-less schedule leaves.
      final blockTwo = blockView(
        id: 'block-2',
        seasonId: 'season-2',
        number: 2,
      );
      final blockNine = blockView(
        id: 'block-9',
        seasonId: 'season-2',
        number: 9,
      );
      await setupContainer(
        previewValue: Right(_previewResponse(_preMergePayload())),
        targetSeasonId: 'season-2',
        seasonBlocks: Right([blockTwo, blockNine]),
      );
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-preview-target-attach-pick')));
      await tester.pumpAndSettle();

      expect(
        find.byKey(Key('ai-preview-target-pick-${blockNine.id}')),
        findsOneWidget,
        reason: 'the sheet lists the season\'s blocks',
      );
      await tester.tap(
        find.byKey(Key('ai-preview-target-pick-${blockNine.id}')),
      );
      await tester.pumpAndSettle();

      expect(repo.attachCalls, [('job-1', blockNine.id)]);
      await tester.pump();
    });

    testWidgets('the script\'s block is adopted WITHOUT a tap when the target '
        'season has it (issue #829 follow-up)', (tester) async {
      // The reported dead end: the card offered "take block 2 from the script",
      // the reviewer never tapped it, and the apply then answered
      // `409 ai-import.target-missing`. Adoption is therefore automatic.
      final blockTwo = blockView(
        id: 'block-2',
        seasonId: 'season-2',
        number: 2,
      );
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
        seasonBlocks: Right([blockTwo]),
      );
      await pumpPreview(tester);
      await tester.pumpAndSettle();

      expect(repo.attachCalls, [
        ('job-1', blockTwo.id),
      ], reason: 'the target is attached without any interaction');
      expect(blockRepo.createCalls, 0, reason: 'the block already exists');
      await tester.pump();
    });

    testWidgets('the script\'s block is CREATED and attached without a tap '
        'when the target season lacks it (issue #829 follow-up)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
        seasonBlocks: const Right([]),
        seasonRow: seasonView('season-2'),
        createResult: Right(
          IdVersionResponse(
            (b) => b
              ..id = 'block-new'
              ..version = 1,
          ),
        ),
      );
      await pumpPreview(tester);
      await tester.pumpAndSettle();

      expect(blockRepo.createCalls, 1);
      expect(
        blockRepo.lastCreateRequest?.number,
        2,
        reason: 'the created block carries the number the script states',
      );
      expect(
        blockRepo.lastCreateRequest?.startDate,
        isNull,
        reason:
            'the script states no shooting window, so none is invented for '
            'the block',
      );
      expect(repo.attachCalls, [
        ('job-1', 'block-new'),
      ], reason: 'the created block becomes the job\'s target');
      await tester.pump();
    });

    testWidgets('the picker\'s "create block" row opens the SHARED form '
        'instead of silently closing (review finding)', (tester) async {
      // The block the script states is CREATED silently when it is missing
      // (issue #829 follow-up). This is the fallback: the silent create was
      // refused (here: the number is already taken), so the reviewer\'s own tap
      // opens the shared form prefilled with the script\'s number.
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
        seasonBlocks: const Right([]),
        seasonRow: seasonView('season-2'),
      );
      await pumpPreview(tester);

      expect(
        blockRepo.createCalls,
        1,
        reason: 'the silent adoption tried once and was refused',
      );

      await tester.tap(find.byKey(const Key('ai-preview-target-attach-pick')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-preview-target-pick-create')));
      await tester.pumpAndSettle();

      expect(
        find.byKey(const Key('create-block-number')),
        findsOneWidget,
        reason: 'the shared create-block form — not a sheet that just closes',
      );
      // CodeRabbit review of #857: the card offered "create block 2" from the
      // script, so the field must arrive holding that number instead of asking
      // back for the value the button just named. Still editable, never locked.
      final numberField = tester.widget<TextField>(
        find.descendant(
          of: find.byKey(const Key('create-block-number')),
          matching: find.byType(TextField),
        ),
      );
      expect(
        numberField.controller?.text,
        '2',
        reason: 'the script\'s block number prefills the shared form',
      );
      expect(repo.attachCalls, isEmpty);
      await tester.pump();
    });

    testWidgets('a failed block list is surfaced with a retry instead of an '
        'empty picker (CodeRabbit review of #857)', (tester) async {
      // A `Err` used to be mapped to an empty list, which opens a picker that
      // looks exactly like a season without blocks — no rows, no reason, no
      // way out.
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
        seasonBlocks: const Left(
          ProblemError(code: 'transport.connectionTimeout'),
        ),
      );
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-preview-target-attach-pick')));
      await tester.pumpAndSettle();

      expect(
        find.byKey(const Key('ai-preview-target-pick-error')),
        findsOneWidget,
        reason: 'the failure is stated, not rendered as an empty season',
      );
      expect(
        find.byKey(const Key('ai-preview-target-pick-retry')),
        findsOneWidget,
        reason: 'a failed fetch is retryable from the same place',
      );
      expect(
        find.byKey(const Key('ai-preview-target-pick-create')),
        findsNothing,
        reason: 'the picker never opens on a list the client does not hold',
      );
      expect(repo.attachCalls, isEmpty);
      await tester.pump();
    });

    testWidgets('a THROWN block-list read is surfaced like an `Err`, never an '
        'empty picker (CodeRabbit review of #857)', (tester) async {
      // The provider may also FAIL by throwing (a cache/database error, not a
      // problem-JSON answer). Unhandled, it escapes the tap handler and the
      // sheet is simply never seen.
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
        seasonBlocksSequence: [
          () => Future<Result<List<BlockView>>>.error(StateError('list down')),
        ],
      );
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-preview-target-attach-pick')));
      await tester.pumpAndSettle();

      expect(
        find.byKey(const Key('ai-preview-target-pick-error')),
        findsOneWidget,
        reason: 'a thrown read is a failed list, not a list to pick from',
      );
      expect(
        find.byKey(const Key('ai-preview-target-pick-retry')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-target-pick-create')),
        findsNothing,
      );
      expect(repo.attachCalls, isEmpty);
      await tester.pump();
    });

    testWidgets('the failed block list\'s retry re-reads the list and opens '
        'the picker (CodeRabbit review of #857)', (tester) async {
      final blockNine = blockView(
        id: 'block-9',
        seasonId: 'season-2',
        number: 9,
      );
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
        seasonBlocksSequence: [
          () async => const Left<ProblemError, List<BlockView>>(
            ProblemError(code: 'transport.connectionTimeout'),
          ),
          () async => Right([blockNine]),
        ],
      );
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-preview-target-attach-pick')));
      await tester.pumpAndSettle();
      expect(
        find.byKey(const Key('ai-preview-target-pick-error')),
        findsOneWidget,
      );

      await tester.tap(find.byKey(const Key('ai-preview-target-pick-retry')));
      await tester.pumpAndSettle();

      expect(
        find.byKey(Key('ai-preview-target-pick-${blockNine.id}')),
        findsOneWidget,
        reason: 'the retry re-reads the list instead of giving up',
      );

      await tester.tap(
        find.byKey(Key('ai-preview-target-pick-${blockNine.id}')),
      );
      await tester.pumpAndSettle();
      expect(repo.attachCalls, [('job-1', blockNine.id)]);
      await tester.pump();
    });

    testWidgets('a block-less SCHEDULE preview still offers the target '
        'picker (review of #857)', (tester) async {
      // The reported defect: a schedule payload carries no script block and the
      // job has no target block yet, so every "nothing to summarise" early
      // return hid the only affordance that could name a target — the apply
      // stayed disabled with no way out. The actions must not depend on the
      // summary line.
      await setupContainer(
        previewValue: Right(_previewResponse(_preMergePayload())),
        targetSeasonId: 'season-2',
      );
      await pumpPreview(tester);

      expect(
        find.byKey(const Key('ai-preview-target-attach-pick')),
        findsOneWidget,
        reason: 'the picker is the only way to give this job a target',
      );
      expect(
        find.byKey(const Key('ai-preview-block-scope')),
        findsNothing,
        reason:
            'there is no block fact to summarise — and the card renders '
            'without one',
      );
      await tester.pump();
    });

    testWidgets('an attached target still states WHY it is locked once the '
        'job was applied (review of #857)', (tester) async {
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 1))),
        targetBlockNumber: 1,
        applied: true,
      );
      await pumpPreview(tester);

      expect(
        find.byKey(const Key('ai-preview-target-frozen')),
        findsOneWidget,
        reason:
            'a reviewer looking for the target action must learn why it '
            'is gone',
      );
      expect(
        find.byKey(const Key('ai-preview-target-attach-pick')),
        findsNothing,
      );
      await tester.pump();
    });

    testWidgets('a block-less script preview keeps its scope facts when the '
        'scope is rebuilt (review of #857)', (tester) async {
      // The screen rebuilds the scope from the payload + the job read; dropping
      // `targetSeasonId`/`applied` there made the actions believe the job never
      // had a target season, so they never rendered.
      await setupContainer(
        previewValue: Right(_previewResponse(_scriptPayload(blockNumber: 2))),
        targetSeasonId: 'season-2',
      );
      await pumpPreview(tester);

      expect(
        find.byKey(const Key('ai-preview-target-attach-pick')),
        findsOneWidget,
      );
      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-preview-block-scope')))
            .data,
        contains('2'),
        reason: 'the script block is still summarised',
      );
      await tester.pump();
    });

    testWidgets('unknown future kind strict-rejects with the stable '
        'degraded card (no guessed rendering)', (tester) async {
      await setupContainer(
        previewValue: const Left(
          ProblemError(code: 'ai_import.preview_kind_unknown'),
        ),
      );
      await pumpPreview(tester);
      expect(find.byKey(const Key('ai-preview-kind-unknown')), findsOneWidget);
      await tester.pump();
    });

    testWidgets('empty preview (404) renders the explicit no-preview state', (
      tester,
    ) async {
      await setupContainer(
        previewValue: const Left(
          ProblemError(code: 'ai_import.preview_missing', status: 404),
        ),
      );
      await pumpPreview(tester);
      expect(find.byKey(const Key('ai-preview-missing')), findsOneWidget);
      await tester.pump();
    });

    testWidgets('the script header states detected vs extracted and names the '
        'rebuilt rows (issue #758)', (tester) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _reconciledScriptPayload(
              detected: 57,
              extracted: 4,
              synthesized: 53,
            ),
          ),
        ),
      );
      await pumpPreview(tester);

      expect(
        find.text(
          '57 draft scene(s) · 57 detected · 4 extracted · '
          '53 rebuilt from document metadata',
        ),
        findsOneWidget,
      );
      await tester.pump();
    });

    testWidgets('a preview without reconciliation counters (pre-#758 payload) '
        'shows the row count only', (tester) async {
      await setupContainer();
      await pumpPreview(tester);

      expect(
        find.text('2 draft scene(s)'),
        findsOneWidget,
        reason: '0 detected means "not recorded", never a fabricated ratio',
      );
      await tester.pump();
    });

    testWidgets('the AI-extracted banner precedes the typed payload; the '
        'degraded card does NOT carry it (issue #538)', (tester) async {
      await setupContainer();
      await pumpPreview(tester);
      expect(find.byKey(const Key('ai-preview-ai-banner')), findsOneWidget);
      // The honest review note (no machine-verified confidence values) —
      // never fabricated per-row confidence chips (the wire has none).
      expect(find.textContaining('machine-extracted draft'), findsOneWidget);
      final bannerY = tester
          .getTopLeft(find.byKey(const Key('ai-preview-ai-banner')))
          .dy;
      final headerY = tester
          .getTopLeft(find.byKey(const Key('ai-preview-title')))
          .dy;
      expect(
        bannerY < headerY,
        isTrue,
        reason: 'the AI framing precedes the payload header in scroll order',
      );
    });

    testWidgets('a REFRESHED preview drops the review acknowledgement: the '
        'replacement rows cannot be applied unreviewed (issue #538 review)', (
      tester,
    ) async {
      await setupContainer(applyQueue: [Right(_outcome())]);
      await pumpPreview(tester);

      FilledButton submit() =>
          tester.widget<FilledButton>(find.byKey(const Key('ai-apply-submit')));

      // Acknowledge the CURRENT payload and dispatch it.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(submit().onPressed, isNotNull);
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-apply-outcome')), findsOneWidget);

      // A provider refresh replaces the payload with DIFFERENT rows at the
      // same element position (the unkeyed AiApplySection is reused). The
      // stale acknowledgement must not carry over to the new content.
      preview.value = Right(
        _previewResponse(
          AiPreviewPayload(
            (b) => b
              ..oneOf =
                  OneOf.fromValue3<
                    AiPreviewPayloadOneOf,
                    AiPreviewPayloadOneOf1,
                    AiPreviewPayloadOneOf2
                  >(
                    value: AiPreviewPayloadOneOf(
                      (b2) => b2
                        ..kind = AiPreviewPayloadOneOfKindEnum.script
                        ..data.replace(
                          ScriptContext(
                            (b3) => b3
                              ..scenes.replace([
                                _draft('fresh-1'),
                                _draft('fresh-2'),
                                _draft('fresh-3'),
                              ])
                              ..uncertainties.replace([]),
                          ),
                        ),
                    ),
                  ),
          ),
        ),
      );
      container.invalidate(aiPreviewProvider);
      await pumpPreview(tester);

      // The fresh rows seeded…
      expect(
        container.read(aiApplyControllerProvider('job-1')).rows,
        hasLength(3),
      );
      // …but the acknowledgement was reset: the dispatch is gated again.
      expect(
        submit().onPressed,
        isNull,
        reason: 'a replacement payload needs its own review acknowledgement',
      );
      expect(find.byKey(const Key('ai-apply-review-checkbox')), findsOneWidget);
      // Re-acknowledging unlocks exactly one further dispatch.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(submit().onPressed, isNotNull);
    });

    testWidgets('apply review acknowledgement: unchecked disabled, checked '
        'dispatches (issue #538)', (tester) async {
      await setupContainer(applyQueue: [Right(_outcome())]);
      await pumpPreview(tester);
      FilledButton submit() =>
          tester.widget<FilledButton>(find.byKey(const Key('ai-apply-submit')));
      expect(
        submit().onPressed,
        isNull,
        reason: 'context valid but the review ack is unchecked — disabled',
      );
      expect(find.byKey(const Key('ai-apply-review-checkbox')), findsOneWidget);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(
        submit().onPressed,
        isNotNull,
        reason: 'acknowledged — the single dispatch unlocks',
      );
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();
      // Acknowledgement adds no second dispatch: exactly one apply call.
      expect(repo.applyRequests, hasLength(1));
    });

    testWidgets('a null oneOf value renders the degraded card — never a '
        'build-time cast throw (review: OneOf.value is nullable)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            AiPreviewPayload(
              (b) => b
                ..oneOf =
                    OneOf.fromValue3<
                      AiPreviewPayloadOneOf,
                      AiPreviewPayloadOneOf1,
                      AiPreviewPayloadOneOf2
                    >(value: null, typeIndex: 0),
            ),
          ),
        ),
      );
      await pumpPreview(tester);
      expect(find.byKey(const Key('ai-preview-kind-unknown')), findsOneWidget);
      await tester.pump();
    });

    testWidgets('a refreshed payload RE-SEEDS the apply rows (review: '
        'stale draft_refs after a provider refresh)', (tester) async {
      await setupContainer(withPersistedContext: true);
      await pumpPreview(tester);
      expect(
        container.read(aiApplyControllerProvider('job-1')).rows,
        hasLength(2),
        reason: 'the script payload seeds two draft rows',
      );

      // The provider refresh delivers a NEW response at the SAME element
      // position — the seed must follow the payload identity.
      preview.value = Right(
        _previewResponse(
          AiPreviewPayload(
            (b) => b
              ..oneOf =
                  OneOf.fromValue3<
                    AiPreviewPayloadOneOf,
                    AiPreviewPayloadOneOf1,
                    AiPreviewPayloadOneOf2
                  >(
                    value: AiPreviewPayloadOneOf(
                      (b) => b
                        ..kind = AiPreviewPayloadOneOfKindEnum.script
                        ..data.replace(
                          ScriptContext(
                            (b) => b
                              ..title = 'Pilot (refreshed)'
                              ..scenes.replace([
                                _draft('draft-1'),
                                _draft('draft-2'),
                                _draft('draft-3'),
                              ])
                              ..uncertainties.replace([]),
                          ),
                        ),
                    ),
                  ),
          ),
        ),
      );
      container.invalidate(aiPreviewProvider);
      await pumpPreview(tester);

      // The refreshed row renders AND the apply rows followed (3 rows,
      // incl. the new draft-3) — never the stale 2-row seed.
      expect(find.byKey(const Key('ai-preview-row-draft-3')), findsOneWidget);
      expect(
        container.read(aiApplyControllerProvider('job-1')).rows,
        hasLength(3),
      );
      expect(
        container
            .read(aiApplyControllerProvider('job-1'))
            .rows
            .map((r) => r.draftRef),
        contains('draft-3'),
      );
      await tester.pump();
    });

    testWidgets('mixed decisions: Create + Update-from-picked + skip; the '
        'apply 200 renders the outcome summary', (tester) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            AiPreviewPayload(
              (b) => b
                ..oneOf =
                    OneOf.fromValue3<
                      AiPreviewPayloadOneOf,
                      AiPreviewPayloadOneOf1,
                      AiPreviewPayloadOneOf2
                    >(
                      value: AiPreviewPayloadOneOf(
                        (b) => b
                          ..kind = AiPreviewPayloadOneOfKindEnum.script
                          ..data.replace(
                            ScriptContext(
                              (b) => b
                                ..scenes.replace([
                                  _draft('draft-1'),
                                  _draft('draft-2'),
                                  _draft('draft-3'),
                                ])
                                ..uncertainties.replace(
                                  BuiltList(const <Uncertainty>[]),
                                ),
                            ),
                          ),
                      ),
                    ),
            ),
          ),
        ),
        applyQueue: [Right(_outcome())],
      );
      await pumpPreview(tester);

      // Mark draft-2 as Update (picker over the episode's existing
      // aggregates, ids + versions from the read DTOs).
      await tester.tap(find.byKey(const Key('ai-row-decision-draft-2')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-scene-pick-sc-9')));
      await tester.pumpAndSettle();
      expect(
        find.byKey(const Key('ai-preview-row-picked-draft-2')),
        findsOneWidget,
      );
      // Skip draft-3.
      await tester.tap(
        find.descendant(
          of: find.byKey(const Key('ai-row-decision-draft-3')),
          matching: find.text('Skip'),
        ),
      );
      await tester.pumpAndSettle();

      // NEW (issue #538): the acknowledgement gates the dispatch.
      expect(
        tester
            .widget<FilledButton>(find.byKey(const Key('ai-apply-submit')))
            .onPressed,
        isNull,
        reason: 'the dispatch stays gated until the ack is checked',
      );
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-apply-outcome')), findsOneWidget);
      expect(find.textContaining('Applied 2 draft(s)'), findsOneWidget);
      // The request carried exactly the acted-on rows.
      expect(repo.lastRequest!.mappings, hasLength(2));
      await tester.pump();
    });

    testWidgets('apply 403 renders the localized narrative', (tester) async {
      await setupContainer(
        applyQueue: [
          const Left(ProblemError(code: 'ai-import.forbidden', status: 403)),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();
      expect(
        find.textContaining('You do not have access to this AI import job'),
        findsOneWidget,
      );
      await tester.pump();
    });

    testWidgets('apply not-succeeded (409-class) renders the job-status '
        'path copy', (tester) async {
      await setupContainer(
        applyQueue: [
          const Left(
            ProblemError(
              code: 'ai_import.apply_job_not_succeeded',
              status: 409,
            ),
          ),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();
      expect(find.textContaining('check the job status'), findsOneWidget);
      await tester.pump();
    });

    // Task 7.4 (`ai-import` — the reviewer sees the extraction, its evidence,
    // and can veto it per row).
    testWidgets('a draft row with pieces lists them with their grounding '
        'quote, all accepted by default', (tester) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft(
                'draft-1',
                pieces: [
                  _piece('Renee Sanders', 'blue linen dress'),
                  _piece(
                    'Renee Sanders',
                    'leather coat',
                    quote: 'greift zum Ledermantel',
                  ),
                ],
              ),
            ]),
          ),
        ),
      );
      await pumpPreview(tester);

      expect(find.text('Outfits (2)'), findsOneWidget);
      expect(find.text('Renee Sanders: blue linen dress'), findsOneWidget);
      // The quote is visible NEXT TO the description so the reviewer can verify
      // the extraction without opening the document (spec `ai-import`).
      expect(find.text('Source: greift zum Ledermantel'), findsOneWidget);
      // Default state: both accepted, so no rejection marker anywhere.
      for (final ordinal in [0, 1]) {
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(Key('ai-preview-outfit-toggle-draft-1-$ordinal')),
              )
              .value,
          isTrue,
        );
        expect(
          find.byKey(Key('ai-preview-outfit-rejected-draft-1-$ordinal')),
          findsNothing,
        );
      }
    });

    testWidgets('rejecting ONE piece leaves the scene decision Create and '
        'marks only that piece rejected', (tester) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft(
                'draft-1',
                pieces: [
                  _piece('Renee Sanders', 'blue linen dress'),
                  _piece('Renee Sanders', 'leather coat'),
                ],
              ),
            ]),
          ),
        ),
        applyQueue: [
          Right(
            _outcome(
              appliedCount: 1,
              createdDays: 0,
              plannedSceneShoots: 0,
              createdCharacters: 1,
              createdPieces: 1,
            ),
          ),
        ],
      );
      await pumpPreview(tester);

      await tester.tap(
        find.byKey(const Key('ai-preview-outfit-toggle-draft-1-1')),
      );
      await tester.pumpAndSettle();

      expect(
        find.byKey(const Key('ai-preview-outfit-rejected-draft-1-1')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-outfit-rejected-draft-1-0')),
        findsNothing,
        reason: 'the veto is per piece row, not per scene',
      );
      // The scene row itself is still a Create (the piece veto did not touch
      // it) — the row stays actionable and accept_as_is is gone.
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-row-decision-draft-1')),
          matching: find.text('Create'),
        ),
        findsOneWidget,
      );
      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(state.acceptAsIs, isFalse);
      expect(state.editDistance, 1);

      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();

      // Only the REJECTED ordinal travels; the accepted one stays absent and
      // reads as accepted server-side.
      final mapping = repo.lastRequest!.mappings.single;
      expect(mapping.draftRef, 'draft-1');
      expect(mapping.outfitDecisions, hasLength(1));
      expect(mapping.outfitDecisions!.single.ordinal, 1);
      expect(mapping.outfitDecisions!.single.accepted, isFalse);
      // The scene was still created: the veto never drops the row.
      expect(mapping.decision.oneOf.value, 'Create');
    });

    testWidgets('a piece the apply could not bind is NAMED with a localized '
        'reason — a partial apply never reads as a full one', (tester) async {
      await setupContainer(
        applyQueue: [
          Right(
            _outcome(
              appliedCount: 1,
              createdDays: 0,
              plannedSceneShoots: 0,
              createdCharacters: 1,
              createdPieces: 1,
              unappliedOutfits: [
                UnappliedOutfit(
                  (b) => b
                    ..characterName = 'Renee Sanders'
                    ..draftRef = 'draft-1'
                    ..ordinal = 2
                    ..name = 'wedding dress'
                    ..reason = UnappliedOutfitReason.bindingRejected,
                ),
              ],
            ),
          ),
        ],
      );
      await pumpPreview(tester);
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('ai-apply-outcome')), findsOneWidget);
      // The script wording reports the figures/pieces/outfits it produced.
      expect(
        find.textContaining(
          'Applied 1 scene(s), 1 character(s), 1 piece(s), 0 outfit(s)',
        ),
        findsOneWidget,
      );
      expect(
        find.textContaining('Not applied: Renee Sanders – wedding dress'),
        findsOneWidget,
      );
      // Keyed on the typed wire enum, not on server prose.
      expect(
        find.textContaining('outfit created, binding to the shoot refused'),
        findsOneWidget,
      );
    });

    testWidgets('a piece the server DROPPED is visible as an uncertainty row '
        'and does NOT gate the apply (design D8)', (tester) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith(
              [_draft('draft-1')],
              uncertainties: [
                Uncertainty(
                  (u) => u
                    ..sceneIndex = 1
                    ..field = 'pieces'
                    // The exact note shape the worker writes (design D8): the
                    // stable reason slug first, then the dropped entry.
                    ..note =
                        'ungrounded_quote: piece of "Renee" '
                        '("ball gown") was dropped; row draft-1'
                    ..kind = UncertaintyKind.droppedRow,
                ),
              ],
            ),
          ),
        ),
      );
      await pumpPreview(tester);

      // The reviewer sees the MISSING entry (the note carries the stable reason
      // slug) instead of concluding the script named no costuming.
      expect(find.textContaining('Uncertainty (pieces)'), findsOneWidget);
      expect(find.textContaining('ungrounded_quote'), findsOneWidget);
      // `droppedRow` is information, not a gate: the apply stays dispatchable.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<FilledButton>(find.byKey(const Key('ai-apply-submit')))
            .onPressed,
        isNotNull,
        reason: 'a dropped piece row must not block the whole import',
      );
    });

    testWidgets('a preview whose episodes the target block does not have yet '
        'NAMES that blocker and provisions them in one tap — ticking the '
        'checkboxes alone must never leave the button inert (beta.59 report)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft('d1', episode: _episodeMeta(292, 'Auftakt')),
              _draft('d2', episode: _episodeMeta(293, null)),
            ]),
          ),
        ),
        applyQueue: [Right(_outcome())],
        withCacheDatabase: true,
        withEpisodeRepository: true,
        withJobBlockAnchor: true,
      );
      // The episodes the script names do not exist in the target block, and the
      // load-time creation that normally provisions them is refused — the state
      // the reviewer reported.
      episodesRepo.failCreate = true;
      await pumpPreview(tester);
      FilledButton submit() =>
          tester.widget<FilledButton>(find.byKey(const Key('ai-apply-submit')));

      // Ticking the review box leaves the button disabled (the groups are
      // unresolved) — that part is the intended rule.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(submit().onPressed, isNull);

      // …but now the card SAYS why, names the numbers and offers the one tap.
      expect(
        find.byKey(const Key('ai-apply-groups-unresolved')),
        findsOneWidget,
      );
      expect(find.textContaining('292, 293'), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-groups-resolve')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-groups-incomplete')), findsNothing);

      // One tap creates BOTH missing episodes in the job's block.
      episodesRepo.failCreate = false;
      await tester.tap(find.byKey(const Key('ai-apply-groups-resolve')));
      await tester.pumpAndSettle();
      expect(episodesRepo.createdNumbers, [292, 293]);

      // The notice is gone, the button is released and the dispatch carries
      // the created episodes as EXISTING targets.
      expect(find.byKey(const Key('ai-apply-groups-unresolved')), findsNothing);
      expect(submit().onPressed, isNotNull);
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();

      final groups = repo.lastRequest!.episodeGroups!;
      expect(groups, hasLength(2));
      expect(
        [
          for (final group in groups)
            group.target.oneOf.value is EpisodeTargetOneOf
                ? (group.target.oneOf.value as EpisodeTargetOneOf).kind
                : null,
        ],
        [
          EpisodeTargetOneOfKindEnum.existing,
          EpisodeTargetOneOfKindEnum.existing,
        ],
      );
    });

    testWidgets('script rows render GROUPED by draft episode with per-group '
        'targets; unmarked rows fall back to the picked target (issue #581)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft('d1', episode: _episodeMeta(3, 'Titel')),
              _draft('d2', episode: _episodeMeta(3, 'Titel')),
              _draft('d3', episode: _episodeMeta(5, null)),
              _draft('d4'),
            ]),
          ),
        ),
      );
      await pumpPreview(tester);

      // The episode-target area ("Ziel ändern") moved INTO the apply card,
      // ABOVE the dispatch button (user UX request, 2026-10-19): one target
      // header per group, labelled from the Ep.: marker, with the seeded
      // create-new target and the change affordance.
      expect(
        find.byKey(const Key('ai-preview-group-header-ep:3')),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-preview-group-header-ep:3')),
          matching: find.text('Episode 3 \u00b7 Titel'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-preview-group-header-ep:3')),
          matching: find.text('Create new: Episode 3 \u00b7 Titel'),
        ),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-group-header-ep:5')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-preview-group-target-change-ep:5')),
        findsOneWidget,
        reason: 'grouped rows carry the target selector',
      );
      // The headers render ABOVE the submit button in the card order.
      expect(
        find.byKey(const Key('ai-apply-group-target-ep:3')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-apply-group-target-ep:5')),
        findsOneWidget,
      );

      // Unmarked rows: no ungrouped header anymore — the picked target lives
      // in the apply card's context tile (the single-episode flow).
      expect(
        find.byKey(const Key('ai-preview-ungrouped-header')),
        findsNothing,
      );
      expect(find.byKey(const Key('ai-apply-context')), findsOneWidget);

      // UX rule (user report 2026-10-19): apply activates only when every
      // group RESOLVES to an episode — the seeded create targets do NOT
      // unlock the button, even with the review acknowledgement ticked.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      final submitBefore = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(
        submitBefore.onPressed,
        isNull,
        reason: 'unresolved create targets keep apply disabled',
      );
      // …and the rule is only half the contract (beta.59 report): a disabled
      // button must NAME its blocker instead of pretending nothing is wrong.
      // The card states the missing episode numbers and offers the one tap that
      // creates them, so "all boxes ticked, nothing happens" cannot recur.
      expect(
        find.byKey(const Key('ai-apply-groups-unresolved')),
        findsOneWidget,
        reason: 'the episode-side blocker must be on screen',
      );
      expect(
        find.textContaining('3, 5'),
        findsOneWidget,
        reason: 'the notice names the episode numbers, not just a count',
      );
      expect(
        find.byKey(const Key('ai-apply-groups-resolve')),
        findsOneWidget,
        reason: 'one tap provisions every missing episode',
      );
      // Resolving BOTH groups (as the in-preview creation would) unlocks it.
      final controller = container.read(
        aiApplyControllerProvider('job-1').notifier,
      );
      controller.adoptCreatedEpisode(
        'ep:3',
        episodeId: 'ep-3',
        number: 3,
        projectId: 'series-1',
        label: '3 \u00b7 Titel',
      );
      controller.adoptCreatedEpisode(
        'ep:5',
        episodeId: 'ep-5',
        number: 5,
        projectId: 'series-1',
      );
      await tester.pumpAndSettle();
      final submit = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(submit.onPressed, isNotNull);
      await tester.pump();
    });

    testWidgets('two groups on the same episode number NAME that contradiction '
        'and withhold the bulk action (a disabled button must never be silent)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft('d1', episode: _episodeMeta(3, 'Titel')),
              _draft('d2', episode: _episodeMeta(null, 'Sommer')),
            ]),
          ),
        ),
        withCacheDatabase: true,
        withEpisodeRepository: true,
        withJobBlockAnchor: true,
      );
      // The title-only group gets a number that the FIRST group already claims
      // — the client-side mirror of the backend's duplicate-number 422. Set
      // AFTER the preview seeded its rows (seeding resets group targets), and
      // with the load-time creation refused so BOTH groups stay on create.
      episodesRepo.failCreate = true;
      await pumpPreview(tester);
      container
          .read(aiApplyControllerProvider('job-1').notifier)
          .setGroupTarget(
            'ep-t:Sommer',
            const CreateEpisodeGroupTarget(number: 3, name: 'Sommer'),
          );
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();

      expect(
        tester
            .widget<FilledButton>(find.byKey(const Key('ai-apply-submit')))
            .onPressed,
        isNull,
        reason: 'a contradictory numbering must not dispatch',
      );
      expect(
        find.byKey(const Key('ai-apply-groups-duplicate')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-apply-groups-resolve')),
        findsNothing,
        reason:
            'creating one of the two would silently collapse both groups onto '
            'one episode — the reviewer has to fix the numbers',
      );
    });

    testWidgets('a title-only group gates the dispatch until the reviewer '
        'enters the wire-required number; the create editor pre-fills the '
        'heading and the dispatch carries episode_groups (issue #581)', (
      tester,
    ) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft('d1', episode: _episodeMeta(null, 'Sommer')),
            ]),
          ),
        ),
        applyQueue: [Right(_outcome(createdEpisodes: 1))],
      );
      await pumpPreview(tester);
      FilledButton submit() =>
          tester.widget<FilledButton>(find.byKey(const Key('ai-apply-submit')));

      // The marker had no number → the create target is incomplete → the
      // dispatch stays disabled even WITH the review acknowledgement.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      expect(
        submit().onPressed,
        isNull,
        reason:
            'a create target without its wire-required number must not '
            'dispatch',
      );

      // The create editor: number empty, name pre-filled from the heading.
      await tester.tap(
        find.byKey(const Key('ai-preview-group-target-change-ep-t:Sommer')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-group-target-create')));
      await tester.pumpAndSettle();
      final nameField = tester.widget<TextFormField>(
        find.byKey(const Key('ai-group-create-name')),
      );
      expect(nameField.controller!.text, 'Sommer');

      // An invalid number keeps the dialog open with its validation copy.
      await tester.enterText(
        find.byKey(const Key('ai-group-create-number')),
        'abc',
      );
      await tester.tap(find.byKey(const Key('ai-group-create-save')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-group-create-dialog')), findsOneWidget);

      // A valid number closes the dialog and sets the create INTENT; the
      // in-preview resolution then creates/adopts the episode. In this test
      // environment the resolution cannot reach a backend, so the UX rule
      // keeps apply DISABLED until the episode side is settled.
      await tester.enterText(
        find.byKey(const Key('ai-group-create-number')),
        '7',
      );
      await tester.tap(find.byKey(const Key('ai-group-create-save')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-group-create-dialog')), findsNothing);
      expect(
        submit().onPressed,
        isNull,
        reason: 'an unresolved create target keeps apply disabled',
      );
      // Sharpened (beta.59 report): a permanently disabled button is only
      // acceptable when the card NAMES what is missing. Here the number is
      // entered, so the group IS creatable — one tap would create it — and the
      // incomplete notice must NOT claim a missing number that was just set.
      expect(
        find.byKey(const Key('ai-apply-groups-unresolved')),
        findsOneWidget,
      );
      expect(find.byKey(const Key('ai-apply-groups-resolve')), findsOneWidget);
      expect(find.byKey(const Key('ai-apply-groups-incomplete')), findsNothing);

      // Resolution settles (as the in-preview creation does in production):
      // adopt the episode → apply unlocks and the dispatch carries the
      // group with kind EXISTING (the create-at-apply wire shape is no
      // longer reachable through the UI).
      container
          .read(aiApplyControllerProvider('job-1').notifier)
          .adoptCreatedEpisode(
            'ep-t:Sommer',
            episodeId: 'ep-7',
            number: 7,
            projectId: 'series-1',
            label: '7 \u00b7 Sommer',
          );
      await tester.pumpAndSettle();
      expect(submit().onPressed, isNotNull);

      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();

      final groups = repo.lastRequest!.episodeGroups!;
      expect(groups, hasLength(1));
      expect(groups.single.episodeRef, 'ep-t:Sommer');
      final target = groups.single.target.oneOf.value as EpisodeTargetOneOf;
      expect(target.episodeId, 'ep-7');
      expect(target.kind, EpisodeTargetOneOfKindEnum.existing);
      expect(repo.lastRequest!.editDistance, 1);
      expect(repo.lastRequest!.acceptAsIs, isFalse);
    });

    testWidgets('switching a group to an EXISTING episode picks from the read '
        'DTOs and sends kind existing (issue #581)', (tester) async {
      await setupContainer(
        previewValue: Right(
          _previewResponse(
            _scriptPayloadWith([
              _draft('d1', episode: _episodeMeta(3, 'Titel')),
            ]),
          ),
        ),
        applyQueue: [Right(_outcome())],
        withCacheDatabase: true,
      );
      // Seed the cache the picker's legacy cache-wide fallback reads (the
      // job fixture carries no block scope).
      await EpisodeCacheDao(db)
          .upsert(_cachedEpisode('ep-9'), DateTime.utc(2026, 1, 1));
      await pumpPreview(tester);

      await tester.tap(
        find.byKey(const Key('ai-preview-group-target-change-ep:3')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-group-target-pick-existing')));
      await tester.pumpAndSettle();
      // The picker lists the cached episode; ids come from the read DTO.
      await tester.tap(find.byKey(const Key('ai-episode-pick-ep-9')));
      await tester.pumpAndSettle();

      // The group header's target label AND the apply card's summary line
      // both reflect the pick.
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-preview-group-header-ep:3')),
          matching: find.text('Existing episode: Episode 2'),
        ),
        findsOneWidget,
      );
      final summary = tester.widget<Text>(
        find.byKey(const Key('ai-apply-group-target-ep:3')),
      );
      expect(summary.data, contains('Existing episode: Episode 2'));

      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pumpAndSettle();

      final groups = repo.lastRequest!.episodeGroups!;
      expect(groups, hasLength(1));
      expect(groups.single.episodeRef, 'ep:3');
      final target = groups.single.target.oneOf.value as EpisodeTargetOneOf;
      expect(target.episodeId, 'ep-9');
      expect(target.kind, EpisodeTargetOneOfKindEnum.existing);
    });

    group('cast legend & shot suffixes (issue #969)', () {
      /// The legend fixture's `ROLLEN` tile, expanded (one pump for the tap,
      /// one for the 200 ms `ExpansionTile` animation — no `pumpAndSettle`,
      /// which the apply card's fire-and-forget work can keep busy).
      Future<void> expandLegend(WidgetTester tester) async {
        await tester.tap(find.byKey(const Key('ai-preview-cast-legend-tile')));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 400));
      }

      testWidgets('a payload WITHOUT the additive fields renders exactly as '
          'before — no legend card, no chips (pre-[P4] preview)', (
        tester,
      ) async {
        await setupContainer(
          previewValue: Right(
            _previewResponse(
              _legendSchedulePayload(rows: [_scheduleRow('row-1')]),
            ),
          ),
        );
        await pumpPreview(tester);

        // Absent legend: nothing at all — never a placeholder card and never
        // a "no legend" sentence (the issue's noise-suppression doctrine).
        expect(find.byKey(const Key('ai-preview-cast-legend')), findsNothing);
        // A row whose `castRefs`/`shotSuffix` are absent carries no chip.
        expect(
          find.byWidgetPredicate(
            (widget) =>
                widget.key is ValueKey<String> &&
                (widget.key! as ValueKey<String>).value.startsWith(
                  'ai-preview-cast-ref-',
                ),
          ),
          findsNothing,
        );
        expect(
          find.byWidgetPredicate(
            (widget) =>
                widget.key is ValueKey<String> &&
                (widget.key! as ValueKey<String>).value.startsWith(
                  'ai-preview-shot-suffix-',
                ),
          ),
          findsNothing,
        );
        // The row itself still renders its plain label.
        expect(find.textContaining('row-1'), findsWidgets);
      });

      testWidgets('the legend renders COLLAPSED, sorted numerically, and '
          'reveals code + name + modifier badge on expand', (tester) async {
        await setupContainer(
          previewValue: Right(
            _previewResponse(_legendSchedulePayload(legend: _castLegend())),
          ),
        );
        await pumpPreview(tester);

        expect(find.byKey(const Key('ai-preview-cast-legend')), findsOneWidget);
        // The collapsed tile states the entry count…
        expect(find.text('ROLLEN legend · 4 entries'), findsOneWidget);
        // …and none of the entries: an expanded ~35-entry legend would bury
        // the rows it explains.
        expect(
          find.byKey(const Key('ai-preview-cast-legend-entry-2')),
          findsNothing,
        );

        await expandLegend(tester);

        expect(
          find.byKey(const Key('ai-preview-cast-legend-entry-2')),
          findsOneWidget,
        );
        // Scoped to the legend card: the same names appear on the rows'
        // cast pills, which is the whole point of the legend.
        Finder inLegend(String text) => find.descendant(
          of: find.byKey(const Key('ai-preview-cast-legend')),
          matching: find.text(text),
        );
        expect(inLegend('Ben Ahlbeck'), findsOneWidget);
        // The production modifier vocabulary of the extraction prompt.
        expect(inLegend('Dummy'), findsOneWidget);
        expect(inLegend('Voice only'), findsOneWidget);
        expect(inLegend('(OT)'), findsOneWidget);
        // NUMERIC order, not string order: `2` and `33` precede `1040`.
        double topOf(String code) => tester
            .getTopLeft(find.byKey(Key('ai-preview-cast-legend-entry-$code')))
            .dy;
        expect(topOf('2'), lessThan(topOf('33')));
        expect(topOf('33'), lessThan(topOf('150')));
        expect(topOf('150'), lessThan(topOf('1040')));
      });

      testWidgets('an EMPTY legend map renders no legend card either '
          '(issue #969)', (tester) async {
        await setupContainer(
          previewValue: Right(
            _previewResponse(
              _legendSchedulePayload(
                legend: BuiltMap<String, ScheduleLegendEntry>(),
              ),
            ),
          ),
        );
        await pumpPreview(tester);

        expect(find.byKey(const Key('ai-preview-cast-legend')), findsNothing);
      });

      testWidgets('pre-merge schedule rows show their RESOLVED cast and their '
          'shot suffix; an unresolved row shows no chip', (tester) async {
        await setupContainer(
          previewValue: Right(
            _previewResponse(_legendSchedulePayload(legend: _castLegend())),
          ),
        );
        await pumpPreview(tester);

        // `300.37` resolved codes 2 and 150.
        expect(
          find.byKey(const Key('ai-preview-cast-ref-300.37-2')),
          findsOneWidget,
        );
        expect(
          find.byKey(const Key('ai-preview-cast-ref-300.37-150')),
          findsOneWidget,
        );
        // `300.37N` is a pick-up/insert shot of Scene 37.
        expect(
          find.byKey(const Key('ai-preview-shot-suffix-300.37N')),
          findsOneWidget,
        );
        expect(
          find.byKey(const Key('ai-preview-shot-suffix-300.37')),
          findsNothing,
        );
        // `300.38` resolved nothing: the server drops unknown codes, so the
        // row renders NO chip — never an "unknown cast" warning.
        expect(
          find.byWidgetPredicate(
            (widget) =>
                widget.key is ValueKey<String> &&
                (widget.key! as ValueKey<String>).value.startsWith(
                  'ai-preview-cast-ref-300.38',
                ),
          ),
          findsNothing,
        );
      });

      testWidgets('a long character name WRAPS inside its pill instead of '
          'concealing the role modifier on a narrow phone (issue #969)', (
        tester,
      ) async {
        await setupContainer(
          previewValue: Right(
            _previewResponse(
              _legendSchedulePayload(
                legend: _castLegend(),
                rows: [
                  _castScheduleRow(
                    '300.37',
                    castRefs: [
                      _castMember(
                        '1040',
                        'Rafael Maximilian Schmitz-von Hartenstein',
                        modifier: ScheduleRoleModifier.voiceOnly,
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
        );
        // The narrowest supported Android width: a name this long plus its
        // badge cannot fit on one line, so the pill's own `Row` has to give
        // the name a bounded width and let the text wrap.
        tester.view.physicalSize = const Size(360, 900);
        tester.view.devicePixelRatio = 1.0;
        addTearDown(tester.view.reset);
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const MaterialApp(home: AiPreviewScreen(jobId: 'job-1')),
          ),
        );
        for (var i = 0; i < 6; i++) {
          await tester.pump(const Duration(milliseconds: 10));
        }

        // No `RenderFlex overflowed` — the name is bounded, not unbounded.
        expect(tester.takeException(), isNull);
        expect(
          find.byKey(const Key('ai-preview-cast-ref-300.37-1040')),
          findsOneWidget,
        );
        expect(
          find.text('Rafael Maximilian Schmitz-von Hartenstein'),
          findsOneWidget,
        );
        // The badge survives next to the wrapped name: the modifier is never
        // concealed by a long name.
        expect(find.text('Voice only'), findsOneWidget);
      });

      testWidgets('the merge review makes the Scene-37 double row readable: '
          '300.37 and 300.37N, each with its own cast (issue #969)', (
        tester,
      ) async {
        // Disposed in the body: the framework verifies semantics handles
        // before any `addTearDown` callback runs.
        final semantics = tester.ensureSemantics();
        try {
          await setupContainer(
            previewValue: Right(_previewResponse(_mergedCastPayload())),
          );
          await pumpPreview(tester);
          // The viewport drops off-screen subtrees from the SEMANTICS tree
          // (the widget finders below still reach them), so the chips must be
          // scrolled in before their accessible names can be asserted.
          await tester.scrollUntilVisible(
            find.byKey(const Key('ai-preview-shoot-row-300.37N')),
            200,
            scrollable: find.byType(Scrollable).first,
          );
          await tester.pump();

          // Both rows of the scene are named, so "two rows for scene 37" has an
          // answer instead of looking like a duplicate.
          expect(
            find.byKey(const Key('ai-preview-shoot-row-300.37')),
            findsOneWidget,
          );
          expect(
            find.byKey(const Key('ai-preview-shoot-row-300.37N')),
            findsOneWidget,
          );
          // ONLY the pick-up row carries the suffix chip.
          expect(
            find.byKey(const Key('ai-preview-shot-suffix-300.37N')),
            findsOneWidget,
          );
          expect(
            find.byKey(const Key('ai-preview-shot-suffix-300.37')),
            findsNothing,
          );
          // Per-row resolved cast: Ben + Zoe on the main shoot, Rafael on the
          // pick-up.
          expect(
            find.byKey(const Key('ai-preview-cast-ref-300.37-2')),
            findsOneWidget,
          );
          expect(
            find.byKey(const Key('ai-preview-cast-ref-300.37N-1040')),
            findsOneWidget,
          );
          expect(find.text('Rafael Schmitz'), findsOneWidget);
          // The badge states the modifier AND its meaning to a screen reader —
          // the container colour is reinforcement, not the only carrier. The
          // assertions read the WIRING (`Semantics.properties`): the viewport
          // keeps off-screen sub-trees out of the semantics NODE tree, so a
          // node-based finder cannot see a chip below the fold.
          bool Function(Widget) labelled(String label) =>
              (widget) =>
                  widget is Semantics && widget.properties.label == label;
          expect(
            find.byWidgetPredicate(
              labelled('Voice only · role modifier stated by the schedule'),
            ),
            findsOneWidget,
          );
          expect(
            find.byWidgetPredicate(labelled('Shot N · pick-up or insert shot')),
            findsOneWidget,
          );
        } finally {
          semantics.dispose();
        }
      });
    });

    group('goldens (4.4): merged preview {light,dark}×{android,macos}', () {
      Future<void> pumpGolden(
        WidgetTester tester, {
        required String golden,
        required ThemeMode mode,
        required TargetPlatform platform,
      }) async {
        try {
          debugDefaultTargetPlatformOverride = platform;
          tester.view.physicalSize = const Size(800, 1400);
          tester.view.devicePixelRatio = 1.0;
          addTearDown(tester.view.reset);
          await tester.pumpWidget(
            UncontrolledProviderScope(
              container: container,
              child: MaterialApp(
                theme: ThemeData.light(),
                darkTheme: ThemeData.dark(),
                themeMode: mode,
                home: const AiPreviewScreen(jobId: 'job-1'),
              ),
            ),
          );
          for (var i = 0; i < 8; i++) {
            await tester.pump(const Duration(milliseconds: 10));
          }
          await expectLater(
            find.byType(AiPreviewScreen),
            matchesGoldenFile('goldens/$golden'),
          );
        } finally {
          debugDefaultTargetPlatformOverride = null;
        }
      }

      testWidgets('merged golden light android', (tester) async {
        await setupContainer(
          previewValue: Right(_previewResponse(_mergedPayload())),
        );
        await pumpGolden(
          tester,
          golden: 'ai_preview_merged_light_android.png',
          mode: ThemeMode.light,
          platform: TargetPlatform.android,
        );
      });

      testWidgets('merged golden dark android', (tester) async {
        await setupContainer(
          previewValue: Right(_previewResponse(_mergedPayload())),
        );
        await pumpGolden(
          tester,
          golden: 'ai_preview_merged_dark_android.png',
          mode: ThemeMode.dark,
          platform: TargetPlatform.android,
        );
      });

      testWidgets('merged golden light macos', (tester) async {
        await setupContainer(
          previewValue: Right(_previewResponse(_mergedPayload())),
        );
        await pumpGolden(
          tester,
          golden: 'ai_preview_merged_light_macos.png',
          mode: ThemeMode.light,
          platform: TargetPlatform.macOS,
        );
      });

      testWidgets('merged golden dark macos', (tester) async {
        await setupContainer(
          previewValue: Right(_previewResponse(_mergedPayload())),
        );
        await pumpGolden(
          tester,
          golden: 'ai_preview_merged_dark_macos.png',
          mode: ThemeMode.dark,
          platform: TargetPlatform.macOS,
        );
      });
    });

    group('goldens (issue #969): cast legend + shot suffix {light,dark}', () {
      /// One `AiPreviewScreen` capture, optionally after expanding the legend
      /// and/or scrolling a merged scene's schedule rows into the viewport. A
      /// fixed pump budget instead of `pumpAndSettle`, like the 4.4 goldens:
      /// the apply card's fire-and-forget work can keep the tree busy.
      Future<void> pumpGolden(
        WidgetTester tester, {
        required String golden,
        required ThemeMode mode,
        bool expandLegend = false,
        String? scrollTo,
      }) async {
        try {
          debugDefaultTargetPlatformOverride = TargetPlatform.android;
          tester.view.physicalSize = const Size(800, 1400);
          tester.view.devicePixelRatio = 1.0;
          addTearDown(tester.view.reset);
          await tester.pumpWidget(
            UncontrolledProviderScope(
              container: container,
              child: MaterialApp(
                theme: ThemeData.light(),
                darkTheme: ThemeData.dark(),
                themeMode: mode,
                // Goldens use the German TEMPLATE locale (AGENTS.md §9).
                // Without the delegates `l10nOf` falls back to
                // `AppLocalizationsEn`, so the baseline would pin English
                // copy and never see the German layout a phone renders.
                locale: const Locale('de'),
                supportedLocales: const [Locale('en'), Locale('de')],
                localizationsDelegates: appLocalizationsDelegates,
                home: const AiPreviewScreen(jobId: 'job-1'),
              ),
            ),
          );
          for (var i = 0; i < 8; i++) {
            await tester.pump(const Duration(milliseconds: 10));
          }
          if (expandLegend) {
            await tester.tap(
              find.byKey(const Key('ai-preview-cast-legend-tile')),
            );
            await tester.pump();
            await tester.pump(const Duration(milliseconds: 400));
          }
          if (scrollTo != null) {
            await tester.scrollUntilVisible(
              find.byKey(Key(scrollTo)),
              200,
              scrollable: find.byType(Scrollable).first,
            );
            await tester.pump();
            await tester.pump(const Duration(milliseconds: 200));
          }
          await expectLater(
            find.byType(AiPreviewScreen),
            matchesGoldenFile('goldens/$golden'),
          );
        } finally {
          debugDefaultTargetPlatformOverride = null;
        }
      }

      for (final (mode, suffix) in [
        (ThemeMode.light, 'light'),
        (ThemeMode.dark, 'dark'),
      ]) {
        testWidgets('cast legend golden $suffix android', (tester) async {
          await setupContainer(
            previewValue: Right(
              _previewResponse(_legendSchedulePayload(legend: _castLegend())),
            ),
          );
          await pumpGolden(
            tester,
            golden: 'ai_preview_cast_legend_${suffix}_android.png',
            mode: mode,
            expandLegend: true,
          );
        });

        testWidgets('merged cast + suffix golden $suffix android', (
          tester,
        ) async {
          await setupContainer(
            previewValue: Right(_previewResponse(_mergedCastPayload())),
          );
          await pumpGolden(
            tester,
            golden: 'ai_preview_merged_cast_${suffix}_android.png',
            mode: mode,
            scrollTo: 'ai-preview-shoot-row-300.37N',
          );
        });
      }
    });
  });

  // =========================================================================
  // Issue #663: blocking-uncertainty acknowledgements + dedicated gate codes
  // =========================================================================

  group('Uncertainty acknowledgements (controller)', () {
    late CacheDatabase db;
    late AiImportJobsCacheDao dao;
    late ProviderContainer container;

    setUp(() async {
      db = CacheDatabase(NativeDatabase.memory());
      dao = AiImportJobsCacheDao(db);
      container = ProviderContainer(
        overrides: [
          appConfigProvider.overrideWithValue(devAuthConfig),
          aiImportRepositoryProvider.overrideWithValue(
            FakeAiImportRepository(BreakdownApi(), dao),
          ),
          reconciliationSchedulerProvider.overrideWith(
            (ref) => const _ImmediateScheduler(),
          ),
        ],
      );
      addTearDown(container.dispose);
      addTearDown(db.close);
    });

    AiApplyController controller() =>
        container.read(aiApplyControllerProvider('job-1').notifier);

    test('a blocking uncertainty gates apply until acknowledged; '
        'dropped_row never gates', () {
      controller().seedRows(
        const [PreviewRow(draftRef: 'd1', label: 'A')],
        const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
        uncertainties: [
          _blockingUncertainty(),
          Uncertainty(
            (u) => u
              ..sceneIndex = 0
              ..field = 'piece'
              ..note = 'dropped'
              ..kind = UncertaintyKind.droppedRow,
          ),
        ],
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      // Only the field_ambiguity is blocking — the advisory dropped_row is
      // filtered at seed time.
      expect(state.blockingUncertainties, hasLength(1));
      expect(state.hasUnacknowledgedBlockers, isTrue);
      expect(controller().canApply, isFalse);

      controller().acknowledgeUncertainty(0, 'location', true);
      expect(
        container
            .read(aiApplyControllerProvider('job-1'))
            .hasUnacknowledgedBlockers,
        isFalse,
      );
      expect(controller().canApply, isTrue);

      // Revoking re-gates.
      controller().acknowledgeUncertainty(0, 'location', false);
      expect(controller().canApply, isFalse);
    });

    test('acknowledgements map to the wire entries in preview order', () {
      controller().seedRows(
        const [PreviewRow(draftRef: 'd1', label: 'A')],
        const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
        uncertainties: [_blockingUncertainty()],
      );
      controller().acknowledgeUncertainty(0, 'location', true);

      final acks = container
          .read(aiApplyControllerProvider('job-1'))
          .buildAcknowledgements();
      expect(acks, hasLength(1));
      expect(acks.first.sceneIndex, 0);
      expect(acks.first.field, 'location');
    });

    test('repeated (scene_index, field) blockers collapse to one decision and '
        'ONE wire acknowledgement (issue #821)', () {
      // The live shape that produced the opaque 422: several blocking entries
      // for one pair. The backend acknowledges by pair, so the client must
      // never emit the pair twice.
      controller().seedRows(
        const [PreviewRow(draftRef: 'd1', label: 'A')],
        const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
        uncertainties: [
          _blockingUncertainty(note: 'Ambiguous stage'),
          _blockingUncertainty(note: 'Second guess at the stage'),
          _blockingUncertainty(note: 'Third guess at the stage'),
          _blockingUncertainty(sceneIndex: 1, field: 'episode', note: 'Ep?'),
        ],
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      // Four entries, TWO decisions.
      expect(state.blockingUncertainties, hasLength(4));
      expect(state.blockingUncertaintyGroups, hasLength(2));
      expect(state.blockingUncertaintyGroups.first.entries, hasLength(3));
      expect(
        state.blockingUncertaintyGroups.first.note,
        'Ambiguous stage',
        reason: 'the first entry supplies the panel prose',
      );
      expect(state.hasUnacknowledgedBlockers, isTrue);
      expect(controller().canApply, isFalse);
      expect(state.buildAcknowledgements(), isEmpty);

      // Acknowledging the pair resolves ALL of its entries at once, but the
      // second pair still gates the apply.
      controller().acknowledgeUncertainty(0, 'location', true);
      expect(
        container
            .read(aiApplyControllerProvider('job-1'))
            .hasUnacknowledgedBlockers,
        isTrue,
      );
      controller().acknowledgeUncertainty(1, 'episode', true);
      expect(controller().canApply, isTrue);

      final acks = container
          .read(aiApplyControllerProvider('job-1'))
          .buildAcknowledgements();
      final pairs = [
        for (final ack in acks) '${ack.sceneIndex}\u0000${ack.field}',
      ];
      expect(pairs, ['0\u0000location', '1\u0000episode']);
      expect(
        pairs.toSet(),
        hasLength(pairs.length),
        reason: 'the apply request never carries a pair twice',
      );
    });

    test('apply-blocked copy branches + extension parsing', () {
      const error = ProblemError(
        code: 'ai-import.apply-blocked',
        status: 409,
        extensions: {
          'blocking_uncertainties': [
            {
              'kind': 'field_ambiguity',
              'scene_index': 3,
              'field': 'location',
              'note': 'unclear',
              'suggested_value': null,
            },
            {'garbage': true},
          ],
        },
      );
      expect(
        aiApplyErrorCopy(lookupAppLocalizations(const Locale('en')), error),
        contains('unresolved review questions'),
      );
      final items = blockingUncertaintyItems(error);
      expect(items, hasLength(1));
      expect(items.single, (3, 'location', 'unclear'));
      // An unrecognized shape degrades to no items, never a throw.
      expect(
        blockingUncertaintyItems(
          const ProblemError(code: 'ai-import.apply-blocked'),
        ),
        isEmpty,
      );
    });

    test('episodeNumberConflict parses the 409 extensions; other codes and '
        'missing extensions degrade to null', () {
      expect(
        episodeNumberConflict(
          const ProblemError(
            code: 'episode.number-already-exists',
            status: 409,
            extensions: {'existing_episode_id': 'ep-existing', 'number': 7},
          ),
        ),
        ('ep-existing', 7),
      );
      expect(
        episodeNumberConflict(
          const ProblemError(code: 'episode.number-already-exists'),
        ),
        isNull,
        reason: 'an older backend without the extension degrades to null',
      );
      expect(
        episodeNumberConflict(const ProblemError(code: 'domain.conflict')),
        isNull,
      );
    });

    test('groupRefsForCreateNumber finds the group whose create target '
        'carries the colliding number', () {
      controller().seedRows([
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          episode: DraftEpisode(
            (b) => b
              ..number = 7
              ..title = 'Sieben',
          ),
        ),
        PreviewRow(
          draftRef: 'd2',
          label: 'B',
          episode: DraftEpisode((b) => b..number = 8),
        ),
      ], const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'));
      // Explicit picks for BOTH groups; the seeded defaults would equal the
      // marker numbers anyway — an explicit pick keeps the test independent
      // of the default derivation.
      controller().setGroupTarget(
        'ep:7',
        const CreateEpisodeGroupTarget(number: 7, name: 'Sieben'),
      );
      controller().setGroupTarget(
        'ep:8',
        const CreateEpisodeGroupTarget(number: 8),
      );
      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(groupRefsForCreateNumber(state, 7), ['ep:7']);
      expect(groupRefsForCreateNumber(state, 9), isEmpty);
    });

    test('resolveGroupDefaults seeds assign-existing for numbers that '
        'already exist and leaves missing numbers on the create default', () {
      controller().seedRows([
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          episode: _episodeMeta(7, 'Sieben'),
        ),
        PreviewRow(draftRef: 'd2', label: 'B', episode: _episodeMeta(8, null)),
      ], const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'));

      controller().resolveGroupDefaults([_cachedEpisode('ep-294', number: 7)]);

      final state = container.read(aiApplyControllerProvider('job-1'));
      // 7 exists in the project → the group defaults to assign-EXISTING (no
      // 409 recovery dance for an episode the reviewer already created).
      final target = state.targetFor('ep:7');
      expect(target, isA<ExistingEpisodeGroupTarget>());
      expect((target as ExistingEpisodeGroupTarget).episodeId, 'ep-294');
      // 8 does not exist → NO explicit target (the seeded create-new default
      // stays; apply creates it, titled from the document heading).
      expect(state.groupTargets.containsKey('ep:8'), isFalse);
    });

    test('resolveGroupDefaults never overrides an explicit reviewer pick', () {
      controller().seedRows([
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          episode: _episodeMeta(7, 'Sieben'),
        ),
      ], const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'));
      controller().setGroupTarget(
        'ep:7',
        const CreateEpisodeGroupTarget(number: 7, name: 'Anders'),
      );

      controller().resolveGroupDefaults([
        _cachedEpisode('ep-294', number: 7),
      ], jobBlockId: 'block-1');

      final state = container.read(aiApplyControllerProvider('job-1'));
      final target = state.targetFor('ep:7');
      expect(target, isA<CreateEpisodeGroupTarget>());
      expect((target as CreateEpisodeGroupTarget).name, 'Anders');
    });

    test('resolveGroupDefaults moves the context to the first matched '
        'job-block episode when no ungrouped rows exist (CodeRabbit '
        'review: the remembered context could point into another block)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(7, null),
          ),
        ],
        // Remembered context from ANOTHER block — apply() would send its
        // episode id and the backend cross-block guard would 403 forever.
        const AiJobContext(
          episodeId: 'other-block-ep',
          projectId: 'series-1',
          blockId: 'other-block',
        ),
      );

      controller().resolveGroupDefaults([
        _cachedEpisode('ep-294', number: 7),
      ], jobBlockId: 'block-1');

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(state.context?.episodeId, 'ep-294');
      expect(state.context?.blockId, 'block-1');
      expect(state.context?.projectId, 'series-1');
    });

    test('resolveGroupDefaults keeps the remembered context for MIXED '
        'imports (ungrouped rows apply to it)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(7, null),
          ),
          // No episode metadata → applies to the TOP-LEVEL context.
          const PreviewRow(draftRef: 'd2', label: 'B'),
        ],
        const AiJobContext(
          episodeId: 'other-block-ep',
          projectId: 'series-1',
          blockId: 'other-block',
        ),
      );

      controller().resolveGroupDefaults([
        _cachedEpisode('ep-294', number: 7),
      ], jobBlockId: 'block-1');

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(state.context?.episodeId, 'other-block-ep');
    });

    test('adoptCreatedEpisode flips the group to assign-existing and moves '
        'the context into the created (job-block) episode', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );

      controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
        label: '294 \u00b7 Freundschaft',
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      final target = state.targetFor('ep:294');
      expect(target, isA<ExistingEpisodeGroupTarget>());
      expect((target as ExistingEpisodeGroupTarget).episodeId, 'ep-294');
      // The apply context moved to the created episode — it lives in the
      // job's block, so the apply's cross-block IDOR guard passes even when
      // the job's block had ZERO episodes before (the 294.pdf flow).
      expect(state.context?.episodeId, 'ep-294');
      expect(state.context?.blockId, 'job-block');
      expect(state.hasCompleteGroupTargets, isTrue);
    });

    test('adoptCreatedEpisode does NOT overwrite a target the reviewer '
        'changed while that group was being resolved (CodeRabbit review, '
        'PR #951: the per-group "Ziel ändern" button stays enabled during '
        'the bulk resolution)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );
      // The target the resolution STARTED from — the seeded create default,
      // which `targetFor` re-DERIVES on every read (hence value equality).
      final resolving = controller().state.targetFor('ep:294');
      expect(resolving, isA<CreateEpisodeGroupTarget>());

      // The reviewer re-points the group mid-flight.
      controller().setGroupTarget(
        'ep:294',
        const ExistingEpisodeGroupTarget(episodeId: 'picked-ep', label: '294'),
      );

      final adopted = controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
        onlyIfCurrentTarget: resolving,
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(adopted, isFalse, reason: 'the write is skipped, not applied');
      expect(
        (state.targetFor('ep:294') as ExistingEpisodeGroupTarget).episodeId,
        'picked-ep',
        reason: 'the reviewer\'s pick wins over the resolution it superseded',
      );
      expect(
        state.context?.episodeId,
        'other-ep',
        reason: 'a skipped adoption must not move the apply context either',
      );
    });

    test('adoptCreatedEpisode writes when the group still carries the target '
        'the resolution started from (CodeRabbit review, PR #951)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );

      final adopted = controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
        // The seeded default, re-derived by value — an unchanged group.
        onlyIfCurrentTarget: controller().state.targetFor('ep:294'),
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(adopted, isTrue);
      expect(
        (state.targetFor('ep:294') as ExistingEpisodeGroupTarget).episodeId,
        'ep-294',
      );
      expect(state.context?.episodeId, 'ep-294');
    });

    test('adoptCreatedEpisode clears a stale resolution error (CodeRabbit '
        'review: the card must not keep saying the creation failed next to '
        'an enabled apply button)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );
      controller().setCommandError(
        const ProblemError(code: 'ai_import.episode_create_failed'),
      );

      controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(
        state.commandError,
        isNull,
        reason: 'the successful adoption disproves the transient failure',
      );
    });

    test('adoptCreatedEpisode KEEPS the cross-block refusal while another '
        'group is still unresolved (the conflict may belong to it)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
          PreviewRow(
            draftRef: 'd2',
            label: 'B',
            episode: _episodeMeta(5, null),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );
      controller().setCommandError(
        const ProblemError(code: 'ai_import.episode_number_other_block'),
      );

      controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(
        state.commandError?.code,
        'ai_import.episode_number_other_block',
        reason: 'group ep:5 is still unresolved — the conflict may be its',
      );
    });

    test('adoptCreatedEpisode clears the cross-block refusal once it '
        'resolves the LAST unresolved group', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
          PreviewRow(
            draftRef: 'd2',
            label: 'B',
            episode: _episodeMeta(5, null),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );
      controller().setCommandError(
        const ProblemError(code: 'ai_import.episode_number_other_block'),
      );
      controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
      );

      // Last unresolved group adopted → no group can still carry the
      // conflict (every resolved episode lives in the job's block).
      controller().adoptCreatedEpisode(
        'ep:5',
        episodeId: 'ep-5',
        number: 5,
        projectId: 'series-1',
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(state.commandError, isNull);
    });

    test('adoptCreatedEpisode keeps UNRELATED errors (apply gates, 403s)', () {
      controller().seedRows(
        [
          PreviewRow(
            draftRef: 'd1',
            label: 'A',
            episode: _episodeMeta(294, 'Freundschaft'),
          ),
        ],
        const AiJobContext(
          episodeId: 'other-ep',
          projectId: 'series-1',
          blockId: 'job-block',
        ),
      );
      controller().setCommandError(
        const ProblemError(code: 'ai-import.forbidden'),
      );

      controller().adoptCreatedEpisode(
        'ep:294',
        episodeId: 'ep-294',
        number: 294,
        projectId: 'series-1',
      );

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(state.commandError?.code, 'ai-import.forbidden');
    });

    test('resolveGroupDefaults does NOT adopt a same-number episode from '
        'a DIFFERENT block (the apply IDOR guard would 403 forever)', () {
      controller().seedRows([
        PreviewRow(
          draftRef: 'd1',
          label: 'A',
          episode: _episodeMeta(294, 'Freundschaft'),
        ),
      ], const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'));

      // Episode 294 exists — but in another block than the job's.
      controller().resolveGroupDefaults([
        _cachedEpisode('ep-294', number: 294),
      ], jobBlockId: 'job-block');

      final state = container.read(aiApplyControllerProvider('job-1'));
      expect(
        state.targetFor('ep:294'),
        isA<CreateEpisodeGroupTarget>(),
        reason: 'a cross-block episode must not be adopted into the context',
      );
    });

    test('the two target codes reach the APPLY surface too (review of #857)', () {
      // The apply card disables its action only when the scope RESOLVES to "no
      // target yet"; an unreadable read falls through to the server on purpose
      // (design D3), so the refusal must explain itself rather than render the
      // generic text.
      final l10n = lookupAppLocalizations(const Locale('en'));
      for (final code in const [
        'ai-import.target-missing',
        'ai_import.target_missing',
      ]) {
        expect(
          aiApplyErrorCopy(l10n, ProblemError(code: code)),
          contains('no target block yet'),
          reason: '$code must name the missing target',
        );
      }
      expect(
        aiApplyErrorCopy(
          l10n,
          const ProblemError(code: 'ai-import.target-immutable'),
        ),
        contains('cannot be changed'),
      );
    });

    test('the sibling gate codes get their own copy', () {
      expect(
        aiApplyErrorCopy(
          lookupAppLocalizations(const Locale('en')),
          const ProblemError(code: 'ai-import.apply-missing-mapping'),
        ),
        isNot(contains('domain.conflict')),
      );
      expect(
        aiApplyErrorCopy(
          lookupAppLocalizations(const Locale('en')),
          const ProblemError(code: 'ai-import.apply-missing-episode-group'),
        ),
        isNot(contains('domain.conflict')),
      );
    });

    // Issue #1047: the twelve apply-request refusals used to answer one
    // content-free `422 domain.validation`, so the card could only say "the
    // apply failed (domain.validation)". Every branch now names itself, and
    // never falls through to the generic code-rendering fallback.
    test('every apply-request refusal (issue #1047) has its own copy', () {
      final l10n = lookupAppLocalizations(const Locale('en'));
      const codes = [
        'ai-import.apply-contradictory-outcome',
        'ai-import.apply-duplicate-mapping',
        'ai-import.apply-mapping-count-exceeded',
        'ai-import.apply-outfit-decision-count-exceeded',
        'ai-import.apply-episode-group-count-exceeded',
        'ai-import.apply-duplicate-episode-group',
        'ai-import.apply-unknown-episode-group',
        'ai-import.apply-duplicate-create-number',
        'ai-import.apply-unknown-acknowledgement',
        'ai-import.apply-shooting-day-group-count-exceeded',
        'ai-import.apply-duplicate-shooting-day-group',
        'ai-import.apply-unknown-shooting-day-group',
      ];
      final generic = aiApplyErrorCopy(
        l10n,
        const ProblemError(code: 'domain.validation'),
      );
      final rendered = <String>{};
      for (final code in codes) {
        final copy = aiApplyErrorCopy(l10n, ProblemError(code: code));
        expect(
          copy,
          isNot(generic),
          reason: '$code must not render generically',
        );
        // Every stale-review branch names the one honest recovery: refresh the
        // preview. The two branches the reviewer fixes in place
        // (self-contradictory submit, two groups on one create number) say so
        // instead.
        if (code != 'ai-import.apply-contradictory-outcome' &&
            code != 'ai-import.apply-duplicate-create-number') {
          expect(copy, contains('preview'), reason: '$code must name its fix');
        }
        rendered.add(copy);
      }
      expect(
        rendered,
        hasLength(codes.length),
        reason: 'each refusal must say something different',
      );
      // The snake_case spelling the pre-registry handlers used must not
      // dead-end either.
      expect(
        aiApplyErrorCopy(
          l10n,
          const ProblemError(code: 'ai_import.apply_duplicate_mapping'),
        ),
        aiApplyErrorCopy(
          l10n,
          const ProblemError(code: 'ai-import.apply-duplicate-mapping'),
        ),
      );
    });

    test('aiApplyErrorContext names the refused entry, and stays quiet on a '
        'problem without one (issue #1047)', () {
      final l10n = lookupAppLocalizations(const Locale('en'));

      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(
            code: 'ai-import.apply-duplicate-mapping',
            extensions: {'draft_ref': 'scene-7'},
          ),
        ),
        contains('scene-7'),
      );
      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(
            code: 'ai-import.apply-unknown-episode-group',
            extensions: {'episode_ref': 'ep:294'},
          ),
        ),
        contains('ep:294'),
      );
      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(
            code: 'ai-import.apply-unknown-shooting-day-group',
            extensions: {'day_ref': 'day:3'},
          ),
        ),
        contains('day:3'),
      );
      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(
            code: 'ai-import.apply-unknown-acknowledgement',
            extensions: {'scene_index': 4, 'field': 'location'},
          ),
        ),
        allOf(contains('4'), contains('location')),
      );
      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(
            code: 'ai-import.apply-duplicate-create-number',
            extensions: {'number': 294},
          ),
        ),
        contains('294'),
      );
      // No extensions at all (an older backend) — and a code that carries
      // none by design — render nothing, never a placeholder.
      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(code: 'ai-import.apply-duplicate-mapping'),
        ),
        isNull,
      );
      expect(
        aiApplyErrorContext(
          l10n,
          const ProblemError(
            code: 'ai-import.apply-mapping-count-exceeded',
            extensions: {'mapping_count': 9, 'preview_scene_count': 4},
          ),
        ),
        isNull,
        reason:
            'the narrative copy already names the side; no entry to point at',
      );
    });
  });

  group('Uncertainty acknowledgements (apply card widget)', () {
    late CacheDatabase db;
    late AiImportJobsCacheDao dao;
    late FakeAiImportRepository repo;
    late ProviderContainer container;

    Future<void> setupContainer({
      List<Result<ApplyImportSummary>> applyQueue = const [],
      AiPreviewPayload? payload,
    }) async {
      db = CacheDatabase(NativeDatabase.memory());
      addTearDown(db.close);
      dao = AiImportJobsCacheDao(db);
      repo = FakeAiImportRepository(BreakdownApi(), dao);
      repo.applyQueue.addAll(applyQueue);
      container = ProviderContainer(
        overrides: [
          appConfigProvider.overrideWithValue(devAuthConfig),
          aiImportRepositoryProvider.overrideWithValue(repo),
          reconciliationSchedulerProvider.overrideWith(
            (ref) => const _ImmediateScheduler(),
          ),
          aiPreviewProvider.overrideWith(
            (ref, jobId) async => Right(
              _previewResponse(
                payload ??
                    _scriptPayloadWith(
                      [_draft('draft-1')],
                      uncertainties: [_blockingUncertainty()],
                    ),
              ),
            ),
          ),
          aiJobContextProvider.overrideWith(
            (ref, jobId) async =>
                const AiJobContext(episodeId: 'ep-1', projectId: 'series-1'),
          ),
          scenesListFetchProvider.overrideWith((ref, episodeId) async {
            return Right([_scene('sc-9')]);
          }),
          configuredAiNamingProvider.overrideWith((ref) => Future.value(null)),
        ],
      );
      addTearDown(container.dispose);
      await container.read(authSessionControllerProvider.notifier).signIn();
    }

    Future<void> pumpPreview(WidgetTester tester) async {
      tester.view.physicalSize = const Size(800, 1400);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const MaterialApp(home: AiPreviewScreen(jobId: 'job-1')),
        ),
      );
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 10));
      }
    }

    testWidgets('the apply card renders the acknowledge panel; apply stays '
        'disabled until every blocker is confirmed', (tester) async {
      await setupContainer();
      await pumpPreview(tester);

      expect(
        find.byKey(const Key('ai-apply-uncertainties-title')),
        findsOneWidget,
      );
      final checkbox = tester.widget<CheckboxListTile>(
        find.byKey(const Key('ai-apply-uncertainty-ack-0')),
      );
      expect(checkbox.value, isFalse);
      final apply = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(apply.onPressed, isNull);

      // One tap resolves the blocker — the apply affordance opens.
      await tester.tap(find.byKey(const Key('ai-apply-uncertainty-ack-0')));
      await tester.pump();
      expect(
        tester
            .widget<CheckboxListTile>(
              find.byKey(const Key('ai-apply-uncertainty-ack-0')),
            )
            .value,
        isTrue,
        reason: 'the acknowledge tap must register',
      );
      // The dispatch additionally needs the standing review acknowledgement.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      final applyAfter = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(applyAfter.onPressed, isNotNull);
    });

    testWidgets('a taken-episode-number 409 cannot be dispatched through the '
        'UI any more: an unresolved create target keeps apply disabled (the '
        'in-preview creation settles the episode before review)', (
      tester,
    ) async {
      await setupContainer(
        applyQueue: [Right(_outcome())],
        // The row's Ep.: 7 marker seeds the group default create-7.
        payload: _scriptPayloadWith([
          _draft('draft-1', episode: _episodeMeta(7, 'Sieben')),
        ]),
      );
      await pumpPreview(tester);

      // UX rule (user report 2026-10-19): the review acknowledgement alone
      // does NOT unlock apply — the group's episode must be resolved first
      // (created in-preview or assigned). The 409 recovery affordance is
      // therefore unreachable through the UI; it stays in the widget as
      // defense-in-depth for any state where a create target coexists with
      // an enabled button.
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      final submit = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(
        submit.onPressed,
        isNull,
        reason: 'an unresolved create target keeps apply disabled',
      );
      expect(
        find.byKey(const Key('ai-apply-assign-existing-instead')),
        findsNothing,
      );

      // Once the episode side settles (as the in-preview creation does),
      // apply unlocks and dispatches the EXISTING target.
      container
          .read(aiApplyControllerProvider('job-1').notifier)
          .adoptCreatedEpisode(
            'ep:7',
            episodeId: 'ep-existing',
            number: 7,
            projectId: 'series-1',
            label: '7 \u00b7 Sieben',
          );
      await tester.pump();
      final submitAfter = tester.widget<FilledButton>(
        find.byKey(const Key('ai-apply-submit')),
      );
      expect(submitAfter.onPressed, isNotNull);
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pump();

      // The wire carries the EXISTING episode target.
      final request = repo.applyRequests[0];
      final groups = request.episodeGroups!.toList();
      expect(groups, hasLength(1));
      expect(groups.first.episodeRef, 'ep:7');
      final target = groups.first.target.oneOf.value as EpisodeTargetOneOf;
      expect(target.kind, EpisodeTargetOneOfKindEnum.existing);
      expect(target.episodeId, 'ep-existing');
      expect(find.byKey(const Key('ai-apply-outcome')), findsOneWidget);
    });

    testWidgets(
      'duplicate blockers on one (scene_index, field) pair render ONE '
      'row, dispatch ONE acknowledgement and reach the worker (issue #821)',
      (tester) async {
        await setupContainer(
          applyQueue: [Right(_outcome())],
          payload: _scriptPayloadWith(
            [_draft('draft-1')],
            uncertainties: [
              _blockingUncertainty(),
              _blockingUncertainty(note: 'Second guess at the stage'),
            ],
          ),
        );
        await pumpPreview(tester);

        // Two blocking ENTRIES, ONE question: the panel renders a single row.
        expect(
          find.byKey(const Key('ai-apply-uncertainty-ack-0')),
          findsOneWidget,
        );
        expect(
          find.byKey(const Key('ai-apply-uncertainty-ack-1')),
          findsNothing,
        );

        await tester.tap(find.byKey(const Key('ai-apply-uncertainty-ack-0')));
        await tester.pump();
        await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
        await tester.pump();
        await tester.tap(find.byKey(const Key('ai-apply-submit')));
        await tester.pump();

        final acks = repo.applyRequests[0].uncertaintyAcknowledgements!
            .toList();
        expect(acks, hasLength(1), reason: 'one acknowledgement per pair');
        expect(acks.first.sceneIndex, 0);
        expect(acks.first.field, 'location');
        // The apply reached the worker (the outcome card) instead of dying on a
        // duplicate-pair `422 domain.validation` before the first command.
        expect(find.byKey(const Key('ai-apply-outcome')), findsOneWidget);
      },
    );

    testWidgets('an apply-blocked refusal renders the blocking items from '
        'the extensions inline (never a bare code)', (tester) async {
      await setupContainer(
        applyQueue: [
          const Left(
            ProblemError(
              code: 'ai-import.apply-blocked',
              status: 409,
              extensions: {
                'blocking_uncertainties': [
                  {
                    'kind': 'field_ambiguity',
                    'scene_index': 0,
                    'field': 'location',
                    'note': 'Ambiguous stage',
                    'suggested_value': null,
                  },
                ],
              },
            ),
          ),
        ],
      );
      await pumpPreview(tester);

      // Acknowledge the client-side gate AND the review checkbox, then
      // dispatch — the faked server refusal (a stale preview) must render
      // its items.
      await tester.tap(find.byKey(const Key('ai-apply-uncertainty-ack-0')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pump();

      expect(find.byKey(const Key('ai-apply-error')), findsOneWidget);
      expect(
        find.byKey(const Key('ai-apply-error-blocker-0-location')),
        findsOneWidget,
      );
      expect(
        find.textContaining('unresolved review questions'),
        findsOneWidget,
      );
    });

    // Issue #1047: a refusal used to render as the bare generic code. The card
    // must now name the offending entry the server named in its S0 extension —
    // here the draft row of a duplicated mapping decision.
    testWidgets('an apply-request refusal renders the refused entry inline '
        '(issue #1047)', (tester) async {
      await setupContainer(
        applyQueue: [
          const Left(
            ProblemError(
              code: 'ai-import.apply-duplicate-mapping',
              status: 409,
              extensions: {'draft_ref': 'scene-7'},
            ),
          ),
        ],
      );
      await pumpPreview(tester);

      await tester.tap(find.byKey(const Key('ai-apply-uncertainty-ack-0')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-apply-submit')));
      await tester.pump();

      expect(find.byKey(const Key('ai-apply-error')), findsOneWidget);
      // The narrative names the recovery instead of the generic
      // `domain.validation` rendering.
      expect(find.textContaining('decided twice'), findsOneWidget);
      // The context line names WHICH row.
      expect(find.byKey(const Key('ai-apply-error-context')), findsOneWidget);
      expect(find.textContaining('scene-7'), findsOneWidget);
    });

    // The context line is optional wire metadata: a refusal without it (an
    // older backend, or a code that carries no entry by design) must render the
    // narrative alone, never an empty line or a placeholder.
    testWidgets(
      'a refusal without an entry extension renders no context line',
      (tester) async {
        await setupContainer(
          applyQueue: [
            const Left(
              ProblemError(
                code: 'ai-import.apply-mapping-count-exceeded',
                status: 422,
                extensions: {'mapping_count': 9, 'preview_scene_count': 4},
              ),
            ),
          ],
        );
        await pumpPreview(tester);

        await tester.tap(find.byKey(const Key('ai-apply-uncertainty-ack-0')));
        await tester.pump();
        await tester.tap(find.byKey(const Key('ai-apply-review-checkbox')));
        await tester.pump();
        await tester.tap(find.byKey(const Key('ai-apply-submit')));
        await tester.pump();

        expect(
          find.textContaining('more script rows than the preview'),
          findsOneWidget,
        );
        expect(find.byKey(const Key('ai-apply-error-context')), findsNothing);
      },
    );
  });
}

Uncertainty _blockingUncertainty({
  int sceneIndex = 0,
  String field = 'location',
  String note = 'Ambiguous stage',
}) => Uncertainty(
  (u) => u
    ..sceneIndex = sceneIndex
    ..field = field
    ..note = note
    ..suggestedValue = 'Keller'
    ..kind = UncertaintyKind.fieldAmbiguity,
);

class _ImmediateScheduler extends ReconciliationScheduler {
  const _ImmediateScheduler();

  @override
  Future<void> tick(int attempt) => Future<void>.value();
}
