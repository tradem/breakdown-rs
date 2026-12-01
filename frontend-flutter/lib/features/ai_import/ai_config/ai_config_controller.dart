// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: glm-5.3-flash (opencode-go)

import 'dart:async';

import 'package:breakdown_api/breakdown_api.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:meta/meta.dart';
import 'package:fpdart/fpdart.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../auth/auth_providers.dart';
import '../../../auth/capabilities.dart';
import '../../../core/problem_error.dart';
import '../../../core/result.dart';
import '../../../data/ai_config_repository.dart';
import '../../../data/ai_import_handoff_store.dart';
import '../../../data/ai_import_providers.dart';
import '../../../data/settings/api_base_override_store.dart';
import '../../../domain/reconciliation/reconciliation_scheduler.dart';
import 'ai_config_state.dart';
import 'decision_round_trip.dart';

part 'ai_config_controller.g.dart';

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
@riverpod
Future<Result<List<AiConfigView>>> aiConfigDiscovery(Ref ref) async {
  final capabilities = ref.read(myCapabilitiesProvider);
  final known = capabilities.value;
  if (known != null && known.isDenied) {
    return Left(ProblemError(code: kAiConfigCapabilityDeniedCode, status: 403));
  }
  return ref.watch(aiConfigRepositoryProvider).listConfigs();
}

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
@riverpod
Future<Result<AiProviderHealthView>> aiProviderHealth(
  Ref ref,
  String providerKey,
) async {
  // Sync `ref.read`, exactly like [aiConfigDiscovery] (the two mirrors must not
  // disagree about when a denial applies): a resolved `false` denies, and an
  // UNKNOWN answer — loading or failed — never does. Reading instead of watching
  // is deliberate: a late capability answer must not re-dispatch a read that
  // already went out. In practice the answer is resolved before this screen
  // exists, because the Settings entry that owns the route watches it.
  final known = ref.read(myCapabilitiesProvider).value;
  if (known != null && known.isDenied) {
    return Left(ProblemError(code: kAiConfigCapabilityDeniedCode, status: 403));
  }
  return ref
      .watch(aiConfigRepositoryProvider)
      .fetchProviderHealth(providerKey: providerKey);
}

/// The remembered hand-off state for the authenticated subject (task 1.3).
@riverpod
Future<AiImportHandoffState> aiImportHandoff(Ref ref) async {
  final session = await ref.watch(authSessionControllerProvider.future);
  final sub = session?.sub ?? '';
  final res = await ref.watch(aiImportHandoffStoreProvider).read(sub);
  return res.getRight().toNullable() ?? AiImportHandoffState.empty;
}

/// Provider/model discovery (D7): the curated catalog from the routes —
/// no hardcoded ids. Every [AiProviderInfo] carries the backend-decided
/// `decisionCapable` capability (issue #736), so the Decision provider
/// picker reads the decision-capable set from THIS route rather than
/// mirroring it as a client-side allowlist. A 404 (AI import disabled) or
/// a transport failure degrades honestly in the screen.
@riverpod
Future<Result<List<AiProviderInfo>>> aiProviders(Ref ref) =>
    ref.watch(aiConfigRepositoryProvider).listProviders();

/// The selected provider's model set. A 422 (unknown provider) surfaces
/// as `Err` — the "provider unavailable" degradation.
@riverpod
Future<Result<List<ModelInfo>>> aiProviderModels(Ref ref, String key) =>
    ref.watch(aiConfigRepositoryProvider).listModels(key);

/// The selected DECISION provider's curated model set (issue #731):
/// `GET /v1/ai-import/providers/{key}/decision-models` — a distinct route
/// and catalog from [aiProviderModels] (the provider's decision ids such as
/// `clef-flash`/`clef`, never its extraction list). Same 422 → "provider
/// unavailable" degradation as the assistant picker.
@riverpod
Future<Result<List<ModelInfo>>> aiDecisionProviderModels(Ref ref, String key) =>
    ref.watch(aiConfigRepositoryProvider).listDecisionModels(key);

/// The selected provider's curated IMAGE-generation model set (issue #732):
/// `GET /v1/ai-import/providers/{key}/image-models` — a distinct route and
/// catalog from [aiProviderModels] (e.g. `gemini-*-image`/`gpt-image-*`,
/// empty for text-only providers). Same 422 → "provider unavailable"
/// degradation as the assistant picker.
@riverpod
Future<Result<List<ModelInfo>>> aiImageProviderModels(Ref ref, String key) =>
    ref.watch(aiConfigRepositoryProvider).listImageModels(key);

/// The selected VISION provider's curated page-image model set (issue #1014):
/// `GET /v1/ai-import/providers/{key}/vision-models` — a distinct route and
/// catalog from [aiProviderModels], [aiDecisionProviderModels] and
/// [aiImageProviderModels]. A provider whose vision catalogue this workspace
/// cannot verify serves an EMPTY 200 list, so the picker collapses to
/// "— keine —" instead of offering the assistant (text) list — the #732 bug
/// class this route exists to prevent.
@riverpod
Future<Result<List<ModelInfo>>> aiVisionProviderModels(Ref ref, String key) =>
    ref.watch(aiConfigRepositoryProvider).listVisionModels(key);

/// `GET /v1/ai-import/defaults` (issue #471): the deployment's single-source
/// prompt defaults (script/schedule). Feeds the first-run prompt prefill; a
/// failure degrades to empty editable fields — never a blocking error state.
@riverpod
Future<Result<AiImportDefaults>> aiImportDefaults(Ref ref) =>
    ref.watch(aiConfigRepositoryProvider).fetchDefaults();

/// The ephemeral form-draft data (immutable snapshot). Kept in its own
/// [Notifier] so it survives controller rebuilds (the reference pattern:
/// `SeasonOverlays`); the masked key is deliberately NOT here — the
/// secret is a submit-time parameter only (D6).
class AiConfigDraftData {
  AiConfigDraftData({
    this.selectedProviderKey,
    this.selectedAssistantModelId,
    this.selectedImageModelId,
    this.assistantModelTouched = false,
    this.imageModelTouched = false,
    this.selectedVisionProviderKey,
    this.selectedVisionModelId,
    this.visionProviderTouched = false,
    this.visionModelTouched = false,
    this.useSameVisionKey = true,
    this.useSameVisionKeyTouched = false,
    this.visionZdrAttested,
    this.visionZdrCredential,
    this.visionZdrEditGeneration = 0,
    this.visionZdrConfirmation,
    this.selectedDecisionProviderKey,
    this.selectedDecisionModelId,
    this.decisionProviderTouched = false,
    this.decisionModelTouched = false,
    this.useSameDecisionKey = true,
    this.useSameDecisionKeyTouched = false,
    this.costDisplayPreference,
    this.reasoningEffort,
    this.zdrAttested,
    this.zdrCredential,
    this.zdrEditGeneration = 0,
    this.zdrConfirmation,
    this.scriptPrompt = '',
    this.schedulePrompt = '',
    this.scriptPromptTouched = false,
    this.schedulePromptTouched = false,
    this.unresolvedRecords = const <AiConfigKey, AiConfigUnresolved>{},
    this.fallbackConfig,
    this.fallbackConfigOwner,
    this.fallbackConfigBase,
  });

  String? selectedProviderKey;
  String? selectedAssistantModelId;
  String? selectedImageModelId;

  /// The drafted optional Decision / Scoring Model configuration
  /// (issue #723). [selectedDecisionProviderKey] is `null` = disabled.
  String? selectedDecisionProviderKey;
  String? selectedDecisionModelId;

  /// True once the user picked (or disabled) the decision provider, so the
  /// configured view's value is not restored after an explicit change.
  bool decisionProviderTouched;

  /// True once the user picked the decision model, so the configured
  /// view's value is not restored after an explicit change.
  bool decisionModelTouched;

  /// The drafted "Use same API key as extraction" toggle (issue #723).
  bool useSameDecisionKey;

  /// True once the user flipped the toggle. Until then the value is
  /// DERIVED from the stored config on every build (CodeRabbit review):
  /// a stored split-billing binding (decision key ≠ extraction key) must
  /// not silently rebind to the extraction key just because the draft
  /// default is `true` — an unrelated prompt edit would move billing.
  bool useSameDecisionKeyTouched;

  /// True once the user picked a provider, so the old assistant model is
  /// not restored from the configured view after a provider change.
  bool assistantModelTouched;

  /// True once the user picked (or cleared) the image model, so an
  /// explicit `null` is honoured instead of falling back to the config —
  /// without it the optional image model could never be cleared.
  bool imageModelTouched;

  /// The drafted optional VISION (page-image) slot (issue #1014).
  /// [selectedVisionProviderKey] `null` = the fallback contract ("— wie
  /// Assistent —": the assistant pair carries the page images).
  String? selectedVisionProviderKey;
  String? selectedVisionModelId;

  /// True once the user picked (or reset to the assistant fallback) the vision
  /// provider, so a stored triple is not restored after an explicit change.
  bool visionProviderTouched;

  /// True once the user picked the vision model. Without it a `null` would fall
  /// back to the stored model and the slot could never be cleared.
  bool visionModelTouched;

  /// The drafted "same key as extraction" toggle for the vision slot. Derived
  /// from the stored binding until it is touched, exactly like
  /// [useSameDecisionKey] — a stored split-billing vision binding must not
  /// rebind to the extraction key because an unrelated prompt was edited.
  bool useSameVisionKey;
  bool useSameVisionKeyTouched;

  /// The drafted zero-data-retention attestation of the VISION provider account
  /// (issue #1014). `null` = untouched — the stored value (or the fail-closed
  /// `false`) applies. A VALUE rather than a tri-state, because revoking an
  /// attestation must be expressible from the app.
  bool? visionZdrAttested;

  /// The provider ACCOUNT ([AiConfigAccount]) the drafted vision attestation
  /// was given for (issue #1014 review), or `null` when it was drafted before
  /// any credential existed. A ZDR attestation describes a provider ACCOUNT, so
  /// the draft is only applied to the credential it describes: flipping the
  /// "same key" toggle — or picking another vision provider — replaces the
  /// resolved account, and the attestation must not travel with it.
  AiConfigAccount? visionZdrCredential;

  /// Bumped on every vision-attestation EDIT (a flip of the toggle, or the
  /// reset a vision-provider change performs), so a save can tell "nobody
  /// touched it since" from "the operator changed their mind while the request
  /// was in flight". `reset()` ADVANCES it rather than restarting it.
  int visionZdrEditGeneration;

  /// A saved vision attestation whose read-back had not caught up when the save
  /// was acknowledged, recorded as `(aggregate version, submitted value, edit
  /// generation at dispatch, save sequence at dispatch)` — the [zdrConfirmation]
  /// rule for the page-image slot. Without it a confirmed `true` would outlive
  /// its save and re-assert itself for an account another client has since
  /// revoked.
  ///
  /// [sequence] is the marker's OWNERSHIP token (issue #1014 review): the edit
  /// generation is not save-unique — two saves dispatched without an attestation
  /// edit between them share it — so an earlier settlement could clear the
  /// marker a later save depends on.
  ({int? version, bool value, int generation, int sequence})?
  visionZdrConfirmation;
  String scriptPrompt;
  String schedulePrompt;

  /// Per-field touched flags (CodeRabbit review, PR #489): once the user
  /// edits a prompt field, THAT field's draft text is authoritative and the
  /// first-run defaults prefill (issue #471) must NOT fall through for it —
  /// so clearing a field stays a real "remove prompt" intent instead of
  /// silently resurrecting the default. The OTHER field keeps its prefill
  /// until the user touches it too (editing the script prompt must not
  /// wipe the prefilled schedule prompt).
  bool scriptPromptTouched;
  bool schedulePromptTouched;

  /// The drafted preferred primary cost display metric (issue #675).
  /// `null` = untouched — the configured view's value (or the `token`
  /// default) applies.
  CostDisplayPreference? costDisplayPreference;

  /// The drafted `reasoning_effort` (2026-11-20 investigation). `null` =
  /// untouched — the configured choice (or `auto`) applies. A drafted value
  /// OUTSIDE the selected model's declared set is normalised to `auto` when
  /// the model changes, so an invalid pair is never dispatched.
  ReasoningEffortChoice? reasoningEffort;

  /// The drafted zero-data-retention attestation (issue #968). `null` =
  /// untouched — the configured view's value (or `false`) applies. A VALUE
  /// rather than a tri-state on the wire: revoking an attestation must be
  /// expressible from the app, and the generated client omits nulls.
  bool? zdrAttested;

  /// The provider ACCOUNT ([AiConfigAccount]) this drafted attestation was
  /// given for, or `null` when it was drafted before any credential existed
  /// (issue #968 review). A draft is only ever used for the credential it
  /// describes: when discovery loads a credential another client replaced, the
  /// draft no longer applies and the stored (fail-closed) value governs until
  /// the operator attests the replacement.
  AiConfigAccount? zdrCredential;

  /// Bumped on every attestation EDIT (a flip of the toggle, or the reset a
  /// provider change performs), so a save can tell "nobody touched it since"
  /// from "the operator changed their mind while the request was in flight".
  /// `reset()` ADVANCES it rather than restarting it, so a later draft is never
  /// indistinguishable from an earlier one.
  int zdrEditGeneration;

  /// A saved attestation whose read-back had not caught up when the save was
  /// acknowledged, recorded as `(aggregate version, submitted value, edit
  /// generation at dispatch)` (issue #968 review). It lives in this KEEP-ALIVE
  /// store rather than on the auto-disposed controller, so the confirmation
  /// still retires the draft after the screen was closed and reopened.
  /// `version` is the aggregate version the dispatch was ACKNOWLEDGED at, or
  /// `null` when the outcome is unknown (an ambiguous timeout that the read-back
  /// could not settle) — then the next discovery answer settles it, whatever it
  /// says. `sequence` is the save-dispatch token that OWNS the marker (issue
  /// #1014 review): the edit generation alone cannot tell two saves apart.
  ({int? version, bool value, int generation, int sequence})? zdrConfirmation;

  /// Every unresolved-create handle, keyed by its scope ([AiConfigKey], issue
  /// #1014 review).
  ///
  /// These decide whether the recovery card renders, so they belong in the
  /// WATCHED state — unlike their BOOKKEEPING ([AiConfigRecoveryState]: in-flight
  /// flags, save token, completed-cleanup marker, acknowledged version), which
  /// the keep-alive notifier owns OUTSIDE `state` (a watched mutation would
  /// rebuild every listener and drop an ephemeral `commandError`). Keyed by
  /// account + backend + aggregate: a create on one backend can neither overwrite
  /// nor hide the handle of a create on another, and two ambiguous creates in one
  /// scope each keep their own.
  Map<AiConfigKey, AiConfigUnresolved> unresolvedRecords;

  /// The configuration the remembered-id fallback read when the discovery LIST
  /// failed (issue #1014 review). It lives here rather than in the built state
  /// because every selection is derived from it: the fallback has to reach
  /// `build`, which re-derives the whole form — and it must survive the
  /// controller's disposal, since a re-opened screen must render the same
  /// configuration instead of an empty first-run form.
  AiConfigView? fallbackConfig;

  /// The backend the cached [fallbackConfig] was read FROM (issue #1014 review).
  ///
  /// The account alone is not enough: a base switch keeps the signed-in subject,
  /// so a view fetched from backend A must not render on backend B — its id and
  /// version belong to a different server, and the next save would send them
  /// there.
  String? fallbackConfigBase;

  /// The account ([AuthSession.sub]) [fallbackConfig] was read for (issue
  /// #1014 review).
  ///
  /// This store is KEEP-ALIVE, so the cache outlives the session that filled
  /// it: without the owning account, an account switch would render the
  /// PREVIOUS user's configuration on the first failed discovery — and, worse,
  /// the cached form would replace a resolved `ai-config.forbidden` denial. The
  /// cache is therefore only ever used for the account that produced it.
  String? fallbackConfigOwner;
}

/// Maps a wire LEVEL to the choice the picker offers. `ReasoningEffort` is the
/// provider-side level; `ReasoningEffortChoice` is what a configuration stores
/// (the same four levels plus `auto`). Written out rather than derived from
/// `ReasoningEffortChoice.values`, so adding a level to one type cannot silently
/// add a choosable option the provider never declared.
ReasoningEffortChoice reasoningEffortChoiceFor(
  ReasoningEffort level,
) => switch (level) {
  ReasoningEffort.minimal => ReasoningEffortChoice.minimal,
  ReasoningEffort.low => ReasoningEffortChoice.low,
  ReasoningEffort.medium => ReasoningEffortChoice.medium,
  ReasoningEffort.high => ReasoningEffortChoice.high,
  // `EnumClass` is not a Dart enum, so the analyzer cannot prove
  // exhaustiveness; `high` is the ceiling by construction (see the type doc).
  _ => ReasoningEffortChoice.high,
};

/// Ephemeral draft store: mutations go through [mutate] so watchers (the
/// controller's build) rebuild on every draft change.
@Riverpod(keepAlive: true)
class AiConfigDrafts extends _$AiConfigDrafts {
  /// The recovery BOOKKEEPING ([AiConfigRecoveryState]): one owner for the
  /// in-flight flags, the save-dispatch token, the completed-cleanup marker and
  /// the acknowledged aggregate version.
  ///
  /// It is a plain field of this KEEP-ALIVE notifier, deliberately NOT part of
  /// `state`. A watched mutation rebuilds every listening controller, and a
  /// rebuild re-derives the built screen state from scratch — which DROPS an
  /// ephemeral `commandError`. Publishing the Clean up's in-flight flag through
  /// `state` therefore silenced the very banner its own failure had just set
  /// (caught by `ai_config_screen_test`'s retry-cleanup case). The RECORDS stay in
  /// `state`, because they decide whether the recovery card renders.
  AiConfigRecoveryState _recovery = const AiConfigRecoveryState();

  /// The current recovery bookkeeping. Read-only: mutate through
  /// [updateRecovery] so no listener is notified.
  AiConfigRecoveryState get recovery => _recovery;

  /// Applies [fn] to the bookkeeping WITHOUT notifying listeners.
  void updateRecovery(
    AiConfigRecoveryState Function(AiConfigRecoveryState) fn,
  ) {
    _recovery = fn(_recovery);
  }

  @override
  AiConfigDraftData build() => AiConfigDraftData();

  /// Applies [fn] to a shallow copy and publishes it.
  void mutate(void Function(AiConfigDraftData d) fn) {
    final next = AiConfigDraftData(
      selectedProviderKey: state.selectedProviderKey,
      selectedAssistantModelId: state.selectedAssistantModelId,
      selectedImageModelId: state.selectedImageModelId,
      assistantModelTouched: state.assistantModelTouched,
      imageModelTouched: state.imageModelTouched,
      selectedVisionProviderKey: state.selectedVisionProviderKey,
      selectedVisionModelId: state.selectedVisionModelId,
      visionProviderTouched: state.visionProviderTouched,
      visionModelTouched: state.visionModelTouched,
      useSameVisionKey: state.useSameVisionKey,
      useSameVisionKeyTouched: state.useSameVisionKeyTouched,
      visionZdrAttested: state.visionZdrAttested,
      visionZdrCredential: state.visionZdrCredential,
      visionZdrEditGeneration: state.visionZdrEditGeneration,
      visionZdrConfirmation: state.visionZdrConfirmation,
      selectedDecisionProviderKey: state.selectedDecisionProviderKey,
      selectedDecisionModelId: state.selectedDecisionModelId,
      decisionProviderTouched: state.decisionProviderTouched,
      decisionModelTouched: state.decisionModelTouched,
      useSameDecisionKey: state.useSameDecisionKey,
      useSameDecisionKeyTouched: state.useSameDecisionKeyTouched,
      costDisplayPreference: state.costDisplayPreference,
      reasoningEffort: state.reasoningEffort,
      zdrAttested: state.zdrAttested,
      zdrCredential: state.zdrCredential,
      zdrEditGeneration: state.zdrEditGeneration,
      zdrConfirmation: state.zdrConfirmation,
      scriptPrompt: state.scriptPrompt,
      schedulePrompt: state.schedulePrompt,
      scriptPromptTouched: state.scriptPromptTouched,
      schedulePromptTouched: state.schedulePromptTouched,
      unresolvedRecords: Map<AiConfigKey, AiConfigUnresolved>.of(
        state.unresolvedRecords,
      ),
      fallbackConfig: state.fallbackConfig,
      fallbackConfigOwner: state.fallbackConfigOwner,
      fallbackConfigBase: state.fallbackConfigBase,
    );
    fn(next);
    state = next;
  }

  /// Drops every draft so the next build re-seeds the form from the stored
  /// configuration (the explicit "discard" action of the screen's
  /// unsaved-changes bar). Touched flags are part of the draft, so a reset
  /// also stops a stale draft pick from shadowing the stored value.
  ///
  /// [AiConfigDraftData.unresolved] is deliberately PRESERVED: it is not a
  /// form value but the outcome of an ambiguous create — the only in-app
  /// handle on the credential's settings identity. Clearing it would delete the
  /// "configuration state unknown" card together with its Re-check / Clean-up
  /// actions, leaving an orphaned server-held key that the app can no longer
  /// resolve (CodeRabbit review, PR #807). The two states can coexist: a
  /// discovery that later finds the config renders the configured form while
  /// the create stays unconfirmed.
  ///
  /// [AiConfigDraftData.fallbackConfig] is the ONE exception that is
  /// account-scoped rather than absolute: it survives for the account that read
  /// it and is dropped for any other (issue #1014 review) — see the body.
  void reset() {
    // A "discard" must not lose the remembered-config fallback (issue #1014
    // review) — it is the only in-app handle on a configuration the list
    // route could not serve. It must not CARRY it across an identity change
    // either: the cache belongs to the account that read it, so a reset for
    // another account (sign-out clears the session before the reset runs)
    // drops it, and the next failed discovery reads it again for the account
    // that is actually signed in.
    final owner = state.fallbackConfigOwner;
    final currentAccount = ref.read(authSessionControllerProvider).value?.sub;
    // A cache with no BACKEND can never be served (`build` requires the base to
    // match), so keeping it would only keep a dead view alive (issue #1014
    // review).
    final keepsFallback =
        owner != null &&
        currentAccount != null &&
        owner == currentAccount &&
        state.fallbackConfigBase != null;
    // The BACKEND travels with the cache for the same reason the owner does
    // (issue #1014 review): a view from another server is not this screen's.
    final keptBase = keepsFallback ? state.fallbackConfigBase : null;
    state = AiConfigDraftData(
      // ADVANCED, never restarted (issue #968 review): a draft created after a
      // reset must not share the generation of one that predates it, or a
      // settle could mistake it for the draft it was given for.
      zdrEditGeneration: state.zdrEditGeneration + 1,
      visionZdrEditGeneration: state.visionZdrEditGeneration + 1,
      // Keyed by scope, so a reset must not lose ANOTHER scope's handle either
      // (a sign-out keeps them; `unresolvedRecordFor` renders only the current
      // one — issue #1014 review).
      unresolvedRecords: Map<AiConfigKey, AiConfigUnresolved>.of(
        state.unresolvedRecords,
      ),
      fallbackConfig: keepsFallback ? state.fallbackConfig : null,
      fallbackConfigOwner: keepsFallback ? owner : null,
      fallbackConfigBase: keptBase,
    );
  }
}

/// The bounded read-back's verdict (issue #769): [error] is `null` exactly
/// when the stored view confirmed the submitted Decision Model triple;
/// [stored] is the last view the server DID serve, so a caller reporting a
/// mismatch can replace its stale cached configuration with the authoritative
/// one instead of re-sending the pre-dispatch version (a guaranteed 409).
typedef DecisionRoundTripVerdict = ({
  ProblemError? error,
  AiConfigView? stored,

  /// Whether a read-back also confirmed the attestation the dispatch
  /// submitted at the acknowledged version (issue #968 review). Independent of
  /// [error]: the save can be fully confirmed for the Decision Model while the
  /// projection has not caught up for the attestation, and that is NOT a
  /// failure — only an unconfirmed draft retirement.
  bool attestationConfirmed,
});

/// The resolved VISION (page-image) binding of a create/PATCH (issue #1014).
///
/// The vision slot resolves like the Decision slot — assistant fallback, same-key
/// reuse, a remembered credential, or a newly bound one — and each of those has
/// a different effect on what the caller must do afterwards, so the outcome is a
/// small explicit value rather than three parallel nullable locals.
class _VisionBinding {
  const _VisionBinding({
    this.provider,
    this.model,
    this.vaultKeyId,
    this.zdrAttested = false,
    this.handoff,
    this.partial,
    this.error,
  });

  /// `null` = the assistant fallback: the wire triple is cleared and
  /// [zdrAttested] is the fail-closed `false`.
  final LlmProvider? provider;
  final String? model;
  final String? vaultKeyId;
  final bool zdrAttested;

  /// The credential this resolution CREATED — retained by the caller so a retry
  /// never requires re-entering the key.
  final CredentialHandoff? handoff;

  /// The aggregate identity of a hand-off that failed AFTER its submission; the
  /// create path rolls it back so no orphaned vault credential survives.
  final IdVersionResponse? partial;

  /// Non-null exactly when the save must be aborted before dispatching.
  final ProblemError? error;
}

/// Everything ONE save dispatch must keep using after it suspends (issue #1014
/// review).
///
/// The controller is AUTO-DISPOSE and its `Ref` dies with it, so a value read
/// through `ref` after an `await` is either a lie (the client switched backend,
/// the session changed) or a throw. This object is captured ONCE, before the
/// first suspension, and every later step — the credential hand-offs, the POST,
/// the reconciliation, the rollbacks, the DELETEs — takes it instead of reading
/// the world again.
///
/// The two phases are deliberate, not an oversight:
///
/// * [AiConfigDispatch.capture] takes the facts that must not be re-read: the
///   backend, the account, the transport, the scheduler and the dispatch tokens
///   (attestation generations + save sequence).
/// * [AiConfigDispatch.resolved] adds what only the save's own resolution can
///   know (which providers and credentials the dispatch ended up creating).
///   It COPIES the captured half verbatim, so completing the object can never
///   re-read anything either.
@immutable
class AiConfigDispatch {
  const AiConfigDispatch._({
    required this.scopeAccount,
    required this.scopeBase,
    required this.repo,
    required this.scheduler,
    required this.zdrGeneration,
    required this.visionZdrGeneration,
    required this.saveSequence,
    required this.drafts,
    required this.handoffStore,
    this.extractionProvider,
    this.visionProvider,
    this.visionVaultKeyId,
    this.visionProviderKey,
    this.visionCredential,
    this.visionZdrAttestedSubmitted = false,
    this.decisionProviderKey,
    this.decisionCredential,
  });

  /// Captures the dispatch BEFORE its first `await`.
  factory AiConfigDispatch.capture({
    required String scopeAccount,
    required String scopeBase,
    required AiConfigRepository repo,
    required ReconciliationScheduler scheduler,
    required int zdrGeneration,
    required int? visionZdrGeneration,
    required int saveSequence,
    required AiConfigDrafts drafts,
    required AiImportHandoffStore handoffStore,
  }) => AiConfigDispatch._(
    scopeAccount: scopeAccount,
    scopeBase: scopeBase,
    repo: repo,
    scheduler: scheduler,
    zdrGeneration: zdrGeneration,
    visionZdrGeneration: visionZdrGeneration,
    saveSequence: saveSequence,
    drafts: drafts,
    handoffStore: handoffStore,
  );

  /// The account this dispatch ran for, and the backend it ran against — both
  /// captured at the POST, because the reconciliation can resume after a base
  /// switch or a sign-out, and the recovery record must describe the backend the
  /// command actually went to.
  final String scopeAccount;
  final String scopeBase;

  /// The ONE transport of this dispatch: hand-offs, POST, reconciliation and
  /// every DELETE go through it.
  final AiConfigRepository repo;

  /// The bounded-retry scheduler of this dispatch.
  final ReconciliationScheduler scheduler;

  /// The attestation edit generations and the marker-ownership token captured at
  /// the ORIGINAL dispatch, so a later flip is never mistaken for this save's
  /// own, and a settlement never clears a marker a LATER save recorded.
  final int zdrGeneration;
  final int? visionZdrGeneration;
  final int saveSequence;

  /// The KEEP-ALIVE form notifier and the hand-off store — captured with the
  /// dispatch, BEFORE the POST (issue #1014 review). The recovery record can
  /// then be written even when the operator leaves while the POST is in flight:
  /// a reconciliation started on a disposed controller used to throw on its very
  /// first `ref.read`, losing the only handle on the credentials it created.
  final AiConfigDrafts drafts;
  final AiImportHandoffStore handoffStore;

  /// The providers and credentials this dispatch resolved (phase two).
  final LlmProvider? extractionProvider;
  final LlmProvider? visionProvider;
  final String? visionVaultKeyId;
  final String? visionProviderKey;
  final CredentialHandoff? visionCredential;

  /// The page-image attestation this dispatch ACTUALLY SUBMITTED — never the
  /// pre-resolution form value: the resolver may have failed a `true` closed.
  final bool visionZdrAttestedSubmitted;

  final String? decisionProviderKey;
  final CredentialHandoff? decisionCredential;

  /// Phase two: the same captured dispatch plus what the save resolved.
  AiConfigDispatch resolved({
    LlmProvider? extractionProvider,
    LlmProvider? visionProvider,
    String? visionVaultKeyId,
    String? visionProviderKey,
    CredentialHandoff? visionCredential,
    bool visionZdrAttestedSubmitted = false,
    String? decisionProviderKey,
    CredentialHandoff? decisionCredential,
  }) => AiConfigDispatch._(
    scopeAccount: scopeAccount,
    scopeBase: scopeBase,
    repo: repo,
    scheduler: scheduler,
    zdrGeneration: zdrGeneration,
    visionZdrGeneration: visionZdrGeneration,
    saveSequence: saveSequence,
    drafts: drafts,
    handoffStore: handoffStore,
    extractionProvider: extractionProvider,
    visionProvider: visionProvider,
    visionVaultKeyId: visionVaultKeyId,
    visionProviderKey: visionProviderKey,
    visionCredential: visionCredential,
    visionZdrAttestedSubmitted: visionZdrAttestedSubmitted,
    decisionProviderKey: decisionProviderKey,
    decisionCredential: decisionCredential,
  );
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
@Riverpod(keepAlive: false)
class AiConfigController extends _$AiConfigController {
  AiConfigDrafts get _draftsNotifier =>
      ref.read(aiConfigDraftsProvider.notifier);

  /// The next save-dispatch token, minted by the KEEP-ALIVE form notifier (see
  /// [AiConfigRecoveryState.nextSaveSequence]): a counter on this auto-dispose
  /// controller restarted at `0` for every re-opened screen, so two different
  /// saves could carry the same ownership token.
  int _nextSaveSequence() {
    final drafts = _draftsNotifier;
    drafts.updateRecovery((r) => r.nextSaveSequence());
    return drafts.recovery.saveSequence;
  }

  @override
  AiConfigScreenState build() {
    final discovery = ref.watch(aiConfigDiscoveryProvider);
    final providers = ref.watch(aiProvidersProvider);
    final promptDefaults = ref.watch(aiImportDefaultsProvider);
    final drafts = ref.watch(aiConfigDraftsProvider);
    // The account this form is rendered FOR (issue #1014 review): the
    // remembered-config cache below is identity-scoped, and watching the session
    // is what makes an identity change re-derive the form instead of leaving the
    // previous account's configuration in place. `null` while the session
    // resolves or after a sign-out — then no cached view may be used.
    final accountSub = ref.watch(authSessionControllerProvider).value?.sub;
    // The effective backend (issue #1014 review): WATCHED, so a runtime base
    // switch re-evaluates the unresolved-scope filter below instead of leaving a
    // recovery card for a backend this client no longer talks to.
    final runtimeBase = ref.watch(runtimeApiBaseProvider);
    final effectiveApiBase =
        runtimeBase ?? ref.watch(appConfigProvider).apiBase;

    // List-first with remembered-id fallback (D2): the discovery list is
    // authoritative; an empty list (or one of only revoked configs) is the
    // first-run state. The remembered id only fast-paths a get-by-id when
    // the list route itself failed (fire-and-forget below — build() stays
    // sync; the read lands through a self-invalidate).
    AiConfigView? config;
    ProblemError? discoveryError;
    switch (discovery) {
      case AsyncData(:final value):
        value.match((err) => discoveryError = err, (configs) {
          final active = configs.where((c) => !c.revoked).toList();
          config = active.isEmpty ? null : active.first;
        });
      case AsyncError(:final error):
        discoveryError = error is ProblemError
            ? error
            : ProblemError(code: 'unknown', detail: '$error');
      case _:
        discoveryError = null;
    }
    final failedDiscovery = discoveryError;
    if (config == null && failedDiscovery != null) {
      // A RESOLVED authorization denial OR a disabled deployment is a RENDERED
      // state, never a cached one (issue #1014 review): substituting the
      // remembered view here kept `config` non-null, so the screen's dedicated
      // branch (`state.config == null`) never ran — a caller whose credential
      // role was revoked went on editing a configuration the server refuses, and
      // a deployment with AI import switched OFF rendered an editor for a
      // feature that cannot dispatch. Nothing is re-read either: retrying cannot
      // flip a role, and re-reading cannot enable a flag.
      if (!isAiConfigAuthzDenied(failedDiscovery) &&
          !isAiImportDisabled(failedDiscovery)) {
        // The fallback view is the CONFIGURATION, not a field patch (issue
        // #1014 review): every selection below is derived from [config], so
        // writing it into the built state alone left the
        // provider/vision/model fields at their first-run `null`s — the form
        // rendered a configuration with EMPTY pickers, and a prompt-only save
        // then dispatched those `null`s, which the save resolver reads as the
        // explicit "— wie Assistent —" clear.
        //
        // The cache only answers for the account that READ it: this store is
        // keep-alive and outlives the session, so serving it to the next
        // account would render the previous user's configuration.
        final cached = drafts.fallbackConfig;
        final cacheApplies =
            cached != null &&
            accountSub != null &&
            drafts.fallbackConfigOwner == accountSub &&
            // … and only for the BACKEND that produced it: a base switch keeps
            // the subject, so the id and version of A must never be served, or
            // saved, on B (issue #1014 review).
            drafts.fallbackConfigBase == effectiveApiBase;
        config = cacheApplies ? cached : null;
        if (config == null) unawaited(_loadRememberedConfigFallback());
      }
    }

    // Deferred attestation confirmation (issue #968 review): a save whose
    // bounded read-back had not caught up left its draft pending, and the
    // discovery answer that carries the acknowledged version + submitted value
    // is what retires it. Scheduled as a microtask on purpose — the draft store
    // must never be mutated DURING a build of this controller, which would
    // rebuild it while it is building.
    final pendingAttestation = drafts.zdrConfirmation;
    final servedConfig = config;
    if (pendingAttestation != null &&
        servedConfig != null &&
        _settlesConfirmation(
          storedVersion: servedConfig.version,
          storedValue: servedConfig.zdrAttested ?? false,
          pending: pendingAttestation,
        )) {
      final submitted = pendingAttestation.value;
      final generation = pendingAttestation.generation;
      unawaited(
        Future.microtask(() {
          _draftsNotifier.mutate((d) {
            d.zdrConfirmation = null;
            // A flip made AFTER the save stays pending — only the value this
            // save submitted, still untouched since the dispatch, is retired.
            if (d.zdrAttested == submitted &&
                d.zdrEditGeneration == generation) {
              d.zdrAttested = null;
            }
          });
        }),
      );
    }

    // Deferred VISION attestation confirmation (issue #1014 review): the same
    // read-back rule as the primary pair. A save whose bounded read-back had not
    // caught up leaves its draft pending, and the discovery answer carrying the
    // acknowledged version + submitted value retires it — without that, a
    // confirmed `true` outlives its save and re-asserts itself after another
    // client revoked the attestation.
    final pendingVisionAttestation = drafts.visionZdrConfirmation;
    if (pendingVisionAttestation != null &&
        servedConfig != null &&
        _settlesConfirmation(
          storedVersion: servedConfig.version,
          storedValue: servedConfig.visionZdrAttested ?? false,
          pending: pendingVisionAttestation,
        )) {
      final submitted = pendingVisionAttestation.value;
      final generation = pendingVisionAttestation.generation;
      unawaited(
        Future.microtask(() {
          _draftsNotifier.mutate((d) {
            d.visionZdrConfirmation = null;
            if (d.visionZdrAttested == submitted &&
                d.visionZdrEditGeneration == generation) {
              d.visionZdrAttested = null;
            }
          });
        }),
      );
    }

    // "Resolved first-run" — only a discovery that has GENUINELY resolved to
    // "no active config" may feed the prefill/preselect (issue #471).
    // Loading is NOT first-run (an active config may still appear), and a
    // failed discovery is never the first-run state either (its save button
    // would create a second credential).
    final firstRunResolved =
        discovery is AsyncData && config == null && discoveryError == null;

    // First-run provider suggestion: the first curated provider in display
    // order (backend `AiProviderInfo` list order — issue #471). Strictly a
    // fallback: an explicit draft pick wins, a config beats both.
    final suggestedProviderKey = firstRunResolved
        ? switch (providers) {
            AsyncData(:final value) => value.match(
              (_) => null,
              (rows) => rows.isEmpty ? null : rows.first.key,
            ),
            _ => null,
          }
        : null;

    final selectedProviderKey =
        drafts.selectedProviderKey ??
        suggestedProviderKey ??
        config?.provider.name;

    // The catalog as the SCREEN sees it (a failed fetch is an error state, not
    // an empty list). Hoisted ABOVE the credential identities because those need
    // the provider ENUM, not only the operator-facing key (issue #1014 review).
    final providersState = switch (providers) {
      AsyncData(:final value) => value.match(
        (err) =>
            AsyncValue<List<AiProviderInfo>>.error(err, StackTrace.current),
        (rows) => AsyncValue<List<AiProviderInfo>>.data(rows),
      ),
      AsyncError(:final error, :final stackTrace) =>
        AsyncValue<List<AiProviderInfo>>.error(error, stackTrace),
      _ => const AsyncValue<List<AiProviderInfo>>.loading(),
    };

    // The credential the CURRENT form selection describes — via the ONE
    // derivation every mutator shares ([extractionAccountOf], issue #1014
    // review), so a draft recorded at a toggle press and the value re-derived
    // here can never drift apart.
    final selectedConfig = config;
    final draftCredentialIdentity = extractionAccountOf(
      providerKey: selectedProviderKey,
      provider: providerForKey(
        key: selectedProviderKey,
        catalog: providersState,
        storedConfig: selectedConfig,
      ),
      config: selectedConfig,
      retainedVaultKeyId: selectedProviderKey == null
          ? null
          : ref
                .read(aiImportHandoffProvider)
                .value
                ?.credentials[selectedProviderKey]
                ?.vaultKeyId,
    );
    // A drafted attestation applies only to the credential it was drafted for
    // (issue #968 review): once discovery loads a configuration — or a
    // replacement credential — the draft never described, the stored
    // (fail-closed) value governs and the operator must re-attest.
    final draftedZdrApplies =
        drafts.zdrAttested != null &&
        drafts.zdrCredential != null &&
        drafts.zdrCredential == draftCredentialIdentity;

    // The VISION slot's provider, resolved once: the catalogue fetch below and
    // the attestation binding both need it.
    final visionProviderKeyDraft = drafts.visionProviderTouched
        ? drafts.selectedVisionProviderKey
        : (drafts.selectedVisionProviderKey ?? config?.visionProvider?.name);

    // The vision slot's same-key toggle, DERIVED from the stored binding until
    // the operator touches it (see [storedVisionUsesSameKey]) — hoisted out of
    // the returned state because the attestation binding needs the same value.
    final useSameVisionKeyValue = drafts.useSameVisionKeyTouched
        ? drafts.useSameVisionKey
        : storedVisionUsesSameKey(config);

    // The credential the VISION slot's attestation must describe (issue #1014
    // review) — the account the form would use NOW, via the shared derivation
    // ([visionAccountOf]) that the vision toggle uses too:
    //   * no provider = the assistant fallback, so no account and no
    //     attestation;
    //   * same-key reuse: the EXTRACTION credential pays for the page images;
    //   * a stored binding that is an account of its OWN for this extraction
    //     selection ([storedVisionKeyIsOwnAccount]): that account;
    //   * otherwise a credential this save will create (typed, vision slot).
    // A ZDR attestation describes a provider ACCOUNT, not just a provider, so a
    // `true` attested for the split account K2 must never be sent with K1 after
    // the operator enables "same key" — neither the toggle nor the resolver
    // asks for a new confirmation, so the value itself has to fail closed.
    // The whole decision lives in [visionAccountOf] now; the stored-own-account
    // rule it applies is [storedVisionKeyIsOwnAccount].
    // The REMEMBERED page-image credential the hand-off store holds for the
    // provider the slot names (issue #1014 review). Its vault key id is part of
    // the ACCOUNT the slot bills, so it belongs in the identity below — but it is
    // READ, never watched: subscribing here rebuilds this controller on every
    // hand-off invalidate (each save invalidates it) and the rebuild would DROP
    // `commandError`, silencing the banner of a failed command.
    final rememberedVisionVaultKeyId = visionProviderKeyDraft == null
        ? null
        : ref
              .read(aiImportHandoffProvider)
              .value
              ?.visionCredentialFor(visionProviderKeyDraft)
              ?.vaultKeyId;
    final visionCredentialIdentity = visionAccountOf(
      visionProviderKey: visionProviderKeyDraft,
      visionProvider: providerForKey(
        key: visionProviderKeyDraft,
        catalog: providersState,
        storedConfig: selectedConfig,
      ),
      config: selectedConfig,
      extractionProviderKey: selectedProviderKey,
      useSameVisionKey: useSameVisionKeyValue,
      extractionAccount: draftCredentialIdentity,
      rememberedVaultKeyId: rememberedVisionVaultKeyId,
    );
    final draftedVisionZdrApplies =
        drafts.visionZdrAttested != null &&
        drafts.visionZdrCredential != null &&
        drafts.visionZdrCredential == visionCredentialIdentity;

    // The STORED attestation describes the STORED vision account — and which
    // account that is follows from the STORED binding ALONE (issue #1014
    // review): its own key when it has one, the extraction credential when it
    // shares it. Deriving it from the CURRENT selection let a form that moved the
    // vision slot onto the extraction key read the stored OVHcloud attestation as
    // describing OpenAI's extraction key — and then submit `true` for an account
    // nobody attested. It governs only while the form still selects that same
    // account, which the equality of two issued accounts decides on the vault key
    // id alone.
    final storedConfig = selectedConfig;
    final storedVisionCredentialIdentity = storedVisionAccountOf(storedConfig);
    final storedVisionZdrApplies =
        storedVisionCredentialIdentity != null &&
        storedVisionCredentialIdentity == visionCredentialIdentity;

    final models = switch (selectedProviderKey == null
        ? const AsyncValue<Result<List<ModelInfo>>>.loading()
        : ref.watch(aiProviderModelsProvider(selectedProviderKey))) {
      AsyncData(:final value) => value.match(
        (err) => AsyncValue<List<ModelInfo>>.error(err, StackTrace.current),
        (models) => AsyncValue<List<ModelInfo>>.data(models),
      ),
      AsyncError(:final error, :final stackTrace) =>
        AsyncValue<List<ModelInfo>>.error(error, stackTrace),
      _ => const AsyncValue<List<ModelInfo>>.loading(),
    };

    // The DECISION provider's model catalog (issue #723): the dedicated
    // decision-models route (issue #731) — NOT the extraction catalog.
    // Only fetched once a decision provider is picked; the picker renders
    // the honest loading/degraded states otherwise.
    final decisionProviderKeyDraft = drafts.decisionProviderTouched
        ? drafts.selectedDecisionProviderKey
        : (drafts.selectedDecisionProviderKey ??
              config?.decisionProvider?.name);
    final decisionModels = switch (decisionProviderKeyDraft == null
        ? const AsyncValue<Result<List<ModelInfo>>>.loading()
        : ref.watch(
            aiDecisionProviderModelsProvider(decisionProviderKeyDraft),
          )) {
      AsyncData(:final value) => value.match(
        (err) => AsyncValue<List<ModelInfo>>.error(err, StackTrace.current),
        (models) => AsyncValue<List<ModelInfo>>.data(models),
      ),
      AsyncError(:final error, :final stackTrace) =>
        AsyncValue<List<ModelInfo>>.error(error, stackTrace),
      _ => const AsyncValue<List<ModelInfo>>.loading(),
    };

    // The selected provider's IMAGE-generation catalog (issue #732): the
    // dedicated image-models route — NOT the extraction catalog. Empty for
    // text-only providers (the picker collapses to "— none —").
    final imageModels = switch (selectedProviderKey == null
        ? const AsyncValue<Result<List<ModelInfo>>>.loading()
        : ref.watch(aiImageProviderModelsProvider(selectedProviderKey))) {
      AsyncData(:final value) => value.match(
        (err) => AsyncValue<List<ModelInfo>>.error(err, StackTrace.current),
        (models) => AsyncValue<List<ModelInfo>>.data(models),
      ),
      AsyncError(:final error, :final stackTrace) =>
        AsyncValue<List<ModelInfo>>.error(error, stackTrace),
      _ => const AsyncValue<List<ModelInfo>>.loading(),
    };

    // The VISION (page-image) catalog (issue #1014): the dedicated
    // vision-models route of the provider that will carry the page images —
    // the PICKED vision provider, or nothing while the slot is on the
    // assistant fallback (the model picker only exists once a provider is
    // chosen, so the fallback state must not spend a request).
    final visionModels = switch (visionProviderKeyDraft == null
        ? const AsyncValue<Result<List<ModelInfo>>>.loading()
        : ref.watch(aiVisionProviderModelsProvider(visionProviderKeyDraft))) {
      AsyncData(:final value) => value.match(
        (err) => AsyncValue<List<ModelInfo>>.error(err, StackTrace.current),
        (models) => AsyncValue<List<ModelInfo>>.data(models),
      ),
      AsyncError(:final error, :final stackTrace) =>
        AsyncValue<List<ModelInfo>>.error(error, stackTrace),
      _ => const AsyncValue<List<ModelInfo>>.loading(),
    };

    // First-run decision-model suggestion (issue #723): the selected
    // decision provider's `recommended` model (e.g. `clef-flash`), falling
    // back to the first model. Strictly a fallback behind an explicit
    // draft pick and the configured model.
    String? suggestedDecisionModelId;
    if (decisionProviderKeyDraft != null) {
      if (decisionModels case AsyncData(:final value)) {
        if (value.isNotEmpty) {
          suggestedDecisionModelId = value
              .firstWhere(
                (m) => m.recommended ?? false,
                orElse: () => value.first,
              )
              .id;
        }
      }
    }

    // First-run assistant-model suggestion: the selected provider's
    // `recommended` model, falling back to the first model for backends that
    // predate the flag. Strictly a fallback behind an explicit draft pick
    // and the configured model. Read reactively: it appears once the
    // selected provider's model set resolves.
    String? suggestedAssistantModelId;
    if (firstRunResolved && selectedProviderKey != null) {
      if (models case AsyncData(:final value)) {
        if (value.isNotEmpty) {
          suggestedAssistantModelId = value
              .firstWhere(
                (m) => m.recommended ?? false,
                orElse: () => value.first,
              )
              .id;
        }
      }
    }

    final promptDefaultsState = switch (promptDefaults) {
      AsyncData(:final value) => value.match(
        (err) => AsyncValue<AiImportDefaults>.error(err, StackTrace.current),
        (defaults) => AsyncValue<AiImportDefaults>.data(defaults),
      ),
      AsyncError(:final error, :final stackTrace) =>
        AsyncValue<AiImportDefaults>.error(error, stackTrace),
      _ => const AsyncValue<AiImportDefaults>.loading(),
    };

    // Prompt defaults from `GET /v1/ai-import/defaults` are the fallback
    // for both first-run and configured forms (issue #520). A failed fetch
    // degrades to empty fields, never a blocking state. Non-empty stored
    // prompts still win; an empty stored prompt falls through to the
    // deployment default. The field remains editable and its touched flag
    // makes the user's exact text (including a deliberate clear) authoritative.
    final scriptDefault = switch (promptDefaults) {
      AsyncData(:final value) => value.match((_) => null, (dto) => dto.script),
      _ => null,
    };
    final scheduleDefault = switch (promptDefaults) {
      AsyncData(:final value) => value.match(
        (_) => null,
        (dto) => dto.schedule,
      ),
      _ => null,
    };

    String promptSeed(String kind, String? defaultValue) {
      final stored = config?.prompts[kind];
      return stored != null && stored.isNotEmpty
          ? stored
          : (defaultValue ?? '');
    }

    return AiConfigScreenState(
      config: config,
      discoveryError: discoveryError,
      providers: providersState,
      models: models,
      promptDefaults: promptDefaultsState,
      selectedProviderKey: selectedProviderKey,
      selectedAssistantModelId: drafts.assistantModelTouched
          ? drafts.selectedAssistantModelId
          : (drafts.selectedAssistantModelId ??
                suggestedAssistantModelId ??
                config?.assistantModel),
      selectedImageModelId: drafts.imageModelTouched
          ? drafts.selectedImageModelId
          : (config?.imageModel ?? drafts.selectedImageModelId),
      // Decision Model seeds (issue #723): an explicit draft pick (or an
      // explicit disable) wins, then the configured view, then the honest
      // "disabled" default. The model follows the same touched discipline
      // as the assistant model.
      selectedDecisionProviderKey: decisionProviderKeyDraft,
      selectedDecisionModelId: drafts.decisionModelTouched
          ? drafts.selectedDecisionModelId
          : (drafts.selectedDecisionModelId ??
                config?.decisionModel ??
                suggestedDecisionModelId),
      // The same-key toggle is derived from the STORED binding until the
      // user touches it (CodeRabbit review): same-key is true exactly when
      // there is no stored decision key, or the stored decision key IS the
      // stored extraction key. A stored split-billing binding keeps the
      // toggle off — an unrelated edit must never rebind the decision key
      // to the extraction credential.
      useSameDecisionKey: drafts.useSameDecisionKeyTouched
          ? drafts.useSameDecisionKey
          : storedDecisionUsesSameKey(config),
      decisionModels: decisionModels,
      imageModels: imageModels,
      // Vision slot (issue #1014): an explicit draft pick wins, then the stored
      // triple, then the assistant fallback (`null`). The same-key toggle and
      // the attestation follow the decision pair's derived-until-touched
      // discipline, so a stored split-billing binding is not silently rebound.
      selectedVisionProviderKey: visionProviderKeyDraft,
      selectedVisionModelId: drafts.visionModelTouched
          ? drafts.selectedVisionModelId
          : (config?.visionModel ?? drafts.selectedVisionModelId),
      useSameVisionKey: useSameVisionKeyValue,
      // The vision attestation is DERIVED, never carried blindly (issue #1014
      // review): the draft governs only for the credential it describes, the
      // stored value only while the form still selects the account it was
      // given for, and everything else is the fail-closed `false`. Its ACCOUNT
      // travels with it ([AiConfigScreenState.visionZdrAttestedCredential]), so a
      // save never has to re-derive it from a form that has moved on.
      visionZdrAttested: draftedVisionZdrApplies
          ? drafts.visionZdrAttested!
          : (storedVisionZdrApplies
                ? (selectedConfig?.visionZdrAttested ?? false)
                : false),
      visionZdrAttestedCredential: draftedVisionZdrApplies
          ? drafts.visionZdrCredential
          : (storedVisionZdrApplies ? storedVisionCredentialIdentity : null),
      visionModels: visionModels,
      // Preferred primary cost display (issue #675): an explicit draft pick
      // wins, then the configured value, then the `token` default.
      // Reasoning effort (2026-11-20 investigation): an explicit draft pick
      // wins, then the configured choice, then `auto`.
      reasoningEffort:
          drafts.reasoningEffort ??
          config?.reasoningEffort ??
          ReasoningEffortChoice.auto,
      costDisplayPreference:
          drafts.costDisplayPreference ??
          config?.costDisplayPreference ??
          CostDisplayPreference.token,
      // Zero-data-retention attestation (issue #968): an explicit draft flip
      // wins, then the configured attestation, then the fail-closed default —
      // but only for the CREDENTIAL the draft describes. When discovery loads a
      // credential another client replaced, the draft is ignored and the stored
      // value governs (a `true` attested for one account must never be sent for
      // its replacement).
      zdrAttested: draftedZdrApplies
          ? drafts.zdrAttested!
          : (config?.zdrAttested ?? false),
      // … and the ACCOUNT it describes travels with it (issue #1014 review):
      // the PATCH resolves the extraction credential itself, so it must be able
      // to check the statement against what it actually sends.
      // The STORED attestation describes the STORED credential — never the
      // account the form happens to select now (issue #1014 review): pairing it
      // with the current selection let a stored `true` follow the operator onto
      // a RETAINED credential of another provider, and the PATCH check then
      // accepted that pair.
      zdrAttestedCredential: draftedZdrApplies
          ? drafts.zdrCredential
          : (config?.zdrAttested == true
                ? AiConfigAccount.stored(
                    provider: config!.provider,
                    vaultKeyId: config!.vaultKeyId,
                  )
                : null),
      scriptPrompt: drafts.scriptPromptTouched
          ? drafts.scriptPrompt
          : promptSeed('script', scriptDefault),
      schedulePrompt: drafts.schedulePromptTouched
          ? drafts.schedulePrompt
          : promptSeed('schedule', scheduleDefault),
      // The ambiguous-create handles outlive the session on purpose, and each one
      // is rendered only in the scope it was recorded in (issue #1014 review):
      // another account — or another backend after a base switch — would offer
      // Re-check / Clean up for credentials it cannot reach. The records are
      // stored per scope, so hiding one never DELETES it: switching back restores
      // its recovery actions. The base is the EFFECTIVE one (the runtime override
      // when set, else the flavor's), the same expression the API client uses.
      // … and the OLDEST record of the scope renders FIRST, so several ambiguous
      // creates in one scope each get their turn instead of the later write
      // hiding the earlier handle (issue #1014 review).
      unresolved: unresolvedRecordFor(
        drafts.unresolvedRecords,
        accountSub: accountSub,
        apiBase: effectiveApiBase,
      ),
    );
  }

  /// Selects a provider and loads its model set.
  void selectProvider(String key) {
    // Read from the BUILT state, not the draft: on a configured screen the
    // effective provider falls back to the stored config, so a draft-only
    // comparison would miss the first change away from it.
    final providerChanged = state.selectedProviderKey != key;
    _draftsNotifier.mutate((d) {
      d.selectedProviderKey = key;
      d.selectedAssistantModelId = null;
      d.assistantModelTouched = true;
      d.selectedImageModelId = null;
      // The old provider's image model is invalid for the new catalog. Mark
      // the clear as intentional so build() does not restore it from config.
      d.imageModelTouched = true;
      // A ZDR attestation describes ONE provider ACCOUNT (issue #968 review):
      // a provider change always arrives with a fresh credential (the backend
      // answers `422 ai-config.provider-mismatch` otherwise), so carrying the
      // old attestation would re-assert a `ZDR Mode` switch nobody checked for
      // the new account — exactly what the aggregate now refuses to inherit.
      // Reset to the fail-closed `false` rather than to `null`: `null` would
      // fall back to the STORED config's attestation, i.e. the previous
      // account's. Re-picking the same provider leaves it alone.
      if (providerChanged) {
        d.zdrAttested = false;
        // The hand-off credential does not exist yet, so the draft describes the
        // UNSAVED extraction key — exactly the account `build` derives for that
        // selection ([extractionAccountOf], issue #1014 review), which keeps the
        // fail-closed `false` in force. The provider is resolved from the
        // catalog the picker just listed; without it no dispatch is possible
        // either, so `null` is the fail-closed answer.
        final provider = _resolveProvider(key);
        d.zdrCredential = provider == null
            ? null
            : AiConfigAccount.typed(
                provider: provider,
                source: AiConfigAccountSource.typedExtraction,
              );
        d.zdrEditGeneration++;
      }
    });
    state = state.copyWith(clearCommandError: true);
  }

  void selectAssistantModel(String id) {
    _draftsNotifier.mutate((d) {
      d.selectedAssistantModelId = id;
      d.assistantModelTouched = true;
    });
    state = state.copyWith(clearCommandError: true);
    _normaliseReasoningEffort(id);
  }

  /// After a model change, a drafted level the NEW pair does not declare is
  /// dropped back to `auto`. Without this, switching from `glm-5.3-flash (all
  /// four levels) to a model without the parameter would dispatch a level the
  /// aggregate refuses with a 422 — the payload is built once, so the
  /// correction has to happen at the selection.
  ///
  /// An UNTOUCHED draft is left alone: the stored value belongs to the stored
  /// model and must survive a prompt-only edit (the aggregate's
  /// `effort_unchanged` rule depends on that value not moving).
  void _normaliseReasoningEffort(String modelId) {
    final drafted = _draftsNotifier.state.reasoningEffort;
    if (drafted == null || drafted == ReasoningEffortChoice.auto) return;
    if (!declaredReasoningEfforts(modelId).contains(drafted)) {
      _draftsNotifier.mutate(
        (d) => d.reasoningEffort = ReasoningEffortChoice.auto,
      );
    }
  }

  /// The levels the assistant model [modelId] DECLARES, taken from the model
  /// list the backend already sent (`ModelInfo.supportedReasoningEfforts`);
  /// empty when the pair declares none, or when the list has not loaded.
  ///
  /// Not mirrored client-side: the capability is the backend's, so a catalogue
  /// update reaches the picker without a client release (issue #736 doctrine).
  Set<ReasoningEffortChoice> declaredReasoningEfforts(String? modelId) {
    if (modelId == null) return const {};
    final models = state.models.value ?? const <ModelInfo>[];
    for (final model in models) {
      if (model.id != modelId) continue;
      return {
        for (final level
            in model.supportedReasoningEfforts ?? const <ReasoningEffort>[])
          reasoningEffortChoiceFor(level),
      };
    }
    return const {};
  }

  /// What the screen KNOWS about the `reasoning_effort` capability of the
  /// selected assistant model, as `(known, declared)`.
  ///
  /// The two facts are deliberately separate: an EMPTY level set means "the
  /// pair declares no level" only when the catalogue actually loaded. While the
  /// model list is loading, or after its fetch failed, nothing is known about
  /// the model — rendering that as "this model supports no reasoning effort"
  /// turns a transient `503` into a product statement (review finding).
  ({bool known, Set<ReasoningEffortChoice> declared}) reasoningEffortCapability(
    String? modelId,
  ) {
    if (!state.models.hasValue) {
      return (known: false, declared: const <ReasoningEffortChoice>{});
    }
    return (known: true, declared: declaredReasoningEfforts(modelId));
  }

  void selectImageModel(String? id) {
    _draftsNotifier.mutate((d) {
      d.selectedImageModelId = id;
      // An explicit pick (or "— none —") is a REAL user intent: without
      // the touched flag a `null` would fall back to the configured
      // model and the image model could never be cleared (review #8).
      d.imageModelTouched = true;
    });
  }

  /// Selects the VISION (page-image) provider (issue #1014); `null` = the
  /// assistant fallback ("— wie Assistent —"), the contract that keeps a
  /// configuration without the slot behaving exactly as it did before it
  /// existed.
  ///
  /// A pick that CHANGES the provider clears the drafted vision model (an id
  /// from the previous provider's catalogue is precisely what the backend
  /// refuses with `ai-config.vision-model-unknown`) and resets the ZDR draft to
  /// the fail-closed `false`: an attestation describes ONE account, and no
  /// account was checked for the new one. Re-picking the same provider leaves
  /// both alone.
  void selectVisionProvider(String? key) {
    final changed = state.selectedVisionProviderKey != key;
    _draftsNotifier.mutate((d) {
      d.selectedVisionProviderKey = key;
      d.visionProviderTouched = true;
      d.selectedVisionModelId = null;
      d.visionModelTouched = true;
      if (changed) {
        // An attestation describes ONE provider ACCOUNT (issue #968 review, now
        // also for the page-image slot): the new provider arrives with its own
        // credential, so carrying the old `true` would re-assert a `ZDR Mode`
        // switch nobody checked for that account. Reset to the fail-closed
        // `false` and record the identity the draft now describes, exactly like
        // `selectProvider` does for the extraction pair.
        d.visionZdrAttested = false;
        // The vision slot's OWN typed key (typedVision, not typedExtraction):
        // the two can share a provider and are still different accounts
        // ([AiConfigAccountSource], issue #1014 review).
        final visionProvider = key == null ? null : _resolveProvider(key);
        d.visionZdrCredential = visionProvider == null
            ? null
            : AiConfigAccount.typed(
                provider: visionProvider,
                source: AiConfigAccountSource.typedVision,
              );
        d.visionZdrEditGeneration++;
      }
    });
    state = state.copyWith(
      clearSelectedVisionModel: true,
      visionZdrAttested: changed ? false : state.visionZdrAttested,
      clearCommandError: true,
    );
  }

  /// Selects the vision model from the provider's VISION catalogue. Touched, so
  /// an explicit pick (or a deliberate `null`) is never overwritten by the
  /// stored value.
  void selectVisionModel(String? id) {
    _draftsNotifier.mutate((d) {
      d.selectedVisionModelId = id;
      d.visionModelTouched = true;
    });
    state = state.copyWith(clearCommandError: true);
  }

  /// The vision slot's "Use the same API key as extraction" toggle (issue
  /// #1014) — the exact `setUseSameDecisionKey` semantics: the operator's flip
  /// wins over the stored binding, so an unrelated edit can never silently
  /// rebind a split-billing vision credential to the extraction key.
  void setUseSameVisionKey(bool value) {
    _draftsNotifier.mutate((d) {
      d.useSameVisionKey = value;
      d.useSameVisionKeyTouched = true;
      // The toggle re-points WHICH ACCOUNT pays for the page images (the
      // extraction credential instead of the slot's own), so a statement already
      // in flight describes the previous one — and the toggle is not an
      // attestation edit, so nothing else would move the generation (issue #1014
      // review). Advancing it is what stops that older dispatch's settlement
      // from retiring or rewriting the draft; the VALUE stays, because `build`
      // re-derives which account it now describes and stops applying it.
      d.visionZdrEditGeneration++;
    });
    state = state.copyWith(clearCommandError: true);
  }

  /// Sets the VISION provider's zero-data-retention attestation (issue #1014).
  /// Turning it OFF is a real, dispatched change: the aggregate keeps the
  /// stored value only when the field is OMITTED, and a revocation must be
  /// expressible from the app.
  ///
  /// The draft records the credential it was given for (issue #1014 review), so
  /// a later change of the effective account — the "same key" toggle, another
  /// vision provider — stops applying it instead of sending the attestation with
  /// a credential nobody attested.
  void setVisionZdrAttested(bool value) {
    _draftsNotifier.mutate((d) {
      d.visionZdrAttested = value;
      d.visionZdrCredential = _visionSelectionAccount();
      d.visionZdrEditGeneration++;
    });
    state = state.copyWith(visionZdrAttested: value, clearCommandError: true);
  }

  /// An UNSAVED key text was REPLACED in the vision slot's key field (issue
  /// #1014 review).
  ///
  /// An unsaved account carries no vault key id — it cannot see the key
  /// MATERIAL — so an attestation given while one key stood in the field would
  /// otherwise travel to whatever replaces it, and the save would submit
  /// `zdrAttested: true` for an account the operator never attested. The reset
  /// is the one a vision-PROVIDER change performs: fail-closed `false` plus an
  /// advanced edit generation, so an in-flight save cannot mistake this for its
  /// own draft.
  ///
  /// Only a REPLACEMENT resets ([replacedText]). Entering the key into an empty
  /// field is the ordinary order — attest, then paste the key — and it is the
  /// one case where the attestation is about the key that is still to come;
  /// unchecking it there would silently drop a revocation-by-omission onto a
  /// configuration the operator just attested.
  ///
  /// A stored credential is never affected: its account carries the vault key
  /// id, so a new key text is a credential this save CREATES, and `build`
  /// already derives a different account for it.
  void onVisionKeyTextChanged({required bool replacedText}) {
    if (!replacedText) return;
    final account = _visionSelectionAccount();
    if (account == null ||
        !account.isUnsaved ||
        account.source != AiConfigAccountSource.typedVision) {
      return;
    }
    // Nothing was asserted, so there is nothing to take back — and no generation
    // bump an in-flight save would have to reason about.
    if (_draftsNotifier.state.visionZdrAttested != true) return;
    _draftsNotifier.mutate((d) {
      d.visionZdrAttested = false;
      d.visionZdrCredential = account;
      d.visionZdrEditGeneration++;
    });
    state = state.copyWith(visionZdrAttested: false);
  }

  /// Selects the Decision Model provider (issue #723); `null` = disabled
  /// ("None / deaktiviert") — an explicit user intent, hence touched.
  void selectDecisionProvider(String? key) {
    _draftsNotifier.mutate((d) {
      d.selectedDecisionProviderKey = key;
      d.decisionProviderTouched = true;
      // The old provider's decision model is invalid for the new catalog.
      d.selectedDecisionModelId = null;
      d.decisionModelTouched = true;
    });
    state = state.copyWith(clearCommandError: true);
  }

  void selectDecisionModel(String? id) {
    _draftsNotifier.mutate((d) {
      d.selectedDecisionModelId = id;
      d.decisionModelTouched = true;
    });
    state = state.copyWith(clearCommandError: true);
  }

  /// The "Use same API key as extraction" toggle (issue #723). Marks the
  /// toggle touched so the derived-from-config value stops applying
  /// (CodeRabbit review: the user's flip wins over the stored binding).
  void setUseSameDecisionKey(bool value) {
    _draftsNotifier.mutate((d) {
      d.useSameDecisionKey = value;
      d.useSameDecisionKeyTouched = true;
    });
    state = state.copyWith(clearCommandError: true);
  }

  /// Selects the preferred primary cost display metric (issue #675).
  void selectCostDisplayPreference(CostDisplayPreference preference) {
    _draftsNotifier.mutate((d) => d.costDisplayPreference = preference);
    state = state.copyWith(clearCommandError: true);
  }

  /// Selects the `reasoning_effort` (2026-11-20 investigation). `auto` is a
  /// real choice, not an absence: it resets a stored level to "let the system
  /// decide" and reaches the wire as the string `auto`.
  void selectReasoningEffort(ReasoningEffortChoice choice) {
    _draftsNotifier.mutate((d) => d.reasoningEffort = choice);
    state = state.copyWith(clearCommandError: true);
  }

  /// Sets the zero-data-retention attestation (issue #968). The operator
  /// confirms the provider ACCOUNT has ZDR enabled; the backend turns the
  /// attestation into an effective `VisionEgressPolicy` before any page image
  /// leaves the process. Turning it OFF is a real, dispatched change — an
  /// unrelated edit never revokes it (the aggregate keeps the stored value when
  /// the field is omitted) and the app must be able to revoke it explicitly.
  void setZdrAttested(bool value) {
    _draftsNotifier.mutate((d) {
      d.zdrAttested = value;
      d.zdrCredential = _selectionAccount();
      d.zdrEditGeneration++;
    });
    state = state.copyWith(zdrAttested: value, clearCommandError: true);
  }

  /// An UNSAVED extraction key text was REPLACED — the primary pair's
  /// [onVisionKeyTextChanged], for the same reason: an unsaved account cannot
  /// see the key material, so an attestation given for the previous text must not
  /// be submitted for its replacement.
  void onExtractionKeyTextChanged({required bool replacedText}) {
    if (!replacedText) return;
    final account = _selectionAccount();
    if (account == null ||
        !account.isUnsaved ||
        account.source != AiConfigAccountSource.typedExtraction) {
      return;
    }
    // The VISION slot can bill that very key (issue #1014 review): `build`
    // derives the page-image account as the extraction account, so replacing
    // the typed text replaces the account a shared statement describes too.
    //
    // The decision is made on the DRAFT'S OWN account, never on the sharing
    // toggle's CURRENT value: the sequence "attest with sharing on → switch
    // sharing off → replace the key → switch it back on" leaves a draft that
    // describes the replaced key, and a toggle-gated reset skipped it — the old
    // statement then applied to the new key.
    final resetPrimary = _draftsNotifier.state.zdrAttested == true;
    final visionDraft = _draftsNotifier.state;
    final resetVision =
        visionDraft.visionZdrAttested == true &&
        visionDraft.visionZdrCredential == account;
    if (!resetPrimary && !resetVision) return;
    _draftsNotifier.mutate((d) {
      if (resetPrimary) {
        d.zdrAttested = false;
        d.zdrCredential = account;
        d.zdrEditGeneration++;
      }
      if (resetVision) {
        d.visionZdrAttested = false;
        d.visionZdrCredential = account;
        d.visionZdrEditGeneration++;
      }
    });
    state = state.copyWith(
      zdrAttested: resetPrimary ? false : state.zdrAttested,
      visionZdrAttested: resetVision ? false : state.visionZdrAttested,
    );
  }

  void setScriptPrompt(String value) {
    _draftsNotifier.mutate((d) {
      d.scriptPrompt = value;
      d.scriptPromptTouched = true;
    });
  }

  void setSchedulePrompt(String value) {
    _draftsNotifier.mutate((d) {
      d.schedulePrompt = value;
      d.schedulePromptTouched = true;
    });
  }

  void dismissCommandError() => state = state.copyWith(clearCommandError: true);

  /// Drops the unsaved drafts and re-seeds the form from the stored view
  /// (the screen's "discard changes" action and the confirmed-back-navigation
  /// path). Sends NO command: the stored configuration is left untouched, and
  /// the controller watches the draft store, so the next build renders the
  /// stored values again.
  void discardDrafts() {
    _draftsNotifier.reset();
    state = state.copyWith(clearCommandError: true);
  }

  /// Resolves the authenticated session for the session-only gate; a
  /// restore failure is treated as no-session (deny) — the request would
  /// be refused server-side anyway.
  Future<bool> _hasSession() async {
    try {
      final session = await ref.read(authSessionControllerProvider.future);
      return (session?.sub ?? '').isNotEmpty;
    } on Object {
      return false;
    }
  }

  /// Resolves the selected provider's [LlmProvider] from the fetched
  /// catalog (never hardcoded — D7).
  LlmProvider? _resolveProvider(String? key) {
    if (key == null) return null;
    final providers = state.providers.value ?? const <AiProviderInfo>[];
    for (final info in providers) {
      if (info.key == key) return info.provider;
    }
    return null;
  }

  /// The full create flow (design §2.1 steps 1–7, task 2.1):
  ///
  /// 1. submit the masked key (`POST /v1/settings/credentials`);
  /// 2. resolve the opaque `vault_key_id` (`GET /v1/settings/{id}`);
  /// 3. `POST /v1/ai-import/config` with that id;
  /// 4. on create failure → bounded rollback of the credential (step 6);
  /// 5. on ambiguous timeout → reconcile BEFORE any cleanup (step 7):
  ///    committed → continue; not committed → rollback; unresolved →
  ///    the "configuration state unknown" state (the credential is never
  ///    destroyed while it may be referenced).
  ///
  /// The [secret] is a submit-time parameter only — it lives in this call
  /// frame and the serialized request payload, never in provider state,
  /// secure storage, cache, or logs (D6).
  Future<Result<IdVersionResponse>> create({
    required String secret,
    String? decisionSecret,
    String? visionSecret,
  }) async {
    final s = state;

    // Captured at DISPATCH, before any await (issue #968 review): the
    // attestation edit generation this create speaks for.
    final zdrGeneration = _draftsNotifier.state.zdrEditGeneration;
    // The page-image slot's draft generation, captured for the same reason
    // (issue #1014 review): a flip made while the create is in flight is the
    // operator's newer intent and must not be retired with the acknowledged
    // value.
    final visionZdrGeneration = _draftsNotifier.state.visionZdrEditGeneration;
    // This dispatch's marker-ownership token (issue #1014 review): the edit
    // generation cannot identify a SAVE, so the settlements below carry this
    // instead.
    // Captured BEFORE the session await and the POST (issue #1014 review): the
    // operator may leave while the session resolves or the POST is in flight, and
    // the recovery record of what this dispatch created must still be writable.
    // Everything here is a plain read of the container, so it needs no session.
    final baseRepo = ref.read(aiConfigRepositoryProvider);
    final scheduler = ref.read(reconciliationSchedulerProvider);
    // The BACKEND is captured here too (issue #1014 review): it does not depend
    // on the session, so reading it after that await could pair the transport of
    // one backend with the scope of another — the record would then guard the
    // wrong server.
    final dispatchBase = _effectiveApiBase;
    final draftsNotifier = _draftsNotifier;
    final handoffStore = ref.read(aiImportHandoffStoreProvider);
    // The hand-off state is a FUTURE provider: reading `.future` here starts the
    // fetch while `ref` is certainly alive, so the later `await` touches no `ref`.
    final handoffRead = ref.read(aiImportHandoffProvider.future);
    final saveSequence = _nextSaveSequence();
    final providerKey = s.selectedProviderKey;
    final assistantModelId = s.selectedAssistantModelId;
    final provider = _resolveProvider(providerKey);
    if (providerKey == null || assistantModelId == null || provider == null) {
      const error = ProblemError(code: 'ai_config.incomplete_selection');
      state = state.copyWith(commandError: error);
      return const Left(error);
    }
    if (!await _hasSession()) {
      const error = ProblemError(
        code: 'authz.denied',
        title: 'An authenticated session is required',
        status: 403,
      );
      state = state.copyWith(commandError: error);
      return const Left(error);
    }

    // The SESSION is resolved first, and only then are the account, the backend
    // and the transport captured TOGETHER (issue #1014 review): before it, the
    // account could still be empty while `_hasSession()` succeeded with a real
    // one — and reading the repository after that await could hand the POST a
    // different backend than the reconciliation then reads. One capture, one
    // transport for the hand-offs, the POST, the reconciliation and every DELETE.
    //
    // The transport is PINNED to that account (issue #1014 review, finding
    // 10.2): the bearer token is resolved per request otherwise, so a
    // sign-out/sign-in between any two requests of this save would make the
    // reconciliation read — and every rollback DELETE — speak for the account
    // that signed in instead of the one the save was started for.
    final session = _sessionNow();
    final repo = session == null
        ? baseRepo
        : ref.read(aiConfigTransportPinProvider)(
            baseRepo,
            AiConfigAccountPin(
              accountSub: session.sub,
              accessToken: session.tokens?.accessToken,
            ),
          );
    // ONE dispatch object, captured here and used by every later step: the
    // credential hand-offs, the POST, the reconciliation and every DELETE. Its
    // second phase ([AiConfigDispatch.resolved]) is filled in once the save knows
    // which providers and credentials it ended up creating — and it COPIES the
    // captured half, so completing it re-reads nothing.
    final dispatchCapture = AiConfigDispatch.capture(
      scopeAccount: session?.sub ?? '',
      scopeBase: dispatchBase,
      repo: repo,
      scheduler: scheduler,
      zdrGeneration: zdrGeneration,
      visionZdrGeneration: visionZdrGeneration,
      saveSequence: saveSequence,
      // The recovery dependency travels WITH the dispatch (issue #1014 review):
      // the operator may leave while the POST is in flight, and the record of
      // what it created must still be written. Reading the notifier or the store
      // through `ref` at that point throws on the disposed controller — which is
      // exactly the case the keep-alive store exists for.
      drafts: draftsNotifier,
      handoffStore: handoffStore,
    );

    // Steps 1–2: the credential hand-off. A failure AFTER the successful
    // submission carries the created aggregate identity — the caller
    // (here) decides to roll back rather than leave an unreachable vault
    // credential (design §2.1 step 6).
    final outcome = await submitCredentialWithHandoff(
      repo,
      provider: providerKey,
      secret: secret,
    );
    if (outcome case HandoffFailed(:final error, :final created)) {
      if (created != null) {
        unawaited(
          _rollbackCredentialById(
            created.id,
            created.version,
            scheduler,
            repo: repo,
          ),
        );
      }
      if (ref.mounted) state = state.copyWith(commandError: error);
      return Left(error);
    }
    // Unreachable (the sealed hierarchy has exactly two members and the
    // failure case returned above); the check is what promotes [outcome].
    if (outcome is! HandoffSucceeded) {
      return const Left(ProblemError(code: 'ai_config.incomplete_selection'));
    }
    // `credential` is deliberately initialized AT ITS DECLARATION rather than
    // assigned inside a `switch` case: a deferred `final` that is captured by
    // one of the closures below aborts the AOT register allocator on Dart
    // 3.14.0 (`linearscan.cc: 3013: error: unreachable code`,
    // dart-lang/sdk#64917) — it fails every release build of this app while
    // the JIT stays green. Do not "tidy" this back into a switch.
    final credential = outcome.handoff;

    // Decision Model credential resolution (issue #723): the optional
    // scoring slot shares the extraction credential when the providers
    // match and the same-key toggle is on; otherwise it reuses a
    // remembered decision credential or binds a NEW one (split billing).
    // A decision hand-off failure rolls back BOTH just-created
    // credentials — the config was never created, so neither key may
    // stay orphaned in the vault.
    final decisionProviderKey = s.selectedDecisionProviderKey;
    final decisionModelId = s.selectedDecisionModelId;
    LlmProvider? decisionProvider;
    String? decisionVaultKeyId;
    CredentialHandoff? createdDecisionCredential;
    if (decisionProviderKey != null) {
      decisionProvider = _resolveProvider(decisionProviderKey);
      if (decisionProvider == null || decisionModelId == null) {
        // The extraction credential is ALREADY submitted — the config was
        // never created, so roll it back instead of leaving it orphaned in
        // the vault (CodeRabbit review).
        const error = ProblemError(code: 'ai_config.incomplete_selection');
        unawaited(_rollbackCredential(credential, scheduler, repo: repo));
        state = state.copyWith(commandError: error);
        return const Left(error);
      }
      if (decisionProviderKey == providerKey && s.useSameDecisionKey) {
        // Same provider + same-key toggle: the extraction credential IS
        // the decision credential (the backend permits the shared key
        // exactly within the same provider).
        decisionVaultKeyId = credential.vaultKeyId;
      } else {
        final handoffState = await handoffRead;
        final remembered = handoffState.decisionCredentialFor(
          decisionProviderKey,
        );
        if (remembered != null) {
          decisionVaultKeyId = remembered.vaultKeyId;
        } else {
          if (decisionSecret == null || decisionSecret.isEmpty) {
            // Same orphan risk: the extraction credential exists, the
            // config does not — roll it back (CodeRabbit review).
            const error = ProblemError(code: 'ai_config.decision_key_missing');
            unawaited(_rollbackCredential(credential, scheduler, repo: repo));
            state = state.copyWith(commandError: error);
            return const Left(error);
          }
          final outcome = await submitCredentialWithHandoff(
            repo,
            provider: decisionProviderKey,
            secret: decisionSecret,
          );
          switch (outcome) {
            case HandoffSucceeded(:final handoff):
              createdDecisionCredential = handoff;
              decisionVaultKeyId = handoff.vaultKeyId;
            case HandoffFailed(:final error, :final created):
              unawaited(_rollbackCredential(credential, scheduler, repo: repo));
              if (created != null) {
                unawaited(
                  _rollbackCredentialById(
                    created.id,
                    created.version,
                    scheduler,
                    repo: repo,
                  ),
                );
              }
              if (ref.mounted) state = state.copyWith(commandError: error);
              return Left(error);
          }
        }
      }
    }

    // Vision (page-image) slot (issue #1014): resolved exactly like on the edit
    // path, so a FIRST-RUN configuration can already bind a VLM — the page
    // images a Drehplan import sends are the whole point of the slot, and
    // leaving it to a second visit would mean the first import runs on a model
    // nobody chose for it.
    final vision = await _resolveVisionBinding(
      // The dispatch transport captured at the top of `create()` — the same one
      // the POST and the reconciliation use, so the page-image secret cannot
      // land on another backend — and the hand-off read started there, so this
      // method reads no `ref` at all.
      repo: repo,
      handoff: handoffRead,
      visionProviderKey: s.selectedVisionProviderKey,
      visionModelId: s.selectedVisionModelId,
      useSameVisionKey: s.useSameVisionKey,
      visionZdrAttested: s.visionZdrAttested,
      // The account the submitted statement was given for — taken from the SAME
      // dispatch snapshot as the value above (issue #1014 review), never
      // recomputed after an await, or a selection made while the credential
      // hand-off was in flight would be attributed to this save.
      attestedAccount: s.visionZdrAttestedCredential,
      // The extraction credential of a create is always submitted by this
      // dispatch, so the same-key branch compares against `<provider>|`.
      extractionKeySubmitted: true,
      extractionProvider: provider,
      extractionVaultKeyId: credential.vaultKeyId,
      replacementSecret: visionSecret,
    );
    if (vision.error case final visionError?) {
      // The config was never created: every credential this call submitted is
      // rolled back, so nothing stays orphaned in the vault (the Decision
      // slot's rule, now with a third credential in play).
      unawaited(_rollbackCredential(credential, scheduler, repo: repo));
      if (createdDecisionCredential != null) {
        unawaited(
          _rollbackCredential(createdDecisionCredential, scheduler, repo: repo),
        );
      }
      final partial = vision.partial;
      if (partial != null) {
        unawaited(
          _rollbackCredentialById(
            partial.id,
            partial.version,
            scheduler,
            repo: repo,
          ),
        );
      }
      state = state.copyWith(commandError: visionError);
      return Left(visionError);
    }

    _failClosedVisionAttestationDraft(
      vision,
      s.visionZdrAttested,
      attestedAccount: s.visionZdrAttestedCredential,
      generation: visionZdrGeneration,
    );

    // The dispatch is COMPLETE now: everything the post-POST code can need —
    // including the credentials this save created — is in one object, so neither
    // branch can accidentally read a phase-two fact off the capture-phase value
    // (which is nullable by construction, so the mistake would surface as a
    // silent `null` rather than a compile error).
    final dispatch = dispatchCapture.resolved(
      extractionProvider: provider,
      visionProvider: vision.provider,
      visionVaultKeyId: vision.vaultKeyId,
      visionProviderKey: s.selectedVisionProviderKey,
      visionCredential: vision.handoff,
      visionZdrAttestedSubmitted: vision.zdrAttested,
      decisionProviderKey: decisionProviderKey,
      decisionCredential: createdDecisionCredential,
    );

    // The statement describes ONE credential, and this dispatch is about to bill
    // the one it just created: bind them here, exactly like the edit path
    // (issue #1014 review). A statement given for a retained or stored
    // credential must not travel to the replacement this create submits.
    final extractionZdrAttested =
        s.zdrAttested &&
        (s.zdrAttestedCredential?.satisfiedBy(
              credential: AiConfigAccount.retained(
                provider: provider,
                vaultKeyId: credential.vaultKeyId,
              ),
              slot: AiConfigSlot.extraction,
              createdByThisDispatch: true,
            ) ??
            false);

    // Step 3: the config create carrying ONLY the opaque vault key id.
    final created = await repo.createConfig(
      CreateAiConfigRequest(
        (b) => b
          ..provider = provider
          ..assistantModel = assistantModelId
          ..vaultKeyId = credential.vaultKeyId
          ..imageModel = s.selectedImageModelId
          ..costDisplayPreference = s.costDisplayPreference
          ..zdrAttested = extractionZdrAttested
          // Always sent, and always a value: `auto` is how the app expresses
          // "no explicit level", which a nullable field could never do (the
          // generated client omits nulls).
          ..reasoningEffort = s.reasoningEffort
          ..decisionProvider = decisionProvider
          ..decisionModel = decisionModelId
          ..decisionVaultKeyId = decisionVaultKeyId
          // The vision triple (issue #1014). `null` provider + `null` model +
          // `null` key is the assistant fallback, and `false` carries no
          // attestation for an account nothing uses.
          ..visionProvider = vision.provider
          ..visionModel = vision.model
          ..visionVaultKeyId = vision.vaultKeyId
          ..visionZdrAttested = vision.zdrAttested
          ..prompts.replace({
            if (s.scriptPrompt.isNotEmpty) 'script': s.scriptPrompt,
            if (s.schedulePrompt.isNotEmpty) 'schedule': s.schedulePrompt,
          }),
      ),
    );

    return created.match(
      (error) {
        // Step 5 failure handling.
        if (isAmbiguousTimeoutError(error)) {
          // Step 7: reconcile BEFORE any credential cleanup.
          unawaited(_reconcileFreshCreate(credential, s, dispatch));
          return Left<ProblemError, IdVersionResponse>(error);
        }
        // Step 6: bounded rollback of the just-created credentialS — the
        // config was never committed, so neither key may stay orphaned.
        unawaited(_rollbackCredential(credential, scheduler, repo: repo));
        if (createdDecisionCredential != null) {
          unawaited(
            _rollbackCredentialById(
              createdDecisionCredential.settingsId,
              createdDecisionCredential.settingsVersion,
              scheduler,
              repo: repo,
            ),
          );
        }
        // The vision credential this call created is rolled back too (issue
        // #1014): the config does not exist, so nothing can reference it.
        final createdVisionCredential = vision.handoff;
        if (createdVisionCredential != null) {
          unawaited(
            _rollbackCredentialById(
              createdVisionCredential.settingsId,
              createdVisionCredential.settingsVersion,
              scheduler,
              repo: repo,
            ),
          );
        }
        if (ref.mounted) state = state.copyWith(commandError: error);
        return Left<ProblemError, IdVersionResponse>(error);
      },
      (idVersion) async {
        // Success: remember the config id (fast-path for the next launch;
        // the list route stays authoritative, D2) and refresh discovery.
        await _rememberConfigId(idVersion.id);
        await _rememberCredential(
          providerKey,
          ProviderCredentialReference(
            settingsId: credential.settingsId,
            settingsVersion: credential.settingsVersion,
            vaultKeyId: credential.vaultKeyId,
          ),
        );
        // The separately-bound decision credential (issue #723) is
        // remembered under its decision-scoped slot — switching back to
        // split billing never requires re-entry.
        if (createdDecisionCredential != null && decisionProviderKey != null) {
          await _rememberCredential(
            decisionCredentialKey(dispatch.decisionProviderKey!),
            ProviderCredentialReference(
              settingsId: createdDecisionCredential.settingsId,
              settingsVersion: createdDecisionCredential.settingsVersion,
              vaultKeyId: createdDecisionCredential.vaultKeyId,
            ),
          );
        }
        // The vision credential (issue #1014) is remembered under its own
        // `vision:` slot: a distinct account for the SAME provider is the whole
        // reason that slot exists, so it must not share the extraction entry.
        final createdVision = vision.handoff;
        if (createdVision != null && s.selectedVisionProviderKey != null) {
          await _rememberCredential(
            visionCredentialKey(s.selectedVisionProviderKey!),
            ProviderCredentialReference(
              settingsId: createdVision.settingsId,
              settingsVersion: createdVision.settingsVersion,
              vaultKeyId: createdVision.vaultKeyId,
            ),
          );
        }
        // Round-trip verification (issue #769): the created config exists
        // either way, so its id is remembered — hiding it would invite a
        // second create on retry. What must NOT happen is reporting the
        // submitted Decision Model as stored when the read-back disagrees: the
        // error surfaces and the draft is preserved.
        final verdict = await _verifyDecisionRoundTrip(
          idVersion.id,
          DecisionTriple(
            providerKey: decisionProvider?.name,
            modelId: decisionProviderKey == null ? null : decisionModelId,
            vaultKeyId: decisionVaultKeyId,
          ),
          version: idVersion.version,
          zdrAttested: s.zdrAttested,
        );
        // Settle the attestation FIRST (issue #968 review) — see the edit path.
        // The created credential is what an UNTOUCHED draft now describes; the
        // binding is ownership-guarded inside the settle, so a draft the
        // operator re-attested for a credential discovery loaded meanwhile is
        // left alone.
        _settleZdrAttestation(
          verdict.stored,
          idVersion.version,
          s.zdrAttested,
          zdrGeneration,
          sequence: saveSequence,
          bindCredential: AiConfigAccount.retained(
            provider: provider,
            vaultKeyId: credential.vaultKeyId,
          ),
        );
        // The page-image attestation is settled on the same rule (issue #1014
        // review): the credential this create resolved is what an untouched
        // draft now describes.
        _settleVisionZdrAttestation(
          verdict.stored,
          idVersion.version,
          vision.zdrAttested,
          visionZdrGeneration,
          sequence: saveSequence,
          bindCredential: vision.provider == null || vision.vaultKeyId == null
              ? null
              : AiConfigAccount.retained(
                  provider: vision.provider!,
                  vaultKeyId: vision.vaultKeyId!,
                ),
        );
        if (verdict.error != null) {
          // The authoritative view becomes the rendered configuration — the
          // created config is real even when its Decision Model did not land.
          // Deliberately NOT invalidating discovery here: this controller
          // watches it, so the invalidate would rebuild (and drop) the very
          // error that must stay visible — the silent "looks saved" class of
          // failure this issue closes. Discovery re-resolves when the screen
          // is reopened (autoDispose).
          if (ref.mounted) {
            state = state.copyWith(
              config: verdict.stored,
              commandError: verdict.error,
            );
          }
          // Safe to refresh without losing the verdict: neither provider is
          // watched by this controller (only the discovery provider above is,
          // which is why that one is left alone). The created config does
          // exist, so AI naming must see it.
          ref.invalidate(configuredAiNamingProvider);
          ref.invalidate(aiImportHandoffProvider);
          return Left<ProblemError, IdVersionResponse>(verdict.error!);
        }
        if (!ref.mounted) {
          return Right<ProblemError, IdVersionResponse>(idVersion);
        }
        ref.invalidate(aiConfigDiscoveryProvider);
        ref.invalidate(configuredAiNamingProvider);
        ref.invalidate(aiImportHandoffProvider);
        state = state.copyWith(clearCommandError: true);
        return Right<ProblemError, IdVersionResponse>(idVersion);
      },
    );
  }

  /// Retires a confirmed attestation draft, or DEFERS the confirmation to the
  /// next discovery answer (issue #968 review).
  ///
  /// [generation] is the draft's edit generation captured at DISPATCH, never at
  /// settlement: a flip made while the request or its read-back was in flight
  /// is the operator's newer intent and must not be recorded as the save's own,
  /// or the settle would retire it together with the acknowledged value.
  ///
  /// A read-back that has not caught up must not clear the draft (the form
  /// would render the pre-save value as if it had just been saved), and must
  /// not keep it forever either (a stale `true` could be re-sent after another
  /// client's revocation). So an unconfirmed draft is remembered here and
  /// retired by [build]'s discovery listener as soon as the projection serves
  /// the acknowledged version with the submitted value.
  void _settleZdrAttestation(
    AiConfigView? stored,
    int? version,
    bool submitted,
    int generation, {

    /// The save-dispatch token this settlement speaks for (issue #1014 review):
    /// the marker's ownership is decided on it, never on the edit generation —
    /// two saves dispatched without an attestation edit between them share that
    /// generation, so the earlier settlement could clear the marker the later
    /// save depends on.
    int sequence = 0,

    /// The credential identity the dispatch established, to be recorded on the
    /// draft — but only while the draft still belongs to THIS dispatch
    /// (issue #968 review): a flip made while the create was in flight describes
    /// the credential the operator was looking at then, not this one.
    AiConfigAccount? bindCredential,

    /// The notifier captured by the caller BEFORE its awaits (issue #1014
    /// review): the reconciliation can settle after the screen closed.
    AiConfigDrafts? notifier,
  }) {
    final confirmed =
        stored != null &&
        stored.zdrAttested == submitted &&
        (version == null || stored.version >= version);
    (notifier ?? _draftsNotifier).mutate((d) {
      // A settle dispatched EARLIER must neither replace NOR CLEAR a marker a
      // LATER save recorded (issue #968 review, made save-exact in #1014
      // review): that marker is what retires the later draft, and losing it — on
      // either branch — would leave a stale value able to be re-sent. So both
      // branches check ownership first.
      if (bindCredential != null && d.zdrEditGeneration == generation) {
        d.zdrCredential = bindCredential;
      }
      final existing = d.zdrConfirmation;
      final ownsMarker = existing == null || existing.sequence <= sequence;
      if (confirmed) {
        if (ownsMarker) d.zdrConfirmation = null;
      } else if (ownsMarker) {
        d.zdrConfirmation = (
          version: version,
          value: submitted,
          generation: generation,
          sequence: sequence,
        );
      }
      // Only a draft nobody has touched since the dispatch is retired — a flip
      // made while the request was in flight is the newer intent and stays.
      if (confirmed &&
          d.zdrAttested == submitted &&
          d.zdrEditGeneration == generation) {
        d.zdrAttested = null;
      }
    });
  }

  /// Whether an authoritative read-back CONFIRMS the attestation a save
  /// submitted (issue #968 review): the view must be at least as new as the
  /// acknowledgement AND carry the submitted value.
  ///
  /// A 2xx only proves the command was accepted; the read model catches up
  /// asynchronously, and the bounded-retry read-back can legitimately serve the
  /// PREVIOUS version (its retries stop at the first decision-triple match).
  /// Retiring a revocation draft on such a view makes `build` fall back to the
  /// stored `true` and the form then shows a revocation that was in fact
  /// submitted — so an unconfirmed read-back keeps the draft pending instead.
  ///
  /// The stored configuration's credential is `AiConfigAccount.stored(...)` now
  /// (`ai_config_state.dart`): the identity of a drafted attestation is a value,
  /// never a `<provider>|<vault_key_id>` string built at the call site.

  /// Whether the STORED vision key is an account of its OWN for the CURRENT
  /// extraction selection — the shared rule now lives in
  /// [storedVisionKeyIsOwnAccount] (`ai_config_state.dart`) so the save
  /// resolver, `build` and the screen's key-field visibility cannot drift apart
  /// (issue #1014 review).

  /// The resolved VISION (page-image) binding of a create/PATCH (issue #1014).
  ///
  /// [error] is non-null exactly when the save must be aborted. [handoff]
  /// carries a credential this resolution CREATED (retained by the caller so a
  /// retry never needs the key re-entered), [partial] the aggregate identity of
  /// a hand-off that failed AFTER the submission (rolled back by the create
  /// path, exactly like the Decision slot's).
  Future<_VisionBinding> _resolveVisionBinding({
    required String? visionProviderKey,
    required String? visionModelId,
    required bool useSameVisionKey,
    required bool visionZdrAttested,
    required LlmProvider extractionProvider,
    required String extractionVaultKeyId,
    required String? replacementSecret,

    /// The provider ACCOUNT the caller's [visionZdrAttested] was given for, or
    /// `null` when nothing was attested (issue #1014 review).
    ///
    /// A ZDR attestation describes ONE provider ACCOUNT, so it may only travel
    /// with that account. The hand-off read can answer AFTER the operator typed
    /// a key and ticked the box: the field then hides, `replacementSecret` is
    /// `null`, the resolver legitimately falls back to the REMEMBERED credential
    /// — and the attestation, given for a key that was never submitted, would
    /// have described an account nobody attested. Comparing the resolved account
    /// against this one is what fails it closed, and
    /// [AiConfigAccount.satisfiedBy] is the comparison.
    required AiConfigAccount? attestedAccount,

    /// Whether [extractionVaultKeyId] came from a secret THIS dispatch submitted
    /// (a first-run or replacement extraction key), so the same-key branch can
    /// tell "the account that key just became" from a REMEMBERED one.
    required bool extractionKeySubmitted,

    /// The transport of THIS dispatch (issue #1014 review): the vision key
    /// hand-off is a network call, and reading `ref` here — after the caller's
    /// awaits — would submit the secret to whatever backend the client moved to,
    /// or throw on a disposed controller.
    required AiConfigRepository repo,

    /// The hand-off state, ALREADY STARTED by the caller while its `ref` was
    /// alive (issue #1014 review). Reading `aiImportHandoffProvider` here would
    /// read `ref` after the caller's awaits — the same hazard as [repo].
    required Future<AiImportHandoffState> handoff,

    /// The STORED configuration being edited, or `null` on the create path.
    ///
    /// It carries three facts this resolver must not re-derive on its own: the
    /// stored vision binding (an UNCHANGED one wins over every other source —
    /// the decision slot's rule, CodeRabbit review on #723: resending the key
    /// the server already holds is a no-op it does not re-validate, whereas
    /// preferring a remembered key would silently REPLACE a stored binding
    /// without any user action), the STORED extraction key it is compared with
    /// (it tells a stored SHARED vision binding from a SPLIT one), and the
    /// stored vision provider ENUM, used when the provider catalog does not
    /// list that key any more (without it an unrelated edit of such a
    /// configuration would be refused as an incomplete selection even though
    /// the binding is intact server-side).
    AiConfigView? storedConfig,
  }) async {
    if (visionProviderKey == null) {
      // The assistant fallback: the triple is CLEARED, and the attestation with
      // it — the aggregate refuses an attestation that describes an account
      // nothing uses (`ai-config.vision-incomplete`).
      return const _VisionBinding();
    }
    final storedVisionProviderKey = storedConfig?.visionProvider?.name;
    final storedVisionVaultKeyId = storedConfig?.visionVaultKeyId;
    final storedVisionProvider = storedConfig?.visionProvider;
    final provider =
        _resolveProvider(visionProviderKey) ??
        (storedVisionProviderKey == visionProviderKey
            ? storedVisionProvider
            : null);
    final model = visionModelId;
    if (provider == null || model == null || model.trim().isEmpty) {
      return const _VisionBinding(
        error: ProblemError(code: 'ai_config.incomplete_selection'),
      );
    }

    /// Whether the incoming attestation was given for EXACTLY the account that
    /// pays for the resolved credential — the only case in which it may be
    /// dispatched (see [attestedAccount]).
    ///
    /// The rule itself is [AiConfigAccount.satisfiedBy]: an issued account is
    /// satisfied by that vault key and nothing else, and a TYPED account only by
    /// a credential THIS dispatch submitted for its own slot. [createdByThisDispatch]
    /// is what keeps the typed relaxation from swallowing a remembered or stored
    /// credential of the same provider — the finding-4741075025 bug class, where
    /// a first-run extraction attestation bound a retained key nobody attested.
    bool attestedFor(
      AiConfigAccount credential, {
      required AiConfigSlot slot,
      required bool createdByThisDispatch,
    }) {
      final attested = attestedAccount;
      if (!visionZdrAttested || attested == null) return false;
      return attested.satisfiedBy(
        credential: credential,
        slot: slot,
        createdByThisDispatch: createdByThisDispatch,
      );
    }

    if (provider == extractionProvider && useSameVisionKey) {
      // Same-key reuse: legal EXACTLY within one provider (the aggregate
      // refuses a foreign provider's key with
      // `ai-config.vision-vault-key-mismatch`), and the screen only offers the
      // toggle in that case. The billed account is the EXTRACTION one, so a
      // statement typed for the extraction field is satisfied here.
      return _VisionBinding(
        provider: provider,
        model: model,
        vaultKeyId: extractionVaultKeyId,
        zdrAttested: attestedFor(
          AiConfigAccount.retained(
            provider: provider,
            vaultKeyId: extractionVaultKeyId,
          ),
          slot: AiConfigSlot.extraction,
          createdByThisDispatch: extractionKeySubmitted,
        ),
      );
    }

    final handoffState = await handoff;
    final remembered = handoffState.visionCredentialFor(visionProviderKey);
    // The stored binding is "unchanged" when the form still names it AND that
    // key still pays for the page images (issue #1014 review):
    //   * a stored SPLIT binding always does;
    //   * a stored SHARED one (the page images were billed to the extraction key)
    //     does not while the extraction sits on the same provider — that is
    //     exactly what the same-key toggle governs, and honouring it there would
    //     ignore a key the operator just entered;
    //   * but once the extraction provider MOVES AWAY, the shared key cannot
    //     follow it (a foreign provider's key is refused), so that credential is
    //     the vision slot's own. Reusing it keeps page-image billing on the
    //     account the operator configured instead of silently rebinding it to a
    //     remembered key — or demanding a brand-new one for an untouched slot.
    // The rule itself is shared ([storedVisionKeyIsOwnAccount]): the screen's
    // key-field visibility reads the SAME predicate, so it can never offer a
    // field whose content this resolver then ignores (issue #1014 review).
    final storedUnchanged = storedVisionKeyIsOwnAccount(
      config: storedConfig,
      visionProviderKey: visionProviderKey,
      extractionProviderKey: extractionProvider.name,
    );
    if (storedUnchanged) {
      return _VisionBinding(
        provider: provider,
        model: model,
        vaultKeyId: storedVisionVaultKeyId,
        zdrAttested: attestedFor(
          AiConfigAccount.stored(
            provider: provider,
            vaultKeyId: storedVisionVaultKeyId!,
          ),
          slot: AiConfigSlot.vision,
          createdByThisDispatch: false,
        ),
      );
    }
    if (remembered != null) {
      return _VisionBinding(
        provider: provider,
        model: model,
        vaultKeyId: remembered.vaultKeyId,
        zdrAttested: attestedFor(
          AiConfigAccount.retained(
            provider: provider,
            vaultKeyId: remembered.vaultKeyId,
          ),
          slot: AiConfigSlot.vision,
          createdByThisDispatch: false,
        ),
      );
    }
    if (replacementSecret == null || replacementSecret.isEmpty) {
      // Client-side refusal BEFORE the dispatch (409-armed): the backend would
      // answer `ai-config.vision-incomplete` for the missing key, and this way
      // nothing leaves the device. The server still re-validates the binding
      // (defence in depth — never a client-only rule).
      return _VisionBinding(
        provider: provider,
        model: model,
        zdrAttested: visionZdrAttested,
        error: const ProblemError(code: 'ai_config.vision_key_missing'),
      );
    }
    final outcome = await submitCredentialWithHandoff(
      repo,
      provider: visionProviderKey,
      secret: replacementSecret,
    );
    return switch (outcome) {
      HandoffSucceeded(:final handoff) => _VisionBinding(
        provider: provider,
        model: model,
        vaultKeyId: handoff.vaultKeyId,
        zdrAttested: attestedFor(
          AiConfigAccount.retained(
            provider: provider,
            vaultKeyId: handoff.vaultKeyId,
          ),
          slot: AiConfigSlot.vision,
          createdByThisDispatch: true,
        ),
        handoff: handoff,
      ),
      HandoffFailed(:final error, :final created) => _VisionBinding(
        provider: provider,
        model: model,
        zdrAttested: visionZdrAttested,
        partial: created,
        error: error,
      ),
    };
  }

  /// Re-points an attestation draft from the UNSAVED identity it was given for to
  /// the credential this dispatch CREATED for that same key (issue #1014 review).
  ///
  /// Only an untouched draft is rebound — the same value source (the dispatched
  /// identity) and the same edit generation — so a statement the operator made
  /// while the request was in flight keeps describing the account they chose.
  void _bindVisionAttestationToCreatedCredential(
    _VisionBinding vision, {
    required AiConfigAccount? dispatchedIdentity,
    required int generation,
  }) {
    final provider = vision.provider;
    final vaultKeyId = vision.vaultKeyId;
    if (provider == null || vaultKeyId == null) return;
    _rebindVisionAttestationDraft(
      from: dispatchedIdentity,
      to: AiConfigAccount.retained(provider: provider, vaultKeyId: vaultKeyId),
      generation: generation,
    );
  }

  /// Re-points an untouched vision attestation draft from [from] to [to]
  /// (issue #1014 review).
  ///
  /// Used for the two ways a save can turn an UNSAVED identity into a real
  /// credential: its own page-image hand-off, and a SHARED slot whose extraction
  /// key this save created. Without the second one, a 409 on such a save
  /// remembers the extraction credential and the retry — which reuses it —
  /// rejects the draft's unsaved marker and sends `false` for the exact key the
  /// operator attested. Guarded by the identity AND the dispatch generation, so a
  /// statement the operator re-made meanwhile is left alone.
  void _rebindVisionAttestationDraft({
    required AiConfigAccount? from,
    required AiConfigAccount to,
    required int generation,
  }) {
    if (from == null) return;
    _draftsNotifier.mutate((d) {
      if (d.visionZdrCredential != from ||
          d.visionZdrEditGeneration != generation) {
        return;
      }
      d.visionZdrCredential = to;
    });
  }

  /// Turns a vision attestation the resolver had to REJECT into an explicit,
  /// fail-closed draft for the account that is actually billed (issue #1014
  /// review).
  ///
  /// The draft's identity cannot see key MATERIAL, so an attestation given for a
  /// key this save did not submit (the hand-off read answered with a REMEMBERED
  /// credential while the operator was typing) describes an account nobody
  /// checked. Leaving that `true` in place would keep the box ticked and send
  /// `false` on every later save without ever saying why; the operator must see an
  /// UNCHECKED box for the account the slot now bills — exactly what a provider
  /// change shows.
  ///
  /// Two guards keep this from overwriting newer intent:
  ///
  /// * it only writes while the REJECTED statement still owns the draft — the
  ///   same value, the same edit generation and the same account identity it was
  ///   dispatched with. A flip, or a re-attestation for another account, made
  ///   while the credential hand-off was in flight is the operator's newer intent
  ///   and stays (issue #1014 review). The `false` is still dispatched for THIS
  ///   save either way;
  /// * it does NOT advance the edit generation (issue #1014 review): this reset
  ///   belongs to the same dispatch, so the settlement that confirms the `false`
  ///   it wrote must be able to retire the draft — advancing would leave an
  ///   unretirable `false` that masks a later server-side `true` for that account.
  void _failClosedVisionAttestationDraft(
    _VisionBinding vision,
    bool submitted, {
    required AiConfigAccount? attestedAccount,
    required int generation,
  }) {
    if (!submitted || vision.zdrAttested) return;
    final provider = vision.provider;
    final vaultKeyId = vision.vaultKeyId;
    _draftsNotifier.mutate((d) {
      if (d.visionZdrAttested != submitted ||
          d.visionZdrEditGeneration != generation ||
          d.visionZdrCredential != attestedAccount) {
        return;
      }
      d.visionZdrAttested = false;
      // The account the slot actually bills, as an ISSUED one: an attestation
      // for a typed key does not survive into a `true` the next save could
      // re-apply to the credential this dispatch resolved by other means.
      d.visionZdrCredential = provider == null || vaultKeyId == null
          ? null
          : AiConfigAccount.retained(
              provider: provider,
              vaultKeyId: vaultKeyId,
            );
    });
  }

  /// Retires a confirmed VISION attestation draft, or DEFERS the confirmation
  /// to the next discovery answer (issue #1014 review) — the exact
  /// [_settleZdrAttestation] contract, for the page-image slot.
  ///
  /// Without it a saved `true` survives as a draft forever: another client can
  /// revoke the attestation, discovery then serves `false`, and this expression
  /// would still select the old draft — so the next prompt-only save re-asserts
  /// a ZDR guarantee nobody made for that account any more.
  ///
  /// [bindCredential] is the account the dispatch established, recorded on the
  /// draft only while the draft still belongs to THIS dispatch.
  void _settleVisionZdrAttestation(
    AiConfigView? stored,
    int? version,
    bool submitted,
    int generation, {

    /// The save-dispatch token this settlement speaks for (issue #1014 review);
    /// see [_settleZdrAttestation].
    int sequence = 0,
    AiConfigAccount? bindCredential,

    /// The notifier captured by the caller BEFORE its awaits (issue #1014
    /// review) — the page-image twin of [_settleZdrAttestation]'s seam.
    AiConfigDrafts? notifier,
  }) {
    final confirmed =
        stored != null &&
        stored.visionZdrAttested == submitted &&
        (version == null || stored.version >= version);
    (notifier ?? _draftsNotifier).mutate((d) {
      // Only the dispatch that OWNS the draft may bind it — a flip made while
      // the save was in flight describes the account the operator was looking
      // at then, not the one this dispatch resolved. AND the draft's value must
      // be the one this save submitted (issue #1014 review): when the effective
      // ACCOUNT moved between the draft and the dispatch — enabling "same key"
      // re-points the attestation from the split account to the extraction one —
      // the save sends the fail-closed `false` for the NEW account while the
      // draft still holds the OLD account's `true`. Rebinding that draft would
      // make the stale `true` apply to an account nobody attested, and the next
      // prompt-only save would submit it.
      if (bindCredential != null &&
          d.visionZdrEditGeneration == generation &&
          d.visionZdrAttested == submitted) {
        d.visionZdrCredential = bindCredential;
      }
      final existing = d.visionZdrConfirmation;
      // A settle dispatched EARLIER must neither replace NOR CLEAR a marker a
      // LATER save recorded: that marker is what retires the later draft. The
      // edit generation cannot decide this (two saves share it); the
      // save-dispatch [sequence] can.
      final ownsMarker = existing == null || existing.sequence <= sequence;
      if (confirmed) {
        if (ownsMarker) d.visionZdrConfirmation = null;
      } else if (ownsMarker) {
        d.visionZdrConfirmation = (
          version: version,
          value: submitted,
          generation: generation,
          sequence: sequence,
        );
      }
      // Only a draft nobody has touched since the dispatch is retired — a flip
      // made while the request was in flight is the newer intent and stays.
      if (confirmed &&
          d.visionZdrAttested == submitted &&
          d.visionZdrEditGeneration == generation) {
        d.visionZdrAttested = null;
      }
    });
  }

  /// The provider ACCOUNT of the CURRENT form selection, captured when the
  /// operator flips the toggle (issue #968 review).
  ///
  /// A thin reader around the ONE derivation ([extractionAccountOf]) that
  /// `build` uses, so the account a draft records and the account re-derived for
  /// every render cannot drift apart — the drift that let a `true` attested for
  /// one credential be re-read as describing another.
  AiConfigAccount? _selectionAccount() {
    final current = state;
    final providerKey = current.selectedProviderKey;
    if (providerKey == null) return null;
    return extractionAccountOf(
      providerKey: providerKey,
      provider: providerForKey(
        key: providerKey,
        catalog: current.providers,
        storedConfig: current.config,
      ),
      config: current.config,
      // A retained replacement credential is already the account this save
      // reuses; otherwise the key is still unsaved (issue #1014 review).
      retainedVaultKeyId: ref
          .read(aiImportHandoffProvider)
          .value
          ?.credentials[providerKey]
          ?.vaultKeyId,
    );
  }

  /// The provider ACCOUNT the VISION slot's attestation would describe for the
  /// CURRENT form selection (issue #1014 review) — the vision counterpart of
  /// [_selectionAccount], through the same shared derivation
  /// ([visionAccountOf]) that `build` uses.
  AiConfigAccount? _visionSelectionAccount() {
    final current = state;
    final visionKey = current.selectedVisionProviderKey;
    if (visionKey == null) return null;
    // The account the slot would bill NOW: while the hand-off store already holds
    // a credential for that provider, the attestation the operator ticks is given
    // for THAT account, not for the anonymous typed key still to be created
    // (issue #1014 review) — otherwise the box could never be checked for a
    // remembered account.
    return visionAccountOf(
      visionProviderKey: visionKey,
      visionProvider: providerForKey(
        key: visionKey,
        catalog: current.providers,
        storedConfig: current.config,
      ),
      config: current.config,
      extractionProviderKey: current.selectedProviderKey,
      useSameVisionKey: current.useSameVisionKey,
      extractionAccount: _selectionAccount(),
      rememberedVaultKeyId: ref
          .read(aiImportHandoffProvider)
          .value
          ?.visionCredentialFor(visionKey)
          ?.vaultKeyId,
    );
  }

  /// Whether a discovered [stored] view SETTLES a pending confirmation: it
  /// carries the acknowledged version with the submitted value (confirmed), or
  /// it is NEWER than that version — a superseding update wins over a draft
  /// whose intent was written against the older aggregate state (issue #968
  /// review).
  ///
  /// [storedVersion] / [storedValue] are the pair the caller reads off the view
  /// — the primary pair's `(version, zdrAttested)`, or the page-image slot's
  /// `(version, visionZdrAttested)` (issue #1014 review); the rule itself is
  /// slot-independent.
  static bool _settlesConfirmation({
    required int storedVersion,
    required bool storedValue,
    required ({int? version, bool value, int generation, int sequence}) pending,
  }) {
    final acknowledged = pending.version;
    // No acknowledged version = an unresolved save: the first authoritative
    // answer settles it, whatever it says.
    if (acknowledged == null) return true;
    return storedVersion > acknowledged ||
        (storedVersion == acknowledged && storedValue == pending.value);
  }

  static bool _attestationConfirmed(
    AiConfigView? stored,
    int version,
    bool submitted,
  ) =>
      stored != null &&
      stored.version >= version &&
      stored.zdrAttested == submitted;

  /// [store] / [accountSub] are the CAPTURED seam of a dispatch (issue #1014
  /// review): a reconciliation can resume after this auto-dispose controller is
  /// gone, and `ref.read` there throws. The dispatch already knows the account —
  /// it captured it at the POST — and the store is a plain object.
  Future<void> _rememberConfigId(
    String configId, {
    AiImportHandoffStore? store,
    String? accountSub,
  }) async {
    final sub =
        accountSub ??
        (await ref.read(authSessionControllerProvider.future))?.sub ??
        '';
    final AiImportHandoffStore handoff =
        store ?? ref.read(aiImportHandoffStoreProvider);
    final res = await handoff.saveConfigId(sub, configId);
    // A hand-off write failure must not fail the create (the list route is
    // authoritative); it surfaces only if the fallback path is ever hit.
    res.getLeft().toNullable();
  }

  /// Verifies that the Decision Model triple this dispatch submitted actually
  /// reached the read model (issue #769). [DecisionRoundTripVerdict.error] is
  /// `null` only when the authoritative view confirms the submission.
  ///
  /// A successful `POST`/`PATCH` acknowledgement is not evidence of
  /// persistence — that assumption is exactly what let the reported
  /// configuration vanish unnoticed, with the UI claiming a state the backend
  /// did not have. A read-back that cannot be READ is reported as its own
  /// error rather than as success, for the same reason: "unconfirmed" must
  /// never be rendered as "saved". The existing `transport.*` copy explains
  /// it, and the config version guard turns a redundant retry into an honest
  /// 409 instead of a silent overwrite.
  ///
  /// The read-back is BOUNDED-RETRY, not a single read: a committed write
  /// reaches the read model asynchronously (projector lag), so one lagging
  /// read would report a configuration that was in fact stored as
  /// `ai_config.decision_not_persisted` — the very false negative this
  /// verification exists to prevent. The first read runs immediately, later
  /// attempts back off through [ReconciliationScheduler], and the budget is
  /// [kMaxReconcileAttempts] (AGENTS.md §4: reconcile the eventual projection
  /// with a bounded-retry refetch). Only an exhausted budget is a verdict.
  ///
  /// [DecisionRoundTripVerdict.stored] is the last view the server DID serve:
  /// the dispatch committed even when the Decision Model did not land, so that
  /// view carries the post-dispatch aggregate version and lets the caller
  /// replace its stale cached config.
  ///
  /// [ProblemError.detail] here is a CLIENT-side diagnostic (never rendered —
  /// the screen localizes its copy from `code`, AGENTS.md §5).
  Future<DecisionRoundTripVerdict> _verifyDecisionRoundTrip(
    String configId,
    DecisionTriple submitted, {
    required int version,
    required bool zdrAttested,
  }) async {
    final repo = ref.read(aiConfigRepositoryProvider);
    final scheduler = ref.read(reconciliationSchedulerProvider);
    ProblemError? lastError;
    AiConfigView? lastStored;
    var attestationConfirmed = false;
    // Whether a read already verified the Decision Model triple. Once it has,
    // later reads only serve the attestation confirmation, so their failure must
    // never turn an acknowledged PATCH into an error (issue #968 review).
    var decisionVerified = false;
    for (var attempt = 0; attempt < kMaxReconcileAttempts; attempt++) {
      if (attempt > 0) await scheduler.tick(attempt);
      final res = await repo.getConfig(configId);
      final stored = res.getRight().toNullable();
      if (stored == null) {
        // A read that failed is not a verdict either — keep the transport
        // error as the fallback verdict and try again. After a verified read it
        // is not a verdict at all.
        if (!decisionVerified) lastError = res.getLeft().toNullable();
        continue;
      }
      lastStored = stored;
      final mismatch = verifyDecisionRoundTrip(
        configId: configId,
        submitted: submitted,
        stored: stored,
      );
      // The attestation is confirmed on the SAME bounded-retry schedule
      // (issue #968 review): the first read can legitimately serve the
      // pre-dispatch projection, and a single read would then leave the draft
      // pending forever. A late confirmation is NOT an error — the command did
      // commit — so it is tracked separately from the Decision Model verdict.
      attestationConfirmed = _attestationConfirmed(
        stored,
        version,
        zdrAttested,
      );
      if (mismatch == null && attestationConfirmed) {
        return (error: null, stored: stored, attestationConfirmed: true);
      }
      if (mismatch == null) {
        decisionVerified = true;
        lastError = null;
        continue;
      }
      decisionVerified = false;
      lastError = ProblemError(
        code: decisionNotPersistedCode,
        detail: '$mismatch',
      );
    }
    return (
      error: decisionVerified ? null : lastError,
      stored: lastStored,
      attestationConfirmed: attestationConfirmed,
    );
  }

  Future<void> _rememberCredential(
    String providerKey,
    ProviderCredentialReference credential, {

    /// The captured dispatch seam; see [_rememberConfigId].
    AiImportHandoffStore? store,
    String? accountSub,
  }) async {
    final sub =
        accountSub ??
        (await ref.read(authSessionControllerProvider.future))?.sub ??
        '';
    final AiImportHandoffStore handoff =
        store ?? ref.read(aiImportHandoffStoreProvider);
    final res = await handoff.rememberCredential(sub, providerKey, credential);
    // Credential retention is deliberately best effort: a storage failure must
    // not turn a committed config update into a failed command. The secret is
    // never stored here; only opaque references are.
    res.getLeft().toNullable();
    if (ref.mounted) ref.invalidate(aiImportHandoffProvider);
  }

  /// The bounded rollback against explicit aggregate identity (the
  /// hand-off-failure path carries `IdVersionResponse`, not a
  /// [CredentialHandoff]). Never silently dropped — on exhaustion the
  /// orphaned-credential error surfaces as the command error.
  ///
  /// Returns that error (or `null` when the credential is gone), so an
  /// AWAITING caller can carry it further than this controller's own state
  /// (issue #1014 review): a rollback observed after the widget was popped can
  /// no longer be written to [state], and a fire-and-forget one would then have
  /// no observer at all — not even the `Left` the command returns.
  Future<ProblemError?> _rollbackCredentialById(
    String settingsId,
    int version,
    ReconciliationScheduler scheduler, {

    /// The transport to DELETE through. Supplied by the reconciliation, which
    /// captured it at its DISPATCH (issue #1014 review): reading `ref` here would
    /// resolve whatever backend the client moved to — and throws outright once
    /// this controller is disposed.
    AiConfigRepository? repo,
  }) async {
    // `repo` is the caller's DISPATCH transport; the read is the fallback for the
    // paths that legitimately act on the live one.
    final transport = repo ?? ref.read(aiConfigRepositoryProvider)!;
    final res = await transport.rollbackCredential(
      settingsId,
      version,
      tick: (attempt) => scheduler.tick(attempt),
    );
    final err = res.getLeft().toNullable();
    if (err != null && ref.mounted) {
      state = state.copyWith(commandError: err);
    }
    return err;
  }

  /// Step 6: the bounded rollback. Never silently dropped — on exhaustion
  /// the orphaned-credential error surfaces as the command error.
  Future<ProblemError?> _rollbackCredential(
    CredentialHandoff credential,
    ReconciliationScheduler scheduler, {
    AiConfigRepository? repo,
  }) => _rollbackCredentialById(
    credential.settingsId,
    credential.settingsVersion,
    scheduler,
    repo: repo,
  );

  /// Step 7 (fresh-create variant): reconcile by the credential's vault
  /// key id before any cleanup. [decisionCredential] (issue #723) is the
  /// optional separately-bound decision credential created in the same
  /// dispatch: committed → remembered under the decision-scoped slot;
  /// definitively not committed → rolled back with the extraction
  /// credential; unknown → kept (never destroyed while it may be
  /// referenced) and retained in the hand-off store for reuse.
  ///
  /// [visionCredential] (issue #1014 review) is the page-image credential the
  /// same dispatch created, and it follows exactly that three-way rule: without
  /// it a timeout that DID commit left the credential unremembered (a retry
  /// would ask for the key again), one that did NOT commit left it orphaned in
  /// the vault, and an unresolved outcome left the app with no handle on it at
  /// all — Re-check and Clean up could not recover the missing hand-off.
  Future<void> _reconcileFreshCreate(
    CredentialHandoff credential,
    AiConfigScreenState snapshot,
    AiConfigDispatch dispatch,
  ) async {
    // Everything this needs came with the DISPATCH (issue #1014 review): this
    // controller is auto-dispose, so a base switch, a session change or a plain
    // rebuild while the reconciliation waits UNMOUNTS this `Ref`. The draft
    // NOTIFIER is captured as well — it is keep-alive and owns its own `ref`, so
    // the recovery record can still be written when this controller is gone, and
    // the operator does not lose the only handle on an ambiguous create whose
    // credentials sit in the store.
    final scheduler = dispatch.scheduler;
    final repo = dispatch.repo;
    // Notifier, hand-off store and account come from the DISPATCH: they were
    // captured before the POST, so this method touches `ref` NOWHERE. A
    // reconciliation that resumes after the screen closed then still writes the
    // recovery record instead of throwing on its first `ref.read` (issue #1014
    // review).
    final drafts = dispatch.drafts;
    final handoffStore = dispatch.handoffStore;
    final handoffSub = dispatch.scopeAccount;

    /// Retains a credential reference through the captured seam, never `ref`.
    Future<void> rememberCredential(
      String providerKey,
      ProviderCredentialReference credential,
    ) => _rememberCredential(
      providerKey,
      credential,
      store: handoffStore,
      accountSub: handoffSub,
    );
    // The page-image credential account a surviving draft is bound to (issue
    // #1014 review). The record carries the provider ENUM since the refactor, so
    // a re-check reconstructs the same account the create recorded.
    final visionBindIdentity =
        dispatch.visionProvider == null || dispatch.visionVaultKeyId == null
        ? null
        : AiConfigAccount.retained(
            provider: dispatch.visionProvider!,
            vaultKeyId: dispatch.visionVaultKeyId!,
          );
    var outcome = await reconcileConfigByVaultKey(
      repo,
      vaultKeyId: credential.vaultKeyId,
      tick: (attempt) => scheduler.tick(attempt),
    );
    // A Re-check that resolves to "unknown" must never RESTORE a record a
    // completed Clean up already deleted (issue #1014 review): the card would
    // come back offering both actions against credentials that are gone.
    if (_cleanupCompletedFor(credential, drafts, dispatch.scopeBase)) {
      return;
    }
    // The read itself is account-correct by construction now (issue #1014
    // review, finding 10.2): the dispatch's transport is PINNED to the account it
    // was captured for, so a sign-out/sign-in while the read was in flight no
    // longer makes this list another account's configurations.
    //
    // This guard stays, and it is not redundant: the OUTCOME is written under
    // `dispatch.scopeAccount`, and acting on it (rollback, DELETEs, the recovery
    // record) belongs to a session that still holds that account. A session that
    // changed — or one that cannot be read at all, because this auto-dispose
    // controller is already gone — therefore routes to UNKNOWN and touches
    // nothing: a wrong "not committed" would delete credentials for an account
    // the client can no longer speak for.
    String? currentAccount;
    try {
      currentAccount = _accountSubNow();
    } on Object {
      currentAccount = null;
    }
    // A MISSING account is not "the same account" (issue #1014 review): after a
    // disposal there is no session to compare, and treating that as agreement
    // let an unverifiable read decide the fate of another account's credentials.
    // "Cannot tell" therefore takes the same route as "it changed".
    if (currentAccount != dispatch.scopeAccount) {
      outcome = ConfigUnknown(
        const ProblemError(code: 'ai_config.state_unknown'),
      );
    }
    switch (outcome) {
      case ConfigCommitted(:final view):
        // Committed — keep the credential, continue to the config screen.
        await _rememberConfigId(
          view.id,
          store: handoffStore,
          accountSub: dispatch.scopeAccount,
        );
        final providerKey = snapshot.selectedProviderKey;
        if (providerKey != null) {
          await rememberCredential(
            providerKey,
            ProviderCredentialReference(
              settingsId: credential.settingsId,
              settingsVersion: credential.settingsVersion,
              vaultKeyId: credential.vaultKeyId,
            ),
          );
        }
        if (dispatch.decisionProviderKey != null &&
            dispatch.decisionCredential != null) {
          await rememberCredential(
            decisionCredentialKey(dispatch.decisionProviderKey!),
            ProviderCredentialReference(
              settingsId: dispatch.decisionCredential!.settingsId,
              settingsVersion: dispatch.decisionCredential!.settingsVersion,
              vaultKeyId: dispatch.decisionCredential!.vaultKeyId,
            ),
          );
        }
        if (dispatch.visionProviderKey != null &&
            dispatch.visionCredential != null) {
          await rememberCredential(
            visionCredentialKey(dispatch.visionProviderKey!),
            ProviderCredentialReference(
              settingsId: dispatch.visionCredential!.settingsId,
              settingsVersion: dispatch.visionCredential!.settingsVersion,
              vaultKeyId: dispatch.visionCredential!.vaultKeyId,
            ),
          );
        }
        // The non-UI work happens BEFORE the mounted guard (issue #1014 review):
        // a reconciliation that proved the commit after the screen closed used to
        // return here and leave the recovery record behind — a card offering
        // Re-check / Clean up for credentials a committed configuration now
        // references. NO self-invalidation here: that would dispose this notifier
        // while the settlements below still need it.
        _retireUnresolvedFor(
          credential,
          accountSub: dispatch.scopeAccount,
          apiBase: dispatch.scopeBase,
          notifier: drafts,
          invalidate: false,
        );
        // The settlements run BEFORE the mounted guard (issue #1014 review):
        // they only write the KEEP-ALIVE draft store, with the notifier captured
        // above. Skipping them on a disposed controller left NO confirmation
        // marker at all, and `build()` needs one to retire the draft on the next
        // discovery answer — so a stale `true` could keep masking a revocation
        // for the same credential.
        //
        // An unambiguous commit settles the attestation too (issue #968
        // review): the committed view is authoritative, a draft left over from
        // the unresolved state would mask every later refresh, and the binding
        // is ownership-guarded inside the settle.
        _settleZdrAttestation(
          view,
          view.version,
          snapshot.zdrAttested,
          dispatch.zdrGeneration,
          sequence: dispatch.saveSequence,
          notifier: drafts,
          // This dispatch created the credential, so it IS the billed account —
          // and its account is typed by the provider enum, never by the key.
          bindCredential: dispatch.extractionProvider == null
              ? null
              : AiConfigAccount.retained(
                  provider: dispatch.extractionProvider!,
                  vaultKeyId: credential.vaultKeyId,
                ),
        );
        if (dispatch.visionZdrGeneration case final visionGeneration?) {
          _settleVisionZdrAttestation(
            view,
            view.version,
            dispatch.visionZdrAttestedSubmitted,
            visionGeneration,
            sequence: dispatch.saveSequence,
            bindCredential: visionBindIdentity,
            notifier: drafts,
          );
        }
        // The outcome is RESOLVED: the ambiguous record (if this was a re-check)
        // retires. Every `ref` use is guarded — the reconciliation awaited
        // reads, and an auto-disposed controller has no `Ref` left
        // (issue #1014 review).
        _retireUnresolvedFor(
          credential,
          accountSub: dispatch.scopeAccount,
          apiBase: dispatch.scopeBase,
          notifier: drafts,
        );
        if (!ref.mounted) return;
        ref.invalidate(aiConfigDiscoveryProvider);
        ref.invalidate(configuredAiNamingProvider);
        ref.invalidate(aiImportHandoffProvider);
        state = state.copyWith(clearCommandError: true);
      case ConfigNotCommitted():
        // Definitively not committed — run the step-6 rollback. A credential
        // whose DELETE fails SURVIVES, so the record must survive with it
        // (issue #1014 review): it is the only action that could still destroy
        // the orphan.
        //
        // EVERY credential is rolled back only after ASKING what still
        // references it (issue #1014 review, finding 10.1). A Re-check of an
        // older create runs on a server where a LATER, active configuration may
        // already bill any of the three — the extraction key included — and
        // destroying one would break a live configuration. The predicate is
        // symmetric on purpose; the reference check used to guard the page-image
        // credential only, which is exactly how a running configuration could
        // end up pointing at a deleted secret.
        //
        // Every DELETE re-asks the server IMMEDIATELY before it runs (issue
        // #1014 review): each DELETE awaits a full round trip, so a set read
        // before the first one is stale by the third — a configuration that
        // starts billing a key inside that window would be destroyed under a
        // live configuration, and the backend cannot catch it (`revoke_settings`
        // destroys the Vault secret after the revoke and checks OWNERSHIP only,
        // never which AI configuration bills the key). The same rule guards the
        // Clean up (`_cleanupCredentials`): both paths, one predicate.
        var rollbackFailed = false;
        // A credential deliberately KEPT (referenced, or the list could not be
        // read) counts as surviving: the record is the only handle on it.
        Future<void> rollbackIfUnreferenced(
          String? vaultKeyId,
          Future<ProblemError?> Function() delete,
        ) async {
          if (!_mayDelete(await _billedVaultKeys(repo), vaultKeyId)) {
            rollbackFailed = true;
            return;
          }
          rollbackFailed = await delete() != null || rollbackFailed;
        }

        await rollbackIfUnreferenced(
          credential.vaultKeyId,
          () => _rollbackCredential(credential, scheduler, repo: repo),
        );
        if (dispatch.decisionCredential case final decisionCredential?) {
          await rollbackIfUnreferenced(
            decisionCredential.vaultKeyId,
            () => _rollbackCredentialById(
              decisionCredential.settingsId,
              decisionCredential.settingsVersion,
              scheduler,
              repo: repo,
            ),
          );
        }
        if (dispatch.visionCredential case final visionCredential?) {
          await rollbackIfUnreferenced(
            visionCredential.vaultKeyId,
            () => _rollbackCredentialById(
              visionCredential.settingsId,
              visionCredential.settingsVersion,
              scheduler,
              repo: repo,
            ),
          );
        }
        // Proven non-commit with every credential destroyed: nothing is unknown
        // any more, so the record retires.
        if (!rollbackFailed) {
          _retireUnresolvedFor(
            credential,
            accountSub: dispatch.scopeAccount,
            apiBase: dispatch.scopeBase,
            notifier: drafts,
          );
          return;
        }
        // A credential SURVIVED its DELETE (issue #1014 review). For a Re-check
        // the record already exists and is kept above; for the FIRST
        // reconciliation there is none — so one is written now, otherwise the
        // orphan has no Clean-up action at all. Re-running the deletes is safe:
        // a `404` proves a credential is already gone.
        drafts.mutate((d) {
          final record = AiConfigUnresolved(
            settingsId: credential.settingsId,
            settingsVersion: credential.settingsVersion,
            vaultKeyId: credential.vaultKeyId,
            providerKey: snapshot.selectedProviderKey ?? '',
            provider: dispatch.extractionProvider,
            assistantModelId: snapshot.selectedAssistantModelId ?? '',
            imageModelId: snapshot.selectedImageModelId,
            scriptPrompt: snapshot.scriptPrompt,
            schedulePrompt: snapshot.schedulePrompt,
            zdrAttested: snapshot.zdrAttested,
            zdrGeneration: dispatch.zdrGeneration,
            saveSequence: dispatch.saveSequence,
            visionProviderKey: dispatch.visionProviderKey,
            visionProvider: dispatch.visionProvider,
            visionZdrGeneration: dispatch.visionZdrGeneration,
            visionZdrAttested: dispatch.visionZdrAttestedSubmitted,
            visionSettingsId: dispatch.visionCredential?.settingsId,
            visionSettingsVersion: dispatch.visionCredential?.settingsVersion,
            visionVaultKeyId: dispatch.visionCredential?.vaultKeyId,
            decisionProviderKey: dispatch.decisionProviderKey,
            decisionSettingsId: dispatch.decisionCredential?.settingsId,
            decisionSettingsVersion:
                dispatch.decisionCredential?.settingsVersion,
            // … and its vault key id (issue #1014 review): Re-check requires
            // all three to reconstruct the hand-off, otherwise it would pass a
            // null decision credential and skip that DELETE.
            decisionVaultKeyId: dispatch.decisionCredential?.vaultKeyId,
            accountSub: dispatch.scopeAccount,
            apiBase: dispatch.scopeBase,
            // The DELETE failure is what the operator has to act on.
            error: ProblemError(code: 'ai_config.orphaned_credential'),
          );
          d.unresolvedRecords[record.key] = record;
        });
      case ConfigUnknown(:final error):
        // Unresolved — the "configuration state unknown — verify" state with both
        // actions offered; no credential is destroyed while the config may still
        // reference it.
        //
        // The RECOVERY RECORD is written FIRST (issue #1014 review): the
        // retentions below read `ref` (session + hand-off store), and this
        // controller may have been disposed while the reconciliation waited — a
        // throw there would have lost the only handle on credentials that sit in
        // the store. Retention is a convenience; the record is the safety net.
        // Written through the CAPTURED keep-alive notifier and keyed by SCOPE, so
        // a create on another backend keeps its own handle.
        drafts.mutate((d) {
          final record = AiConfigUnresolved(
            settingsId: credential.settingsId,
            settingsVersion: credential.settingsVersion,
            vaultKeyId: credential.vaultKeyId,
            // The record's SCOPE (issue #1014 review): the handle belongs to one
            // account on one backend, and it is rendered only there. Both were
            // captured before the first await, so a rebuild during the
            // reconciliation cannot lose (or mislabel) them.
            accountSub: dispatch.scopeAccount,
            apiBase: dispatch.scopeBase,
            providerKey: snapshot.selectedProviderKey ?? '',
            provider: dispatch.extractionProvider,
            assistantModelId: snapshot.selectedAssistantModelId ?? '',
            imageModelId: snapshot.selectedImageModelId,
            scriptPrompt: snapshot.scriptPrompt,
            schedulePrompt: snapshot.schedulePrompt,
            // The attestation belongs to the unresolved dispatch (issue #968
            // review): the re-check needs it to tell the submitted value from a
            // later edit before it retires or keeps the draft.
            zdrAttested: snapshot.zdrAttested,
            zdrGeneration: dispatch.zdrGeneration,
            // The save token and the page-image hand-off belong to the
            // unresolved dispatch too (issue #1014 review): a Re-check settles
            // the marker THIS save owns (never a later save's), and Clean up
            // must be able to destroy the vision credential the dispatch
            // created — without these the aggregate it left behind had no
            // in-app handle at all.
            saveSequence: dispatch.saveSequence,
            visionProviderKey: dispatch.visionProviderKey,
            visionProvider: dispatch.visionProvider,
            visionZdrGeneration: dispatch.visionZdrGeneration,
            // The SUBMITTED value (issue #1014 review), so a Re-check settles
            // what the dispatch sent instead of what the form held before the
            // hand-off resolved.
            visionZdrAttested: dispatch.visionZdrAttestedSubmitted,
            visionSettingsId: dispatch.visionCredential?.settingsId,
            visionSettingsVersion: dispatch.visionCredential?.settingsVersion,
            visionVaultKeyId: dispatch.visionCredential?.vaultKeyId,
            // The separate DECISION credential this dispatch created (issue
            // #1014 review): without it a Re-check/Clean-up skips its DELETE and
            // leaves an unused key in the vault with no in-app handle.
            decisionProviderKey: dispatch.decisionProviderKey,
            decisionSettingsId: dispatch.decisionCredential?.settingsId,
            decisionSettingsVersion:
                dispatch.decisionCredential?.settingsVersion,
            // … and its vault key id (issue #1014 review): Re-check requires
            // all three to reconstruct the hand-off, otherwise it would pass a
            // null decision credential and skip that DELETE.
            decisionVaultKeyId: dispatch.decisionCredential?.vaultKeyId,
            error: error,
          );
          d.unresolvedRecords[record.key] = record;
        });
        // Then retain the credentials — best effort, and only while this
        // controller still exists (a disposed one has no `ref` to resolve the
        // store with). The record above already holds the ids, so Clean up can
        // reach them regardless.
        if (ref.mounted) {
          if (dispatch.decisionProviderKey != null &&
              dispatch.decisionCredential != null) {
            await rememberCredential(
              decisionCredentialKey(dispatch.decisionProviderKey!),
              ProviderCredentialReference(
                settingsId: dispatch.decisionCredential!.settingsId,
                settingsVersion: dispatch.decisionCredential!.settingsVersion,
                vaultKeyId: dispatch.decisionCredential!.vaultKeyId,
              ),
            );
          }
          // The page-image credential is KEPT and retained on the unknown outcome
          // as well (issue #1014 review): the config may reference it, so it is
          // never destroyed while that is open — and the record above already
          // holds its ids, so a Clean up can reach it even when this retention
          // cannot run.
          if (dispatch.visionProviderKey != null &&
              dispatch.visionCredential != null) {
            await rememberCredential(
              visionCredentialKey(dispatch.visionProviderKey!),
              ProviderCredentialReference(
                settingsId: dispatch.visionCredential!.settingsId,
                settingsVersion: dispatch.visionCredential!.settingsVersion,
                vaultKeyId: dispatch.visionCredential!.vaultKeyId,
              ),
            );
          }
        }
        if (ref.mounted) ref.invalidateSelf();
    }
  }

  /// The keep-alive recovery coordination (issue #1014 review): the RECORD stays
  /// in place for the whole Re-check — it is the only in-app handle on the
  /// credentials — and the in-flight/cleaned-up markers survive this instance,
  /// because a reopened screen creates a new controller.
  /// Retires the unresolved record once its outcome is RESOLVED (issue #1014
  /// review): a commit, or a proven non-commit, leaves nothing unknown — and the
  /// Re-check no longer clears the record up front, so this is what actually
  /// removes the card.
  ///
  /// An INCONCLUSIVE outcome must NOT call this: the record is the only in-app
  /// handle on the credentials, and dropping it would leave them unreachable.
  /// The identity check keeps it honest — only THIS dispatch's record is retired.
  void _retireUnresolvedFor(
    CredentialHandoff credential, {
    required String accountSub,
    required String apiBase,

    /// The notifier captured by the reconciliation BEFORE its awaits. Reading it
    /// through `ref` here threw on a disposed controller — the row
    /// "an unresolved create that lands AFTER the screen closed" found it.
    AiConfigDrafts? notifier,

    /// Whether to rebuild this controller afterwards. `false` when the caller is
    /// mid-flow and still needs the notifier (the committed reconciliation path).
    bool invalidate = true,
  }) {
    final drafts = notifier ?? _draftsNotifier;
    // The record is addressed by its KEY, not found by scanning the store (issue
    // #1014 review): the key is scope + settings aggregate, and the aggregate is
    // this dispatch's own, so no other record can be meant. Scanning `state` also
    // read the notifier a second time — one more unguarded keeper read in a
    // method that can run after the screen (or, in a test, the container) is gone.
    final key = (
      accountSub: accountSub,
      apiBase: apiBase,
      settingsId: credential.settingsId,
    );
    drafts.mutate(
      (d) => d.unresolvedRecords = {...d.unresolvedRecords}..remove(key),
    );
    if (invalidate && ref.mounted) ref.invalidateSelf();
  }

  /// Re-checks the unresolved create (the "keep" action): re-runs the
  /// reconciliation; a resolved outcome retires the record, an inconclusive one
  /// keeps it.
  Future<void> recheckUnresolved() async {
    final unresolved = state.unresolved;
    // A Clean up in flight is deleting exactly what this would re-read (issue
    // #1014 review).
    if (unresolved == null) return;
    // Both directions are excluded WITHIN the record's scope (issue #1014
    // review): a Re-check is reading exactly what a Clean up deletes. Keyed by
    // the record, so an action on one ambiguous create no longer blocks another.
    final drafts = _draftsNotifier;
    if (drafts.recovery.isBusyFor(unresolved.key)) return;
    // The record's own account, PINNED (issue #1014 review, finding 10.2).
    // `null` when this session no longer holds it: the re-check would then read
    // another account's configurations — and answer a question nobody asked —
    // so the record stays untouched and actionable for the account that owns it.
    final recordRepo = _pinnedTransportFor(unresolved.accountSub);
    if (recordRepo == null) return;
    drafts.updateRecovery(
      (r) => r.withRecheckInFlight(unresolved.key, value: true),
    );
    try {
      final recordDispatch =
          AiConfigDispatch.capture(
            // The scope belongs to the RECORD, never to the client's current
            // selection (issue #1014 review): a Re-check acts on one backend's
            // aggregate, even when the operator has switched elsewhere since.
            scopeAccount: unresolved.accountSub,
            scopeBase: unresolved.apiBase,
            drafts: drafts,
            handoffStore: ref.read(aiImportHandoffStoreProvider),
            repo: recordRepo,
            scheduler: ref.read(reconciliationSchedulerProvider),
            zdrGeneration: unresolved.zdrGeneration,
            // The ORIGINAL dispatch's page-image generation, or `null` when the
            // record predates it: with `null` the vision attestation is left alone.
            visionZdrGeneration: unresolved.visionZdrGeneration,
            // The ORIGINAL dispatch's token, not a fresh one: the re-check settles
            // the marker that dispatch recorded, and a later save's marker stays its
            // own (issue #1014 review).
            saveSequence: unresolved.saveSequence,
          ).resolved(
            extractionProvider: unresolved.provider,
            visionProviderKey: unresolved.visionProviderKey,
            visionProvider: unresolved.visionProvider,
            // The value the ORIGINAL dispatch submitted (issue #1014 review): the
            // record carries it, so the re-check settles the same statement the
            // create sent instead of a snapshot that may never have reached the wire.
            visionZdrAttestedSubmitted: unresolved.visionZdrAttested,
            decisionProviderKey: unresolved.decisionProviderKey,
            decisionCredential: switch (unresolved) {
              AiConfigUnresolved(
                :final decisionSettingsId,
                :final decisionSettingsVersion,
                :final decisionVaultKeyId,
              )
                  when decisionSettingsId != null &&
                      decisionSettingsVersion != null &&
                      decisionVaultKeyId != null =>
                CredentialHandoff(
                  settingsId: decisionSettingsId,
                  settingsVersion: decisionSettingsVersion,
                  // The REAL id (issue #1014 review): an empty one would overwrite
                  // the retained reference with a value the server never issued.
                  vaultKeyId: decisionVaultKeyId,
                ),
              _ => null,
            },
            visionCredential: switch (unresolved) {
              AiConfigUnresolved(
                :final visionSettingsId,
                :final visionSettingsVersion,
                :final visionVaultKeyId,
              )
                  when visionSettingsId != null &&
                      visionSettingsVersion != null &&
                      visionVaultKeyId != null =>
                CredentialHandoff(
                  settingsId: visionSettingsId,
                  settingsVersion: visionSettingsVersion,
                  vaultKeyId: visionVaultKeyId,
                ),
              _ => null,
            },
          );
      await _reconcileFreshCreate(
        CredentialHandoff(
          settingsId: unresolved.settingsId,
          settingsVersion: unresolved.settingsVersion,
          vaultKeyId: unresolved.vaultKeyId,
        ),
        AiConfigScreenState(
          config: null,
          providers: const AsyncValue<List<AiProviderInfo>>.data([]),
          models: const AsyncValue<List<ModelInfo>>.data([]),
          selectedProviderKey: unresolved.providerKey,
          selectedAssistantModelId: unresolved.assistantModelId,
          selectedImageModelId: unresolved.imageModelId,
          scriptPrompt: unresolved.scriptPrompt,
          schedulePrompt: unresolved.schedulePrompt,
          zdrAttested: unresolved.zdrAttested,
          visionZdrAttested: unresolved.visionZdrAttested,
        ),
        recordDispatch,
      );
    } finally {
      drafts.updateRecovery(
        (r) => r.withRecheckInFlight(unresolved.key, value: false),
      );
    }
  }

  /// The backend this controller talks to: the runtime override when one is
  /// set, else the flavor's compile-time base — the exact expression the API
  /// client uses (`runtimeApiBaseProvider ?? config.apiBase`, issue #1014
  /// review). Reading the compile-time base alone kept a recovery card visible
  /// for a backend the client had already switched away from.
  String get _effectiveApiBase =>
      ref.read(runtimeApiBaseProvider) ?? ref.read(appConfigProvider).apiBase;

  /// The account this controller acts for, read SYNCHRONOUSLY — for callers that
  /// must capture their scope before their first `await` (issue #1014 review).
  /// `null` while the session resolves.
  String? _accountSubNow() =>
      ref.read(authSessionControllerProvider).value?.sub;

  /// The session this controller acts for, read SYNCHRONOUSLY — the account AND
  /// its bearer token, taken together so the two can never describe different
  /// sessions (issue #1014 review, finding 10.2).
  AuthSession? _sessionNow() => ref.read(authSessionControllerProvider).value;

  /// The transport of ONE account, PINNED to it (issue #1014 review, finding
  /// 10.2).
  ///
  /// [AuthTokenInterceptor] resolves the bearer token per REQUEST, so capturing
  /// the repository alone is not a pin: a sign-out/sign-in between two requests
  /// of the same save made the reconciliation read — and every rollback DELETE —
  /// speak for the account that signed in, not the one the save was started for.
  ///
  /// `null` when this session does not hold [accountSub] (signed out, or
  /// somebody else signed in). A request cannot carry that account any more, and
  /// "no pin" must mean "no request": a DELETE in another account's name is the
  /// one outcome the app cannot undo.
  AiConfigRepository? _pinnedTransportFor(String accountSub) {
    final session = _sessionNow();
    if (session == null || session.sub != accountSub) return null;
    return ref.read(aiConfigTransportPinProvider)(
      ref.read(aiConfigRepositoryProvider),
      AiConfigAccountPin(
        accountSub: accountSub,
        accessToken: session.tokens?.accessToken,
      ),
    );
  }

  /// Whether a completed Clean up already destroyed [credential]'s credentials
  /// (issue #1014 review).
  ///
  /// The marker lives in the keep-alive form notifier — the one owner of the
  /// recovery state — so a Re-check started by ANOTHER controller instance cannot
  /// resurrect the record either. [drafts] is the CAPTURED notifier on purpose: a
  /// record may be retired while this call is awaiting, and reading it through
  /// `ref` afterwards would throw on a disposed controller.
  bool _cleanupCompletedFor(
    CredentialHandoff credential,
    AiConfigDrafts drafts,
    String scopeBase,
  ) =>
      drafts.recovery.cleanedUpDispatch ==
      _dispatchMarker(
        credential.settingsId,
        credential.settingsVersion,
        scopeBase,
      );

  /// The completed-cleanup marker of ONE dispatch: its backend, its settings
  /// aggregate and that aggregate's version (issue #1014 review). The backend
  /// belongs in it — without it a Clean up on backend A suppresses a create on
  /// backend B that happens to hold the same settings stream at the same version.
  static String _dispatchMarker(String settingsId, int version, String base) =>
      '$base|$settingsId|$version';

  /// The "clean up" action of the unresolved state: the user explicitly
  /// confirms the credentials were NOT referenced — destroy them (bounded
  /// rollback, orphaned-credential surfacing).
  ///
  /// The unresolved record is cleared only once BOTH credentials are gone
  /// (issue #1014 review). Clearing it up front made a page-image DELETE that
  /// exhausted its retries unrecoverable: the card with its Clean-up action was
  /// already gone, and a remembered vault reference restores no action — the
  /// operator saw an error and had no way to retry the cleanup. A retry
  /// re-targets the extraction credential too, which is harmless rather than
  /// wasteful: a `404` proves it is already gone and the repository treats that
  /// as a completed rollback.
  Future<void> cleanupUnresolved() async {
    final unresolved = state.unresolved;
    // Both directions are excluded (issue #1014 review): a Re-check is reading
    // those credentials right now, and deleting them underneath it would produce
    // an answer about aggregates this action already destroyed.
    if (unresolved == null) return;
    final drafts = _draftsNotifier;
    if (drafts.recovery.isBusyFor(unresolved.key)) return;
    drafts.updateRecovery(
      (r) => r.withCleanupInFlight(unresolved.key, value: true),
    );
    try {
      await _cleanupCredentials(unresolved);
    } finally {
      drafts.updateRecovery(
        (r) => r.withCleanupInFlight(unresolved.key, value: false),
      );
    }
  }

  /// Deletes every credential of [unresolved] through ONE transport (issue
  /// #1014 review, finding 4741075089).
  ///
  /// The transport and the scheduler are read BEFORE the first `await` and then
  /// handed to every DELETE: `_rollbackCredential` would otherwise fall back to
  /// `ref.read(aiConfigRepositoryProvider)` — four times, after three
  /// suspensions, on a controller that may already be disposed (a throw), or on
  /// a client that has since switched backend (a DELETE aimed at the wrong
  /// server). A Clean up is exactly the action where a half-applied transport
  /// switch leaves an orphan nobody can reach.
  Future<void> _cleanupCredentials(AiConfigUnresolved unresolved) async {
    final scheduler = ref.read(reconciliationSchedulerProvider);
    // The record's OWN account, pinned (issue #1014 review, finding 10.2): the
    // interceptor resolves the bearer token per request, so a sign-out/sign-in
    // between the two actions of one clean-up would aim a DELETE at whichever
    // account signed in. `null` = this session does not hold that account any
    // more: nothing is deleted and the record stays the only handle on it.
    final transport = _pinnedTransportFor(unresolved.accountSub);
    if (transport == null) return;
    // Captured with them (issue #1014 review): the record must be retired even
    // when the last DELETE answers AFTER the screen closed, and `_draftsNotifier`
    // would then read a disposed `ref`.
    final drafts = _draftsNotifier;
    var keptBecauseReferenced = false;
    // Every DELETE asks the server AGAIN, immediately before it runs (issue
    // #1014 review): one snapshot taken before the first DELETE is stale by the
    // third — each DELETE awaits a round trip, and a configuration that starts
    // billing one of these keys inside that window (a reused key is exactly how
    // these credentials get shared) would be destroyed under a live
    // configuration. The backend cannot catch it either: `revoke_settings`
    // destroys the Vault secret after the revoke and checks OWNERSHIP only,
    // never which AI configuration bills the key. Reading once was cheaper, not
    // safer; the read is the last thing before the DELETE for that reason.
    Future<bool> mayDeleteNow(String? vaultKeyId) async =>
        _mayDelete(await _billedVaultKeys(transport), vaultKeyId);
    // Every DELETE is preceded by the SAME question (finding 10.1): the
    // reference check used to guard the page-image credential only, so the
    // EXTRACTION and DECISION credentials a later, active configuration still
    // bills could be destroyed by a Clean up — leaving a running configuration
    // pointing at a secret that no longer exists. That is the one outcome the
    // app cannot undo, and the asymmetry was an oversight, not a policy.
    ProblemError? extractionError;
    if (await mayDeleteNow(unresolved.vaultKeyId)) {
      extractionError = await _rollbackCredential(
        CredentialHandoff(
          settingsId: unresolved.settingsId,
          settingsVersion: unresolved.settingsVersion,
          vaultKeyId: unresolved.vaultKeyId,
        ),
        scheduler,
        repo: transport,
      );
    } else {
      keptBecauseReferenced = true;
    }
    // The explicit clean-up covers the page-image credential this dispatch
    // created (issue #1014 review): the operator has just confirmed nothing
    // references it, so it must not survive as an orphan.
    ProblemError? visionError;
    if (unresolved
        case AiConfigUnresolved(
          :final visionSettingsId,
          :final visionSettingsVersion,
          :final visionVaultKeyId,
        )
        when visionSettingsId != null && visionSettingsVersion != null) {
      if (await mayDeleteNow(visionVaultKeyId)) {
        visionError = await _rollbackCredentialById(
          visionSettingsId,
          visionSettingsVersion,
          scheduler,
          repo: transport,
        );
      } else {
        // Kept deliberately: referenced, or the list could not be read. A
        // credential that answers "I cannot tell" is never evidence of
        // "nothing references it".
        keptBecauseReferenced = true;
      }
    }
    // The separate decision credential this dispatch created goes too (issue
    // #1014 review): a shared or previously remembered one is not in the record,
    // so it is never destroyed here.
    ProblemError? decisionError;
    if (unresolved
        case AiConfigUnresolved(
          :final decisionSettingsId,
          :final decisionSettingsVersion,
          :final decisionVaultKeyId,
        )
        when decisionSettingsId != null && decisionSettingsVersion != null) {
      if (await mayDeleteNow(decisionVaultKeyId)) {
        decisionError = await _rollbackCredentialById(
          decisionSettingsId,
          decisionSettingsVersion,
          scheduler,
          repo: transport,
        );
      } else {
        keptBecauseReferenced = true;
      }
    }
    // A surviving credential keeps the record (and with it the action that can
    // still destroy it); only a fully successful clean-up retires it. A
    // credential another active configuration still references counts as
    // surviving too — it was deliberately NOT deleted, so the record that still
    // points at it must not be retired either (finding 4741075053).
    if (extractionError != null ||
        visionError != null ||
        decisionError != null ||
        keptBecauseReferenced) {
      return;
    }
    // From here on the record must stay gone (issue #1014 review): a Re-check
    // that was in flight when this finished may still answer "unknown", and its
    // write-back would resurrect a card whose credentials this action deleted.
    drafts
      ..updateRecovery(
        (r) => r.copyWith(
          // The BACKEND is part of the marker (issue #1014 review): a copied or
          // restored backend can hold the same settings stream at the same
          // version, and a Clean up on one must not suppress the unknown-outcome
          // handling of a create on the other.
          cleanedUpDispatch: _dispatchMarker(
            unresolved.settingsId,
            unresolved.settingsVersion,
            unresolved.apiBase,
          ),
        ),
      )
      ..mutate(
        (d) =>
            d.unresolvedRecords = {...d.unresolvedRecords}
              ..remove(unresolved.key),
      );
    if (ref.mounted) ref.invalidateSelf();
  }

  /// The vault keys an ACTIVE configuration still bills — a symmetric read for
  /// EVERY slot (issue #1014 review, finding 10.1).
  ///
  /// Callers read it immediately before each DELETE, never once per clean-up or
  /// rollback (finding 4751610070): the awaiting DELETE is exactly the window in
  /// which a configuration can start billing a key the previous read did not
  /// contain.
  ///
  /// `null` = the list could not be read. That is NOT evidence of "nothing
  /// references it": the cost of being wrong is asymmetric — keeping a
  /// credential wastes a vault entry, deleting a referenced one breaks a
  /// configuration that is alive and working.
  Future<Set<String>?> _billedVaultKeys(AiConfigRepository transport) async {
    final res = await transport.listConfigs();
    final configs = res.getRight().toNullable();
    if (configs == null) return null;
    return <String>{
      for (final config in configs)
        if (!config.revoked) ..._billedSlots(config),
    };
  }

  /// Every vault key ONE configuration can bill. A credential is referenced when
  /// ANY of the three slots names it: the extraction key it was submitted for,
  /// the page-image key (own, or the shared extraction key), or the decision key.
  static Iterable<String> _billedSlots(AiConfigView config) => <String>[
    config.vaultKeyId,
    ?config.visionVaultKeyId,
    ?config.decisionVaultKeyId,
  ];

  /// Whether [vaultKeyId] may be destroyed: only a READABLE list that bills it
  /// nowhere is evidence. `null` [vaultKeyId] (no credential in that slot) is
  /// nothing to delete either way.
  static bool _mayDelete(Set<String>? billed, String? vaultKeyId) {
    if (billed == null) return false;
    if (vaultKeyId == null) return true;
    return !billed.contains(vaultKeyId);
  }

  /// Edit path: PATCH carries the version echoed from the fetched
  /// `AiConfigView`; a 409 renders "changed elsewhere — refresh" with NO
  /// automatic version-bump re-dispatch (spec `flutter-ai-config`).
  Future<Result<int>> edit({
    required String? providerKey,
    required String? assistantModelId,
    required String? imageModelId,
    required CostDisplayPreference costDisplayPreference,
    required ReasoningEffortChoice reasoningEffort,

    /// The zero-data-retention attestation of the edit (issue #968). Always
    /// sent as a value: `false` is an explicit revocation, and the aggregate
    /// only keeps the stored value when the field is OMITTED (which the
    /// generated client never does for a non-null Dart field).
    bool zdrAttested = false,

    /// The provider ACCOUNT [zdrAttested] was given for (issue #1014 review) —
    /// the extraction twin of [visionZdrAttestedCredential], and the reason the
    /// slot can be checked at all: this method RESOLVES the extraction
    /// credential (stored / retained / newly submitted), so a statement taken
    /// from the form can describe a different account than the one it sends.
    AiConfigAccount? zdrAttestedCredential,
    required String scriptPrompt,
    required String schedulePrompt,
    String? replacementSecret,
    required String? decisionProviderKey,
    required String? decisionModelId,
    bool useSameDecisionKey = true,
    String? decisionReplacementSecret,

    /// The VISION (page-image) slot as the editor has it (issue #1014).
    /// [visionProviderKey] `null` is the explicit "— wie Assistent —" pick,
    /// which CLEARS the stored triple — distinct from "unchanged", which is
    /// simply the same values the form was seeded with.
    String? visionProviderKey,
    String? visionModelId,
    bool useSameVisionKey = true,
    bool visionZdrAttested = false,

    /// The account [visionZdrAttested] was given for, captured by the caller from
    /// the SAME built state the value came from (issue #1014 review): re-deriving
    /// it here — after the credential hand-offs — would describe whatever the
    /// operator selected while this request was in flight.
    AiConfigAccount? visionZdrAttestedCredential,
    String? visionReplacementSecret,
  }) async {
    final config = state.config;
    if (config == null) {
      return const Left(ProblemError(code: 'ai_config.not-found'));
    }
    // ONE transport and scheduler for this dispatch, captured before the first
    // suspension (issue #1014 review): the hand-offs, the PATCH and every
    // rollback below must go to the backend the operator was on when they
    // pressed save, not to whatever the client resolved after an await — and
    // reading `ref` there throws once the screen is closed.
    final dispatchRepo = ref.read(aiConfigRepositoryProvider);
    final scheduler = ref.read(reconciliationSchedulerProvider);
    // Same for the hand-off state: `.future` is read while `ref` is certainly
    // alive, so the awaits below never touch it.
    final handoffRead = ref.read(aiImportHandoffProvider.future);
    // Captured at DISPATCH, before the credential hand-off and the PATCH
    // (issue #968 review): the attestation edit generation this save speaks
    // for. Reading it at settlement would let a flip made while the request was
    // in flight masquerade as the save's own edit.
    final zdrGeneration = _draftsNotifier.state.zdrEditGeneration;
    // The page-image slot's draft generation, for the same reason (issue #1014
    // review).
    final visionZdrGeneration = _draftsNotifier.state.visionZdrEditGeneration;
    // This dispatch's marker-ownership token (issue #1014 review): the edit
    // generation cannot identify a SAVE.
    final saveSequence = _nextSaveSequence();
    final provider =
        _resolveProvider(providerKey) ??
        (providerKey == config.provider.name ? config.provider : null);
    if (provider == null || assistantModelId == null) {
      const error = ProblemError(code: 'ai_config.incomplete_selection');
      state = state.copyWith(commandError: error);
      return const Left(error);
    }
    final selectedProviderKey = providerKey!;

    // Provider replacement is a two-phase hand-off. Reuse a retained
    // provider credential when available; otherwise create one and keep it
    // even if the subsequent PATCH fails so retrying never requires re-entry.
    var vaultKeyId = config.vaultKeyId;
    CredentialHandoff? createdCredential;
    if (selectedProviderKey != config.provider.name) {
      final handoff = await handoffRead;
      final retained = handoff.credentials[selectedProviderKey];
      if (retained != null) {
        vaultKeyId = retained.vaultKeyId;
      } else {
        if (replacementSecret == null || replacementSecret.isEmpty) {
          const error = ProblemError(code: 'ai_config.key_missing');
          state = state.copyWith(commandError: error);
          return const Left(error);
        }
        final outcome = await submitCredentialWithHandoff(
          dispatchRepo,
          provider: selectedProviderKey,
          secret: replacementSecret,
        );
        switch (outcome) {
          case HandoffSucceeded(:final handoff):
            createdCredential = handoff;
            vaultKeyId = handoff.vaultKeyId;
          case HandoffFailed(:final error):
            if (ref.mounted) state = state.copyWith(commandError: error);
            return Left(error);
        }
      }
    }

    final repo = dispatchRepo;

    // A replacement extraction credential created above must be RETAINED
    // even when a later Decision check fails early (same discipline as the
    // PATCH-failure path): otherwise the user must re-enter the key and
    // the credential stays orphaned in the vault (CodeRabbit review).
    Future<void> retainReplacementCredential() async {
      final created = createdCredential;
      if (created == null) return;
      await _rememberCredential(
        selectedProviderKey,
        ProviderCredentialReference(
          settingsId: created.settingsId,
          settingsVersion: created.settingsVersion,
          vaultKeyId: created.vaultKeyId,
        ),
      );
      // A SHARED page-image slot bills this very key (issue #1014 review): the
      // retained credential becomes the account its draft describes, so the
      // retry — which reuses the retained key instead of submitting a secret —
      // still finds the drafted statement applicable.
      _rebindVisionAttestationDraft(
        from: AiConfigAccount.typed(
          provider: provider,
          source: AiConfigAccountSource.typedExtraction,
        ),
        to: AiConfigAccount.retained(
          provider: provider,
          vaultKeyId: created.vaultKeyId,
        ),
        generation: visionZdrGeneration,
      );
    }

    // Decision Model resolution (issue #723). `decisionProviderKey == null`
    // is the explicit "disabled" pick: the patched tri-state serializer
    // sends explicit JSON nulls, so the stored Decision Model is CLEARED
    // (omitted would keep it — the tri-state semantics demand the null).
    // Otherwise the effective decision credential resolves in this order:
    // same-key reuse (same provider + toggle on) → unchanged stored
    // binding → remembered decision credential → newly-bound key (retained
    // even when the PATCH fails, same discipline as the extraction
    // replacement).
    LlmProvider? decisionProvider;
    String? decisionVaultKeyId;
    CredentialHandoff? createdDecisionCredential;
    if (decisionProviderKey != null) {
      decisionProvider =
          _resolveProvider(decisionProviderKey) ??
          (config.decisionProvider?.name == decisionProviderKey
              ? config.decisionProvider
              : null);
      if (decisionProvider == null || decisionModelId == null) {
        const error = ProblemError(code: 'ai_config.incomplete_selection');
        await retainReplacementCredential();
        state = state.copyWith(commandError: error);
        return const Left(error);
      }
      if (decisionProviderKey == selectedProviderKey && useSameDecisionKey) {
        // Same-key reuse: the decision credential IS the extraction key
        // this PATCH carries (the backend permits sharing exactly within
        // the same provider).
        decisionVaultKeyId = vaultKeyId;
      } else {
        final handoffState = await handoffRead;
        final remembered = handoffState.decisionCredentialFor(
          decisionProviderKey,
        );
        final storedUnchanged =
            config.decisionVaultKeyId != null &&
            config.decisionProvider == decisionProvider;
        // The UNCHANGED stored binding wins over a remembered key
        // (CodeRabbit review): resending the stored key is a no-op the edge
        // does not re-validate, whereas applying the remembered key would
        // silently REPLACE the stored binding without user action. The
        // screen's showDecisionKey logic already excludes this case — the
        // controller order must match.
        if (storedUnchanged) {
          decisionVaultKeyId = config.decisionVaultKeyId;
        } else if (remembered != null) {
          decisionVaultKeyId = remembered.vaultKeyId;
        } else if (decisionReplacementSecret != null &&
            decisionReplacementSecret.isNotEmpty) {
          final outcome = await submitCredentialWithHandoff(
            repo,
            provider: decisionProviderKey,
            secret: decisionReplacementSecret,
          );
          switch (outcome) {
            case HandoffSucceeded(:final handoff):
              createdDecisionCredential = handoff;
              decisionVaultKeyId = handoff.vaultKeyId;
            case HandoffFailed(:final error):
              await retainReplacementCredential();
              if (ref.mounted) state = state.copyWith(commandError: error);
              return Left(error);
          }
        } else {
          const error = ProblemError(code: 'ai_config.decision_key_missing');
          await retainReplacementCredential();
          state = state.copyWith(commandError: error);
          return const Left(error);
        }
      }
    }

    // Vision (page-image) slot (issue #1014): resolved like the Decision slot.
    // The triple is the EDITOR's from here on, not the stored view's echo: two
    // states stay distinct — an unchanged binding resends the same values (a
    // no-op the edge does not re-validate), while "— wie Assistent —" sends the
    // explicit JSON nulls the patched tri-state serializer emits and the
    // backend reads as "clear". Relying on omission would keep a stored pair,
    // which is the opposite of the fallback the operator picked.
    final vision = await _resolveVisionBinding(
      repo: dispatchRepo,
      handoff: handoffRead,
      visionProviderKey: visionProviderKey,
      visionModelId: visionModelId,
      useSameVisionKey: useSameVisionKey,
      visionZdrAttested: visionZdrAttested,
      attestedAccount: visionZdrAttestedCredential,
      // A replacement extraction credential was submitted by THIS dispatch; the
      // stored or remembered one was not.
      extractionKeySubmitted: createdCredential != null,
      extractionProvider: provider,
      extractionVaultKeyId: vaultKeyId,
      replacementSecret: visionReplacementSecret,
      storedConfig: config,
    );

    /// Retains a vision credential this PATCH created, so a retry never asks
    /// for the key again (the extraction/decision discipline, issue #1014).
    ///
    /// It also RE-POINTS an untouched attestation draft at that credential
    /// (issue #1014 review): the draft carries the UNSAVED identity
    /// (`<provider>|<vision>`), while the retained credential now has a vault key
    /// id — and a retry reuses it, so without the rebind the statement would stop
    /// applying and the retry would send `false` for the exact key the operator
    /// attested (and this save created). A draft the operator re-attested
    /// meanwhile, or one describing another account, is left alone.
    Future<void> retainVisionCredential() async {
      final created = vision.handoff;
      if (created == null || visionProviderKey == null) return;
      await _rememberCredential(
        visionCredentialKey(visionProviderKey),
        ProviderCredentialReference(
          settingsId: created.settingsId,
          settingsVersion: created.settingsVersion,
          vaultKeyId: created.vaultKeyId,
        ),
      );
      _bindVisionAttestationToCreatedCredential(
        vision,
        dispatchedIdentity: visionZdrAttestedCredential,
        generation: visionZdrGeneration,
      );
    }

    /// Retains a DECISION credential this PATCH created — the same discipline
    /// as [retainVisionCredential], applied on every early return and not only
    /// on the PATCH outcomes (issue #1014 review).
    Future<void> retainCreatedDecisionCredential() async {
      final created = createdDecisionCredential;
      if (created == null || decisionProviderKey == null) return;
      await _rememberCredential(
        decisionCredentialKey(decisionProviderKey),
        ProviderCredentialReference(
          settingsId: created.settingsId,
          settingsVersion: created.settingsVersion,
          vaultKeyId: created.vaultKeyId,
        ),
      );
    }

    if (vision.error case final visionError?) {
      // A vision credential created before the refusal is RETAINED (same
      // discipline as the extraction and decision ones): the operator typed that
      // key once, and a retry must not ask for it again.
      await retainReplacementCredential();
      await retainVisionCredential();
      // A decision credential this save already created is retained too
      // (issue #1014 review): the PATCH never runs from here, so the retention
      // the success/failure handlers below perform never happens — without this
      // a retry would create a second decision credential and leave the first
      // one in the vault without any retained reference.
      await retainCreatedDecisionCredential();
      // A vision hand-off that failed AFTER its submission leaves a settings
      // aggregate we hold no vault key for: nothing can reference it, so it is
      // rolled back exactly like the create path does (issue #1014 review).
      // AWAITED, never fire-and-forget (issue #1014 review): the PATCH below
      // does not run from here, so this command's error is the last word the
      // operator gets — a rollback still in flight would let the next dispatch
      // (or a retry) start against a settings aggregate that is being deleted,
      // and its failure could land after the screen is gone, where nothing can
      // render it. Awaiting also fixes the ORDER: the surviving error is chosen
      // explicitly below instead of racing a `copyWith` the rollback performs
      // on its own.
      final partialVision = vision.partial;
      final rollbackFailure = partialVision == null
          ? null
          : await _rollbackCredentialById(
              partialVision.id,
              partialVision.version,
              scheduler,
              repo: dispatchRepo,
            );
      // The rollback failure WINS the banner when both exist: an orphaned
      // vault credential is the state that needs an operator action (the
      // localized retry-cleanup notice), and the vision error has already done
      // its job by stopping the PATCH.
      final surfaced = rollbackFailure ?? visionError;
      if (ref.mounted) state = state.copyWith(commandError: surfaced);
      return Left(surfaced);
    }

    _failClosedVisionAttestationDraft(
      vision,
      visionZdrAttested,
      attestedAccount: visionZdrAttestedCredential,
      generation: visionZdrGeneration,
    );

    // The statement may only be dispatched for the credential it DESCRIBES
    // (issue #1014 review, and the extraction twin of the vision rule): this
    // dispatch resolves the credential, so the account the operator attested and
    // the credential about to be billed are compared HERE, not assumed equal.
    // An issued statement is satisfied by exactly that vault key; a typed one
    // only by a credential THIS dispatch submitted.
    final extractionZdrAttested =
        zdrAttested &&
        (zdrAttestedCredential?.satisfiedBy(
              credential: AiConfigAccount.retained(
                provider: provider,
                vaultKeyId: vaultKeyId,
              ),
              slot: AiConfigSlot.extraction,
              createdByThisDispatch: createdCredential != null,
            ) ??
            false);

    final res = await repo.updateConfig(
      config.id,
      UpdateAiConfigRequest(
        (b) => b
          ..provider = provider
          ..assistantModel = assistantModelId
          ..vaultKeyId = vaultKeyId
          ..version = config.version
          ..imageModel = imageModelId
          ..costDisplayPreference = costDisplayPreference
          ..reasoningEffort = reasoningEffort
          ..zdrAttested = extractionZdrAttested
          ..decisionProvider = decisionProvider
          ..decisionModel = decisionProviderKey == null ? null : decisionModelId
          ..decisionVaultKeyId = decisionVaultKeyId
          // Vision slot (issue #1014): the editor's triple. Resending the
          // LOADED values keeps an unchanged binding (an unchanged binding is
          // not re-validated by either the edge or the aggregate), while the
          // fallback pick sends the nulls that clear it. "Unchanged" and
          // "clear" stay distinct because the form always holds one of the two.
          ..visionProvider = vision.provider
          ..visionModel = vision.model
          ..visionVaultKeyId = vision.vaultKeyId
          ..visionZdrAttested = vision.zdrAttested
          ..prompts.replace({
            if (scriptPrompt.isNotEmpty) 'script': scriptPrompt,
            if (schedulePrompt.isNotEmpty) 'schedule': schedulePrompt,
          }),
      ),
    );
    return res.match(
      (err) async {
        // A replacement credential is retained even when the config PATCH
        // fails. This makes retrying safe and avoids asking for the same API
        // key again on the next attempt.
        if (createdCredential != null) {
          await _rememberCredential(
            selectedProviderKey,
            ProviderCredentialReference(
              settingsId: createdCredential.settingsId,
              settingsVersion: createdCredential.settingsVersion,
              vaultKeyId: createdCredential.vaultKeyId,
            ),
          );
          // A SHARED page-image statement describes this very key (issue #1014
          // review): the retained credential becomes its account, so the retry —
          // which reuses the retained key — still finds it applicable.
          _rebindVisionAttestationDraft(
            from: AiConfigAccount.typed(
              provider: provider,
              source: AiConfigAccountSource.typedExtraction,
            ),
            to: AiConfigAccount.retained(
              provider: provider,
              vaultKeyId: createdCredential!.vaultKeyId,
            ),
            generation: visionZdrGeneration,
          );
        }
        if (createdDecisionCredential != null) {
          await _rememberCredential(
            decisionCredentialKey(decisionProviderKey!),
            ProviderCredentialReference(
              settingsId: createdDecisionCredential.settingsId,
              settingsVersion: createdDecisionCredential.settingsVersion,
              vaultKeyId: createdDecisionCredential.vaultKeyId,
            ),
          );
        }
        await retainVisionCredential();
        // A timeout may have committed. Reconcile before deciding whether a
        // newly-created credential is committed; either way it is retained.
        if (isAmbiguousTimeoutError(err) &&
            selectedProviderKey != config.provider.name) {
          final reconciled = await repo.getConfig(config.id);
          final view = reconciled.getRight().toNullable();
          if (view != null &&
              !view.revoked &&
              view.provider.name == provider.name &&
              view.vaultKeyId == vaultKeyId) {
            ref.invalidate(aiConfigDiscoveryProvider);
            ref.invalidate(configuredAiNamingProvider);
            // The binding that pays for this provider just changed (issue #942
            // W5 review): the health card's family key is the PROVIDER key, so
            // a replacement credential for the same provider would otherwise
            // keep rendering the previous key's configured state, probe verdict
            // and budget until a manual retry.
            ref.invalidate(aiProviderHealthProvider);
            // The read-back is the only evidence that an AMBIGUOUS timeout
            // committed, so the attestation draft is settled from that same
            // view (issue #968 review): cleared when it carries the submitted
            // value at the acknowledged version, deferred to the next discovery
            // answer otherwise. Clearing it on the provider/key match alone
            // would drop a flip the server may not have stored; keeping it on a
            // confirmed write would mask a later revocation.
            // An ambiguous PATCH has NO acknowledged version, and the
            // read-back's version belongs to whatever the projection had
            // applied — not to this dispatch. Passing it would record a marker
            // that never settles (issue #968 review), so the outcome stays
            // explicitly unresolved: the next discovery answer decides.
            _settleZdrAttestation(
              view,
              null,
              zdrAttested,
              zdrGeneration,
              sequence: saveSequence,
            );
            // The page-image attestation is reconciled from the SAME view, for
            // the same reason (issue #1014 review): the timeout may have
            // committed, and the read-back is the only evidence of what it
            // committed — an unconfirmed outcome stays pending.
            _settleVisionZdrAttestation(
              view,
              null,
              vision.zdrAttested,
              visionZdrGeneration,
              sequence: saveSequence,
            );
            if (ref.mounted) state = state.copyWith(clearCommandError: true);
            // The PATCH DID commit (issue #1014 review): the cache the next
            // failed discovery would serve must not keep the pre-PATCH version,
            // or the follow-up save dispatches it and takes a guaranteed 409.
            _draftsNotifier.updateRecovery(
              (r) => r.copyWith(
                lastAcknowledgedConfig: (id: view.id, version: view.version),
              ),
            );
            _advanceFallbackConfig(view);
            return Right<ProblemError, int>(view.version);
          }
        }
        if (ref.mounted) state = state.copyWith(commandError: err);
        return Left<ProblemError, int>(err);
      },
      (version) async {
        if (createdCredential != null) {
          await _rememberCredential(
            selectedProviderKey,
            ProviderCredentialReference(
              settingsId: createdCredential.settingsId,
              settingsVersion: createdCredential.settingsVersion,
              vaultKeyId: createdCredential.vaultKeyId,
            ),
          );
        }
        if (createdDecisionCredential != null) {
          await _rememberCredential(
            decisionCredentialKey(decisionProviderKey!),
            ProviderCredentialReference(
              settingsId: createdDecisionCredential.settingsId,
              settingsVersion: createdDecisionCredential.settingsVersion,
              vaultKeyId: createdDecisionCredential.vaultKeyId,
            ),
          );
        }
        await retainVisionCredential();
        // Round-trip verification (issue #769): a 2xx PATCH acknowledgement is
        // not evidence that the Decision Model triple was persisted. Compare
        // the SUBMITTED triple against the authoritative view before reporting
        // success; on a mismatch the draft is preserved and NOTHING is
        // refreshed as success, so the screen never presents the submitted
        // configuration as the active one.
        final verdict = await _verifyDecisionRoundTrip(
          config.id,
          DecisionTriple(
            providerKey: decisionProvider?.name,
            modelId: decisionProviderKey == null ? null : decisionModelId,
            vaultKeyId: decisionVaultKeyId,
          ),
          version: version,
          zdrAttested: zdrAttested,
        );
        // Settle the attestation FIRST (issue #968 review): a Decision Model
        // mismatch returns early below, and the attestation this PATCH committed
        // must not be left un-settled by an unrelated error — a surviving `true`
        // draft could then mask a later revocation.
        _settleZdrAttestation(
          verdict.stored,
          version,
          zdrAttested,
          zdrGeneration,
          sequence: saveSequence,
        );
        // The page-image attestation is settled on the same rule and in the
        // same place (issue #1014 review): a Decision Model mismatch returns
        // early below, and a committed vision attestation must not be left
        // un-settled by that unrelated error. The vision binding this PATCH
        // resolved is what an untouched draft now describes.
        _settleVisionZdrAttestation(
          verdict.stored,
          version,
          vision.zdrAttested,
          visionZdrGeneration,
          sequence: saveSequence,
          bindCredential: vision.provider == null || vision.vaultKeyId == null
              ? null
              : AiConfigAccount.retained(
                  provider: vision.provider!,
                  vaultKeyId: vision.vaultKeyId!,
                ),
        );
        if (verdict.error != null) {
          // CodeRabbit review (issue #769): the PATCH DID commit (only its
          // read-back disagrees), so the aggregate version moved past
          // `state.config.version`. Leaving the stale view in place would make
          // the retry a guaranteed 409 and keep the screen rendering the
          // pre-PATCH configuration, so the authoritative read replaces it.
          // Discovery is deliberately NOT invalidated: this controller watches
          // it, and the rebuild would drop the error — which is the silent
          // "looks saved" class this issue closes. The drafts live in
          // `aiConfigDraftsProvider`, so the user's input survives regardless.
          if (ref.mounted) {
            state = state.copyWith(
              config: verdict.stored,
              commandError: verdict.error,
            );
          }
          return Left<ProblemError, int>(verdict.error!);
        }
        ref.invalidate(aiConfigDiscoveryProvider);
        ref.invalidate(configuredAiNamingProvider);
        // Every successful save may have replaced the credential behind the
        // provider, so a cached health entry is stale by construction (see the
        // reconciled-timeout branch above). A bare family invalidate drops every
        // parameter entry — the extraction and the decision key alike.
        ref.invalidate(aiProviderHealthProvider);
        // The remembered-config cache follows the verified read-back (issue
        // #1014 review): a list failure would otherwise serve the PRE-save
        // version, and the next save would send it — a 409 against the version
        // this very PATCH created. A read-back that lagged behind the
        // ACKNOWLEDGED version drops the cache instead of keeping a stale one.
        // The ACKNOWLEDGED version is recorded on the NORMAL success path too
        // (issue #1014 review, thread on the fallback refresh): `_advanceFallback`
        // can only refuse a lagging view when it has an acknowledgement to
        // compare against, and only the reconciled-timeout branch used to store
        // one. Without it a later fallback GET that still serves the pre-save
        // version is cached, and the next save sends it — a 409 this very PATCH
        // created.
        _draftsNotifier.updateRecovery(
          (r) => r.copyWith(
            lastAcknowledgedConfig: (id: config.id, version: version),
          ),
        );
        _advanceFallbackConfig(verdict.stored, acknowledgedVersion: version);
        if (!ref.mounted) {
          return Right<ProblemError, int>(version);
        }
        state = state.copyWith(clearCommandError: true);
        return Right<ProblemError, int>(version);
      },
    );
  }

  /// Revoke with confirm (the UI owns the confirm dialog); the command
  /// carries the current version (optimistic lock).
  Future<Result<int>> revoke() async {
    final config = state.config;
    if (config == null) {
      return const Left(ProblemError(code: 'ai_config.not-found'));
    }
    final repo = ref.read(aiConfigRepositoryProvider);
    final res = await repo.revokeConfig(config.id, config.version);
    return res.match(
      (err) {
        if (ref.mounted) state = state.copyWith(commandError: err);
        return Left<ProblemError, int>(err);
      },
      (version) async {
        // The cached fallback describes the configuration this command just
        // REVOKED (issue #1014 review): keeping it would let the next failed
        // discovery render a form for a configuration that no longer exists,
        // whose save is refused. The remembered id is kept — `cleanup`/
        // re-create still resolve through it.
        _draftsNotifier.mutate((d) {
          d.fallbackConfig = null;
          d.fallbackConfigOwner = null;
        });
        ref.invalidate(aiConfigDiscoveryProvider);
        ref.invalidate(configuredAiNamingProvider);
        if (!ref.mounted) {
          return Right<ProblemError, int>(version);
        }
        state = state.copyWith(clearCommandError: true);
        return Right<ProblemError, int>(version);
      },
    );
  }

  /// Pull-to-refresh: re-run list-first discovery.
  Future<void> refresh() async {
    // A pull-to-refresh must also retry the REMEMBERED-ID fallback (issue #1014
    // review): its one-shot guard would otherwise make a refresh a no-op for the
    // very read that failed a moment ago — and a POPULATED cache would make
    // `build` keep serving it instead of starting a fresh GET.
    _rememberedFallbackRun = null;
    _draftsNotifier.mutate((d) {
      d.fallbackConfig = null;
      d.fallbackConfigOwner = null;
      d.fallbackConfigBase = null;
    });
    ref.invalidate(aiConfigDiscoveryProvider);
    ref.invalidate(configuredAiNamingProvider);
    ref.invalidate(aiProvidersProvider);
  }

  /// The remembered-id fallback read (build() stays sync; this runs
  /// fire-and-forget when the list fetch failed but an id is stored).
  /// The hand-off provider is a FUTURE provider: a bare `ref.read(...).value`
  /// starts the fetch and returns `AsyncLoading` — the fallback would
  /// never run. Await the future instead, and dedupe concurrent/repeated
  /// restarts (each build while the discovery error persists would
  /// otherwise re-fire the fetch).
  Future<void> _loadRememberedConfigFallback() =>
      _rememberedFallbackRun ??= _runRememberedConfigFallback();

  /// One attempt per controller instance (issue #1014 review): a static would
  /// make the SECOND screen that needs the fallback skip it, and a re-opened
  /// screen could never retry a read that failed a moment ago.
  Future<void>? _rememberedFallbackRun;

  Future<void> _runRememberedConfigFallback() async {
    // The backend AND its transport, captured BEFORE the awaits (issue #1014
    // review): the cache is scoped to the backend that produced it, and reading
    // either afterwards would describe whatever backend the client switched to
    // meanwhile — the read would come from B and be cached as A's.
    final base = _effectiveApiBase;
    final transport = ref.read(aiConfigRepositoryProvider);
    // The form notifier is captured with them (issue #1014 review): the read
    // below runs after two awaits, and `_draftsNotifier` would then resolve a
    // disposed `ref`.
    final drafts = _draftsNotifier;
    String? remembered;
    String? accountSub;
    try {
      final handoff = await ref.read(aiImportHandoffProvider.future);
      remembered = handoff.configId;
      // The account this read speaks for (issue #1014 review): the cache below
      // is identity-scoped, so the owner must be recorded WITH the view — the
      // store is keep-alive and outlives the session that filled it.
      final session = await ref.read(authSessionControllerProvider.future);
      accountSub = session?.sub;
    } on Object {
      // The hand-off read failed — no remembered id, no fallback (the
      // list route stays the authority; the retry affordance covers it).
      return;
    }
    // A view no account owns can never be used (and must not be cached):
    // without a session there is nothing to render it for.
    if (remembered == null || accountSub == null) return;
    final res = await transport.getConfig(remembered);
    final view = res.getRight().toNullable();
    // A view OLDER than an acknowledged save is not a usable fallback (issue
    // #1014 review): the projection can lag behind the write, and caching it makes
    // the next save dispatch that stale version — a guaranteed 409. It is left
    // uncached, so a Refresh retries instead.
    final acknowledged = drafts.recovery.lastAcknowledgedConfig;
    final behindAcknowledged =
        acknowledged != null &&
        acknowledged.id == view?.id &&
        view!.version < acknowledged.version;
    if (view != null && !view.revoked && !behindAcknowledged && ref.mounted) {
      // The view goes into the KEEP-ALIVE draft store, not into the built state
      // (issue #1014 review): every selection is derived from `config`, so a
      // `copyWith(config:)` left the provider/model/prompt fields at their
      // first-run `null`s — the form rendered a stored configuration with EMPTY
      // pickers, and a prompt-only save then dispatched those `null`s, which the
      // save resolver reads as the explicit "— wie Assistent —" clear. A
      // self-invalidate makes the next build derive the whole form from it,
      // exactly like a discovered configuration. The OWNER travels with it, so
      // a later account switch can never be served this view.
      drafts.mutate((d) {
        d.fallbackConfig = view;
        d.fallbackConfigOwner = accountSub;
        d.fallbackConfigBase = base;
      });
      if (ref.mounted) ref.invalidateSelf();
    }
  }

  /// Advances the remembered-config CACHE to the read-back a successful save
  /// just verified (issue #1014 review).
  ///
  /// The cache exists for "the discovery list failed"; leaving the pre-save
  /// version in it made the NEXT save dispatch that old aggregate version — a
  /// guaranteed `409 ai-config.version-mismatch` against a configuration this
  /// very client had already written. Only the cached configuration itself is
  /// advanced (same id): a view for another aggregate is not this cache's
  /// business, and the owner cannot move — the save ran against the account the
  /// cache was read for.
  void _advanceFallbackConfig(
    AiConfigView? stored, {
    int? acknowledgedVersion,
  }) {
    final cached = _draftsNotifier.state.fallbackConfig;
    // Only the cached configuration itself is advanced (same id): a view for
    // another aggregate is not this cache's business.
    if (cached == null) return;
    if (stored != null && stored.id != cached.id) return;
    // … and only on the backend that produced it (issue #1014 review): a restored
    // or copied backend can hold a configuration with the SAME id, and advancing
    // its version onto A's cached view would make the next A-save dispatch a
    // version B invented.
    if (_draftsNotifier.state.fallbackConfigBase != _effectiveApiBase) return;
    // A read-back that never reached the ACKNOWLEDGED version is not an advance
    // (issue #1014 review): the projection can lag through every retry while the
    // Decision Model triple already matches, so the "verified" view may still be
    // older than the write. Caching it would make the next failed-discovery save
    // dispatch that older version — a guaranteed 409 — so the cache is DROPPED
    // and re-read instead.
    final caughtUp =
        stored != null &&
        (acknowledgedVersion == null || stored.version >= acknowledgedVersion);
    if (!caughtUp) {
      _draftsNotifier.mutate((d) {
        d.fallbackConfig = null;
        d.fallbackConfigOwner = null;
        d.fallbackConfigBase = null;
      });
      return;
    }
    _draftsNotifier.mutate((d) => d.fallbackConfig = stored);
  }
}

/// The SAVE-dispatch token, the ownership token of the attestation confirmation
/// markers ([AiConfigDraftData.zdrConfirmation] and its page-image twin) — issue
/// #1014 review.
///
/// The edit generation cannot serve as that token: it only moves when the
/// operator EDITS an attestation, so two saves dispatched without such an edit
/// share it, and the earlier save's deferred settlement would then clear or
/// overwrite the marker the later save depends on (leaving its draft pending and
/// a later revocation masked).
///
/// It is minted by the KEEP-ALIVE form notifier
/// ([AiConfigRecoveryState.nextSaveSequence]) rather than counted on this
/// controller: the controller is auto-dispose, so two instances — a closed and a
/// re-opened screen — each started at `0` and minted the SAME token for two
/// different saves.

/// True when [error] is an ambiguous-timeout transport failure (the
/// dispatch may or may not have committed server-side). Shared with the
/// workflow repository's reconciliation (same stable codes).
bool isAmbiguousTimeoutError(ProblemError error) => switch (error.code) {
  'transport.connectionTimeout' ||
  'transport.sendTimeout' ||
  'transport.receiveTimeout' => true,
  _ => false,
};
