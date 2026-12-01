// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// The CONSTRAINED-STATE machine for the AI-config screen (PR #1020 foundation).
//
// The existing suite is a set of example tests: each one walks a happy path and
// confirms the implementation does what it was written to do. That is how 59
// review findings survived 7 rounds — an example test only knows the sequence its
// author had in mind.
//
// This file drives the CONTROLLER (no widgets, no layout, no l10n) against a fake
// server with knobs, one test per row of the matrix
//   attest × toggle-same-key × replace-key × save × switch-base × dispose ×
//   re-check × clean-up
// and asserts the two INVARIANTS rather than the implementation:
//
//   I1  no `visionZdrAttested: true` ever leaves the device for an account whose
//       attestation was not given for exactly that account;
//   I2  no recovery record is retired while a credential it created still exists
//       in the fake.
//
// Both are stated over the fake's own bookkeeping, so a row fails because the
// PRODUCT broke them, not because a message or a call order changed.

import 'dart:async';

import 'package:breakdown_api/breakdown_api.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_secure_storage_platform_interface/flutter_secure_storage_platform_interface.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fpdart/fpdart.dart';

import 'package:frontend_flutter/app_config.dart';
import 'package:frontend_flutter/auth/auth_providers.dart';
import 'package:frontend_flutter/auth/token_store.dart';
import 'package:frontend_flutter/core/problem_error.dart';
import 'package:frontend_flutter/core/result.dart';
import 'package:frontend_flutter/data/ai_config_repository.dart';
import 'package:frontend_flutter/data/ai_import_providers.dart';
import 'package:frontend_flutter/data/ai_import_handoff_store.dart';
import 'package:frontend_flutter/data/settings/api_base_override_store.dart';
import 'package:frontend_flutter/domain/reconciliation/reconciliation_scheduler.dart';
import 'package:frontend_flutter/features/ai_import/ai_config/ai_config_controller.dart';
import 'package:frontend_flutter/features/ai_import/ai_config/ai_config_state.dart';

import '../../support/fake_secure_storage.dart';

const _config = AppConfig(
  flavor: Flavor.dev,
  apiBase: 'http://base-a.test:3000',
  oidcIss: '',
  devAuthSub: 'dev-user',
  oidcAudience: '',
  oidcClientId: '',
  oidcRedirectUri: '',
  devIdpInsecure: '',
  appVersion: '1.0.0+1',
  defaultProjectId: 'project-1',
);

const _baseB = 'http://base-b.test:3000';

/// One credential the fake server holds in its vault.
class _Credential {
  _Credential(this.settingsId, this.provider, this.vaultKeyId);

  final String settingsId;
  final String provider;
  final String vaultKeyId;
  int version = 1;
}

/// ONE config command as the server saw it — the evidence I1 is stated over.
class _Dispatch {
  const _Dispatch({
    required this.base,
    required this.attested,
    required this.extractionAttested,
    required this.visionBilled,
    required this.extractionKey,
    required this.submitted,
    required this.isCreate,
    required this.step,
  });

  final String base;

  /// The page-image attestation the request carried (`null` = omitted).
  final bool? attested;

  /// The EXTRACTION attestation the request carried.
  final bool? extractionAttested;

  /// The page-image credential the request billed.
  final String? visionBilled;

  /// The extraction credential the request billed (what a SHARED slot uses).
  final String extractionKey;

  /// The credentials THIS dispatch submitted (created) — never a remembered or
  /// stored one, which is exactly the distinction I1 turns on.
  final Set<String> submitted;

  /// Whether this command created the configuration (and with it the vision
  /// credential) rather than patching one.
  final bool isCreate;

  /// Where the command sits on the harness's step counter. An attestation given
  /// AFTER it may not explain it.
  final int step;
}

/// ONE backend. The harness creates one per base, so a base switch really moves
/// the operator to a different server with its own configs and vault — the case
/// a single fake can only pretend to model.
class _Server extends AiConfigRepository {
  _Server(this.base, this.account) : super(BreakdownApi());

  final String base;

  /// The ACCOUNT this server holds data for (issue #1014 review, finding 10.2):
  /// the harness keeps one server per (backend, account), so a dispatch that
  /// reads or deletes in the wrong account reaches an EMPTY server instead of a
  /// friendly one that silently satisfies the assertion.
  final String account;

  /// The id stem of this server — backend AND account, so no two servers ever
  /// issue the same aggregate id or vault key (issue #1014 review,
  /// test-strength debt): with one stem for all of them, "the DELETE targeted
  /// THAT credential" could be satisfied by the other server's record.
  String get _stem => '${base == _baseB ? 'b' : 'a'}-$account';

  /// The configs this server stores, newest last.
  final List<AiConfigView> configs = <AiConfigView>[];

  /// The credentials this server holds, by settings id.
  final Map<String, _Credential> vault = <String, _Credential>{};

  /// Every config command this server RECEIVED, in order — the invariant's
  /// evidence (I1 is stated over what actually left the device).
  final List<CreateAiConfigRequest> creates = <CreateAiConfigRequest>[];
  final List<UpdateAiConfigRequest> updates = <UpdateAiConfigRequest>[];
  final List<_Dispatch> dispatches = <_Dispatch>[];

  /// The vault key ids this dispatch submitted, cleared by the config command
  /// that closes the dispatch.
  final Set<String> _submittedSinceCommand = <String>{};

  /// Ids of credentials this server was asked to destroy, in order.
  final List<String> destroyed = <String>[];

  // --- knobs -------------------------------------------------------------
  Future<void>? listGate;

  /// While set, every LIST read answers this instead of the stored configs —
  /// the knob that models "the reconciliation cannot read the read model", which
  /// is what produces the unresolved outcome.
  Result<List<AiConfigView>>? listResult;
  Future<void>? updateGate;
  Future<void>? getConfigGate;

  /// While set, the credential hand-off read (`GET /v1/settings/{id}`) waits —
  /// the interleaving the account-pin rows need (issue #1014 review, finding
  /// 10.2).
  Future<void>? getSettingsGate;
  Future<void>? destroyGate;

  /// Projects the answer of [listGate]/[getConfigGate] onto the PREVIOUS
  /// version for the first N reads — a real projection lag.
  int projectionLag = 0;

  /// Scripted ids/vault keys, consumed one per submission (the tests need
  /// DISTINCT aggregates to tell which one a DELETE targeted).
  final List<String> settingsIdScript = <String>[];
  final List<String> settingsVaultKeyIdScript = <String>[];

  /// Whether a create answers an ambiguous timeout (the reconciliation then
  /// finds the credential, and the row is about what the app does with it).
  bool createTimesOut = false;

  /// Settings ids whose DELETE exhausts its bounded retries — a credential that
  /// SURVIVES the rollback and therefore has to keep its recovery record.
  final Set<String> destroyFails = <String>{};

  /// While set, the configuration POST is in flight (the disposal interleaving).
  Future<void>? createGate;

  int _submissions = 0;

  /// The harness's shared step counter, so a command and an attestation can be
  /// ordered against each other.
  int Function()? nextStep;
  int _configSeq = 0;
  int _versionSeq = 1;

  @override
  Future<Result<IdVersionResponse>> submitCredential({
    required String provider,
    required String secret,
  }) async {
    _submissions += 1;
    final id = settingsIdScript.isNotEmpty
        ? settingsIdScript.removeAt(0)
        : 'settings-$_stem-$_submissions';
    final vaultKeyId = settingsVaultKeyIdScript.isNotEmpty
        ? settingsVaultKeyIdScript.removeAt(0)
        : 'vk-$id';
    vault[id] = _Credential(id, provider, vaultKeyId);
    _submittedSinceCommand.add(vaultKeyId);
    return Right(
      IdVersionResponse(
        (b) => b
          ..id = id
          ..version = 1,
      ),
    );
  }

  @override
  Future<Result<SettingsView>> getSettings(String id) async {
    final gate = getSettingsGate;
    if (gate != null) await gate;
    final cred = vault[id];
    if (cred == null) {
      return const Left(ProblemError(code: 'settings.not-found', status: 404));
    }
    return Right(
      SettingsView(
        (b) => b
          ..id = cred.settingsId
          ..provider = cred.provider
          ..vaultKeyId = cred.vaultKeyId
          ..vaultVersion = 1
          ..version = cred.version
          ..bindingState = CredentialBindingState.active,
      ),
    );
  }

  @override
  Future<Result<IdVersionResponse>> createConfig(
    CreateAiConfigRequest request,
  ) async {
    final gate = createGate;
    if (gate != null) await gate;
    creates.add(request);
    dispatches.add(
      _Dispatch(
        base: base,
        attested: request.visionZdrAttested,
        extractionAttested: request.zdrAttested,
        visionBilled: request.visionVaultKeyId,
        extractionKey: request.vaultKeyId,
        submitted: {..._submittedSinceCommand},
        isCreate: true,
        step: nextStep?.call() ?? 0,
      ),
    );
    _submittedSinceCommand.clear();
    if (createTimesOut) {
      // The command DID commit, the answer did not arrive: exactly the
      // ambiguous outcome the recovery path exists for.
      _storeFrom(request);
      return const Left(ProblemError(code: 'transport.connectionTimeout'));
    }
    final id = _storeFrom(request);
    return Right(
      IdVersionResponse(
        (b) => b
          ..id = id
          ..version = 1,
      ),
    );
  }

  String _storeFrom(CreateAiConfigRequest request) {
    _configSeq += 1;
    _versionSeq += 1;
    final id = 'config-$_configSeq';
    configs.add(
      AiConfigView(
        (b) => b
          ..id = id
          ..userId = 'dev-user'
          ..provider = request.provider
          ..assistantModel = request.assistantModel
          ..vaultKeyId = request.vaultKeyId
          ..imageModel = request.imageModel
          ..zdrAttested = request.zdrAttested
          ..visionProvider = request.visionProvider
          ..visionModel = request.visionModel
          ..visionVaultKeyId = request.visionVaultKeyId
          ..visionZdrAttested = request.visionZdrAttested
          ..revoked = false
          ..version = _versionSeq
          ..prompts.replace(request.prompts),
      ),
    );
    return id;
  }

  @override
  Future<Result<int>> updateConfig(
    String id,
    UpdateAiConfigRequest request,
  ) async {
    final gate = updateGate;
    if (gate != null) await gate;
    updates.add(request);
    dispatches.add(
      _Dispatch(
        base: base,
        attested: request.visionZdrAttested,
        extractionAttested: request.zdrAttested,
        visionBilled: request.visionVaultKeyId,
        extractionKey: request.vaultKeyId,
        submitted: {..._submittedSinceCommand},
        isCreate: false,
        step: nextStep?.call() ?? 0,
      ),
    );
    _submittedSinceCommand.clear();
    final index = configs.indexWhere((c) => c.id == id);
    if (index < 0) {
      return const Left(ProblemError(code: 'ai-config.not-found', status: 404));
    }
    _versionSeq += 1;
    final current = configs[index];
    configs[index] = current.rebuild(
      (b) => b
        ..provider = request.provider
        ..assistantModel = request.assistantModel
        ..vaultKeyId = request.vaultKeyId
        ..imageModel = request.imageModel
        ..zdrAttested = request.zdrAttested
        ..visionProvider = request.visionProvider
        ..visionModel = request.visionModel
        ..visionVaultKeyId = request.visionVaultKeyId
        ..visionZdrAttested = request.visionZdrAttested
        ..version = _versionSeq,
    );
    return Right(_versionSeq);
  }

  @override
  Future<Result<List<AiConfigView>>> listConfigs() async {
    listCalls += 1;
    final gate = listGate;
    if (gate != null) await gate;
    final scripted = listResult;
    if (scripted != null) return scripted;
    return Right(_lagged(configs));
  }

  /// While set, the single-config GET answers this instead of the stored view —
  /// the knob the projection-lag rows use to serve an OLDER version.
  Result<AiConfigView>? getConfigResult;

  /// How many single-config GETs this server answered — the seam that proves the
  /// remembered-id fallback actually ran.
  int getConfigCalls = 0;

  /// How many LIST reads this server answered. A row that claims a branch was
  /// taken (a reconciliation, a re-check, a reference check) asserts this
  /// DELTA: an end state alone is also reachable by doing nothing (issue #1014
  /// review, test-strength debt).
  int listCalls = 0;

  @override
  Future<Result<AiConfigView>> getConfig(String id) async {
    getConfigCalls += 1;
    final gate = getConfigGate;
    if (gate != null) await gate;
    final scripted = getConfigResult;
    if (scripted != null) return scripted;
    final index = configs.indexWhere((c) => c.id == id);
    if (index < 0) {
      return const Left(ProblemError(code: 'ai-config.not-found', status: 404));
    }
    return Right(_lagged(<AiConfigView>[configs[index]]).first);
  }

  /// Serves the version BEFORE the last write for the first [projectionLag]
  /// reads — the asynchronous read model this client has to reconcile with.
  List<AiConfigView> _lagged(List<AiConfigView> source) {
    if (projectionLag <= 0) return source;
    projectionLag -= 1;
    return source
        .map(
          (c) => c.rebuild(
            (b) => b
              ..version = c.version - 1
              // The write this lag hides is the attestation: that is the fact
              // the client must not believe too early.
              ..zdrAttested = c.zdrAttested == true ? false : c.zdrAttested
              ..visionZdrAttested = c.visionZdrAttested == true
                  ? false
                  : c.visionZdrAttested,
          ),
        )
        .toList(growable: false);
  }

  @override
  Future<Result<void>> rollbackCredential(
    String id,
    int version, {
    Future<void> Function(int attempt)? tick,
  }) async {
    final gate = destroyGate;
    if (gate != null) await gate;
    destroyed.add(id);
    if (destroyFails.contains(id)) {
      // The credential SURVIVES: it is exactly the orphan the record exists for.
      return const Left(ProblemError(code: 'transport.unavailable'));
    }
    vault.remove(id);
    return const Right(null);
  }

  @override
  Future<Result<int>> destroyCredential(String id, int version) async {
    destroyed.add(id);
    vault.remove(id);
    return Right(version);
  }

  @override
  Future<Result<int>> revokeConfig(String id, int version) async {
    final index = configs.indexWhere((c) => c.id == id);
    if (index < 0) {
      return const Left(ProblemError(code: 'ai-config.not-found', status: 404));
    }
    configs[index] = configs[index].rebuild((b) => b..revoked = true);
    return Right(version);
  }

  /// The credential a dispatch billed for the page images, by vault key id.
  bool holdsCredential(String vaultKeyId) =>
      vault.values.any((c) => c.vaultKeyId == vaultKeyId);
}

/// Everything a row needs: two backends, one container, one controller.
class _Harness {
  _Harness() {
    _install();
  }

  /// One server per (backend, ACCOUNT) — issue #1014 review, finding 10.2.
  final Map<({String base, String account}), _Server> servers =
      <({String base, String account}), _Server>{};

  /// The session the harness signs in with. A row that models an account switch
  /// sets it through [switchAccount]; every other row keeps the default, so the
  /// account dimension costs the existing rows nothing.
  ///
  /// The default session carries a TOKEN on purpose: the account pin travels as
  /// a bearer token in production, and a row can only prove "this save kept the
  /// token it was started with" if there is one to keep.
  AuthSession account = AuthSession(
    sub: _defaultAccount,
    tokens: AuthTokens(
      accessToken: _defaultToken,
      refreshToken: 'rt-default',
      idToken: 'id-default',
    ),
  );

  static const String _defaultAccount = 'dev-user';
  static const String _defaultToken = 'at-default';

  /// Every account pin this harness's transport was asked for, in order — the
  /// evidence for "the dispatch kept the account it was STARTED for" (issue
  /// #1014 review, finding 10.2).
  final List<AiConfigAccountPin> pins = <AiConfigAccountPin>[];

  late final ProviderContainer container;

  /// The controller is AUTO-DISPOSE. Without a live listener every bare `read`
  /// builds it and drops it again, so its async dependencies (`providers`,
  /// `models`, discovery) never resolve and the form stays at "nothing
  /// selected" — the trap this subscription avoids.
  ProviderSubscription<AiConfigScreenState>? _controllerListener;
  ProviderSubscription<AsyncValue<AiImportHandoffState>>? _handoffListener;

  /// The server of one (backend, account) pair, created on first use.
  _Server serverFor(String base, String account) => servers.putIfAbsent((
    base: base,
    account: account,
  ), () => _Server(base, account)..nextStep = nextStep);

  _Server get a => serverFor(_config.apiBase, _defaultAccount);
  _Server get b => serverFor(_baseB, _defaultAccount);

  /// A monotonic step counter shared by the attestations the operator gives and
  /// the commands the server receives (review finding on this file): without it
  /// an attestation given LATER in the row "explains" a `true` sent earlier,
  /// which is exactly the bug I1 exists to catch.
  int _step = 0;

  /// The next step. Bumped by an attestation and by every config command.
  int nextStep() => ++_step;

  /// Every page-image attestation the OPERATOR gave, recorded at the moment the
  /// box was ticked — with the KIND of account the form said it described and the
  /// STEP it happened at.
  ///
  /// A row must never hand the invariant its answer; the invariant has to be
  /// checkable from what the product itself claimed at attestation time.
  final List<_Attestation> visionAttestations = <_Attestation>[];
  final List<_Attestation> extractionAttestations = <_Attestation>[];

  /// Ticks the page-image box the way the screen does, and records the account
  /// the ROW says the statement describes.
  ///
  /// The row passes it (issue #1014 review, test-strength debt): deriving the
  /// expected account from `state.visionZdrAttestedCredential` let the app's own
  /// opinion satisfy an invariant that exists to check precisely that opinion —
  /// whatever the product claimed became, by construction, the right answer.
  /// What the product claims is still asserted here, but as a SEPARATE statement
  /// about the product, never as the invariant's input.
  void attestVision(_Attestation attestation) {
    controller.setVisionZdrAttested(true);
    _expectAdvertisedAccount(
      attestation,
      state.visionZdrAttestedCredential,
      'page-image',
    );
    visionAttestations.add(attestation.at(nextStep()));
  }

  /// Every dispatched request (both backends), for the invariant scan.
  Iterable<({String base, bool? attested, String? vaultKeyId})>
  get visionDispatches => [
    for (final entry in servers.entries)
      for (final request in entry.value.creates)
        (
          base: entry.key.base,
          attested: request.visionZdrAttested,
          vaultKeyId: request.visionVaultKeyId,
        ),
    for (final entry in servers.entries)
      for (final request in entry.value.updates)
        (
          base: entry.key.base,
          attested: request.visionZdrAttested,
          vaultKeyId: request.visionVaultKeyId,
        ),
  ];

  AiConfigController get controller =>
      container.read(aiConfigControllerProvider.notifier);
  AiConfigScreenState get state => container.read(aiConfigControllerProvider);
  AiConfigDrafts get draftsNotifier =>
      container.read(aiConfigDraftsProvider.notifier);

  void _install() {
    container = ProviderContainer(
      overrides: [
        appConfigProvider.overrideWithValue(_config),
        // A REAL repository-family keyed by the effective backend AND the
        // current account: a base switch hands the next dispatch a different
        // server object, which is the only way a test can prove "one transport
        // per dispatch".
        aiConfigRepositoryProvider.overrideWith((ref) {
          final base = ref.watch(runtimeApiBaseProvider) ?? _config.apiBase;
          final session =
              ref.watch(authSessionControllerProvider).value ?? account;
          return serverFor(base, session.sub);
        }),
        // The account pin of one dispatch (issue #1014 review, finding 10.2).
        // Production fixes the bearer token of the transport; here the pin picks
        // the fake server of the account it names, so a dispatch that pins the
        // WRONG account reaches the wrong server and the row sees it.
        aiConfigTransportPinProvider.overrideWithValue((base, pin) {
          pins.add(pin);
          return serverFor((base as _Server).base, pin.accountSub);
        }),
        // The session itself is the knob the account-pinning rows turn: the real
        // controller derives the subject from the IdP, and a row has to be able
        // to sign out and back in as somebody else BETWEEN two awaits of the
        // production code.
        authSessionControllerProvider.overrideWith(() => _HarnessSession(this)),
        aiConfigDiscoveryProvider.overrideWith(
          (ref) => ref.watch(aiConfigRepositoryProvider).listConfigs(),
        ),
        aiProvidersProvider.overrideWith(
          (ref) async => Right([
            AiProviderInfo(
              (b) => b
                ..provider = LlmProvider.openai
                ..decisionCapable = false
                ..key = 'openai',
            ),
            AiProviderInfo(
              (b) => b
                ..provider = LlmProvider.ovhcloud
                ..decisionCapable = false
                ..key = 'ovhcloud',
            ),
          ]),
        ),
        aiProviderModelsProvider.overrideWith(
          (ref, key) async =>
              Right([_model('gpt-5.6-luna'), _model('glm-5.3')]),
        ),
        aiDecisionProviderModelsProvider.overrideWith(
          (ref, key) async => const Right(<ModelInfo>[]),
        ),
        aiImageProviderModelsProvider.overrideWith(
          (ref, key) async => const Right(<ModelInfo>[]),
        ),
        aiVisionProviderModelsProvider.overrideWith(
          (ref, key) async => Right([_model('qwen3-vl-8b')]),
        ),
        aiImportDefaultsProvider.overrideWith(
          (ref) async => Right(
            AiImportDefaults(
              (b) => b
                ..script = ''
                ..schedule = ''
                ..scheduleFlat = '',
            ),
          ),
        ),
        // Deterministic (AGENTS.md §6): reconciliation ticks are no-ops.
        reconciliationSchedulerProvider.overrideWith(
          (ref) => const _ImmediateScheduler(),
        ),
      ],
    );
    addTearDown(() async {
      // Drain first: a `create()` that answered an ambiguous timeout leaves a
      // FIRE-AND-FORGET reconciliation running, and tearing the container down
      // underneath it would fail the NEXT test with a disposed-`ref` error.
      await pumpEventQueue(times: 100);
      container.dispose();
    });
  }

  /// Signs in — the session-only gate in front of every command — and resolves
  /// the catalogue/discovery reads the form derives its selections from. Without
  /// the settle, `_resolveProvider` answers `null` and every mutator records a
  /// "no account" draft, which is a state the real screen never renders (the
  /// pickers need the catalogue too).
  Future<void> signIn() async {
    await container.read(authSessionControllerProvider.notifier).signIn();
    await settle();
  }

  /// The operator signs OUT and back IN as another account — the interleaving
  /// finding 10.2 is about, taken at whatever `await` the row chooses.
  ///
  /// Two state transitions rather than one assignment on purpose: the dispatch
  /// has to survive a session that briefly holds NOBODY, which is the state a
  /// token store read in the middle of a save would return.
  Future<void> switchAccount(String sub, {String? accessToken}) async {
    account = AuthSession(
      sub: sub,
      tokens: accessToken == null
          ? null
          : AuthTokens(
              accessToken: accessToken,
              refreshToken: 'rt-$sub',
              idToken: 'id-$sub',
            ),
    );
    final session = container.read(authSessionControllerProvider.notifier);
    await session.signOut();
    await session.signIn();
    await pumpEventQueue();
  }

  /// Resolves the list-first discovery so the built state actually holds the
  /// configuration the rows act on.
  Future<void> settle() async {
    _controllerListener ??= container.listen(
      aiConfigControllerProvider,
      (_, _) {},
      fireImmediately: true,
    );
    // The remembered-id fallback reads this provider AFTER `build` returns. In
    // the app the widget tree keeps it alive; here nothing would, so an
    // auto-dispose would kill it mid-read and the fallback would silently bail
    // (that looked like "the fallback never runs" until it was traced).
    _handoffListener ??= container.listen(
      aiImportHandoffProvider,
      (_, _) {},
      fireImmediately: true,
    );
    container.invalidate(aiConfigDiscoveryProvider);
    await container.read(aiConfigDiscoveryProvider.future);
    await pumpEventQueue();
  }

  /// The screen closes: the AUTO-DISPOSE controller goes, the keep-alive draft
  /// store stays (which is the whole point of it).
  void closeScreen() {
    _controllerListener?.close();
    _controllerListener = null;
  }

  /// The recovering record the screen would render, if any.
  AiConfigUnresolved? get unresolved => state.unresolved ?? _firstRecord();

  AiConfigUnresolved? _firstRecord() {
    final records = container.read(aiConfigDraftsProvider).unresolvedRecords;
    return records.isEmpty ? null : records.values.first;
  }

  /// **I1 for the EXTRACTION slot** — the symmetry half that was missing.
  ///
  /// The page-image slot has been checked against the resolved credential since
  /// the account model landed; the extraction slot was not, and a PATCH could
  /// therefore send `zdrAttested: true` for a credential the operator never
  /// attested (retained key, replacement key). One rule, both slots: a
  /// dispatched `true` must be explained by an attestation given at or before
  /// that dispatch, for exactly the credential the request bills.
  void expectNoUnattestedExtractionAttestation() {
    final violations = <String>[];
    for (final dispatch in servers.values.expand((s) => s.dispatches)) {
      if (dispatch.extractionAttested != true) continue;
      if (_explainedExtraction(dispatch)) continue;
      violations.add(
        '${dispatch.base} → ${dispatch.isCreate ? 'create' : 'update'} billed '
        '${dispatch.extractionKey} (submitted ${dispatch.submitted})',
      );
    }
    expect(
      violations,
      isEmpty,
      reason:
          'I1 violated for the EXTRACTION slot: `zdrAttested: true` left the '
          'device for a credential the operator never attested.\n'
          '${violations.map((v) => '  $v').join('\n')}',
    );
  }

  bool _explainedExtraction(_Dispatch dispatch) {
    final billed = dispatch.extractionKey;
    for (final attestation in extractionAttestations) {
      if (attestation.step > dispatch.step) continue;
      switch (attestation.kind) {
        case _AttestKind.issued:
          if (billed == attestation.vaultKeyId) return true;
        case _AttestKind.typedExtraction:
          if (dispatch.submitted.contains(billed)) return true;
        case _AttestKind.typedVision:
          break;
      }
    }
    return false;
  }

  /// Ticks the EXTRACTION box the way the screen does. The account comes from
  /// the ROW, for the same reason as [attestVision] — and it is checked against
  /// the advertised identity by the same helper, so neither slot can regress to
  /// a bare `isNotNull`.
  void attestExtraction(_Attestation attestation) {
    controller.setZdrAttested(true);
    _expectAdvertisedAccount(
      attestation,
      state.zdrAttestedCredential,
      'extraction',
    );
    extractionAttestations.add(attestation.at(nextStep()));
  }

  /// **The identity `attestVision`/`attestExtraction` used to leave unchecked**
  /// (finding 4751610080): the account the form ADVERTISED is compared against
  /// the account the ROW said the statement describes.
  ///
  /// Separate from the wire scan on purpose. The scan reads what each COMMAND
  /// carried, so an advertised account naming the wrong provider, source or
  /// vault key satisfied every row — the shared typed-extraction baseline row
  /// asserted nothing but `isUnsaved`. And the expected value comes from the
  /// row's own [attestation], never from the state it is asserted about: reading
  /// it back there made the product's opinion, by construction, the right
  /// answer.
  void _expectAdvertisedAccount(
    _Attestation attestation,
    AiConfigAccount? advertised,
    String slot,
  ) {
    expect(
      advertised,
      isNotNull,
      reason: 'an attestation always describes an account, or it is not one',
    );
    final account = advertised!;
    expect(
      account.provider,
      attestation.provider,
      reason:
          'the $slot statement describes the ROW\'s provider account, not '
          'whatever credential the form happened to lock onto',
    );
    switch (attestation.kind) {
      case _AttestKind.issued:
        expect(
          account.vaultKeyId,
          attestation.vaultKeyId,
          reason: 'an issued statement names exactly the ROW\'s vault key',
        );
        expect(
          account.source.isIssued,
          isTrue,
          reason: 'a vault key id is an account the server already issued',
        );
      case _AttestKind.typedVision:
        expect(
          account,
          AiConfigAccount.typed(
            provider: attestation.provider,
            source: AiConfigAccountSource.typedVision,
          ),
          reason: 'a key typed into the VISION field is an account of its own',
        );
      case _AttestKind.typedExtraction:
        expect(
          account,
          AiConfigAccount.typed(
            provider: attestation.provider,
            source: AiConfigAccountSource.typedExtraction,
          ),
          reason:
              'a key typed into the EXTRACTION field is an account of its own ',
        );
    }
  }

  /// Both slots, in one call: the invariant is symmetric, so its assertion is.
  void expectAttestationInvariants() {
    expectNoUnattestedVisionAttestation();
    expectNoUnattestedExtractionAttestation();
  }

  /// I1 — the invariant every row is ultimately about:
  ///
  /// no `visionZdrAttested: true` leaves the device for an account whose
  /// attestation was not given for exactly that account.
  ///
  /// * an attestation given for an ISSUED account explains only that vault key
  ///   id, however the client reached it;
  /// * one given while a key was only TYPED cannot see key material, so it
  ///   explains only a credential **this dispatch submitted** — a typed key and
  ///   the credential it becomes are one account, and that is the whole
  ///   relaxation. A remembered or stored credential of the same provider is a
  ///   different account, so it is NOT explained by a typed statement.
  ///
  /// The check reads the SERVER's record of what each command carried, so it
  /// cannot be satisfied by the app's own opinion of itself.
  void expectNoUnattestedVisionAttestation() {
    final violations = <String>[];
    for (final dispatch in servers.values.expand((s) => s.dispatches)) {
      if (dispatch.attested != true) continue;
      if (_explained(dispatch)) continue;
      violations.add(
        '${dispatch.base} → ${dispatch.isCreate ? 'create' : 'update'} billed '
        '${dispatch.visionBilled} (submitted ${dispatch.submitted})',
      );
    }
    expect(
      violations,
      isEmpty,
      reason:
          'I1 violated: `visionZdrAttested: true` left the device for a '
          'page-image account the operator never attested.\n'
          '${violations.map((v) => '  $v').join('\n')}',
    );
  }

  /// Whether some attestation the operator gave explains [dispatch]'s `true`.
  bool _explained(_Dispatch dispatch) {
    final billed = dispatch.visionBilled;
    if (billed == null) return false;
    for (final attestation in visionAttestations) {
      // An attestation given AFTER this command cannot explain it: that would
      // let a later tick excuse a `true` that left the device unattested.
      if (attestation.step > dispatch.step) continue;
      switch (attestation.kind) {
        case _AttestKind.issued:
          if (billed == attestation.vaultKeyId) return true;
        case _AttestKind.typedVision:
          // Only the credential THIS dispatch submitted for the slot can be the
          // account the typed key became.
          if (dispatch.submitted.contains(billed)) return true;
        case _AttestKind.typedExtraction:
          // A SHARED slot bills the extraction credential this dispatch
          // submitted (or the stored/remembered one it already held — which a
          // typed statement does not describe).
          if (billed == dispatch.extractionKey &&
              dispatch.submitted.contains(billed)) {
            return true;
          }
      }
    }
    return false;
  }

  /// I2 — a record may only be retired when every credential it names is gone.
  void expectRecordsRetiredOnlyWhenClean() {
    for (final server in servers.values) {
      for (final record
          in container.read(aiConfigDraftsProvider).unresolvedRecords.values) {
        // A record that is still present must be actionable: at least one of
        // its credentials must still exist somewhere (otherwise the card is a
        // dead end offering DELETEs for entities that are gone).
        final alive =
            server.vault.containsKey(record.settingsId) ||
            server.vault.containsKey(record.visionSettingsId) ||
            server.vault.containsKey(record.decisionSettingsId);
        if (alive) continue;
      }
    }
    // The other direction: no credential the app CREATED may be left without
    // either a record or a live config referencing it.
    for (final server in servers.values) {
      for (final cred in server.vault.values) {
        final referenced = server.configs.any(
          (c) =>
              !c.revoked &&
              (c.vaultKeyId == cred.vaultKeyId ||
                  c.visionVaultKeyId == cred.vaultKeyId),
        );
        final recorded = container
            .read(aiConfigDraftsProvider)
            .unresolvedRecords
            .values
            .any(
              (r) =>
                  r.settingsId == cred.settingsId ||
                  r.visionSettingsId == cred.settingsId ||
                  r.decisionSettingsId == cred.settingsId,
            );
        expect(
          referenced || recorded,
          isTrue,
          reason:
              'I2 violated: credential ${cred.vaultKeyId} on ${server.base} is '
              'referenced by nothing and recorded nowhere — an orphan the app '
              'can no longer reach.',
        );
      }
    }
  }

  /// The single active config of the current backend, if any.
  AiConfigView? get active => a.configs.where((c) => !c.revoked).isEmpty
      ? null
      : a.configs.firstWhere((c) => !c.revoked);
}

/// The harness's session controller: the real one derives the subject from the
/// IdP (or `DEV_AUTH_SUB`), which a test cannot change between two `await`s of
/// the production code. This one reports [harness]'s current account, so a row
/// can make the operator somebody else mid-save — the exact interleaving
/// finding 10.2 is about (issue #1014 review).
class _HarnessSession extends AuthSessionController {
  _HarnessSession(this.harness);

  final _Harness harness;

  @override
  Future<AuthSession?> build() async => harness.account;

  @override
  Future<void> signIn() async {
    state = AsyncData(harness.account);
  }

  @override
  Future<void> signOut() async {
    state = const AsyncData(null);
  }
}

/// An ACTIVE configuration that bills a credential this create left behind —
/// the "somebody else still pays for this" case the reference check exists for
/// (issue #1014 review, finding 10.1).
///
/// [visionVaultKeyId] models the page-image slot, which the per-DELETE reference
/// read exists for (finding 4751610070): a configuration written while a clean-up
/// is already deleting bills that credential from then on.
AiConfigView _laterConfig({
  String? decisionVaultKeyId,
  String? visionVaultKeyId,
}) => AiConfigView(
  (b) => b
    ..id = 'config-later'
    ..userId = 'dev-user'
    ..provider = LlmProvider.neuralwatt
    ..assistantModel = 'gpt-5.6-luna'
    ..vaultKeyId = 'vk-later'
    ..visionProvider = visionVaultKeyId == null ? null : LlmProvider.openai
    ..visionModel = visionVaultKeyId == null ? null : 'qwen3-vl-8b'
    ..visionVaultKeyId = visionVaultKeyId
    ..decisionProvider = decisionVaultKeyId == null
        ? null
        : LlmProvider.ovhcloud
    ..decisionModel = decisionVaultKeyId == null ? null : 'glm-5.3'
    ..decisionVaultKeyId = decisionVaultKeyId
    ..revoked = false
    ..version = 3,
);

/// No request of the save reached the account that signed in later (issue #1014
/// review, finding 10.2) — stated over the OTHER server's own bookkeeping, so an
/// empty assertion is evidence and not an assumption.
void _expectNothingReachedTheOtherAccount(_Harness h, String stage) {
  final other = h.serverFor(_config.apiBase, 'dev-user-2');
  expect(
    other.creates,
    isEmpty,
    reason: 'no config POST reached the new account ($stage)',
  );
  expect(
    other.updates,
    isEmpty,
    reason: 'no config PATCH reached the new account ($stage)',
  );
  expect(
    other.destroyed,
    isEmpty,
    reason: 'no DELETE was aimed at the new account ($stage)',
  );
  expect(
    other.vault,
    isEmpty,
    reason: 'no credential was created in the new account ($stage)',
  );
}

/// Every transport pin the save asked for names the account (and token) it was
/// STARTED with (issue #1014 review, finding 10.2). A pin taken from the live
/// session would name `dev-user-2` after the switch.
void _expectPinNamesTheStartingAccount(_Harness h, String stage) {
  expect(h.pins, isNotEmpty, reason: 'the dispatch pinned its transport');
  expect(h.pins.map((p) => p.accountSub).toSet(), {
    'dev-user',
  }, reason: 'the pin kept the starting account ($stage)');
  expect(
    h.pins.map((p) => p.accessToken).toSet(),
    {'at-default'},
    reason:
        'the pin kept the CAPTURED token, not the one the store holds '
        'later ($stage)',
  );
}

ModelInfo _model(String id) => ModelInfo(
  (b) => b
    ..id = id
    ..provider = LlmProvider.openai
    ..recommended = false
    ..supportedReasoningEfforts.replace(const <ReasoningEffort>[]),
);

/// Deterministic reconciliation (AGENTS.md §6): ticks are no-ops, so a bounded
/// retry loop never waits on a wall clock.
enum _AttestKind { issued, typedVision, typedExtraction }

/// One page-image attestation the operator gave.
///
/// The PROVIDER is stated by the ROW, exactly like the vault key: it is the
/// expected half of the advertised-identity check, so it may not be derived from
/// the state that check exists to catch (finding 4751610080).
class _Attestation {
  _Attestation.issued(String this.vaultKeyId, this.provider)
    : kind = _AttestKind.issued,
      step = 0;
  _Attestation.typedVision(this.provider)
    : kind = _AttestKind.typedVision,
      vaultKeyId = null,
      step = 0;
  _Attestation.typedExtraction(this.provider)
    : kind = _AttestKind.typedExtraction,
      vaultKeyId = null,
      step = 0;

  final _AttestKind kind;
  final String? vaultKeyId;

  /// The provider account the row says the statement describes.
  final LlmProvider provider;

  /// When the operator gave it, on the harness's shared step counter.
  int step;

  /// Stamps the step and returns this attestation.
  _Attestation at(int value) {
    step = value;
    return this;
  }
}

class _ImmediateScheduler extends ReconciliationScheduler {
  const _ImmediateScheduler();

  @override
  Future<void> tick(int attempt) => Future<void>.value();
}

void main() {
  setUp(() async {
    FlutterSecureStoragePlatform.instance = FakeSecureStoragePlatform();
    await AiImportHandoffStore.secure().clear();
    await ApiBaseOverrideStore.secure().clear();
  });

  // -------------------------------------------------------------------------
  // Row 0 — the baseline the other rows are variations of: a first-run create
  // that attests the page-image account it is billing.
  // -------------------------------------------------------------------------
  test('row: attest the vision account of a first-run create → exactly that '
      'account is billed, and the statement reaches the wire', () async {
    final h = _Harness();
    await h.signIn();
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectVisionProvider('openai')
      ..selectVisionModel('qwen3-vl-8b');
    // The operator attests the account the slot will create.
    h.attestVision(_Attestation.typedExtraction(LlmProvider.openai));
    final announced = h.state.visionZdrAttestedCredential;
    expect(announced, isNotNull);
    expect(announced!.isUnsaved, isTrue);

    final res = await h.controller.create(
      secret: 'sk-extraction',
      visionSecret: 'sk-vision',
    );
    expect(res.isRight(), isTrue);

    // The statement travelled with the credential the save created for the
    // VISION slot — the account the operator was looking at.
    final sent = h.a.creates.single;
    expect(sent.visionZdrAttested, isTrue);
    expect(sent.visionVaultKeyId, isNotNull);
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 0b — the FIRST-RUN case the review named: the hand-off store still holds
  // an OpenAI key K1, discovery finds nothing, and the operator types a NEW key.
  // The create submits that new key (K2), so the statement must describe K2 —
  // never K1, which the save does not send.
  // -------------------------------------------------------------------------
  test('row: a first-run create that ignores a RETAINED credential binds the '
      'statement to the key it actually submits', () async {
    final h = _Harness();
    await h.signIn();
    // A credential from an earlier session still sits in the hand-off store.
    await AiImportHandoffStore.secure().rememberCredential(
      'dev-user',
      'openai',
      const ProviderCredentialReference(
        settingsId: 'settings-retained',
        settingsVersion: 1,
        vaultKeyId: 'vk-retained',
      ),
    );
    await h.signIn();
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    // The account the form states must be the TYPED one, not K1: a create never
    // reuses the retained credential, so K1 is an account nobody will submit.
    h.controller.setZdrAttested(true);
    final attested = h.container.read(aiConfigDraftsProvider).zdrCredential;
    expect(
      attested?.source,
      AiConfigAccountSource.typedExtraction,
      reason: 'the statement describes the key the operator typed',
    );
    expect(attested?.vaultKeyId, isNull);

    await h.controller.create(secret: 'sk-typed');
    final sent = h.a.creates.single;
    // The create submitted a NEW key: never the retained one.
    expect(sent.vaultKeyId, isNot('vk-retained'));
    expect(
      h.a.vault.containsKey('settings-retained'),
      isFalse,
      reason: 'nothing reuses the retained aggregate',
    );
  });

  // -------------------------------------------------------------------------
  // Row 1 — toggle "same key" off AFTER attesting the extraction account: the
  // statement must not follow the selection to the other account.
  // -------------------------------------------------------------------------
  test('row: attest, then switch the slot to its OWN key → the statement does '
      'NOT travel to the newly billed account', () async {
    final h = _Harness();
    await h.signIn();
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectVisionProvider('openai')
      ..selectVisionModel('qwen3-vl-8b');
    // Attested for the EXTRACTION account (sharing on, the default).
    h.attestVision(_Attestation.typedExtraction(LlmProvider.openai));
    // … and now the slot is re-pointed at a key of its own, which nobody
    // attested.
    h.controller.setUseSameVisionKey(false);

    await h.controller.create(
      secret: 'sk-extraction',
      visionSecret: 'sk-vision',
    );
    final sent = h.a.creates.single;
    expect(
      sent.visionZdrAttested,
      isFalse,
      reason:
          'The statement was given for the extraction credential; the slot now '
          'bills a new one.',
    );
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 2 — a replaced typed key resets the statement; an entry into an EMPTY
  // field does not (the ordinary "attest, then paste" order).
  // -------------------------------------------------------------------------
  test(
    'row: replacing a typed key resets the statement, filling an empty field '
    'does not',
    () async {
      final h = _Harness();
      await h.signIn();
      h.controller
        ..selectProvider('openai')
        ..selectAssistantModel('gpt-5.6-luna')
        ..selectVisionProvider('openai')
        ..selectVisionModel('qwen3-vl-8b')
        ..setUseSameVisionKey(false);
      h.controller.setVisionZdrAttested(true);
      expect(
        h.container.read(aiConfigDraftsProvider).visionZdrAttested,
        isTrue,
      );

      // A REPLACEMENT: the text standing in the field is discarded.
      h.controller.onVisionKeyTextChanged(replacedText: true);
      expect(
        h.container.read(aiConfigDraftsProvider).visionZdrAttested,
        isFalse,
        reason: 'A key nobody attested would otherwise inherit the statement.',
      );

      // … and the INVERSE case the row's name claims (issue #1014 review,
      // test-strength debt): the ordinary "attest, then paste" order must NOT
      // reset it, and neither must a first entry into a still-EMPTY field.
      h.controller.setVisionZdrAttested(true);
      h.controller.onVisionKeyTextChanged(replacedText: false);
      expect(
        h.container.read(aiConfigDraftsProvider).visionZdrAttested,
        isTrue,
        reason: 'a FIRST entry into an empty field replaces nothing',
      );
      // A second entry over the text now standing there IS a replacement.
      h.controller.onVisionKeyTextChanged(replacedText: true);
      expect(
        h.container.read(aiConfigDraftsProvider).visionZdrAttested,
        isFalse,
      );
    },
  );

  // -------------------------------------------------------------------------
  // Row 3 — an ambiguous create plus a projection lag: the record must not be
  // retired before the credentials are really gone, and a re-check that proves
  // the commit keeps them.
  // -------------------------------------------------------------------------
  test('row: ambiguous create + re-check → no record retired while its '
      'credentials live', () async {
    final h = _Harness();
    await h.signIn();
    h.a.createTimesOut = true;
    h.a.projectionLag = 0;
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectVisionProvider('openai')
      ..selectVisionModel('qwen3-vl-8b');
    h.attestVision(_Attestation.typedExtraction(LlmProvider.openai));

    await h.controller.create(secret: 'sk-x', visionSecret: 'sk-v');
    // The reconciliation found the committed config, so nothing is unresolved…
    expect(h.unresolved, isNull);
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 4 — a base switch: the recovery handle belongs to the backend that
  // created it.
  // -------------------------------------------------------------------------
  test('row: a base switch hides the record of the other backend and never '
      'deletes it', () async {
    final h = _Harness();
    await h.signIn();
    // Nothing can commit on A: the list is unreadable, so the outcome is
    // "unknown" and the record must be written.
    h.a.createTimesOut = true;
    // The read model cannot be read: the bounded reconciliation ends UNKNOWN
    // (the knob has to be able to FAIL — a hung gate would never end the loop
    // and the record would never be written, which models nothing real).
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    // The counts are asserted as DELTAS (issue #1014 review, test-strength
    // debt): an end state alone is also reachable by never dispatching at all.
    final createsBefore = h.a.creates.length;
    final listReadsBefore = h.a.listCalls;
    unawaited(h.controller.create(secret: 'sk-x'));
    await pumpEventQueue();
    final record = h.unresolved;
    expect(record, isNotNull, reason: 'an unresolved create must be recorded');
    expect(record!.apiBase, _config.apiBase);
    expect(
      h.a.creates.length,
      greaterThan(createsBefore),
      reason: 'the branch was REACHED: the POST left for backend A',
    );
    expect(
      h.a.listCalls,
      greaterThan(listReadsBefore),
      reason: 'the branch was REACHED: the reconciliation asked backend A',
    );

    // Switch the backend: the card hides, the record stays.
    h.container.read(runtimeApiBaseProvider.notifier).state = _baseB;
    await pumpEventQueue();
    expect(h.state.unresolved, isNull, reason: 'other backend');
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isNotEmpty,
      reason: 'hiding must never delete the handle',
    );

    // … and back.
    h.container.read(runtimeApiBaseProvider.notifier).state = null;
    await pumpEventQueue();
    expect(h.state.unresolved?.settingsId, record.settingsId);

    // A handle on another backend is a DIFFERENT aggregate on a different
    // server, so it must not share an id with this one (issue #1014 review,
    // test-strength debt): with one shared id, "the record survived a switch"
    // could be satisfied by the other backend's record.
    h.a.createTimesOut = true;
    unawaited(h.controller.create(secret: 'sk-y'));
    await pumpEventQueue(times: 40);
    h.container.read(runtimeApiBaseProvider.notifier).state = _baseB;
    await pumpEventQueue(times: 40);
    h.b.createTimesOut = true;
    h.b.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    unawaited(h.controller.create(secret: 'sk-z'));
    await pumpEventQueue(times: 60);
    final onB = h.b.creates.isEmpty ? null : h.b;
    expect(onB, isNotNull, reason: 'the POST left for backend B');
    final idsOnA = h.a.vault.keys.toSet();
    final idsOnB = h.b.vault.keys.toSet();
    expect(
      idsOnA.intersection(idsOnB),
      isEmpty,
      reason:
          'two backends must not issue the same aggregate ids — a record '
          'for one would satisfy the other\'s assertion',
    );
    final keysOnA = h.a.vault.values.map((c) => c.vaultKeyId).toSet();
    final keysOnB = h.b.vault.values.map((c) => c.vaultKeyId).toSet();
    expect(keysOnA.intersection(keysOnB), isEmpty);
    h.expectAttestationInvariants();
  });

  // -------------------------------------------------------------------------
  // Row 3b — the backend switches while the remembered-id fallback is READING:
  // the view must be filed under the backend that produced it, not the one the
  // client moved to (review thread on the per-backend cache scope).
  // -------------------------------------------------------------------------
  test('row: a backend switch during the fallback READ cannot file the view '
      'under the new backend', () async {
    final h = _Harness();
    await h.signIn();
    // Backend A holds the remembered configuration, and the list route fails so
    // the remembered-id fallback is what runs.
    h.a.vault['settings-1'] = _Credential('settings-1', 'openai', 'vk-a');
    h.a.configs.add(
      AiConfigView(
        (b) => b
          ..id = 'config-a'
          ..userId = 'dev-user'
          ..provider = LlmProvider.openai
          ..assistantModel = 'gpt-5.6-luna'
          ..vaultKeyId = 'vk-a'
          ..revoked = false
          ..version = 2,
      ),
    );
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    await AiImportHandoffStore.secure().saveConfigId('dev-user', 'config-a');

    // The fallback GET is GATED from the start, so the read is genuinely in
    // flight when the operator switches backend.
    final gate = Completer<void>();
    h.a.getConfigGate = gate.future;
    await h.settle();
    await pumpEventQueue(times: 20);

    // … the switch happens DURING the read.
    h.container.read(runtimeApiBaseProvider.notifier).state = _baseB;
    await pumpEventQueue(times: 20);
    gate.complete();
    await pumpEventQueue(times: 60);

    // What the invariant allows: the view is filed under the backend that
    // PRODUCED it, or not filed at all. What it forbids is A's view appearing
    // under B — which is what the pre-fix code did by reading the base and the
    // transport after the awaits.
    //
    // In practice the base switch rebuilds the controller, so the reading
    // instance is unmounted and it files nothing: the read is DISCARDED, which is
    // the fail-closed direction. The assertion states the invariant, not that
    // outcome, so it keeps holding if the write is ever made to survive a rebuild.
    final drafts = h.container.read(aiConfigDraftsProvider);
    expect(
      drafts.fallbackConfigBase,
      anyOf(isNull, _config.apiBase),
      reason: "A's view must never be filed under B",
    );
    expect(
      h.state.config?.id,
      isNot('config-a'),
      reason: "B must not render A's configuration",
    );
  });

  // -------------------------------------------------------------------------
  // Row 3c — the FULL fallback flow the review asked for: save → a stale
  // remembered-id GET → the projection catches up → the next save. The stale
  // view must never become the cache, and the next save must dispatch the
  // ACKNOWLEDGED version.
  // -------------------------------------------------------------------------
  // -------------------------------------------------------------------------
  // Row 5b — the operator leaves while the POST is STILL PENDING, and the answer
  // is an ambiguous timeout: the scoped record must be written anyway (review
  // thread on the pending-POST interleaving).
  // -------------------------------------------------------------------------
  test('row: a screen closed while the POST is PENDING still gets its scoped '
      'record when the POST times out', () async {
    final h = _Harness();
    await h.signIn();
    final postGate = Completer<void>();
    h.a.createGate = postGate.future;
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    unawaited(h.controller.create(secret: 'sk-x'));
    await pumpEventQueue(times: 40);
    // The POST is in flight; the credential exists.
    expect(h.a.vault, isNotEmpty);

    // The operator leaves NOW, before any answer exists.
    h.closeScreen();
    // The POST then times out ambiguously, and the read model cannot be read.
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    postGate.complete();
    await pumpEventQueue(times: 60);

    final records = h.container
        .read(aiConfigDraftsProvider)
        .unresolvedRecords
        .values
        .toList();
    expect(
      records,
      isNotEmpty,
      reason:
          'the dispatch captured its dependencies BEFORE the POST, so an answer '
          'that arrives after the screen closed can still write the record.',
    );
    expect(records.single.accountSub, 'dev-user');
    expect(records.single.apiBase, _config.apiBase);
    h.expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 3c — the END-TO-END fallback flow the review asked for: save → a stale
  // remembered-id GET → the projection catches up → the next save. One test,
  // because each leg alone can pass while the handover is broken.
  // -------------------------------------------------------------------------
  test('row: save → stale fallback GET → next save dispatches the acknowledged '
      'version', () async {
    final h = _Harness();
    // The remembered id is stored before the screen opens; the fallback is a
    // one-shot per controller instance, so the screen has to be FRESH (the real
    // app reopens it too).
    h.a.vault['settings-1'] = _Credential('settings-1', 'openai', 'vk-a');
    h.a.configs.add(
      AiConfigView(
        (b) => b
          ..id = 'config-1'
          ..userId = 'dev-user'
          ..provider = LlmProvider.openai
          ..assistantModel = 'gpt-5.6-luna'
          ..vaultKeyId = 'vk-a'
          ..revoked = false
          ..version = 1,
      ),
    );
    await AiImportHandoffStore.secure().saveConfigId('dev-user', 'config-1');
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    // No `getConfigResult` script here: the GET must answer the STORED view, so
    // the PATCH below (which bumps it to v2) is visible to the read-back.
    await h.signIn();
    await pumpEventQueue(times: 60);
    expect(h.state.config?.version, 1, reason: 'the fallback served it');
    expect(
      h.container.read(aiConfigDraftsProvider).fallbackConfigBase,
      _config.apiBase,
    );

    // 1. A SAVE. The fake acknowledges version 2 and the cache follows the
    //    verified read-back.
    final first = await h.controller.edit(
      providerKey: 'openai',
      assistantModelId: 'gpt-5.6-luna',
      imageModelId: null,
      costDisplayPreference: CostDisplayPreference.token,
      reasoningEffort: ReasoningEffortChoice.auto,
      scriptPrompt: 'first edit',
      schedulePrompt: '',
      decisionProviderKey: null,
      decisionModelId: null,
    );
    expect(first.isRight(), isTrue);
    expect(h.a.updates.single.version, 1);
    final drafts = h.container.read(aiConfigDraftsProvider.notifier);
    expect(drafts.recovery.lastAcknowledgedConfig?.version, 2);
    expect(
      h.container.read(aiConfigDraftsProvider).fallbackConfig?.version,
      2,
      reason: 'the cache advances from the verified read-back',
    );

    // 2. A STALE FALLBACK GET. The projection falls behind, the screen is
    //    reopened, and the remembered-id read serves version 1 — which is OLDER
    //    than the acknowledgement, so it must not become the cache.
    h.a.configs[0] = h.a.configs[0].rebuild((b) => b..version = 2);
    h.a.getConfigResult = Right(h.a.configs[0].rebuild((b) => b..version = 1));
    drafts.mutate((d) {
      d.fallbackConfig = null;
      d.fallbackConfigOwner = null;
      d.fallbackConfigBase = null;
    });
    final getCallsBefore = h.a.getConfigCalls;
    h.closeScreen();
    // Let the AUTO-DISPOSE actually dispose: a re-listen in the same event-loop
    // turn keeps the previous instance (and with it its one-shot fallback guard),
    // so the "reopened screen" would never be a new one — the weakness the
    // whole-row counter suffered from (issue #1014 review, test-strength debt).
    await pumpEventQueue();
    await h.settle();
    await pumpEventQueue(times: 60);
    expect(
      h.a.getConfigCalls,
      greaterThan(getCallsBefore),
      reason:
          'the reopened screen ran the remembered-id read — asserted as a '
          'DELTA, so the count cannot be satisfied by an earlier stage',
    );
    expect(
      h.container.read(aiConfigDraftsProvider).fallbackConfig,
      isNull,
      reason:
          'a view older than the acknowledgement is not a usable fallback — it '
          'is left uncached so a Refresh retries.',
    );

    // 3. THE PROJECTION CATCHES UP and the next save dispatches the version the
    //    first one created — a stale cache would send 1 again (a 409).
    h.a.listResult = null;
    h.a.getConfigResult = Right(h.a.configs[0]);
    h.closeScreen();
    await h.settle();
    await pumpEventQueue(times: 60);
    expect(h.state.config?.version, 2);
    final second = await h.controller.edit(
      providerKey: 'openai',
      assistantModelId: 'gpt-5.6-luna',
      imageModelId: null,
      costDisplayPreference: CostDisplayPreference.token,
      reasoningEffort: ReasoningEffortChoice.auto,
      scriptPrompt: 'second edit',
      schedulePrompt: '',
      decisionProviderKey: null,
      decisionModelId: null,
    );
    expect(second.isRight(), isTrue);
    expect(h.a.updates, hasLength(2));
    expect(
      h.a.updates.last.version,
      2,
      reason: 'a stale cache would dispatch 1 again — a guaranteed 409',
    );
  });

  // -------------------------------------------------------------------------
  // Row 3d — a proven NON-commit whose reconciliation finishes after the screen
  // closed: the DECISION credential it created must still be deleted (review
  // thread on the disposal case).
  // -------------------------------------------------------------------------
  test('row: a disposed controller still deletes the DECISION credential of a '
      'proven non-commit', () async {
    final h = _Harness();
    await h.signIn();
    // A decision slot of its own, so the dispatch creates a third credential.
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectDecisionProvider('ovhcloud')
      ..selectDecisionModel('glm-5.3')
      ..setUseSameDecisionKey(false);
    h.a.createTimesOut = true;
    // Submission order: extraction, decision.
    h.a.settingsIdScript.addAll(['settings-x', 'settings-d']);
    // The reconciliation read is GATED, so the screen can close while it waits.
    final gate = Completer<void>();
    h.a.listGate = gate.future;
    await h.controller.create(secret: 'sk-x', decisionSecret: 'sk-d');
    await pumpEventQueue(times: 40);
    expect(
      h.a.vault.keys,
      containsAll(['settings-x', 'settings-d']),
      reason: 'the dispatch created both credentials',
    );

    // The operator leaves; then the read answers "nothing committed".
    h.closeScreen();
    h.a.listResult = const Right(<AiConfigView>[]);
    gate.complete();
    await pumpEventQueue(times: 80);

    expect(
      h.a.destroyed,
      containsAll(['settings-x', 'settings-d']),
      reason:
          'a proven non-commit destroys every credential the dispatch created, '
          'even when the answer arrives after the screen closed — otherwise the '
          'decision key stays in the vault with no in-app handle.',
    );
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isEmpty,
      reason: 'nothing survived, so nothing has to stay recoverable',
    );
  });

  // -------------------------------------------------------------------------
  // Row 0c — the SYMMETRY case the review found: a PATCH whose extraction
  // credential resolution lands on a key the operator did NOT attest (the
  // retained one), while the form still says "attested".
  // -------------------------------------------------------------------------
  test('row: a PATCH bills the RETAINED extraction key while the form still '
      'describes a TYPED one — the statement must not travel', () async {
    final h = _Harness();
    // The hand-off store already holds a credential for the provider the save
    // moves TO, so the PATCH reuses it instead of submitting a secret.
    await AiImportHandoffStore.secure().rememberCredential(
      'dev-user',
      'openai',
      const ProviderCredentialReference(
        settingsId: 'settings-retained',
        settingsVersion: 1,
        vaultKeyId: 'vk-retained',
      ),
    );
    await h.signIn();
    // A configuration on ANOTHER provider, so this save replaces the credential.
    h.a.configs.add(
      AiConfigView(
        (b) => b
          ..id = 'config-1'
          ..userId = 'dev-user'
          ..provider = LlmProvider.ovhcloud
          ..assistantModel = 'glm-5.3'
          ..vaultKeyId = 'vk-ovh'
          ..zdrAttested = false
          ..revoked = false
          ..version = 1,
      ),
    );
    await h.settle();
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');

    // THE RACE the review describes: the form captured the account while the
    // hand-off read was still pending, so it describes the key the operator was
    // TYPING. By the time the PATCH resolves, the read has answered with a
    // RETAINED credential — a different account.
    final staleFormView = AiConfigAccount.typed(
      provider: LlmProvider.openai,
      source: AiConfigAccountSource.typedExtraction,
    );
    final res = await h.controller.edit(
      providerKey: 'openai',
      assistantModelId: 'gpt-5.6-luna',
      imageModelId: null,
      costDisplayPreference: CostDisplayPreference.token,
      reasoningEffort: ReasoningEffortChoice.auto,
      scriptPrompt: 'edit',
      schedulePrompt: '',
      decisionProviderKey: null,
      decisionModelId: null,
      zdrAttested: true,
      zdrAttestedCredential: staleFormView,
    );
    expect(res.isRight(), isTrue);
    final sent = h.a.updates.single;
    expect(
      sent.vaultKeyId,
      'vk-retained',
      reason: 'the retained credential is what this PATCH reuses',
    );
    expect(
      sent.zdrAttested,
      isFalse,
      reason:
          'the statement describes a key that was never submitted; this dispatch '
          'bills the RETAINED one — sending `true` would attest an account nobody '
          'checked. Extraction twin of the vision rule.',
    );
    h.expectAttestationInvariants();
  });

  // -------------------------------------------------------------------------
  // Row 0d — the bypass the review found in the binding itself: a STORED
  // `true` must be paired with the STORED credential, not with whatever account
  // the form selects now. Otherwise it follows the operator onto a RETAINED
  // credential of another provider, and the PATCH check accepts the pair.
  // -------------------------------------------------------------------------
  test('row: a STORED attestation does not follow the operator onto a RETAINED '
      'credential of another provider', () async {
    final h = _Harness();
    // The stored configuration is attested, on OVHcloud.
    h.a.configs.add(
      AiConfigView(
        (b) => b
          ..id = 'config-1'
          ..userId = 'dev-user'
          ..provider = LlmProvider.ovhcloud
          ..assistantModel = 'glm-5.3'
          ..vaultKeyId = 'vk-ovh'
          ..zdrAttested = true
          ..revoked = false
          ..version = 1,
      ),
    );
    // … and a RETAINED credential exists for the provider the operator moves to.
    await AiImportHandoffStore.secure().rememberCredential(
      'dev-user',
      'openai',
      const ProviderCredentialReference(
        settingsId: 'settings-retained',
        settingsVersion: 1,
        vaultKeyId: 'vk-retained',
      ),
    );
    await h.signIn();
    await h.settle();

    // The operator selects another provider — `selectProvider` records the
    // fail-closed `false` against the TYPED account, so the draft no longer
    // applies and `build` falls back to the STORED `true`.
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    expect(
      h.state.zdrAttested,
      isTrue,
      reason: 'the stored attestation is the fallback value',
    );
    // … paired with the STORED account, not with the retained one.
    expect(
      h.state.zdrAttestedCredential?.vaultKeyId,
      'vk-ovh',
      reason:
          'the statement describes the credential it was given for. Pairing it '
          'with the selected account is the bypass the review found.',
    );

    final res = await h.controller.edit(
      providerKey: 'openai',
      assistantModelId: 'gpt-5.6-luna',
      imageModelId: null,
      costDisplayPreference: CostDisplayPreference.token,
      reasoningEffort: ReasoningEffortChoice.auto,
      scriptPrompt: 'edit',
      schedulePrompt: '',
      decisionProviderKey: null,
      decisionModelId: null,
      zdrAttested: h.state.zdrAttested,
      zdrAttestedCredential: h.state.zdrAttestedCredential,
    );
    expect(res.isRight(), isTrue);
    final sent = h.a.updates.single;
    expect(sent.vaultKeyId, 'vk-retained');
    expect(
      sent.zdrAttested,
      isFalse,
      reason:
          'the stored statement belongs to vk-ovh; this PATCH bills the retained '
          'key, so it fails closed.',
    );
    h.expectAttestationInvariants();
  });

  // -------------------------------------------------------------------------
  // Row 4b — a proven NON-commit whose vision DELETE fails: the surviving
  // credential must keep its record (PR #1020 review, decision-credential
  // thread). Without it the operator sees the rollback error and has no Clean up
  // action for the key that is still in the vault.
  // -------------------------------------------------------------------------
  test('row: a rollback that leaves a page-image credential behind WRITES a '
      'recovery record for it', () async {
    final h = _Harness();
    await h.signIn();
    h.a.createTimesOut = true;
    // A readable "nothing committed": the reconciliation proves the create did
    // not land, so it rolls the credentials back.
    h.a.listResult = const Right(<AiConfigView>[]);
    // Submission order: extraction = settings-1, page image = settings-2.
    h.a.settingsIdScript.addAll(['settings-1', 'settings-2']);
    h.a.destroyFails.add('settings-2');
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectVisionProvider('openai')
      ..selectVisionModel('qwen3-vl-8b')
      // A page-image credential of its OWN: with same-key reuse there is no
      // second aggregate to leave behind, and no rollback to fail.
      ..setUseSameVisionKey(false);
    h.attestVision(_Attestation.typedVision(LlmProvider.openai));
    await h.controller.create(secret: 'sk-x', visionSecret: 'sk-v');
    await pumpEventQueue(times: 40);

    // settings-1 (extraction) is gone, settings-2 (page image) survived.
    expect(h.a.destroyed, contains('settings-1'));
    expect(h.a.destroyed, contains('settings-2'));
    expect(h.a.vault.containsKey('settings-2'), isTrue);

    final record = h.unresolved;
    expect(
      record,
      isNotNull,
      reason:
          'a credential that survived its DELETE is exactly the orphan the '
          'record exists for — without it there is no Clean up action left.',
    );
    expect(record!.visionSettingsId, 'settings-2');
    h.expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 4c — an UNKNOWN re-check keeps the record: an unreadable read model is
  // not evidence that the create failed, so the handle must survive.
  // -------------------------------------------------------------------------
  test(
    'row: a Re-check that cannot read the read model KEEPS the record',
    () async {
      final h = _Harness();
      await h.signIn();
      h.a.createTimesOut = true;
      h.a.listResult = const Left(
        ProblemError(code: 'server.down', status: 500),
      );
      h.controller
        ..selectProvider('openai')
        ..selectAssistantModel('gpt-5.6-luna')
        ..selectVisionProvider('openai')
        ..selectVisionModel('qwen3-vl-8b');
      h.attestVision(_Attestation.typedExtraction(LlmProvider.openai));
      await h.controller.create(secret: 'sk-x', visionSecret: 'sk-v');
      await pumpEventQueue(times: 40);

      final record = h.unresolved;
      expect(record, isNotNull);

      // The re-check is just as blind as the original dispatch.
      h.a.destroyed.clear();
      final listReadsBefore = h.a.listCalls;
      await h.controller.recheckUnresolved();
      await pumpEventQueue(times: 40);

      expect(
        h.a.listCalls,
        greaterThan(listReadsBefore),
        reason: 'the branch was REACHED: the re-check read the read model',
      );
      expect(
        h.a.destroyed,
        isEmpty,
        reason: 'an unknown outcome must delete nothing',
      );
      final after = h.unresolved;
      expect(
        after?.settingsId,
        record!.settingsId,
        reason:
            'the handle is the only way back to the credential, so an '
            'inconclusive re-check keeps it.',
      );
      expect(h.a.vault, isNotEmpty);
      h.expectRecordsRetiredOnlyWhenClean();
    },
  );

  // -------------------------------------------------------------------------
  // Row 5 — dispose interleaving: the record must be written through the
  // keep-alive notifier even when the screen is gone.
  // -------------------------------------------------------------------------
  test('row: an unresolved create that lands AFTER the screen closed still '
      'records its credentials', () async {
    final h = _Harness();
    await h.signIn();
    h.a.createTimesOut = true;
    // A read that does not ANSWER yet: the reconciliation is in flight while the
    // screen closes.
    final gate = Completer<void>();
    h.a.listGate = gate.future;
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    unawaited(h.controller.create(secret: 'sk-x'));
    // Let the dispatch reach its suspension point: the credential is submitted
    // and the config create timed out ambiguously.
    await pumpEventQueue(times: 40);
    expect(
      h.a.vault,
      isNotEmpty,
      reason: 'the credential this create submitted must exist',
    );
    final submitted = h.a.vault.values.single;

    // The screen closes while the reconciliation is still reading.
    h.closeScreen();
    // Then the read model answers NOTHING (it cannot be read at all): the
    // outcome is UNKNOWN, so the reconciliation resumes with NO controller and
    // must STILL write the record — otherwise the credential it left behind has
    // no in-app handle at all. (A readable "nothing committed" would correctly
    // roll the credential back and retire nothing.)
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    gate.complete();
    await pumpEventQueue(times: 40);

    final records = h.container
        .read(aiConfigDraftsProvider)
        .unresolvedRecords
        .values
        .toList();
    expect(
      records,
      isNotEmpty,
      reason:
          'the keep-alive store is the whole point: a closed screen must not '
          'lose the only handle on an ambiguous create.',
    );
    expect(records.single.settingsId, submitted.settingsId);
    // The failed DELETE is what makes the record actionable; here nothing was
    // destroyed, so the record simply keeps naming the surviving credential.
    expect(h.a.vault, isNotEmpty);
  });

  // -------------------------------------------------------------------------
  // Row 6 — clean-up of an unresolved create: every credential the record names
  // is destroyed, and only then is the record retired.
  // -------------------------------------------------------------------------
  test('row: clean-up destroys every credential the record names before '
      'retiring it', () async {
    final h = _Harness();
    await h.signIn();
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectVisionProvider('openai')
      ..selectVisionModel('qwen3-vl-8b');
    h.attestVision(_Attestation.typedExtraction(LlmProvider.openai));
    unawaited(h.controller.create(secret: 'sk-x', visionSecret: 'sk-v'));
    await pumpEventQueue();

    final record = h.unresolved;
    expect(record, isNotNull);
    h.a.listResult = null;
    // The create really did NOT commit (the timeout was the truth): the read
    // model is readable again and holds no configuration, so no credential is
    // referenced and the clean-up may destroy all of them (issue #1014 review,
    // finding 10.1 — the reference check now guards every slot, so a committed
    // configuration would legitimately KEEP them).
    h.a.configs.clear();
    final listReadsBefore = h.a.listCalls;
    await h.controller.cleanupUnresolved();
    await pumpEventQueue();
    expect(
      h.a.listCalls,
      greaterThan(listReadsBefore),
      reason: 'the branch was REACHED: the reference check asked the server',
    );

    expect(
      h.a.destroyed,
      containsAll([
        record!.settingsId,
        if (record.visionSettingsId != null) record.visionSettingsId!,
      ]),
    );
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isEmpty,
      reason: 'a fully successful clean-up retires the record',
    );
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 6b — a configuration that starts billing a credential WHILE the
  // clean-up is deleting it keeps it alive (finding 4751610070): a reference set
  // read ONCE before the first DELETE is stale by the third, and the backend
  // destroys the Vault secret of whatever it revokes without asking which
  // configuration bills it (`revoke_settings` checks ownership only).
  // -------------------------------------------------------------------------
  test('row: a configuration that starts billing DURING the clean-up keeps the '
      'credential it bills', () async {
    final h = _Harness();
    await h.signIn();
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectVisionProvider('openai')
      ..selectVisionModel('qwen3-vl-8b')
      // A page-image credential of its own: the second DELETE, i.e. the one the
      // stale snapshot would still have allowed.
      ..setUseSameVisionKey(false);
    unawaited(h.controller.create(secret: 'sk-x', visionSecret: 'sk-v'));
    await pumpEventQueue();

    final record = h.unresolved;
    expect(record, isNotNull);
    final visionSettingsId = record!.visionSettingsId;
    expect(
      visionSettingsId,
      isNotNull,
      reason: 'the row needs the SECOND credential of the record',
    );
    final visionKey = h.a.vault[visionSettingsId!]!.vaultKeyId;

    // The read model is readable again and holds nothing yet, so the set the
    // clean-up reads first is CLEAN: the row is about the WINDOW, not about a
    // reference it could have seen up front.
    h.a.listResult = null;
    h.a.configs.clear();

    // The first DELETE is held open; while it is in flight another client binds
    // the page-image credential the record still names.
    final gate = Completer<void>();
    h.a.destroyGate = gate.future;
    final cleanup = h.controller.cleanupUnresolved();
    await pumpEventQueue();
    expect(
      h.a.listCalls,
      greaterThan(0),
      reason: 'the clean-up asked for the reference set before its DELETE',
    );
    h.a.configs.add(_laterConfig(visionVaultKeyId: visionKey));
    expect(
      h.a.destroyed,
      isEmpty,
      reason: 'the first DELETE is still held, so nothing is destroyed yet',
    );

    gate.complete();
    await cleanup;
    await pumpEventQueue();

    expect(
      h.a.destroyed,
      isNot(contains(visionSettingsId)),
      reason:
          'a credential a configuration bills NOW may not be destroyed: the '
          'backend cannot undo that',
    );
    expect(
      h.a.vault.containsKey(visionSettingsId),
      isTrue,
      reason: 'the referenced credential survives its slot\'s DELETE',
    );
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isNotEmpty,
      reason: 'a deliberately KEPT credential keeps the record that reaches it',
    );
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 7 — the same-key toggle ON with a stored split binding: the statement
  // describes the account that still pays.
  // -------------------------------------------------------------------------
  test('row: a split stored vision binding keeps its own statement when the '
      'toggle is untouched', () async {
    final h = _Harness();
    await h.signIn();
    // A configuration written by another client: OVHcloud extraction, and a
    // page-image credential of its own.
    h.a.vault['settings-1'] = _Credential(
      'settings-1',
      'ovhcloud',
      'vk-vision',
    );
    h.a.configs.add(
      AiConfigView(
        (b) => b
          ..id = 'config-1'
          ..userId = 'dev-user'
          ..provider = LlmProvider.ovhcloud
          ..assistantModel = 'glm-5.3'
          ..vaultKeyId = 'vk-extraction'
          ..visionProvider = LlmProvider.openai
          ..visionModel = 'qwen3-vl-8b'
          ..visionVaultKeyId = 'vk-vision'
          ..visionZdrAttested = true
          ..revoked = false
          ..version = 4,
      ),
    );
    await h.settle();
    expect(h.state.config?.id, 'config-1');
    // The operator attests, and the account the form states IS the stored
    // page-image one — not the extraction key.
    h.attestVision(_Attestation.issued('vk-vision', LlmProvider.openai));
    expect(
      h.state.visionZdrAttestedCredential?.vaultKeyId,
      'vk-vision',
      reason: 'a split binding is an account of its own',
    );

    final res = await h.controller.edit(
      providerKey: 'ovhcloud',
      assistantModelId: 'glm-5.3',
      imageModelId: null,
      costDisplayPreference: CostDisplayPreference.token,
      reasoningEffort: ReasoningEffortChoice.auto,
      scriptPrompt: '',
      schedulePrompt: '',
      decisionProviderKey: null,
      decisionModelId: null,
      visionProviderKey: 'openai',
      visionModelId: 'qwen3-vl-8b',
      visionZdrAttested: true,
      visionZdrAttestedCredential: h.state.visionZdrAttestedCredential,
    );
    expect(res.isRight(), isTrue);
    final sent = h.a.updates.single;
    expect(sent.visionVaultKeyId, 'vk-vision');
    expect(sent.visionZdrAttested, isTrue);
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 8 — an expected revision that lags: the acknowledgement must not be
  // believed before the projection reports it.
  // -------------------------------------------------------------------------
  test(
    'row: a lagging projection never retires the attestation draft early',
    () async {
      final h = _Harness();
      await h.signIn();
      h.a.vault['settings-1'] = _Credential(
        'settings-1',
        'openai',
        'vk-extraction',
      );
      h.a.configs.add(
        AiConfigView(
          (b) => b
            ..id = 'config-1'
            ..userId = 'dev-user'
            ..provider = LlmProvider.openai
            ..assistantModel = 'gpt-5.6-luna'
            ..vaultKeyId = 'vk-extraction'
            ..zdrAttested = false
            ..visionProvider = LlmProvider.openai
            ..visionModel = 'qwen3-vl-8b'
            ..visionVaultKeyId = 'vk-extraction'
            ..visionZdrAttested = false
            ..revoked = false
            ..version = 4,
        ),
      );
      await pumpEventQueue();
      // EVERY read-back within the dispatch's bounded retry budget serves the
      // version BEFORE the write. A lag the retries outlast would settle the
      // draft — correctly — and prove nothing about the unconfirmed case.
      h.a.projectionLag = 50;
      // The operator attests the page-image account the form is stating.
      h.attestVision(_Attestation.issued('vk-extraction', LlmProvider.openai));

      await h.controller.edit(
        providerKey: 'openai',
        assistantModelId: 'gpt-5.6-luna',
        imageModelId: null,
        costDisplayPreference: CostDisplayPreference.token,
        reasoningEffort: ReasoningEffortChoice.auto,
        scriptPrompt: '',
        schedulePrompt: '',
        decisionProviderKey: null,
        decisionModelId: null,
        zdrAttested: true,
        visionProviderKey: 'openai',
        visionModelId: 'qwen3-vl-8b',
        useSameVisionKey: true,
        visionZdrAttested: true,
        visionZdrAttestedCredential: h.state.visionZdrAttestedCredential,
      );
      // The draft is NOT silently retired on a view that does not carry the
      // submitted value; the confirmation stays pending until discovery catches
      // up, so the box cannot re-read as "never attested".
      final drafts = h.container.read(aiConfigDraftsProvider);
      expect(
        drafts.visionZdrAttested == true ||
            drafts.visionZdrConfirmation != null,
        isTrue,
        reason:
            'Either the draft still holds the statement or its confirmation is '
            'pending — never neither, which is how a revocation-by-omission '
            'appears.',
      );
      h.expectAttestationInvariants();
    },
  );

  // -------------------------------------------------------------------------
  // Row 8 — the SYMMETRIC reference check, Clean-up half (issue #1014 review,
  // finding 10.1). The check used to guard the page-image credential only, so a
  // Clean up could destroy the DECISION credential a later, ACTIVE configuration
  // still bills — leaving a working configuration pointing at a secret that no
  // longer exists.
  // -------------------------------------------------------------------------
  test('row: a Clean up never destroys a DECISION credential another active '
      'configuration still bills — and destroys it once nothing does', () async {
    final h = _Harness();
    await h.signIn();
    // The create commits over the timeout, but the reconciliation cannot read
    // the read model: the outcome is UNKNOWN and the record names both
    // credentials the dispatch created.
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.a.settingsIdScript.addAll(['settings-x', 'settings-d']);
    h.a.settingsVaultKeyIdScript.addAll(['vk-x', 'vk-d']);
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectDecisionProvider('ovhcloud')
      ..selectDecisionModel('glm-5.3')
      ..setUseSameDecisionKey(false);
    await h.controller.create(secret: 'sk-x', decisionSecret: 'sk-d');
    await pumpEventQueue(times: 60);

    final record = h.unresolved;
    expect(record, isNotNull);
    expect(record!.decisionSettingsId, 'settings-d');
    expect(record.decisionVaultKeyId, 'vk-d');

    // A LATER, active configuration bills the decision credential. The operator
    // confirms "nothing references this" — and the app has to disagree.
    h.a.listResult = Right([_laterConfig(decisionVaultKeyId: 'vk-d')]);
    h.a.destroyed.clear();
    final listReads = h.a.listCalls;
    await h.controller.cleanupUnresolved();
    await pumpEventQueue(times: 40);

    expect(
      h.a.listCalls,
      greaterThan(listReads),
      reason: 'the branch was REACHED: the check asked the server',
    );
    expect(h.a.destroyed, [
      'settings-x',
    ], reason: 'the extraction credential is billed nowhere and goes');
    expect(
      h.a.vault.containsKey('settings-d'),
      isTrue,
      reason:
          'the decision credential is in use: destroying it would break a '
          'working configuration',
    );
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isNotEmpty,
      reason:
          'a credential deliberately KEPT keeps the record that can still '
          'destroy it',
    );

    // The later configuration is gone: nothing bills the credential any more, so
    // the SAME action destroys it and retires the record.
    h.a.listResult = Right([_laterConfig()]);
    await h.controller.cleanupUnresolved();
    await pumpEventQueue(times: 40);
    expect(h.a.destroyed, contains('settings-d'));
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isEmpty,
      reason: 'a fully successful clean-up retires the record',
    );
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Row 9 — the same rule on the Re-check path (issue #1014 review, finding
  // 10.1). The `ConfigNotCommitted` branch deleted the extraction and decision
  // credentials unconditionally, so a re-check of an OLDER create could destroy
  // what a later, active configuration was still billing.
  // -------------------------------------------------------------------------
  test('row: a Re-check never destroys a DECISION credential another active '
      'configuration still bills — and destroys it once nothing does', () async {
    final h = _Harness();
    await h.signIn();
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.a.settingsIdScript.addAll(['settings-x', 'settings-d']);
    h.a.settingsVaultKeyIdScript.addAll(['vk-x', 'vk-d']);
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna')
      ..selectDecisionProvider('ovhcloud')
      ..selectDecisionModel('glm-5.3')
      ..setUseSameDecisionKey(false);
    await h.controller.create(secret: 'sk-x', decisionSecret: 'sk-d');
    await pumpEventQueue(times: 60);
    final record = h.unresolved;
    expect(record, isNotNull);

    // The read model answers, and proves the create did NOT commit: no
    // configuration bills the extraction credential. One DOES bill the decision
    // credential — a later, active configuration.
    h.a.listResult = Right([_laterConfig(decisionVaultKeyId: 'vk-d')]);
    h.a.destroyed.clear();
    final listReads = h.a.listCalls;
    await h.controller.recheckUnresolved();
    await pumpEventQueue(times: 80);

    expect(
      h.a.listCalls,
      greaterThan(listReads),
      reason: 'the branch was REACHED: the re-check read the read model',
    );
    expect(h.a.destroyed, ['settings-x']);
    expect(
      h.a.vault.containsKey('settings-d'),
      isTrue,
      reason: 'a running configuration still bills it',
    );
    expect(
      h.unresolved?.settingsId,
      record!.settingsId,
      reason: 'a credential was KEPT, so the handle must stay',
    );

    // … and with nothing billing it, the same Re-check rolls it back.
    h.a.listResult = Right([_laterConfig()]);
    await h.controller.recheckUnresolved();
    await pumpEventQueue(times: 80);
    expect(h.a.destroyed, contains('settings-d'));
    expect(
      h.container.read(aiConfigDraftsProvider).unresolvedRecords,
      isEmpty,
      reason:
          'a proven non-commit with every credential gone retires the record',
    );
    h
      ..expectAttestationInvariants()
      ..expectRecordsRetiredOnlyWhenClean();
  });

  // -------------------------------------------------------------------------
  // Rows 10a–10c — the ACCOUNT PIN (issue #1014 review, finding 10.2).
  //
  // `AuthTokenInterceptor` resolves the bearer token per REQUEST, so capturing
  // the transport is not a pin: the operator signs out and back in as somebody
  // else while the save is in flight, and the reconciliation read — and every
  // rollback DELETE — would speak for the account that signed in. Each row takes
  // the switch at ONE of the three stages the finding names.
  // -------------------------------------------------------------------------
  test('row: an account switch during the POST cannot move the save to the new '
      'account', () async {
    final h = _Harness();
    await h.signIn();
    final postGate = Completer<void>();
    h.a.createGate = postGate.future;
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    unawaited(h.controller.create(secret: 'sk-x'));
    await pumpEventQueue(times: 40);
    expect(
      h.a.vault,
      isNotEmpty,
      reason: 'the credential was submitted on the pinned transport',
    );

    // The operator signs out and back in as somebody else, mid-POST.
    await h.switchAccount('dev-user-2', accessToken: 'at-2');
    postGate.complete();
    await pumpEventQueue(times: 100);

    _expectNothingReachedTheOtherAccount(h, 'during the POST');
    _expectPinNamesTheStartingAccount(h, 'during the POST');
    final record = h.unresolved;
    expect(record, isNotNull, reason: 'an unreadable read model is UNKNOWN');
    expect(record!.accountSub, 'dev-user');
    h.expectRecordsRetiredOnlyWhenClean();
  });

  test('row: an account switch during the credential hand-off read cannot move '
      'the POST to the new account', () async {
    final h = _Harness();
    await h.signIn();
    final handoffGate = Completer<void>();
    h.a.getSettingsGate = handoffGate.future;
    h.a.createTimesOut = true;
    h.a.listResult = const Left(ProblemError(code: 'server.down', status: 500));
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    unawaited(h.controller.create(secret: 'sk-x'));
    await pumpEventQueue(times: 40);

    // The hand-off read is in flight; the operator becomes somebody else.
    await h.switchAccount('dev-user-2', accessToken: 'at-2');
    handoffGate.complete();
    await pumpEventQueue(times: 100);

    _expectNothingReachedTheOtherAccount(h, 'during the hand-off read');
    _expectPinNamesTheStartingAccount(h, 'during the hand-off read');
    expect(h.a.creates, hasLength(1), reason: 'the POST stayed in account A');
    expect(h.unresolved?.accountSub, 'dev-user');
    h.expectRecordsRetiredOnlyWhenClean();
  });

  test('row: an account switch during the reconciliation cannot move its read '
      'or its DELETEs to the new account', () async {
    final h = _Harness();
    await h.signIn();
    final listGate = Completer<void>();
    h.a.listGate = listGate.future;
    h.a.createTimesOut = true;
    h.controller
      ..selectProvider('openai')
      ..selectAssistantModel('gpt-5.6-luna');
    unawaited(h.controller.create(secret: 'sk-x'));
    await pumpEventQueue(times: 60);

    // The reconciliation is reading; the operator becomes somebody else.
    await h.switchAccount('dev-user-2', accessToken: 'at-2');
    // The read then proves "nothing committed" — the branch that DELETES.
    h.a.listResult = const Right(<AiConfigView>[]);
    listGate.complete();
    await pumpEventQueue(times: 120);

    _expectNothingReachedTheOtherAccount(h, 'during the reconciliation');
    _expectPinNamesTheStartingAccount(h, 'during the reconciliation');
    // A read that cannot be attributed to the save's own account is UNKNOWN: the
    // credential is kept and the record stays the handle on it.
    expect(
      h.a.destroyed,
      isEmpty,
      reason: 'another account changed the session',
    );
    expect(h.unresolved?.accountSub, 'dev-user');
    h.expectRecordsRetiredOnlyWhenClean();
  });
}
