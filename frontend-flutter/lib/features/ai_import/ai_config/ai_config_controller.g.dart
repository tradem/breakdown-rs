// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'ai_config_controller.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// List-first config discovery (D2): `GET /v1/ai-import/config` (the
/// caller's configs, newest-first) is authoritative. Tests override this
/// seam.
///
/// AUTHZ-GATE (issue #816): a RESOLVED denial of the global credential
/// predicate short-circuits here — the single place the read is dispatched —
/// so no request leaves the device for a caller the server would refuse. This
/// is the exact mirror that was impossible before the capability route
/// existed; it is checked at DISPATCH time, `ref.read` rather than
/// `ref.watch`, because a late capability answer must not rebuild this
/// provider (that would re-dispatch a read that already went out).
///
/// Only a resolved `false` denies. A pending or failed capability read is
/// UNKNOWN: the request proceeds and the server stays authoritative — an
/// unknown capability must never be reported as "no permission".

@ProviderFor(aiConfigDiscovery)
final aiConfigDiscoveryProvider = AiConfigDiscoveryProvider._();

/// List-first config discovery (D2): `GET /v1/ai-import/config` (the
/// caller's configs, newest-first) is authoritative. Tests override this
/// seam.
///
/// AUTHZ-GATE (issue #816): a RESOLVED denial of the global credential
/// predicate short-circuits here — the single place the read is dispatched —
/// so no request leaves the device for a caller the server would refuse. This
/// is the exact mirror that was impossible before the capability route
/// existed; it is checked at DISPATCH time, `ref.read` rather than
/// `ref.watch`, because a late capability answer must not rebuild this
/// provider (that would re-dispatch a read that already went out).
///
/// Only a resolved `false` denies. A pending or failed capability read is
/// UNKNOWN: the request proceeds and the server stays authoritative — an
/// unknown capability must never be reported as "no permission".

final class AiConfigDiscoveryProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<List<AiConfigView>>>,
          Result<List<AiConfigView>>,
          FutureOr<Result<List<AiConfigView>>>
        >
    with
        $FutureModifier<Result<List<AiConfigView>>>,
        $FutureProvider<Result<List<AiConfigView>>> {
  /// List-first config discovery (D2): `GET /v1/ai-import/config` (the
  /// caller's configs, newest-first) is authoritative. Tests override this
  /// seam.
  ///
  /// AUTHZ-GATE (issue #816): a RESOLVED denial of the global credential
  /// predicate short-circuits here — the single place the read is dispatched —
  /// so no request leaves the device for a caller the server would refuse. This
  /// is the exact mirror that was impossible before the capability route
  /// existed; it is checked at DISPATCH time, `ref.read` rather than
  /// `ref.watch`, because a late capability answer must not rebuild this
  /// provider (that would re-dispatch a read that already went out).
  ///
  /// Only a resolved `false` denies. A pending or failed capability read is
  /// UNKNOWN: the request proceeds and the server stays authoritative — an
  /// unknown capability must never be reported as "no permission".
  AiConfigDiscoveryProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiConfigDiscoveryProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiConfigDiscoveryHash();

  @$internal
  @override
  $FutureProviderElement<Result<List<AiConfigView>>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<List<AiConfigView>>> create(Ref ref) {
    return aiConfigDiscovery(ref);
  }
}

String _$aiConfigDiscoveryHash() => r'6ed45a4b0b5e702e02b194d33998cbcb9c545854';

/// The caller's provider health + budget (issue #942 W4):
/// `GET /v1/ai-import/providers/{provider}/health`.
///
/// **Deliberately a second provider, not an extension of
/// [aiConfigReachabilityProvider].** That one answers "did the BACKEND answer"
/// (`GET /v1/health`) and drives the Settings entry; this one answers "is MY
/// provider account usable right now" and never influences the backend claim.
/// Merging them would resurrect the exact defect #942 F5 recorded: a stalled or
/// unpaid provider rendered as "Backend noch nicht erreichbar".
///
/// AUTHZ-GATE (issue #816, mirror of [aiConfigDiscovery]): a RESOLVED denial of
/// the global credential predicate short-circuits here — the single place this
/// read is dispatched — so no request leaves the device for a caller the server
/// would refuse. Only a resolved `false` denies; a pending or failed capability
/// read is UNKNOWN and the request proceeds (an unknown answer is never a
/// denial).
///
/// `family` so the screen can read the extraction provider and a distinct
/// decision provider independently; each entry is auto-disposed with its card.

@ProviderFor(aiProviderHealth)
final aiProviderHealthProvider = AiProviderHealthFamily._();

/// The caller's provider health + budget (issue #942 W4):
/// `GET /v1/ai-import/providers/{provider}/health`.
///
/// **Deliberately a second provider, not an extension of
/// [aiConfigReachabilityProvider].** That one answers "did the BACKEND answer"
/// (`GET /v1/health`) and drives the Settings entry; this one answers "is MY
/// provider account usable right now" and never influences the backend claim.
/// Merging them would resurrect the exact defect #942 F5 recorded: a stalled or
/// unpaid provider rendered as "Backend noch nicht erreichbar".
///
/// AUTHZ-GATE (issue #816, mirror of [aiConfigDiscovery]): a RESOLVED denial of
/// the global credential predicate short-circuits here — the single place this
/// read is dispatched — so no request leaves the device for a caller the server
/// would refuse. Only a resolved `false` denies; a pending or failed capability
/// read is UNKNOWN and the request proceeds (an unknown answer is never a
/// denial).
///
/// `family` so the screen can read the extraction provider and a distinct
/// decision provider independently; each entry is auto-disposed with its card.

final class AiProviderHealthProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<AiProviderHealthView>>,
          Result<AiProviderHealthView>,
          FutureOr<Result<AiProviderHealthView>>
        >
    with
        $FutureModifier<Result<AiProviderHealthView>>,
        $FutureProvider<Result<AiProviderHealthView>> {
  /// The caller's provider health + budget (issue #942 W4):
  /// `GET /v1/ai-import/providers/{provider}/health`.
  ///
  /// **Deliberately a second provider, not an extension of
  /// [aiConfigReachabilityProvider].** That one answers "did the BACKEND answer"
  /// (`GET /v1/health`) and drives the Settings entry; this one answers "is MY
  /// provider account usable right now" and never influences the backend claim.
  /// Merging them would resurrect the exact defect #942 F5 recorded: a stalled or
  /// unpaid provider rendered as "Backend noch nicht erreichbar".
  ///
  /// AUTHZ-GATE (issue #816, mirror of [aiConfigDiscovery]): a RESOLVED denial of
  /// the global credential predicate short-circuits here — the single place this
  /// read is dispatched — so no request leaves the device for a caller the server
  /// would refuse. Only a resolved `false` denies; a pending or failed capability
  /// read is UNKNOWN and the request proceeds (an unknown answer is never a
  /// denial).
  ///
  /// `family` so the screen can read the extraction provider and a distinct
  /// decision provider independently; each entry is auto-disposed with its card.
  AiProviderHealthProvider._({
    required AiProviderHealthFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'aiProviderHealthProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$aiProviderHealthHash();

  @override
  String toString() {
    return r'aiProviderHealthProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $FutureProviderElement<Result<AiProviderHealthView>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<AiProviderHealthView>> create(Ref ref) {
    final argument = this.argument as String;
    return aiProviderHealth(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is AiProviderHealthProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$aiProviderHealthHash() => r'6c6bd3c917af3c510b50953a5353ffb18c247027';

/// The caller's provider health + budget (issue #942 W4):
/// `GET /v1/ai-import/providers/{provider}/health`.
///
/// **Deliberately a second provider, not an extension of
/// [aiConfigReachabilityProvider].** That one answers "did the BACKEND answer"
/// (`GET /v1/health`) and drives the Settings entry; this one answers "is MY
/// provider account usable right now" and never influences the backend claim.
/// Merging them would resurrect the exact defect #942 F5 recorded: a stalled or
/// unpaid provider rendered as "Backend noch nicht erreichbar".
///
/// AUTHZ-GATE (issue #816, mirror of [aiConfigDiscovery]): a RESOLVED denial of
/// the global credential predicate short-circuits here — the single place this
/// read is dispatched — so no request leaves the device for a caller the server
/// would refuse. Only a resolved `false` denies; a pending or failed capability
/// read is UNKNOWN and the request proceeds (an unknown answer is never a
/// denial).
///
/// `family` so the screen can read the extraction provider and a distinct
/// decision provider independently; each entry is auto-disposed with its card.

final class AiProviderHealthFamily extends $Family
    with
        $FunctionalFamilyOverride<
          FutureOr<Result<AiProviderHealthView>>,
          String
        > {
  AiProviderHealthFamily._()
    : super(
        retry: null,
        name: r'aiProviderHealthProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The caller's provider health + budget (issue #942 W4):
  /// `GET /v1/ai-import/providers/{provider}/health`.
  ///
  /// **Deliberately a second provider, not an extension of
  /// [aiConfigReachabilityProvider].** That one answers "did the BACKEND answer"
  /// (`GET /v1/health`) and drives the Settings entry; this one answers "is MY
  /// provider account usable right now" and never influences the backend claim.
  /// Merging them would resurrect the exact defect #942 F5 recorded: a stalled or
  /// unpaid provider rendered as "Backend noch nicht erreichbar".
  ///
  /// AUTHZ-GATE (issue #816, mirror of [aiConfigDiscovery]): a RESOLVED denial of
  /// the global credential predicate short-circuits here — the single place this
  /// read is dispatched — so no request leaves the device for a caller the server
  /// would refuse. Only a resolved `false` denies; a pending or failed capability
  /// read is UNKNOWN and the request proceeds (an unknown answer is never a
  /// denial).
  ///
  /// `family` so the screen can read the extraction provider and a distinct
  /// decision provider independently; each entry is auto-disposed with its card.

  AiProviderHealthProvider call(String providerKey) =>
      AiProviderHealthProvider._(argument: providerKey, from: this);

  @override
  String toString() => r'aiProviderHealthProvider';
}

/// The remembered hand-off state for the authenticated subject (task 1.3).

@ProviderFor(aiImportHandoff)
final aiImportHandoffProvider = AiImportHandoffProvider._();

/// The remembered hand-off state for the authenticated subject (task 1.3).

final class AiImportHandoffProvider
    extends
        $FunctionalProvider<
          AsyncValue<AiImportHandoffState>,
          AiImportHandoffState,
          FutureOr<AiImportHandoffState>
        >
    with
        $FutureModifier<AiImportHandoffState>,
        $FutureProvider<AiImportHandoffState> {
  /// The remembered hand-off state for the authenticated subject (task 1.3).
  AiImportHandoffProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiImportHandoffProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiImportHandoffHash();

  @$internal
  @override
  $FutureProviderElement<AiImportHandoffState> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<AiImportHandoffState> create(Ref ref) {
    return aiImportHandoff(ref);
  }
}

String _$aiImportHandoffHash() => r'1a2a6a11e23e2696fdc421ad0a0472507db9e0e5';

/// Provider/model discovery (D7): the curated catalog from the routes —
/// no hardcoded ids. Every [AiProviderInfo] carries the backend-decided
/// `decisionCapable` capability (issue #736), so the Decision provider
/// picker reads the decision-capable set from THIS route rather than
/// mirroring it as a client-side allowlist. A 404 (AI import disabled) or
/// a transport failure degrades honestly in the screen.

@ProviderFor(aiProviders)
final aiProvidersProvider = AiProvidersProvider._();

/// Provider/model discovery (D7): the curated catalog from the routes —
/// no hardcoded ids. Every [AiProviderInfo] carries the backend-decided
/// `decisionCapable` capability (issue #736), so the Decision provider
/// picker reads the decision-capable set from THIS route rather than
/// mirroring it as a client-side allowlist. A 404 (AI import disabled) or
/// a transport failure degrades honestly in the screen.

final class AiProvidersProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<List<AiProviderInfo>>>,
          Result<List<AiProviderInfo>>,
          FutureOr<Result<List<AiProviderInfo>>>
        >
    with
        $FutureModifier<Result<List<AiProviderInfo>>>,
        $FutureProvider<Result<List<AiProviderInfo>>> {
  /// Provider/model discovery (D7): the curated catalog from the routes —
  /// no hardcoded ids. Every [AiProviderInfo] carries the backend-decided
  /// `decisionCapable` capability (issue #736), so the Decision provider
  /// picker reads the decision-capable set from THIS route rather than
  /// mirroring it as a client-side allowlist. A 404 (AI import disabled) or
  /// a transport failure degrades honestly in the screen.
  AiProvidersProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiProvidersProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiProvidersHash();

  @$internal
  @override
  $FutureProviderElement<Result<List<AiProviderInfo>>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<List<AiProviderInfo>>> create(Ref ref) {
    return aiProviders(ref);
  }
}

String _$aiProvidersHash() => r'1df616f5d772d91244a449d758d423fd2b4d6e15';

/// The selected provider's model set. A 422 (unknown provider) surfaces
/// as `Err` — the "provider unavailable" degradation.

@ProviderFor(aiProviderModels)
final aiProviderModelsProvider = AiProviderModelsFamily._();

/// The selected provider's model set. A 422 (unknown provider) surfaces
/// as `Err` — the "provider unavailable" degradation.

final class AiProviderModelsProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<List<ModelInfo>>>,
          Result<List<ModelInfo>>,
          FutureOr<Result<List<ModelInfo>>>
        >
    with
        $FutureModifier<Result<List<ModelInfo>>>,
        $FutureProvider<Result<List<ModelInfo>>> {
  /// The selected provider's model set. A 422 (unknown provider) surfaces
  /// as `Err` — the "provider unavailable" degradation.
  AiProviderModelsProvider._({
    required AiProviderModelsFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'aiProviderModelsProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$aiProviderModelsHash();

  @override
  String toString() {
    return r'aiProviderModelsProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $FutureProviderElement<Result<List<ModelInfo>>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<List<ModelInfo>>> create(Ref ref) {
    final argument = this.argument as String;
    return aiProviderModels(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is AiProviderModelsProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$aiProviderModelsHash() => r'd63717e301875b30e2feedda8f7d4294df8513fe';

/// The selected provider's model set. A 422 (unknown provider) surfaces
/// as `Err` — the "provider unavailable" degradation.

final class AiProviderModelsFamily extends $Family
    with $FunctionalFamilyOverride<FutureOr<Result<List<ModelInfo>>>, String> {
  AiProviderModelsFamily._()
    : super(
        retry: null,
        name: r'aiProviderModelsProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The selected provider's model set. A 422 (unknown provider) surfaces
  /// as `Err` — the "provider unavailable" degradation.

  AiProviderModelsProvider call(String key) =>
      AiProviderModelsProvider._(argument: key, from: this);

  @override
  String toString() => r'aiProviderModelsProvider';
}

/// The selected DECISION provider's curated model set (issue #731):
/// `GET /v1/ai-import/providers/{key}/decision-models` — a distinct route
/// and catalog from [aiProviderModels] (the provider's decision ids such as
/// `clef-flash`/`clef`, never its extraction list). Same 422 → "provider
/// unavailable" degradation as the assistant picker.

@ProviderFor(aiDecisionProviderModels)
final aiDecisionProviderModelsProvider = AiDecisionProviderModelsFamily._();

/// The selected DECISION provider's curated model set (issue #731):
/// `GET /v1/ai-import/providers/{key}/decision-models` — a distinct route
/// and catalog from [aiProviderModels] (the provider's decision ids such as
/// `clef-flash`/`clef`, never its extraction list). Same 422 → "provider
/// unavailable" degradation as the assistant picker.

final class AiDecisionProviderModelsProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<List<ModelInfo>>>,
          Result<List<ModelInfo>>,
          FutureOr<Result<List<ModelInfo>>>
        >
    with
        $FutureModifier<Result<List<ModelInfo>>>,
        $FutureProvider<Result<List<ModelInfo>>> {
  /// The selected DECISION provider's curated model set (issue #731):
  /// `GET /v1/ai-import/providers/{key}/decision-models` — a distinct route
  /// and catalog from [aiProviderModels] (the provider's decision ids such as
  /// `clef-flash`/`clef`, never its extraction list). Same 422 → "provider
  /// unavailable" degradation as the assistant picker.
  AiDecisionProviderModelsProvider._({
    required AiDecisionProviderModelsFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'aiDecisionProviderModelsProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$aiDecisionProviderModelsHash();

  @override
  String toString() {
    return r'aiDecisionProviderModelsProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $FutureProviderElement<Result<List<ModelInfo>>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<List<ModelInfo>>> create(Ref ref) {
    final argument = this.argument as String;
    return aiDecisionProviderModels(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is AiDecisionProviderModelsProvider &&
        other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$aiDecisionProviderModelsHash() =>
    r'881b663170c67fae9289d85cfee5aeb66c541f70';

/// The selected DECISION provider's curated model set (issue #731):
/// `GET /v1/ai-import/providers/{key}/decision-models` — a distinct route
/// and catalog from [aiProviderModels] (the provider's decision ids such as
/// `clef-flash`/`clef`, never its extraction list). Same 422 → "provider
/// unavailable" degradation as the assistant picker.

final class AiDecisionProviderModelsFamily extends $Family
    with $FunctionalFamilyOverride<FutureOr<Result<List<ModelInfo>>>, String> {
  AiDecisionProviderModelsFamily._()
    : super(
        retry: null,
        name: r'aiDecisionProviderModelsProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The selected DECISION provider's curated model set (issue #731):
  /// `GET /v1/ai-import/providers/{key}/decision-models` — a distinct route
  /// and catalog from [aiProviderModels] (the provider's decision ids such as
  /// `clef-flash`/`clef`, never its extraction list). Same 422 → "provider
  /// unavailable" degradation as the assistant picker.

  AiDecisionProviderModelsProvider call(String key) =>
      AiDecisionProviderModelsProvider._(argument: key, from: this);

  @override
  String toString() => r'aiDecisionProviderModelsProvider';
}

/// The selected provider's curated IMAGE-generation model set (issue #732):
/// `GET /v1/ai-import/providers/{key}/image-models` — a distinct route and
/// catalog from [aiProviderModels] (e.g. `gemini-*-image`/`gpt-image-*`,
/// empty for text-only providers). Same 422 → "provider unavailable"
/// degradation as the assistant picker.

@ProviderFor(aiImageProviderModels)
final aiImageProviderModelsProvider = AiImageProviderModelsFamily._();

/// The selected provider's curated IMAGE-generation model set (issue #732):
/// `GET /v1/ai-import/providers/{key}/image-models` — a distinct route and
/// catalog from [aiProviderModels] (e.g. `gemini-*-image`/`gpt-image-*`,
/// empty for text-only providers). Same 422 → "provider unavailable"
/// degradation as the assistant picker.

final class AiImageProviderModelsProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<List<ModelInfo>>>,
          Result<List<ModelInfo>>,
          FutureOr<Result<List<ModelInfo>>>
        >
    with
        $FutureModifier<Result<List<ModelInfo>>>,
        $FutureProvider<Result<List<ModelInfo>>> {
  /// The selected provider's curated IMAGE-generation model set (issue #732):
  /// `GET /v1/ai-import/providers/{key}/image-models` — a distinct route and
  /// catalog from [aiProviderModels] (e.g. `gemini-*-image`/`gpt-image-*`,
  /// empty for text-only providers). Same 422 → "provider unavailable"
  /// degradation as the assistant picker.
  AiImageProviderModelsProvider._({
    required AiImageProviderModelsFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'aiImageProviderModelsProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$aiImageProviderModelsHash();

  @override
  String toString() {
    return r'aiImageProviderModelsProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $FutureProviderElement<Result<List<ModelInfo>>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<List<ModelInfo>>> create(Ref ref) {
    final argument = this.argument as String;
    return aiImageProviderModels(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is AiImageProviderModelsProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$aiImageProviderModelsHash() =>
    r'adb673bc4e7fa99f71066ec1134f8b643d43f09c';

/// The selected provider's curated IMAGE-generation model set (issue #732):
/// `GET /v1/ai-import/providers/{key}/image-models` — a distinct route and
/// catalog from [aiProviderModels] (e.g. `gemini-*-image`/`gpt-image-*`,
/// empty for text-only providers). Same 422 → "provider unavailable"
/// degradation as the assistant picker.

final class AiImageProviderModelsFamily extends $Family
    with $FunctionalFamilyOverride<FutureOr<Result<List<ModelInfo>>>, String> {
  AiImageProviderModelsFamily._()
    : super(
        retry: null,
        name: r'aiImageProviderModelsProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The selected provider's curated IMAGE-generation model set (issue #732):
  /// `GET /v1/ai-import/providers/{key}/image-models` — a distinct route and
  /// catalog from [aiProviderModels] (e.g. `gemini-*-image`/`gpt-image-*`,
  /// empty for text-only providers). Same 422 → "provider unavailable"
  /// degradation as the assistant picker.

  AiImageProviderModelsProvider call(String key) =>
      AiImageProviderModelsProvider._(argument: key, from: this);

  @override
  String toString() => r'aiImageProviderModelsProvider';
}

/// The selected VISION provider's curated page-image model set (issue #1014):
/// `GET /v1/ai-import/providers/{key}/vision-models` — a distinct route and
/// catalog from [aiProviderModels], [aiDecisionProviderModels] and
/// [aiImageProviderModels]. A provider whose vision catalogue this workspace
/// cannot verify serves an EMPTY 200 list, so the picker collapses to
/// "— keine —" instead of offering the assistant (text) list — the #732 bug
/// class this route exists to prevent.

@ProviderFor(aiVisionProviderModels)
final aiVisionProviderModelsProvider = AiVisionProviderModelsFamily._();

/// The selected VISION provider's curated page-image model set (issue #1014):
/// `GET /v1/ai-import/providers/{key}/vision-models` — a distinct route and
/// catalog from [aiProviderModels], [aiDecisionProviderModels] and
/// [aiImageProviderModels]. A provider whose vision catalogue this workspace
/// cannot verify serves an EMPTY 200 list, so the picker collapses to
/// "— keine —" instead of offering the assistant (text) list — the #732 bug
/// class this route exists to prevent.

final class AiVisionProviderModelsProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<List<ModelInfo>>>,
          Result<List<ModelInfo>>,
          FutureOr<Result<List<ModelInfo>>>
        >
    with
        $FutureModifier<Result<List<ModelInfo>>>,
        $FutureProvider<Result<List<ModelInfo>>> {
  /// The selected VISION provider's curated page-image model set (issue #1014):
  /// `GET /v1/ai-import/providers/{key}/vision-models` — a distinct route and
  /// catalog from [aiProviderModels], [aiDecisionProviderModels] and
  /// [aiImageProviderModels]. A provider whose vision catalogue this workspace
  /// cannot verify serves an EMPTY 200 list, so the picker collapses to
  /// "— keine —" instead of offering the assistant (text) list — the #732 bug
  /// class this route exists to prevent.
  AiVisionProviderModelsProvider._({
    required AiVisionProviderModelsFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'aiVisionProviderModelsProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$aiVisionProviderModelsHash();

  @override
  String toString() {
    return r'aiVisionProviderModelsProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $FutureProviderElement<Result<List<ModelInfo>>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<List<ModelInfo>>> create(Ref ref) {
    final argument = this.argument as String;
    return aiVisionProviderModels(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is AiVisionProviderModelsProvider &&
        other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$aiVisionProviderModelsHash() =>
    r'69ef2c76c89dc71a7ed9995dcccac1744782beb7';

/// The selected VISION provider's curated page-image model set (issue #1014):
/// `GET /v1/ai-import/providers/{key}/vision-models` — a distinct route and
/// catalog from [aiProviderModels], [aiDecisionProviderModels] and
/// [aiImageProviderModels]. A provider whose vision catalogue this workspace
/// cannot verify serves an EMPTY 200 list, so the picker collapses to
/// "— keine —" instead of offering the assistant (text) list — the #732 bug
/// class this route exists to prevent.

final class AiVisionProviderModelsFamily extends $Family
    with $FunctionalFamilyOverride<FutureOr<Result<List<ModelInfo>>>, String> {
  AiVisionProviderModelsFamily._()
    : super(
        retry: null,
        name: r'aiVisionProviderModelsProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The selected VISION provider's curated page-image model set (issue #1014):
  /// `GET /v1/ai-import/providers/{key}/vision-models` — a distinct route and
  /// catalog from [aiProviderModels], [aiDecisionProviderModels] and
  /// [aiImageProviderModels]. A provider whose vision catalogue this workspace
  /// cannot verify serves an EMPTY 200 list, so the picker collapses to
  /// "— keine —" instead of offering the assistant (text) list — the #732 bug
  /// class this route exists to prevent.

  AiVisionProviderModelsProvider call(String key) =>
      AiVisionProviderModelsProvider._(argument: key, from: this);

  @override
  String toString() => r'aiVisionProviderModelsProvider';
}

/// `GET /v1/ai-import/defaults` (issue #471): the deployment's single-source
/// prompt defaults (script/schedule). Feeds the first-run prompt prefill; a
/// failure degrades to empty editable fields — never a blocking error state.

@ProviderFor(aiImportDefaults)
final aiImportDefaultsProvider = AiImportDefaultsProvider._();

/// `GET /v1/ai-import/defaults` (issue #471): the deployment's single-source
/// prompt defaults (script/schedule). Feeds the first-run prompt prefill; a
/// failure degrades to empty editable fields — never a blocking error state.

final class AiImportDefaultsProvider
    extends
        $FunctionalProvider<
          AsyncValue<Result<AiImportDefaults>>,
          Result<AiImportDefaults>,
          FutureOr<Result<AiImportDefaults>>
        >
    with
        $FutureModifier<Result<AiImportDefaults>>,
        $FutureProvider<Result<AiImportDefaults>> {
  /// `GET /v1/ai-import/defaults` (issue #471): the deployment's single-source
  /// prompt defaults (script/schedule). Feeds the first-run prompt prefill; a
  /// failure degrades to empty editable fields — never a blocking error state.
  AiImportDefaultsProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiImportDefaultsProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiImportDefaultsHash();

  @$internal
  @override
  $FutureProviderElement<Result<AiImportDefaults>> $createElement(
    $ProviderPointer pointer,
  ) => $FutureProviderElement(pointer);

  @override
  FutureOr<Result<AiImportDefaults>> create(Ref ref) {
    return aiImportDefaults(ref);
  }
}

String _$aiImportDefaultsHash() => r'b42dfb5a680edab5795ea1578af6e966512cd5bd';

/// Ephemeral draft store: mutations go through [mutate] so watchers (the
/// controller's build) rebuild on every draft change.

@ProviderFor(AiConfigDrafts)
final aiConfigDraftsProvider = AiConfigDraftsProvider._();

/// Ephemeral draft store: mutations go through [mutate] so watchers (the
/// controller's build) rebuild on every draft change.
final class AiConfigDraftsProvider
    extends $NotifierProvider<AiConfigDrafts, AiConfigDraftData> {
  /// Ephemeral draft store: mutations go through [mutate] so watchers (the
  /// controller's build) rebuild on every draft change.
  AiConfigDraftsProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiConfigDraftsProvider',
        isAutoDispose: false,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiConfigDraftsHash();

  @$internal
  @override
  AiConfigDrafts create() => AiConfigDrafts();

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AiConfigDraftData value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AiConfigDraftData>(value),
    );
  }
}

String _$aiConfigDraftsHash() => r'59f809d35677ad49ca2d59acc2df22015a303f16';

/// Ephemeral draft store: mutations go through [mutate] so watchers (the
/// controller's build) rebuild on every draft change.

abstract class _$AiConfigDrafts extends $Notifier<AiConfigDraftData> {
  AiConfigDraftData build();
  @$mustCallSuper
  @override
  WhenComplete runBuild() {
    final ref = this.ref as $Ref<AiConfigDraftData, AiConfigDraftData>;
    final element =
        ref.element
            as $ClassProviderElement<
              AnyNotifier<AiConfigDraftData, AiConfigDraftData>,
              AiConfigDraftData,
              Object?,
              Object?
            >;
    return element.handleCreate(ref, build);
  }
}

/// The AI-import configuration controller (`flutter-ai-config` task 2.1).
///
/// AUTHZ-GATE exception (D4, documented): the backend gates AI config and
/// credential endpoints on a credential-role policy that is NOT exposed as
/// a season capability, so no client-side capability pre-gate can mirror
/// it. The only client-side gate here is the authenticated session
/// (session-only); a 403 renders the localized "administrator role
/// required" narrative — the call itself is denied server-side.
///
/// **Instance state: exactly one field, on purpose.** Everything a save or a
/// recovery needs past a suspension comes from an [AiConfigDispatch] or from the
/// KEEP-ALIVE form notifier (drafts, recovery state, save token). The single
/// exception is `_rememberedFallbackRun`, the one-shot guard of the
/// remembered-id fallback read, and it must stay per-instance: a static (or a
/// keep-alive) guard makes the SECOND screen that needs the fallback skip it, and
/// a re-opened screen could never retry a read that failed a moment ago — which
/// is exactly what a review round of #1014 established.

@ProviderFor(AiConfigController)
final aiConfigControllerProvider = AiConfigControllerProvider._();

/// The AI-import configuration controller (`flutter-ai-config` task 2.1).
///
/// AUTHZ-GATE exception (D4, documented): the backend gates AI config and
/// credential endpoints on a credential-role policy that is NOT exposed as
/// a season capability, so no client-side capability pre-gate can mirror
/// it. The only client-side gate here is the authenticated session
/// (session-only); a 403 renders the localized "administrator role
/// required" narrative — the call itself is denied server-side.
///
/// **Instance state: exactly one field, on purpose.** Everything a save or a
/// recovery needs past a suspension comes from an [AiConfigDispatch] or from the
/// KEEP-ALIVE form notifier (drafts, recovery state, save token). The single
/// exception is `_rememberedFallbackRun`, the one-shot guard of the
/// remembered-id fallback read, and it must stay per-instance: a static (or a
/// keep-alive) guard makes the SECOND screen that needs the fallback skip it, and
/// a re-opened screen could never retry a read that failed a moment ago — which
/// is exactly what a review round of #1014 established.
final class AiConfigControllerProvider
    extends $NotifierProvider<AiConfigController, AiConfigScreenState> {
  /// The AI-import configuration controller (`flutter-ai-config` task 2.1).
  ///
  /// AUTHZ-GATE exception (D4, documented): the backend gates AI config and
  /// credential endpoints on a credential-role policy that is NOT exposed as
  /// a season capability, so no client-side capability pre-gate can mirror
  /// it. The only client-side gate here is the authenticated session
  /// (session-only); a 403 renders the localized "administrator role
  /// required" narrative — the call itself is denied server-side.
  ///
  /// **Instance state: exactly one field, on purpose.** Everything a save or a
  /// recovery needs past a suspension comes from an [AiConfigDispatch] or from the
  /// KEEP-ALIVE form notifier (drafts, recovery state, save token). The single
  /// exception is `_rememberedFallbackRun`, the one-shot guard of the
  /// remembered-id fallback read, and it must stay per-instance: a static (or a
  /// keep-alive) guard makes the SECOND screen that needs the fallback skip it, and
  /// a re-opened screen could never retry a read that failed a moment ago — which
  /// is exactly what a review round of #1014 established.
  AiConfigControllerProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'aiConfigControllerProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$aiConfigControllerHash();

  @$internal
  @override
  AiConfigController create() => AiConfigController();

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AiConfigScreenState value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AiConfigScreenState>(value),
    );
  }
}

String _$aiConfigControllerHash() =>
    r'0eb082544b2b5ceb5469ba7b8cc1d4f89c13ef86';

/// The AI-import configuration controller (`flutter-ai-config` task 2.1).
///
/// AUTHZ-GATE exception (D4, documented): the backend gates AI config and
/// credential endpoints on a credential-role policy that is NOT exposed as
/// a season capability, so no client-side capability pre-gate can mirror
/// it. The only client-side gate here is the authenticated session
/// (session-only); a 403 renders the localized "administrator role
/// required" narrative — the call itself is denied server-side.
///
/// **Instance state: exactly one field, on purpose.** Everything a save or a
/// recovery needs past a suspension comes from an [AiConfigDispatch] or from the
/// KEEP-ALIVE form notifier (drafts, recovery state, save token). The single
/// exception is `_rememberedFallbackRun`, the one-shot guard of the
/// remembered-id fallback read, and it must stay per-instance: a static (or a
/// keep-alive) guard makes the SECOND screen that needs the fallback skip it, and
/// a re-opened screen could never retry a read that failed a moment ago — which
/// is exactly what a review round of #1014 established.

abstract class _$AiConfigController extends $Notifier<AiConfigScreenState> {
  AiConfigScreenState build();
  @$mustCallSuper
  @override
  WhenComplete runBuild() {
    final ref = this.ref as $Ref<AiConfigScreenState, AiConfigScreenState>;
    final element =
        ref.element
            as $ClassProviderElement<
              AnyNotifier<AiConfigScreenState, AiConfigScreenState>,
              AiConfigScreenState,
              Object?,
              Object?
            >;
    return element.handleCreate(ref, build);
  }
}
