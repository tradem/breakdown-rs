// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'ai_import_providers.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// AI-import **configuration** repository: owns the discovery, credential
/// hand-off, config CRUD and rollback routes (task 1.1).

@ProviderFor(aiConfigRepository)
final aiConfigRepositoryProvider = AiConfigRepositoryProvider._();

/// AI-import **configuration** repository: owns the discovery, credential
/// hand-off, config CRUD and rollback routes (task 1.1).

final class AiConfigRepositoryProvider
    extends
        $FunctionalProvider<
          AiConfigRepository,
          AiConfigRepository,
          AiConfigRepository
        >
    with $Provider<AiConfigRepository> {
  /// AI-import **configuration** repository: owns the discovery, credential
  /// hand-off, config CRUD and rollback routes (task 1.1).
  AiConfigRepositoryProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiConfigRepositoryProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiConfigRepositoryHash();

  @$internal
  @override
  $ProviderElement<AiConfigRepository> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  AiConfigRepository create(Ref ref) {
    return aiConfigRepository(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AiConfigRepository value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AiConfigRepository>(value),
    );
  }
}

String _$aiConfigRepositoryHash() =>
    r'8e196cfd9e8f3835fe747367bbc8ce202b395174';

/// How ONE dispatch's transport is pinned to the account it started for (issue
/// #1014 review, finding 10.2).
///
/// A provider rather than a direct call so the pin is a single named decision
/// that a test can bind to a fake per account: the interceptor resolves the
/// bearer token per REQUEST, so a sign-out/sign-in while a save is in flight
/// would otherwise move its reconciliation read and its rollback DELETEs to the
/// new account.

@ProviderFor(aiConfigTransportPin)
final aiConfigTransportPinProvider = AiConfigTransportPinProvider._();

/// How ONE dispatch's transport is pinned to the account it started for (issue
/// #1014 review, finding 10.2).
///
/// A provider rather than a direct call so the pin is a single named decision
/// that a test can bind to a fake per account: the interceptor resolves the
/// bearer token per REQUEST, so a sign-out/sign-in while a save is in flight
/// would otherwise move its reconciliation read and its rollback DELETEs to the
/// new account.

final class AiConfigTransportPinProvider
    extends
        $FunctionalProvider<
          AiConfigTransportPin,
          AiConfigTransportPin,
          AiConfigTransportPin
        >
    with $Provider<AiConfigTransportPin> {
  /// How ONE dispatch's transport is pinned to the account it started for (issue
  /// #1014 review, finding 10.2).
  ///
  /// A provider rather than a direct call so the pin is a single named decision
  /// that a test can bind to a fake per account: the interceptor resolves the
  /// bearer token per REQUEST, so a sign-out/sign-in while a save is in flight
  /// would otherwise move its reconciliation read and its rollback DELETEs to the
  /// new account.
  AiConfigTransportPinProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiConfigTransportPinProvider',
        isAutoDispose: false,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiConfigTransportPinHash();

  @$internal
  @override
  $ProviderElement<AiConfigTransportPin> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  AiConfigTransportPin create(Ref ref) {
    return aiConfigTransportPin(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AiConfigTransportPin value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AiConfigTransportPin>(value),
    );
  }
}

String _$aiConfigTransportPinHash() =>
    r'a28e85968e630d523f8a953a376cbcfaacb3f347';

/// AI-import **workflow** repository: owns the raw-body uploads, job
/// status, preview and apply routes plus the Drift job cache (tasks
/// 1.2/1.4).

@ProviderFor(aiImportRepository)
final aiImportRepositoryProvider = AiImportRepositoryProvider._();

/// AI-import **workflow** repository: owns the raw-body uploads, job
/// status, preview and apply routes plus the Drift job cache (tasks
/// 1.2/1.4).

final class AiImportRepositoryProvider
    extends
        $FunctionalProvider<
          AiImportRepository,
          AiImportRepository,
          AiImportRepository
        >
    with $Provider<AiImportRepository> {
  /// AI-import **workflow** repository: owns the raw-body uploads, job
  /// status, preview and apply routes plus the Drift job cache (tasks
  /// 1.2/1.4).
  AiImportRepositoryProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiImportRepositoryProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiImportRepositoryHash();

  @$internal
  @override
  $ProviderElement<AiImportRepository> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  AiImportRepository create(Ref ref) {
    return aiImportRepository(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AiImportRepository value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AiImportRepository>(value),
    );
  }
}

String _$aiImportRepositoryHash() =>
    r'90fd00af647f7b508b5511460868546341aef2bc';

/// The caller's configured AI naming for the About-AI disclosure screen
/// (EU AI Act Art. 50, issue #538): provider + assistant model — NON-secret
/// wire values only (never the vault reference, never prompt texts). `null`
/// when no configuration exists or discovery fails: the disclosure screen
/// renders its honest "unconfigured" state and NEVER invents a name.
///
/// The list contract only guarantees NEWEST-FIRST ordering, so a revoked
/// configuration can head the list while an active one follows. Revoked
/// entries are filtered before the first pick — otherwise the disclosure
/// could name a configuration the caller can no longer use.

@ProviderFor(configuredAiNaming)
final configuredAiNamingProvider = ConfiguredAiNamingProvider._();

/// The caller's configured AI naming for the About-AI disclosure screen
/// (EU AI Act Art. 50, issue #538): provider + assistant model — NON-secret
/// wire values only (never the vault reference, never prompt texts). `null`
/// when no configuration exists or discovery fails: the disclosure screen
/// renders its honest "unconfigured" state and NEVER invents a name.
///
/// The list contract only guarantees NEWEST-FIRST ordering, so a revoked
/// configuration can head the list while an active one follows. Revoked
/// entries are filtered before the first pick — otherwise the disclosure
/// could name a configuration the caller can no longer use.

final class ConfiguredAiNamingProvider
    extends
        $FunctionalProvider<
          AsyncValue<AiConfigView?>,
          AiConfigView?,
          FutureOr<AiConfigView?>
        >
    with $FutureModifier<AiConfigView?>, $FutureProvider<AiConfigView?> {
  /// The caller's configured AI naming for the About-AI disclosure screen
  /// (EU AI Act Art. 50, issue #538): provider + assistant model — NON-secret
  /// wire values only (never the vault reference, never prompt texts). `null`
  /// when no configuration exists or discovery fails: the disclosure screen
  /// renders its honest "unconfigured" state and NEVER invents a name.
  ///
  /// The list contract only guarantees NEWEST-FIRST ordering, so a revoked
  /// configuration can head the list while an active one follows. Revoked
  /// entries are filtered before the first pick — otherwise the disclosure
  /// could name a configuration the caller can no longer use.
  ConfiguredAiNamingProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'configuredAiNamingProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$configuredAiNamingHash();

  @$internal
  @override
  $FutureProviderElement<AiConfigView?> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<AiConfigView?> create(Ref ref) {
    return configuredAiNaming(ref);
  }
}

String _$configuredAiNamingHash() =>
    r'24b9281d35b1453eab89501a3d0c638ac85dc30d';

/// The active configuration's preferred primary cost display metric
/// (issue #675): `energy` switches the compact jobs-list badge and the
/// job-detail primary figure to the energy cost where one exists;
/// anything else (including a failed or absent configuration — the list
/// read is shared with [configuredAiNaming], so no extra call is made)
/// degrades to the `token` default.

@ProviderFor(aiCostDisplayPreference)
final aiCostDisplayPreferenceProvider = AiCostDisplayPreferenceProvider._();

/// The active configuration's preferred primary cost display metric
/// (issue #675): `energy` switches the compact jobs-list badge and the
/// job-detail primary figure to the energy cost where one exists;
/// anything else (including a failed or absent configuration — the list
/// read is shared with [configuredAiNaming], so no extra call is made)
/// degrades to the `token` default.

final class AiCostDisplayPreferenceProvider
    extends
        $FunctionalProvider<
          CostDisplayPreference,
          CostDisplayPreference,
          CostDisplayPreference
        >
    with $Provider<CostDisplayPreference> {
  /// The active configuration's preferred primary cost display metric
  /// (issue #675): `energy` switches the compact jobs-list badge and the
  /// job-detail primary figure to the energy cost where one exists;
  /// anything else (including a failed or absent configuration — the list
  /// read is shared with [configuredAiNaming], so no extra call is made)
  /// degrades to the `token` default.
  AiCostDisplayPreferenceProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiCostDisplayPreferenceProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiCostDisplayPreferenceHash();

  @$internal
  @override
  $ProviderElement<CostDisplayPreference> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  CostDisplayPreference create(Ref ref) {
    return aiCostDisplayPreference(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(CostDisplayPreference value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<CostDisplayPreference>(value),
    );
  }
}

String _$aiCostDisplayPreferenceHash() =>
    r'38278ba317b06152aebfa27b07c6fa0680875fe9';
