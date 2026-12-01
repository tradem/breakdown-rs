// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)

// Tier-2 widget tests for the AI-import configuration screen
// (`flutter-ai-config` task 2.2): first-run discovery (list-first + empty
// honest state), the masked-key field semantics (obscured, never
// persisted — D6), the 403 credential-role narrative (D4 session-only),
// the 422 provider degradation, the 409 edit conflict (no automatic
// version-bump re-dispatch), revoke-with-confirm, and goldens
// {light,dark}×{android,macos}.

import 'dart:async';

import 'package:breakdown_api/breakdown_api.dart';
import 'package:built_collection/built_collection.dart';
import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_code_editor/flutter_code_editor.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_secure_storage_platform_interface/flutter_secure_storage_platform_interface.dart';
import 'package:fpdart/fpdart.dart';

import 'package:frontend_flutter/app_config.dart';
import 'package:frontend_flutter/auth/auth_providers.dart';
import 'package:frontend_flutter/auth/capabilities.dart';
import 'package:frontend_flutter/core/problem_error.dart';
import 'package:frontend_flutter/core/result.dart';
import 'package:frontend_flutter/data/settings/api_base_override_store.dart';
import 'package:frontend_flutter/data/ai_config_repository.dart';
import 'package:frontend_flutter/data/ai_import_handoff_store.dart';
import 'package:frontend_flutter/data/ai_import_providers.dart';
import 'package:frontend_flutter/domain/reconciliation/reconciliation_scheduler.dart';
import 'package:frontend_flutter/features/ai_import/ai_config/ai_config_controller.dart';
import 'package:frontend_flutter/features/ai_import/ai_config/ai_config_screen.dart';
import 'package:frontend_flutter/features/ai_import/ai_config/ai_config_state.dart';
import 'package:frontend_flutter/l10n/app_localizations_delegates.dart';
import 'package:frontend_flutter/l10n/generated/app_localizations.dart';
import 'package:frontend_flutter/l10n/generated/app_localizations_de.dart';
import 'package:frontend_flutter/l10n/generated/app_localizations_en.dart';

import '../../support/fake_secure_storage.dart';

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

/// A provider row from `GET /ai-import/providers`. [decisionCapable] is the
/// backend-decided capability flag (issue #736) the Decision provider picker
/// filters on — the client keeps NO provider-id allowlist of its own. `null`
/// models a backend that predates the field (absent on the wire).
AiProviderInfo _provider(
  String key,
  LlmProvider provider, {
  bool? decisionCapable = false,
}) => AiProviderInfo(
  (b) => b
    ..provider = provider
    ..decisionCapable = decisionCapable
    ..key = key,
);

AiImportDefaults _defaults({
  String script = '',
  String schedule = '',
  String scheduleFlat = '',
}) => AiImportDefaults(
  (b) => b
    ..script = script
    ..schedule = schedule
    ..scheduleFlat = scheduleFlat,
);

ModelInfo _model(
  String id, {
  bool recommended = false,
  ModelPricing? pricing,

  /// The page-image capability (issue #1013 `supports_vision`): `true` only for
  /// a model in the provider's verified VISION catalogue. `null` models a
  /// backend that predates the flag — the assistant picker must then claim
  /// nothing it did not read.
  bool? supportsVision,

  /// The `reasoning_effort` levels this model DECLARES (2026-11-20
  /// investigation). Empty models the pre-field backend AND a provider whose
  /// catalogue carries no such capability — both mean "no choosable level".
  List<ReasoningEffort> efforts = const [],
}) => ModelInfo(
  (b) => b
    ..id = id
    ..provider = LlmProvider.openai
    ..recommended = recommended
    ..pricing = pricing?.toBuilder()
    ..supportsVision = supportsVision
    ..supportedReasoningEfforts.replace(efforts),
);

/// A pricing snapshot fixture (issue #675): 1.45 in / 4 out per 1M tokens
/// (USD), with the Neuralwatt-style energy rate when requested. The image
/// fields (#673 slots) model the two seeded image-rate shapes: a flat
/// per-image rate (OpenAI `gpt-image-*`) or an image-output token rate
/// (Gemini `*-image`).
ModelPricing _pricing({
  int? energyNanoPerKwh,
  int? imageNanoPerUnit,
  int? imageOutputNanoPerMillion,
  Currency currency = Currency.USD,
}) => ModelPricing(
  (b) => b
    ..currency = currency
    ..inputNanoPerMillion = 1450000000
    ..outputNanoPerMillion = 4000000000
    ..priceAsOf = DateTime.utc(2026, 1, 1)
    ..pricingSource = PricingSource.curatedSeed
    ..energyNanoPerKwh = energyNanoPerKwh
    ..imageNanoPerUnit = imageNanoPerUnit
    ..imageOutputNanoPerMillion = imageOutputNanoPerMillion,
);

/// An active config view. [storedPromptKinds] is left ABSENT when null, which
/// models a server that predates the field (the client must then claim nothing
/// about overrides rather than asserting "none exist").
AiConfigView _config({
  int version = 1,
  String assistantModel = 'gpt-5.6-luna',
  String? imageModel,
  Map<String, String> prompts = const {},
  List<DocumentKind>? storedPromptKinds,
  LlmProvider provider = LlmProvider.openai,
  LlmProvider? decisionProvider,
  String? decisionModel,
  String? decisionVaultKeyId,

  /// The stored `reasoning_effort`; `auto` models the pre-field backend.
  ReasoningEffortChoice reasoningEffort = ReasoningEffortChoice.auto,

  /// The stored zero-data-retention attestation (issue #968).
  bool zdrAttested = false,

  /// The stored credential reference (issue #968 review: a drafted attestation
  /// is bound to the credential it describes).
  String vaultKeyId = 'vk-1',

  /// The stored VISION (page-image) slot (issue #1013/#1014): all three null is
  /// the assistant fallback, i.e. the pre-slot contract.
  LlmProvider? visionProvider,
  String? visionModel,
  String? visionVaultKeyId,
  bool visionZdrAttested = false,
}) {
  final base = AiConfigView(
    (b) => b
      ..id = 'config-1'
      ..userId = 'dev-user'
      ..assistantModel = assistantModel
      ..provider = provider
      ..vaultKeyId = vaultKeyId
      ..imageModel = imageModel
      ..prompts.replace(prompts)
      ..promptKinds.replace(
        BuiltList(const [DocumentKind.script, DocumentKind.schedule]),
      )
      ..revoked = false
      ..reasoningEffort = reasoningEffort
      ..zdrAttested = zdrAttested
      ..visionProvider = visionProvider
      ..visionModel = visionModel
      ..visionVaultKeyId = visionVaultKeyId
      ..visionZdrAttested = visionZdrAttested
      ..version = version,
  );
  return storedPromptKinds == null
      ? base.rebuild(
          (b) => b
            ..decisionProvider = decisionProvider
            ..decisionModel = decisionModel
            ..decisionVaultKeyId = decisionVaultKeyId,
        )
      : base.rebuild(
          (b) => b
            ..decisionProvider = decisionProvider
            ..decisionModel = decisionModel
            ..decisionVaultKeyId = decisionVaultKeyId
            ..storedPromptKinds.replace(storedPromptKinds),
        );
}

/// The locale this harness renders in (no explicit `locale:` on the
/// `MaterialApp`, so the test binding's `en_US` default applies — the same
/// reason the neighbouring assertions use English copy).
AppLocalizations l10nEn() => lookupAppLocalizations(const Locale('en'));

/// A provider-health answer from `GET /ai-import/providers/{provider}/health`
/// (issue #942 W4). Defaults model a usable, configured account whose provider
/// reports no budget at all.
AiProviderHealthView _healthView({
  bool credentialConfigured = true,
  AccountProbeStatus status = AccountProbeStatus.usable,
  AiProviderBudgetView? budget,
  List<AiProviderBreakerView> breakers = const <AiProviderBreakerView>[],
}) => AiProviderHealthView(
  (b) => b
    ..provider = LlmProvider.openai
    ..credentialConfigured = credentialConfigured
    ..probeStatus = status
    ..budget = budget?.toBuilder()
    ..breakers.replace(breakers),
);

/// Repository fake: every config/credential route is scriptable with call
/// counters (denial short-circuit + no-automatic-re-dispatch proofs).
class FakeAiConfigRepository extends AiConfigRepository {
  FakeAiConfigRepository(super.api);

  Result<IdVersionResponse>? submitResult;
  Result<SettingsView>? settingsResult;
  Result<IdVersionResponse>? createResult;
  Result<int>? updateResult;
  Result<int>? revokeResult;
  Result<List<AiConfigView>>? listResult;

  /// The last [UpdateAiConfigRequest] passed to [updateConfig] (issue #490:
  /// verify an untouched edit echoes the stored prompts instead of an empty
  /// map).
  UpdateAiConfigRequest? lastUpdateRequest;

  /// The aggregate version the last successful create/update ACKNOWLEDGED, which
  /// [storedViewFor] echoes back (issue #968 review).
  int? lastAcknowledgedVersion;

  /// The last [CreateAiConfigRequest] passed to [createConfig] (issue #675:
  /// verify the `cost_display_preference` the create carried).
  CreateAiConfigRequest? lastCreateRequest;

  /// `GET /v1/ai-import/providers/{provider}/health` (issue #942 W4). `null`
  /// answers a usable account with no budget read — the honest "the provider
  /// reports no figure" default, so the pre-#942 tests are unaffected.
  Result<AiProviderHealthView>? healthResult;

  /// The provider keys the health route was called with, in call order. Empty
  /// is the assertion that matters for the #816 short-circuit: a resolved
  /// capability denial must reach the device's own repository NEVER.
  final List<String> healthCalls = <String>[];

  @override
  Future<Result<AiProviderHealthView>> fetchProviderHealth({
    required String providerKey,
    String? model,
  }) async {
    healthCalls.add(providerKey);
    return healthResult ??
        Right(
          AiProviderHealthView(
            (b) => b
              ..provider = LlmProvider.openai
              ..credentialConfigured = true
              ..probeStatus = AccountProbeStatus.usable
              ..breakers = ListBuilder<AiProviderBreakerView>(),
          ),
        );
  }

  int submitCalls = 0;
  int createCalls = 0;
  int updateCalls = 0;
  int revokeCalls = 0;
  int settingsCalls = 0;

  String? lastSecret;

  /// The provider passed to the most recent [submitCredential] call
  /// (issue #528): the handoff must bind the key to the provider the user
  /// actually selected, not to whichever provider the fake defaults to.
  String? lastProvider;

  /// How many times the LIST route was read — the seam a Re-check's
  /// reconciliation goes through, so a test can prove a refused Re-check
  /// dispatched nothing (issue #1014 review).
  int listCalls = 0;

  /// A gate the LIST read awaits, so a test can hold a reconciliation in flight
  /// (issue #1014 review: the unresolved record must survive a pending Re-check,
  /// and the record's scope is captured at dispatch, not after the wait).
  Future<void>? listGate;

  @override
  Future<Result<List<AiConfigView>>> listConfigs() async {
    listCalls++;
    final gate = listGate;
    if (gate != null) await gate;
    return listResult ?? const Right(<AiConfigView>[]);
  }

  /// `GET /v1/ai-import/config/{id}` — the round-trip read-back the controller
  /// runs before reporting a save as successful (issue #769).
  ///
  /// `null` (the default) DERIVES the stored view from the last submitted
  /// request — the honest "the server stored what was sent" case, so the
  /// pre-#769 tests keep their meaning without a real network call. A test
  /// modelling the reported defect sets an explicit value that omits the
  /// triple.
  Result<AiConfigView>? getConfigResult;
  int getConfigCalls = 0;

  /// Scripted read-back sequence (issue #769 retry): every [getConfig] call
  /// consumes one entry, so a test can model projector lag — a mismatch that
  /// the next attempt confirms — without a real network call. An exhausted
  /// script falls back to [getConfigResult] / the echoed submitted view.
  List<Result<AiConfigView>>? getConfigScript;

  /// A gate the read-back awaits, so a test can hold it in flight and edit the
  /// draft meanwhile (issue #968 review: the generation must be captured at
  /// dispatch, not at settlement).
  Future<void>? getConfigGate;

  @override
  Future<Result<AiConfigView>> getConfig(String id) async {
    getConfigCalls++;
    final gate = getConfigGate;
    if (gate != null) await gate;
    final script = getConfigScript;
    if (script != null && script.isNotEmpty) return script.removeAt(0);
    final override = getConfigResult;
    if (override != null) return override;
    return Right(storedViewFor(id));
  }

  /// The view the fake reports as stored for [id]: the last PATCH/CREATE body
  /// echoed back, so the read-back confirms exactly what the controller sent.
  AiConfigView storedViewFor(String id) {
    final update = lastUpdateRequest;
    final create = lastCreateRequest;
    // The LATER write is the source as a WHOLE for the SLOT fields (issue #1014
    // review): a per-field `??` fallback reads an explicit PATCH `null` — a
    // cleared vision slot — as "no PATCH happened" and answers with the CREATE's
    // value, so a test that clears a slot could never exercise the clear. A
    // create-only read-back still echoes the create request.
    final LlmProvider? decisionProvider = update != null
        ? update.decisionProvider
        : create?.decisionProvider;
    final String? decisionModel = update != null
        ? update.decisionModel
        : create?.decisionModel;
    final String? decisionVaultKeyId = update != null
        ? update.decisionVaultKeyId
        : create?.decisionVaultKeyId;
    final LlmProvider? visionProvider = update != null
        ? update.visionProvider
        : create?.visionProvider;
    final String? visionModel = update != null
        ? update.visionModel
        : create?.visionModel;
    final String? visionVaultKeyId = update != null
        ? update.visionVaultKeyId
        : create?.visionVaultKeyId;
    final bool visionZdrAttested =
        (update != null
            ? update.visionZdrAttested
            : create?.visionZdrAttested) ??
        false;
    final bool zdrAttested =
        (update != null ? update.zdrAttested : create?.zdrAttested) ?? false;
    return AiConfigView(
      (b) => b
        ..id = id
        ..userId = 'dev-user'
        ..provider = update?.provider ?? create?.provider ?? LlmProvider.openai
        ..assistantModel =
            update?.assistantModel ?? create?.assistantModel ?? 'gpt-5.6-luna'
        ..vaultKeyId = update?.vaultKeyId ?? create?.vaultKeyId ?? 'vk-1'
        ..revoked = false
        // The ACKNOWLEDGED version, echoed — a fake that acknowledges one
        // version and echoes another cannot exercise the confirmation logic
        // that compares them (issue #968 review).
        ..version = lastAcknowledgedVersion ?? 2
        ..decisionProvider = decisionProvider
        ..decisionModel = decisionModel
        ..decisionVaultKeyId = decisionVaultKeyId
        // The vision slot is echoed like every other submitted field (issue
        // #1014): the read-back must report what the PATCH carried — including
        // the `null`s that CLEAR it.
        ..visionProvider = visionProvider
        ..visionModel = visionModel
        ..visionVaultKeyId = visionVaultKeyId
        ..visionZdrAttested = visionZdrAttested
        // The attestation is echoed like every other submitted field: the
        // read-back confirms it, which is what retires the draft (issue #968).
        ..zdrAttested = zdrAttested,
    );
  }

  String _nextSettingsVaultKeyId() {
    final script = settingsVaultKeyIdScript;
    if (script == null || script.isEmpty) return settingsVaultKeyId;
    return script.removeAt(0);
  }

  @override
  Future<Result<IdVersionResponse>> submitCredential({
    required String provider,
    required String secret,
  }) async {
    submitCalls++;
    lastProvider = provider;
    lastSecret = secret;
    final script = settingsIdScript;
    final id = script != null && script.isNotEmpty
        ? script.removeAt(0)
        : 'settings-1';
    return submitResult ??
        Right(
          IdVersionResponse(
            (b) => b
              ..id = id
              ..version = 1,
          ),
        );
  }

  @override
  Future<Result<SettingsView>> getSettings(String id) async {
    settingsCalls++;
    return settingsResult ??
        Right(
          SettingsView(
            (b) => b
              ..id = id
              ..provider = 'openai'
              ..vaultKeyId = _nextSettingsVaultKeyId()
              ..vaultVersion = 1
              ..version = 1
              ..bindingState = CredentialBindingState.active,
          ),
        );
  }

  /// The `vault_key_id` the settings read-back serves for a credential this
  /// fake just created (the second hand-off leg).
  ///
  /// Settable because a test that moves the EXTRACTION provider needs the new
  /// extraction key to be DISTINCT from the stored vision key (issue #1014
  /// review): with both answering `vk-1`, an assertion on
  /// `visionVaultKeyId == 'vk-1'` passes even when the resolver wrongly billed
  /// the page images to the brand-new extraction credential.
  String settingsVaultKeyId = 'vk-1';

  /// The vault key ids the settings read-back serves, one per [getSettings] call
  /// (default: [settingsVaultKeyId]). A test that submits TWO credentials in one
  /// save needs them distinct — with one id for both, an assertion cannot tell
  /// which credential the payload carried (issue #1014 review).
  List<String>? settingsVaultKeyIdScript;

  /// Scripted credential DESTRUCTION (`DELETE /v1/settings/{id}`), consumed one
  /// entry per attempt — the seam the bounded rollback retries through
  /// ([kMaxRollbackAttempts]). A test that models an ORPHANED credential
  /// exhausts it with failures.
  List<Result<int>>? destroyScript;

  /// A gate every destruction awaits, so a test can hold the rollback in flight
  /// and prove that the command WAITS for it instead of returning ahead of it.
  Future<void>? destroyGate;

  int destroyCalls = 0;
  String? lastDestroyedId;

  /// Every id a DELETE was issued for, in order (issue #1014 review): a cleanup
  /// RETRY must be provable — which credential it re-targeted, and which one it
  /// no longer had to.
  final List<String> destroyedIds = <String>[];

  /// The settings ids the credential hand-off hands out, one per
  /// [submitCredential] call (default: always `settings-1`). A test that models
  /// a create with an extraction AND a page-image credential needs them DISTINCT
  /// — with one id for both, a cleanup assertion cannot tell which credential a
  /// DELETE targeted.
  List<String>? settingsIdScript;

  @override
  Future<Result<int>> destroyCredential(String id, int version) async {
    destroyCalls++;
    lastDestroyedId = id;
    destroyedIds.add(id);
    final gate = destroyGate;
    if (gate != null) await gate;
    final script = destroyScript;
    if (script != null && script.isNotEmpty) return script.removeAt(0);
    return const Right(2);
  }

  @override
  Future<Result<IdVersionResponse>> createConfig(
    CreateAiConfigRequest request,
  ) async {
    createCalls++;
    lastCreateRequest = request;
    final result =
        createResult ??
        Right(
          IdVersionResponse(
            (b) => b
              ..id = 'config-1'
              ..version = 1,
          ),
        );
    final acknowledged = result.getRight().toNullable();
    if (acknowledged != null) lastAcknowledgedVersion = acknowledged.version;
    return result;
  }

  /// A gate the PATCH awaits, so a test can edit the form while the save is in
  /// flight (issue #1014 review).
  Future<void>? updateGate;

  @override
  Future<Result<int>> updateConfig(String id, UpdateAiConfigRequest request) {
    updateCalls++;
    lastUpdateRequest = request;
    return _gatedUpdate(request);
  }

  Future<Result<int>> _gatedUpdate(UpdateAiConfigRequest request) async {
    final gate = updateGate;
    if (gate != null) await gate;
    final result = updateResult ?? Right(request.version + 1);
    final acknowledged = result.getRight().toNullable();
    if (acknowledged != null) lastAcknowledgedVersion = acknowledged;
    return result;
  }

  @override
  Future<Result<int>> revokeConfig(String id, int version) {
    revokeCalls++;
    return Future.value(revokeResult ?? Right(2));
  }
}

/// Stores [record] in the draft store under its own scope key — the store is
/// keyed by account+backend (issue #1014 review), so a bare field no longer
/// exists.
AiConfigUnresolved _storeRecord(
  AiConfigDraftData d,
  AiConfigUnresolved record,
) {
  d.unresolvedRecords[record.key] = record;
  return record;
}

/// The single unresolved record the NOTIFIER currently holds.
AiConfigUnresolved? _onlyUnresolvedState(AiConfigDrafts drafts) {
  final records = drafts.state.unresolvedRecords;
  return records.isEmpty ? null : records.values.first;
}

/// The single unresolved record the draft store holds (its scope key is not what
/// these tests assert — the controller's own scoping is covered separately).
AiConfigUnresolved? _onlyUnresolved(ProviderContainer container) {
  final records = container.read(aiConfigDraftsProvider).unresolvedRecords;
  return records.isEmpty ? null : records.values.first;
}

void main() {
  late FakeSecureStoragePlatform secureStorage;
  setUp(() {
    secureStorage = FakeSecureStoragePlatform();
    FlutterSecureStoragePlatform.instance = secureStorage;
  });

  late FakeAiConfigRepository repo;
  late ValueNotifier<Result<List<AiConfigView>>> discovery;
  late ValueNotifier<Result<List<AiProviderInfo>>> providers;
  late ValueNotifier<Result<List<ModelInfo>>> models;
  late ValueNotifier<Result<List<ModelInfo>>> decisionModels;
  late ValueNotifier<Result<List<ModelInfo>>> imageModels;
  late ValueNotifier<Result<List<ModelInfo>>> visionModels;
  late ValueNotifier<Result<AiImportDefaults>> defaults;
  late ProviderContainer container;

  Future<void> setupContainer({
    Result<List<AiConfigView>>? discoveryValue,
    Result<List<AiProviderInfo>>? providersValue,
    Result<List<ModelInfo>>? modelsValue,
    Result<List<ModelInfo>>? decisionModelsValue,
    Result<List<ModelInfo>>? imageModelsValue,
    Result<List<ModelInfo>>? visionModelsValue,
    Result<AiImportDefaults>? defaultsValue,

    /// The `GET /v1/me/capabilities` seam (issue #816). Defaults to a granted
    /// credential role so the pre-#942 cases keep their behaviour.
    MyCapabilitiesFetch? capabilitiesFetch,

    /// Replaces the provider-health PROVIDER itself (issue #942 W4). Only for
    /// rendering states the repository seam cannot produce — the #816 gate is
    /// covered by [aiProviderHealthProvider]'s own test, which must exercise the
    /// real provider.
    Result<AiProviderHealthView>? healthOverride,

    /// When true the extraction model catalogue NEVER resolves — the LOADING
    /// state in which the screen knows nothing about the selected model (review
    /// finding 5: a pending catalogue must not read as "this model declares no
    /// reasoning effort").
    bool modelsPending = false,
  }) async {
    repo = FakeAiConfigRepository(BreakdownApi());
    discovery = ValueNotifier(discoveryValue ?? const Right(<AiConfigView>[]));
    providers = ValueNotifier(
      providersValue ??
          Right([
            _provider('openai', LlmProvider.openai),
            // Decision-capable per the backend predicate (issue #736): the
            // decision provider picker renders THIS route flag.
            _provider(
              'neuralwatt',
              LlmProvider.neuralwatt,
              decisionCapable: true,
            ),
          ]),
    );
    models = ValueNotifier(
      modelsValue ?? Right([_model('gpt-5.6-luna'), _model('gpt-5.6-terra')]),
    );
    // The DECISION catalog (issue #731): a distinct route and catalog from
    // the assistant/extraction list — neuralwatt's curated decision models
    // (`clef-flash` recommended, `clef`), never the extraction list.
    decisionModels = ValueNotifier(
      decisionModelsValue ??
          Right([_model('clef-flash', recommended: true), _model('clef')]),
    );
    // The IMAGE catalog (issue #732): a distinct route and catalog from
    // the assistant/extraction list — OpenAI's curated image models,
    // never the extraction list. Key-aware (mirror of the decision
    // fixture): a text-only provider key serves an EMPTY catalog (the
    // backend's honest degradation), so the picker collapses to
    // "— none —" instead of listing LLMs.
    imageModels = ValueNotifier(
      imageModelsValue ?? Right([_model('gpt-image-2'), _model('gpt-image-1')]),
    );
    // The VISION catalog (issue #1013/#1014): yet another distinct route. The
    // key-aware override below serves the page-image models for the vision
    // provider and the backend's EMPTY 200 for every other key, so a picker fed
    // by the assistant list would surface `gpt-5.6-luna` here and fail the
    // regression assertions.
    visionModels = ValueNotifier(
      visionModelsValue ??
          Right([
            _model('qwen3-vl-30b-a3b', recommended: true, supportsVision: true),
            _model('qwen3-vl-8b', supportsVision: true),
          ]),
    );
    // Defaults default to loaded-but-empty: the first-run form stays
    // prompt-empty unless a test injects real defaults (existing tests keep
    // their exact behavior; no real network call is ever made — the
    // controller watches this provider in build).
    defaults = ValueNotifier(defaultsValue ?? Right(_defaults()));
    container = ProviderContainer(
      overrides: [
        appConfigProvider.overrideWithValue(devAuthConfig),
        aiConfigRepositoryProvider.overrideWithValue(repo),
        // The account pin of one dispatch (issue #1014 review, finding 10.2).
        // These rows act in ONE account, so the pin has nothing to separate: the
        // fake IS the account, and pinning it to itself keeps every row a single
        // transport. The multi-account behaviour is pinned by the state-machine
        // harness, which routes the pin to one fake server per account.
        aiConfigTransportPinProvider.overrideWithValue((base, pin) => base),
        aiConfigDiscoveryProvider.overrideWith((ref) async => discovery.value),
        aiProvidersProvider.overrideWith((ref) async => providers.value),
        aiProviderModelsProvider.overrideWith(
          (ref, key) async => modelsPending
              // Never completes: the LOADING branch (a `Future` that stays
              // pending, no timer, so `pumpAndSettle` is unaffected).
              ? Completer<Result<List<ModelInfo>>>().future
              : models.value,
        ),
        // Key-aware (CodeRabbit #733): a controller that passed the EXTRACTION
        // provider key to the decision route would surface the extraction
        // catalog here — the clef assertions in the decision-picker tests
        // would fail. The decision catalog is only served for the decision-
        // capable key; every other key falls back to the extraction list.
        aiDecisionProviderModelsProvider.overrideWith(
          (ref, key) async =>
              key == 'neuralwatt' ? decisionModels.value : models.value,
        ),
        // Key-aware (issue #732): only the image-capable key serves the
        // image catalog; every text-only key serves the backend's empty
        // 200 (picker collapses to "— none —", never the extraction list).
        aiImageProviderModelsProvider.overrideWith(
          (ref, key) async =>
              key == 'openai' ? imageModels.value : const Right(<ModelInfo>[]),
        ),
        // Key-aware (issue #1014): only the vision-capable key serves the vision
        // catalog; every other key serves the backend's empty 200 list (the
        // picker collapses, never the extraction list).
        aiVisionProviderModelsProvider.overrideWith(
          (ref, key) async => key == 'ovhcloud' || key == 'openai'
              ? visionModels.value
              : const Right(<ModelInfo>[]),
        ),
        aiImportDefaultsProvider.overrideWith((ref) async => defaults.value),
        // Provider health + budget (issue #942 W4) is deliberately NOT
        // overridden: the REAL `aiProviderHealthProvider` must run so the #816
        // capability short-circuit is exercised (an override would replace the
        // gate under test). Its only effect is one `fetchProviderHealth` call on
        // the repository fake, which answers locally — no socket, no wall clock.
        if (healthOverride != null)
          aiProviderHealthProvider.overrideWith(
            (ref, key) async => healthOverride,
          ),
        myCapabilitiesFetchProvider.overrideWithValue(
          capabilitiesFetch ??
              () async => const Right(
                MyCapabilities(canManageAiConfig: true, canReadOps: false),
              ),
        ),
        // Immediate scheduler: reconciliation ticks are no-ops — no
        // wall-clock gating (AGENTS.md §6).
        reconciliationSchedulerProvider.overrideWith(
          (ref) => const _ImmediateScheduler(),
        ),
      ],
    );
    addTearDown(container.dispose);
    await container.read(authSessionControllerProvider.notifier).signIn();
  }

  Future<void> pumpScreen(
    WidgetTester tester, {
    ThemeMode mode = ThemeMode.light,
    TargetPlatform? platform,
    double height = 2400,
    double width = 800,
    double textScale = 1.0,

    /// Pins the rendered locale. Omitted, `l10nOf` falls back to
    /// `AppLocalizationsEn` (the suite's default) and no delegate is installed.
    /// Pass `Locale('de')` to render the TEMPLATE locale — the delivery
    /// language, whose labels are the longest ones the layout has to survive.
    Locale? locale,

    /// `false` for a screen with a FOREVER-running animation (a pending provider
    /// keeps a spinner alive, so `pumpAndSettle` would never return): pumps a
    /// fixed number of frames instead.
    bool settle = true,
  }) async {
    tester.view.physicalSize = Size(width, height);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    // Restore, don't clear: pumpScreen does not own the platform
    // override — the golden helpers set it around the capture (review).
    final previousOverride = debugDefaultTargetPlatformOverride;
    try {
      if (platform != null) {
        debugDefaultTargetPlatformOverride = platform;
      }
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: MaterialApp(
            theme: ThemeData.light(),
            darkTheme: ThemeData.dark(),
            themeMode: mode,
            locale: locale,
            localizationsDelegates: locale == null
                ? null
                : appLocalizationsDelegates,
            supportedLocales: locale == null
                ? const [Locale('en')]
                : AppLocalizations.supportedLocales,
            // Deterministic host tests (AGENTS.md §6): the Karl Kleiderbügel
            // figure is time-driven, so freeze animations — the static
            // pose is exactly the remove-animations rendering (spec
            // `flutter-easter-eggs`).
            builder: (context, child) => MediaQuery(
              data: MediaQuery.of(context).copyWith(
                disableAnimations: true,
                textScaler: TextScaler.linear(textScale),
              ),
              child: child!,
            ),
            home: const AiConfigScreen(),
          ),
        ),
      );
      if (settle) {
        await tester.pumpAndSettle();
      } else {
        // A pending catalogue animates its spinner forever, so settling would
        // time out. Three frames are enough for the synchronous providers and
        // the first layout.
        for (var frame = 0; frame < 3; frame++) {
          await tester.pump(const Duration(milliseconds: 100));
        }
      }
    } finally {
      debugDefaultTargetPlatformOverride = previousOverride;
    }
  }

  /// Pushes the screen as a SECOND route so a system back actually pops it
  /// (the `home:` route of [pumpScreen] cannot be popped — the Navigator
  /// refuses to pop its last route, which would make a guard test pass for the
  /// wrong reason).
  Future<void> pumpPushedScreen(WidgetTester tester) async {
    tester.view.physicalSize = const Size(800, 2400);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: ThemeData.light(),
          home: Scaffold(
            body: Builder(
              builder: (context) => TextButton(
                key: const Key('open-ai-config'),
                onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute<void>(
                    builder: (_) => const AiConfigScreen(),
                  ),
                ),
                child: const Text('open'),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.byKey(const Key('open-ai-config')));
    await tester.pumpAndSettle();
  }

  /// The scoped credential-role denial scenario shared by the
  /// `ai-config.forbidden` / `settings.forbidden` tests (CodeRabbit
  /// review, issues #470/#643): dedicated denial card, no retry, the
  /// "administrator role required" narrative.
  Future<void> pumpScopedDenial(WidgetTester tester, String code) async {
    await setupContainer(
      discoveryValue: Left(ProblemError(code: code, status: 403)),
    );
    await pumpScreen(tester);

    // The dedicated denial card renders (not the generic retry card).
    expect(
      find.byKey(const Key('ai-config-discovery-forbidden')),
      findsOneWidget,
    );
    expect(find.byKey(const Key('ai-config-discovery-error')), findsNothing);
    expect(
      find.byKey(const Key('ai-config-discovery-retry')),
      findsNothing,
      reason: 'retrying cannot flip a credential role',
    );
    expect(find.byKey(const Key('ai-config-first-run')), findsNothing);
    // The [aiConfigErrorCopy] narrative — the same copy the screen's
    // command banner uses for these codes (never the raw code, never
    // the server detail).
    expect(find.textContaining('Administrator role required'), findsOneWidget);
  }

  Future<void> refreshDiscovery(WidgetTester tester) async {
    container.invalidate(aiConfigDiscoveryProvider);
    await tester.pumpAndSettle();
  }

  Future<void> pickProviderAndModel(WidgetTester tester) async {
    await tester.tap(find.byKey(const Key('ai-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('openai').last);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('gpt-5.6-luna').last);
    await tester.pumpAndSettle();
  }

  /// Picks a `reasoning_effort` level. The picker is a dropdown: the closed
  /// field only PAINTS the selected entry, so a level must be opened and then
  /// tapped in the menu. `.last` is the menu copy — the closed field keeps every
  /// entry in its sizing `IndexedStack`.
  Future<void> pickReasoningEffort(WidgetTester tester, String level) async {
    // Resolved through the localization, like the provider/model pickers
    // above: a by-key tap on a menu entry does not hit-test (the menu paints
    // inside an overlay list), a `.last` text tap does.
    final l10n = AppLocalizationsEn();
    final label = switch (level) {
      'auto' => l10n.aiConfigReasoningEffortAuto,
      'minimal' => l10n.aiConfigReasoningEffortMinimal,
      'low' => l10n.aiConfigReasoningEffortLow,
      'medium' => l10n.aiConfigReasoningEffortMedium,
      _ => l10n.aiConfigReasoningEffortHigh,
    };
    await tester.ensureVisible(
      find.byKey(const Key('ai-reasoning-effort-picker')),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-reasoning-effort-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text(label).last);
    await tester.pumpAndSettle();
  }

  /// Picks the curated Decision pair (neuralwatt / clef-flash) in the Decision
  /// Model pickers — the same-provider case, so the same-key reuse path
  /// applies and no separate Decision key field is rendered (issue #723).
  Future<void> pickDecisionProviderAndModel(WidgetTester tester) async {
    await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('neuralwatt').last);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('clef-flash').last);
    await tester.pumpAndSettle();
  }

  testWidgets('first-run: list-first discovery renders the empty honest '
      'state with provider + model pickers and the masked key field', (
    tester,
  ) async {
    await setupContainer();
    await pumpScreen(tester);

    expect(find.byKey(const Key('ai-config-first-run')), findsOneWidget);
    expect(find.text('Not configured yet'), findsOneWidget);
    expect(find.byKey(const Key('ai-provider-picker')), findsOneWidget);
    await pickProviderAndModel(tester);
    expect(find.byKey(const Key('ai-assistant-model-picker')), findsOneWidget);

    // Masked-key semantics (D6): the field obscures its text and nothing
    // is persisted while typing.
    final field = tester.widget<TextField>(
      find.byKey(const Key('ai-api-key-field')),
    );
    expect(field.obscureText, isTrue);
    await tester.enterText(
      find.byKey(const Key('ai-api-key-field')),
      'sk-test-123',
    );
    await tester.pump();
    expect(
      secureStorage.store.values.join().contains('sk-test-123'),
      isFalse,
      reason: 'the key never persists while editing (D6)',
    );
    // …and it never enters the hand-off document at all.
    expect(secureStorage.store.containsKey(AiImportHandoffStore.key), isFalse);
  });

  testWidgets('a failed discovery renders the retry state — NEVER the '
      'first-run form (review: a failed list fetch is not "no config '
      'exists"; the first-run save button would create a second '
      'credential)', (tester) async {
    await setupContainer(
      discoveryValue: const Left(ProblemError(code: 'transport.down')),
    );
    await pumpScreen(tester);

    expect(find.byKey(const Key('ai-config-discovery-error')), findsOneWidget);
    expect(find.byKey(const Key('ai-config-first-run')), findsNothing);
    // The retry affordance re-runs the discovery.
    await tester.tap(find.byKey(const Key('ai-config-discovery-retry')));
    await tester.pump();
    discovery.value = Right([_config()]);
    await refreshDiscovery(tester);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
    await tester.pump();
  });

  testWidgets('discovery that produced NO answer (transport.connectionError) '
      'renders the dedicated unreachable state with a Retry — not the '
      'generic discovery error, never the first-run form (issue #809)', (
    tester,
  ) async {
    await setupContainer(
      discoveryValue: const Left(
        ProblemError(code: 'transport.connectionError'),
      ),
    );
    await pumpScreen(tester);

    // A failed read is not "no configuration exists": the first-run form
    // (whose save would create a SECOND credential) never renders here.
    expect(
      find.byKey(const Key('ai-config-backend-unreachable')),
      findsOneWidget,
    );
    expect(find.byKey(const Key('ai-config-first-run')), findsNothing);
    expect(find.byKey(const Key('ai-config-discovery-error')), findsNothing);
    // Catalog copy only (AGENTS.md §5) — the same wording the Settings
    // entry's unreachable subtitle uses, so entry and screen agree.
    expect(find.text('Backend not reachable yet'), findsOneWidget);
    expect(
      find.textContaining('This does not mean that no configuration exists'),
      findsOneWidget,
    );

    // The Retry re-runs discovery; once the backend answers, the resolved
    // state renders.
    await tester.tap(
      find.byKey(const Key('ai-config-backend-unreachable-retry')),
    );
    await tester.pump();
    discovery.value = Right([_config()]);
    await refreshDiscovery(tester);

    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
    expect(
      find.byKey(const Key('ai-config-backend-unreachable')),
      findsNothing,
    );
  });

  testWidgets('AI import disabled on this instance (wire code '
      'ai-import.disabled): dedicated state WITHOUT a retry affordance — '
      'retrying cannot fix a server feature flag (issue #422)', (tester) async {
    await setupContainer(
      discoveryValue: const Left(
        ProblemError(code: 'ai-import.disabled', status: 404),
      ),
    );
    await pumpScreen(tester);

    // The dedicated disabled card renders (not the generic retry card).
    expect(find.byKey(const Key('ai-config-disabled')), findsOneWidget);
    expect(find.byKey(const Key('ai-config-discovery-error')), findsNothing);
    expect(
      find.byKey(const Key('ai-config-discovery-retry')),
      findsNothing,
      reason: 'no retry affordance while the feature flag is off',
    );
    expect(find.byKey(const Key('ai-config-first-run')), findsNothing);
    // Code-keyed copy, never the server detail (AGENTS.md §5).
    expect(
      find.textContaining('AI import is not enabled on this instance'),
      findsOneWidget,
    );
  });

  testWidgets('scoped credential-role denial on discovery (wire code '
      'ai-config.forbidden): the localized administrator-role narrative '
      'WITHOUT a retry affordance — a 403 is a denial, not a retryable '
      'load error (issues #470/#643, CodeRabbit review)', (tester) async {
    await pumpScopedDenial(tester, 'ai-config.forbidden');
  });

  testWidgets('scoped credential-role denial on discovery (wire code '
      'settings.forbidden): same localized denial, no retry (issue #470)', (
    tester,
  ) async {
    await pumpScopedDenial(tester, 'settings.forbidden');
  });

  testWidgets('provider discovery refused with the disabled code: the '
      'picker degrades to the disabled copy WITHOUT a retry button '
      '(issue #422)', (tester) async {
    await setupContainer(
      providersValue: const Left(
        ProblemError(code: 'ai-import.disabled', status: 404),
      ),
    );
    await pumpScreen(tester);

    expect(
      find.textContaining('AI import is not enabled on this instance'),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('ai-providers-retry')),
      findsNothing,
      reason: 'retrying cannot flip the backend feature flag',
    );
  });

  testWidgets('the optional image model can be CLEARED ("none") — the '
      'explicit null is honoured, not fallen back to the configured value '
      '(review)', (tester) async {
    await setupContainer();
    // Start configured, then edit.
    discovery.value = Right([_config(imageModel: 'img-1')]);
    await pumpScreen(tester);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);

    final controller = container.read(aiConfigControllerProvider.notifier);
    // The configured state reports the fetched image model.
    expect(
      container.read(aiConfigControllerProvider).selectedImageModelId,
      'img-1',
    );
    // Picking "none" is a REAL intent: the state reports null (not the
    // configured fallback) and the edit carries the clear.
    controller.selectImageModel(null);
    expect(
      container.read(aiConfigControllerProvider).selectedImageModelId,
      isNull,
    );
    await tester.pump();
  });

  testWidgets('create submits the credential then the config; the secret '
      'rides only in the request payload and is remembered as an id', (
    tester,
  ) async {
    await setupContainer();
    await pumpScreen(tester, height: 2400);
    await pickProviderAndModel(tester);
    await tester.enterText(
      find.byKey(const Key('ai-api-key-field')),
      'sk-test-123',
    );
    await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-config-create')));
    await tester.pumpAndSettle();

    expect(repo.submitCalls, 1);
    expect(repo.lastSecret, 'sk-test-123');
    expect(repo.createCalls, 1);
    // The create remembered the config id (fast-path fallback, D2).
    final handoff = secureStorage.store[AiImportHandoffStore.key];
    expect(handoff, contains('config-1'));
    // The SECRET itself never persisted.
    expect(secureStorage.store.values.join().contains('sk-test-123'), isFalse);
    // The discovery refreshed into the configured state.
    discovery.value = Right([_config()]);
    await refreshDiscovery(tester);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
  });

  testWidgets('credential-role denial (403) renders the localized '
      'narrative; the session-only gate lets the call go (D4)', (tester) async {
    await setupContainer(
      providersValue: Right([_provider('openai', LlmProvider.openai)]),
    );
    repo.submitResult = const Left(
      ProblemError(code: 'ai-config.forbidden', status: 403),
    );
    await pumpScreen(tester, height: 2400);
    await pickProviderAndModel(tester);
    await tester.enterText(find.byKey(const Key('ai-api-key-field')), 'sk-1');
    await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-config-create')));
    await tester.pumpAndSettle();

    // D4: the call WAS issued (no client-side capability surface)…
    expect(repo.submitCalls, 1);
    // …and the 403 narrative renders.
    expect(
      find.text('Administrator role required — ask your production admin.'),
      findsOneWidget,
    );
  });

  testWidgets('unknown provider (422): honest degradation, the flow cannot '
      'proceed', (tester) async {
    await setupContainer(
      modelsValue: const Left(
        ProblemError(code: 'provider.unknown', status: 422),
      ),
    );
    await pumpScreen(tester);
    await tester.tap(find.byKey(const Key('ai-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('openai').last);
    await tester.pumpAndSettle();

    // Honest degradation: the model step degrades, the flow cannot
    // proceed to that provider's config.
    expect(
      find.text('Provider unavailable — the model catalog cannot be read.'),
      findsOneWidget,
    );
    expect(find.byKey(const Key('ai-assistant-model-picker')), findsNothing);
    // No assistant model selected → create stays disabled.
    final create = tester.widget<FilledButton>(
      find.byKey(const Key('ai-config-create')),
    );
    expect(create.onPressed, isNull);
  });

  testWidgets('edit conflict (409) renders the changed-elsewhere copy with '
      'NO automatic version-bump re-dispatch', (tester) async {
    await setupContainer(discoveryValue: Right([_config(version: 1)]));
    repo.updateResult = const Left(
      ProblemError(code: 'ai-config.version-mismatch', status: 409),
    );
    await pumpScreen(tester);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);

    await _enterPrompt(tester, 'ai-edit-script-prompt', 'new prompt');
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(
      find.text('Changed elsewhere — refresh and re-apply your edit.'),
      findsOneWidget,
    );
    // Exactly one PATCH — no automatic version-bump re-dispatch.
    expect(repo.updateCalls, 1);
  });

  testWidgets('revoke with confirm: cancel keeps the config; confirm '
      'revokes', (tester) async {
    await setupContainer(discoveryValue: Right([_config()]));
    await pumpScreen(tester);

    await tester.tap(find.byKey(const Key('ai-config-revoke')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('ai-config-revoke-confirm')), findsOneWidget);
    await tester.tap(find.byKey(const Key('ai-config-revoke-cancel')));
    await tester.pumpAndSettle();
    expect(repo.revokeCalls, 0);

    await tester.tap(find.byKey(const Key('ai-config-revoke')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-config-revoke-confirm-yes')));
    await tester.pumpAndSettle();
    expect(repo.revokeCalls, 1);
  });

  testWidgets('the ambiguous-create unresolved card offers both actions; '
      'the credential is never destroyed implicitly', (tester) async {
    await setupContainer();
    // Script: hand-off OK; create times out (ambiguous).
    repo.createResult = const Left(
      ProblemError(code: 'transport.connectionTimeout'),
    );
    // Reconciliation: every list read fails (unknown outcome). The
    // DISCOVERY itself is an empty list — the legitimate first-run state
    // (a FAILED discovery now renders the retry state instead, review).
    repo.listResult = const Left(
      ProblemError(code: 'server.down', status: 500),
    );
    discovery.value = const Right(<AiConfigView>[]);
    await pumpScreen(tester, height: 2400);
    await pickProviderAndModel(tester);
    await tester.enterText(find.byKey(const Key('ai-api-key-field')), 'sk-1');
    await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-config-create')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
    // NO rollback was dispatched (the credential may be referenced).
    expect(
      find.text(
        'The API key could not be removed from the server vault after the '
        'failed setup. Retry the cleanup from the configuration screen.',
      ),
      findsNothing,
    );
    // "Re-check" resolves the state when the config committed meanwhile.
    repo.listResult = Right([_config()]);
    discovery.value = Right([_config()]);
    await tester.tap(find.byKey(const Key('ai-config-unresolved-recheck')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
  });

  // --- First-run prefill (issue #471) -------------------------------------

  testWidgets('first-run prefill: provider + recommended model preselected '
      'and prompt fields seeded from the defaults endpoint (issue #471)', (
    tester,
  ) async {
    await setupContainer(
      defaultsValue: Right(_defaults(script: 'S1', schedule: 'S2')),
      modelsValue: Right([
        _model('gpt-5.6-luna', recommended: true),
        _model('gpt-5.6-terra'),
      ]),
    );
    await pumpScreen(tester);

    final state = container.read(aiConfigControllerProvider);
    // Provider: the first curated provider in display order.
    expect(state.selectedProviderKey, 'openai');
    // Assistant model: the recommended model of the preselected provider.
    expect(state.selectedAssistantModelId, 'gpt-5.6-luna');
    // Prompt fields: seeded from GET /v1/ai-import/defaults (editable).
    expect(state.scriptPrompt, 'S1');
    expect(state.schedulePrompt, 'S2');
    // The rendered fields carry the defaults and the provenance hint shows.
    expect(_codeField(tester, 'ai-script-prompt').controller.fullText, 'S1');
    expect(_codeField(tester, 'ai-schedule-prompt').controller.fullText, 'S2');
    expect(find.byKey(const Key('ai-prefill-hint')), findsOneWidget);
  });

  testWidgets('first-run prefill: a model set with NO recommended model '
      'falls back to the first model (backends that predate the flag)', (
    tester,
  ) async {
    await setupContainer(
      defaultsValue: Right(_defaults()),
      modelsValue: Right([_model('gpt-5.6-luna'), _model('gpt-5.6-terra')]),
    );
    await pumpScreen(tester);
    final state = container.read(aiConfigControllerProvider);
    // No model is recommended → the `orElse` fallback (the first model in
    // the set) is what is actually selected.
    expect(state.selectedAssistantModelId, 'gpt-5.6-luna');
    expect(state.selectedProviderKey, 'openai');
    // No defaults text → no provenance hint.
    expect(find.byKey(const Key('ai-prefill-hint')), findsNothing);
    expect(state.scriptPrompt, '');
    expect(state.schedulePrompt, '');
  });

  testWidgets('first-run prefill: a failed defaults fetch degrades to empty '
      'prompt fields with NO blocking state — the user types by hand', (
    tester,
  ) async {
    await setupContainer(
      defaultsValue: const Left(ProblemError(code: 'transport.down')),
    );
    await pumpScreen(tester);

    final state = container.read(aiConfigControllerProvider);
    // Provider + model preselect is independent of the defaults fetch.
    expect(state.selectedProviderKey, 'openai');
    expect(state.selectedAssistantModelId, 'gpt-5.6-luna');
    expect(state.scriptPrompt, '');
    expect(state.schedulePrompt, '');
    expect(find.byKey(const Key('ai-prefill-hint')), findsNothing);
    // The create flow is NOT blocked by the failed defaults fetch.
    expect(find.byKey(const Key('ai-config-create')), findsOneWidget);
  });

  testWidgets('the user\'s own interaction always wins over the prefill '
      '(issue #471): picking a non-first provider and typing over a prompt', (
    tester,
  ) async {
    await setupContainer(
      defaultsValue: Right(_defaults(script: 'S1', schedule: 'S2')),
    );
    await pumpScreen(tester);

    // Provider: pick a non-first provider — the prefill must NOT flip it
    // back to the first one once the user has chosen.
    final controller = container.read(aiConfigControllerProvider.notifier);
    controller.selectProvider('neuralwatt');
    await tester.pumpAndSettle();
    expect(
      container.read(aiConfigControllerProvider).selectedProviderKey,
      'neuralwatt',
    );
    expect(
      container.read(aiConfigControllerProvider).selectedAssistantModelId,
      isNull,
      reason: 'changing providers must not restore the old assistant model',
    );

    // Prompt: typing into the script field is never clobbered by a later
    // defaults delivery, and the OTHER prefilled prompt (schedule) is NOT
    // wiped by editing the script field (CodeRabbit review, PR #489): the
    // touched-guard is per-field.
    await _enterPrompt(tester, 'ai-script-prompt', 'my custom prompt');
    await tester.pump();
    final after1 = container.read(aiConfigControllerProvider);
    expect(after1.scriptPrompt, 'my custom prompt');
    expect(
      after1.schedulePrompt,
      'S2',
      reason:
          'editing the script prompt must not drop the prefilled '
          'schedule default',
    );

    defaults.value = Right(_defaults(script: 'OVERWRITE', schedule: 'S2'));
    container.invalidate(aiImportDefaultsProvider);
    await tester.pumpAndSettle();
    expect(
      container.read(aiConfigControllerProvider).scriptPrompt,
      'my custom prompt',
      reason: 'a typed prompt must never be replaced by the defaults prefill',
    );
    expect(
      container.read(aiConfigControllerProvider).schedulePrompt,
      'S2',
      reason: 'a prefilled prompt the user did not touch stays prefilled',
    );
  });

  testWidgets('configured state with empty stored prompts falls back to '
      'backend defaults; provider/model still come from the config '
      '(issue #520)', (tester) async {
    await setupContainer(
      discoveryValue: Right([_config()]),
      defaultsValue: Right(_defaults(script: 'S1', schedule: 'S2')),
    );
    await pumpScreen(tester);

    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
    final state = container.read(aiConfigControllerProvider);
    expect(state.selectedProviderKey, 'openai');
    expect(state.selectedAssistantModelId, 'gpt-5.6-luna');
    expect(state.scriptPrompt, 'S1');
    expect(state.schedulePrompt, 'S2');
    expect(
      _codeField(tester, 'ai-edit-script-prompt').controller.fullText,
      'S1',
    );
    expect(
      _codeField(tester, 'ai-edit-schedule-prompt').controller.fullText,
      'S2',
    );

    // Recommended save semantics: an untouched configured save persists the
    // visible defaults, repairing a config that was stored with empty prompts.
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();
    expect(repo.lastUpdateRequest!.prompts['script'], 'S1');
    expect(repo.lastUpdateRequest!.prompts['schedule'], 'S2');
  });

  testWidgets('configured model editor keeps the bound provider while PATCHing '
      'assistant model, image model, vault key, and version (issue #509)', (
    tester,
  ) async {
    await setupContainer(discoveryValue: Right([_config(version: 7)]));
    await pumpScreen(tester);

    final providerPicker = tester.widget<DropdownButtonFormField<String>>(
      find.byKey(const Key('ai-provider-picker')),
    );
    expect(providerPicker.onChanged, isNotNull);

    await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('gpt-5.6-terra').last);
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('ai-image-model-picker')));
    await tester.pumpAndSettle();
    // The image picker shows the IMAGE catalog (issue #732), not the
    // extraction list.
    await tester.tap(find.text('gpt-image-2').last);
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    final sent = repo.lastUpdateRequest!;
    expect(sent.provider, LlmProvider.openai);
    expect(sent.assistantModel, 'gpt-5.6-terra');
    expect(sent.imageModel, 'gpt-image-2');
    expect(sent.vaultKeyId, 'vk-1');
    expect(sent.version, 7);
  });

  testWidgets('provider replacement reuses a retained credential without '
      'asking for its secret again (issue #528)', (tester) async {
    await setupContainer(discoveryValue: Right([_config()]));
    await AiImportHandoffStore.secure().rememberCredential(
      'dev-user',
      'neuralwatt',
      const ProviderCredentialReference(
        settingsId: 'settings-neuralwatt',
        settingsVersion: 1,
        vaultKeyId: 'vk-neuralwatt',
      ),
    );
    await pumpScreen(tester);

    await tester.tap(find.byKey(const Key('ai-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('neuralwatt').last);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('gpt-5.6-terra').last);
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('ai-config-replacement-api-key-field')),
      findsNothing,
    );
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(repo.submitCalls, 0);
    expect(repo.lastUpdateRequest!.provider, LlmProvider.neuralwatt);
    expect(repo.lastUpdateRequest!.vaultKeyId, 'vk-neuralwatt');
  });

  testWidgets('provider replacement submits a new credential and retains it '
      'for later provider switches (issue #528)', (tester) async {
    await setupContainer(discoveryValue: Right([_config()]));
    // A DISTINCT vault key for the replacement provider: the assertion can
    // then fail if the implementation reused the original OpenAI key.
    repo.settingsResult = Right(
      SettingsView(
        (b) => b
          ..id = 'settings-1'
          ..provider = 'neuralwatt'
          ..vaultKeyId = 'vk-neuralwatt'
          ..vaultVersion = 1
          ..version = 1
          ..bindingState = CredentialBindingState.active,
      ),
    );
    await pumpScreen(tester);

    await tester.tap(find.byKey(const Key('ai-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('neuralwatt').last);
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('ai-config-replacement-api-key-field')),
      'new-provider-secret',
    );
    await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('gpt-5.6-terra').last);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(repo.submitCalls, 1);
    expect(repo.lastProvider, 'neuralwatt');
    expect(repo.lastSecret, 'new-provider-secret');
    expect(repo.lastUpdateRequest!.provider, LlmProvider.neuralwatt);
    expect(repo.lastUpdateRequest!.vaultKeyId, 'vk-neuralwatt');
    expect(
      secureStorage.store[AiImportHandoffStore.key],
      contains('neuralwatt'),
    );

    // The just-retained provider can be selected again without a key prompt.
    await tester.tap(find.byKey(const Key('ai-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('openai').last);
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('ai-config-replacement-api-key-field')),
      findsNothing,
    );
  });

  testWidgets('provider replacement retains the new credential when the '
      'config PATCH fails (issue #528)', (tester) async {
    await setupContainer(discoveryValue: Right([_config()]));
    repo.updateResult = const Left(
      ProblemError(code: 'ai-config.version-mismatch', status: 409),
    );
    await pumpScreen(tester);

    await tester.tap(find.byKey(const Key('ai-provider-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('neuralwatt').last);
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('ai-config-replacement-api-key-field')),
      'new-provider-secret',
    );
    await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('gpt-5.6-terra').last);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(repo.submitCalls, 1);
    expect(repo.updateCalls, 1);
    expect(
      find.text('Changed elsewhere — refresh and re-apply your edit.'),
      findsOneWidget,
    );
    expect(
      secureStorage.store[AiImportHandoffStore.key],
      contains('neuralwatt'),
    );
  });

  testWidgets('configured prompt-only edit survives provider-catalog failure '
      'without requiring provider discovery (issue #509)', (tester) async {
    await setupContainer(
      discoveryValue: Right([
        _config(
          prompts: {'script': 'Stored Script', 'schedule': 'Stored Schedule'},
        ),
      ]),
      providersValue: const Left(ProblemError(code: 'transport.down')),
    );
    await pumpScreen(tester);

    await _enterPrompt(
      tester,
      'ai-edit-script-prompt',
      'Edited without catalog',
    );
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(repo.updateCalls, 1);
    expect(repo.lastUpdateRequest!.provider, LlmProvider.openai);
    expect(repo.lastUpdateRequest!.prompts['script'], 'Edited without catalog');
  });

  testWidgets('XML editor highlights tags distinctly and saves the exact '
      'source string without style markup (issue #520)', (tester) async {
    const defaultXml = '<role>Extract scenes</role>';
    const editedXml =
        '<role>Extract scenes</role>\n'
        '<context>Only scenes in this act</context>';
    await setupContainer(
      discoveryValue: Right([_config()]),
      defaultsValue: Right(
        _defaults(script: defaultXml, schedule: '<role>Map days</role>'),
      ),
    );
    await pumpScreen(tester);

    final field = _codeField(tester, 'ai-edit-script-prompt');
    final scheme = Theme.of(
      tester.element(find.byKey(const Key('ai-config-configured'))),
    ).colorScheme;
    final spans = _flattenSpans(field.controller.lastTextSpan!).toList();
    final primaryRuns = spans
        .where((span) => span.style?.color == scheme.primary)
        .map((span) => span.toPlainText())
        .join();
    expect(primaryRuns, contains('<role>'));
    expect(
      spans.map((span) => span.toPlainText()).join(),
      contains('Extract scenes'),
    );

    await _enterPrompt(tester, 'ai-edit-script-prompt', editedXml);
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(container.read(aiConfigControllerProvider).scriptPrompt, editedXml);
    expect(repo.lastUpdateRequest!.prompts['script'], editedXml);
  });

  // --- Edit path: stored prompt texts (issue #490) -------------------------

  testWidgets('edit path: the configured form RENDERS the stored prompt '
      'texts — the fields are never empty at load (issue #490)', (
    tester,
  ) async {
    await setupContainer(
      discoveryValue: Right([
        _config(
          prompts: {'script': 'Stored Script', 'schedule': 'Stored Schedule'},
        ),
      ]),
    );
    await pumpScreen(tester);

    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
    final state = container.read(aiConfigControllerProvider);
    // State seeds the stored texts…
    expect(state.scriptPrompt, 'Stored Script');
    expect(state.schedulePrompt, 'Stored Schedule');
    // …and the rendered text fields carry them (the same `_sync`
    // mechanism the prefill already uses, issue #471).
    expect(
      _codeField(tester, 'ai-edit-script-prompt').controller.fullText,
      'Stored Script',
    );
    expect(
      _codeField(tester, 'ai-edit-schedule-prompt').controller.fullText,
      'Stored Schedule',
    );
    // The edit form never shows the first-run prefill provenance hint.
    expect(find.byKey(const Key('ai-prefill-hint')), findsNothing);
  });

  testWidgets('edit path: saving an UNTOUCHED edit preserves the stored '
      'prompts — the update does NOT send an empty map (issue #490)', (
    tester,
  ) async {
    await setupContainer(
      discoveryValue: Right([
        _config(
          version: 3,
          prompts: {'script': 'Stored Script', 'schedule': 'Stored Schedule'},
        ),
      ]),
    );
    await pumpScreen(tester);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);

    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    expect(repo.updateCalls, 1);
    final sent = repo.lastUpdateRequest!;
    // The prompt map echoes the STORED texts — nothing is cleared by an
    // untouched save.
    expect(sent.prompts['script'], 'Stored Script');
    expect(sent.prompts['schedule'], 'Stored Schedule');
    // The optimistic lock still rides the fetched version.
    expect(sent.version, 3);
  });

  testWidgets('edit path: clearing a stored prompt field is a REAL "remove '
      'prompt" intent — the key is omitted from the update, the other '
      'stored prompt is preserved (issue #490)', (tester) async {
    await setupContainer(
      discoveryValue: Right([
        _config(
          prompts: {'script': 'Stored Script', 'schedule': 'Stored Schedule'},
        ),
      ]),
    );
    await pumpScreen(tester);
    expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);

    // Clear ONLY the script field; the schedule field stays untouched.
    await _enterPrompt(tester, 'ai-edit-script-prompt', '');
    await tester.tap(find.byKey(const Key('ai-config-edit-save')));
    await tester.pumpAndSettle();

    final sent = repo.lastUpdateRequest!;
    // Clearing is a deliberate removal: the cleared key is OMITTED (the
    // backend replaces the map wholesale; omitting = remove).
    expect(sent.prompts.containsKey('script'), isFalse);
    // The untouched stored schedule prompt survives.
    expect(sent.prompts['schedule'], 'Stored Schedule');
  });

  // Task 6.3 (`ai-import` — the configuration surface must say when a stored
  // prompt overrides the deployment default, and offer a reset).
  testWidgets('a stored override is NAMED per kind and the reset writes the '
      'deployment default into the editor', (tester) async {
    await setupContainer(
      discoveryValue: Right([
        _config(
          prompts: const {'script': 'STORED'},
          storedPromptKinds: const [DocumentKind.script],
        ),
      ]),
      defaultsValue: Right(
        _defaults(
          script: 'deployment script default',
          schedule: 'sched default',
        ),
      ),
    );
    await pumpScreen(tester);

    // Script: an override is in effect -> say so, and offer the way out.
    expect(find.textContaining('A stored prompt is in effect'), findsOneWidget);
    expect(find.byKey(const Key('ai-prompt-reset-script')), findsOneWidget);
    // Schedule: no override -> the deployment default governs every run.
    expect(
      find.textContaining('No stored prompt — the deployment default is in'),
      findsOneWidget,
    );
    expect(find.byKey(const Key('ai-prompt-reset-schedule')), findsNothing);

    await tester.tap(find.byKey(const Key('ai-prompt-reset-script')));
    await tester.pumpAndSettle();
    // The editor now holds the deployment text; saving is what persists it
    // (a reset never dispatches a command behind the user's back).
    expect(
      _codeField(tester, 'ai-edit-script-prompt').controller.fullText,
      'deployment script default',
    );
    expect(
      container.read(aiConfigControllerProvider).scriptPrompt,
      'deployment script default',
    );
    expect(repo.updateCalls, 0, reason: 'reset is a draft edit, not a command');
  });

  testWidgets('reset is DISABLED when the deployment defaults could not be '
      'fetched — there is nothing honest to reset to', (tester) async {
    await setupContainer(
      discoveryValue: Right([
        _config(
          prompts: const {'script': 'stored'},
          storedPromptKinds: const [DocumentKind.script],
        ),
      ]),
      defaultsValue: const Left(ProblemError(code: 'ai.defaults-missing')),
    );
    await pumpScreen(tester);

    expect(
      tester
          .widget<TextButton>(find.byKey(const Key('ai-prompt-reset-script')))
          .onPressed,
      isNull,
    );
  });

  testWidgets('a server that does not report stored kinds claims NOTHING about '
      'overrides — absence is not "no override" (honest degradation)', (
    tester,
  ) async {
    await setupContainer(
      discoveryValue: Right([
        _config(prompts: const {'script': 'stored'}),
      ]),
    );
    await pumpScreen(tester);

    expect(find.textContaining('A stored prompt is in effect'), findsNothing);
    expect(
      find.textContaining('No stored prompt — the deployment default'),
      findsNothing,
    );
    expect(find.byKey(const Key('ai-prompt-reset-script')), findsNothing);
  });

  testWidgets('the AI-literacy helper card precedes the first-run and the '
      'configured forms and stays persistent (issue #538)', (tester) async {
    await setupContainer();
    await pumpScreen(tester);
    // First-run state: helper ABOVE the form.
    expect(find.byKey(const Key('ai-config-literacy')), findsOneWidget);
    final literacyY = tester
        .getTopLeft(find.byKey(const Key('ai-config-literacy')))
        .dy;
    final formY = tester
        .getTopLeft(find.byKey(const Key('ai-config-first-run')))
        .dy;
    expect(
      literacyY < formY,
      isTrue,
      reason: 'the Art. 4 helper is scroll-ordered above the forms',
    );

    // The CONFIGURED state too: a configured discovery result must keep the
    // helper card (and keep it above the configured form) — a first-run-only
    // assertion cannot detect its removal there.
    discovery.value = Right([_config()]);
    await refreshDiscovery(tester);
    expect(find.byKey(const Key('ai-config-literacy')), findsOneWidget);
    final configuredLiteracyY = tester
        .getTopLeft(find.byKey(const Key('ai-config-literacy')))
        .dy;
    final configuredFormY = tester
        .getTopLeft(find.byKey(const Key('ai-config-configured')))
        .dy;
    expect(
      configuredLiteracyY < configuredFormY,
      isTrue,
      reason: 'the helper is also scroll-ordered above the configured form',
    );
  });

  group(
    'model pricing signals in the pickers (issue #675, flutter-ai-config)',
    () {
      testWidgets('a priced model renders the formatted token + energy rate — '
          'never a hardcoded price', (tester) async {
        await setupContainer(
          modelsValue: Right([
            _model(
              'm-priced',
              pricing: _pricing(energyNanoPerKwh: 10000000000),
            ),
            _model('m-unpriced'),
          ]),
        );
        await pumpScreen(tester);
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('openai').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
        await tester.pumpAndSettle();

        // Formatted from ModelInfo.pricing — input $1.45 / output $4 per 1M
        // tokens, plus the energy rate $10 / kWh.
        expect(
          find.text(r'$1.45 → $4 / 1M tokens · $10 / kWh'),
          findsOneWidget,
        );
        // The unpriced model renders the localized Unknown copy.
        expect(find.text('Unknown'), findsOneWidget);
        // NEVER a fabricated zero anywhere in the menu.
        expect(find.textContaining(r'$0.00'), findsNothing);
        expect(find.text('0'), findsNothing);
      });

      testWidgets('an unpriced (Ollama-style) model renders Unknown and never '
          'a zero — the pricing==null honesty rule', (tester) async {
        await setupContainer(
          providersValue: Right([_provider('ollama', LlmProvider.ollama)]),
          modelsValue: Right([_model('llama-local'), _model('qwen-local')]),
        );
        await pumpScreen(tester);
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ollama').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
        await tester.pumpAndSettle();

        expect(find.text('Unknown'), findsNWidgets(2));
        expect(find.textContaining(r'$0'), findsNothing);
        expect(find.text('0'), findsNothing);
      });

      testWidgets('an image model renders its IMAGE-specific rate — flat per '
          'image or per 1M image-output tokens, never a zero token caption '
          '(issue #732, CodeRabbit review)', (tester) async {
        await setupContainer(
          imageModelsValue: Right([
            // OpenAI-style: flat per-image rate (backend seed:
            // image_nano_per_unit = 40000000, token rates 0).
            _model(
              'gpt-image-2',
              pricing: _pricing(imageNanoPerUnit: 40000000),
            ),
            // Gemini-style: image-output token rate (backend seed:
            // image_output_nano_per_million = 120000000).
            _model(
              'gemini-3.1-flash-image',
              pricing: _pricing(imageOutputNanoPerMillion: 120000000),
            ),
          ]),
        );
        await pumpScreen(tester, height: 2400);
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('openai').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-image-model-picker')));
        await tester.pumpAndSettle();

        // The applicable image rate is formatted, never the token caption
        // (whose seeded rates are 0 → a misleading "$0.00 → $0.00").
        expect(find.text(r'$0.04 / image'), findsOneWidget);
        expect(find.text(r'$0.12 / 1M image tokens'), findsOneWidget);
        expect(find.textContaining(r'$0.00 → $0.00'), findsNothing);
      });
    },
  );

  group('cost display preference selector (issue #675, flutter-ai-config)', () {
    testWidgets('the selector defaults to token and the create carries the '
        'switched energy preference', (tester) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Default is token (spec: defaulting to `token`).
      final selector = tester.widget<SegmentedButton<CostDisplayPreference>>(
        find.byKey(const Key('ai-cost-display-picker')),
      );
      expect(selector.selected, {CostDisplayPreference.token});

      await pickProviderAndModel(tester);
      // Switch to energy.
      await tester.ensureVisible(
        find.byKey(const Key('ai-cost-display-picker')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-cost-display-energy')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-test-123',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      expect(repo.createCalls, 1);
      expect(
        repo.lastCreateRequest!.costDisplayPreference,
        CostDisplayPreference.energy,
      );
    });

    testWidgets('the configured form echoes the stored preference and the '
        'PATCH carries it', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config().rebuild(
            (b) => b..costDisplayPreference = CostDisplayPreference.energy,
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      // The selector echoes the configured value.
      final selector = tester.widget<SegmentedButton<CostDisplayPreference>>(
        find.byKey(const Key('ai-cost-display-picker')),
      );
      expect(selector.selected, {CostDisplayPreference.energy});

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(
        repo.lastUpdateRequest!.costDisplayPreference,
        CostDisplayPreference.energy,
      );
    });

    // --- Vision slot preservation (issue #1013) ---

    testWidgets('a save resends the STORED vision slot instead of clearing it '
        '(issue #1013 review)', (tester) async {
      // The patched tri-state serializer emits an explicit JSON `null` for
      // every UNSET vision field, and the backend reads `null` as "clear". A
      // save that leaves them unset therefore wipes a Vision pair written
      // through another client, and page images silently fall back to the
      // assistant pair.
      await setupContainer(
        discoveryValue: Right([
          _config().rebuild(
            (b) => b
              ..visionProvider = LlmProvider.ovhcloud
              ..visionModel = 'qwen3-vl-30b-a3b'
              ..visionVaultKeyId = 'vk-vision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      final sent = repo.lastUpdateRequest!;
      expect(sent.visionProvider, LlmProvider.ovhcloud);
      expect(sent.visionModel, 'qwen3-vl-30b-a3b');
      expect(sent.visionVaultKeyId, 'vk-vision');
    });

    // --- Reasoning effort (2026-11-20 output-budget investigation) ---

    testWidgets('the picker offers exactly the levels the selected model '
        'declares, plus auto — never a level it would refuse with a 422', (
      tester,
    ) async {
      await setupContainer(
        modelsValue: Right([
          // GLM-style catalogue: `low|high`, NO `medium`. This is the set the
          // backend would accept, so `medium` must not be offered.
          _model(
            'gpt-5.6-luna',
            efforts: [ReasoningEffort.low, ReasoningEffort.high],
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);
      await pickProviderAndModel(tester);

      expect(
        find.byKey(const Key('ai-reasoning-effort-picker')),
        findsOneWidget,
      );
      final picker = tester.widget<DropdownButton<ReasoningEffortChoice>>(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      // `auto` is always offered, the declared levels follow in enum order —
      // and nothing the pair does not declare, because the aggregate would
      // answer that with a 422 at save time.
      expect(picker.items!.map((item) => item.value).toList(), [
        ReasoningEffortChoice.auto,
        ReasoningEffortChoice.low,
        ReasoningEffortChoice.high,
      ]);
      expect(picker.value, ReasoningEffortChoice.auto);
    });

    testWidgets('the picker stays ONE readable row on a 360dp phone with every '
        'level declared', (tester) async {
      await setupContainer(
        modelsValue: Right([
          _model('gpt-5.6-luna', efforts: ReasoningEffort.values.toList()),
        ]),
      );
      // The narrowest supported Android width in the TEMPLATE locale: German
      // labels are the longest ones the control has to survive.
      await pumpScreen(
        tester,
        height: 2400,
        width: 360,
        locale: const Locale('de'),
      );
      await pickProviderAndModel(tester);
      await tester.ensureVisible(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      await tester.pumpAndSettle();

      expect(
        tester.takeException(),
        isNull,
        reason: 'the picker must not overflow a 360dp row',
      );

      // The regression this pins: the five segments of the old control did not
      // fit 328dp of content width, so each label was squeezed into a
      // per-character column ("Automatisch" rendered 11px wide and 220px
      // tall) and the row grew to 236px. One row is the whole claim.
      final pickerRect = tester.getRect(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      expect(
        pickerRect.height,
        lessThanOrEqualTo(64),
        reason: 'the picker must stay a single row, was ${pickerRect.height}px',
      );
      expect(pickerRect.right, lessThanOrEqualTo(360));

      // Narrow must not mean fewer choices: the menu offers `auto` plus every
      // level the model declares.
      await tester.tap(find.byKey(const Key('ai-reasoning-effort-picker')));
      await tester.pumpAndSettle();
      for (final level in ReasoningEffort.values) {
        expect(
          find.byKey(Key('ai-reasoning-effort-${level.name}')).last,
          findsOneWidget,
          reason: '${level.name} must stay reachable on a 360dp phone',
        );
      }
    });

    testWidgets('a model that declares no parameter renders the honest '
        'sentence instead of an empty picker', (tester) async {
      // The default fixture carries no capability: the pre-field backend AND
      // a provider catalogue without the parameter look like this.
      await setupContainer();
      await pumpScreen(tester, height: 2400);
      await pickProviderAndModel(tester);

      expect(find.byKey(const Key('ai-reasoning-effort-picker')), findsNothing);
      expect(
        find.byKey(const Key('ai-reasoning-effort-unavailable')),
        findsOneWidget,
      );
    });

    testWidgets('the chosen level reaches the create request', (tester) async {
      await setupContainer(
        modelsValue: Right([
          _model('gpt-5.6-luna', efforts: [ReasoningEffort.low]),
        ]),
      );
      await pumpScreen(tester, height: 2400);
      await pickProviderAndModel(tester);
      await pickReasoningEffort(tester, 'low');
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-test-123',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      expect(repo.createCalls, 1);
      expect(
        repo.lastCreateRequest!.reasoningEffort,
        ReasoningEffortChoice.low,
      );
    });

    testWidgets('the configured form echoes the stored level', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(reasoningEffort: ReasoningEffortChoice.high),
        ]),
        modelsValue: Right([
          _model(
            'gpt-5.6-luna',
            efforts: [ReasoningEffort.low, ReasoningEffort.high],
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      final picker = tester.widget<DropdownButton<ReasoningEffortChoice>>(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      expect(picker.value, ReasoningEffortChoice.high);
    });

    testWidgets('RESETTING a stored level to auto reaches the PATCH — the '
        'direction a nullable field could never express', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(reasoningEffort: ReasoningEffortChoice.high),
        ]),
        modelsValue: Right([
          _model(
            'gpt-5.6-luna',
            efforts: [ReasoningEffort.low, ReasoningEffort.high],
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      await pickReasoningEffort(tester, 'auto');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // `auto` is a VALUE on the wire — not an omitted field, not a null. This
      // is the assertion that pins Option A: with `Option<ReasoningEffort>` the
      // generated client would have dropped the field and the level would have
      // survived the user's reset.
      expect(
        repo.lastUpdateRequest!.reasoningEffort,
        ReasoningEffortChoice.auto,
      );
    });

    testWidgets('switching to a model that does not declare the drafted level '
        'drops the draft to auto instead of dispatching a 422', (tester) async {
      await setupContainer(
        modelsValue: Right([
          _model('gpt-5.6-luna', efforts: [ReasoningEffort.medium]),
          // The second model declares nothing (a provider catalogue without the
          // parameter) — a draft of `medium` must not survive the switch.
          _model('gpt-5.6-terra'),
        ]),
      );
      await pumpScreen(tester, height: 2400);
      await pickProviderAndModel(tester);
      await pickReasoningEffort(tester, 'medium');

      // Switch to the model that declares nothing: the picker gives way to the
      // honest sentence.
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-terra').last);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-reasoning-effort-picker')), findsNothing);

      // Switch BACK: the draft no longer holds the level it did before, which
      // is the actual claim — a hidden picker alone would prove nothing.
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();

      final picker = tester.widget<DropdownButton<ReasoningEffortChoice>>(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      expect(picker.value, ReasoningEffortChoice.auto);
    });

    // --- Reasoning-effort selector: catalogue rotation and unknown catalogues
    // (review findings 4 and 5) ---

    testWidgets('a stored level the model no longer declares stays visible, '
        'selected AND unchanged (catalogue rotation)', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          // Stored while the same model id declared `minimal` (Neuralwatt); the
          // catalogue now declares `low|high` (the OpenCode shape).
          _config(reasoningEffort: ReasoningEffortChoice.minimal),
        ]),
        modelsValue: Right([
          _model(
            'gpt-5.6-luna',
            efforts: [ReasoningEffort.low, ReasoningEffort.high],
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      final picker = tester.widget<DropdownButton<ReasoningEffortChoice>>(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      // The effective choice is the stored level — a picker that renders NO
      // selected segment while the PATCH still carries `minimal` is the bug.
      expect(picker.value, ReasoningEffortChoice.minimal);
      expect(
        find.byKey(const Key('ai-reasoning-effort-minimal')),
        findsOneWidget,
        reason: 'the undeclared stored level must stay visible',
      );
      expect(
        picker.items!
            .firstWhere((item) => item.value == ReasoningEffortChoice.minimal)
            .enabled,
        isFalse,
        reason: 'it is not choosable — it is shown, not offered',
      );
      // `auto` and the levels the model DOES declare stay choosable.
      for (final choice in [
        ReasoningEffortChoice.auto,
        ReasoningEffortChoice.low,
        ReasoningEffortChoice.high,
      ]) {
        expect(
          picker.items!.firstWhere((item) => item.value == choice).enabled,
          isTrue,
          reason: '$choice must stay selectable',
        );
      }
      // The rotation is stated instead of silently corrected.
      expect(
        find.byKey(const Key('ai-reasoning-effort-stored')),
        findsOneWidget,
      );

      // An untouched save transmits the STORED level: the user changed nothing,
      // so the value the aggregate keeps must not silently become `auto`.
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(repo.updateCalls, 1);
      expect(
        repo.lastUpdateRequest!.reasoningEffort,
        ReasoningEffortChoice.minimal,
      );

      // Only an EXPLICIT pick moves it — here the existing reset path.
      await pickReasoningEffort(tester, 'auto');
      expect(find.byKey(const Key('ai-reasoning-effort-stored')), findsNothing);
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(
        repo.lastUpdateRequest!.reasoningEffort,
        ReasoningEffortChoice.auto,
      );
    });

    testWidgets('a failed model catalogue is UNKNOWN, not "this model offers '
        'nothing" — and does not reset the stored level', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(reasoningEffort: ReasoningEffortChoice.high),
        ]),
        modelsValue: const Left(
          ProblemError(code: 'ai-import.models-unavailable', status: 503),
        ),
      );
      await pumpScreen(tester, height: 2400);

      // A 503 of the catalogue must never become a statement about the model.
      expect(
        find.byKey(const Key('ai-reasoning-effort-unavailable')),
        findsNothing,
      );
      expect(
        find.byKey(const Key('ai-reasoning-effort-unknown')),
        findsOneWidget,
      );
      final picker = tester.widget<DropdownButton<ReasoningEffortChoice>>(
        find.byKey(const Key('ai-reasoning-effort-picker')),
      );
      expect(
        picker.value,
        ReasoningEffortChoice.high,
        reason: 'the stored level is kept, not reset to auto',
      );

      // A prompt-only edit over the unknown catalogue still carries `high`.
      await _enterPrompt(tester, 'ai-edit-script-prompt', 'Edited blind');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(repo.updateCalls, 1);
      expect(
        repo.lastUpdateRequest!.reasoningEffort,
        ReasoningEffortChoice.high,
      );
    });

    testWidgets('a LOADING model catalogue is unknown too — the same false '
        'sentence must not render', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(reasoningEffort: ReasoningEffortChoice.high),
        ]),
        modelsPending: true,
      );
      await pumpScreen(tester, height: 2400, settle: false);

      expect(
        find.byKey(const Key('ai-reasoning-effort-unavailable')),
        findsNothing,
        reason: 'a pending catalogue knows nothing about the model',
      );
      expect(
        find.byKey(const Key('ai-reasoning-effort-unknown')),
        findsOneWidget,
      );
    });

    // --- Decision Model section (issue #723) ---

    testWidgets('first-run: the decision section renders with the honest '
        'disabled default and no model picker', (tester) async {
      await setupContainer();
      await pumpScreen(tester);

      expect(find.byKey(const Key('ai-decision-section')), findsOneWidget);
      expect(
        find.byKey(const Key('ai-decision-provider-disabled')),
        findsOneWidget,
      );
      expect(find.byKey(const Key('ai-decision-model-picker')), findsNothing);
    });

    testWidgets('same decision provider: the same-key toggle renders (on by '
        'default) and create reuses the extraction vault key without a '
        'second credential (issue #723, spec scenario 1)', (tester) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Extraction provider = neuralwatt.
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();

      // Decision provider = neuralwatt (the same provider).
      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      // The model picker renders with the DECISION catalog (issue #731:
      // `clef-flash`/`clef`, not the extraction list); the same-key toggle
      // renders ON; no separate decision key field.
      expect(find.byKey(const Key('ai-decision-model-picker')), findsOneWidget);
      await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('clef-flash').last);
      await tester.pumpAndSettle();
      final toggle = tester.widget<CheckboxListTile>(
        find.byKey(const Key('ai-decision-same-key-toggle')),
      );
      expect(toggle.value, isTrue);
      expect(find.byKey(const Key('ai-decision-api-key-field')), findsNothing);

      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'extraction-secret',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      // Exactly ONE credential submission (the extraction key), and the
      // create carries the decision slot bound to the SAME vault key.
      expect(repo.submitCalls, 1);
      expect(repo.lastCreateRequest!.decisionProvider, LlmProvider.neuralwatt);
      expect(
        repo.lastCreateRequest!.decisionVaultKeyId,
        repo.lastCreateRequest!.vaultKeyId,
      );
      expect(repo.lastCreateRequest!.decisionModel, 'clef-flash');
    });

    testWidgets('split billing: a different decision provider prompts for a '
        'separate key, binds it as a second credential and remembers it '
        '(issue #723, spec scenario 2)', (tester) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Extraction provider = openai (default suggestion).
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();

      // Decision provider = neuralwatt (different from extraction).
      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      // No same-key toggle across providers; the masked decision key
      // field renders instead.
      expect(
        find.byKey(const Key('ai-decision-same-key-toggle')),
        findsNothing,
      );
      expect(
        find.byKey(const Key('ai-decision-api-key-field')),
        findsOneWidget,
      );

      await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('clef-flash').last);
      await tester.pumpAndSettle();

      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'extraction-secret',
      );
      await tester.enterText(
        find.byKey(const Key('ai-decision-api-key-field')),
        'decision-secret',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      // TWO credential submissions: the extraction one (openai) and the
      // decision one (neuralwatt — the provider the user selected).
      expect(repo.submitCalls, 2);
      expect(repo.lastProvider, 'neuralwatt');
      expect(repo.lastCreateRequest!.decisionProvider, LlmProvider.neuralwatt);
      expect(repo.lastCreateRequest!.decisionVaultKeyId, isNotNull);

      // The decision credential reference is remembered under the
      // decision-scoped hand-off slot for the next edit.
      final sub = (await container.read(authSessionControllerProvider.future))!
          .sub;
      final remembered = (await AiImportHandoffStore.secure().read(sub))
          .getRight()
          .toNullable()!;
      expect(remembered.decisionCredentialFor('neuralwatt'), isNotNull);
    });

    testWidgets('the decision model picker surfaces the curated DECISION '
        'catalog (neuralwatt: clef-flash/clef) while the assistant picker '
        'stays on the extraction list (issue #731 regression)', (tester) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Extraction provider = neuralwatt, assistant model picked from the
      // extraction catalog.
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      // The assistant picker shows the EXTRACTION list only.
      expect(find.text('gpt-5.6-luna').last, findsOneWidget);
      expect(find.text('clef-flash'), findsNothing);
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();

      // Decision provider = neuralwatt: the decision picker must show the
      // curated decision catalog (clef-flash/clef), NOT the extraction
      // list (deepseek/glm/kimi/qwen stand-ins are the gpt fixtures here).
      // The key-aware decision fixture (see setupContainer) only serves the
      // clef catalog for the 'neuralwatt' key — a controller that called the
      // decision route with the extraction provider's key (or the extraction
      // provider function) would surface gpt entries here and fail below.
      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
      await tester.pumpAndSettle();
      // The decision catalog is open: clef-flash and clef are present.
      expect(find.text('clef-flash').last, findsOneWidget);
      expect(find.text('clef').last, findsOneWidget);
      // …and the extraction entries are NOT in the decision menu.
      expect(find.text('gpt-5.6-terra'), findsNothing);
      await tester.tap(find.text('clef-flash').last);
      await tester.pumpAndSettle();

      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'extraction-secret',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      // The create carries a decision model from the DECISION catalog.
      expect(repo.lastCreateRequest!.decisionModel, 'clef-flash');
    });

    testWidgets('the decision picker degrades with the honest 422 "provider '
        'unavailable" copy — never the generic catalog copy, and never at '
        'the expense of the assistant picker (issue #731 fix point 4)', (
      tester,
    ) async {
      // The decision-models route answers 422 for this provider (unknown /
      // not decision-capable). Pre-fix the decision picker flattened EVERY
      // failure to `aiConfigModelCatalogUnavailable`, so a provider the
      // server rejects outright looked like a transient catalog problem.
      await setupContainer(
        decisionModelsValue: const Left(
          ProblemError(code: 'provider.unknown', status: 422),
        ),
      );
      await pumpScreen(tester, height: 2400);

      // Extraction provider = neuralwatt (its assistant catalog resolves).
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      // 422 → the provider-unavailable narrative, exactly as the assistant
      // and image pickers render it.
      expect(find.byKey(const Key('ai-decision-models-degraded')), findsOne);
      expect(
        find.text('Provider unavailable — the model catalog cannot be read.'),
        findsOneWidget,
      );
      expect(find.text('The model catalog could not be loaded.'), findsNothing);
      // No decision picker to pick from, so the section cannot bind a model.
      expect(find.byKey(const Key('ai-decision-model-picker')), findsNothing);
      // …while the assistant catalog is UNAFFECTED by the decision route's
      // failure (the two providers are independent).
      expect(find.byKey(const Key('ai-assistant-model-picker')), findsOne);
    });

    testWidgets('a non-422 decision-catalog failure keeps the generic '
        '"catalog could not be loaded" copy (issue #731 fix point 4)', (
      tester,
    ) async {
      await setupContainer(
        decisionModelsValue: const Left(
          ProblemError(code: 'transport.error', status: 503),
        ),
      );
      await pumpScreen(tester, height: 2400);

      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      // A transport-class failure is NOT a provider-unavailable verdict: the
      // catalog copy stays, so the 422 branch is a real discriminator rather
      // than a blanket replacement.
      expect(find.byKey(const Key('ai-decision-models-degraded')), findsOne);
      expect(
        find.text('The model catalog could not be loaded.'),
        findsOneWidget,
      );
      expect(
        find.text('Provider unavailable — the model catalog cannot be read.'),
        findsNothing,
      );
    });

    testWidgets('the image model picker surfaces the curated IMAGE catalog '
        '(openai: gpt-image-*) while the assistant picker stays on the '
        'extraction list (issue #732 regression)', (tester) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Extraction provider = openai (the first curated provider, also the
      // first-run suggestion). The image picker must show the IMAGE
      // catalog (gpt-image-*), NOT the extraction list — pre-#732 it
      // iterated the same state.models list as the assistant picker.
      await tester.tap(find.byKey(const Key('ai-image-model-picker')));
      await tester.pumpAndSettle();
      expect(find.text('gpt-image-2').last, findsOneWidget);
      expect(find.text('gpt-image-1').last, findsOneWidget);
      // …and the extraction entries are NOT in the image menu.
      expect(find.text('gpt-5.6-terra'), findsNothing);
      await tester.tap(find.text('gpt-image-2').last);
      await tester.pumpAndSettle();

      // The assistant picker still lists the EXTRACTION catalog.
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      expect(find.text('gpt-5.6-luna').last, findsOneWidget);
      // gpt-image-1 is unselected, so its only possible render is inside
      // the (closed) image picker — absent here means the assistant menu
      // carries no image entries.
      expect(find.text('gpt-image-1'), findsNothing);
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();

      // The picked image model rides the create payload.
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'extraction-secret',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      expect(repo.lastCreateRequest!.imageModel, 'gpt-image-2');
    });

    testWidgets('the image model picker collapses to "— none —" with a '
        'greyed-out field and a hint for a text-only provider '
        '(issue #732 honest degradation)', (tester) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Extraction provider = neuralwatt — no curated image models (the
      // backend serves an EMPTY 200 on the image-models route).
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      // The picker renders greyed out (null onChanged) with the hint —
      // the honest "no image models" degradation, never the LLM list.
      final imagePicker = tester.widget<DropdownButtonFormField<String?>>(
        find.byKey(const Key('ai-image-model-picker')),
      );
      expect(imagePicker.onChanged, isNull);
      expect(find.byKey(const Key('ai-image-models-none')), findsOneWidget);
    });

    testWidgets('the image picker stays usable when the assistant catalog is '
        'degraded — independent honest states (issue #732, CodeRabbit '
        'review)', (tester) async {
      await setupContainer(
        // Assistant/extraction catalog fails (e.g. 422 provider
        // unavailable) while the image catalog succeeds.
        modelsValue: const Left(
          ProblemError(code: 'provider.unavailable', status: 422),
        ),
      );
      await pumpScreen(tester, height: 2400);

      // The assistant picker renders its degraded copy…
      expect(find.byKey(const Key('ai-models-degraded')), findsOneWidget);
      // …while the image picker is STILL rendered and usable — a user
      // editing an existing configuration can change or clear its image
      // model although the assistant catalog is degraded.
      await tester.tap(find.byKey(const Key('ai-image-model-picker')));
      await tester.pumpAndSettle();
      expect(find.text('gpt-image-2').last, findsOneWidget);
      await tester.tap(find.text('gpt-image-2').last);
      await tester.pumpAndSettle();
      expect(
        container.read(aiConfigControllerProvider).selectedImageModelId,
        'gpt-image-2',
      );
    });

    testWidgets('edit: an untouched decision slot echoes the stored binding — '
        'no accidental clear (issue #723, task 1.2)', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            decisionProvider: LlmProvider.neuralwatt,
            decisionModel: 'clef-flash',
            decisionVaultKeyId: 'vk-decision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(repo.lastUpdateRequest!.decisionProvider, LlmProvider.neuralwatt);
      expect(repo.lastUpdateRequest!.decisionModel, 'clef-flash');
      expect(repo.lastUpdateRequest!.decisionVaultKeyId, 'vk-decision');
    });

    testWidgets('edit: a stored SAME-PROVIDER split-billing binding survives '
        'an untouched save — the derived toggle stays off and the stored '
        'decision key is echoed, never rebound to the extraction key '
        '(CodeRabbit review, issue #723)', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            decisionProvider: LlmProvider.openai,
            decisionModel: 'clef-flash',
            decisionVaultKeyId: 'vk-decision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      // The same-provider toggle renders, DERIVED OFF from the stored
      // split-billing binding (decision key ≠ extraction key).
      final toggle = tester.widget<CheckboxListTile>(
        find.byKey(const Key('ai-decision-same-key-toggle')),
      );
      expect(toggle.value, isFalse);

      // An unrelated save (no decision interaction) echoes the stored
      // binding — it must NOT silently rebind to the extraction key.
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(repo.lastUpdateRequest!.decisionProvider, LlmProvider.openai);
      expect(repo.lastUpdateRequest!.decisionModel, 'clef-flash');
      expect(repo.lastUpdateRequest!.decisionVaultKeyId, 'vk-decision');
      expect(repo.lastUpdateRequest!.vaultKeyId, 'vk-1');
    });

    testWidgets('edit: picking the disabled entry CLEARS the decision slot '
        'via the tri-state explicit null (issue #723)', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            decisionProvider: LlmProvider.neuralwatt,
            decisionModel: 'clef-flash',
            decisionVaultKeyId: 'vk-decision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-decision-provider-disabled')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // The patched tri-state serializer sends explicit JSON nulls — the
      // backend clears the stored Decision Model (omitted would keep it).
      expect(repo.lastUpdateRequest!.decisionProvider, isNull);
      expect(repo.lastUpdateRequest!.decisionModel, isNull);
      expect(repo.lastUpdateRequest!.decisionVaultKeyId, isNull);
    });

    // --- Zero-data-retention attestation (issue #968) ---

    group('zero-data-retention attestation (issue #968)', () {
      testWidgets(
        'create: the ZDR attestation is OFF by default and travels on '
        'the create request once enabled (issue #968)',
        (tester) async {
          await setupContainer();
          await pumpScreen(tester, height: 2400);

          // Fail-closed default: an untouched form attests nothing.
          final toggle = tester.widget<CheckboxListTile>(
            find.byKey(const Key('ai-zdr-attested-toggle')),
          );
          expect(toggle.value, isFalse);

          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isTrue,
          );

          await tester.enterText(
            find.byKey(const Key('ai-api-key-field')),
            'extraction-secret',
          );
          await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();

          expect(repo.lastCreateRequest!.zdrAttested, isTrue);
        },
      );

      testWidgets(
        'edit: a stored attestation is seeded ON and an unrelated save '
        'keeps it, while flipping it off revokes it explicitly (issue #968)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: true)]),
          );
          await pumpScreen(tester, height: 2400);

          // The stored attestation is the seeded baseline, so an unrelated save
          // (the prompt is untouched) is not an unsaved change.
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isTrue,
          );

          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(repo.lastUpdateRequest!.zdrAttested, isTrue);

          // Revoking it is an explicit, dispatched change — never a silent side
          // effect of another edit.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(repo.lastUpdateRequest!.zdrAttested, isFalse);
        },
      );

      testWidgets(
        'edit: a successful save retires the attestation draft, so another '
        "client's revocation is no longer masked by it (issue #968 review)",
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);

          // The operator attests the account and saves it.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(repo.lastUpdateRequest!.zdrAttested, isTrue);

          // Another client now REVOKES the attestation. Its value reaches the
          // app only through discovery, so the toggle must fall back to the
          // stored configuration instead of rendering the retired draft —
          // otherwise the revocation stays invisible and the next save would
          // re-enable vision egress under a guarantee nobody attested.
          discovery.value = Right([_config(zdrAttested: false, version: 3)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );

          // …and the next save therefore DISPATCHES the revocation.
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(repo.lastUpdateRequest!.zdrAttested, isFalse);
        },
      );

      testWidgets(
        'edit: an UNCONFIRMED read-back keeps a revocation draft pending '
        'instead of rendering the stale attestation (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: true)]),
          );
          await pumpScreen(tester, height: 2400);

          // The operator revokes the stored attestation.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isFalse);

          // The PATCH is acknowledged at v2, but the read-back still carries
          // the PREVIOUS value AT that version (`true`), which is the
          // value-mismatch branch — not a supersession. Clearing the draft on
          // that view would render `true` and hide the revocation the operator
          // just submitted, so it must stay pending.
          repo.getConfigResult = Right(_config(zdrAttested: true, version: 2));
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();

          expect(repo.lastUpdateRequest!.zdrAttested, isFalse);
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isFalse);
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );
        },
      );

      testWidgets(
        'edit: a deferred confirmation retires the draft once discovery serves '
        'the acknowledged version, so a later revocation is not masked '
        '(issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: true)]),
          );
          await pumpScreen(tester, height: 2400);

          // Revocation submitted; the read-back is stuck on the pre-PATCH
          // projection, so the draft stays pending.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          repo.getConfigResult = Right(_config(zdrAttested: true));
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isFalse);

          // The projection catches up — the ACKNOWLEDGED version 2 with the
          // submitted value — and the deferred confirmation must retire the
          // draft, or a stale `false` would keep overriding the server.
          discovery.value = Right([_config(zdrAttested: false, version: 2)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);

          // …and another client re-attesting now reaches the form.
          discovery.value = Right([_config(zdrAttested: true, version: 4)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isTrue,
          );
        },
      );

      testWidgets(
        'create: an ambiguous create that reconciles as committed retires the '
        'attestation draft (issue #968 review)',
        (tester) async {
          await setupContainer();
          // The POST times out, but the reconciliation finds the config.
          repo.createResult = const Left(
            ProblemError(code: 'transport.connectionTimeout'),
          );
          repo.listResult = Right([_config(zdrAttested: true, version: 2)]);
          await pumpScreen(tester, height: 2400);

          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.enterText(
            find.byKey(const Key('ai-api-key-field')),
            'extraction-secret',
          );
          await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();

          expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
        },
      );

      testWidgets(
        'create: the unresolved re-check carries the submitted attestation and '
        'retires the draft when the config committed (issue #968 review)',
        (tester) async {
          await setupContainer();
          repo.createResult = const Left(
            ProblemError(code: 'transport.connectionTimeout'),
          );
          // Reconciliation cannot read the list yet → state unknown.
          repo.listResult = const Left(
            ProblemError(code: 'server.down', status: 500),
          );
          discovery.value = const Right(<AiConfigView>[]);
          await pumpScreen(tester, height: 2400);

          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.enterText(
            find.byKey(const Key('ai-api-key-field')),
            'extraction-secret',
          );
          await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
          // The submitted attestation is part of the unresolved state, so the
          // re-check can tell it from a later edit.
          expect(_onlyUnresolved(container)!.zdrAttested, isTrue);

          repo.listResult = Right([_config(zdrAttested: true, version: 2)]);
          discovery.value = Right([_config(zdrAttested: true, version: 2)]);
          await tester.tap(
            find.byKey(const Key('ai-config-unresolved-recheck')),
          );
          await tester.pumpAndSettle();

          expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
        },
      );

      testWidgets(
        'edit: a draft attested for one credential is ignored once discovery '
        'loads a REPLACED credential (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);

          // The operator attests the account behind key `vk-1`.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // Another client replaces the credential with `vk-2` (same provider),
          // so discovery loads a config the draft never described. The draft
          // must NOT be re-asserted for it — the stored, fail-closed value
          // governs until the operator attests the replacement.
          discovery.value = Right([
            _config(zdrAttested: false, version: 2, vaultKeyId: 'vk-2'),
          ]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();

          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );
          expect(
            container.read(aiConfigControllerProvider).zdrAttested,
            isFalse,
          );
        },
      );

      testWidgets(
        'create: an UNBOUND first-run draft does not apply to a configuration '
        'discovery later loads (issue #968 review)',
        (tester) async {
          await setupContainer();
          await pumpScreen(tester, height: 2400);

          // First run: the operator attests before any credential exists.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // Another client's configuration appears (its own credential, its own
          // — fail-closed — attestation). The first-run draft never described
          // it, so it must not be re-asserted for it.
          discovery.value = Right([
            _config(zdrAttested: false, version: 2, vaultKeyId: 'vk-9'),
          ]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();

          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );
          expect(
            container.read(aiConfigControllerProvider).zdrAttested,
            isFalse,
          );
        },
      );

      testWidgets(
        'create: an in-flight create does not rebind a draft the operator '
        're-attested for a credential discovery loaded meanwhile '
        '(issue #968 review)',
        (tester) async {
          await setupContainer();
          await pumpScreen(tester, height: 2400);

          // The first-run create for `vk-1` is held in its read-back.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.enterText(
            find.byKey(const Key('ai-api-key-field')),
            'extraction-secret',
          );
          final gate = Completer<void>();
          repo.getConfigGate = gate.future;
          await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();

          // Discovery loads another credential (`vk-9`) and the operator
          // attests THAT one: the draft now describes `openai|vk-9`.
          discovery.value = Right([
            _config(zdrAttested: false, version: 2, vaultKeyId: 'vk-9'),
          ]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();
          final controller = container.read(
            aiConfigControllerProvider.notifier,
          );
          controller.setZdrAttested(true);
          expect(
            container.read(aiConfigDraftsProvider).zdrCredential,
            AiConfigAccount.retained(
              provider: LlmProvider.openai,
              vaultKeyId: 'vk-9',
            ),
          );

          // The create settles now. It must NOT rebind the draft to the
          // credential IT created — that would let a later save attest `vk-1`
          // without the operator ever confirming it.
          gate.complete();
          await tester.pumpAndSettle();
          expect(
            container.read(aiConfigDraftsProvider).zdrCredential,
            AiConfigAccount.retained(
              provider: LlmProvider.openai,
              vaultKeyId: 'vk-9',
            ),
          );
        },
      );

      testWidgets(
        'edit: a CONFIRMED settle from an earlier dispatch does not clear a '
        'newer pending marker (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);
          final controller = container.read(
            aiConfigControllerProvider.notifier,
          );

          Future<Result<int>> dispatch(bool attested) => controller.edit(
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            costDisplayPreference: CostDisplayPreference.token,
            reasoningEffort: ReasoningEffortChoice.auto,
            zdrAttested: attested,
            scriptPrompt: '',
            schedulePrompt: '',
            decisionProviderKey: null,
            decisionModelId: null,
          );

          // Save A (attest true) is held in flight; save B (revoke) is
          // dispatched afterwards and records a NEWER pending marker.
          controller.setZdrAttested(true);
          final gate = Completer<void>();
          repo.getConfigGate = gate.future;
          final saveA = dispatch(true);
          await tester.pump();

          repo.getConfigGate = null;
          controller.setZdrAttested(false);
          // Script order follows the read-back retries: B consumes the first
          // three (a stale view every time, so it stays pending), A the next
          // three once its gate opens (a confirming view, so it settles).
          repo.getConfigScript = [
            Right(_config(zdrAttested: true)),
            Right(_config(zdrAttested: true)),
            Right(_config(zdrAttested: true)),
            Right(_config(zdrAttested: true, version: 2)),
            Right(_config(zdrAttested: true, version: 2)),
            Right(_config(zdrAttested: true, version: 2)),
          ];
          expect(await dispatch(false), isA<Right<ProblemError, int>>());
          final newerMarker = container
              .read(aiConfigDraftsProvider)
              .zdrConfirmation;
          expect(newerMarker, isNotNull);
          expect(newerMarker!.generation, greaterThan(0));

          // Completing A settles it CONFIRMED — it must not clear B's marker.
          gate.complete();
          expect(await saveA, isA<Right<ProblemError, int>>());
          await tester.pumpAndSettle();
          expect(
            container.read(aiConfigDraftsProvider).zdrConfirmation,
            isNotNull,
          );
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isFalse);
        },
      );

      testWidgets(
        'edit: a confirmed attestation is settled even when the Decision Model '
        'read-back fails (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: true)]),
          );
          await pumpScreen(tester, height: 2400);
          final controller = container.read(
            aiConfigControllerProvider.notifier,
          );

          // Revocation submitted; the read-back carries it (so the attestation
          // is confirmed) but NOT the Decision Model triple this dispatch
          // submits, so the save itself must report an error.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          repo.getConfigResult = Right(_config(zdrAttested: false, version: 2));
          final result = await controller.edit(
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            costDisplayPreference: CostDisplayPreference.token,
            reasoningEffort: ReasoningEffortChoice.auto,
            zdrAttested: false,
            scriptPrompt: '',
            schedulePrompt: '',
            // Same provider → same-key reuse, so the PATCH really is
            // dispatched; the read-back then lacks this Decision Model triple,
            // which is what makes the save itself fail.
            decisionProviderKey: 'openai',
            decisionModelId: 'gpt-5.6-luna',
          );
          expect(repo.updateCalls, 1);
          expect(result, isA<Left<ProblemError, int>>());

          // The attestation was acknowledged and confirmed, so it must be
          // retired despite the unrelated Decision Model error — otherwise a
          // stale `true` draft could mask a later revocation.
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
          expect(
            container.read(aiConfigDraftsProvider).zdrConfirmation,
            isNull,
          );
        },
      );

      testWidgets(
        'edit: a NEWER projection with a different value supersedes a pending '
        'confirmation (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);

          // The operator attests; the read-back is stuck on version 1, so the
          // confirmation is pending at version 2 with `true`.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          repo.getConfigResult = Right(_config(zdrAttested: false));
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // Another client revokes it at version 3, so discovery NEVER serves
          // the acknowledged version 2. A newer aggregate state wins over the
          // stale draft — otherwise the pending `true` could be re-sent.
          discovery.value = Right([_config(zdrAttested: false, version: 3)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();

          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );
        },
      );

      testWidgets(
        'edit: a flip made while the confirmation is pending is preserved when '
        'a newer projection arrives (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);

          // Attest + save: acknowledged at version 2 with `true`, read-back
          // stale, so the confirmation is pending.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          repo.getConfigResult = Right(_config(zdrAttested: false));
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // The operator changes their mind twice while the confirmation is
          // pending, ending on the SAME value the save submitted.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // A newer projection arrives with the OTHER value. The pending
          // confirmation is settled, but the later local edit must survive —
          // clearing it would render `false` over the operator's latest intent.
          discovery.value = Right([_config(zdrAttested: false, version: 3)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();

          expect(
            container.read(aiConfigDraftsProvider).zdrConfirmation,
            isNull,
          );
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isTrue,
          );
        },
      );

      testWidgets(
        'edit: flips made while the read-back is IN FLIGHT are preserved — the '
        'generation is captured at dispatch (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);
          final controller = container.read(
            aiConfigControllerProvider.notifier,
          );

          // Attest, then hold the read-back so both flips happen while the
          // save is genuinely in flight.
          controller.setZdrAttested(true);
          repo.getConfigResult = Right(_config(zdrAttested: false));
          final gate = Completer<void>();
          repo.getConfigGate = gate.future;
          final dispatch = controller.edit(
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            costDisplayPreference: CostDisplayPreference.token,
            reasoningEffort: ReasoningEffortChoice.auto,
            zdrAttested: true,
            scriptPrompt: '',
            schedulePrompt: '',
            decisionProviderKey: null,
            decisionModelId: null,
          );
          await tester.pump();

          // Flip off and back on while the read-back is held: the operator's
          // latest intent is `true`, but it is NOT the generation this save
          // submitted.
          controller.setZdrAttested(false);
          controller.setZdrAttested(true);
          await tester.pump();

          gate.complete();
          expect(await dispatch, isA<Right<ProblemError, int>>());
          await tester.pumpAndSettle();

          // Settlement must not record the newer generation as the save's own:
          // the draft survives, so a later projection cannot silently override
          // the flips the operator made.
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);
          discovery.value = Right([_config(zdrAttested: false, version: 3)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);
        },
      );

      testWidgets(
        'edit: a pending confirmation survives a closed and reopened screen '
        '(issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: true)]),
          );
          await pumpScreen(tester, height: 2400);

          // Revocation acknowledged at version 2, read-back still stale → the
          // confirmation is recorded in the keep-alive draft store.
          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          repo.getConfigResult = Right(_config(zdrAttested: true));
          await tester.tap(find.byKey(const Key('ai-config-edit-save')));
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isFalse);
          expect(
            container.read(aiConfigDraftsProvider).zdrConfirmation,
            isNotNull,
          );

          // Closing the screen disposes the (auto-dispose) controller; the
          // draft and its pending confirmation must outlive it.
          await tester.pumpWidget(const SizedBox());
          await tester.pumpAndSettle();
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isFalse);

          await pumpScreen(tester, height: 2400);
          discovery.value = Right([_config(zdrAttested: false, version: 2)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();

          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
          expect(
            container.read(aiConfigDraftsProvider).zdrConfirmation,
            isNull,
          );
        },
      );

      testWidgets(
        'edit: switching away from an attested provider resets the toggle, so '
        'the new account must be attested explicitly (issue #968 review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: true)]),
            providersValue: Right([
              _provider('openai', LlmProvider.openai),
              _provider('nebius', LlmProvider.nebius),
            ]),
          );
          await pumpScreen(tester, height: 2400);

          // The stored configuration attests the OPENAI account.
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isTrue,
          );

          // Switching to Nebius hands over a NEW credential, so the stored
          // attestation belongs to the wrong account: the toggle must fall back
          // to the fail-closed default instead of re-asserting it.
          await tester.tap(find.byKey(const Key('ai-provider-picker')));
          await tester.pumpAndSettle();
          await tester.tap(find.text('nebius').last);
          await tester.pumpAndSettle();

          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );
          expect(
            container.read(aiConfigControllerProvider).zdrAttested,
            isFalse,
          );
        },
      );

      testWidgets(
        'create: a successful create retires the attestation draft too '
        '(issue #968 review)',
        (tester) async {
          await setupContainer();
          await pumpScreen(tester, height: 2400);

          await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
          await tester.pumpAndSettle();
          await tester.enterText(
            find.byKey(const Key('ai-api-key-field')),
            'extraction-secret',
          );
          await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('ai-config-create')));
          await tester.pumpAndSettle();
          expect(repo.lastCreateRequest!.zdrAttested, isTrue);

          // The create's own confirming read-back must retire the draft and its
          // marker — assert that BEFORE any later discovery answer, which could
          // otherwise mask a missing retirement (issue #968 review).
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
          expect(
            container.read(aiConfigDraftsProvider).zdrConfirmation,
            isNull,
          );

          // Same masking hazard as the edit path: the created config is now
          // the stored one, so a revoked attestation must render.
          discovery.value = Right([_config(zdrAttested: false, version: 3)]);
          container.invalidate(aiConfigDiscoveryProvider);
          await tester.pumpAndSettle();
          expect(
            tester
                .widget<CheckboxListTile>(
                  find.byKey(const Key('ai-zdr-attested-toggle')),
                )
                .value,
            isFalse,
          );
        },
      );

      testWidgets(
        'edit: a reconciled ambiguous timeout retires the attestation draft '
        'only when its read-back confirms the submitted value (issue #968 '
        'review)',
        (tester) async {
          await setupContainer(
            discoveryValue: Right([_config(zdrAttested: false)]),
          );
          await pumpScreen(tester, height: 2400);
          final controller = container.read(
            aiConfigControllerProvider.notifier,
          );

          // The PATCH times out ambiguously; the read-back is the only
          // evidence about whether it committed.
          repo.updateResult = const Left(
            ProblemError(code: 'transport.connectionTimeout'),
          );
          Future<Result<int>> dispatch() => controller.edit(
            providerKey: 'neuralwatt',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            costDisplayPreference: CostDisplayPreference.token,
            reasoningEffort: ReasoningEffortChoice.auto,
            zdrAttested: true,
            scriptPrompt: '',
            schedulePrompt: '',
            replacementSecret: 'replacement-secret',
            decisionProviderKey: null,
            decisionModelId: null,
          );

          // The operator's flip lives in the draft store (this is what
          // `build` prefers over the stored configuration).
          controller.setZdrAttested(true);
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // (a) The read-back does not show the submitted attestation → the
          //     PATCH may not have stored it, so the draft stays PENDING
          //     instead of being dropped on a hope.
          repo.getConfigResult = Right(
            _config(provider: LlmProvider.neuralwatt, version: 3),
          );
          expect(await dispatch(), isA<Right<ProblemError, int>>());
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

          // (b) The read-back confirms it → the draft is retired, so a later
          //     revocation refreshes into the form.
          controller.setZdrAttested(true);
          repo.getConfigResult = Right(
            _config(
              provider: LlmProvider.neuralwatt,
              version: 3,
              zdrAttested: true,
            ),
          );
          expect(await dispatch(), isA<Right<ProblemError, int>>());
          expect(container.read(aiConfigDraftsProvider).zdrAttested, isNull);
        },
      );
    });

    // --- Round-trip verification of the Decision Model (issue #769) ---

    testWidgets('edit: the PATCH body carries the Decision Model triple AND '
        'the save is only reported as successful once the read-back confirms '
        'it (issue #769)', (tester) async {
      // Extraction and decision provider are the SAME (neuralwatt): the
      // same-key reuse path applies, so the save needs no separate Decision
      // credential — the dispatch under test is the PATCH itself.
      await setupContainer(
        discoveryValue: Right([_config(provider: LlmProvider.neuralwatt)]),
      );
      await pumpScreen(tester, height: 2400);

      // Pick a decision provider + model (neuralwatt / clef-flash is the
      // curated pair the fixture serves).
      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('clef-flash').last);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // (a) The wire body carries all three parts — the regression this test
      // exists for: a client that silently dropped one of them would leave
      // the backend with no scoring configuration at all.
      expect(repo.lastUpdateRequest!.decisionProvider, LlmProvider.neuralwatt);
      expect(repo.lastUpdateRequest!.decisionModel, 'clef-flash');
      expect(
        repo.lastUpdateRequest!.decisionVaultKeyId,
        isNotNull,
        reason: 'the binding must ride along (shared or own key)',
      );

      // (b) The read-back was actually performed before success.
      expect(repo.getConfigCalls, greaterThan(0));
    });

    testWidgets('edit: a read-back WITHOUT the submitted Decision Model is a '
        'failure, not a silent success — the localized error renders and the '
        'draft is preserved (issue #769)', (tester) async {
      // Extraction and decision provider are the SAME (neuralwatt): the
      // same-key reuse path applies, so the save needs no separate Decision
      // credential — the dispatch under test is the PATCH itself.
      await setupContainer(
        discoveryValue: Right([_config(provider: LlmProvider.neuralwatt)]),
      );
      await pumpScreen(tester, height: 2400);

      // Model the reported defect: the PATCH is acknowledged, but the
      // authoritative view has NULL decision columns.
      repo.getConfigResult = Right(_config(assistantModel: 'gpt-5.6-luna'));

      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('clef-flash').last);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // The screen localizes its OWN copy keyed on the client-detected code;
      // the English catalog string is the assertion target (the same style as
      // every other error-copy test in this file).
      expect(
        find.text(
          "The decision model was not saved. The configuration was sent, but "
          "the server's read-back does not contain it — please check the "
          'selection and save again.',
        ),
        findsOneWidget,
        reason:
            'a non-persisted Decision Model must be surfaced, keyed on the '
            'client-detected code ai_config.decision_not_persisted',
      );
      expect(repo.getConfigCalls, greaterThan(0));
    });

    testWidgets('edit: projector lag that clears inside the retry budget is '
        'NOT reported as a persistence failure (issue #769 review)', (
      tester,
    ) async {
      await setupContainer(
        discoveryValue: Right([_config(provider: LlmProvider.neuralwatt)]),
      );
      await pumpScreen(tester, height: 2400);

      // The first read-back still sees the pre-PATCH projection (NULL decision
      // columns), the second one sees the committed triple — exactly the
      // projector lag the client must reconcile with a bounded-retry refetch
      // (AGENTS.md §4) instead of reporting a false "not persisted".
      // The SECOND view also carries the acknowledged aggregate version, so
      // the read-back confirms the Decision Model AND the (unchanged, `false`)
      // attestation there and stops retrying (issue #968: the loop now covers
      // the attestation too).
      repo.getConfigScript = [
        Right(_config(provider: LlmProvider.neuralwatt)),
        Right(
          _config(
            provider: LlmProvider.neuralwatt,
            decisionProvider: LlmProvider.neuralwatt,
            decisionModel: 'clef-flash',
            decisionVaultKeyId: 'vk-1',
            version: 2,
          ),
        ),
      ];

      await pickDecisionProviderAndModel(tester);
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(
        repo.getConfigCalls,
        2,
        reason: 'the lagging first read must be retried, not believed',
      );
      expect(
        find.text(
          "The decision model was not saved. The configuration was sent, but "
          "the server's read-back does not contain it — please check the "
          'selection and save again.',
        ),
        findsNothing,
        reason: 'a lagging projection is not a persistence failure',
      );
    });

    testWidgets('edit: a failed read-back replaces the stale pre-PATCH view, '
        'so the retry is not rejected as a version conflict (issue #769 '
        'review)', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(provider: LlmProvider.neuralwatt, version: 1),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      // The projection lags on every attempt of the FIRST save and settles on
      // the committed version (5) — the version the retry must use.
      repo.getConfigScript = [
        for (var attempt = 0; attempt < kMaxReconcileAttempts; attempt++)
          Right(_config(provider: LlmProvider.neuralwatt, version: 5)),
      ];

      await pickDecisionProviderAndModel(tester);
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(
        repo.lastUpdateRequest!.version,
        1,
        reason: 'the first PATCH carries the cached version',
      );
      expect(
        find.byKey(const Key('ai-config-error-banner')),
        findsOneWidget,
        reason: 'the mismatch is never silently dropped',
      );

      // Retry: the scripted lag is exhausted, so the fake echoes the submitted
      // body and the save succeeds. The PATCH must carry the authoritative
      // version from the read-back — the stale cached 1 would be a 409.
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(repo.lastUpdateRequest!.version, 5);
      expect(find.byKey(const Key('ai-config-error-banner')), findsNothing);
    });

    testWidgets('create: a read-back WITHOUT the submitted Decision Model '
        'surfaces the error above the (real) created configuration instead of '
        'dropping it with the discovery refresh (issue #769 review)', (
      tester,
    ) async {
      await setupContainer();
      await pumpScreen(tester, height: 2400);

      // Same-provider (neuralwatt) decision binding: the same-key reuse path
      // applies, so no separate Decision key field is rendered.
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();
      await pickDecisionProviderAndModel(tester);

      // The create is acknowledged but the stored config carries no decision
      // columns — the reported defect.
      repo.getConfigResult = Right(_config(provider: LlmProvider.neuralwatt));

      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-test-123',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      expect(repo.createCalls, 1);
      // The created config is real → the configured view renders …
      expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
      // … and the mismatch is still surfaced: refreshing the projection must
      // never swallow the verdict (that is the "looked saved" defect itself).
      expect(
        find.text(
          "The decision model was not saved. The configuration was sent, but "
          "the server's read-back does not contain it — please check the "
          'selection and save again.',
        ),
        findsOneWidget,
      );
    });

    // --- Decision provider capability from the route (issue #736) ---

    testWidgets('the decision provider picker renders exactly the providers '
        'the route reports decision_capable — a newly capable provider '
        'appears, a de-listed one disappears (issue #736 regression)', (
      tester,
    ) async {
      // The route is the authority: `eurouter` is reported capable (a
      // provider the pre-#736 client allowlist would only show after a code
      // change), `openrouter` is reported NOT capable (de-listed by the
      // backend), `openai`/`gemini` were never capable.
      await setupContainer(
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('gemini', LlmProvider.gemini),
          _provider(
            'neuralwatt',
            LlmProvider.neuralwatt,
            decisionCapable: true,
          ),
          _provider('eurouter', LlmProvider.eurouter, decisionCapable: true),
          _provider('openrouter', LlmProvider.openrouter),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();

      // The explicit "disabled" entry stays (never derived from the route).
      expect(
        find.byKey(const Key('ai-decision-provider-disabled')),
        findsWidgets,
      );
      // Capable providers are offered …
      expect(
        find.byKey(const Key('ai-decision-provider-neuralwatt')),
        findsWidgets,
      );
      expect(
        find.byKey(const Key('ai-decision-provider-eurouter')),
        findsWidgets,
      );
      // … non-capable ones are not (the picker would otherwise offer a
      // provider whose decision-models route answers 422 — the dead end
      // this issue removes).
      expect(
        find.byKey(const Key('ai-decision-provider-openai')),
        findsNothing,
      );
      expect(
        find.byKey(const Key('ai-decision-provider-gemini')),
        findsNothing,
      );
      expect(
        find.byKey(const Key('ai-decision-provider-openrouter')),
        findsNothing,
      );
    });

    testWidgets('a configured decision provider the route no longer reports '
        'decision-capable still renders (stale-key fallback, issue #736)', (
      tester,
    ) async {
      // The backend de-listed `neuralwatt` as decision-capable — modelled
      // here as an ABSENT flag (`null`), i.e. exactly what a backend that
      // predates the field serves (CodeRabbit review). The stored config must
      // still be representable, otherwise the Dropdown asserts on an unknown
      // initialValue and the user cannot open the screen at all.
      await setupContainer(
        discoveryValue: Right([
          _config(
            decisionProvider: LlmProvider.neuralwatt,
            decisionModel: 'clef-flash',
            decisionVaultKeyId: 'vk-decision',
          ),
        ]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider(
            'neuralwatt',
            LlmProvider.neuralwatt,
            decisionCapable: null,
          ),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      // The section and its model picker still render — the stored model is
      // echoed, not silently dropped (the Dropdown would have thrown on an
      // initialValue that is absent from `items`).
      expect(find.byKey(const Key('ai-decision-section')), findsOneWidget);
      expect(find.byKey(const Key('ai-decision-model-picker')), findsOneWidget);

      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();

      // The stale entry renders with the stored key as its label, next to
      // the always-present "disabled" entry.
      expect(
        find.byKey(const Key('ai-decision-provider-neuralwatt')),
        findsWidgets,
      );
      expect(
        find.byKey(const Key('ai-decision-provider-disabled')),
        findsWidgets,
      );
    });
  });

  group('unsaved changes (draft-vs-stored guard)', () {
    // The reported defect: a Decision Model picked in the AI-config form was
    // never persisted because the save affordance sat at the end of the long
    // scrolling form and leaving the screen silently dropped the draft — the
    // app looked configured while the aggregate had no such state. The fix is
    // a persistent primary action plus an explicit discard decision.
    test(
      'an untouched, seeded form is NOT dirty; a picked Decision Model is',
      () {
        final stored = _config(prompts: const {'script': 'stored script'});
        final seeded = AiConfigScreenState(
          config: stored,
          providers: const AsyncValue.data(<AiProviderInfo>[]),
          models: const AsyncValue.data(<ModelInfo>[]),
          selectedProviderKey: 'openai',
          selectedAssistantModelId: 'gpt-5.6-luna',
          scriptPrompt: 'stored script',
        );
        expect(
          seeded.hasUnsavedChanges,
          isFalse,
          reason: 'a re-seeded form is not an edit',
        );

        final picked = seeded.copyWith(
          selectedDecisionProviderKey: 'neuralwatt',
          selectedDecisionModelId: 'clef-flash',
        );
        expect(picked.hasUnsavedChanges, isTrue);

        // Clearing the Decision Model is a REAL change too (tri-state null).
        final cleared = AiConfigScreenState(
          config: _config(
            decisionProvider: LlmProvider.neuralwatt,
            decisionModel: 'clef-flash',
            decisionVaultKeyId: 'vk-1',
          ),
          providers: const AsyncValue.data(<AiProviderInfo>[]),
          models: const AsyncValue.data(<ModelInfo>[]),
          selectedProviderKey: 'openai',
          selectedAssistantModelId: 'gpt-5.6-luna',
        );
        expect(
          cleared.hasUnsavedChanges,
          isTrue,
          reason: 'the stored Decision Model is not echoed by the form',
        );
      },
    );

    testWidgets('the action bar marks unsaved changes and keeps the save '
        'reachable', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpScreen(tester);

      // Always visible (sticky), and clean before any edit.
      expect(find.byKey(const Key('ai-config-action-bar')), findsOneWidget);
      expect(find.byKey(const Key('ai-config-edit-save')), findsOneWidget);
      expect(find.byKey(const Key('ai-config-unsaved-label')), findsNothing);
      expect(find.byKey(const Key('ai-config-discard-changes')), findsNothing);

      // A Decision Model edit — the exact case that used to be lost.
      await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('neuralwatt').last);
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('ai-config-unsaved-label')), findsOneWidget);
      expect(find.text('Unsaved changes'), findsOneWidget);
      expect(
        find.byKey(const Key('ai-config-discard-changes')),
        findsOneWidget,
      );
      // Nothing was dispatched yet — the change lives in the draft.
      expect(repo.updateCalls, 0);
    });

    testWidgets('discard drops the draft back to the stored configuration '
        'without dispatching', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpScreen(tester);

      await pickDecisionProviderAndModel(tester);
      expect(find.byKey(const Key('ai-config-unsaved-label')), findsOneWidget);

      await tester.tap(find.byKey(const Key('ai-config-discard-changes')));
      await tester.pumpAndSettle();

      // The stored configuration is rendered again: no decision selection,
      // no unsaved marker, no PATCH.
      expect(find.byKey(const Key('ai-config-unsaved-label')), findsNothing);
      final state = container.read(aiConfigControllerProvider);
      expect(state.selectedDecisionProviderKey, isNull);
      expect(state.selectedDecisionModelId, isNull);
      expect(repo.updateCalls, 0);
    });

    test('discard ADVANCES the attestation edit generation instead of '
        'restarting it (issue #968 review)', () async {
      await setupContainer();
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      // A draft created after a reset must not share the generation of one that
      // predates it, or a re-check could retire the wrong draft.
      drafts.reset();
      final first = container.read(aiConfigDraftsProvider).zdrEditGeneration;
      drafts.reset();
      final second = container.read(aiConfigDraftsProvider).zdrEditGeneration;
      expect(first, greaterThan(0));
      expect(second, greaterThan(first));
    });

    test('discard resets the form drafts but never the unresolved-create '
        'state', () async {
      await setupContainer();
      // CodeRabbit review (PR #807): `reset()` dropped `unresolved`, so the
      // bar's Discard deleted the only in-app handle on an unconfirmed create
      // (its Re-check / Clean-up actions and the credential's settings
      // identity). The lifecycle state is not a form value and must survive.
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedDecisionProviderKey = 'neuralwatt';
        d.decisionProviderTouched = true;
        _storeRecord(
          d,
          AiConfigUnresolved(
            settingsId: 'settings-1',
            settingsVersion: 1,
            vaultKeyId: 'vk-1',
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            scriptPrompt: '',
            schedulePrompt: '',
            zdrAttested: false,
            zdrGeneration: 0,
            error: const ProblemError(code: 'transport.connectionTimeout'),
            accountSub: 'dev-user',
            apiBase: devAuthConfig.apiBase,
          ),
        );
      });
      expect(_onlyUnresolved(container), isNotNull);

      // The seeded record, captured so the assertion can name the ENTRY rather
      // than the map (issue #1014 review): `unresolvedRecords` is never null, so
      // `isNotNull` passed even if `reset()` dropped every record.
      final seeded = _onlyUnresolved(container)!;

      drafts.reset();

      final reset = container.read(aiConfigDraftsProvider);
      expect(
        reset.unresolvedRecords[seeded.key],
        same(seeded),
        reason:
            'the SAME record must survive under its own key — the only in-app '
            'handle on the ambiguous create.',
      );
      expect(
        reset.unresolvedRecords,
        hasLength(1),
        reason: 'and nothing else appears with it',
      );
      expect(
        reset.selectedDecisionProviderKey,
        isNull,
        reason: 'form drafts are dropped',
      );
      expect(reset.decisionProviderTouched, isFalse);
    });

    testWidgets('the dirty action bar stays inside a narrow screen at a large '
        'text scale', (tester) async {
      // A `Row` gave the two action labels unbounded width, so a long label at
      // a large text scale ran past the bar and could hide the save action
      // (CodeRabbit review, PR #807). The bar wraps now, so nothing overflows
      // and the primary action keeps its full hit rect on screen.
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpScreen(tester, width: 320, height: 1200, textScale: 3.0);

      // Dirty the form through the draft store instead of the pickers: the
      // ListView is lazy, so at 3x text scale the Decision picker is not even
      // built, and opening its menu would put the test's overflow assertion on
      // the menu rather than on the bar.
      container.read(aiConfigDraftsProvider.notifier).mutate((d) {
        d.selectedDecisionProviderKey = 'neuralwatt';
        d.decisionProviderTouched = true;
        d.selectedDecisionModelId = 'clef-flash';
        d.decisionModelTouched = true;
      });
      await tester.pumpAndSettle();

      // No RenderFlex overflow was reported while laying the bar out.
      // `takeException` CLEARS the pending exception, so it is read exactly
      // once — an earlier debug read made this assertion vacuous (CodeRabbit
      // review, PR #951).
      expect(tester.takeException(), isNull);
      expect(find.byKey(const Key('ai-config-unsaved-label')), findsOneWidget);

      final save = find.byKey(const Key('ai-config-edit-save'));
      expect(save, findsOneWidget);
      final rect = tester.getRect(save);
      expect(rect.left, greaterThanOrEqualTo(0.0));
      expect(
        rect.right,
        lessThanOrEqualTo(320.0),
        reason: 'the save action must stay on screen, got $rect',
      );
    });

    testWidgets('back navigation with unsaved changes asks before discarding '
        '(keep editing leaves the draft intact)', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpPushedScreen(tester);
      await pickDecisionProviderAndModel(tester);

      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('ai-config-unsaved-dialog')), findsOneWidget);
      await tester.tap(find.byKey(const Key('ai-config-unsaved-keep-editing')));
      await tester.pumpAndSettle();

      // Still on the screen, draft intact.
      expect(find.byKey(const Key('ai-config-unsaved-dialog')), findsNothing);
      expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
      expect(find.byKey(const Key('ai-config-unsaved-label')), findsOneWidget);
    });

    testWidgets('back navigation with unsaved changes: confirming the discard '
        'drops the draft and leaves', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpPushedScreen(tester);
      await pickDecisionProviderAndModel(tester);

      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-unsaved-discard')));
      await tester.pumpAndSettle();

      // Back on the host route — and nothing was dispatched: the stored
      // configuration was never half-saved by leaving the screen.
      expect(find.byKey(const Key('open-ai-config')), findsOneWidget);
      expect(find.byKey(const Key('ai-config-configured')), findsNothing);
      expect(repo.updateCalls, 0);
    });

    testWidgets('back navigation WITHOUT unsaved changes is not intercepted', (
      tester,
    ) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpPushedScreen(tester);

      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('ai-config-unsaved-dialog')), findsNothing);
      expect(find.byKey(const Key('open-ai-config')), findsOneWidget);
    });
  });

  group('provider health + budget (issue #942 W4/W5)', () {
    testWidgets('a usable account renders its remaining budget', (
      tester,
    ) async {
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(budget: AiProviderBudgetView((b) => b..remaining = 12.5)),
      );
      await pumpScreen(tester);

      expect(
        find.byKey(const Key('ai-config-provider-health')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-config-provider-health-status')),
        findsOneWidget,
      );
      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-config-provider-health-status')),
            )
            .data,
        l10nEn().aiConfigProviderHealthUsable,
      );
      // The provider key the route was asked about is the WIRE key from the
      // catalog, not the Dart enum name.
      expect(repo.healthCalls, contains('openai'));
      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-config-provider-health-budget')),
            )
            .data,
        contains('12'),
      );
    });

    testWidgets('a provider that reports no limit is not a fabricated zero', (
      tester,
    ) async {
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(budget: AiProviderBudgetView((b) => b..remaining = null)),
      );
      await pumpScreen(tester);

      final budget = tester.widget<Text>(
        find.byKey(const Key('ai-config-provider-health-budget')),
      );
      expect(budget.data, l10nEn().aiConfigProviderHealthBudgetUnlimited);
      expect(budget.data, isNot(contains('0')));
    });

    testWidgets('a provider without a budget read renders "unknown"', (
      tester,
    ) async {
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(_healthView());
      await pumpScreen(tester);

      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-config-provider-health-budget')),
            )
            .data,
        l10nEn().aiConfigProviderHealthBudgetUnknown,
      );
    });

    testWidgets(
      'an exhausted quota gets its own narrative, never "unreachable"',
      (tester) async {
        await setupContainer(discoveryValue: Right([_config()]));
        repo.healthResult = Right(
          _healthView(
            status: AccountProbeStatus.notUsable,
            budget: AiProviderBudgetView((b) => b..remaining = 0),
          ),
        );
        await pumpScreen(tester);

        final status = tester.widget<Text>(
          find.byKey(const Key('ai-config-provider-health-status')),
        );
        expect(status.data, l10nEn().aiConfigProviderHealthNotUsable);
        // The #809 rule: a provider problem must never be rendered as a BACKEND
        // reachability problem.
        expect(
          find.text(l10nEn().aiConfigBackendUnreachableTitle),
          findsNothing,
        );
      },
    );

    testWidgets('an unconfigured provider is stated, not blamed', (
      tester,
    ) async {
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(
          credentialConfigured: false,
          status: AccountProbeStatus.unknown,
        ),
      );
      await pumpScreen(tester);

      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-config-provider-health-status')),
            )
            .data,
        l10nEn().aiConfigProviderHealthUnconfigured,
      );
    });

    testWidgets('a paused pair names its next probe', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(
          breakers: [
            AiProviderBreakerView(
              (b) => b
                ..provider = LlmProvider.openai
                ..model = 'gpt-5.6-luna'
                ..state = ProviderBreakerState.open
                ..consecutiveFailures = 3
                ..flapCount = 1
                ..retryAt = DateTime.utc(2026, 11, 19, 10, 30)
                ..trialGranted = false,
            ),
          ],
        ),
      );
      await pumpScreen(tester);

      expect(
        find.byKey(const Key('ai-config-provider-health-held-gpt-5.6-luna')),
        findsOneWidget,
      );
      expect(
        find.text(l10nEn().aiConfigProviderHealthHeldTitle),
        findsOneWidget,
      );
    });

    testWidgets('a granted trial says so instead of claiming a running call', (
      tester,
    ) async {
      // `trial_granted` is the GRANT: the server stamps the job id and returns
      // the job to the queue, so no provider call needs to be running yet. Copy
      // that says "in flight" asserts an execution nobody observed.
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(
          breakers: [
            AiProviderBreakerView(
              (b) => b
                ..provider = LlmProvider.openai
                ..model = 'gpt-5.6-luna'
                ..state = ProviderBreakerState.halfOpen
                ..consecutiveFailures = 3
                ..flapCount = 1
                ..trialGranted = true,
            ),
          ],
        ),
      );
      await pumpScreen(tester);

      expect(
        find.text(l10nEn().aiConfigProviderHealthTrial('gpt-5.6-luna')),
        findsOneWidget,
      );
      expect(find.textContaining('in flight'), findsNothing);
    });

    testWidgets('a resolved capability denial renders no permission and no '
        'retry', (tester) async {
      // The RENDERING of the denial. The gate itself (that nothing is
      // dispatched) is asserted on the real provider below, because a widget
      // override would replace the very code under test.
      await setupContainer(
        discoveryValue: Right([_config()]),
        healthOverride: const Left(
          ProblemError(code: kAiConfigCapabilityDeniedCode, status: 403),
        ),
      );
      await pumpScreen(tester);

      expect(
        find.byKey(const Key('ai-config-provider-health-forbidden')),
        findsOneWidget,
      );
      // A denial is not a transient failure: retrying cannot flip a role.
      expect(
        find.byKey(const Key('ai-config-provider-health-retry')),
        findsNothing,
      );
    });

    test('aiProviderHealth short-circuits on a resolved capability denial', () async {
      await setupContainer(
        capabilitiesFetch: () async => const Right(
          MyCapabilities(canManageAiConfig: false, canReadOps: false),
        ),
      );
      // Resolve the capability answer FIRST — the state the screen is in, since
      // the Settings entry that owns the route watches it before the push.
      await container.read(myCapabilitiesProvider.future);

      final result = await container.read(
        aiProviderHealthProvider('openai').future,
      );

      expect(result.isLeft(), isTrue);
      expect(
        result.getLeft().toNullable()?.code,
        kAiConfigCapabilityDeniedCode,
      );
      // #816: the gated read is NOT dispatched — the assertion is about the
      // request, not the rendering.
      expect(repo.healthCalls, isEmpty);
    });

    test(
      'aiProviderHealth dispatches when the capability answer is unknown',
      () async {
        await setupContainer(
          capabilitiesFetch: () async =>
              Left(ProblemError(code: 'transport.connectionError')),
        );
        // An errored capability read is UNKNOWN, never a denial.
        await expectLater(
          container.read(myCapabilitiesProvider.future),
          throwsA(anything),
        );

        final result = await container.read(
          aiProviderHealthProvider('openai').future,
        );

        expect(result.isRight(), isTrue);
        expect(repo.healthCalls, isNotEmpty);
      },
    );

    testWidgets('an unknown capability state still dispatches (unknown is '
        'never a denial)', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        capabilitiesFetch: () async =>
            Left(ProblemError(code: 'transport.connectionError')),
      );
      await pumpScreen(tester);

      expect(repo.healthCalls, isNotEmpty);
      expect(
        find.byKey(const Key('ai-config-provider-health-forbidden')),
        findsNothing,
      );
    });

    testWidgets('a failed health read offers a retry', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = const Left(ProblemError(code: 'transport.down'));
      await pumpScreen(tester);

      expect(
        find.byKey(const Key('ai-config-provider-health-failed')),
        findsOneWidget,
      );
      expect(
        find.byKey(const Key('ai-config-provider-health-retry')),
        findsOneWidget,
      );
    });

    testWidgets('a local provider stays usable without a stored key', (
      tester,
    ) async {
      // `ProbeCapability::LocalTags` (Ollama) needs no Vault binding at all, so
      // the server answers a MEASURED `usable` with `credential_configured:
      // false`. Letting the credential branch win would render "kein Schlüssel
      // hinterlegt" over a healthy account (review of #942 W5).
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(
          credentialConfigured: false,
          status: AccountProbeStatus.usable,
        ),
      );
      await pumpScreen(tester);

      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-config-provider-health-status')),
            )
            .data,
        l10nEn().aiConfigProviderHealthUsable,
      );
      expect(
        find.text(l10nEn().aiConfigProviderHealthUnconfigured),
        findsNothing,
      );
    });

    testWidgets('a measured unknown verdict offers no retry', (tester) async {
      // Retry is for a FAILED READ (docs/design/screens/ai-config.md): a read
      // that ANSWERED `unknown` is the server's verdict, not a transport problem
      // of this screen, so there is nothing new to fetch.
      await setupContainer(discoveryValue: Right([_config()]));
      repo.healthResult = Right(
        _healthView(status: AccountProbeStatus.unknown),
      );
      await pumpScreen(tester);

      expect(
        tester
            .widget<Text>(
              find.byKey(const Key('ai-config-provider-health-status')),
            )
            .data,
        l10nEn().aiConfigProviderHealthUnknown,
      );
      expect(
        find.byKey(const Key('ai-config-provider-health-retry')),
        findsNothing,
      );
    });

    testWidgets('the decision card asks with the canonical wire key', (
      tester,
    ) async {
      // The stored config seeds the draft with the DART enum name
      // (`opencodeGo`); the health route takes the wire spelling
      // (`opencode-go`) and answers anything else with a `422` — which would
      // render a healthy provider as unreadable.
      await setupContainer(
        discoveryValue: Right([
          _config(decisionProvider: LlmProvider.opencodeGo),
        ]),
      );
      await pumpScreen(tester);

      expect(repo.healthCalls, contains('opencode-go'));
      expect(
        repo.healthCalls,
        isNot(contains('opencodeGo')),
        reason: 'the Dart enum name is not a wire key: ${repo.healthCalls}',
      );
      // One card per provider, not two for the same one under two spellings.
      expect(
        find.byKey(const Key('ai-config-provider-health')),
        findsNWidgets(2),
      );
    });

    testWidgets('a distinct decision provider gets its own card', (
      tester,
    ) async {
      await setupContainer(
        discoveryValue: Right([
          _config(decisionProvider: LlmProvider.neuralwatt),
        ]),
      );
      await pumpScreen(tester);

      expect(
        find.byKey(const Key('ai-config-provider-health')),
        findsNWidgets(2),
      );
      expect(repo.healthCalls, containsAll(<String>['openai', 'neuralwatt']));
    });

    // Issue #969 §3: the #968 EU/ZDR vision providers must be first-class
    // options — the catalog drives the picker, so no client-side allowlist may
    // filter them out, and the health probe must ask with the wire key.
    for (final (provider, key) in const [
      (LlmProvider.scaleway, 'scaleway'),
      (LlmProvider.ovhcloud, 'ovhcloud'),
      (LlmProvider.nebius, 'nebius'),
    ]) {
      testWidgets('the #968 provider $key is probed under its wire key, with '
          'no per-provider special case', (tester) async {
        await setupContainer(
          discoveryValue: Right([_config(provider: provider)]),
          // The catalog is the authority: the picker's committed value is the
          // stored config's provider, so the served rows must name it.
          providersValue: Right([_provider(key, provider)]),
        );
        await pumpScreen(tester);

        // The extraction card renders for EVERY provider the catalog serves —
        // the vision UI has no allowlist of its own.
        expect(
          find.byKey(const Key('ai-config-provider-health')),
          findsOneWidget,
          reason: '$key must render its health card',
        );
        expect(
          repo.healthCalls,
          contains(key),
          reason: '$key is the wire key the route accepts',
        );
      });
    }

    testWidgets('the create-flow provider picker lists all three #968 '
        'providers from the catalog (no client-side filter)', (tester) async {
      await setupContainer(
        providersValue: Right([
          _provider('scaleway', LlmProvider.scaleway),
          _provider('ovhcloud', LlmProvider.ovhcloud),
          _provider('nebius', LlmProvider.nebius),
        ]),
      );
      await pumpScreen(tester, height: 2400);

      // Selectable, not merely listed: the menu entry is tapped and the
      // resulting selection is read back off the closed field. A text-only
      // assertion would pass for a DISABLED item too, so it cannot carry the
      // requirement.
      for (final key in const ['scaleway', 'ovhcloud', 'nebius']) {
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        // `.last` is the menu copy: the closed field keeps every entry in its
        // sizing `IndexedStack`, so the first match is not the tappable one.
        await tester.tap(find.text(key).last);
        await tester.pumpAndSettle();

        final picker = tester.widget<DropdownButtonFormField<String>>(
          find.byKey(const Key('ai-provider-picker')),
        );
        expect(
          picker.initialValue,
          key,
          reason: '$key is served by the catalog and must be selectable',
        );
        expect(
          picker.onChanged,
          isNotNull,
          reason: '$key must not render as a disabled entry',
        );
      }
    });
  });

  // --- aiConfigErrorCopy: the screen's whole error surface --------------------
  //
  // The 2026-11-21 report: a precise `422 ai-config.decision-model-unknown` was
  // rendered as "Die Konfigurationsänderung ist fehlgeschlagen (ai-config.…)"
  // because the copy switch had no arm for it. The user could not tell what to
  // change, retried the save six times, and each attempt left another orphaned
  // Vault credential behind. These tests walk the backend's whole `ai-config.*`
  // registry, so a missing arm fails HERE instead of in a user's face.
  // --- Vision (page-image) slot (issue #1014) -------------------------------

  group('vision slot (issue #1014)', () {
    /// The discovery fixture these cases need: a vision-capable provider that is
    /// NOT the extraction one, so "a distinct page-image account" is reachable.
    Result<List<AiProviderInfo>> visionProviders() => Right([
      _provider('openai', LlmProvider.openai),
      _provider('ovhcloud', LlmProvider.ovhcloud),
    ]);

    testWidgets('an untouched configuration renders the assistant fallback and '
        'states the consequence instead of hiding the slot', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpScreen(tester);

      expect(find.byKey(const Key('ai-vision-section')), findsOneWidget);
      // The fallback entry is the SELECTED one — the honest "unset" state.
      expect(
        find.descendant(
          of: find.byKey(const Key('ai-vision-provider-fallback')),
          matching: find.text('— same as assistant —'),
        ),
        findsOneWidget,
      );
      // …and the consequence is stated where the operator looks.
      expect(
        tester
            .widget<Text>(find.byKey(const Key('ai-vision-missing-hint')))
            .data,
        'No vision model configured — the assistant is used for page images as well.',
      );
      // No vision provider → no model picker, no key field, no attestation.
      expect(find.byKey(const Key('ai-vision-model-picker')), findsNothing);
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsNothing);
      expect(
        find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        findsNothing,
      );
    });

    testWidgets('a stored vision triple seeds the pickers and shows up in the '
        'active-configuration summary', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            imageModel: 'gpt-image-2',
            visionProvider: LlmProvider.ovhcloud,
            visionModel: 'qwen3-vl-30b-a3b',
            visionVaultKeyId: 'vk-vision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 3000);

      // The summary names BOTH non-assistant pairs, and the generation one is
      // no longer called "the image model" (issue #1014 A1).
      final subtitle =
          tester
                  .widget<ListTile>(
                    find.byKey(const Key('ai-config-active-summary')),
                  )
                  .subtitle!
              as Text;
      expect(subtitle.data, contains('Image generation: gpt-image-2'));
      expect(subtitle.data, contains('Vision: qwen3-vl-30b-a3b'));
      // The vision provider is named only when it is NOT the extraction one.
      expect(subtitle.data, contains('(ovhcloud)'));

      // The pickers echo the stored slot.
      final visionPicker = tester.widget<DropdownButtonFormField<String?>>(
        find.byKey(const Key('ai-vision-provider-picker')),
      );
      expect(visionPicker.initialValue, 'ovhcloud');
      final modelPicker = tester.widget<DropdownButtonFormField<String>>(
        find.byKey(const Key('ai-vision-model-picker')),
      );
      expect(modelPicker.initialValue, 'qwen3-vl-30b-a3b');
    });

    testWidgets('the model picker is fed by the VISION catalog — never the '
        'assistant list (the #732 bug class)', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            visionProvider: LlmProvider.ovhcloud,
            visionModel: 'qwen3-vl-30b-a3b',
            visionVaultKeyId: 'vk-vision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 3000);

      // The picker's OWN item list is the assertion: the closed assistant
      // picker keeps its entries alive in a sizing IndexedStack, so a bare text
      // find matches its copy of `gpt-5.6-luna` and proves nothing.
      final visionItems = tester
          .widget<DropdownButton<String>>(
            find.descendant(
              of: find.byKey(const Key('ai-vision-model-picker')),
              matching: find.byType(DropdownButton<String>),
            ),
          )
          .items!
          .map((item) => item.value)
          .toList();
      // The vision route's models only — the #732 bug class (a picker wired to
      // `/models` would list `gpt-5.6-luna` here).
      expect(visionItems, ['qwen3-vl-30b-a3b', 'qwen3-vl-8b']);
    });

    testWidgets(
      'an EMPTY vision catalog collapses to the honest hint and never '
      'falls back to the assistant list',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([
            _config(
              visionProvider: LlmProvider.ovhcloud,
              visionModel: 'qwen3-vl-30b-a3b',
              visionVaultKeyId: 'vk-vision',
            ),
          ]),
          visionModelsValue: const Right(<ModelInfo>[]),
        );
        await pumpScreen(tester, height: 3000);

        expect(
          tester
              .widget<Text>(find.byKey(const Key('ai-vision-models-none')))
              .data,
          'This provider offers no vision models.',
        );
        final picker = tester.widget<DropdownButton<String>>(
          find.descendant(
            of: find.byKey(const Key('ai-vision-model-picker')),
            matching: find.byType(DropdownButton<String>),
          ),
        );
        // Greyed out: an empty catalog is not a choosable list.
        expect(picker.onChanged, isNull);
        // Only the STORED model survives (so the next PATCH does not silently
        // drop it) — and never an assistant model in its place.
        expect(picker.items!.map((item) => item.value).toList(), [
          'qwen3-vl-30b-a3b',
        ]);
      },
    );

    testWidgets('the same-provider slot reuses the extraction credential and '
        'renders the same-key toggle instead of a key field', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpScreen(tester, height: 3000);

      // Pick the extraction provider as the vision provider (the same-key
      // case, and the one the operator usually wants).
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();

      expect(
        find.byKey(const Key('ai-vision-same-key-toggle')),
        findsOneWidget,
      );
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsNothing);

      // Pick a vision model, then save.
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      final sent = repo.lastUpdateRequest!;
      expect(sent.visionProvider, LlmProvider.openai);
      expect(sent.visionModel, 'qwen3-vl-8b');
      // Same-key reuse: the extraction key, verbatim — no second credential.
      expect(sent.visionVaultKeyId, 'vk-1');
      expect(repo.submitCalls, 0);
    });

    testWidgets('a DIFFERENT vision provider without a key is refused '
        'client-side — nothing leaves the device', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: visionProviders(),
      );
      await pumpScreen(tester, height: 3000);

      // Pick a provider OTHER than the extraction one as the vision provider,
      // pick its model, and leave the key field empty.
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsOneWidget);
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // A vision provider other than the extraction one cannot reuse the
      // extraction key (the backend refuses it with
      // `ai-config.vision-vault-key-mismatch`), so the client refuses BEFORE the
      // dispatch: no PATCH, no credential submission.
      expect(repo.updateCalls, 0);
      expect(repo.submitCalls, 0);
      expect(
        find.text(
          'Enter an API key for the vision model, or select “Use the same '
          'API key as extraction”.',
        ),
        findsOneWidget,
      );
    });

    testWidgets('a distinct vision provider binds its OWN credential and the '
        'PATCH carries that vault key', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: visionProviders(),
      );
      // The vision account's own Vault binding — deliberately different from the
      // extraction one, so "the second credential was used" is provable.
      repo.settingsResult = Right(
        SettingsView(
          (b) => b
            ..id = 'settings-vision'
            ..provider = 'ovhcloud'
            ..vaultKeyId = 'vk-vision-2'
            ..vaultVersion = 1
            ..version = 1
            ..bindingState = CredentialBindingState.active,
        ),
      );
      await pumpScreen(tester, height: 3000);

      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-30b-a3b').last);
      await tester.pumpAndSettle();

      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-vision-123',
      );
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(repo.submitCalls, 1);
      expect(repo.lastProvider, 'ovhcloud');
      expect(repo.lastSecret, 'sk-vision-123');
      final sent = repo.lastUpdateRequest!;
      expect(sent.visionProvider, LlmProvider.ovhcloud);
      expect(sent.visionModel, 'qwen3-vl-30b-a3b');
      // The freshly bound credential — not the extraction key.
      expect(sent.visionVaultKeyId, 'vk-vision-2');
      expect(sent.vaultKeyId, 'vk-1');
    });

    testWidgets(
      'edit: the vision rollback is AWAITED, and its delayed failure is what '
      'the operator sees (issue #1014 review)',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([_config()]),
          providersValue: visionProviders(),
        );
        // The vision credential is CREATED, but the hand-off cannot read its
        // vault key back: the PATCH never runs, and the settings aggregate we
        // hold no key for must be destroyed (`vision.partial`).
        repo.settingsResult = const Left(
          ProblemError(code: 'transport.unavailable', status: 503),
        );
        // A DETERMINISTIC delayed failure (AGENTS.md §6): every DELETE stays in
        // flight until the test releases the gate, and then fails — every
        // bounded attempt, so the rollback ends ORPHANED.
        final released = Completer<void>();
        repo.destroyGate = released.future;
        repo.destroyScript = List<Result<int>>.generate(
          kMaxRollbackAttempts,
          (_) => const Left(ProblemError(code: 'transport.unavailable')),
        );
        await pumpScreen(tester, height: 3000);

        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-30b-a3b').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-123',
        );
        await tester.pump();

        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        // Bounded pumps only: the save is deliberately left UNRESOLVED at the
        // gated DELETE, and `pumpAndSettle` would be the wrong tool for a
        // command that is supposed to be waiting.
        for (var i = 0; i < 20 && repo.destroyCalls == 0; i++) {
          await tester.pump();
        }

        // The dispatch reached the rollback — and has NOT returned ahead of it:
        // no error banner while the DELETE is still in flight (the vision error
        // would already be up under a fire-and-forget rollback).
        expect(repo.destroyCalls, 1);
        expect(repo.lastDestroyedId, 'settings-1');
        expect(repo.updateCalls, 0, reason: 'the PATCH never runs');
        expect(container.read(aiConfigControllerProvider).commandError, isNull);
        expect(find.byKey(const Key('ai-config-error-banner')), findsNothing);

        // Release: the attempts exhaust, and the failure that survives is the
        // ORPHANED-credential one — not the vision error it raced under the
        // fire-and-forget shape, and not lost to a disposed controller.
        released.complete();
        await tester.pumpAndSettle();

        expect(repo.destroyCalls, kMaxRollbackAttempts);
        expect(repo.updateCalls, 0);
        expect(
          container.read(aiConfigControllerProvider).commandError?.code,
          'ai_config.orphaned_credential',
        );
        expect(find.byKey(const Key('ai-config-error-banner')), findsOneWidget);
        expect(
          find.text(AppLocalizationsEn().aiConfigErrorOrphaned),
          findsOneWidget,
        );
      },
    );

    testWidgets('the fallback pick CLEARS the stored triple — the regression '
        'the #1013 review guarded, now through the editor', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            visionProvider: LlmProvider.ovhcloud,
            visionModel: 'qwen3-vl-30b-a3b',
            visionVaultKeyId: 'vk-vision',
            visionZdrAttested: true,
          ),
        ]),
      );
      await pumpScreen(tester, height: 3000);

      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('— same as assistant —').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      final sent = repo.lastUpdateRequest!;
      // Explicit nulls: the backend reads them as "clear". Omitting the fields
      // would KEEP the stored page-image pair — the opposite of the pick.
      expect(sent.visionProvider, isNull);
      expect(sent.visionModel, isNull);
      expect(sent.visionVaultKeyId, isNull);
      // An attestation that describes an account nothing uses is refused by the
      // aggregate (`ai-config.vision-incomplete`), so it is cleared too.
      expect(sent.visionZdrAttested, isFalse);
    });

    testWidgets(
      'an UNCHANGED stored split binding is resent — an unrelated edit '
      'never wipes or rebinds it (issue #1013 review, kept)',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([
            _config(
              visionProvider: LlmProvider.ovhcloud,
              visionModel: 'qwen3-vl-30b-a3b',
              visionVaultKeyId: 'vk-vision',
            ),
          ]),
        );
        await pumpScreen(tester, height: 3000);

        // A prompt edit only: the vision slot was never touched.
        await _enterPrompt(tester, 'ai-edit-script-prompt', 'new prompt');
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        final sent = repo.lastUpdateRequest!;
        expect(sent.visionProvider, LlmProvider.ovhcloud);
        expect(sent.visionModel, 'qwen3-vl-30b-a3b');
        expect(sent.visionVaultKeyId, 'vk-vision');
        // The stored binding wins over any remembered key: resending it is a
        // no-op, while applying a remembered one would silently replace it.
        expect(repo.submitCalls, 0);
      },
    );

    testWidgets('the ZDR attestation is dispatched as a value and RESET when '
        'the vision provider changes — one attestation per account', (
      tester,
    ) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            visionProvider: LlmProvider.ovhcloud,
            visionModel: 'qwen3-vl-30b-a3b',
            visionVaultKeyId: 'vk-vision',
          ),
        ]),
      );
      await pumpScreen(tester, height: 3000);

      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(repo.lastUpdateRequest!.visionZdrAttested, isTrue);

      // Switching the vision provider must NOT carry that attestation to the
      // new account: nobody checked its ZDR switch.
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<CheckboxListTile>(
              find.byKey(const Key('ai-vision-zdr-attested-toggle')),
            )
            .value,
        isFalse,
      );
    });

    testWidgets(
      'edit: a successful vision save retires the attestation draft, so another '
      "client's revocation is no longer masked by it (issue #1014 review)",
      (tester) async {
        AiConfigView stored({bool attested = false, int version = 1}) =>
            _config(
              version: version,
              visionProvider: LlmProvider.ovhcloud,
              visionModel: 'qwen3-vl-30b-a3b',
              visionVaultKeyId: 'vk-vision',
              visionZdrAttested: attested,
            );

        await setupContainer(discoveryValue: Right([stored()]));
        await pumpScreen(tester, height: 3000);

        // The operator attests the page-image account and saves it.
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();
        expect(repo.lastUpdateRequest!.visionZdrAttested, isTrue);
        // A CONFIRMED save retires the draft — the stored view governs again.
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isNull,
        );

        // Another client now REVOKES the attestation. Its value reaches the app
        // only through discovery, so the switch must fall back to the stored
        // configuration instead of rendering the retired draft.
        discovery.value = Right([stored(version: 3)]);
        container.invalidate(aiConfigDiscoveryProvider);
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );

        // …and the next save DISPATCHES the revocation instead of re-asserting
        // a ZDR guarantee nobody makes for that account any more.
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();
        expect(repo.lastUpdateRequest!.visionZdrAttested, isFalse);
      },
    );

    testWidgets(
      'edit: an UNCONFIRMED vision read-back keeps the draft pending, and the '
      'discovery answer that catches up retires it (issue #1014 review)',
      (tester) async {
        AiConfigView stored({bool attested = true, int version = 1}) => _config(
          version: version,
          visionProvider: LlmProvider.ovhcloud,
          visionModel: 'qwen3-vl-30b-a3b',
          visionVaultKeyId: 'vk-vision',
          visionZdrAttested: attested,
        );

        await setupContainer(discoveryValue: Right([stored()]));
        await pumpScreen(tester, height: 3000);

        // Revoke the stored attestation; the read-back is stuck on the
        // PRE-PATCH projection AT the acknowledged version (v2).
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        repo.getConfigResult = Right(stored(version: 2));
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        expect(repo.lastUpdateRequest!.visionZdrAttested, isFalse);
        // Rendering the stale `true` here would hide the revocation the
        // operator just submitted, so the draft stays pending.
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isFalse,
        );
        expect(
          container.read(aiConfigDraftsProvider).visionZdrConfirmation,
          isNotNull,
        );

        // The projection catches up — the acknowledged version with the
        // submitted value — and the deferred confirmation retires the draft.
        discovery.value = Right([stored(attested: false, version: 2)]);
        container.invalidate(aiConfigDiscoveryProvider);
        await tester.pumpAndSettle();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isNull,
        );
      },
    );

    testWidgets(
      'edit: enabling "same key" drops the attestation — it was given for the '
      'split ACCOUNT, not for the provider (issue #1014 review)',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([
            _config(
              // A stored SPLIT binding within the SAME provider: the page
              // images are paid for by a second openai credential.
              visionProvider: LlmProvider.openai,
              visionModel: 'qwen3-vl-8b',
              visionVaultKeyId: 'vk-vision',
              visionZdrAttested: true,
            ),
          ]),
        );
        await pumpScreen(tester, height: 3000);

        // The stored attestation describes the split account it was given for.
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isTrue,
        );

        // Share the extraction key instead: the effective account becomes
        // `vk-1`, whose ZDR switch nobody checked. Neither the toggle nor the
        // resolver asks for a new confirmation, so the value fails closed.
        await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );

        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();
        final sent = repo.lastUpdateRequest!;
        expect(sent.visionVaultKeyId, 'vk-1');
        expect(sent.visionZdrAttested, isFalse);
      },
    );

    testWidgets(
      'edit: unchecking "same key" on a stored SHARED binding honours the '
      'newly entered vision key (issue #1014 review)',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([
            _config(
              visionProvider: LlmProvider.openai,
              visionModel: 'qwen3-vl-8b',
              // `vk-1` IS the extraction key: the stored binding is SHARED, not
              // an unchanged split one.
              visionVaultKeyId: 'vk-1',
            ),
          ]),
        );
        repo.submitResult = Right(
          IdVersionResponse(
            (b) => b
              ..id = 'settings-vision'
              ..version = 1,
          ),
        );
        repo.settingsResult = Right(
          SettingsView(
            (b) => b
              ..id = 'settings-vision'
              ..provider = 'openai'
              ..vaultKeyId = 'vk-vision-2'
              ..vaultVersion = 1
              ..version = 1
              ..bindingState = CredentialBindingState.active,
          ),
        );
        await pumpScreen(tester, height: 3000);

        // Ask for a SEPARATE key and type one.
        await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
        await tester.pumpAndSettle();
        expect(
          find.byKey(const Key('ai-vision-api-key-field')),
          findsOneWidget,
        );
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-separate',
        );
        await tester.pump();

        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        // The entered key — NOT the shared stored one, which is the extraction
        // account the operator just tried to replace.
        expect(repo.submitCalls, 1);
        expect(repo.lastSecret, 'sk-vision-separate');
        expect(repo.lastUpdateRequest!.visionVaultKeyId, 'vk-vision-2');
      },
    );

    testWidgets(
      'edit: a vision refusal retains the decision credential this save '
      'already created (issue #1014 review)',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([_config()]),
          providersValue: Right([
            _provider('openai', LlmProvider.openai),
            _provider(
              'neuralwatt',
              LlmProvider.neuralwatt,
              decisionCapable: true,
            ),
            _provider('ovhcloud', LlmProvider.ovhcloud),
          ]),
        );
        await pumpScreen(tester, height: 3000);

        // A NEW decision credential (split billing), created by this save…
        await tester.tap(find.byKey(const Key('ai-decision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('neuralwatt').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-decision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('clef-flash').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-decision-api-key-field')),
          'sk-decision-1',
        );
        await tester.pump();

        // …and a vision pick that refuses client-side (no key), so the PATCH
        // never runs.
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();

        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        expect(repo.updateCalls, 0);
        expect(
          container.read(aiConfigControllerProvider).commandError?.code,
          'ai_config.vision_key_missing',
        );
        // The decision credential is RETAINED: a retry must not create a second
        // one and leave the first without any reference.
        final sub = (await container.read(
          authSessionControllerProvider.future,
        ))!.sub;
        final remembered = (await AiImportHandoffStore.secure().read(sub))
            .getRight()
            .toNullable()!;
        expect(remembered.decisionCredentialFor('neuralwatt'), isNotNull);
      },
    );

    testWidgets('a save that only picks a vision provider marks the form DIRTY '
        '— an unnoticed navigation would lose it', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpScreen(tester, height: 3000);

      expect(find.text('Unsaved changes'), findsNothing);
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      expect(find.text('Unsaved changes'), findsOneWidget);
    });

    testWidgets('the assistant picker marks a model without page-image support '
        '— a hint, never a filter', (tester) async {
      await setupContainer(
        modelsValue: Right([
          // An EXPLICIT `false`: the caption is about a model the backend
          // reports as text-only, not about an unknown capability (a `null`
          // flag models a server that predates the field).
          _model('gpt-5.6-luna', supportsVision: false),
          _model('gpt-5.6-vision', supportsVision: true),
        ]),
      );
      await pumpScreen(tester);
      await pickProviderAndModel(tester);

      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();

      // The text-only model carries the caption…
      expect(
        find.byKey(const Key('ai-assistant-model-no-vision-gpt-5.6-luna')),
        findsOneWidget,
      );
      // …the vision-capable one does not, and it is still OFFERED: the server
      // stays the authority on what a pair may do.
      expect(
        find.byKey(const Key('ai-assistant-model-no-vision-gpt-5.6-vision')),
        findsNothing,
      );
      expect(find.text('gpt-5.6-vision'), findsWidgets);
    });

    testWidgets('a server refusal of the vision provider renders its OWN '
        'narrative, keyed on the code — never the generic fallback', (
      tester,
    ) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            visionProvider: LlmProvider.ovhcloud,
            visionModel: 'qwen3-vl-30b-a3b',
            visionVaultKeyId: 'vk-vision',
          ),
        ]),
      );
      repo.updateResult = const Left(
        ProblemError(
          code: 'ai-config.vision-provider-unsupported',
          status: 422,
        ),
      );
      await pumpScreen(tester, height: 3000);

      await _enterPrompt(tester, 'ai-edit-script-prompt', 'new prompt');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(
        find.text(
          'This provider may not process page images. Choose a different '
          'vision provider or “— same as assistant —”.',
        ),
        findsOneWidget,
      );
      // The entry is still rendered: a refusal is a state, never a hidden
      // section (AGENTS.md §1).
      expect(find.byKey(const Key('ai-vision-section')), findsOneWidget);
    });

    testWidgets('first-run: the vision slot is available BEFORE the first '
        'import, so the Drehplan does not run on a model nobody chose', (
      tester,
    ) async {
      await setupContainer();
      await pumpScreen(tester, height: 3000);
      await pickProviderAndModel(tester);
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-test-123',
      );
      await tester.pump();

      expect(find.byKey(const Key('ai-vision-section')), findsOneWidget);

      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      final sent = repo.lastCreateRequest!;
      expect(sent.visionProvider, LlmProvider.openai);
      expect(sent.visionModel, 'qwen3-vl-8b');
      expect(sent.visionVaultKeyId, 'vk-1');
      expect(repo.submitCalls, 1);
    });
  });

  // CodeRabbit review follow-ups on PR #1020 (issue #1014): the vision
  // attestation is bound to the ACCOUNT it describes, the page-image credential
  // survives an ambiguous create, a provider move does not rebind billing, and
  // the remembered-config fallback renders the STORED configuration instead of
  // an empty form.
  group('vision slot — review follow-ups (issue #1014 review)', () {
    /// The extraction providers a page-image slot can name in these cases: a
    /// VISION-capable key serves the page-image catalogue, every other key the
    /// backend's empty 200.
    Result<List<AiProviderInfo>> visionProviders() => Right([
      _provider('openai', LlmProvider.openai),
      _provider('ovhcloud', LlmProvider.ovhcloud),
    ]);

    testWidgets(
      'first-run: entering the FIRST vision key keeps the attestation, '
      'REPLACING it drops it — a ZDR statement describes one account',
      (tester) async {
        await setupContainer(providersValue: visionProviders());
        await pumpScreen(tester, height: 3400);

        await pickProviderAndModel(tester);
        // A separate vision account: its own key field, so the credential
        // identity is `<provider>|` and cannot see the key material.
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();

        // Attest the account the key is about to be entered for.
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isTrue,
        );

        // "Attest, then paste the key" is the ordinary order: the attestation
        // is about the key still to come and must survive.
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-1',
        );
        await tester.pump();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isTrue,
        );
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isTrue,
        );

        // Replacing that key with ANOTHER one is not the same thing: the save
        // would submit `zdrAttested: true` for an account nobody attested.
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-2',
        );
        await tester.pump();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isFalse,
        );
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );
      },
    );

    testWidgets('edit: moving ONLY the extraction provider keeps the stored (shared) '
        'vision account instead of rebinding page-image billing', (tester) async {
      await setupContainer(
        discoveryValue: Right([
          _config(
            provider: LlmProvider.openai,
            vaultKeyId: 'vk-1',
            // The page images are paid for by the EXTRACTION key: a stored
            // SHARED binding, attested for that account.
            visionProvider: LlmProvider.openai,
            visionModel: 'qwen3-vl-8b',
            visionVaultKeyId: 'vk-1',
            visionZdrAttested: true,
          ),
        ]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('ovhcloud', LlmProvider.ovhcloud),
        ]),
      );
      // The new OVHcloud EXTRACTION credential gets its own vault id (issue
      // #1014 review): answering the shared `vk-1` again would let an
      // assertion on the vision key pass even if the resolver billed the page
      // images to the brand-new extraction credential.
      repo.settingsVaultKeyId = 'vk-ovh-1';
      await pumpScreen(tester, height: 3400);

      // Move ONLY the extraction pair.
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-config-replacement-api-key-field')),
        'sk-ovh-extraction',
      );
      await tester.pump();

      // BEFORE the save (issue #1014 review): the resolver will resend the
      // stored key, so no field is offered while the operator is still editing —
      // a post-save refresh could hide a field that was visible during editing
      // and the assertion would prove nothing.
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsNothing);

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      final sent = repo.lastUpdateRequest!;
      // The vision slot still names openai, and `vk-1` cannot follow the
      // extraction pair to another provider — so it is the vision slot's own
      // account, not a key to re-pick.
      expect(sent.visionProvider, LlmProvider.openai);
      expect(sent.visionModel, 'qwen3-vl-8b');
      expect(sent.visionVaultKeyId, 'vk-1');
      // Both ids are asserted (issue #1014 review): the extraction pair moved
      // to the NEW credential while page-image billing stayed on `vk-1` — the
      // two must be distinguishable, or the assertion above proves nothing.
      expect(sent.vaultKeyId, 'vk-ovh-1');
      // No vision key field was offered either: the save resends `vk-1`, so a
      // field's content would have been silently ignored (issue #1014 review).
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsNothing);
      // No vision credential is created just because the extraction moved,
      // and the attestation still describes that same account.
      expect(repo.submitCalls, 1);
      expect(repo.lastProvider, 'ovhcloud');
      expect(sent.visionZdrAttested, isTrue);
    });

    testWidgets(
      'edit: a save that did NOT submit the drafted attestation must not '
      'rebind it — the next prompt-only save stays fail-closed',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([
            _config(
              visionProvider: LlmProvider.openai,
              visionModel: 'qwen3-vl-8b',
              // A stored SPLIT binding within the same provider: the page
              // images are paid for by a second openai credential.
              visionVaultKeyId: 'vk-vision',
            ),
          ]),
        );
        await pumpScreen(tester, height: 3400);

        // Attest that split ACCOUNT (a draft, not a stored value)…
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isTrue,
        );

        // …then share the extraction key: the effective account becomes
        // `vk-1`, so the save submits the fail-closed `false` while the draft
        // still holds the split account's `true`.
        await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();
        expect(repo.lastUpdateRequest!.visionZdrAttested, isFalse);

        // The stored view now carries the shared binding the PATCH wrote.
        discovery.value = Right([
          _config(
            version: 2,
            visionProvider: LlmProvider.openai,
            visionModel: 'qwen3-vl-8b',
            visionVaultKeyId: 'vk-1',
          ),
        ]);
        container.invalidate(aiConfigDiscoveryProvider);
        await tester.pumpAndSettle();

        // The settlement must NOT re-point that stale `true` at `vk-1`: a
        // prompt-only save would then attest an account nobody checked.
        await _enterPrompt(tester, 'ai-edit-script-prompt', 'new prompt');
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();
        expect(repo.lastUpdateRequest!.visionZdrAttested, isFalse);
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );
      },
    );

    testWidgets(
      'create: an ambiguous create that reconciles as COMMITTED remembers the '
      'vision credential it created',
      (tester) async {
        await setupContainer(
          providersValue: visionProviders(),
          discoveryValue: const Right(<AiConfigView>[]),
        );
        repo.createResult = const Left(
          ProblemError(code: 'transport.connectionTimeout'),
        );
        // The reconciliation finds the committed config by its extraction
        // vault key (the fake's default settings view serves `vk-1`).
        repo.listResult = Right([_config(version: 2)]);
        await pumpScreen(tester, height: 3400);
        await pickProviderAndModel(tester);
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-9',
        );
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction',
        );
        await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();

        // The hand-off was recovered from the reconciliation, so a retry never
        // asks for that key again (the decision credential's rule, applied to
        // the page-image one).
        final handoff = await container.read(aiImportHandoffProvider.future);
        expect(handoff.visionCredentialFor('ovhcloud'), isNotNull);
        expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);
      },
    );

    testWidgets(
      'create: an UNRESOLVED ambiguous create keeps the vision credential and '
      'records it on the unresolved state',
      (tester) async {
        await setupContainer(
          providersValue: visionProviders(),
          discoveryValue: const Right(<AiConfigView>[]),
        );
        repo.createResult = const Left(
          ProblemError(code: 'transport.connectionTimeout'),
        );
        // The reconciliation cannot read the list → state unknown.
        repo.listResult = const Left(
          ProblemError(code: 'server.down', status: 500),
        );
        await pumpScreen(tester, height: 3400);
        await pickProviderAndModel(tester);
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-9',
        );
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction',
        );
        await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();

        expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
        final unresolved = _onlyUnresolved(container)!;
        // The page-image hand-off is part of the unresolved dispatch: without
        // it, Re-check could not settle the attestation it submitted and Clean
        // up could not destroy the credential it created.
        expect(unresolved.visionProviderKey, 'ovhcloud');
        expect(unresolved.visionSettingsId, isNotNull);
        expect(unresolved.visionVaultKeyId, 'vk-1');
      },
    );

    testWidgets(
      'the remembered-config fallback renders the STORED configuration, so a '
      'prompt-only save keeps the vision triple (it is not a clear)',
      (tester) async {
        await setupContainer(
          // The discovery LIST failed: the remembered id is the only read.
          discoveryValue: const Left(
            ProblemError(code: 'server.down', status: 500),
          ),
        );
        await container
            .read(aiImportHandoffStoreProvider)
            .saveConfigId('dev-user', 'config-1');
        repo.getConfigResult = Right(
          _config(
            visionProvider: LlmProvider.ovhcloud,
            visionModel: 'qwen3-vl-8b',
            visionVaultKeyId: 'vk-vision-4',
            zdrAttested: true,
            visionZdrAttested: true,
          ),
        );
        await pumpScreen(tester, height: 3400);
        await tester.pumpAndSettle();

        // The whole form is derived from the fallback view — the vision pickers
        // included. An empty picker here would be the reported defect.
        expect(find.byKey(const Key('ai-config-configured')), findsOneWidget);
        expect(
          container.read(aiConfigControllerProvider).selectedVisionProviderKey,
          'ovhcloud',
        );

        await _enterPrompt(tester, 'ai-edit-script-prompt', 'new prompt');
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        final sent = repo.lastUpdateRequest!;
        // The stored page-image pair survives a prompt-only save: `null` here
        // would be the explicit "— wie Assistent —" clear.
        expect(sent.visionProvider, LlmProvider.ovhcloud);
        expect(sent.visionModel, 'qwen3-vl-8b');
        expect(sent.visionVaultKeyId, 'vk-vision-4');
        expect(sent.visionZdrAttested, isTrue);
      },
    );

    testWidgets(
      'a resolved authorization denial is RENDERED — the remembered-config '
      'cache never replaces the "administrator role required" narrative',
      (tester) async {
        await setupContainer(
          // A 403 for THIS account: the credential role was revoked.
          discoveryValue: const Left(
            ProblemError(code: 'ai-config.forbidden', status: 403),
          ),
        );
        // A configuration this account COULD read a moment ago — exactly the
        // cache that used to mask the denial. It is SEEDED, not merely prepared
        // (issue #1014 review): with only a remembered id and a pending GET, a
        // regression that serves a populated same-account cache over a denial
        // would still have passed.
        await container
            .read(aiImportHandoffStoreProvider)
            .saveConfigId('dev-user', 'config-1');
        repo.getConfigResult = Right(_config(zdrAttested: true));
        container.read(aiConfigDraftsProvider.notifier).mutate((d) {
          d.fallbackConfig = _config(zdrAttested: true);
          d.fallbackConfigOwner = 'dev-user';
          d.fallbackConfigBase = devAuthConfig.apiBase;
        });
        await pumpScreen(tester, height: 3400);
        await tester.pumpAndSettle();

        expect(
          find.byKey(const Key('ai-config-discovery-forbidden')),
          findsOneWidget,
        );
        // The denial is not talked over by a cached form: no editor, no save
        // affordance, no "configured" summary.
        expect(find.byKey(const Key('ai-config-configured')), findsNothing);
        expect(find.byKey(const Key('ai-config-edit-save')), findsNothing);
        expect(find.byKey(const Key('ai-config-first-run')), findsNothing);
        // Nothing is read for a caller the server refuses — not even the
        // remembered configuration.
        expect(repo.getConfigCalls, 0);
        expect(repo.updateCalls, 0);
      },
    );

    testWidgets(
      'a cached configuration that belongs to ANOTHER account is never '
      'rendered (the fallback is identity-scoped)',
      (tester) async {
        await setupContainer(
          discoveryValue: const Left(
            ProblemError(code: 'server.down', status: 500),
          ),
        );
        // Prime the keep-alive cache the way a previous session left it.
        container.read(aiConfigDraftsProvider.notifier).mutate((d) {
          d.fallbackConfig = _config(zdrAttested: true);
          d.fallbackConfigOwner = 'someone-else';
        });
        await pumpScreen(tester, height: 3400);
        await tester.pumpAndSettle();

        // The failed read is stated as such — the other account's form is not
        // rendered in its place.
        expect(find.byKey(const Key('ai-config-configured')), findsNothing);
        expect(
          find.byKey(const Key('ai-config-discovery-error')),
          findsOneWidget,
        );
      },
    );

    test('reset() keeps a cached view only for the account that read it, and '
        'always keeps the unresolved handle', () async {
      await setupContainer();
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      final unresolved = AiConfigUnresolved(
        settingsId: 'settings-1',
        settingsVersion: 1,
        vaultKeyId: 'vk-1',
        providerKey: 'openai',
        assistantModelId: 'gpt-5.6-luna',
        imageModelId: null,
        scriptPrompt: '',
        schedulePrompt: '',
        zdrAttested: false,
        zdrGeneration: 0,
        error: const ProblemError(code: 'transport.connectionTimeout'),
        accountSub: 'dev-user',
        apiBase: devAuthConfig.apiBase,
      );

      // The form's own account: the cache survives a "discard".
      drafts.mutate((d) {
        d.fallbackConfig = _config(zdrAttested: true);
        d.fallbackConfigOwner = 'dev-user';
        d.fallbackConfigBase = devAuthConfig.apiBase;
        _storeRecord(d, unresolved);
      });
      drafts.reset();
      expect(container.read(aiConfigDraftsProvider).fallbackConfig, isNotNull);

      // Another account's cache: dropped, because a discard must not carry
      // one identity's configuration into the next.
      drafts.mutate((d) => d.fallbackConfigOwner = 'someone-else');
      drafts.reset();
      final after = container.read(aiConfigDraftsProvider);
      expect(after.fallbackConfig, isNull);
      expect(after.fallbackConfigOwner, isNull);
      // The ambiguous create is NOT a draft value: its only in-app handle
      // survives every reset (it is what Re-check / Clean up act on).
      expect(after.unresolvedRecords, isNotEmpty);
    });

    testWidgets('a read-back that never catches up DROPS the cache instead of keeping a '
        'view older than the acknowledged version', (tester) async {
      await setupContainer(
        discoveryValue: const Left(
          ProblemError(code: 'server.down', status: 500),
        ),
      );
      // The cache a previous failed discovery left behind, at version 1.
      container.read(aiConfigDraftsProvider.notifier).mutate((d) {
        d.fallbackConfig = _config(version: 1);
        d.fallbackConfigOwner = 'dev-user';
        d.fallbackConfigBase = devAuthConfig.apiBase;
      });
      // EVERY read-back serves version 1 — the projection lags through the whole
      // bounded-retry budget — while the PATCH acknowledged version 2. The
      // Decision Model triple already matches, so the verdict is a SUCCESS
      // (issue #1014 review): the cache must not keep the stale view, or the
      // next save dispatches version 1 against version 2 (a guaranteed 409).
      repo.getConfigScript = List<Result<AiConfigView>>.generate(
        kMaxReconcileAttempts,
        (_) => Right(_config(version: 1)),
      );
      await pumpScreen(tester, height: 3400);
      await tester.pumpAndSettle();

      await _enterPrompt(tester, 'ai-edit-script-prompt', 'lag edit');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      expect(repo.lastUpdateRequest!.version, 1);
      // The ACKNOWLEDGED version is recorded by the NORMAL success path, not
      // only by the reconciled-timeout branch (issue #1014 review): without it
      // the guard below has nothing to compare a later fallback GET against.
      final recovery = container.read(aiConfigDraftsProvider.notifier).recovery;
      expect(recovery.lastAcknowledgedConfig?.version, isNotNull);
      // Dropped, not advanced: the next list failure re-reads instead of
      // replaying a stale version.
      final drafts = container.read(aiConfigDraftsProvider);
      expect(drafts.fallbackConfig, isNull);
      expect(drafts.fallbackConfigOwner, isNull);
    });

    testWidgets('the fallback GET refuses a view OLDER than the acknowledged save, and a '
        'refresh drops a populated cache', (tester) async {
      await setupContainer(
        discoveryValue: const Left(
          ProblemError(code: 'server.down', status: 500),
        ),
      );
      // Version 2 is acknowledged by a save, but the projection still serves
      // version 1 — the remembered-id GET must not cache it.
      final draftsNotifier = container.read(aiConfigDraftsProvider.notifier);
      draftsNotifier.mutate((d) {
        d.fallbackConfig = _config(version: 1);
        d.fallbackConfigOwner = 'dev-user';
        d.fallbackConfigBase = devAuthConfig.apiBase;
      });
      // The acknowledged version is recovery BOOKKEEPING: owned by the
      // keep-alive notifier, deliberately outside its watched state.
      draftsNotifier.updateRecovery(
        (r) => r.copyWith(lastAcknowledgedConfig: (id: 'config-1', version: 2)),
      );
      await container
          .read(aiImportHandoffStoreProvider)
          .saveConfigId('dev-user', 'config-1');
      repo.getConfigResult = Right(_config(version: 1));
      await pumpScreen(tester, height: 3400);
      await tester.pumpAndSettle();

      // The populated cache is in place …
      expect(container.read(aiConfigDraftsProvider).fallbackConfig, isNotNull);

      // … and a REFRESH drops it and starts a fresh remembered-id GET (issue
      // #1014 review): leaving it made `build` keep serving the cache and skip
      // the GET entirely.
      container.read(aiConfigControllerProvider.notifier).refresh();
      await tester.pumpAndSettle();
      expect(container.read(aiConfigDraftsProvider).fallbackConfig, isNull);
      // The GET answered with version 1 while version 2 was acknowledged, so the
      // stale view is NOT cached either.
      expect(repo.getConfigCalls, greaterThan(0));
      expect(container.read(aiConfigDraftsProvider).fallbackConfig, isNull);
    });

    testWidgets('a save on the remembered-config fallback ADVANCES the cache, so the '
        'next fallback save does not resend the pre-save version', (tester) async {
      await setupContainer(
        discoveryValue: const Left(
          ProblemError(code: 'server.down', status: 500),
        ),
      );
      // The cache a previous failed discovery left behind, at the version the
      // PATCH below is going to bump.
      container.read(aiConfigDraftsProvider.notifier).mutate((d) {
        d.fallbackConfig = _config(version: 1);
        d.fallbackConfigOwner = 'dev-user';
        d.fallbackConfigBase = devAuthConfig.apiBase;
      });
      await pumpScreen(tester, height: 3400);
      await tester.pumpAndSettle();
      expect(repo.getConfigCalls, 0, reason: 'the cache answered');

      await _enterPrompt(tester, 'ai-edit-script-prompt', 'first edit');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(repo.lastUpdateRequest!.version, 1);

      // The cache followed the verified read-back (the fake acknowledges 2 and
      // echoes it), so the SECOND save dispatches the version the first one
      // created — a stale cache would send 1 again and take a guaranteed 409
      // (`ai-config.version-mismatch`).
      expect(container.read(aiConfigDraftsProvider).fallbackConfig!.version, 2);
      await _enterPrompt(tester, 'ai-edit-script-prompt', 'second edit');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      // The second save must have DISPATCHED (issue #1014 review): a save that
      // exits early would leave `lastUpdateRequest` at the first request, and
      // the version assertion would pass without proving anything.
      expect(repo.updateCalls, 2);
      expect(repo.lastUpdateRequest!.version, 2);
    });

    testWidgets(
      'the STORED attestation describes the STORED account — enabling "same '
      'key" does not transfer a split account\'s ZDR statement',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([
            _config(
              // Extraction on OpenAI (`vk-1`), page images on a SEPARATE
              // OVHcloud account (`vk-vision-2`) that IS attested.
              visionProvider: LlmProvider.ovhcloud,
              visionModel: 'qwen3-vl-8b',
              visionVaultKeyId: 'vk-vision-2',
              visionZdrAttested: true,
            ),
          ]),
          providersValue: visionProviders(),
        );
        await pumpScreen(tester, height: 3400);

        // The stored attestation applies while the form still selects ITS
        // account.
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isTrue,
        );

        // Move the VISION slot onto the extraction account: the page images are
        // now billed to `vk-1`, which nobody attested.
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('openai').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
        await tester.pumpAndSettle();

        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        final sent = repo.lastUpdateRequest!;
        expect(sent.visionProvider, LlmProvider.openai);
        expect(sent.visionVaultKeyId, 'vk-1');
        // Fail-closed: the OVHcloud statement never travels with the OpenAI key.
        expect(sent.visionZdrAttested, isFalse);
      },
    );

    testWidgets('a typed-and-attested vision key does not carry its attestation onto a '
        'REMEMBERED account the hand-off read answers with', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: visionProviders(),
      );
      await pumpScreen(tester, height: 3400);

      // The hand-off read is still pending, so the key field is offered.
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-typed-not-sent',
      );
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      expect(container.read(aiConfigDraftsProvider).visionZdrAttested, isTrue);

      // The store then answers with a REMEMBERED credential for that provider:
      // the field hides, so the typed key is never submitted — and the
      // attestation was given for that typed key, not for this account.
      final stored = await container
          .read(aiImportHandoffStoreProvider)
          .rememberVisionCredential(
            'dev-user',
            'ovhcloud',
            const ProviderCredentialReference(
              settingsId: 'settings-remembered',
              settingsVersion: 1,
              vaultKeyId: 'vk-remembered',
            ),
          );
      expect(stored.isRight(), isTrue);
      container.invalidate(aiImportHandoffProvider);
      await tester.pumpAndSettle();
      expect(
        find.byKey(const Key('ai-vision-api-key-field')),
        findsNothing,
        reason: 'a remembered credential needs no key text',
      );

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      final sent = repo.lastUpdateRequest!;
      // The remembered credential is billed …
      expect(sent.visionVaultKeyId, 'vk-remembered');
      // … and the statement given for the TYPED key fails closed instead of
      // travelling with an account nobody attested (issue #1014 review).
      expect(sent.visionZdrAttested, isFalse);
      expect(repo.submitCalls, 0, reason: 'the typed key is never submitted');

      // The draft no longer holds the rejected `true`: it was re-pointed at the
      // account that IS billed and then RETIRED by the read-back confirming the
      // `false` this dispatch sent — so a later save cannot resurrect the old
      // statement, and a server-side `true` for that account is not masked by a
      // leftover `false` either.
      final drafts = container.read(aiConfigDraftsProvider);
      expect(drafts.visionZdrAttested, isNull);
      expect(
        drafts.visionZdrCredential,
        AiConfigAccount.retained(
          provider: LlmProvider.ovhcloud,
          vaultKeyId: 'vk-remembered',
        ),
      );
      expect(
        tester
            .widget<CheckboxListTile>(
              find.byKey(const Key('ai-vision-zdr-attested-toggle')),
            )
            .value,
        isFalse,
      );
      final dispatched = repo.updateCalls;
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      // The second save must have DISPATCHED (issue #1014 review): an early exit
      // would leave `lastUpdateRequest` at the previous request and the
      // attestation assertion would pass without proving anything.
      expect(repo.updateCalls, dispatched + 1);
      expect(repo.lastUpdateRequest!.visionZdrAttested, isFalse);
    });

    testWidgets(
      'a NEWLY submitted vision key KEEPS the attestation it was given for — '
      '`<provider>|` and `<provider>|<its vault id>` are one account',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([_config()]),
          providersValue: visionProviders(),
        );
        // A DISTINCT vault id for the newly submitted vision key (issue #1014
        // review): sharing the extraction key's `vk-1` would let a PATCH that
        // billed the page images to the extraction credential pass unnoticed.
        // Only the page-image hand-off submits a credential on this edit, and it
        // must land on its OWN vault id.
        repo.settingsVaultKeyIdScript = ['vk-vision-new'];
        await pumpScreen(tester, height: 3400);

        // The ordinary order: type the key, attest it, save. The identity the
        // draft records cannot see key material (`ovhcloud|`), and the save is
        // the dispatch that turns that secret into its vault key id.
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-fresh',
        );
        await tester.pump();
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrCredential,
          AiConfigAccount.typed(
            provider: LlmProvider.ovhcloud,
            source: AiConfigAccountSource.typedVision,
          ),
        );

        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pumpAndSettle();

        final sent = repo.lastUpdateRequest!;
        // The statement was given for the key THIS save submitted, so it travels
        // (issue #1014 review): discarding it would silently revoke an
        // attestation the operator just made for exactly that account.
        expect(sent.visionZdrAttested, isTrue);
        // … and it travels WITH that key, not with the extraction one.
        expect(sent.visionVaultKeyId, 'vk-vision-new');
        expect(sent.vaultKeyId, 'vk-1');
      },
    );

    testWidgets('attesting the REMEMBERED vision account works — the box stays checked '
        'and the save carries it', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: visionProviders(),
      );
      await pumpScreen(tester, height: 3400);

      // The hand-off already knows a credential for the provider the slot will
      // name, so no key field is offered.
      final remembered = await container
          .read(aiImportHandoffStoreProvider)
          .rememberVisionCredential(
            'dev-user',
            'ovhcloud',
            const ProviderCredentialReference(
              settingsId: 'settings-remembered',
              settingsVersion: 1,
              vaultKeyId: 'vk-remembered',
            ),
          );
      expect(remembered.isRight(), isTrue);
      container.invalidate(aiImportHandoffProvider);
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsNothing);

      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      // The attestation is given for the account the slot ACTUALLY bills, not
      // for the anonymous `<provider>|` of a key nobody will submit (issue
      // #1014 review).
      expect(
        container.read(aiConfigDraftsProvider).visionZdrCredential,
        AiConfigAccount.retained(
          provider: LlmProvider.ovhcloud,
          vaultKeyId: 'vk-remembered',
        ),
      );

      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      final sent = repo.lastUpdateRequest!;
      expect(sent.visionVaultKeyId, 'vk-remembered');
      expect(sent.visionZdrAttested, isTrue);
    });

    testWidgets('the unresolved card is scoped to the account and backend that created '
        'it — another identity never sees the previous handle', (tester) async {
      await setupContainer();
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      AiConfigUnresolved record({
        required String accountSub,
        required String apiBase,
      }) => AiConfigUnresolved(
        settingsId: 'settings-1',
        settingsVersion: 1,
        vaultKeyId: 'vk-1',
        providerKey: 'openai',
        assistantModelId: 'gpt-5.6-luna',
        imageModelId: null,
        scriptPrompt: '',
        schedulePrompt: '',
        zdrAttested: false,
        zdrGeneration: 0,
        error: const ProblemError(code: 'transport.connectionTimeout'),
        accountSub: accountSub,
        apiBase: apiBase,
      );

      // Another operator, same backend.
      drafts.mutate(
        (d) => _storeRecord(
          d,
          record(accountSub: 'someone-else', apiBase: devAuthConfig.apiBase),
        ),
      );
      await pumpScreen(tester, height: 3400);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);

      // Same account, another BACKEND: the settings id lives on the old base.
      drafts.mutate(
        (d) => _storeRecord(
          d,
          record(
            accountSub: 'dev-user',
            apiBase: 'https://another-backend.example',
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);

      // Back in its own scope, the handle is available again — signing back in
      // where the ambiguous create happened must not lose it.
      drafts.mutate(
        (d) => _storeRecord(
          d,
          record(accountSub: 'dev-user', apiBase: devAuthConfig.apiBase),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
    });

    testWidgets(
      'the backend scope is the EFFECTIVE base: a runtime switch hides the '
      'recovery card, restoring the original base brings it back',
      (tester) async {
        await setupContainer();
        container
            .read(aiConfigDraftsProvider.notifier)
            .mutate(
              (d) => _storeRecord(
                d,
                AiConfigUnresolved(
                  settingsId: 'settings-1',
                  settingsVersion: 1,
                  vaultKeyId: 'vk-1',
                  providerKey: 'openai',
                  assistantModelId: 'gpt-5.6-luna',
                  imageModelId: null,
                  scriptPrompt: '',
                  schedulePrompt: '',
                  zdrAttested: false,
                  zdrGeneration: 0,
                  error: const ProblemError(
                    code: 'transport.connectionTimeout',
                  ),
                  accountSub: 'dev-user',
                  // The record was written against the FLAVOR base (no override).
                  apiBase: devAuthConfig.apiBase,
                ),
              ),
            );
        await pumpScreen(tester, height: 3400);
        await tester.pumpAndSettle();
        expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);

        // The runtime override is what the API client actually talks to
        // (`runtimeApiBaseProvider ?? config.apiBase`) — the scope must follow
        // it, or the card would offer recovery against a backend that is gone.
        container
            .read(runtimeApiBaseProvider.notifier)
            .set('https://another-backend.example');
        await tester.pumpAndSettle();
        expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);

        container.read(runtimeApiBaseProvider.notifier).set(null);
        await tester.pumpAndSettle();
        expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
      },
    );

    testWidgets('an ambiguous create settles the attestation it SUBMITTED, not the one the '
        'form held before the hand-off resolved', (tester) async {
      await setupContainer(
        providersValue: visionProviders(),
        discoveryValue: const Right(<AiConfigView>[]),
      );
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      // The reconciliation finds the committed config (whose attestation is
      // `false` — the server never received a `true`).
      repo.listResult = Right([_config(version: 2)]);
      await pumpScreen(tester, height: 3400);

      await pickProviderAndModel(tester);
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-typed-not-sent',
      );
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();

      // NOW the hand-off read answers with a REMEMBERED credential for that
      // provider: the field hides, the typed key is never submitted, and the
      // save bills the remembered account — while the attestation was given for
      // the typed one.
      final remembered = await container
          .read(aiImportHandoffStoreProvider)
          .rememberVisionCredential(
            'dev-user',
            'ovhcloud',
            const ProviderCredentialReference(
              settingsId: 'settings-remembered',
              settingsVersion: 1,
              vaultKeyId: 'vk-remembered',
            ),
          );
      expect(remembered.isRight(), isTrue);
      container.invalidate(aiImportHandoffProvider);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-extraction',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();

      // The create sent the fail-closed `false` (it bills the remembered
      // account), and the committed reconciliation settles THAT value: the
      // draft is retired instead of holding a `true`/`false` that never
      // reached the wire (issue #1014 review).
      expect(repo.lastCreateRequest!.visionZdrAttested, isFalse);
      expect(container.read(aiConfigDraftsProvider).visionZdrAttested, isNull);
      expect(repo.submitCalls, 1, reason: 'the typed key was never submitted');

      // A later SERVER-side `true` for that same account must reach the form
      // (issue #1014 review): the retired draft may not shadow it, and the next
      // save must DISPATCH it instead of re-sending the `false`.
      discovery.value = Right([
        _config(
          version: 3,
          visionProvider: LlmProvider.ovhcloud,
          visionModel: 'qwen3-vl-8b',
          visionVaultKeyId: 'vk-remembered',
          visionZdrAttested: true,
        ),
      ]);
      container.invalidate(aiConfigDiscoveryProvider);
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<CheckboxListTile>(
              find.byKey(const Key('ai-vision-zdr-attested-toggle')),
            )
            .value,
        isTrue,
        reason: 'the server value governs once the draft is retired',
      );

      await _enterPrompt(tester, 'ai-edit-script-prompt', 'later edit');
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(repo.lastUpdateRequest!.visionZdrAttested, isTrue);
    });

    testWidgets(
      'replacing an unsaved SHARED extraction key also drops the vision '
      'attestation — the first paste keeps it',
      (tester) async {
        await setupContainer(
          // FIRST RUN: the extraction credential is a key the operator types,
          // so it has no vault key id yet — the case where the vision slot can
          // share a key whose CONTENT changes under it.
          discoveryValue: const Right(<AiConfigView>[]),
          providersValue: visionProviders(),
        );
        await pumpScreen(tester, height: 3400);
        await pickProviderAndModel(tester);

        // Same provider + same key: the page images are paid for by the
        // EXTRACTION credential, which is still an unsaved typed key.
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('openai').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();

        // "Attest, then paste the key" is the ordinary order and must survive.
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction-A',
        );
        await tester.pump();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isTrue,
          reason: 'the first paste does not replace an attested key',
        );

        // REPLACING it is another account, and the vision slot bills that very
        // key: the statement must not travel to B (issue #1014 review).
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction-B',
        );
        await tester.pump();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isFalse,
        );
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );
      },
    );

    testWidgets('a DISABLED deployment renders its state — the cached configuration is '
        'not served over it', (tester) async {
      await setupContainer(
        discoveryValue: const Left(
          ProblemError(code: 'ai-import.disabled', status: 404),
        ),
      );
      // A same-account cache that must NOT talk over a resolved "feature off".
      container.read(aiConfigDraftsProvider.notifier).mutate((d) {
        d.fallbackConfig = _config(zdrAttested: true);
        d.fallbackConfigOwner = 'dev-user';
        d.fallbackConfigBase = devAuthConfig.apiBase;
      });
      await pumpScreen(tester, height: 3400);
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('ai-config-disabled')), findsOneWidget);
      expect(find.byKey(const Key('ai-config-configured')), findsNothing);
      expect(find.byKey(const Key('ai-config-edit-save')), findsNothing);
      expect(repo.getConfigCalls, 0, reason: 'nothing is re-read');
    });

    testWidgets('a PATCH that fails AFTER creating the vision credential rebinds the '
        'untouched draft, so the retry keeps the attestation', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: visionProviders(),
      );
      // The vision hand-off resolves to its own vault id; the PATCH then
      // loses the version race.
      repo.settingsVaultKeyIdScript = ['vk-vision-new'];
      repo.updateResult = const Left(
        ProblemError(code: 'ai-config.version-mismatch', status: 409),
      );
      await pumpScreen(tester, height: 3400);

      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-vision-fresh',
      );
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // The credential this save created is retained … and the untouched draft
      // now describes ITS account instead of the unsaved `<vision>` identity
      // (issue #1014 review) — otherwise the retry, which reuses the retained
      // credential, would submit `false` for the very key that was attested.
      final drafts = container.read(aiConfigDraftsProvider);
      expect(
        drafts.visionZdrCredential,
        AiConfigAccount.retained(
          provider: LlmProvider.ovhcloud,
          vaultKeyId: 'vk-vision-new',
        ),
      );
      expect(drafts.visionZdrAttested, isTrue);

      // The retry reuses the retained credential and keeps the statement.
      repo.updateResult = null;
      discovery.value = Right([_config(version: 4)]);
      container.invalidate(aiConfigDiscoveryProvider);
      await tester.pumpAndSettle();
      await _enterPrompt(tester, 'ai-edit-script-prompt', 'retry edit');
      final dispatched = repo.updateCalls;
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      // The retry must be a SECOND dispatch (issue #1014 review): an early exit
      // would leave `lastUpdateRequest` at the REJECTED request, whose credential
      // and attestation are exactly what is asserted below.
      expect(repo.updateCalls, dispatched + 1);
      expect(repo.lastUpdateRequest!.version, 4);
      expect(repo.lastUpdateRequest!.visionVaultKeyId, 'vk-vision-new');
      expect(repo.lastUpdateRequest!.visionZdrAttested, isTrue);
    });

    testWidgets(
      'a REPLACED shared extraction key is invalidated even while sharing is '
      'switched OFF at that moment',
      (tester) async {
        await setupContainer(
          discoveryValue: const Right(<AiConfigView>[]),
          providersValue: visionProviders(),
        );
        await pumpScreen(tester, height: 3400);
        await pickProviderAndModel(tester);
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('openai').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();

        // Attest while the slot SHARES the (still unsaved) extraction key …
        await tester.tap(
          find.byKey(const Key('ai-vision-zdr-attested-toggle')),
        );
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction-A',
        );
        await tester.pump();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isTrue,
        );

        // … turn sharing OFF, replace the key, turn it back ON: the draft still
        // describes the REPLACED key, so it must be gone (issue #1014 review) —
        // a toggle-gated reset left it applying to key B.
        await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction-B',
        );
        await tester.pump();
        expect(
          container.read(aiConfigDraftsProvider).visionZdrAttested,
          isFalse,
        );

        await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<CheckboxListTile>(
                find.byKey(const Key('ai-vision-zdr-attested-toggle')),
              )
              .value,
          isFalse,
        );
        await tester.tap(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();
        expect(repo.lastCreateRequest!.visionZdrAttested, isFalse);
      },
    );

    testWidgets('attesting the shared extraction key does not travel to a VISION key '
        'pasted afterwards', (tester) async {
      await setupContainer(
        discoveryValue: const Right(<AiConfigView>[]),
        providersValue: visionProviders(),
      );
      await pumpScreen(tester, height: 3400);
      await pickProviderAndModel(tester);
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();

      // Attest the SHARED extraction account …
      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-extraction-A',
      );
      await tester.pump();

      // … then split it and paste a DIFFERENT vision key into the (now empty)
      // field. A first paste into an empty field does not reset anything, but
      // the identity it would need — `<provider>|<vision>` — is not the one the
      // statement carries (the extraction one), so the save fails it closed
      // (issue #1014 review).
      await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('ai-vision-api-key-field')), findsOneWidget);
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-vision-B',
      );
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      expect(repo.lastCreateRequest!.visionZdrAttested, isFalse);
    });

    testWidgets(
      'a save does not clear a key that was RE-ENTERED for another provider — '
      'the same text, a different account',
      (tester) async {
        await setupContainer(
          discoveryValue: Right([_config()]),
          providersValue: Right([
            _provider('openai', LlmProvider.openai),
            _provider('nebius', LlmProvider.nebius),
            _provider('neuralwatt', LlmProvider.neuralwatt),
          ]),
        );
        await pumpScreen(tester, height: 3400);

        // A replacement extraction key for nebius …
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('nebius').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-config-replacement-api-key-field')),
          'sk-same-text',
        );
        final released = Completer<void>();
        repo.updateGate = released.future;
        await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('gpt-5.6-luna').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-edit-save')));
        await tester.pump();

        // … while the save is in flight the operator re-points the slot at
        // another provider and enters the SAME text: the stored credential
        // belongs to nebius, so neuralwatt's text must NOT be cleared (issue
        // #1014 review).
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('neuralwatt').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-config-replacement-api-key-field')),
          'sk-same-text',
        );
        await tester.pump();

        released.complete();
        await tester.pumpAndSettle();

        final field = tester.widget<TextField>(
          find.byKey(const Key('ai-config-replacement-api-key-field')),
        );
        expect(field.controller?.text, 'sk-same-text');
      },
    );

    testWidgets('switching the vision provider DISCARDS a key typed for the previous one — '
        'it must never be submitted under the new provider', (tester) async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: visionProviders(),
      );
      await pumpScreen(tester, height: 3400);
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-ovhcloud-secret',
      );
      await tester.pump();

      // Re-point the slot at another provider WITHOUT typing anything new: the
      // buffer still holds the OVHcloud secret, and preserving it would let the
      // next save submit it under the new provider (issue #1014 review).
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      // The OpenAI slot must be SPLIT to need a key of its own — exactly the case
      // where the stale OVHcloud text would have been submitted.
      await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
      await tester.pumpAndSettle();

      final field = tester.widget<TextField>(
        find.byKey(const Key('ai-vision-api-key-field')),
      );
      expect(field.controller?.text, isEmpty);
    });

    testWidgets('a vision key that REAPPEARS over a live buffer reports a '
        'replacement, not a first entry (issue #1014 review)', (tester) async {
      // FIRST RUN with the vision slot on the SAME provider as the extraction
      // pair: the same-key toggle then hides and shows the vision key field
      // without ever clearing its buffer — the only shape in which a remount can
      // forget text that is still there.
      await setupContainer(providersValue: visionProviders());
      await pumpScreen(tester, height: 3400);
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      // Split the slot from the extraction key, so the vision key field appears.
      await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
      await tester.pumpAndSettle();
      final field = find.byKey(const Key('ai-vision-api-key-field'));
      expect(
        field,
        findsOneWidget,
        reason:
            'the scenario needs a VISIBLE field with a live buffer; if this '
            'fixture does not render one, the test would prove nothing.',
      );

      await tester.enterText(field, 'sk-first');
      await tester.pump();
      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      expect(container.read(aiConfigDraftsProvider).visionZdrAttested, isTrue);

      // HIDE the field (same-key reuse) and SHOW it again: the buffer still holds
      // "sk-first", so the next edit is a REPLACEMENT and must reset the
      // statement. A remount that started from `''` would read it as a first
      // entry and keep an attestation that describes a key nobody holds.
      await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-same-key-toggle')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-second',
      );
      await tester.pump();
      expect(
        container.read(aiConfigDraftsProvider).visionZdrAttested,
        isFalse,
        reason:
            'the key in the field changed, so the statement that described the '
            'old one no longer applies.',
      );
    });

    testWidgets('a key pasted after the PICKER emptied the field is the FIRST key in it — '
        'it does not fail-close the attestation just given (issue #1014 review, '
        'finding 4741075131)', (tester) async {
      // Configured on OVHcloud, so switching the extraction provider REUSES the
      // replacement key field (it stays mounted across the second switch) — the
      // only shape in which a stale `_previous` can survive a programmatic clear.
      await setupContainer(
        discoveryValue: Right([_config(provider: LlmProvider.ovhcloud)]),
        // THREE providers: the field has to survive TWO switches for the stale
        // remembered text to be observable at all.
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('ovhcloud', LlmProvider.ovhcloud),
          _provider('gemini', LlmProvider.gemini),
        ]),
      );
      await pumpScreen(tester, height: 3400);

      Future<void> pickProvider(String key) async {
        await tester.tap(find.byKey(const Key('ai-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text(key).last);
        await tester.pumpAndSettle();
      }

      // A key stands in the replacement field for the first new provider.
      await pickProvider('openai');
      await tester.enterText(
        find.byKey(const Key('ai-config-replacement-api-key-field')),
        'sk-openai-secret',
      );
      await tester.pump();

      // The picker re-points the provider AGAIN and EMPTIES the field
      // PROGRAMMATICALLY (`onKeyInvalidated`), which never reaches
      // `TextField.onChanged` — so `_previous` used to keep the OpenAI text.
      await pickProvider('gemini');
      expect(
        tester
            .widget<TextField>(
              find.byKey(const Key('ai-config-replacement-api-key-field')),
            )
            .controller
            ?.text,
        isEmpty,
      );

      // The ordinary order: attest FIRST, then paste the key into the field the
      // picker just emptied. That is a FIRST entry, not a replacement, so the
      // statement the operator just gave has to survive it.
      await tester.tap(find.byKey(const Key('ai-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      expect(container.read(aiConfigDraftsProvider).zdrAttested, isTrue);

      await tester.enterText(
        find.byKey(const Key('ai-config-replacement-api-key-field')),
        'sk-gemini-secret',
      );
      await tester.pump();
      expect(
        container.read(aiConfigDraftsProvider).zdrAttested,
        isTrue,
        reason:
            'An empty field was filled for the first time. Treating that as a '
            'replacement unchecks an attestation the operator had just given — '
            'silently, because the box only redraws as unticked.',
      );
    });

    testWidgets('a SHARED vision attestation survives a 409 on a save that created the '
        'extraction key — the retry reuses it and keeps the statement', (tester) async {
      await setupContainer(
        // The stored extraction pair sits on OVHcloud; the save moves it to
        // OpenAI, which also serves a page-image catalog.
        discoveryValue: Right([
          _config(provider: LlmProvider.ovhcloud, vaultKeyId: 'vk-ovh'),
        ]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('ovhcloud', LlmProvider.ovhcloud),
        ]),
      );
      // The replacement extraction credential lands on its own vault id, and
      // the PATCH loses the version race.
      repo.settingsVaultKeyIdScript = ['vk-openai'];
      repo.updateResult = const Left(
        ProblemError(code: 'ai-config.version-mismatch', status: 409),
      );
      await pumpScreen(tester, height: 3400);

      // Move the extraction pair AND point the vision slot at the same key.
      await tester.tap(find.byKey(const Key('ai-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-assistant-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('gpt-5.6-luna').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-config-replacement-api-key-field')),
        'sk-openai',
      );
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('openai').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-zdr-attested-toggle')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();

      // The retained extraction credential IS the account the shared statement
      // describes, so the untouched draft is rebound to its vault id (issue
      // #1014 review) — otherwise the retry, which reuses the retained key,
      // would reject the unsaved marker and send `false`.
      final drafts = container.read(aiConfigDraftsProvider);
      expect(
        drafts.visionZdrCredential,
        AiConfigAccount.retained(
          provider: LlmProvider.openai,
          vaultKeyId: 'vk-openai',
        ),
      );
      expect(drafts.visionZdrAttested, isTrue);

      repo.updateResult = null;
      // The stored configuration is still OVHcloud's — only its version moved,
      // so the edited form keeps asking for the replacement extraction key.
      discovery.value = Right([
        _config(
          version: 4,
          provider: LlmProvider.ovhcloud,
          vaultKeyId: 'vk-ovh',
        ),
      ]);
      container.invalidate(aiConfigDiscoveryProvider);
      await tester.pumpAndSettle();
      await _enterPrompt(tester, 'ai-edit-script-prompt', 'retry edit');
      final dispatched = repo.updateCalls;
      await tester.tap(find.byKey(const Key('ai-config-edit-save')));
      await tester.pumpAndSettle();
      expect(repo.updateCalls, dispatched + 1);
      expect(repo.lastUpdateRequest!.visionVaultKeyId, 'vk-openai');
      expect(repo.lastUpdateRequest!.visionZdrAttested, isTrue);
    });

    testWidgets(
      'a Clean up NEVER deletes a page-image credential another ACTIVE '
      'configuration still references (issue #1014 review, finding 4741075053)',
      (tester) async {
        await setupContainer(
          providersValue: visionProviders(),
          discoveryValue: const Right(<AiConfigView>[]),
        );
        repo.createResult = const Left(
          ProblemError(code: 'transport.connectionTimeout'),
        );
        repo.listResult = const Left(
          ProblemError(code: 'server.down', status: 500),
        );
        repo.settingsIdScript = ['settings-extraction', 'settings-vision'];
        // DISTINCT vault keys for the two credentials (issue #1014 review,
        // finding 10.1): the reference check is symmetric now, so one key for both
        // would make "references the page-image credential" and "references the
        // extraction credential" indistinguishable.
        repo.settingsVaultKeyIdScript = ['vk-extraction', 'vk-vision'];
        await pumpScreen(tester, height: 3400);
        await pickProviderAndModel(tester);
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-9',
        );
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction',
        );
        await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();
        final recorded = _onlyUnresolved(container)!;
        expect(recorded.visionSettingsId, 'settings-vision');

        // ANOTHER active configuration bills the very credential this create left
        // behind. Destroying it would break a working configuration — the one
        // outcome the app could never undo.
        repo.listResult = Right([
          _config(
            provider: LlmProvider.openai,
            visionProvider: LlmProvider.ovhcloud,
            visionVaultKeyId: recorded.visionVaultKeyId,
          ),
        ]);
        repo.destroyedIds.clear();
        await tester.tap(find.byKey(const Key('ai-config-unresolved-cleanup')));
        await tester.pumpAndSettle();

        expect(
          repo.destroyedIds,
          ['settings-extraction'],
          reason:
              'The extraction credential is this create\'s alone; the page-image '
              'one is in use elsewhere and must survive.',
        );
        // The record — the only handle on the credential — stays.
        expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
      },
    );

    testWidgets(
      'a Clean up does NOT delete the page-image credential when the '
      'reference check cannot be READ (issue #1014 review, finding 4741075053)',
      (tester) async {
        await setupContainer(
          providersValue: visionProviders(),
          discoveryValue: const Right(<AiConfigView>[]),
        );
        repo.createResult = const Left(
          ProblemError(code: 'transport.connectionTimeout'),
        );
        repo.listResult = const Left(
          ProblemError(code: 'server.down', status: 500),
        );
        repo.settingsIdScript = ['settings-extraction', 'settings-vision'];
        await pumpScreen(tester, height: 3400);
        await pickProviderAndModel(tester);
        await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('ovhcloud').last);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
        await tester.pumpAndSettle();
        await tester.tap(find.text('qwen3-vl-8b').last);
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('ai-vision-api-key-field')),
          'sk-vision-9',
        );
        await tester.enterText(
          find.byKey(const Key('ai-api-key-field')),
          'sk-extraction',
        );
        await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('ai-config-create')));
        await tester.pumpAndSettle();

        // The list read keeps failing. "I could not read it" is not "nothing
        // references it": keeping a credential wastes a vault entry, deleting a
        // referenced one breaks a live configuration. The check is SYMMETRIC
        // (issue #1014 review, finding 10.1), so an unreadable list now protects
        // the EXTRACTION credential as well — nothing is deleted at all.
        repo.listResult = const Left(
          ProblemError(code: 'server.down', status: 500),
        );
        repo.destroyedIds.clear();
        await tester.tap(find.byKey(const Key('ai-config-unresolved-cleanup')));
        await tester.pumpAndSettle();

        expect(repo.destroyedIds, isEmpty);
        expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
      },
    );

    testWidgets('a vision DELETE that exhausts its retries KEEPS the unresolved card, '
        'so the cleanup can be retried', (tester) async {
      await setupContainer(
        providersValue: visionProviders(),
        discoveryValue: const Right(<AiConfigView>[]),
      );
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      // The reconciliation cannot read the list → state unknown.
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      // DISTINCT settings aggregates (issue #1014 review): with one id for both
      // credentials, no assertion could tell which one a DELETE targeted.
      repo.settingsIdScript = ['settings-extraction', 'settings-vision'];
      await pumpScreen(tester, height: 3400);
      await pickProviderAndModel(tester);
      await tester.tap(find.byKey(const Key('ai-vision-provider-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ovhcloud').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-vision-model-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('qwen3-vl-8b').last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('ai-vision-api-key-field')),
        'sk-vision-9',
      );
      await tester.enterText(
        find.byKey(const Key('ai-api-key-field')),
        'sk-extraction',
      );
      await tester.ensureVisible(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ai-config-create')));
      await tester.pumpAndSettle();
      final recorded = _onlyUnresolved(container)!;
      expect(recorded.settingsId, 'settings-extraction');
      expect(recorded.visionSettingsId, 'settings-vision');

      // A Clean up asks the server what still references the page-image
      // credential before deleting it (finding 4741075053), so this test has to
      // answer that read — with a list that references nothing, which is the
      // case this test is about.
      repo.listResult = const Right(<AiConfigView>[]);
      // The EXTRACTION DELETE succeeds, the page-image one exhausts its
      // bounded retries.
      repo.destroyScript = [
        const Right(2),
        ...List<Result<int>>.generate(
          kMaxRollbackAttempts,
          (_) => const Left(ProblemError(code: 'transport.unavailable')),
        ),
      ];
      await tester.tap(find.byKey(const Key('ai-config-unresolved-cleanup')));
      await tester.pumpAndSettle();
      expect(repo.destroyedIds.first, 'settings-extraction');
      expect(repo.destroyedIds.last, 'settings-vision');

      // The card — and with it the action — SURVIVES the failure (issue #1014
      // review): clearing it up front left the surviving credential with no
      // in-app way to destroy it.
      expect(find.byKey(const Key('ai-config-unresolved')), findsOneWidget);
      expect(
        find.byKey(const Key('ai-config-unresolved-cleanup')),
        findsOneWidget,
      );
      expect(
        container.read(aiConfigControllerProvider).commandError?.code,
        'ai_config.orphaned_credential',
      );

      // The retry re-targets both credentials: the extraction one is already
      // gone, so its DELETE answers a REAL 404 — a completed rollback, not a
      // failure — and only the surviving page-image credential still has to go.
      repo.destroyedIds.clear();
      repo.destroyScript = [
        const Left(ProblemError(code: 'settings.not-found', status: 404)),
        const Right(3),
      ];
      await tester.tap(find.byKey(const Key('ai-config-unresolved-cleanup')));
      await tester.pumpAndSettle();
      expect(repo.destroyedIds, ['settings-extraction', 'settings-vision']);
      expect(repo.destroyCalls, kMaxRollbackAttempts + 1 + 2);
      expect(find.byKey(const Key('ai-config-unresolved')), findsNothing);
    });
  });

  // Issue #1014 review: the two recovery actions of the unresolved state must not
  // race each other, and the vision attestation of a save must not be clobbered by
  // the fail-closed reset of an OLDER dispatch. Both are controller-level contracts
  // (no widget needed), so they are tested through the container directly.
  group('unresolved recovery + vision attestation concurrency (issue #1014 review)', () {
    AiConfigUnresolved unresolvedRecord() => AiConfigUnresolved(
      settingsId: 'settings-1',
      settingsVersion: 1,
      vaultKeyId: 'vk-1',
      providerKey: 'openai',
      assistantModelId: 'gpt-5.6-luna',
      imageModelId: null,
      scriptPrompt: '',
      schedulePrompt: '',
      zdrAttested: false,
      zdrGeneration: 0,
      error: const ProblemError(code: 'transport.connectionTimeout'),
      accountSub: 'dev-user',
      apiBase: devAuthConfig.apiBase,
    );

    test('the unresolved record survives a PENDING Re-check and is retired only by '
        'a resolved outcome', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) => _storeRecord(d, unresolvedRecord()));
      final controller = container.read(aiConfigControllerProvider.notifier);

      // The reconciliation is held at its list read, and cannot decide.
      final released = Completer<void>();
      repo.listGate = released.future;
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      final pending = controller.recheckUnresolved();

      // The record is STILL there while the read is in flight (issue #1014
      // review): it is the only handle on the credentials, so an early clear
      // would lose it whenever the controller was disposed mid-read.
      expect(_onlyUnresolvedState(drafts), isNotNull);

      released.complete();
      await pending;
      // Inconclusive → kept.
      expect(_onlyUnresolvedState(drafts), isNotNull);

      // A resolved outcome retires it.
      repo.listGate = null;
      repo.listResult = Right([_config()]);
      await controller.recheckUnresolved();
      expect(_onlyUnresolvedState(drafts), isNull);
    });

    test('the reconciliation reads through the DISPATCH transport, so a backend '
        'switch during the POST cannot turn a commit into "not committed"', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      // The dispatch went to backend A, which holds the committed config; a
      // switch to B during the POST must not redirect the read (nor a DELETE).
      repo.listResult = Right([_config()]);
      final released = Completer<void>();
      repo.listGate = released.future;
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
      });
      await container.read(aiProvidersProvider.future);
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);
      final creating = controller.create(secret: 'sk-extraction');
      await pumpEventQueue();
      expect(
        repo.listCalls,
        greaterThan(0),
        reason: 'the reconciliation started',
      );

      container
          .read(runtimeApiBaseProvider.notifier)
          .set('http://10.0.2.2:9999');
      released.complete();
      await creating;
      await pumpEventQueue();

      // The committed config was found, so nothing was rolled back and no card
      // was left behind (issue #1014 review).
      expect(repo.destroyCalls, 0);
      expect(drafts.state.unresolvedRecords, isEmpty);
    });

    test('the unknown-create record is written FIRST — a disposal during the '
        'credential RETENTION cannot lose it', () async {
      await setupContainer(
        discoveryValue: const Right(<AiConfigView>[]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('ovhcloud', LlmProvider.ovhcloud),
        ]),
      );
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      final released = Completer<void>();
      repo.listGate = released.future;
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
        d.selectedVisionProviderKey = 'ovhcloud';
        d.visionProviderTouched = true;
        d.selectedVisionModelId = 'qwen3-vl-8b';
        d.visionModelTouched = true;
      });
      await container.read(aiProvidersProvider.future);
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      final controller = container.read(aiConfigControllerProvider.notifier);
      // This dispatch also creates a PAGE-IMAGE credential, so the unknown
      // branch has a ref-reading retention to perform — the work that used to
      // run BEFORE the record was written.
      final creating = controller.create(
        secret: 'sk-extraction',
        visionSecret: 'sk-vision',
      );
      await pumpEventQueue();
      expect(
        repo.listCalls,
        greaterThan(0),
        reason: 'the reconciliation started',
      );

      // The screen is left: the controller dies before the retention can run.
      subscription.close();
      await pumpEventQueue();
      released.complete();
      await creating;
      await pumpEventQueue();

      final recorded = _onlyUnresolvedState(drafts);
      expect(recorded, isNotNull);
      expect(recorded!.visionSettingsId, isNotNull);
      expect(recorded.accountSub, 'dev-user');
    });

    test('the unknown-create record is written even when the controller is REBUILT '
        'while the reconciliation waits', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      final released = Completer<void>();
      repo.listGate = released.future;
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
      });
      await container.read(aiProvidersProvider.future);
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      final controller = container.read(aiConfigControllerProvider.notifier);
      final creating = controller.create(secret: 'sk-extraction');
      await pumpEventQueue();
      expect(
        repo.listCalls,
        greaterThan(0),
        reason: 'the reconciliation started',
      );

      // The screen is left while the create waits: the auto-dispose controller
      // loses its last listener and is DISPOSED, so the instance that dispatched
      // the create has no `Ref` any more when the read answers (issue #1014
      // review). The record must still be written — the credentials sit in the
      // store, and it is the only handle on them.
      subscription.close();
      await pumpEventQueue();
      released.complete();
      await creating;
      await pumpEventQueue();

      // The record landed through the KEEP-ALIVE draft store, with its dispatch
      // scope, and a re-opened screen renders it.
      final recorded = _onlyUnresolvedState(drafts);
      expect(recorded, isNotNull);
      expect(recorded!.accountSub, 'dev-user');
      expect(recorded.apiBase, devAuthConfig.apiBase);
      final reopened = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(reopened.close);
      expect(
        container.read(aiConfigControllerProvider).unresolved,
        isNotNull,
        reason: 'a re-opened screen renders the recovery handle',
      );
    });

    test('the unresolved record keeps the backend scope of its DISPATCH even when '
        'the runtime base changes while the create waits', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      final released = Completer<void>();
      repo.listGate = released.future;
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
      });
      await container.read(aiProvidersProvider.future);
      // The controller is auto-dispose: without a listener it is disposed after
      // the read, and the create's own `ref.mounted` guard would bail — a
      // widget-screen test always has one, so this mirrors that.
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);
      final creating = controller.create(secret: 'sk-extraction');
      // Let the create reach its gated reconciliation, so the scope has been
      // captured before the base moves (deterministic: no wall clock).
      await pumpEventQueue();
      expect(
        repo.listCalls,
        greaterThan(0),
        reason: 'the reconciliation started',
      );

      // The operator switches the runtime backend while the create waits.
      container
          .read(runtimeApiBaseProvider.notifier)
          .set('https://another-backend.example');
      released.complete();
      await creating;
      // `create` fires the reconciliation without awaiting it, so drain the
      // event loop deterministically (no wall-clock wait) until the record lands.
      await pumpEventQueue();

      // The record describes the backend the create RAN against, so it is
      // hidden on the new base …
      expect(_onlyUnresolvedState(drafts)!.apiBase, devAuthConfig.apiBase);
      expect(container.read(aiConfigControllerProvider).unresolved, isNull);

      // … and comes back when the original base is restored.
      container.read(runtimeApiBaseProvider.notifier).set(null);
      expect(container.read(aiConfigControllerProvider).unresolved, isNotNull);
    });

    test('a Re-check is a NO-OP while a Clean up is deleting the same credentials', () async {
      await setupContainer();
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) => _storeRecord(d, unresolvedRecord()));
      final controller = container.read(aiConfigControllerProvider.notifier);
      expect(container.read(aiConfigControllerProvider).unresolved, isNotNull);

      // The Clean up is held in flight at its DELETE.
      final released = Completer<void>();
      repo.destroyGate = released.future;
      final cleanup = controller.cleanupUnresolved();
      // The Clean up itself reads the read model ONCE (the symmetric reference
      // check, issue #1014 review, finding 10.1) before its first DELETE, so the
      // assertion is scoped to the stage it describes: what must not move is the
      // count AFTER the clean-up started, not the row's total.
      final listReadsByCleanup = repo.listCalls;
      // A Re-check now would re-read exactly what is being deleted — and its
      // "unknown" answer would write the record back after the credentials are
      // gone (issue #1014 review).
      await controller.recheckUnresolved();
      expect(_onlyUnresolvedState(drafts), isNotNull);
      expect(
        repo.listCalls,
        listReadsByCleanup,
        reason: 'the refused Re-check reads nothing',
      );

      released.complete();
      await cleanup;
      expect(_onlyUnresolvedState(drafts), isNull);
    });

    test('an unresolved create on ANOTHER backend keeps its record — switching back '
        'restores its recovery actions', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      // One handle from backend A …
      drafts.mutate((d) => _storeRecord(d, unresolvedRecord()));
      expect(drafts.state.unresolvedRecords, hasLength(1));

      // … and a second one recorded on backend B (issue #1014 review): the
      // store is keyed by scope, so neither replaces the other.
      container
          .read(runtimeApiBaseProvider.notifier)
          .set('https://another-backend.example');
      await pumpEventQueue();
      drafts.mutate(
        (d) => _storeRecord(
          d,
          AiConfigUnresolved(
            settingsId: 'settings-2',
            settingsVersion: 1,
            vaultKeyId: 'vk-2',
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            scriptPrompt: '',
            schedulePrompt: '',
            zdrAttested: false,
            zdrGeneration: 0,
            error: const ProblemError(code: 'transport.connectionTimeout'),
            accountSub: 'dev-user',
            apiBase: 'https://another-backend.example',
          ),
        ),
      );
      expect(drafts.state.unresolvedRecords, hasLength(2));

      // Hiding one must never delete the other: A's card is gone on B and back
      // on A, and B's is gone on A.
      expect(
        container.read(aiConfigControllerProvider).unresolved?.settingsId,
        'settings-2',
      );
      container.read(runtimeApiBaseProvider.notifier).set(null);
      await pumpEventQueue();
      expect(
        container.read(aiConfigControllerProvider).unresolved?.settingsId,
        'settings-1',
      );
      expect(drafts.state.unresolvedRecords, hasLength(2));
    });

    test('the recovery guards survive the controller: a REOPENED screen cannot Clean '
        'up while the previous instance is still re-checking', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) => _storeRecord(d, unresolvedRecord()));
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      final released = Completer<void>();
      repo.listGate = released.future;

      // Instance A starts the Re-check …
      final first = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      final controllerA = container.read(aiConfigControllerProvider.notifier);
      final pending = controllerA.recheckUnresolved();
      await pumpEventQueue();
      expect(repo.listCalls, greaterThan(0));

      // … the operator leaves the screen, which disposes it, and comes back: a
      // NEW controller instance (issue #1014 review). The in-flight marker must
      // still block the Clean up, or the two would fight over the same
      // credentials.
      first.close();
      await pumpEventQueue();
      final second = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(second.close);
      final controllerB = container.read(aiConfigControllerProvider.notifier);
      await controllerB.cleanupUnresolved();
      expect(repo.destroyCalls, 0, reason: 'the reopened screen is blocked');

      released.complete();
      await pending;
      expect(drafts.state.unresolvedRecords, isNotEmpty);
    });

    test('a Clean up is a NO-OP while a Re-check is reading the same credentials', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) => _storeRecord(d, unresolvedRecord()));
      // A screen always subscribes to this auto-dispose controller, so the test
      // does too — otherwise its Ref dies at the first await.
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      final released = Completer<void>();
      repo.listGate = released.future;
      final pending = controller.recheckUnresolved();
      await pumpEventQueue();
      expect(repo.listCalls, greaterThan(0), reason: 'the re-check is reading');

      // Deleting those aggregates underneath the running Re-check would make its
      // answer describe credentials this action already destroyed (issue #1014
      // review).
      await controller.cleanupUnresolved();
      expect(
        repo.destroyCalls,
        0,
        reason: 'the refused Clean up deletes nothing',
      );
      expect(_onlyUnresolvedState(drafts), isNotNull);

      released.complete();
      await pending;
    });

    test('a non-commit whose rollback FAILED keeps the recovery record, so the '
        'orphaned credential stays destroyable', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate(
        (d) => _storeRecord(
          d,
          AiConfigUnresolved(
            settingsId: 'settings-1',
            settingsVersion: 1,
            vaultKeyId: 'vk-1',
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            scriptPrompt: '',
            schedulePrompt: '',
            zdrAttested: false,
            zdrGeneration: 0,
            error: const ProblemError(code: 'transport.connectionTimeout'),
            accountSub: 'dev-user',
            apiBase: devAuthConfig.apiBase,
            // The page-image credential this dispatch created — the one whose
            // DELETE is about to fail.
            visionProviderKey: 'ovhcloud',
            visionSettingsId: 'settings-vision',
            visionSettingsVersion: 1,
            visionVaultKeyId: 'vk-vision',
          ),
        ),
      );
      // The controller is auto-dispose: a screen always subscribes, so the test
      // does too (the rollback reports through `state`).
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);
      // The list no longer holds the config → definitively NOT committed …
      repo.listResult = const Right(<AiConfigView>[]);
      // … and the page-image DELETE exhausts its bounded retries.
      repo.destroyScript = [
        const Right(2),
        ...List<Result<int>>.generate(
          kMaxRollbackAttempts,
          (_) => const Left(ProblemError(code: 'transport.unavailable')),
        ),
      ];

      await controller.recheckUnresolved();

      // The record survives, and it carries the failure that has to be acted on:
      // it is the only surface that can still destroy the credential whose
      // DELETE failed (issue #1014 review). The command banner is transient by
      // design — the rebuild that renders the record replaces the built state.
      final kept = _onlyUnresolvedState(drafts);
      expect(kept, isNotNull);
      expect(kept!.error.code, 'ai_config.orphaned_credential');
      expect(container.read(aiConfigControllerProvider).unresolved, isNotNull);
    });

    test('two ambiguous creates in ONE scope keep BOTH handles — the later write '
        'does not hide the earlier one', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      // Both creates time out and the reconciliation cannot decide.
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      repo.settingsIdScript = [
        'settings-a',
        'settings-b',
        'settings-a',
        'settings-b',
      ];
      repo.settingsVaultKeyIdScript = ['vk-a', 'vk-b', 'vk-a', 'vk-b'];
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
      });
      await container.read(aiProvidersProvider.future);
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);

      // Two create attempts in the same scope (the first-run form stays usable
      // after a timeout) …
      await controller.create(secret: 'sk-first');
      await pumpEventQueue();
      await controller.create(secret: 'sk-second');
      await pumpEventQueue();

      // … each keeps its own handle (issue #1014 review): a scope-only key let
      // the second write replace the first, leaving those credentials
      // unreachable.
      expect(drafts.state.unresolvedRecords, hasLength(2));
      // The OLDEST renders first, and cleaning it up reveals the next.
      expect(
        container.read(aiConfigControllerProvider).unresolved?.settingsId,
        'settings-a',
      );
      // The read model answers again and holds no configuration — the creates
      // really did not commit. An UNREADABLE list would keep both the
      // credentials and the record (issue #1014 review, finding 10.1: the check
      // is symmetric and fail-closed).
      repo.listResult = const Right(<AiConfigView>[]);
      await controller.cleanupUnresolved();
      expect(drafts.state.unresolvedRecords, hasLength(1));
      expect(
        container.read(aiConfigControllerProvider).unresolved?.settingsId,
        'settings-b',
      );
    });

    test('an ambiguous create RECORDS the decision credential it created, so a '
        'non-commit Re-check can roll it back', () async {
      await setupContainer(
        discoveryValue: const Right(<AiConfigView>[]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider(
            'neuralwatt',
            LlmProvider.neuralwatt,
            decisionCapable: true,
          ),
        ]),
      );
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      // The reconciliation cannot decide → the record is written.
      repo.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      repo.settingsIdScript = ['settings-extraction', 'settings-decision'];
      repo.settingsVaultKeyIdScript = ['vk-1', 'vk-decision'];
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
        d.selectedDecisionProviderKey = 'neuralwatt';
        d.decisionProviderTouched = true;
        d.selectedDecisionModelId = 'clef-flash';
        d.decisionModelTouched = true;
      });
      await container.read(aiProvidersProvider.future);
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);

      await controller.create(
        secret: 'sk-extraction',
        decisionSecret: 'sk-decision',
      );
      await pumpEventQueue();

      // All FOUR decision fields are recorded (issue #1014 review): without the
      // vault key id the Re-check passes a null hand-off and skips the DELETE.
      final recorded = _onlyUnresolvedState(drafts)!;
      expect(recorded.decisionProviderKey, 'neuralwatt');
      expect(recorded.decisionSettingsId, 'settings-decision');
      expect(recorded.decisionSettingsVersion, 1);
      expect(recorded.decisionVaultKeyId, 'vk-decision');

      // A proven non-commit destroys it.
      repo.listResult = const Right(<AiConfigView>[]);
      await controller.recheckUnresolved();
      expect(repo.destroyedIds, contains('settings-decision'));
    });

    test('a Re-check on a COMMITTED create re-remembers the decision credential with '
        'its REAL vault id — never an empty one', () async {
      await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate(
        (d) => _storeRecord(
          d,
          AiConfigUnresolved(
            settingsId: 'settings-1',
            settingsVersion: 1,
            vaultKeyId: 'vk-1',
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            scriptPrompt: '',
            schedulePrompt: '',
            zdrAttested: false,
            zdrGeneration: 0,
            error: const ProblemError(code: 'transport.connectionTimeout'),
            accountSub: 'dev-user',
            apiBase: devAuthConfig.apiBase,
            decisionProviderKey: 'neuralwatt',
            decisionSettingsId: 'settings-decision',
            decisionSettingsVersion: 1,
            // The id the server issued (issue #1014 review): an empty one would
            // overwrite the retained reference with a value that does not exist.
            decisionVaultKeyId: 'vk-decision',
          ),
        ),
      );
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      // The reconciliation finds the committed config.
      repo.listResult = Right([_config(vaultKeyId: 'vk-1')]);
      final controller = container.read(aiConfigControllerProvider.notifier);

      await controller.recheckUnresolved();

      final handoff = await container.read(aiImportHandoffProvider.future);
      expect(
        handoff.decisionCredentialFor('neuralwatt')?.vaultKeyId,
        'vk-decision',
      );
    });

    test(
      'Clean up also destroys the DECISION credential the dispatch created',
      () async {
        await setupContainer(discoveryValue: const Right(<AiConfigView>[]));
        final drafts = container.read(aiConfigDraftsProvider.notifier);
        drafts.mutate(
          (d) => _storeRecord(
            d,
            AiConfigUnresolved(
              settingsId: 'settings-1',
              settingsVersion: 1,
              vaultKeyId: 'vk-1',
              providerKey: 'openai',
              assistantModelId: 'gpt-5.6-luna',
              imageModelId: null,
              scriptPrompt: '',
              schedulePrompt: '',
              zdrAttested: false,
              zdrGeneration: 0,
              error: const ProblemError(code: 'transport.connectionTimeout'),
              accountSub: 'dev-user',
              apiBase: devAuthConfig.apiBase,
              // The separate decision credential this dispatch created (issue
              // #1014 review): without it in the record, Clean up skips its DELETE
              // and the key stays in the vault forever.
              decisionProviderKey: 'neuralwatt',
              decisionSettingsId: 'settings-decision',
              decisionSettingsVersion: 1,
            ),
          ),
        );
        final subscription = container.listen(
          aiConfigControllerProvider,
          (_, _) {},
          fireImmediately: true,
        );
        addTearDown(subscription.close);
        final controller = container.read(aiConfigControllerProvider.notifier);

        await controller.cleanupUnresolved();

        expect(repo.destroyedIds, [
          'settings-1',
          'settings-decision',
        ], reason: 'the extraction and the decision credential, nothing else');
        expect(drafts.state.unresolvedRecords, isEmpty);
      },
    );

    test('the FIRST reconciliation writes a record when its rollback fails — the '
        'orphaned credential needs a Clean up action', () async {
      await setupContainer(
        discoveryValue: const Right(<AiConfigView>[]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('ovhcloud', LlmProvider.ovhcloud),
        ]),
      );
      repo.createResult = const Left(
        ProblemError(code: 'transport.connectionTimeout'),
      );
      // The reconciliation proves a NON-commit …
      repo.listResult = const Right(<AiConfigView>[]);
      // … and the page-image DELETE exhausts its bounded retries.
      repo.destroyScript = [
        const Right(2),
        ...List<Result<int>>.generate(
          kMaxRollbackAttempts,
          (_) => const Left(ProblemError(code: 'transport.unavailable')),
        ),
      ];
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedProviderKey = 'openai';
        d.assistantModelTouched = true;
        d.selectedAssistantModelId = 'gpt-5.6-luna';
        d.selectedVisionProviderKey = 'ovhcloud';
        d.visionProviderTouched = true;
        d.selectedVisionModelId = 'qwen3-vl-8b';
        d.visionModelTouched = true;
      });
      await container.read(aiProvidersProvider.future);
      final subscription = container.listen(
        aiConfigControllerProvider,
        (_, _) {},
        fireImmediately: true,
      );
      addTearDown(subscription.close);
      final controller = container.read(aiConfigControllerProvider.notifier);
      // The page-image credential is submitted by this dispatch, so the failing
      // DELETE is the vision one.
      repo.settingsIdScript = ['settings-extraction', 'settings-vision'];
      repo.settingsVaultKeyIdScript = ['vk-1', 'vk-vision'];

      final res = await controller.create(
        secret: 'sk-extraction',
        visionSecret: 'sk-vision',
      );
      await pumpEventQueue();
      // ignore: avoid_print
      print(
        'DEBUG res=${res.getLeft().toNullable()?.code} destroy=${repo.destroyCalls} destroyed=${repo.destroyedIds} submit=${repo.submitCalls} recs=${drafts.state.unresolvedRecords.length}',
      );

      // Only `ConfigUnknown` used to create a record, so a proven non-commit
      // with a surviving credential left the operator with an error and no
      // action (issue #1014 review).
      final recorded = _onlyUnresolvedState(drafts);
      expect(recorded, isNotNull);
      expect(recorded!.visionSettingsId, 'settings-vision');
      expect(recorded.error.code, 'ai_config.orphaned_credential');
    });

    test('the fail-closed vision reset never overwrites a NEWER attestation the '
        'operator made while the save was in flight', () async {
      await setupContainer(
        discoveryValue: Right([_config()]),
        providersValue: Right([
          _provider('openai', LlmProvider.openai),
          _provider('ovhcloud', LlmProvider.ovhcloud),
        ]),
      );
      // The SAME provider in both slots, so the toggle genuinely re-points the
      // billed account: extraction `vk-1`, remembered vision `vk-vision-rem`
      // (issue #1014 review).
      await container
          .read(aiImportHandoffStoreProvider)
          .rememberVisionCredential(
            'dev-user',
            'openai',
            const ProviderCredentialReference(
              settingsId: 'settings-remembered',
              settingsVersion: 1,
              vaultKeyId: 'vk-vision-rem',
            ),
          );
      container.invalidate(aiImportHandoffProvider);
      await container.read(aiImportHandoffProvider.future);
      await container.read(aiProvidersProvider.future);
      await container.read(aiConfigDiscoveryProvider.future);
      final drafts = container.read(aiConfigDraftsProvider.notifier);
      drafts.mutate((d) {
        d.selectedVisionProviderKey = 'openai';
        d.visionProviderTouched = true;
        d.selectedVisionModelId = 'qwen3-vl-8b';
        d.visionModelTouched = true;
      });
      // Sharing OFF: the page images are billed to the remembered vision
      // credential while the form selects the extraction provider.
      container
          .read(aiConfigControllerProvider.notifier)
          .setUseSameVisionKey(false);
      // … while the DISPATCHED statement was given for a typed key, so the
      // resolver has to reject it.
      drafts.mutate((d) {
        d.visionZdrAttested = true;
        d.visionZdrCredential = AiConfigAccount.typed(
          provider: LlmProvider.openai,
          source: AiConfigAccountSource.typedVision,
        );
      });

      final pending = container
          .read(aiConfigControllerProvider.notifier)
          .edit(
            providerKey: 'openai',
            assistantModelId: 'gpt-5.6-luna',
            imageModelId: null,
            costDisplayPreference: CostDisplayPreference.token,
            reasoningEffort: ReasoningEffortChoice.auto,
            scriptPrompt: '',
            schedulePrompt: '',
            decisionProviderKey: null,
            decisionModelId: null,
            visionProviderKey: 'openai',
            visionModelId: 'qwen3-vl-8b',
            useSameVisionKey: false,
            visionZdrAttested: true,
            visionZdrAttestedCredential: AiConfigAccount.typed(
              provider: LlmProvider.openai,
              source: AiConfigAccountSource.typedVision,
            ),
          );
      // The dispatch is suspended at the hand-off read, so the operator can
      // still re-point the slot: enabling same-key reuse changes WHICH ACCOUNT
      // pays for the page images without editing the attestation value (issue
      // #1014 review) — the older settlement must neither retire nor rewrite
      // the draft.
      container
          .read(aiConfigControllerProvider.notifier)
          .setUseSameVisionKey(true);
      final res = await pending;
      expect(res.isRight(), isTrue);
      // The save still fails the statement closed, and it bills the account the
      // DISPATCHED selection named — the remembered vision credential, not the
      // extraction key the toggle switched to mid-flight.
      expect(repo.lastUpdateRequest!.visionZdrAttested, isFalse);
      expect(repo.lastUpdateRequest!.visionVaultKeyId, 'vk-vision-rem');
      // … and the OPERATOR'S newer draft survives the older reset.
      final after = container.read(aiConfigDraftsProvider);
      expect(after.visionZdrAttested, isTrue);
      expect(
        after.visionZdrCredential,
        AiConfigAccount.typed(
          provider: LlmProvider.openai,
          source: AiConfigAccountSource.typedVision,
        ),
      );
      // The toggle now bills the EXTRACTION account: a statement given from here
      // on describes `openai|vk-1` (proven through the draft-time capture, which
      // is the same rule `build` applies).
      container
          .read(aiConfigControllerProvider.notifier)
          .setVisionZdrAttested(true);
      expect(
        container.read(aiConfigDraftsProvider).visionZdrCredential,
        AiConfigAccount.retained(
          provider: LlmProvider.openai,
          vaultKeyId: 'vk-1',
        ),
      );
    });
  });

  group('aiConfigErrorCopy covers every ai-config.* wire code', () {
    /// The codes `backend/crates/core/src/error_registry.rs` can put on a
    /// response (`grep 'code: "ai-config.'`). The client cannot read the Rust
    /// registry, so this list IS the contract: a new backend code needs an arm
    /// in `aiConfigErrorCopy` AND a line here.
    const serverCodes = <String>[
      'ai-config.already-revoked',
      'ai-config.decision-incomplete',
      'ai-config.decision-model-empty',
      'ai-config.decision-model-unknown',
      'ai-config.decision-provider-unsupported',
      'ai-config.decision-vault-key-empty',
      'ai-config.empty-model',
      'ai-config.empty-prompt',
      'ai-config.empty-provider',
      'ai-config.empty-vault-key',
      'ai-config.forbidden',
      'ai-config.not-found',
      'ai-config.provider-mismatch',
      'ai-config.reasoning-effort-unsupported',
      'ai-config.vault-key-forbidden',
      'ai-config.version-mismatch',
      // The vision slot's six 422 arms (issue #1013/#1014).
      'ai-config.vision-incomplete',
      'ai-config.vision-model-empty',
      'ai-config.vision-model-unknown',
      'ai-config.vision-provider-unsupported',
      'ai-config.vision-vault-key-empty',
      'ai-config.vision-vault-key-mismatch',
    ];

    // Both delivery locales: a copy arm that exists only in English still
    // renders the generic German text on the user's phone.
    for (final locale in <AppLocalizations>[
      AppLocalizationsEn(),
      AppLocalizationsDe(),
    ]) {
      test('${locale.localeName}: no code falls back to the generic text', () {
        for (final code in serverCodes) {
          expect(
            aiConfigErrorCopy(locale, ProblemError(code: code)),
            isNot(locale.aiConfigErrorGeneric(code)),
            reason:
                '$code has no arm in aiConfigErrorCopy — it renders as '
                '"${locale.aiConfigErrorGeneric(code)}", which names no fix',
          );
        }
      });

      test(
        '${locale.localeName}: every explanation is prose, not the code',
        () {
          for (final code in serverCodes) {
            expect(
              aiConfigErrorCopy(locale, ProblemError(code: code)),
              isNot(contains(code)),
              reason: '$code must be explained, not echoed',
            );
          }
        },
      );
    }

    test('the decision-model rejection names the fix — the exact 422 a stale '
        'decision pick produces', () {
      final l10n = AppLocalizationsEn();
      expect(
        aiConfigErrorCopy(
          l10n,
          const ProblemError(
            code: 'ai-config.decision-model-unknown',
            status: 422,
          ),
        ),
        l10n.aiConfigErrorDecisionModelUnknown,
      );
      // The sentence has to carry the action, not just the failure.
      expect(
        l10n.aiConfigErrorDecisionModelUnknown,
        contains('decision model'),
      );
      expect(
        AppLocalizationsDe().aiConfigErrorDecisionModelUnknown,
        contains('Decision-Modell'),
      );
    });

    test('a code the server adds LATER still renders something — the fallback '
        'stays a safety net, never the plan', () {
      final l10n = AppLocalizationsEn();
      expect(
        aiConfigErrorCopy(
          l10n,
          const ProblemError(code: 'ai-config.brand-new'),
        ),
        l10n.aiConfigErrorGeneric('ai-config.brand-new'),
      );
    });
  });

  group('AiConfigScreen goldens (2.2): {light,dark}×{android,macos}', () {
    // German TEMPLATE locale (AGENTS.md §9): the delivery language, whose
    // labels are the longest ones the layout has to survive. The `pumpScreen`
    // default installs no delegate and would silently render English — a
    // capture that proves nothing about the strings the app actually ships.
    Future<void> pumpGolden(
      WidgetTester tester, {
      required String golden,
      required ThemeMode mode,
      required TargetPlatform platform,
    }) async {
      try {
        debugDefaultTargetPlatformOverride = platform;
        await pumpScreen(
          tester,
          mode: mode,
          platform: platform,
          locale: const Locale('de'),
        );
        await expectLater(
          find.byType(AiConfigScreen),
          matchesGoldenFile('goldens/$golden'),
        );
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    }

    testWidgets('first-run golden light android', (tester) async {
      await setupContainer();
      await pumpGolden(
        tester,
        golden: 'ai_config_first_run_light_android.png',
        mode: ThemeMode.light,
        platform: TargetPlatform.android,
      );
    });

    testWidgets('first-run golden dark android', (tester) async {
      await setupContainer();
      await pumpGolden(
        tester,
        golden: 'ai_config_first_run_dark_android.png',
        mode: ThemeMode.dark,
        platform: TargetPlatform.android,
      );
    });

    testWidgets('first-run golden light macos', (tester) async {
      await setupContainer();
      await pumpGolden(
        tester,
        golden: 'ai_config_first_run_light_macos.png',
        mode: ThemeMode.light,
        platform: TargetPlatform.macOS,
      );
    });

    testWidgets('first-run golden dark macos', (tester) async {
      await setupContainer();
      await pumpGolden(
        tester,
        golden: 'ai_config_first_run_dark_macos.png',
        mode: ThemeMode.dark,
        platform: TargetPlatform.macOS,
      );
    });

    testWidgets('configured golden light android', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpGolden(
        tester,
        golden: 'ai_config_configured_light_android.png',
        mode: ThemeMode.light,
        platform: TargetPlatform.android,
      );
    });

    testWidgets('configured golden dark android', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpGolden(
        tester,
        golden: 'ai_config_configured_dark_android.png',
        mode: ThemeMode.dark,
        platform: TargetPlatform.android,
      );
    });

    testWidgets('configured golden light macos', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpGolden(
        tester,
        golden: 'ai_config_configured_light_macos.png',
        mode: ThemeMode.light,
        platform: TargetPlatform.macOS,
      );
    });

    testWidgets('configured golden dark macos', (tester) async {
      await setupContainer(discoveryValue: Right([_config()]));
      await pumpGolden(
        tester,
        golden: 'ai_config_configured_dark_macos.png',
        mode: ThemeMode.dark,
        platform: TargetPlatform.macOS,
      );
    });

    // Issue #809: the unreachable state inside the screen (the Settings
    // entry's third state is backed by the same copy). A golden pins the
    // card, its Retry and the absence of the first-run form.
    testWidgets('backend-unreachable golden light android', (tester) async {
      await setupContainer(
        discoveryValue: const Left(
          ProblemError(code: 'transport.connectionError'),
        ),
      );
      await pumpGolden(
        tester,
        golden: 'ai_config_backend_unreachable_light_android.png',
        mode: ThemeMode.light,
        platform: TargetPlatform.android,
      );
    });

    testWidgets('backend-unreachable golden dark android', (tester) async {
      await setupContainer(
        discoveryValue: const Left(
          ProblemError(code: 'transport.connectionError'),
        ),
      );
      await pumpGolden(
        tester,
        golden: 'ai_config_backend_unreachable_dark_android.png',
        mode: ThemeMode.dark,
        platform: TargetPlatform.android,
      );
    });
  });
}

CodeField _codeField(WidgetTester tester, String key) =>
    tester.widget<CodeField>(
      find.descendant(
        of: find.byKey(Key(key)),
        matching: find.byType(CodeField),
      ),
    );

Future<void> _enterPrompt(WidgetTester tester, String key, String text) =>
    tester.enterText(
      find.descendant(
        of: find.byKey(Key(key)),
        matching: find.byType(EditableText),
      ),
      text,
    );

Iterable<InlineSpan> _flattenSpans(InlineSpan span) sync* {
  yield span;
  if (span is TextSpan) {
    for (final child in span.children ?? const <InlineSpan>[]) {
      yield* _flattenSpans(child);
    }
  }
}

/// In-memory [FlutterSecureStoragePlatform] double (same pattern as the
/// token-store and active-block-store tests): the D6 no-persistence
/// assertions intercept every store write.
/// Deterministic scheduler: every tick resolves immediately (no
/// wall-clock, AGENTS.md §6).
class _ImmediateScheduler extends ReconciliationScheduler {
  const _ImmediateScheduler();

  @override
  Future<void> tick(int attempt) => Future<void>.value();
}
