// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:breakdown_api/breakdown_api.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:meta/meta.dart';

import '../../../core/problem_error.dart';
import '../../../l10n/generated/app_localizations.dart';
import 'ai_config_account.dart';

export 'ai_config_account.dart';

/// The AI-import configuration screen state (`flutter-ai-config` task 2.1).
///
/// Rendered states (spec `Vault-Backed AI Configuration Screens`):
/// * **not configured yet** — the list-first discovery found no config
///   (empty list or the remembered id 404'd) → the provider picker + the
///   masked key field.
/// * **configured** — an active config was discovered; edit/revoke paths.
/// * **denied** — a 403 credential-role denial (D4: session-only
///   pre-gate; the narrative renders, no capability surface exists).
/// * **conflict** — a 409 version conflict on edit ("changed elsewhere —
///   refresh"; no automatic version-bump re-dispatch).
/// * **state unknown** — an ambiguous create timeout that the bounded
///   reconciliation could not resolve; both actions (keep / clean up) are
///   offered; the credential is never destroyed automatically.
class AiConfigScreenState {
  const AiConfigScreenState({
    required this.config,
    required this.providers,
    required this.models,
    required this.selectedProviderKey,
    this.selectedAssistantModelId,
    this.selectedImageModelId,
    this.selectedVisionProviderKey,
    this.selectedVisionModelId,
    this.useSameVisionKey = true,
    this.visionZdrAttested = false,
    this.zdrAttestedCredential,
    this.visionZdrAttestedCredential,
    this.selectedDecisionProviderKey,
    this.selectedDecisionModelId,
    this.useSameDecisionKey = true,
    this.costDisplayPreference = CostDisplayPreference.token,
    this.reasoningEffort = ReasoningEffortChoice.auto,
    this.zdrAttested = false,
    this.decisionModels = const AsyncValue<List<ModelInfo>>.loading(),
    this.imageModels = const AsyncValue<List<ModelInfo>>.loading(),
    this.visionModels = const AsyncValue<List<ModelInfo>>.loading(),
    this.scriptPrompt = '',
    this.schedulePrompt = '',
    this.commandError,
    this.unresolved,
    this.discoveryError,
    this.promptDefaults,
  });

  /// The discovered active config, or `null` for the first-run state.
  /// List-first discovery (D2): `GET /v1/ai-import/config` is
  /// authoritative; the remembered id is only a fast-path/fallback.
  final AiConfigView? config;

  /// The provider catalog (`GET /v1/ai-import/providers`).
  final AsyncValue<List<AiProviderInfo>> providers;

  /// The selected provider's model set (`GET /v1/ai-import/providers/
  /// {key}/models`); a 422 surfaces as the degraded "provider
  /// unavailable" copy (honest degradation — never empty pickers
  /// masquerading as "no providers exist").
  final AsyncValue<List<ModelInfo>> models;

  /// The currently selected provider key (picker state, null on first run).
  final String? selectedProviderKey;
  final String? selectedAssistantModelId;
  final String? selectedImageModelId;

  /// The optional VISION (page-image) slot of the configuration (issue #1014,
  /// wire contract from #1013).
  ///
  /// [selectedVisionProviderKey] is `null` when the slot is unset — the
  /// **fallback contract**: the assistant pair carries the rendered page images
  /// of a Drehplan PDF, byte-identically to a configuration written before the
  /// slot existed. It is a real, rendered state ("— wie Assistent —"), never an
  /// absence: the screen always states which pair serves the images.
  final String? selectedVisionProviderKey;

  /// The page-image model, from the provider's VISION catalog
  /// (`/vision-models`) — never the assistant list and never the generation
  /// list (the #732 bug class: a picker fed by the wrong route offers a model
  /// that cannot do the job it is configured for).
  final String? selectedVisionModelId;

  /// The "Use the same API key as extraction" toggle for the vision slot. Only
  /// meaningful when [selectedVisionProviderKey] equals the extraction provider
  /// key; the backend refuses a foreign provider's key
  /// (`ai-config.vision-vault-key-mismatch`), so the client never offers it.
  final bool useSameVisionKey;

  /// The operator's zero-data-retention attestation for the VISION provider
  /// account (issue #1013, the #968 semantics scoped to the page-image pair).
  /// Separate from [zdrAttested] because the vision provider can be a different
  /// account: attesting one says nothing about the other. A VALUE rather than a
  /// nullable tri-state, so a revocation is expressible from the app.
  final bool visionZdrAttested;

  /// The provider ACCOUNT [zdrAttested] was GIVEN FOR — the extraction twin of
  /// [visionZdrAttestedCredential] (issue #1014 review).
  ///
  /// A PATCH resolves the extraction credential at dispatch time (stored,
  /// retained, or newly submitted), so the statement and the account it
  /// describes must travel TOGETHER to the controller: sending the form's
  /// `true` for a credential it does not describe is the whole bug class this
  /// model exists to prevent — and the extraction slot carried no such account
  /// until now. `null` = nothing is attested.
  final AiConfigAccount? zdrAttestedCredential;

  /// The provider ACCOUNT [visionZdrAttested] was GIVEN FOR — the account the
  /// statement describes, as an [AiConfigAccount].
  ///
  /// The value and its account must travel TOGETHER: a save compares the
  /// account it resolved against this one, and re-deriving it later from the
  /// live form would describe whatever the operator selected while the request
  /// was in flight instead of what was dispatched. `null` = nothing is attested.
  final AiConfigAccount? visionZdrAttestedCredential;

  /// The optional Decision / Scoring Model configuration (issue #723).
  /// [selectedDecisionProviderKey] is `null` when scoring is disabled
  /// ("None / deaktiviert" — the honest default) or not yet picked.
  final String? selectedDecisionProviderKey;
  final String? selectedDecisionModelId;

  /// The "Use same API key as extraction" toggle (issue #723). Only shown
  /// when [selectedDecisionProviderKey] equals the extraction provider
  /// key; `true` (the default) reuses the extraction `vault_key_id`.
  final bool useSameDecisionKey;

  /// The preferred primary cost display metric (issue #675): the draft
  /// pick, else the configured value, else the `token` default. Rendered
  /// by the cost-display selector and used as the PATCH payload value.
  final CostDisplayPreference costDisplayPreference;

  /// The drafted `reasoning_effort` (2026-11-20 output-budget investigation).
  /// A VALUE, not a nullable tri-state: the generated client omits `null`
  /// fields, so a nullable setting could be set but never reset from the app.
  /// `auto` = "let the system decide" (curated profile, else provider default)
  /// and is always choosable — even on a pair that declares no parameter at all,
  /// which is exactly what every pre-field configuration did.
  final ReasoningEffortChoice reasoningEffort;

  /// The operator's zero-data-retention attestation for the selected provider
  /// account (issue #968, ADR-041 `D2`). Some EU providers carry the ZDR
  /// guarantee only as an ACCOUNT-level switch the backend cannot observe
  /// (Nebius Token Factory: "ZDR Mode" in the organization settings), so the
  /// backend keeps its vision egress gate fail-closed until the operator
  /// attests the setting here. The attestation can lift ONLY the ZDR flag —
  /// the no-training and EU-residency guarantees always come from the
  /// provider declaration.
  ///
  /// Rendered as a switch next to the provider picker; a VALUE rather than a
  /// nullable tri-state so an attestation can be revoked from the app.
  final bool zdrAttested;

  /// The selected DECISION provider's model set (`GET /v1/ai-import/
  /// providers/{key}/models`, issue #723). Same honest degradation as
  /// [models].
  final AsyncValue<List<ModelInfo>> decisionModels;

  /// The selected provider's curated IMAGE-generation model set
  /// (`GET /v1/ai-import/providers/{key}/image-models`, issue #732).
  /// Distinct catalog from [models] — a text-only provider serves an
  /// EMPTY list (the picker collapses to "— none —", never the LLM list).
  /// Same honest degradation as [models].
  final AsyncValue<List<ModelInfo>> imageModels;

  /// The selected VISION provider's curated page-image model set
  /// (`GET /v1/ai-import/providers/{key}/vision-models`, issue #1013).
  /// A provider whose catalogue this workspace cannot verify serves an EMPTY
  /// list — the picker collapses to "— keine —" with an honest hint, never the
  /// assistant list.
  final AsyncValue<List<ModelInfo>> visionModels;

  /// Per-document-kind prompt drafts (script/schedule).
  final String scriptPrompt;
  final String schedulePrompt;

  /// The last command failure, keyed on the stable problem `code` — the
  /// screen never renders the server `detail` (AGENTS.md §5).
  final ProblemError? commandError;

  /// The "configuration state unknown — verify" outcome of an ambiguous
  /// create timeout after bounded reconciliation (design §2.1 step 7).
  /// Carries the created-but-unconfirmed credential hand-off; the UI
  /// offers keep (re-check) and clean-up (rollback) actions.
  final AiConfigUnresolved? unresolved;

  /// The list-first discovery failure (`GET /v1/ai-import/config`).
  /// When set (with `config == null`) the screen renders the retry
  /// state — NEVER the first-run form, whose save button would create a
  /// second credential for an account that may already have one (honest
  /// degradation — a failed discovery is not "no config exists").
  final ProblemError? discoveryError;

  /// `GET /v1/ai-import/defaults` wire read (issue #471): the prefill
  /// source for the first-run prompt fields. A failure degrades to empty
  /// editable fields — never a blocking error state; the success hint is
  /// purely informational.
  final AsyncValue<AiImportDefaults>? promptDefaults;

  /// The deployment default prompt text for [kind] from
  /// `GET /v1/ai-import/defaults`, or null when the defaults fetch failed or
  /// has not resolved yet — the reset affordance is disabled rather than
  /// writing an invented value (spec `ai-import`: no silent discard).
  String? promptDefaultFor(DocumentKind kind) {
    // The controller already unwraps the `Result` into this AsyncValue, so the
    // data payload is the DTO itself.
    return switch (promptDefaults) {
      AsyncData(:final value) =>
        kind == DocumentKind.script ? value.script : value.schedule,
      _ => null,
    };
  }

  bool get isFirstRun => config == null && discoveryError == null;

  /// True when the rendered form differs from the STORED configuration view.
  ///
  /// This screen keeps every edit in ephemeral drafts (see
  /// [AiConfigDraftData]) and persists nothing until the user presses save, so
  /// an unnoticed navigation away silently discarded the edit — the reported
  /// "the Decision Model I picked was never saved" class of loss. The flag
  /// drives the screen's unsaved-changes surface: the sticky action bar's
  /// indicator and the back-navigation guard that offers "discard" vs "keep
  /// editing" instead of dropping the draft.
  ///
  /// The comparison runs against the SEEDED baseline, not the raw stored
  /// values: a prefilled (untouched) prompt field must not read as a user
  /// edit, and the same-key toggle is compared against the value derived from
  /// the stored binding for the same reason.
  bool get hasUnsavedChanges {
    final stored = config;
    if (stored == null) return false;
    if (selectedProviderKey != stored.provider.name) return true;
    if (selectedAssistantModelId != stored.assistantModel) return true;
    if (selectedImageModelId != stored.imageModel) return true;
    if (selectedVisionProviderKey != stored.visionProvider?.name) return true;
    if (selectedVisionModelId != stored.visionModel) return true;
    if (useSameVisionKey != storedVisionUsesSameKey(stored)) return true;
    if (visionZdrAttested != (stored.visionZdrAttested ?? false)) return true;
    if (costDisplayPreference !=
        (stored.costDisplayPreference ?? CostDisplayPreference.token)) {
      return true;
    }
    if (reasoningEffort !=
        (stored.reasoningEffort ?? ReasoningEffortChoice.auto)) {
      return true;
    }
    if (zdrAttested != (stored.zdrAttested ?? false)) return true;
    if (scriptPrompt != _seededPrompt(DocumentKind.script)) return true;
    if (schedulePrompt != _seededPrompt(DocumentKind.schedule)) return true;
    if (selectedDecisionProviderKey != stored.decisionProvider?.name) {
      return true;
    }
    if (selectedDecisionModelId != stored.decisionModel) return true;
    if (useSameDecisionKey != storedDecisionUsesSameKey(stored)) return true;
    return false;
  }

  /// The prompt text the form is SEEDED with for [kind] — mirror of the
  /// controller's `promptSeed`: a non-empty stored prompt wins, otherwise the
  /// deployment default (or an empty field when the defaults fetch failed).
  String _seededPrompt(DocumentKind kind) {
    final stored =
        config?.prompts[kind == DocumentKind.script ? 'script' : 'schedule'];
    if (stored != null && stored.isNotEmpty) return stored;
    return promptDefaultFor(kind) ?? '';
  }

  AiConfigScreenState copyWith({
    AiConfigView? config,
    bool clearConfig = false,
    AsyncValue<List<AiProviderInfo>>? providers,
    AsyncValue<List<ModelInfo>>? models,
    String? selectedProviderKey,
    bool clearSelectedProvider = false,
    String? selectedAssistantModelId,
    String? selectedImageModelId,
    String? selectedVisionProviderKey,
    bool clearSelectedVisionProvider = false,
    String? selectedVisionModelId,
    bool clearSelectedVisionModel = false,
    bool? useSameVisionKey,
    bool? visionZdrAttested,
    AiConfigAccount? zdrAttestedCredential,
    bool clearZdrAttestedCredential = false,
    AiConfigAccount? visionZdrAttestedCredential,
    bool clearVisionZdrAttestedCredential = false,
    String? selectedDecisionProviderKey,
    bool clearSelectedDecisionProvider = false,
    String? selectedDecisionModelId,
    bool clearSelectedDecisionModel = false,
    bool? useSameDecisionKey,
    CostDisplayPreference? costDisplayPreference,
    ReasoningEffortChoice? reasoningEffort,
    bool? zdrAttested,
    AsyncValue<List<ModelInfo>>? decisionModels,
    AsyncValue<List<ModelInfo>>? imageModels,
    AsyncValue<List<ModelInfo>>? visionModels,
    String? scriptPrompt,
    String? schedulePrompt,
    ProblemError? commandError,
    bool clearCommandError = false,
    AiConfigUnresolved? unresolved,
    bool clearUnresolved = false,
    ProblemError? discoveryError,
    bool clearDiscoveryError = false,
    AsyncValue<AiImportDefaults>? promptDefaults,
  }) => AiConfigScreenState(
    config: clearConfig ? null : (config ?? this.config),
    providers: providers ?? this.providers,
    models: models ?? this.models,
    selectedProviderKey: clearSelectedProvider
        ? null
        : (selectedProviderKey ?? this.selectedProviderKey),
    selectedAssistantModelId:
        selectedAssistantModelId ?? this.selectedAssistantModelId,
    selectedImageModelId: selectedImageModelId ?? this.selectedImageModelId,
    selectedVisionProviderKey: clearSelectedVisionProvider
        ? null
        : (selectedVisionProviderKey ?? this.selectedVisionProviderKey),
    selectedVisionModelId: clearSelectedVisionModel
        ? null
        : (selectedVisionModelId ?? this.selectedVisionModelId),
    useSameVisionKey: useSameVisionKey ?? this.useSameVisionKey,
    visionZdrAttested: visionZdrAttested ?? this.visionZdrAttested,
    zdrAttestedCredential: clearZdrAttestedCredential
        ? null
        : (zdrAttestedCredential ?? this.zdrAttestedCredential),
    visionZdrAttestedCredential: clearVisionZdrAttestedCredential
        ? null
        : (visionZdrAttestedCredential ?? this.visionZdrAttestedCredential),
    selectedDecisionProviderKey: clearSelectedDecisionProvider
        ? null
        : (selectedDecisionProviderKey ?? this.selectedDecisionProviderKey),
    selectedDecisionModelId: clearSelectedDecisionModel
        ? null
        : (selectedDecisionModelId ?? this.selectedDecisionModelId),
    useSameDecisionKey: useSameDecisionKey ?? this.useSameDecisionKey,
    costDisplayPreference: costDisplayPreference ?? this.costDisplayPreference,
    reasoningEffort: reasoningEffort ?? this.reasoningEffort,
    zdrAttested: zdrAttested ?? this.zdrAttested,
    decisionModels: decisionModels ?? this.decisionModels,
    imageModels: imageModels ?? this.imageModels,
    visionModels: visionModels ?? this.visionModels,
    scriptPrompt: scriptPrompt ?? this.scriptPrompt,
    schedulePrompt: schedulePrompt ?? this.schedulePrompt,
    commandError: clearCommandError
        ? null
        : (commandError ?? this.commandError),
    unresolved: clearUnresolved ? null : (unresolved ?? this.unresolved),
    discoveryError: clearDiscoveryError
        ? null
        : (discoveryError ?? this.discoveryError),
    promptDefaults: promptDefaults ?? this.promptDefaults,
  );
}

/// The provider ENUM for a provider key (issue #1014 review): the catalog row,
/// else the stored configuration's own enum when it names that key.
///
/// The stored fallback matters: a provider that has been REMOVED from the
/// deployment's catalog still names a real account in an existing
/// configuration, and refusing to resolve it would render that account as
/// unattested — a fail-closed statement about a statement that is intact
/// server-side.
LlmProvider? providerForKey({
  required String? key,
  required AsyncValue<List<AiProviderInfo>> catalog,
  AiConfigView? storedConfig,
}) {
  if (key == null) return null;
  for (final info in catalog.value ?? const <AiProviderInfo>[]) {
    if (info.key == key) return info.provider;
  }
  if (storedConfig != null && storedConfig.provider.name == key) {
    return storedConfig.provider;
  }
  return null;
}

/// Whether the STORED config's Decision binding is the same-key form: no
/// decision key at all (nothing split), or the stored decision key IS the
/// stored extraction key. Until the user flips the toggle, this is the value
/// the screen derives the "Use same API key as extraction" switch from — and
/// therefore also the baseline [AiConfigScreenState.hasUnsavedChanges]
/// compares against (a stored split-billing binding must not read as a dirty
/// toggle).
bool storedDecisionUsesSameKey(AiConfigView? config) =>
    config == null ||
    config.decisionVaultKeyId == null ||
    config.decisionVaultKeyId == config.vaultKeyId;

/// Whether the STORED vision key is an account of its OWN for the CURRENT
/// extraction selection — i.e. the vision slot would bill that stored
/// credential, not the extraction key the form now selects (issue #1014
/// review).
///
/// A SPLIT binding (`visionVaultKeyId != vaultKeyId`) always is. A SHARED
/// binding becomes one as soon as the extraction selection no longer names the
/// STORED extraction provider: a shared key cannot follow a provider change
/// (the backend refuses a foreign provider's key with
/// `ai-config.vision-vault-key-mismatch`), so from then on that credential is
/// the vision slot's alone — and reusing it is what keeps page-image billing on
/// the account the operator configured, instead of silently moving it to a
/// remembered key (or demanding a new one).
///
/// ONE predicate, three callers, on purpose (issue #1014 review): the save
/// resolver decides with it whether the stored key is resent, `build` derives
/// the vision attestation's account from it, and the screen decides with it
/// whether the vision key field has anything to collect. Duplicating the rule
/// made the screen offer a key field whose content the resolver then ignored.
bool storedVisionKeyIsOwnAccount({
  required AiConfigView? config,
  required String? visionProviderKey,
  required String? extractionProviderKey,
}) {
  if (config == null) return false;
  if (config.visionProvider?.name != visionProviderKey) return false;
  final visionVaultKeyId = config.visionVaultKeyId;
  if (visionVaultKeyId == null) return false;
  return visionVaultKeyId != config.vaultKeyId ||
      config.provider.name != extractionProviderKey;
}

/// The provider ACCOUNT the CURRENT extraction selection describes — the ONE
/// derivation `build` and every draft-recording mutator share (issue #1014
/// review).
///
/// * the stored credential, while the selection still names the stored
///   provider ([AiConfigAccountSource.stored]);
/// * the credential a previous save retained for that provider, when the
///   hand-off store already holds one ([AiConfigAccountSource.retained]) —
///   that is the account the next save REUSES;
/// * otherwise the key is still typed and unsaved
///   ([AiConfigAccountSource.typedExtraction]).
///
/// `null` when there is no selection, or when the provider is not resolved yet
/// (the catalog has not loaded). That is fail-closed on purpose: no dispatch
/// can happen without a resolved provider, so the window in which this answers
/// `null` is a window in which no attestation could reach the wire either.
AiConfigAccount? extractionAccountOf({
  required String? providerKey,
  required LlmProvider? provider,
  required AiConfigView? config,
  required String? retainedVaultKeyId,
}) {
  if (providerKey == null || provider == null) return null;
  if (config != null && providerKey == config.provider.name) {
    return AiConfigAccount.stored(
      provider: config.provider,
      vaultKeyId: config.vaultKeyId,
    );
  }
  // A FIRST-RUN save never reuses a retained credential: it submits the key the
  // operator typed. So the account the form describes is that TYPED key, not a
  // credential the hand-off store happens to hold for the same provider (issue
  // #1014 review, thread "bind first-run extraction attestation to the typed
  // key"). Getting this wrong made the form state an account the save would not
  // send, and the statement was then dropped — or, before the account model,
  // carried onto the replacement key.
  if (config == null) {
    return AiConfigAccount.typed(
      provider: provider,
      source: AiConfigAccountSource.typedExtraction,
    );
  }
  if (retainedVaultKeyId != null) {
    return AiConfigAccount.retained(
      provider: provider,
      vaultKeyId: retainedVaultKeyId,
    );
  }
  return AiConfigAccount.typed(
    provider: provider,
    source: AiConfigAccountSource.typedExtraction,
  );
}

/// The provider ACCOUNT the VISION slot's attestation must describe for the
/// CURRENT form selection (issue #1014 review) — the page-image counterpart of
/// [extractionAccountOf], and the value `build` derives again for every render:
///
/// * no vision provider = the assistant fallback, so no account;
/// * same-key reuse = the EXTRACTION credential pays for the page images;
/// * a stored binding that is an account of its OWN for this extraction
///   selection ([storedVisionKeyIsOwnAccount]) = that account;
/// * a credential the hand-off store retained for that provider;
/// * otherwise `<provider>` for the credential this save will create
///   ([AiConfigAccountSource.typedVision]).
///
/// `null` when the slot is unset or the provider is not resolved yet — again
/// fail-closed: the save refuses an unresolved provider outright.
AiConfigAccount? visionAccountOf({
  required String? visionProviderKey,
  required LlmProvider? visionProvider,
  required AiConfigView? config,
  required String? extractionProviderKey,
  required bool useSameVisionKey,
  required AiConfigAccount? extractionAccount,
  required String? rememberedVaultKeyId,
}) {
  if (visionProviderKey == null) return null;
  if (visionProviderKey == extractionProviderKey && useSameVisionKey) {
    return extractionAccount;
  }
  if (storedVisionKeyIsOwnAccount(
    config: config,
    visionProviderKey: visionProviderKey,
    extractionProviderKey: extractionProviderKey,
  )) {
    return AiConfigAccount.stored(
      provider: config!.visionProvider!,
      vaultKeyId: config.visionVaultKeyId!,
    );
  }
  if (visionProvider == null) return null;
  if (rememberedVaultKeyId != null) {
    return AiConfigAccount.retained(
      provider: visionProvider,
      vaultKeyId: rememberedVaultKeyId,
    );
  }
  return AiConfigAccount.typed(
    provider: visionProvider,
    source: AiConfigAccountSource.typedVision,
  );
}

/// The provider ACCOUNT the STORED page-image attestation describes — derived
/// from the STORED binding ALONE (issue #1014 review).
///
/// A ZDR attestation describes one provider ACCOUNT, so which account it
/// describes cannot depend on what the form currently selects: a `true`
/// attested for a split OVHcloud key K2 must never be read as describing the
/// OpenAI extraction key K1 just because the operator enabled "same key" for
/// the vision slot. `null` when the configuration has no vision account at all,
/// and the extraction account when the slot shares it (a shared binding is only
/// legal within one provider).
AiConfigAccount? storedVisionAccountOf(AiConfigView? config) {
  final visionProvider = config?.visionProvider;
  if (config == null || visionProvider == null) return null;
  final visionVaultKeyId = config.visionVaultKeyId;
  if (visionVaultKeyId == null || visionVaultKeyId == config.vaultKeyId) {
    return AiConfigAccount.stored(
      provider: config.provider,
      vaultKeyId: config.vaultKeyId,
    );
  }
  return AiConfigAccount.stored(
    provider: visionProvider,
    vaultKeyId: visionVaultKeyId,
  );
}

/// Whether the STORED config's VISION binding is the same-key form (issue
/// #1014): no vision key of its own, or the stored vision key IS the stored
/// extraction key.
///
/// The vision slot may only reuse the extraction key when it names the SAME
/// provider (the backend refuses anything else with
/// `ai-config.vision-vault-key-mismatch`), so this mirrors
/// [storedDecisionUsesSameKey] and is the baseline the screen's
/// [AiConfigScreenState.hasUnsavedChanges] compares its toggle against — a
/// stored split-billing vision binding must not read as a dirty toggle.
bool storedVisionUsesSameKey(AiConfigView? config) =>
    config == null ||
    config.visionVaultKeyId == null ||
    config.visionVaultKeyId == config.vaultKeyId;

/// The unresolved create outcome: the credential hand-off (Settings
/// aggregate) exists but the config commit is unconfirmed. The UI offers
/// both follow-ups; neither destroys the credential implicitly.
class AiConfigUnresolved {
  const AiConfigUnresolved({
    required this.settingsId,
    required this.settingsVersion,
    required this.vaultKeyId,
    required this.providerKey,
    this.provider,
    required this.assistantModelId,
    required this.imageModelId,
    required this.scriptPrompt,
    required this.schedulePrompt,
    required this.zdrAttested,
    required this.zdrGeneration,
    required this.error,
    required this.accountSub,
    required this.apiBase,
    this.saveSequence = 0,
    this.visionZdrAttested = false,
    this.visionZdrGeneration,
    this.visionProviderKey,
    this.visionProvider,
    this.visionSettingsId,
    this.visionSettingsVersion,
    this.visionVaultKeyId,
    this.decisionProviderKey,
    this.decisionSettingsId,
    this.decisionSettingsVersion,
    this.decisionVaultKeyId,
  });

  final String settingsId;
  final int settingsVersion;
  final String vaultKeyId;

  /// The catalog KEY of the extraction provider, and the ENUM it resolved to
  /// (issue #1014 review).
  ///
  /// Both travel in the record because a Re-check runs after the controller that
  /// created it may be gone: it can resolve neither, and an attestation account
  /// ([AiConfigAccount]) is typed by the enum. The key alone would force the
  /// string convention this refactor removed.
  final String providerKey;
  final LlmProvider? provider;
  final String assistantModelId;
  final String? imageModelId;
  final String scriptPrompt;
  final String schedulePrompt;

  /// The zero-data-retention attestation this dispatch submitted (issue #968
  /// review). The re-check must carry it: without it the reconciliation cannot
  /// tell the submitted value from a later edit, and a surviving draft would
  /// mask a revocation.
  final bool zdrAttested;

  /// The attestation draft's edit generation at the ORIGINAL dispatch
  /// (issue #968 review): the re-check must settle that generation, not the
  /// one the draft carries by the time it runs, so a flip made in between is
  /// never mistaken for the create's own.
  final int zdrGeneration;

  /// The save-dispatch token of the ORIGINAL dispatch (issue #1014 review): it
  /// is the ownership token of the attestation confirmation markers, so a
  /// re-check settles THIS save's marker and never replaces or clears a marker
  /// a later save recorded.
  final int saveSequence;

  /// The page-image attestation this dispatch submitted, and its draft edit
  /// generation at that dispatch (issue #1014 review) — the page-image twin of
  /// [zdrAttested] / [zdrGeneration]. Without them a re-check cannot tell the
  /// submitted value from a later edit, and a surviving draft would mask a
  /// revocation.
  final bool visionZdrAttested;
  final int? visionZdrGeneration;

  /// The page-image credential this dispatch CREATED, and the provider it was
  /// created for (issue #1014 review). All of them are `null` together: a
  /// shared, stored or remembered vision binding created no aggregate, so there
  /// is nothing to re-check, remember or destroy.
  final String? visionProviderKey;

  /// The page-image provider ENUM this dispatch resolved (issue #1014 review).
  ///
  /// [visionProviderKey] is the catalog key, which is not the same thing: a
  /// Re-check cannot resolve an enum without the catalog, and an attestation
  /// account ([AiConfigAccount]) is typed by the enum. Reconstructing the account
  /// from the key alone would force a permissive string comparison — exactly the
  /// convention this refactor removed — so the enum travels in the record.
  final LlmProvider? visionProvider;
  final String? visionSettingsId;
  final int? visionSettingsVersion;
  final String? visionVaultKeyId;
  final ProblemError error;

  /// The account this dispatch ran for, and the backend it ran against (issue
  /// #1014 review).
  ///
  /// The record outlives the session (a sign-out deliberately keeps it: it is
  /// the only in-app handle on an ambiguous create), and its `settingsId` is an
  /// aggregate of ONE backend. Rendering it for another account — or after a
  /// runtime base switch — would offer Re-check / Clean up for credentials this
  /// operator cannot reach: the actions would only fail server-side. So the
  /// handle is preserved for its ORIGINAL account and backend, and hidden
  /// everywhere else; signing back in where it came from restores it.
  final String accountSub;
  final String apiBase;

  /// The separate DECISION credential this dispatch created, when it created one
  /// (issue #1014 review). Without it, a Re-check that proves a non-commit
  /// deletes the extraction and page-image credentials but skips the decision
  /// one, which then stays in the vault with no in-app handle. `null` for a
  /// shared or previously remembered credential — those are never destroyed.
  final String? decisionProviderKey;
  final String? decisionSettingsId;
  final int? decisionSettingsVersion;

  /// The vault key id of that decision credential (issue #1014 review): a
  /// Re-check must be able to remember the SAME reference again, and an empty id
  /// would overwrite the retained one with a value the server never issued.
  final String? decisionVaultKeyId;

  /// Whether this record is the one [accountSub] / [apiBase] describe — the only
  /// scope in which it may be rendered or acted on.
  bool belongsTo({
    required String? currentAccount,
    required String currentBase,
  }) =>
      currentAccount != null &&
      accountSub == currentAccount &&
      apiBase == currentBase;

  /// The key this record is STORED under ([AiConfigKey]).
  AiConfigKey get key =>
      (accountSub: accountSub, apiBase: apiBase, settingsId: settingsId);
}

/// The identity of ONE unresolved-create recovery scope: one account, on one
/// backend, for one created aggregate.
///
/// A typed record instead of a concatenated string (issue #1014 review). The
/// three facts answer three different questions — *who* may see the card, *which
/// backend* it belongs to, and *which aggregate* it created — and two ambiguous
/// creates can happen in ONE scope, so the aggregate is part of the key.
typedef AiConfigKey = ({String accountSub, String apiBase, String settingsId});

/// The BOOKKEEPING of ambiguous-create recovery (issue #1014 review) — every
/// fact about it that is not rendered.
///
/// The controller is AUTO-DISPOSE: instance fields reset whenever the screen
/// closes, so a reopened screen once ran Clean up while the previous instance's
/// Re-check was still reading, and a late `ConfigUnknown` restored a record whose
/// credentials a completed Clean up had already deleted.
///
/// This object is therefore owned by the KEEP-ALIVE form notifier — one owner for
/// all of it — but deliberately NOT part of that notifier's `state`: it is read
/// at dispatch time and on recovery, never rendered. Keeping it out of `state` is
/// not an accident, either: a watched mutation rebuilds every listening
/// controller, and a rebuild re-derives the built screen state from scratch,
/// which DROPS an ephemeral `commandError` — so a Clean up that published its
/// in-flight flag through `state` silenced the very banner its failure had just
/// set (a regression the test suite caught immediately).
///
/// * the in-flight flags are per [AiConfigKey], so a Clean up in one scope no
///   longer blocks a Re-check in another,
/// * the save token must be unique across controller instances, which a counter
///   on a disposed instance was not,
/// * the completed-cleanup marker and the acknowledged aggregate version are
///   cross-instance facts by nature.
///
/// The RECORDS themselves stay in the draft state ([AiConfigDraftData
/// .unresolvedRecords]): they decide whether the card renders, so a change must
/// rebuild the screen.
@immutable
class AiConfigRecoveryState {
  const AiConfigRecoveryState({
    this.lastAcknowledgedConfig,
    this.cleanedUpDispatch,
    this.cleanupInFlight = const {},
    this.recheckInFlight = const {},
    this.saveSequence = 0,
  });

  /// The aggregate version a save ACKNOWLEDGED, with the configuration it
  /// belongs to: the remembered-config fallback must never cache a view older
  /// than this, or a follow-up save replays a stale version into a 409.
  final ({String id, int version})? lastAcknowledgedConfig;

  /// The dispatch (`<settingsId>|<settingsVersion>`) whose credentials a
  /// completed Clean up destroyed. A Re-check that was in flight when it
  /// finished must never write that record back.
  final String? cleanedUpDispatch;

  /// The scopes whose credentials a Clean up is deleting right now.
  final Set<AiConfigKey> cleanupInFlight;

  /// The scopes a Re-check is reconciling right now. The two actions exclude
  /// each other in BOTH directions: each re-reads or deletes what the other
  /// touches.
  final Set<AiConfigKey> recheckInFlight;

  /// The last save-dispatch token handed out. It lives with the notifier, not on
  /// the controller, so two instances can never mint the same token.
  final int saveSequence;

  /// Whether ANY recovery action is running for [scope] — the two exclude each
  /// other, in both directions.
  bool isBusyFor(AiConfigKey scope) =>
      cleanupInFlight.contains(scope) || recheckInFlight.contains(scope);

  /// The next save-dispatch token. Monotonic across instances, because it is not
  /// per-instance state any more.
  AiConfigRecoveryState nextSaveSequence() =>
      copyWith(saveSequence: saveSequence + 1);

  /// The [action] flag set/cleared for [scope] — the exclusion that keeps a Clean
  /// up from deleting what a Re-check is reading.
  AiConfigRecoveryState withCleanupInFlight(
    AiConfigKey scope, {
    required bool value,
  }) =>
      copyWith(cleanupInFlight: _toggle(cleanupInFlight, scope, value: value));

  AiConfigRecoveryState withRecheckInFlight(
    AiConfigKey scope, {
    required bool value,
  }) =>
      copyWith(recheckInFlight: _toggle(recheckInFlight, scope, value: value));

  static Set<AiConfigKey> _toggle(
    Set<AiConfigKey> set,
    AiConfigKey scope, {
    required bool value,
  }) {
    final next = {...set};
    if (value) {
      next.add(scope);
    } else {
      next.remove(scope);
    }
    return next;
  }

  AiConfigRecoveryState copyWith({
    ({String id, int version})? lastAcknowledgedConfig,
    String? cleanedUpDispatch,
    Set<AiConfigKey>? cleanupInFlight,
    Set<AiConfigKey>? recheckInFlight,
    int? saveSequence,
  }) => AiConfigRecoveryState(
    lastAcknowledgedConfig:
        lastAcknowledgedConfig ?? this.lastAcknowledgedConfig,
    cleanedUpDispatch: cleanedUpDispatch ?? this.cleanedUpDispatch,
    cleanupInFlight: cleanupInFlight ?? this.cleanupInFlight,
    recheckInFlight: recheckInFlight ?? this.recheckInFlight,
    saveSequence: saveSequence ?? this.saveSequence,
  );
}

/// The unresolved-create record that renders for one scope — the OLDEST one, so
/// each ambiguous create gets its turn and cleaning it up reveals the next
/// (issue #1014 review).
AiConfigUnresolved? unresolvedRecordFor(
  Map<AiConfigKey, AiConfigUnresolved> records, {
  required String? accountSub,
  required String apiBase,
}) {
  if (accountSub == null) return null;
  for (final record in records.values) {
    if (record.belongsTo(currentAccount: accountSub, currentBase: apiBase)) {
      return record;
    }
  }
  return null;
}

/// Client-detected problem code for the EXACT pre-tap credential gate
/// (issue #816).
///
/// No server problem carries this code: `GET /v1/me/capabilities` answered a
/// RESOLVED denial, so the AI-config discovery dispatch was suppressed instead
/// of provoking a 403 the client already knew was coming. It deliberately rides
/// the same narrative as a real `ai-config.forbidden` — one behaviour, two
/// sources — so the screen renders identically whether the denial came from the
/// wire or from the capability mirror (same pattern as
/// `ai_import.scope_missing` / `ai_config.decision_key_missing`).
const String kAiConfigCapabilityDeniedCode = 'ai_config.capability_denied';

/// Localized client-side copy for a config command failure, keyed on the
/// stable problem `code` (never the server `detail`). Unknown codes fall
/// back to a code-carrying generic.
///
/// **Every `ai-config.*` code the backend registry can emit has an arm here.**
/// The 2026-11-21 report made the cost of a missing arm concrete: a provider
/// switch whose Decision Model the new provider does not curate came back as a
/// precise `422 ai-config.decision-model-unknown` ("Das Entscheidungsmodell ist
/// für diesen Anbieter nicht freigegeben.") and the screen rendered the generic
/// "Die Konfigurationsänderung ist fehlgeschlagen (ai-config.…)" — the user
/// retried six times, one orphaned Vault credential each. The fallback arm stays
/// for codes the server adds later, but a code that HAS copy must never reach it
/// (`ai_config_screen_test.dart` pins the whole registry list).
///
/// The 403 arms match the scoped wire codes the backend emits for the
/// credential-role gates (issue #470): `ai-config.forbidden` (AI-config
/// management/discovery) and `settings.forbidden` (settings credentials) —
/// NOT the generic `domain.forbidden`. A real credential-role denial must
/// land on the "administrator role required" narrative, never the fallback.
String aiConfigErrorCopy(
  AppLocalizations l10n,
  ProblemError error,
) => switch (error.code) {
  'ai-config.forbidden' ||
  'settings.forbidden' ||
  // Client-detected pre-tap denial (issue #816): same narrative, because
  // it is the same fact — the caller lacks the credential role.
  kAiConfigCapabilityDeniedCode => l10n.aiConfigErrorAdmin,
  // 409 `ai-config.version-mismatch` — the scoped optimistic-lock code
  // the backend emits on a stale config edit/revoke (issue #481),
  // preserving the typed expected/current extensions. Same narrative as
  // the client-wide version-conflict copy.
  'ai-config.version-mismatch' => l10n.aiConfigErrorChanged,
  // 409 `ai-config.provider-mismatch` — the API edge refuses to persist a
  // vault key that is not an active credential of the requested provider
  // (issue #528). Distinct from `provider.unavailable` (the model catalog
  // of a provider could not be read): here the STORED key belongs to a
  // different provider, so the copy asks for the matching provider or a
  // new key instead of pretending the provider is down.
  'ai-config.provider-mismatch' => l10n.aiConfigErrorProviderMismatch,
  // 422 `ai-config.reasoning-effort-unsupported` (2026-11-20
  // investigation): the pair does not DECLARE the parameter, or not this
  // level. The picker only offers declared levels, so this arm is the
  // honest answer to catalogue drift or a second client — not a path the
  // UI walks on purpose.
  'ai-config.reasoning-effort-unsupported' =>
    l10n.aiConfigReasoningEffortUnsupported,
  // 422 `ai-config.decision-model-unknown` — the model exists but is not
  // curated for THAT provider. The reachable-by-accident case: the provider
  // picker reset the model, a stale catalogue or a second client put one
  // back, or the decision provider changed while its model did not. The
  // copy names the fix (pick another decision model), which is the whole
  // difference to the generic fallback.
  'ai-config.decision-model-unknown' => l10n.aiConfigErrorDecisionModelUnknown,
  // 422 `ai-config.decision-provider-unsupported` — the provider cannot
  // score at all (not in the backend's decision-capable set).
  'ai-config.decision-provider-unsupported' =>
    l10n.aiConfigErrorDecisionProviderUnsupported,
  // 422 `ai-config.vision-provider-unsupported` (issue #1014): the configured
  // VISION provider cannot legally carry page images (ADR-041 D2: zero data
  // retention, no training, EU residency). Refused at SAVE time — on purpose,
  // so the refusal arrives before the first paid PDF page instead of on it.
  // The copy names both fixes (another provider, or the assistant fallback).
  'ai-config.vision-provider-unsupported' =>
    l10n.aiConfigErrorVisionProviderUnsupported,
  // 422 `ai-config.vision-model-unknown` — the model is not in the vision
  // provider's curated catalogue. The reachable-by-accident case (a stale
  // catalogue, a second client, or a provider change that kept the model);
  // only checked for a CHANGED model, so a catalogue rotation never bricks an
  // unrelated edit.
  'ai-config.vision-model-unknown' => l10n.aiConfigErrorVisionModelUnknown,
  // 422 `ai-config.vision-incomplete` / `-model-empty` / `-vault-key-empty` —
  // a partially set vision triple. The aggregate validates it as a whole, so
  // the fix is one sentence, not three.
  'ai-config.vision-incomplete' ||
  'ai-config.vision-model-empty' ||
  'ai-config.vision-vault-key-empty' => l10n.aiConfigErrorVisionIncomplete,
  // 422 `ai-config.vision-vault-key-mismatch` — the vision slot reuses the
  // extraction key across providers. The screen only offers the same-key
  // toggle within one provider, so this arm is the second client's path (the
  // server stays the authority either way).
  'ai-config.vision-vault-key-mismatch' =>
    l10n.aiConfigErrorVisionVaultKeyMismatch,
  // 422 `ai-config.decision-incomplete` / `-model-empty` /
  // `-vault-key-empty` — a partially set Decision triple. The aggregate
  // validates the triple as a whole, so the fix is one sentence, not three.
  'ai-config.decision-incomplete' ||
  'ai-config.decision-model-empty' ||
  'ai-config.decision-vault-key-empty' => l10n.aiConfigErrorDecisionIncomplete,
  // 422 `ai-config.empty-provider` / `-model` / `-prompt` / `-vault-key` —
  // the aggregate's field validation. The form prevents all four, so this
  // arm is for a second client or a replay, not a path the UI walks.
  'ai-config.empty-provider' ||
  'ai-config.empty-model' ||
  'ai-config.empty-prompt' ||
  'ai-config.empty-vault-key' => l10n.aiConfigErrorIncomplete,
  // 404 `ai-config.not-found` — the row is gone (revoked elsewhere, or a
  // dev data reset). Nothing to retry but the read.
  'ai-config.not-found' => l10n.aiConfigErrorNotFound,
  // 409 `ai-config.already-revoked` — a second revoke of the same config.
  'ai-config.already-revoked' => l10n.aiConfigErrorAlreadyRevoked,
  // 403 `ai-config.vault-key-forbidden` (issue #552) — an opaque key that
  // resolves to a binding the caller does not own. Distinct from
  // `provider-mismatch`: the provider CAN be right, the account is not.
  'ai-config.vault-key-forbidden' => l10n.aiConfigErrorVaultKeyForbidden,
  'ai_config.orphaned_credential' => l10n.aiConfigErrorOrphaned,
  // 409-armed client-side guard (issue #723): the decision model is
  // configured but no decision API key is available (none remembered,
  // none entered) — the client refuses BEFORE dispatching a config
  // create/PATCH the backend would reject with an unusable binding.
  'ai_config.decision_key_missing' => l10n.aiConfigDecisionKeyMissing,
  // 409-armed client-side guard (issue #1014): the vision slot names a provider
  // that is not the extraction provider, and no vision API key is available
  // (none remembered, none entered). Refused BEFORE dispatching a config
  // create/PATCH the backend would reject — and the server re-validates the
  // binding anyway (defence in depth, never a client-only rule).
  'ai_config.vision_key_missing' => l10n.aiConfigVisionKeyMissing,
  // Client-detected (issue #769): the save was acknowledged but the
  // read-back of `GET /v1/ai-import/config/{id}` did not contain the
  // submitted Decision Model triple. No server problem carries this code —
  // it exists because a 2xx alone must not be reported as "configured".
  'ai_config.decision_not_persisted' => l10n.aiConfigDecisionNotPersisted,
  'provider.unavailable' => l10n.aiConfigErrorProvider,
  // Wire code of the backend's `ai-import.disabled` problem (issue
  // #422). The disabled state is a server configuration, NOT a
  // transient failure — the UI renders it without a retry affordance.
  'ai-import.disabled' => l10n.aiConfigErrorDisabled,
  _ when error.code.startsWith('transport.') => l10n.aiConfigErrorNetwork,
  _ => l10n.aiConfigErrorGeneric(error.code),
};

/// True when the backend refused the call because the AI import feature is
/// disabled on this instance (wire code `ai-import.disabled`, status 404,
/// issue #422). Distinct from a genuine `domain.not-found`: retrying cannot
/// fix a feature flag, so the UI must not offer a retry affordance.
bool isAiImportDisabled(ProblemError error) =>
    error.code == 'ai-import.disabled';

/// True when the backend denied the call on the credential-role gate (issue
/// #470's scoped 403 arms: `ai-config.forbidden` for AI-config
/// management/discovery, `settings.forbidden` for settings credentials).
/// A scoped authorization denial is NOT a retryable load error — retrying
/// cannot flip a role — so the UI renders the "administrator role
/// required" narrative ([aiConfigErrorCopy]) WITHOUT a retry affordance.
bool isAiConfigAuthzDenied(ProblemError error) =>
    error.code == 'ai-config.forbidden' ||
    error.code == 'settings.forbidden' ||
    // Issue #816: the client-detected mirror of the same predicate.
    error.code == kAiConfigCapabilityDeniedCode;

/// True when [error] says the backend produced NO answer at all (issue #809):
/// a transport-level failure — connection refused/DNS (`connectionError`), a
/// connect/send/receive timeout, or an unclassified transport failure
/// (`unknown`). Those stable codes come from `problemErrorFromDio`.
///
/// This is deliberately NOT `transport.*` as a whole: `transport.badResponse`
/// means the backend DID answer with something unusable, which is a different
/// fact (the generic discovery-error card is honest for it). The distinction
/// matters because a failed read must never be rendered as "no configuration
/// exists", and an unreachable backend must never look like a permission
/// problem.
bool isBackendUnreachable(ProblemError error) => switch (error.code) {
  'transport.connectionError' ||
  'transport.connectionTimeout' ||
  'transport.sendTimeout' ||
  'transport.receiveTimeout' ||
  'transport.unknown' => true,
  _ => false,
};
