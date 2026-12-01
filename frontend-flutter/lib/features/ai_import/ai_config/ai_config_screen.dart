// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:breakdown_api/breakdown_api.dart';
import 'package:built_collection/built_collection.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/problem_error.dart';
import '../../../data/ai_import_handoff_store.dart';
import '../../../design/components/xml_prompt_editor.dart';
import '../../../design/spacing.dart';
import '../../../l10n/app_localizations_provider.dart';
import '../../../l10n/generated/app_localizations.dart';
import '../../../l10n/locale_formatters.dart';
import '../clippy/clippy_trigger.dart';
import '../cost_format.dart';
import '../clippy/karl_kleiderbuegel_overlay.dart';
import '../import_jobs/import_state.dart' show aiProviderWireKey;
import 'ai_config_controller.dart';
import 'ai_config_state.dart';
import '../../../design/components/breakdown_app_bar.dart';

/// The AI-import configuration screen (`flutter-ai-config` task 2.1).
///
/// A `ConsumerStatefulWidget` whose STATE is presentation-only: the two masked
/// key fields' controllers plus the in-flight flag. Every edit is dispatched
/// through [AiConfigController]; all domain branching lives there (AGENTS.md
/// §9). The widgets own the controllers because the sticky action bar must be
/// able to read the typed secrets when it dispatches — they are still never
/// provider state and never persisted (D6).
///
/// Saved-vs-draft discipline (the reported "my Decision Model change was never
/// stored" defect): the form holds DRAFTS, so a save is only real once the
/// primary action runs. The screen therefore keeps that action permanently
/// visible in a bottom action bar (Material 3 persistent primary action for
/// long forms), marks unsaved changes, offers an explicit discard, and guards
/// back-navigation with a Material "discard changes?" dialog instead of
/// silently dropping the draft.
///
/// AUTHZ-GATE exception (D4, documented): no client-side capability
/// pre-gate exists here — the backend's credential-role policy is not a
/// season capability surface. The 403 denial renders the localized
/// "administrator role required" narrative ([aiConfigErrorCopy]); the
/// call itself is denied server-side. This is the ONLY documented
/// exception in the client; uploads/apply remain pre-gated (task 5.1).
class AiConfigScreen extends ConsumerStatefulWidget {
  const AiConfigScreen({super.key});

  @override
  ConsumerState<AiConfigScreen> createState() => _AiConfigScreenState();
}

class _AiConfigScreenState extends ConsumerState<AiConfigScreen> {
  /// Masked replacement secrets (D6): read at dispatch time only.
  final _replacementKeyController = TextEditingController();
  final _decisionKeyController = TextEditingController();
  final _visionKeyController = TextEditingController();
  bool _busy = false;

  @override
  void dispose() {
    _replacementKeyController.dispose();
    _decisionKeyController.dispose();
    _visionKeyController.dispose();
    super.dispose();
  }

  /// Whether the replacement extraction-key field is rendered: the provider
  /// was switched and no credential for the new provider is retained.
  bool _showsReplacementKey(
    AiConfigScreenState state,
    AiImportHandoffState? handoff,
  ) {
    final config = state.config;
    final selectedProviderKey = state.selectedProviderKey;
    if (config == null || selectedProviderKey == null) return false;
    if (selectedProviderKey == config.provider.name) return false;
    return handoff?.credentials.containsKey(selectedProviderKey) != true;
  }

  /// Whether the separate DECISION key field is rendered (issue #723): a
  /// decision provider is picked, same-key reuse does not apply, no decision
  /// credential is remembered, and the stored binding is being replaced.
  bool _showsDecisionKey(
    AiConfigScreenState state,
    AiImportHandoffState? handoff,
  ) {
    final config = state.config;
    final decisionKey = state.selectedDecisionProviderKey;
    if (config == null || decisionKey == null) return false;
    if (decisionKey == state.selectedProviderKey && state.useSameDecisionKey) {
      return false;
    }
    if (handoff?.decisionCredentialFor(decisionKey) != null) return false;
    return config.decisionProvider?.name != decisionKey;
  }

  /// Whether the separate VISION key field is rendered (issue #1014): the slot
  /// names a provider, same-key reuse does not apply, no vision credential is
  /// remembered for it, and the stored binding is not already that provider's.
  bool _showsVisionKey(
    AiConfigScreenState state,
    AiImportHandoffState? handoff,
  ) {
    final visionKey = state.selectedVisionProviderKey;
    if (visionKey == null) return false;
    if (visionKey == state.selectedProviderKey && state.useSameVisionKey) {
      return false;
    }
    if (handoff?.visionCredentialFor(visionKey) != null) return false;
    // A stored binding the SAVE RESOLVER will resend unchanged has nothing for
    // this field to collect — the entered text would be silently ignored. The
    // two must therefore read ONE rule ([storedVisionKeyIsOwnAccount], issue
    // #1014 review): with a stored SHARED key, an extraction-only provider move
    // keeps that key on the vision slot, so no field is offered; while the
    // providers still match, the field stays available so an explicit same-
    // provider split can enter a separate key.
    return !storedVisionKeyIsOwnAccount(
      config: state.config,
      visionProviderKey: visionKey,
      extractionProviderKey: state.selectedProviderKey,
    );
  }

  /// Dispatches the PATCH (edit path). The primary action lives in the sticky
  /// bar, so it is reachable without scrolling to the end of the form — the
  /// missing affordance behind the unsaved Decision Model change.
  Future<void> _save() async {
    setState(() => _busy = true);
    try {
      final controller = ref.read(aiConfigControllerProvider.notifier);
      final state = ref.read(aiConfigControllerProvider);
      final handoff = ref.read(aiImportHandoffProvider).value;
      // The key TEXTS this dispatch submits (issue #1014 review): the form stays
      // editable while the request and its read-back run, so a field the operator
      // refills — or re-points at another provider — meanwhile holds a NEWER
      // secret. Clearing it unconditionally on success would silently throw that
      // away and make the next save ask again.
      final replacementSubmitted = _showsReplacementKey(state, handoff)
          ? _replacementKeyController.text
          : null;
      final decisionSubmitted = _showsDecisionKey(state, handoff)
          ? _decisionKeyController.text
          : null;
      final visionSubmitted = _showsVisionKey(state, handoff)
          ? _visionKeyController.text
          : null;
      final edited = await controller.edit(
        providerKey: state.selectedProviderKey,
        assistantModelId: state.selectedAssistantModelId,
        imageModelId: state.selectedImageModelId,
        costDisplayPreference: state.costDisplayPreference,
        reasoningEffort: state.reasoningEffort,
        // Zero-data-retention attestation (issue #968): always sent as a
        // VALUE, so revoking it is expressible from the app.
        zdrAttested: state.zdrAttested,
        scriptPrompt: state.scriptPrompt,
        schedulePrompt: state.schedulePrompt,
        replacementSecret: _showsReplacementKey(state, handoff)
            ? _replacementKeyController.text
            : null,
        // Decision Model slot (issue #723): always resolved and sent —
        // including the explicit "disabled" pick, which the tri-state PATCH
        // clears.
        decisionProviderKey: state.selectedDecisionProviderKey,
        decisionModelId: state.selectedDecisionModelId,
        useSameDecisionKey: state.useSameDecisionKey,
        decisionReplacementSecret: _showsDecisionKey(state, handoff)
            ? _decisionKeyController.text
            : null,
        // Vision (page-image) slot (issue #1014): the editor's values, so the
        // fallback pick (`null` provider) genuinely clears a stored triple.
        visionProviderKey: state.selectedVisionProviderKey,
        visionModelId: state.selectedVisionModelId,
        useSameVisionKey: state.useSameVisionKey,
        // The extraction statement travels with the ACCOUNT it describes
        // (issue #1014 review): the PATCH resolves the credential, so the two
        // must be captured together, exactly like the page-image pair below.
        zdrAttestedCredential: state.zdrAttestedCredential,
        visionZdrAttested: state.visionZdrAttested,
        // The account that statement was given for, from the SAME built state
        // (issue #1014 review): the save compares the account it resolves against
        // this one, so the two must be captured together — never re-derived after
        // the credential hand-offs.
        visionZdrAttestedCredential: state.visionZdrAttestedCredential,
        visionReplacementSecret: _showsVisionKey(state, handoff)
            ? _visionKeyController.text
            : null,
      );
      // Explicitly consumed: Err renders the code-keyed banner (controller
      // state); Ok refreshes the discovery list. A committed save retires the
      // typed secrets — the hand-off store remembers their references.
      edited.match<void>((_) {}, (_) {
        // A clean editor may be left while the save waits; the controller can then
        // still return `Right`. Reading `ref` from a disposed widget throws, so
        // leave before that (issue #1014 review).
        if (!mounted) return;
        // A field is cleared only while it still describes the account this save
        // submitted: same text AND the same provider. Re-pointing the slot at
        // another provider (even re-entering the identical text) means the
        // credential the save stored belongs to the PREVIOUS one (issue #1014
        // review).
        final now = ref.read(aiConfigControllerProvider);
        if (replacementSubmitted != null &&
            _replacementKeyController.text == replacementSubmitted &&
            now.selectedProviderKey == state.selectedProviderKey) {
          _replacementKeyController.clear();
        }
        if (decisionSubmitted != null &&
            _decisionKeyController.text == decisionSubmitted &&
            now.selectedDecisionProviderKey ==
                state.selectedDecisionProviderKey) {
          _decisionKeyController.clear();
        }
        if (visionSubmitted != null &&
            _visionKeyController.text == visionSubmitted &&
            now.selectedVisionProviderKey == state.selectedVisionProviderKey) {
          _visionKeyController.clear();
        }
      });
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Revoke with confirm (the UI owns the confirm dialog); the command carries
  /// the current version (optimistic lock).
  Future<void> _revoke() async {
    final l10n = l10nOf(context);
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        key: const Key('ai-config-revoke-confirm'),
        title: Text(l10n.aiConfigRevokeTitle),
        content: Text(l10n.aiConfigRevokeBody),
        actions: [
          TextButton(
            key: const Key('ai-config-revoke-cancel'),
            onPressed: () => Navigator.of(dialogContext).pop(false),
            child: Text(l10n.commonCancel),
          ),
          TextButton(
            key: const Key('ai-config-revoke-confirm-yes'),
            onPressed: () => Navigator.of(dialogContext).pop(true),
            child: Text(l10n.aiConfigRevokeButton),
          ),
        ],
      ),
    );
    if (confirmed != true || !mounted) return;
    setState(() => _busy = true);
    try {
      final revoked = await ref
          .read(aiConfigControllerProvider.notifier)
          .revoke();
      // Explicitly consumed: the failure surfaces via the code-keyed
      // banner (controller state); success flips the discovery list.
      revoked.match<void>((_) {}, (_) {});
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Discards the draft and re-seeds the form from the stored view (no
  /// command). Also clears the typed secrets, which are part of the draft.
  void _discardChanges() {
    ref.read(aiConfigControllerProvider.notifier).discardDrafts();
    _replacementKeyController.clear();
    _decisionKeyController.clear();
    _visionKeyController.clear();
  }

  /// The Material "discard changes?" dialog shown when the user leaves the
  /// screen with unsaved edits. Returns true when the draft may be dropped.
  Future<bool> _confirmDiscard() async {
    final l10n = l10nOf(context);
    final discard = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        key: const Key('ai-config-unsaved-dialog'),
        title: Text(l10n.aiConfigUnsavedTitle),
        content: Text(l10n.aiConfigUnsavedBody),
        actions: [
          TextButton(
            key: const Key('ai-config-unsaved-keep-editing'),
            onPressed: () => Navigator.of(dialogContext).pop(false),
            child: Text(l10n.aiConfigUnsavedKeepEditing),
          ),
          TextButton(
            key: const Key('ai-config-unsaved-discard'),
            style: TextButton.styleFrom(
              foregroundColor: Theme.of(context).colorScheme.error,
            ),
            onPressed: () => Navigator.of(dialogContext).pop(true),
            child: Text(l10n.aiConfigUnsavedDiscard),
          ),
        ],
      ),
    );
    return discard ?? false;
  }

  @override
  Widget build(BuildContext context) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    final handoff = ref.watch(aiImportHandoffProvider).value;
    final dirty = state.hasUnsavedChanges;
    final canSave =
        state.selectedAssistantModelId != null &&
        (state.selectedDecisionProviderKey == null ||
            state.selectedDecisionModelId != null);

    // Karl Kleiderbügel flow state (issue #516): first-run (no config) is
    // the classic Clippy trigger; command errors console; otherwise
    // idle. Derived ONLY from this screen's own watched state.
    final clippyState = state.commandError != null
        ? ClippyFlowState.error
        : state.isFirstRun
        ? ClippyFlowState.noConfig
        : ClippyFlowState.idle;

    // The health cards take CANONICAL wire keys only (the route answers a
    // non-canonical key with `422`). Both selections need normalizing for the
    // same reason and are derived once, so the "same provider" comparison below
    // compares like with like: a stored config seeds the DRAFT with the Dart
    // enum name (`opencodeGo`), the dropdown and the catalog use the wire
    // spelling (`opencode-go`).
    final extractionWireKey = state.config == null
        ? null
        : _providerWireKey(state, state.config!.provider);
    final decisionWireKey = state.selectedDecisionProviderKey == null
        ? null
        : _selectionWireKey(state, state.selectedDecisionProviderKey!);

    return PopScope(
      // Leaving with unsaved drafts is the failure mode this screen must not
      // hide: the form holds DRAFTS, so back-navigation without a save is a
      // silent discard of (e.g.) the picked Decision Model. Material's answer
      // for a long form is an explicit "discard changes?" decision, not a
      // dropped draft (this is what made a saved-looking configuration never
      // reach the backend).
      canPop: !dirty,
      onPopInvokedWithResult: (didPop, Object? result) async {
        if (didPop) return;
        final mayLeave = await _confirmDiscard();
        if (!mayLeave || !context.mounted) return;
        _discardChanges();
        Navigator.of(context).pop(result);
      },
      child: Scaffold(
        appBar: BreakdownAppBar(title: l10nOf(context).aiConfigTitle),
        // Material 3 persistent primary action: the save affordance of a long
        // form stays visible instead of scrolling with the content, and it
        // states whether there is anything to save.
        bottomNavigationBar: state.config == null
            ? null
            : _ConfigActionBar(
                dirty: dirty,
                busy: _busy,
                canSave: canSave,
                onSave: _save,
                onDiscard: _discardChanges,
              ),
        body: KarlKleiderbuegelOverlay(
          flowState: clippyState,
          child: ListView(
            key: const Key('ai-config-screen'),
            padding: const EdgeInsets.all(16),
            children: [
              // Admin-facing AI-literacy helper (EU AI Act Art. 4, issue
              // #538): persistent ABOVE the forms in BOTH the first-run and
              // configured states — what the configuration controls, whose
              // data the configured provider processes, and the duty to
              // configure honestly. Catalog copy only (inline-copy gate).
              _LiteracyCard(),
              if (state.unresolved != null)
                _UnresolvedCard(
                  unresolved: state.unresolved!,
                  onRecheck: controller.recheckUnresolved,
                  onCleanup: controller.cleanupUnresolved,
                ),
              if (state.commandError != null)
                _Banner(
                  key: const Key('ai-config-error-banner'),
                  text: aiConfigErrorCopy(l10nOf(context), state.commandError!),
                  onDismiss: controller.dismissCommandError,
                ),
              if (state.discoveryError != null && state.config == null)
                if (isAiImportDisabled(state.discoveryError!))
                  // Feature disabled on this instance (wire code
                  // `ai-import.disabled`, issue #422): NOT a load failure —
                  // retrying cannot fix a server configuration flag. Dedicated
                  // honest state WITHOUT a retry affordance.
                  Card(
                    key: const Key('ai-config-disabled'),
                    color: Theme.of(context).colorScheme.errorContainer,
                    child: Padding(
                      padding: const EdgeInsets.all(AppSpacing.space12),
                      child: Text(
                        aiConfigErrorCopy(
                          l10nOf(context),
                          state.discoveryError!,
                        ),
                      ),
                    ),
                  )
                else if (isAiConfigAuthzDenied(state.discoveryError!))
                  // Scoped credential-role denial (issue #470 wire arms —
                  // surfaced centrally via the Settings entry, issue #643):
                  // a 403 is a DENIAL, not a load failure — the "administrator
                  // role required" narrative ([aiConfigErrorCopy]) WITHOUT a
                  // retry affordance (retrying cannot flip a role).
                  Card(
                    key: const Key('ai-config-discovery-forbidden'),
                    color: Theme.of(context).colorScheme.errorContainer,
                    child: Padding(
                      padding: const EdgeInsets.all(AppSpacing.space12),
                      child: Text(
                        aiConfigErrorCopy(
                          l10nOf(context),
                          state.discoveryError!,
                        ),
                      ),
                    ),
                  )
                else if (isBackendUnreachable(state.discoveryError!))
                  // No answer at all (issue #809): the backend is not
                  // reachable yet — the normal state right after an API
                  // restart or a dev data reset. Dedicated, localized state
                  // with a Retry: a failed read is NOT "no configuration
                  // exists" (and must never read like a permission
                  // problem). Same wording the Settings entry renders, so
                  // the entry and the screen cannot disagree.
                  Card(
                    key: const Key('ai-config-backend-unreachable'),
                    color: Theme.of(context).colorScheme.errorContainer,
                    child: Padding(
                      padding: const EdgeInsets.all(AppSpacing.space12),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            key: const Key(
                              'ai-config-backend-unreachable-title',
                            ),
                            l10nOf(context).aiConfigBackendUnreachableTitle,
                            style: const TextStyle(fontWeight: FontWeight.bold),
                          ),
                          const SizedBox(height: AppSpacing.space4),
                          Text(l10nOf(context).aiConfigBackendUnreachableBody),
                          const SizedBox(height: AppSpacing.space8),
                          OutlinedButton(
                            key: const Key(
                              'ai-config-backend-unreachable-retry',
                            ),
                            onPressed: controller.refresh,
                            child: Text(l10nOf(context).commonRetry),
                          ),
                        ],
                      ),
                    ),
                  )
                else
                  // Failed discovery is NOT "no config exists": rendering the
                  // first-run form here would let the user create a SECOND
                  // credential. The honest state is a retry affordance.
                  Card(
                    key: const Key('ai-config-discovery-error'),
                    color: Theme.of(context).colorScheme.errorContainer,
                    child: Padding(
                      padding: const EdgeInsets.all(AppSpacing.space12),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            l10nOf(context).aiConfigDiscoveryError(
                              state.discoveryError!.code,
                            ),
                          ),
                          const SizedBox(height: 8),
                          OutlinedButton(
                            key: const Key('ai-config-discovery-retry'),
                            onPressed: controller.refresh,
                            child: Text(l10nOf(context).commonRetry),
                          ),
                        ],
                      ),
                    ),
                  )
              else if (state.isFirstRun)
                _FirstRunForm(state: state)
              else ...[
                // Provider health + budget (issue #942 W5). Rendered ABOVE the
                // form and only when a config exists: "is my account usable right
                // now" is the question a user has before editing anything, and
                // the first-run state has nothing configured to measure.
                _ProviderHealthCard(
                  providerKey: extractionWireKey,
                  role: _ProviderHealthRole.extraction,
                ),
                if (decisionWireKey != null &&
                    decisionWireKey != extractionWireKey)
                  _ProviderHealthCard(
                    providerKey: decisionWireKey,
                    role: _ProviderHealthRole.decision,
                  ),
                _ConfiguredForm(
                  state: state,
                  replacementKeyController: _replacementKeyController,
                  decisionKeyController: _decisionKeyController,
                  visionKeyController: _visionKeyController,
                  showReplacementKey: _showsReplacementKey(state, handoff),
                  showDecisionKey: _showsDecisionKey(state, handoff),
                  showVisionKey: _showsVisionKey(state, handoff),
                  busy: _busy,
                  onRevoke: _revoke,
                  onReplacedKeyText: (replaced) => ref
                      .read(aiConfigControllerProvider.notifier)
                      .onExtractionKeyTextChanged(replacedText: replaced),
                  onReplacedVisionKeyText: (replaced) => ref
                      .read(aiConfigControllerProvider.notifier)
                      .onVisionKeyTextChanged(replacedText: replaced),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

// --- Literacy helper ---------------------------------------------------------

/// The persistent AI-literacy helper card (spec `flutter-ai-config` delta
/// "Admin AI-literacy helper text", issue #538): `tertiaryContainer`
/// surface so it reads as explanatory framing, not as a form error.
class _LiteracyCard extends StatelessWidget {
  const _LiteracyCard();

  @override
  Widget build(BuildContext context) => Card(
    key: const Key('ai-config-literacy'),
    color: Theme.of(context).colorScheme.tertiaryContainer,
    child: Padding(
      padding: const EdgeInsets.all(AppSpacing.space12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(
                Icons.psychology_alt_outlined,
                color: Theme.of(context).colorScheme.tertiary,
              ),
              const SizedBox(width: AppSpacing.space8),
              Expanded(
                child: Text(
                  key: const Key('ai-config-literacy-title'),
                  l10nOf(context).aiConfigLiteracyTitle,
                  style: const TextStyle(fontWeight: FontWeight.bold),
                ),
              ),
            ],
          ),
          const SizedBox(height: AppSpacing.space2),
          Text(
            key: const Key('ai-config-literacy-body'),
            l10nOf(context).aiConfigLiteracyBody,
          ),
        ],
      ),
    ),
  );
}

// --- First-run form ----------------------------------------------------------

/// The first-run flow: provider picker → model pickers → masked key →
/// prompts → create. The masked key lives ONLY in this widget's
/// [TextEditingController] (D6 — no provider state, no storage).
class _FirstRunForm extends ConsumerStatefulWidget {
  const _FirstRunForm({required this.state});

  final AiConfigScreenState state;

  @override
  ConsumerState<_FirstRunForm> createState() => _FirstRunFormState();
}

class _FirstRunFormState extends ConsumerState<_FirstRunForm> {
  final _keyController = TextEditingController();
  final _decisionKeyController = TextEditingController();
  final _visionKeyController = TextEditingController();
  bool _busy = false;

  @override
  void dispose() {
    _keyController.dispose();
    _decisionKeyController.dispose();
    _visionKeyController.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    final secret = _keyController.text;
    if (secret.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          key: const Key('ai-config-key-missing'),
          content: Text(l10nOf(context).aiConfigKeyMissing),
        ),
      );
      return;
    }
    setState(() => _busy = true);
    try {
      // The secret is read from the field at submit time and handed to
      // the controller as a parameter — it never enters provider state.
      final created = await ref
          .read(aiConfigControllerProvider.notifier)
          .create(
            secret: secret,
            // The split-billing decision key (issue #723): only read when
            // the separate-key field is rendered; null otherwise.
            decisionSecret: _showsDecisionKeyField
                ? _decisionKeyController.text
                : null,
            // The page-image credential (issue #1014): the vision slot can name
            // a different account for the SAME provider, so it has its own key
            // field — read at submit time only, like every other secret (D6).
            visionSecret: _showsVisionKeyField
                ? _visionKeyController.text
                : null,
          );
      // Explicitly consumed: Err is already surfaced by the screen's
      // code-keyed banner (controller state); Ok is already visible as
      // the configured view — neither branch needs a local reaction.
      created.match<void>((_) {}, (_) {});
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Whether the separate decision API-key field is rendered (issue #723):
  /// a decision provider is picked, the same-key toggle does NOT apply
  /// (different provider, or the toggle is off), and no decision
  /// credential is remembered for that provider.
  bool get _showsDecisionKeyField {
    final state = ref.read(aiConfigControllerProvider);
    final decisionKey = state.selectedDecisionProviderKey;
    if (decisionKey == null) return false;
    if (decisionKey == state.selectedProviderKey && state.useSameDecisionKey) {
      return false;
    }
    final handoff = ref.read(aiImportHandoffProvider).value;
    return handoff?.decisionCredentialFor(decisionKey) == null;
  }

  /// Whether the separate VISION API-key field is rendered (issue #1014): the
  /// slot names a provider, same-key reuse does not apply, and no vision
  /// credential is remembered for that provider.
  bool get _showsVisionKeyField {
    final state = ref.read(aiConfigControllerProvider);
    final visionKey = state.selectedVisionProviderKey;
    if (visionKey == null) return false;
    if (visionKey == state.selectedProviderKey && state.useSameVisionKey) {
      return false;
    }
    final handoff = ref.read(aiImportHandoffProvider).value;
    return handoff?.visionCredentialFor(visionKey) == null;
  }

  /// Non-blocking provenance hint (issue #471): shown only when the prompt
  /// defaults have actually loaded (the fields are prefilled — editable). A
  /// failed defaults fetch degrades to empty fields WITHOUT this hint — no
  /// error card, the user simply types by hand.
  Widget _prefillCaption(AsyncValue<AiImportDefaults>? promptDefaults) {
    if (promptDefaults case AsyncData(:final value)) {
      if (value.script.isNotEmpty && value.schedule.isNotEmpty) {
        return Text(
          l10nOf(context).aiConfigPrefillHint,
          key: const Key('ai-prefill-hint'),
          style: const TextStyle(fontSize: 12),
        );
      }
    }
    return const SizedBox.shrink();
  }

  @override
  Widget build(BuildContext context) {
    final state = ref.watch(aiConfigControllerProvider);
    return Column(
      key: const Key('ai-config-first-run'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          l10nOf(context).aiConfigNotConfigured,
          style: const TextStyle(fontSize: 18, fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 8),
        Text(l10nOf(context).aiConfigFirstRunBody),
        const SizedBox(height: 16),
        // The first-run picker invalidates the key text exactly like the
        // configured form's replacement field (issue #1014 review): typed key
        // material belongs to the provider it was entered for, and `_submit`
        // would otherwise send an OpenAI secret as an OVHcloud credential — the
        // new vision slot can even share it. The picker only calls this when the
        // provider actually CHANGES, so re-selecting the same one keeps the text.
        _ProviderPicker(onKeyInvalidated: _keyController.clear),
        const SizedBox(height: 16),
        const _ZdrAttestationSwitch(),
        const SizedBox(height: 16),
        const _ModelPickers(),
        const SizedBox(height: 16),
        _VisionSection(onKeyInvalidated: _visionKeyController.clear),
        const SizedBox(height: 16),
        _DecisionSection(onKeyInvalidated: _decisionKeyController.clear),
        const SizedBox(height: 16),
        const _CostDisplayPreferenceSelector(),
        const SizedBox(height: 16),
        const _ReasoningEffortSelector(),
        const SizedBox(height: 16),
        _SecretKeyField(
          fieldKey: const Key('ai-api-key-field'),
          controller: _keyController,
          label: l10nOf(context).aiConfigApiKeyLabel,
          // A ZDR attestation describes one provider ACCOUNT, and an unsaved
          // key's identity cannot see the key material (issue #1014 review) —
          // a REPLACED key text therefore resets the drafted attestation.
          onReplacedText: (replaced) => ref
              .read(aiConfigControllerProvider.notifier)
              .onExtractionKeyTextChanged(replacedText: replaced),
        ),
        const SizedBox(height: 16),
        _DecisionKeyField(
          controller: _decisionKeyController,
          visible: _showsDecisionKeyField,
        ),
        const SizedBox(height: 16),
        _VisionKeyField(
          controller: _visionKeyController,
          visible: _showsVisionKeyField,
          onReplacedText: (replaced) => ref
              .read(aiConfigControllerProvider.notifier)
              .onVisionKeyTextChanged(replacedText: replaced),
        ),
        const SizedBox(height: 16),
        _PromptFields(
          scriptKey: 'ai-script-prompt',
          scheduleKey: 'ai-schedule-prompt',
        ),
        const SizedBox(height: 4),
        _prefillCaption(state.promptDefaults),
        const SizedBox(height: 24),
        FilledButton(
          key: const Key('ai-config-create'),
          onPressed: _busy
              ? null
              : (state.selectedProviderKey != null &&
                        state.selectedAssistantModelId != null &&
                        (state.selectedDecisionProviderKey == null ||
                            state.selectedDecisionModelId != null) &&
                        // A picked vision provider without a model is an
                        // INCOMPLETE slot the aggregate refuses: the button must
                        // not offer a save that cannot land (issue #1014).
                        (state.selectedVisionProviderKey == null ||
                            state.selectedVisionModelId != null)
                    ? _submit
                    : null),
          child: Text(l10nOf(context).aiConfigSaveConfiguration),
        ),
      ],
    );
  }
}

/// Provider picker (D7): reads the discovery routes; every degraded state
/// is honest (loading spinner, error retry, empty list copy) — never an
/// empty picker masquerading as "no providers exist".
class _ProviderPicker extends ConsumerWidget {
  const _ProviderPicker({this.onKeyInvalidated});

  /// Called when the pick changes the provider, i.e. when the key text standing
  /// in the replacement field belongs to an account the next save will not submit
  /// (issue #1014 review).
  final VoidCallback? onKeyInvalidated;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    return switch (state.providers) {
      AsyncData(:final value) =>
        value.isEmpty
            ? Text(
                key: const Key('ai-providers-empty'),
                l10nOf(context).aiConfigNoProviders,
              )
            : DropdownButtonFormField<String>(
                key: const Key('ai-provider-picker'),
                initialValue: state.selectedProviderKey,
                // A provider key wider than the field must ellipsize, not
                // overflow the decorator's single-line box (a 360dp phone).
                isExpanded: true,
                decoration: InputDecoration(
                  labelText: l10nOf(context).aiConfigProviderLabel,
                  border: const OutlineInputBorder(),
                ),
                items: [
                  for (final info in value)
                    DropdownMenuItem<String>(
                      value: info.key,
                      child: Text(
                        info.key,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                ],
                onChanged: (key) {
                  if (key == null) return;
                  // The text in the replacement field belongs to the provider it
                  // was typed for (issue #1014 review): carrying it to another
                  // provider would submit that secret under a key it was never
                  // entered for.
                  if (key != state.selectedProviderKey) {
                    onKeyInvalidated?.call();
                  }
                  controller.selectProvider(key);
                },
              ),
      AsyncError(:final error) => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            key: const Key('ai-providers-degraded'),
            error is ProblemError && isAiImportDisabled(error)
                ? aiConfigErrorCopy(l10nOf(context), error)
                : error is ProblemError && error.status == 404
                ? aiConfigErrorCopy(l10nOf(context), error)
                : l10nOf(context).aiConfigProvidersUnavailable,
          ),
          // The disabled state is a server configuration, not a transient
          // failure (issue #422): no retry affordance — retrying cannot
          // flip the backend's feature flag.
          if (!(error is ProblemError && isAiImportDisabled(error)))
            TextButton(
              key: const Key('ai-providers-retry'),
              onPressed: controller.refresh,
              child: Text(l10nOf(context).commonRetry),
            ),
        ],
      ),
      _ => const SizedBox(
        key: Key('ai-providers-loading'),
        height: 24,
        width: 24,
        child: CircularProgressIndicator(strokeWidth: 2),
      ),
    };
  }
}

/// Assistant/image model pickers fed by the selected provider's model
/// route. A 422 (unknown provider) renders the "provider unavailable"
/// copy and the flow cannot proceed (honest degradation).
class _ModelPickers extends ConsumerWidget {
  const _ModelPickers();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    if (state.selectedProviderKey == null) {
      return const SizedBox.shrink();
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        // The ASSISTANT catalog's honest states (loading / degraded).
        // Rendered INDEPENDENTLY of the image picker below (CodeRabbit
        // review, PR #734): an assistant-catalog failure must not hide the
        // image picker — a user editing an existing configuration can
        // still change or clear its image model while the assistant
        // catalog is degraded.
        switch (state.models) {
          AsyncData(:final value) => DropdownButtonFormField<String>(
            key: const Key('ai-assistant-model-picker'),
            initialValue: state.selectedAssistantModelId,
            // Up to THREE lines per menu item since issue #1014 (name + price +
            // the page-image capability marker): the default 48 px item height
            // would overflow the column.
            itemHeight: 96,
            isExpanded: true,
            decoration: InputDecoration(
              labelText: l10nOf(context).aiConfigAssistantModelLabel,
              border: const OutlineInputBorder(),
            ),
            items: [
              if (state.selectedAssistantModelId != null &&
                  !value.any(
                    (model) => model.id == state.selectedAssistantModelId,
                  ))
                DropdownMenuItem<String>(
                  value: state.selectedAssistantModelId,
                  child: Text(state.selectedAssistantModelId!),
                ),
              for (final model in value)
                DropdownMenuItem<String>(
                  value: model.id,
                  child: Column(
                    key: Key('ai-assistant-model-item-${model.id}'),
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(model.displayName ?? model.id),
                      _modelPriceCaption(model, l10nOf(context)),
                      // The page-image capability, as a HINT (issue #1014 /
                      // #1013 `supports_vision`): never a filter and never a
                      // disable — the backend stays the authority on what a pair
                      // may do, and the assistant model is a perfectly valid
                      // choice for text either way. It only matters when the
                      // assistant pair carries the page images (the vision
                      // fallback), which the hint states.
                      if (model.supportsVision != true)
                        Text(
                          l10nOf(context).aiConfigModelNoVisionCaption,
                          key: Key('ai-assistant-model-no-vision-${model.id}'),
                          style: Theme.of(context).textTheme.bodySmall,
                        ),
                    ],
                  ),
                ),
            ],
            // The CLOSED field shows the one-line model name; the two-line
            // column (name + pricing signal) is menu-only (the closed
            // display is height-constrained to the input's inner box).
            selectedItemBuilder: (context) => [
              if (state.selectedAssistantModelId != null &&
                  !value.any(
                    (model) => model.id == state.selectedAssistantModelId,
                  ))
                Text(state.selectedAssistantModelId!),
              for (final model in value) Text(model.displayName ?? model.id),
            ],
            onChanged: (id) {
              if (id != null) controller.selectAssistantModel(id);
            },
          ),
          AsyncError(:final error) => Text(
            key: const Key('ai-models-degraded'),
            error is ProblemError && error.status == 422
                ? l10nOf(context).aiConfigProviderUnavailable
                : l10nOf(context).aiConfigModelCatalogUnavailable,
          ),
          _ => const SizedBox(
            key: Key('ai-models-loading'),
            height: 24,
            width: 24,
            child: CircularProgressIndicator(strokeWidth: 2),
          ),
        },
        const SizedBox(height: 12),
        // The sentence whose absence produced the reported question (issue
        // #1014): the Drehplan import sends PAGE IMAGES to the model picked
        // above, so a text-only assistant fails on the first paid page. Stated
        // in every state — configured, first run, pending provider — because it
        // describes the import path, not the current configuration.
        Text(
          key: const Key('ai-assistant-vision-hint'),
          l10nOf(context).aiConfigAssistantVisionHint,
          style: Theme.of(context).textTheme.bodySmall,
        ),
        const SizedBox(height: 12),
        // The IMAGE-generation catalog (issue #732): its own route and
        // picker — NOT the assistant list — and independent of the
        // assistant catalog's loading/error state.
        _ImageModelPicker(state: state, controller: controller),
      ],
    );
  }
}

/// The image-generation model picker fed by the selected provider's
/// dedicated image-models route (issue #732) — a distinct catalog from the
/// assistant list. An EMPTY catalog (a text-only provider) collapses the
/// picker to just "— none —" with a greyed-out
/// field and a hint — honest degradation, never the LLM list (the pre-#732
/// bug). Same honest loading/degraded states as the assistant picker.
class _ImageModelPicker extends ConsumerWidget {
  const _ImageModelPicker({required this.state, required this.controller});

  final AiConfigScreenState state;
  final AiConfigController controller;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final value = state.imageModels;
    return switch (value) {
      AsyncData(value: final models) => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          DropdownButtonFormField<String?>(
            key: const Key('ai-image-model-picker'),
            initialValue: state.selectedImageModelId,
            // Two-line items (model name + pricing signal, issue #675).
            itemHeight: 72,
            isExpanded: true,
            // Greyed out when the provider offers no image models — but
            // still clearable if a stale configured value lingers (the
            // "— none —" entry stays selectable). A null `onChanged`
            // disables the dropdown (greyed out) — `DropdownButtonFormField`
            // has no separate `enabled` flag.
            onChanged: (models.isNotEmpty || state.selectedImageModelId != null)
                ? (id) => controller.selectImageModel(id)
                : null,
            decoration: InputDecoration(
              labelText: l10nOf(context).aiConfigImageModelLabel,
              border: const OutlineInputBorder(),
            ),
            items: [
              DropdownMenuItem<String?>(
                value: null,
                child: Text(l10nOf(context).aiConfigNoModel),
              ),
              if (state.selectedImageModelId != null &&
                  !models.any(
                    (model) => model.id == state.selectedImageModelId,
                  ))
                DropdownMenuItem<String?>(
                  value: state.selectedImageModelId,
                  child: Text(state.selectedImageModelId!),
                ),
              for (final model in models)
                DropdownMenuItem<String?>(
                  value: model.id,
                  child: Column(
                    key: Key('ai-image-model-item-${model.id}'),
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(model.displayName ?? model.id),
                      _modelPriceCaption(model, l10nOf(context)),
                    ],
                  ),
                ),
            ],
            // Menu-only two-line items — see the assistant picker above.
            selectedItemBuilder: (context) => [
              Text(l10nOf(context).aiConfigNoModel),
              if (state.selectedImageModelId != null &&
                  !models.any(
                    (model) => model.id == state.selectedImageModelId,
                  ))
                Text(state.selectedImageModelId!),
              for (final model in models) Text(model.displayName ?? model.id),
            ],
          ),
          if (models.isEmpty)
            Text(
              key: const Key('ai-image-models-none'),
              l10nOf(context).aiConfigNoImageModels,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          // What this picker is NOT (issue #1014): it configures image
          // GENERATION (#673), and no worker reads `image_model` for the
          // Drehplan import — the label alone read as "the image model", which
          // is the misreading that made the operator ask for a vision slot.
          const SizedBox(height: 4),
          Text(
            key: const Key('ai-image-generation-hint'),
            l10nOf(context).aiConfigImageGenerationHint,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ],
      ),
      AsyncError(:final error) => Text(
        key: const Key('ai-image-models-degraded'),
        error is ProblemError && error.status == 422
            ? l10nOf(context).aiConfigProviderUnavailable
            : l10nOf(context).aiConfigModelCatalogUnavailable,
      ),
      _ => const SizedBox(
        key: Key('ai-image-models-loading'),
        height: 24,
        width: 24,
        child: CircularProgressIndicator(strokeWidth: 2),
      ),
    };
  }
}

/// The pricing signal caption under/next to one model in a picker
/// (issue #675): formatted input/output token rates per 1M tokens (plus
/// the energy rate when the provider offers one), or the localized
/// "Unknown" copy when `pricing == null` — NEVER a fabricated `$0.00`.
/// Image-generation models carry their rates in the IMAGE-specific
/// fields (`imageNanoPerUnit` flat-per-image, `imageOutputNanoPerMillion`
/// per 1M image-output tokens) with zero token rates — the applicable
/// image rate is rendered instead (CodeRabbit review, PR #734), never a
/// misleading `$0 → $0` token caption.
Widget _modelPriceCaption(ModelInfo model, AppLocalizations l10n) {
  final style = TextStyle(fontSize: 12, color: Colors.grey.shade600);
  final pricing = model.pricing;
  if (pricing == null) {
    return Text(
      l10n.commonUnknown,
      key: Key('ai-model-price-unknown-${model.id}'),
      style: style,
    );
  }
  final currency = pricing.currency;
  final imageUnitRate = pricing.imageNanoPerUnit;
  final imageOutputRate = pricing.imageOutputNanoPerMillion;
  final String rate;
  if (imageUnitRate != null) {
    rate = l10n.aiModelImageUnitRate(
      formatNanoCurrency(imageUnitRate, currency),
    );
  } else if (imageOutputRate != null) {
    rate = l10n.aiModelImageOutputRate(
      formatNanoCurrency(imageOutputRate, currency),
    );
  } else {
    rate = l10n.aiModelPriceInOut(
      formatNanoCurrency(pricing.inputNanoPerMillion, currency),
      formatNanoCurrency(pricing.outputNanoPerMillion, currency),
    );
  }
  final energyRate = pricing.energyNanoPerKwh;
  return Text(
    energyRate == null
        ? rate
        : '$rate · ${l10n.aiModelEnergyRate(formatNanoCurrency(energyRate, currency))}',
    key: Key('ai-model-price-${model.id}'),
    style: style,
  );
}

/// The preferred-primary-cost selector (issue #675): `token` vs `energy`.
/// A SegmentedButton — the default (`token`) is preselected on first run
/// and echoes the configured value otherwise; the selection is drafted
/// in the controller and carried by create/PATCH.
class _CostDisplayPreferenceSelector extends ConsumerWidget {
  const _CostDisplayPreferenceSelector();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    final l10n = l10nOf(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(l10n.aiConfigCostDisplayLabel),
        const SizedBox(height: 8),
        SegmentedButton<CostDisplayPreference>(
          key: const Key('ai-cost-display-picker'),
          segments: [
            ButtonSegment(
              value: CostDisplayPreference.token,
              label: Text(
                l10n.aiConfigCostDisplayToken,
                key: const Key('ai-cost-display-token'),
              ),
            ),
            ButtonSegment(
              value: CostDisplayPreference.energy,
              label: Text(
                l10n.aiConfigCostDisplayEnergy,
                key: const Key('ai-cost-display-energy'),
              ),
            ),
          ],
          selected: {state.costDisplayPreference},
          onSelectionChanged: (selection) {
            final preference = selection.first;
            controller.selectCostDisplayPreference(preference);
          },
        ),
      ],
    );
  }
}

/// The zero-data-retention attestation switch (issue #968, ADR-041 `D2`).
///
/// Some EU vision providers carry their ZDR guarantee only as an ACCOUNT-level
/// switch the backend cannot observe (Nebius Token Factory's "ZDR Mode" in the
/// organization settings). The backend therefore keeps the vision egress gate
/// fail-closed for such a provider — a boolean the code cannot verify must
/// never be asserted `true` — and this switch is where the operator attests it
/// instead. Enabling it never unlocks a provider the backend policy table does
/// not declare: the attestation can lift ONLY the retention flag, never the
/// no-training or EU-residency requirement.
///
/// Rendered unconditionally (not only for the providers that need it today):
/// the switch states a fact about the operator's ACCOUNT, which is exactly as
/// true — and exactly as revocable — for a provider that declares ZDR itself.
class _ZdrAttestationSwitch extends ConsumerWidget {
  const _ZdrAttestationSwitch();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    final l10n = l10nOf(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        CheckboxListTile(
          key: const Key('ai-zdr-attested-toggle'),
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          dense: true,
          value: state.zdrAttested,
          onChanged: (checked) => controller.setZdrAttested(checked ?? false),
          title: Text(l10n.aiConfigZdrAttestedLabel),
        ),
        Padding(
          padding: const EdgeInsets.only(left: AppSpacing.space4),
          child: Text(
            key: const Key('ai-zdr-attested-hint'),
            l10n.aiConfigZdrAttestedHint,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ),
      ],
    );
  }
}

/// The optional `reasoning_effort` selector (2026-11-20 investigation).
///
/// Only the levels the SELECTED model declares are offered — plus `auto`, which
/// is always available because "let the system decide" is valid on every pair,
/// including one that declares no parameter at all. The set comes from
/// `ModelInfo.supportedReasoningEfforts`, i.e. from the backend, never from a
/// client-side table (issue #736 doctrine: the server owns the catalogue).
///
/// A pair that declares no level renders the section as a single sentence
/// instead of an empty picker: an empty control would read as a rendering bug,
/// and pretending every model has the parameter would produce a 422 at save
/// time.
///
/// The control is a DROPDOWN, not a segmented button (2026-11-21). Five
/// segments (auto + four levels) do not fit the 328dp content width of a 360dp
/// phone: the segmented control squeezed each label into a per-character
/// column ("Automatisch" rendered 11px wide and 220px tall) and pushed the row
/// to 236px. A dropdown is one 56px row at any width, any locale and any text
/// scale, and it matches the provider/model/image pickers this screen already
/// uses. `value:` (not `FormField.initialValue`) keeps it CONTROLLED: the
/// controller normalises a drafted level back to `auto` when the model changes
/// and an uncontrolled field would keep rendering the stale pick.
///
/// Two distinctions keep the section honest (catalogue-rotation review):
/// * **known vs. unknown** — a model list that is still LOADING or whose fetch
///   FAILED says nothing about the model. Only a loaded catalogue row may claim
///   "this model offers no reasoning effort"; an unknown catalogue renders as
///   unknown and leaves the stored value alone.
/// * **stored vs. declared** — the selector shows the EFFECTIVE choice (the
///   draft, else the stored value). A stored level the pair no longer declares
///   is appended as a disabled, SELECTED segment instead of vanishing, so the
///   picker never renders "nothing selected" and the value the next PATCH sends
///   stays visible. It survives an unrelated edit — the aggregate's
///   `effort_unchanged` rule keeps it — and only an explicit choice changes it.
///
/// Why a value and not a nullable field: the generated client omits `null`
/// fields, so a nullable setting could be set but never reset from the app.
/// `auto` is therefore a real segment (see `ReasoningEffortChoice`).
class _ReasoningEffortSelector extends ConsumerWidget {
  const _ReasoningEffortSelector();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    final l10n = l10nOf(context);
    final capability = controller.reasoningEffortCapability(
      state.selectedAssistantModelId,
    );
    final declared = capability.declared;
    final current = state.reasoningEffort;
    // A level the catalogue does not declare — a rotation that dropped it, or a
    // catalogue the screen could not read yet.
    final undeclared =
        current != ReasoningEffortChoice.auto && !declared.contains(current);
    // `auto` is always choosable; the declared levels follow in enum order, and
    // an undeclared-but-effective level is appended as a non-choosable entry.
    final choices = <ReasoningEffortChoice>[
      ReasoningEffortChoice.auto,
      for (final choice in ReasoningEffortChoice.values)
        if (choice != ReasoningEffortChoice.auto && declared.contains(choice))
          choice,
      if (undeclared) current,
    ];
    // A picker with `auto` alone would say nothing the sentence does not.
    final showPicker = declared.isNotEmpty || undeclared;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        // The picker carries the heading as its floating label; the two
        // text-only states have no field to hold it.
        if (!showPicker) ...[
          Text(l10n.aiConfigReasoningEffortLabel),
          const SizedBox(height: 8),
        ],
        if (!capability.known)
          Text(
            // The model list is loading or failed: no statement about the model
            // is possible, so none is made (a `503` must not read as a product
            // decision).
            l10n.aiConfigReasoningEffortUnknown,
            key: const Key('ai-reasoning-effort-unknown'),
            style: Theme.of(context).textTheme.bodySmall,
          )
        else if (declared.isEmpty && !undeclared) ...[
          Text(
            // The pair declares nothing: state the fact, keep `auto` on the wire.
            l10n.aiConfigReasoningEffortUnavailable,
            key: const Key('ai-reasoning-effort-unavailable'),
          ),
          const SizedBox(height: 2),
          Text(
            l10n.aiConfigReasoningEffortUnavailableHint,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ],
        if (showPicker) ...[
          if (!capability.known) const SizedBox(height: 8),
          InputDecorator(
            decoration: InputDecoration(
              labelText: l10n.aiConfigReasoningEffortLabel,
              border: const OutlineInputBorder(),
              contentPadding: const EdgeInsets.symmetric(horizontal: 12),
            ),
            child: DropdownButtonHideUnderline(
              child: DropdownButton<ReasoningEffortChoice>(
                key: const Key('ai-reasoning-effort-picker'),
                value: current,
                isExpanded: true,
                isDense: true,
                items: [
                  for (final choice in choices)
                    DropdownMenuItem<ReasoningEffortChoice>(
                      value: choice,
                      key: Key('ai-reasoning-effort-${choice.name}'),
                      // `auto` and every declared level are choosable; the
                      // stored level the catalogue does not (or not yet)
                      // declare stays visible as the current, non-choosable
                      // entry rather than being silently corrected.
                      enabled:
                          choice == ReasoningEffortChoice.auto ||
                          declared.contains(choice),
                      child: Text(
                        _reasoningEffortLabel(l10n, choice),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                ],
                onChanged: (choice) {
                  if (choice == null) return;
                  controller.selectReasoningEffort(choice);
                },
              ),
            ),
          ),
        ],
        if (undeclared && capability.known)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              // A stored level on a pair that no longer declares it (catalogue
              // rotation). It survives an unrelated edit, so say so instead of
              // silently resetting it.
              l10n.aiConfigReasoningEffortStored(
                _reasoningEffortLabel(l10n, current),
              ),
              key: const Key('ai-reasoning-effort-stored'),
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
      ],
    );
  }
}

String _reasoningEffortLabel(
  AppLocalizations l10n,
  ReasoningEffortChoice choice,
) => switch (choice) {
  ReasoningEffortChoice.auto => l10n.aiConfigReasoningEffortAuto,
  ReasoningEffortChoice.minimal => l10n.aiConfigReasoningEffortMinimal,
  ReasoningEffortChoice.low => l10n.aiConfigReasoningEffortLow,
  ReasoningEffortChoice.medium => l10n.aiConfigReasoningEffortMedium,
  ReasoningEffortChoice.high => l10n.aiConfigReasoningEffortHigh,
  // `EnumClass` is not a Dart enum: exhaustiveness is by construction above.
  _ => l10n.aiConfigReasoningEffortAuto,
};

/// The optional Decision / Scoring Model section (issue #723): provider
/// picker (the route's decision-capable providers + the explicit "disabled"
/// entry), model picker from that provider's curated catalog, and the
/// "Use same API key as extraction" toggle shown when the decision
/// provider matches the extraction provider.
///
/// The decision-capable set is NOT mirrored client-side (issue #736): every
/// `GET /ai-import/providers` row carries the backend-decided
/// `decisionCapable` flag, so a provider the backend adds or drops is
/// advertised here immediately instead of drifting against a hardcoded
/// allowlist.
class _DecisionSection extends ConsumerWidget {
  const _DecisionSection({this.onKeyInvalidated});

  /// Called when the pick re-points the slot at another provider, i.e. when the
  /// typed decision key belongs to an account this save will not submit (issue
  /// #1014 review).
  final VoidCallback? onKeyInvalidated;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    final l10n = l10nOf(context);
    final decisionKey = state.selectedDecisionProviderKey;
    final sameProvider =
        decisionKey != null && decisionKey == state.selectedProviderKey;
    // The discovered providers (empty while loading / degraded) and the
    // subset the backend reports as decision-capable — the picker's only
    // source for its provider entries. `decisionCapable` is nullable on the
    // wire, so a backend that predates the flag (an old server behind a new
    // client) reads as NOT capable instead of failing the whole provider list
    // (CodeRabbit review).
    final discovered = switch (state.providers) {
      AsyncData(:final value) => value,
      _ => const <AiProviderInfo>[],
    };
    bool isDecisionCapable(AiProviderInfo info) =>
        info.decisionCapable ?? false;
    final capableKeys = {
      for (final info in discovered)
        if (isDecisionCapable(info)) info.key,
    };
    final handoff = ref.watch(aiImportHandoffProvider);
    final rememberedDecision = decisionKey == null
        ? null
        : handoff.value?.decisionCredentialFor(decisionKey);
    return Column(
      key: const Key('ai-decision-section'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          l10n.aiConfigDecisionSectionTitle,
          key: const Key('ai-decision-section-title'),
          style: const TextStyle(fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 4),
        Text(
          l10n.aiConfigDecisionHint,
          style: Theme.of(context).textTheme.bodySmall,
        ),
        const SizedBox(height: 8),
        DropdownButtonFormField<String?>(
          key: const Key('ai-decision-provider-picker'),
          initialValue: decisionKey,
          // The "no decision model" entry is the default selection, so its
          // label sits in the closed field on every first-run phone. Let the
          // field bound it and ellipsize (`— none —` still fits 360dp; the
          // decoration must not depend on that).
          isExpanded: true,
          decoration: InputDecoration(
            labelText: l10n.aiConfigDecisionProviderLabel,
            border: const OutlineInputBorder(),
          ),
          items: [
            DropdownMenuItem<String?>(
              value: null,
              key: const Key('ai-decision-provider-disabled'),
              child: Text(
                l10n.aiConfigDecisionDisabled,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            ...[
              for (final info in discovered)
                if (isDecisionCapable(info))
                  DropdownMenuItem<String?>(
                    value: info.key,
                    key: Key('ai-decision-provider-${info.key}'),
                    child: Text(info.key),
                  ),
            ],
            // A stored decision provider the route no longer reports as
            // decision-capable (a backend capability change, or the
            // provider list still loading) must still render — without this
            // item the Dropdown asserts on the unknown initialValue
            // (CodeRabbit review coverage). Guarded by [capableKeys] so the
            // fallback can never duplicate a rendered entry.
            if (decisionKey != null && !capableKeys.contains(decisionKey))
              DropdownMenuItem<String?>(
                value: decisionKey,
                key: Key('ai-decision-provider-$decisionKey'),
                child: Text(decisionKey),
              ),
          ],
          onChanged: (key) {
            // Same rule as the extraction field: the typed decision key belongs
            // to the provider it was entered for (issue #1014 review).
            if (key != state.selectedDecisionProviderKey) {
              onKeyInvalidated?.call();
            }
            controller.selectDecisionProvider(key);
          },
        ),
        if (decisionKey != null) ...[
          const SizedBox(height: 12),
          _DecisionModelPicker(state: state, controller: controller),
          if (sameProvider)
            CheckboxListTile(
              key: const Key('ai-decision-same-key-toggle'),
              contentPadding: EdgeInsets.zero,
              controlAffinity: ListTileControlAffinity.leading,
              dense: true,
              value: state.useSameDecisionKey,
              onChanged: (checked) =>
                  controller.setUseSameDecisionKey(checked ?? true),
              title: Text(l10n.aiConfigDecisionSameKey),
            ),
          if (!sameProvider && rememberedDecision != null)
            Text(
              key: Key('ai-decision-key-remembered-$decisionKey'),
              l10n.aiConfigDecisionKeyRemembered(decisionKey),
              style: Theme.of(context).textTheme.bodySmall,
            ),
        ],
      ],
    );
  }
}

/// The decision model picker fed by the selected decision provider's
/// model route (issue #723). Same honest degradation as the extraction
/// pickers (loading / "provider unavailable"), which issue #731 fix point 4
/// demands EXPLICITLY: a 422 (unknown provider) on the decision-models route
/// renders the "Provider unavailable" copy, every other failure the generic
/// catalog copy — byte-identical semantics to the assistant and image
/// pickers, so the three catalogs cannot drift apart again.
class _DecisionModelPicker extends ConsumerWidget {
  const _DecisionModelPicker({required this.state, required this.controller});

  final AiConfigScreenState state;
  final AiConfigController controller;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final value = state.decisionModels;
    return switch (value) {
      AsyncData(value: final models) => DropdownButtonFormField<String>(
        key: const Key('ai-decision-model-picker'),
        initialValue: state.selectedDecisionModelId,
        isExpanded: true,
        decoration: InputDecoration(
          labelText: l10nOf(context).aiConfigDecisionModelLabel,
          border: const OutlineInputBorder(),
        ),
        items: [
          if (state.selectedDecisionModelId != null &&
              !models.any((model) => model.id == state.selectedDecisionModelId))
            DropdownMenuItem<String>(
              value: state.selectedDecisionModelId,
              child: Text(state.selectedDecisionModelId!),
            ),
          for (final model in models)
            DropdownMenuItem<String>(
              value: model.id,
              key: Key('ai-decision-model-item-${model.id}'),
              child: Text(model.displayName ?? model.id),
            ),
        ],
        onChanged: (id) {
          if (id != null) controller.selectDecisionModel(id);
        },
      ),
      AsyncError(:final error) => Text(
        key: const Key('ai-decision-models-degraded'),
        // 422 = the provider key is unknown/not decision-capable → the
        // honest "provider unavailable" copy (issue #731 fix point 4); any
        // other failure is a catalog/transport problem. Mirrors the
        // assistant (`ai-models-degraded`) and image
        // (`ai-image-models-degraded`) pickers exactly.
        error is ProblemError && error.status == 422
            ? l10nOf(context).aiConfigProviderUnavailable
            : l10nOf(context).aiConfigModelCatalogUnavailable,
      ),
      _ => const SizedBox(
        key: Key('ai-decision-models-loading'),
        height: 24,
        width: 24,
        child: CircularProgressIndicator(strokeWidth: 2),
      ),
    };
  }
}

/// A masked API-key field that reports whether an edit REPLACED existing text
/// (issue #1014 review).
///
/// The distinction matters for the ZDR attestation: it describes one provider
/// ACCOUNT, but an UNSAVED credential's identity is `<provider>|` — it cannot
/// see the key MATERIAL — so a replaced key text must invalidate a drafted
/// attestation, while entering the key into an EMPTY field is the ordinary
/// "attest, then paste the key" order and must not silently uncheck it.
///
/// Masked and read at dispatch time only — the secret never enters provider
/// state (D6); only the fact that text was replaced leaves this widget.
class _SecretKeyField extends StatefulWidget {
  const _SecretKeyField({
    required this.fieldKey,
    required this.controller,
    required this.label,
    this.onReplacedText,
  });

  /// The key `find.byKey` callers (and the tests) address the TextField by.
  final Key fieldKey;
  final TextEditingController controller;
  final String label;

  /// Called with `true` exactly when the typed text REPLACED a non-empty value
  /// (including clearing it), `false` when it only extended an empty field.
  final ValueChanged<bool>? onReplacedText;

  @override
  State<_SecretKeyField> createState() => _SecretKeyFieldState();
}

class _SecretKeyFieldState extends State<_SecretKeyField> {
  /// The text the previous change left behind: `_previous.isNotEmpty` is what
  /// separates "a key was already standing here" from "typing the first key".
  String _previous = '';

  @override
  void initState() {
    super.initState();
    // A field that REAPPEARS over a buffer that still holds text is not empty
    // (issue #1014 review): the same-key toggle hides this field without
    // clearing the controller, so starting from `''` would report the next edit
    // as a FIRST entry and let a replaced key inherit the earlier statement.
    _previous = widget.controller.text;
  }

  @override
  Widget build(BuildContext context) {
    // A field the PICKER emptied is a field with nothing standing in it — and
    // the picker empties it PROGRAMMATICALLY (`onKeyInvalidated`), which never
    // reaches [TextField.onChanged], so `_previous` used to keep the previous
    // provider's key text (issue #1014 review, finding 4741075131).
    //
    // The damage was the ordinary order: pick another provider, attest, then
    // paste the key. The paste was reported as a REPLACEMENT of a value nobody
    // had typed, which fail-closed the attestation the operator had just given.
    // Syncing here — on every rebuild, which is exactly what a picker click
    // causes — makes "empty" mean empty again.
    if (widget.controller.text.isEmpty) _previous = '';
    return _textField(context);
  }

  Widget _textField(BuildContext context) => TextField(
    key: widget.fieldKey,
    controller: widget.controller,
    obscureText: true,
    autocorrect: false,
    enableSuggestions: false,
    autofillHints: const <String>[],
    onChanged: (value) {
      final replaced = _previous.isNotEmpty;
      _previous = value;
      widget.onReplacedText?.call(replaced);
    },
    decoration: InputDecoration(
      labelText: widget.label,
      border: const OutlineInputBorder(),
    ),
  );
}

/// The masked separate decision API-key field (issue #723). Rendered only
/// when the decision credential cannot be reused (different provider, or
/// the same-key toggle is off) and none is remembered — the secret is a
/// submit-time parameter only (D6).
class _DecisionKeyField extends StatelessWidget {
  const _DecisionKeyField({required this.controller, required this.visible});

  final TextEditingController controller;
  final bool visible;

  @override
  Widget build(BuildContext context) {
    if (!visible) return const SizedBox.shrink();
    return TextField(
      key: const Key('ai-decision-api-key-field'),
      controller: controller,
      obscureText: true,
      autocorrect: false,
      enableSuggestions: false,
      autofillHints: const <String>[],
      decoration: InputDecoration(
        labelText: l10nOf(context).aiConfigDecisionApiKeyLabel,
        border: const OutlineInputBorder(),
      ),
    );
  }
}

/// The separate VISION API-key field (issue #1014). Rendered only when the
/// vision slot names a provider OTHER than the extraction one (a same-provider
/// slot reuses the extraction key), no vision credential is remembered for it,
/// and the stored binding is not already that provider's.
///
/// Masked and read at dispatch time only — the secret is a submit-time
/// parameter and never enters provider state (D6).
class _VisionKeyField extends StatelessWidget {
  const _VisionKeyField({
    required this.controller,
    required this.visible,
    required this.onReplacedText,
  });

  final TextEditingController controller;
  final bool visible;

  /// Reported when a key text is REPLACED, so the controller can reset a
  /// drafted attestation that no longer describes the account the field is
  /// entering (issue #1014 review). Entering the first key is not a
  /// replacement: the attestation is then about the key still to come.
  final ValueChanged<bool> onReplacedText;

  @override
  Widget build(BuildContext context) {
    if (!visible) return const SizedBox.shrink();
    return _SecretKeyField(
      fieldKey: const Key('ai-vision-api-key-field'),
      controller: controller,
      label: l10nOf(context).aiConfigVisionApiKeyLabel,
      onReplacedText: onReplacedText,
    );
  }
}

/// The optional VISION (page-image) slot (issue #1014) — the fourth
/// configuration slot, and the one whose absence made this screen invite the
/// question it could not answer.
///
/// **What it configures.** A Drehplan (schedule PDF) import renders each page as
/// an image and sends it to a model. Without this slot that model is the
/// assistant, so a text-only assistant fails on the first paid page and a
/// vision-capable one is billed at image rates for the 100+ text chunks of a
/// Drehbuch.
///
/// **The fallback is a rendered state, not an absence.** The provider picker's
/// first entry is "— wie Assistent —" (`null`), which is the contract that keeps
/// a configuration written before the slot existed behaving exactly as it did.
/// Picking it CLEARS the triple (the tri-state PATCH sends the JSON nulls the
/// backend reads as "clear") and renders the consequence instead of hiding it.
///
/// **Honest degradation throughout**, mirroring the other catalogs: the model
/// picker is fed by the dedicated vision route only (never the assistant list
/// — the #732 bug class), an empty catalog collapses to a hint, and a pending or
/// failed catalog read renders its own state instead of an empty picker.
///
/// **The server stays the authority.** A provider that may not carry page images
/// is refused at save time (`422 ai-config.vision-provider-unsupported`), and its
/// localized narrative renders from the problem `code` — the section is never
/// hidden and never pre-gated on a client-side copy of the egress policy.
class _VisionSection extends ConsumerWidget {
  const _VisionSection({this.onKeyInvalidated});

  /// See [_DecisionSection.onKeyInvalidated] — the page-image twin.
  final VoidCallback? onKeyInvalidated;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    final l10n = l10nOf(context);
    final extractionKey = state.selectedProviderKey;
    // No extraction provider picked yet: the slot's fallback and its same-key
    // toggle both reference that pair, so the section has nothing to say.
    if (extractionKey == null) return const SizedBox.shrink();
    final visionKey = state.selectedVisionProviderKey;
    final sameProvider = visionKey != null && visionKey == extractionKey;
    final discovered = switch (state.providers) {
      AsyncData(:final value) => value,
      _ => const <AiProviderInfo>[],
    };
    final handoff = ref.watch(aiImportHandoffProvider);
    final remembered = visionKey == null
        ? null
        : handoff.value?.visionCredentialFor(visionKey);
    return Column(
      key: const Key('ai-vision-section'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          l10n.aiConfigVisionSectionTitle,
          key: const Key('ai-vision-section-title'),
          style: const TextStyle(fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 4),
        Text(
          l10n.aiConfigVisionHint,
          style: Theme.of(context).textTheme.bodySmall,
        ),
        const SizedBox(height: 8),
        DropdownButtonFormField<String?>(
          key: const Key('ai-vision-provider-picker'),
          initialValue: visionKey,
          isExpanded: true,
          decoration: InputDecoration(
            labelText: l10n.aiConfigVisionProviderLabel,
            border: const OutlineInputBorder(),
          ),
          items: [
            DropdownMenuItem<String?>(
              value: null,
              key: const Key('ai-vision-provider-fallback'),
              child: Text(
                l10n.aiConfigVisionUseAssistant,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            for (final info in discovered)
              DropdownMenuItem<String?>(
                value: info.key,
                key: Key('ai-vision-provider-${info.key}'),
                child: Text(info.key),
              ),
            // A stored vision provider the route no longer reports must still
            // render, or the Dropdown asserts on the unknown initial value;
            // guarded so the fallback entry can never duplicate it.
            if (visionKey != null &&
                !discovered.any((info) => info.key == visionKey))
              DropdownMenuItem<String?>(
                value: visionKey,
                key: Key('ai-vision-provider-$visionKey'),
                child: Text(visionKey),
              ),
          ],
          onChanged: (key) {
            // Same rule for the page-image key: an OVHcloud secret must never be
            // submitted for an OpenAI slot (issue #1014 review).
            if (key != state.selectedVisionProviderKey) {
              onKeyInvalidated?.call();
            }
            controller.selectVisionProvider(key);
          },
        ),
        if (visionKey == null)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              key: const Key('ai-vision-missing-hint'),
              l10n.aiConfigVisionMissingHint,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        if (visionKey != null) ...[
          const SizedBox(height: 12),
          _VisionModelPicker(state: state, controller: controller),
          if (sameProvider)
            CheckboxListTile(
              key: const Key('ai-vision-same-key-toggle'),
              contentPadding: EdgeInsets.zero,
              controlAffinity: ListTileControlAffinity.leading,
              dense: true,
              value: state.useSameVisionKey,
              onChanged: (checked) =>
                  controller.setUseSameVisionKey(checked ?? true),
              title: Text(l10n.aiConfigVisionSameKey),
            ),
          if (!sameProvider && remembered != null)
            Text(
              key: Key('ai-vision-key-remembered-$visionKey'),
              l10n.aiConfigVisionKeyRemembered(visionKey),
              style: Theme.of(context).textTheme.bodySmall,
            ),
          const SizedBox(height: 4),
          // The attestation describes the VISION provider's account, which is a
          // different account as soon as the providers differ — hence its own
          // switch rather than a reuse of the extraction one. It is rendered
          // whenever the slot names a provider: the backend decides which
          // providers actually need it, and replicating that policy table here
          // would be the client-side approximation AGENTS.md §1 forbids.
          CheckboxListTile(
            key: const Key('ai-vision-zdr-attested-toggle'),
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
            dense: true,
            value: state.visionZdrAttested,
            onChanged: (checked) =>
                controller.setVisionZdrAttested(checked ?? false),
            title: Text(l10n.aiConfigVisionZdrAttestedLabel),
          ),
          Padding(
            padding: const EdgeInsets.only(left: AppSpacing.space4),
            child: Text(
              key: const Key('ai-vision-zdr-attested-hint'),
              l10n.aiConfigVisionZdrAttestedHint,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        ],
      ],
    );
  }
}

/// The vision model picker fed by the selected vision provider's
/// `GET /ai-import/providers/{key}/vision-models` route (issue #1014).
///
/// Deliberately NOT the assistant list: a provider that cannot verify a vision
/// catalogue serves an EMPTY list, and offering the text models instead is
/// exactly the #732 bug class (a picker whose catalog cannot do the job the
/// slot exists for). The empty catalogue therefore collapses to an honest hint.
///
/// There is no "— keine —" model entry: a picked vision provider without a model
/// is an INCOMPLETE slot (the aggregate answers `ai-config.vision-incomplete`),
/// not an "off" state — the off state is the provider fallback above.
class _VisionModelPicker extends ConsumerWidget {
  const _VisionModelPicker({required this.state, required this.controller});

  final AiConfigScreenState state;
  final AiConfigController controller;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l10n = l10nOf(context);
    final value = state.visionModels;
    return switch (value) {
      AsyncData(value: final models) => _buildPicker(context, models, l10n),
      AsyncError(:final error) => Text(
        key: const Key('ai-vision-models-degraded'),
        error is ProblemError && error.status == 422
            ? l10n.aiConfigProviderUnavailable
            : l10n.aiConfigModelCatalogUnavailable,
      ),
      _ => const SizedBox(
        key: Key('ai-vision-models-loading'),
        height: 24,
        width: 24,
        child: CircularProgressIndicator(strokeWidth: 2),
      ),
    };
  }

  Widget _buildPicker(
    BuildContext context,
    List<ModelInfo> models,
    AppLocalizations l10n,
  ) {
    final selected = state.selectedVisionModelId;
    // A stored model the route no longer lists (a catalogue rotation) still
    // renders — vanishing would show "nothing selected" for a value the next
    // PATCH sends.
    final stale = selected != null && !models.any((m) => m.id == selected);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        DropdownButtonFormField<String>(
          key: const Key('ai-vision-model-picker'),
          initialValue: selected,
          // Two-line items (model name + pricing signal, issue #675).
          itemHeight: 72,
          isExpanded: true,
          // Disabled while the provider offers no vision model — the honest
          // "this provider cannot serve page images" state, not an empty list
          // that looks like a loading bug.
          onChanged: models.isEmpty
              ? null
              : (id) => controller.selectVisionModel(id),
          decoration: InputDecoration(
            labelText: l10n.aiConfigVisionModelLabel,
            border: const OutlineInputBorder(),
          ),
          hint: Text(l10n.aiConfigNoModel),
          items: [
            if (stale)
              DropdownMenuItem<String>(value: selected, child: Text(selected)),
            for (final model in models)
              DropdownMenuItem<String>(
                value: model.id,
                child: Column(
                  key: Key('ai-vision-model-item-${model.id}'),
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(model.displayName ?? model.id),
                    _modelPriceCaption(model, l10n),
                  ],
                ),
              ),
          ],
          // The CLOSED field shows the one-line name; the two-line column is
          // menu-only (the closed display is height-constrained).
          selectedItemBuilder: (context) => [
            if (stale) Text(selected),
            for (final model in models) Text(model.displayName ?? model.id),
          ],
        ),
        if (models.isEmpty)
          Text(
            key: const Key('ai-vision-models-none'),
            l10n.aiConfigNoVisionModels,
            style: Theme.of(context).textTheme.bodySmall,
          ),
      ],
    );
  }
}

/// Per-document-kind prompt drafts (script/schedule), backed by the
/// controller's draft store. The editor source text is the same value sent
/// to create/update — syntax spans are presentation-only.
///
/// Each field also reports whether the SERVER has a stored override for that
/// kind, because a stored prompt does NOT follow the deployment default (the
/// observed failure mode was a config silently ignoring a hardened default).
/// The reset writes the current deployment text from
/// `GET /v1/ai-import/defaults` into the draft; saving it stores that text
/// explicitly. Clearing the field instead removes the override entirely, and
/// the server then falls back to its default on every run.
class _PromptFields extends ConsumerWidget {
  const _PromptFields({required this.scriptKey, required this.scheduleKey});

  final String scriptKey;
  final String scheduleKey;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiConfigControllerProvider);
    final controller = ref.read(aiConfigControllerProvider.notifier);
    // `null` = a server that predates the field: no indication is claimed
    // rather than asserting "no override" from missing information.
    final stored = state.config?.storedPromptKinds;
    final scriptDefault = state.promptDefaultFor(DocumentKind.script);
    final scheduleDefault = state.promptDefaultFor(DocumentKind.schedule);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        XmlPromptEditor(
          key: Key(scriptKey),
          text: state.scriptPrompt,
          label: l10nOf(context).aiConfigScriptPromptLabel,
          onChanged: controller.setScriptPrompt,
        ),
        _PromptOverrideRow(
          kind: DocumentKind.script,
          storedKinds: stored,
          hasDefault: scriptDefault != null,
          onReset: () => controller.setScriptPrompt(scriptDefault ?? ''),
        ),
        const SizedBox(height: AppSpacing.space12),
        XmlPromptEditor(
          key: Key(scheduleKey),
          text: state.schedulePrompt,
          label: l10nOf(context).aiConfigSchedulePromptLabel,
          onChanged: controller.setSchedulePrompt,
        ),
        _PromptOverrideRow(
          kind: DocumentKind.schedule,
          storedKinds: stored,
          hasDefault: scheduleDefault != null,
          onReset: () => controller.setSchedulePrompt(scheduleDefault ?? ''),
        ),
      ],
    );
  }
}

/// The stored-override indication + reset for one prompt kind.
class _PromptOverrideRow extends StatelessWidget {
  const _PromptOverrideRow({
    required this.kind,
    required this.storedKinds,
    required this.hasDefault,
    required this.onReset,
  });

  final DocumentKind kind;

  /// The server's stored-override kinds, or null when the server does not
  /// report them (an older binary).
  final BuiltList<DocumentKind>? storedKinds;
  final bool hasDefault;
  final VoidCallback onReset;

  @override
  Widget build(BuildContext context) {
    if (storedKinds == null) return const SizedBox.shrink();
    final l10n = l10nOf(context);
    if (!storedKinds!.contains(kind)) {
      // No override: the deployment default is what every run uses.
      return Text(
        key: Key('ai-prompt-default-in-effect-${kind.name}'),
        l10n.aiConfigDefaultPromptNote,
        style: Theme.of(context).textTheme.bodySmall,
      );
    }
    return Row(
      children: [
        Expanded(
          child: Text(
            key: Key('ai-prompt-stored-note-${kind.name}'),
            l10n.aiConfigStoredPromptNote,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ),
        TextButton(
          // Without the fetched default there is nothing honest to reset TO,
          // so the action is disabled rather than writing an empty prompt.
          key: Key('ai-prompt-reset-${kind.name}'),
          onPressed: hasDefault ? onReset : null,
          child: Text(l10n.aiConfigResetPrompt),
        ),
      ],
    );
  }
}

// --- Configured form ---------------------------------------------------------

/// The configured state: summary, provider replacement picker, model editing,
/// prompt edit (version echo carried by the controller), and revoke-with-confirm.
///
/// The primary save action does NOT live here: it sits in the screen's sticky
/// [_ConfigActionBar] so it is reachable without scrolling (the unsaved Decision
/// Model change this screen used to lose). This widget therefore only renders
/// the fields and forwards the typed secrets through the shared controllers.
class _ConfiguredForm extends StatelessWidget {
  const _ConfiguredForm({
    required this.state,
    required this.replacementKeyController,
    required this.decisionKeyController,
    required this.visionKeyController,
    required this.showReplacementKey,
    required this.showDecisionKey,
    required this.showVisionKey,
    required this.busy,
    required this.onRevoke,
    required this.onReplacedKeyText,
    required this.onReplacedVisionKeyText,
  });

  final AiConfigScreenState state;
  final TextEditingController replacementKeyController;
  final TextEditingController decisionKeyController;
  final TextEditingController visionKeyController;
  final bool showReplacementKey;
  final bool showDecisionKey;
  final bool showVisionKey;
  final bool busy;
  final VoidCallback onRevoke;

  /// Reported when a typed key REPLACED existing text, i.e. when it could
  /// change the provider ACCOUNT a drafted ZDR attestation describes (issue
  /// #1014 review). An unsaved key's credential identity (`<provider>|`) cannot
  /// see the key material, so the controller resets the draft rather than
  /// submitting it for a different account.
  final ValueChanged<bool> onReplacedKeyText;
  final ValueChanged<bool> onReplacedVisionKeyText;

  @override
  Widget build(BuildContext context) {
    final config = state.config!;
    return Column(
      key: const Key('ai-config-configured'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          l10nOf(context).aiConfigActiveTitle,
          style: const TextStyle(fontSize: 18, fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 8),
        ListTile(
          key: const Key('ai-config-active-summary'),
          leading: const Icon(Icons.psychology_alt_outlined),
          title: Text(config.assistantModel),
          subtitle: Text(
            '${l10nOf(context).aiConfigProviderPrefix(config.provider.name)}'
            // "Bildgenerierung", never "Bild": the generation picker has nothing
            // to do with the Drehplan import (issue #1014), and the old suffix
            // read as if it were the page-image model.
            '${config.imageModel == null ? '' : l10nOf(context).aiConfigImageSuffix(config.imageModel!)}'
            // The page-image pair, when it is NOT the assistant fallback — the
            // one fact the summary used to omit entirely.
            '${config.visionModel == null ? '' : l10nOf(context).aiConfigVisionSuffix(config.visionModel!)}'
            '${config.visionProvider == null || config.visionProvider == config.provider ? '' : ' (${config.visionProvider!.name})'}',
          ),
        ),
        const SizedBox(height: AppSpacing.space8),
        _ProviderPicker(onKeyInvalidated: replacementKeyController.clear),
        if (showReplacementKey) ...[
          const SizedBox(height: AppSpacing.space12),
          _SecretKeyField(
            fieldKey: const Key('ai-config-replacement-api-key-field'),
            controller: replacementKeyController,
            label: l10nOf(context).aiConfigApiKeyLabel,
            onReplacedText: onReplacedKeyText,
          ),
        ],
        const SizedBox(height: AppSpacing.space12),
        const _ZdrAttestationSwitch(),
        const SizedBox(height: AppSpacing.space8),
        const _ModelPickers(),
        const SizedBox(height: AppSpacing.space8),
        _VisionSection(onKeyInvalidated: visionKeyController.clear),
        const SizedBox(height: AppSpacing.space8),
        _VisionKeyField(
          controller: visionKeyController,
          visible: showVisionKey,
          onReplacedText: onReplacedVisionKeyText,
        ),
        const SizedBox(height: AppSpacing.space8),
        _DecisionSection(onKeyInvalidated: decisionKeyController.clear),
        const SizedBox(height: AppSpacing.space8),
        _DecisionKeyField(
          controller: decisionKeyController,
          visible: showDecisionKey,
        ),
        const SizedBox(height: AppSpacing.space8),
        const _CostDisplayPreferenceSelector(),
        const SizedBox(height: AppSpacing.space8),
        const _ReasoningEffortSelector(),
        const SizedBox(height: AppSpacing.space8),
        const _PromptFields(
          scriptKey: 'ai-edit-script-prompt',
          scheduleKey: 'ai-edit-schedule-prompt',
        ),
        const SizedBox(height: AppSpacing.space12),
        OutlinedButton(
          key: const Key('ai-config-revoke'),
          style: OutlinedButton.styleFrom(
            foregroundColor: Theme.of(context).colorScheme.error,
          ),
          onPressed: busy ? null : onRevoke,
          child: Text(l10nOf(context).aiConfigRevokeButton),
        ),
      ],
    );
  }
}

// --- Sticky action bar -------------------------------------------------------

/// The configured state's Material 3 persistent primary action.
///
/// It exists because the save affordance used to live at the very end of a
/// long, scrolling form: a Decision Model picked in the middle of that form was
/// never persisted whenever the user left without scrolling to (and pressing)
/// the button — the app then looked configured while the aggregate had no such
/// state. A persistent action bar is Material's pattern for exactly this case:
/// the primary action stays reachable, and its neighbourhood states whether
/// there is anything to save ([dirty]) so forgetting the save is visible.
///
/// The primary action stays ENABLED while the form is unchanged: the enable
/// rule mirrors the create form's ("a complete selection may be submitted"),
/// and disabling it on an unchanged form would make the disabled state the
/// single signal for two different conditions — an incomplete selection and
/// "nothing edited" — which is what the explicit [dirty] indicator is for.
class _ConfigActionBar extends StatelessWidget {
  const _ConfigActionBar({
    required this.dirty,
    required this.busy,
    required this.canSave,
    required this.onSave,
    required this.onDiscard,
  });

  final bool dirty;
  final bool busy;
  final bool canSave;
  final VoidCallback onSave;
  final VoidCallback onDiscard;

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    final theme = Theme.of(context);
    return Material(
      key: const Key('ai-config-action-bar'),
      color: theme.colorScheme.surfaceContainer,
      child: SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.symmetric(
            horizontal: AppSpacing.space16,
            vertical: AppSpacing.space8,
          ),
          // A `Row` does not constrain its non-flexible children, so the two
          // action labels could neither shrink nor wrap: at a large text scale
          // on a narrow screen they ran past the bar and pushed the primary
          // action off-screen. A `Wrap` bounds every child by the bar width, so
          // a long label wraps INSIDE its button and the actions flow onto a
          // second line instead — the save action stays reachable at any text
          // scale (CodeRabbit review, PR #807).
          child: Wrap(
            // Dirty: indicator left, actions right on one run (and space-free
            // wrapping when the width is tight). Clean: the single primary
            // action keeps its trailing position.
            alignment: dirty ? WrapAlignment.spaceBetween : WrapAlignment.end,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: AppSpacing.space8,
            runSpacing: AppSpacing.space4,
            children: [
              if (dirty)
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      Icons.edit_note,
                      key: const Key('ai-config-unsaved-indicator'),
                      size: 20,
                      color: theme.colorScheme.primary,
                    ),
                    const SizedBox(width: AppSpacing.space4),
                    // Flexible: the label wraps inside the remaining width
                    // instead of overflowing the indicator's own row.
                    Flexible(
                      child: Text(
                        l10n.aiConfigUnsavedChanges,
                        key: const Key('ai-config-unsaved-label'),
                        style: theme.textTheme.labelMedium?.copyWith(
                          color: theme.colorScheme.onSurfaceVariant,
                        ),
                      ),
                    ),
                  ],
                ),
              if (dirty)
                TextButton(
                  key: const Key('ai-config-discard-changes'),
                  onPressed: busy ? null : onDiscard,
                  child: Text(l10n.aiConfigDiscardChanges),
                ),
              FilledButton(
                key: const Key('ai-config-edit-save'),
                onPressed: busy || !canSave ? null : onSave,
                child: Text(l10n.aiConfigSaveChanges),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

// --- Shared pieces -----------------------------------------------------------

/// The "configuration state unknown — verify" card (design §2.1 step 7):
/// both actions offered; the credential is never destroyed implicitly.
class _UnresolvedCard extends StatelessWidget {
  const _UnresolvedCard({
    required this.unresolved,
    required this.onRecheck,
    required this.onCleanup,
  });

  final AiConfigUnresolved unresolved;
  final Future<void> Function() onRecheck;
  final Future<void> Function() onCleanup;

  @override
  Widget build(BuildContext context) => Card(
    key: const Key('ai-config-unresolved'),
    color: Theme.of(context).colorScheme.errorContainer,
    child: Padding(
      padding: const EdgeInsets.all(AppSpacing.space12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l10nOf(context).aiConfigUnresolvedTitle,
            style: const TextStyle(fontWeight: FontWeight.bold),
          ),
          const SizedBox(height: 4),
          Text(l10nOf(context).aiConfigUnresolvedBody),
          const SizedBox(height: 8),
          Row(
            children: [
              FilledButton(
                key: const Key('ai-config-unresolved-recheck'),
                onPressed: onRecheck,
                child: Text(l10nOf(context).aiConfigRecheck),
              ),
              const SizedBox(width: 8),
              OutlinedButton(
                key: const Key('ai-config-unresolved-cleanup'),
                onPressed: onCleanup,
                child: Text(l10nOf(context).aiConfigCleanup),
              ),
            ],
          ),
        ],
      ),
    ),
  );
}

class _Banner extends StatelessWidget {
  const _Banner({super.key, required this.text, this.onDismiss});

  final String text;
  final VoidCallback? onDismiss;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return ColoredBox(
      color: scheme.errorContainer,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        child: Row(
          children: [
            Expanded(
              child: Text(
                text,
                style: TextStyle(color: scheme.onErrorContainer),
              ),
            ),
            if (onDismiss != null)
              GestureDetector(
                onTap: onDismiss,
                child: Icon(Icons.close, color: scheme.onErrorContainer),
              ),
          ],
        ),
      ),
    );
  }
}

// --- Provider health + budget (issue #942 W5) -------------------------------

/// Which configured provider a [_ProviderHealthCard] describes.
enum _ProviderHealthRole { extraction, decision }

/// The canonical wire key of [provider] (`/ai-import/providers` `key` field).
///
/// The resolved catalog is the authority (it is what the backend serves), and
/// [`aiProviderWireKey`] is the client's single enum→wire mapping for the
/// pre-catalog window — the health route takes the KEY, never the Dart constant
/// name (`opencodeGo` vs `opencode-go`, which the route answers with a `422`).
///
/// Deliberately NOT `state.selectedProviderKey`: that holds the DRAFT selection,
/// which may belong to a different provider than [provider] and may not be
/// resolvable to a wire key at all. A wrong key is worse than a slow one — it
/// renders "status unreadable" for a provider that is fine.
String _providerWireKey(AiConfigScreenState state, LlmProvider provider) {
  final rows = state.providers.value;
  if (rows != null) {
    for (final row in rows) {
      if (row.provider == provider) return row.key;
    }
  }
  return aiProviderWireKey(provider);
}

/// The canonical wire key of a SELECTION value.
///
/// A selection is one of two vocabularies: a catalog key (a dropdown pick, and
/// `AiProviderInfo.key` is already the wire spelling) or the stored config's Dart
/// enum name, which is what the controller seeds the draft with
/// (`config?.decisionProvider?.name`). `opencodeGo` is not a wire key, so a card
/// fed the raw selection would ask the route about a provider that does not exist
/// and render it as unreadable — even with the same provider's card right above
/// it holding the correct key.
///
/// An unknown string is passed through unchanged: inventing a mapping for a
/// provider the client does not know would be worse than letting the server
/// answer its own `422`.
String _selectionWireKey(AiConfigScreenState state, String selection) {
  final rows = state.providers.value;
  if (rows != null && rows.any((row) => row.key == selection)) {
    return selection;
  }
  for (final provider in LlmProvider.values) {
    if (provider.name == selection) return aiProviderWireKey(provider);
  }
  return selection;
}

/// Provider health + remaining budget (issue #942 W5).
///
/// Deliberately NOT a variant of the backend-reachability card: an unreachable or
/// unpaid **provider** must never render as "Backend noch nicht erreichbar"
/// (issue #809/#942 F5). The two facts live on two providers and two cards.
///
/// The rendered states are kept distinct on purpose (spec
/// `flutter-ai-import-provider-health`): checking / usable (+ budget, budget
/// unknown, no limit) / not usable (rejected key or exhausted quota) / unknown
/// (no probe available) / unconfigured (no key held) / forbidden. `unknown` is
/// never rendered as a denial (#816): it states what the client knows.
///
/// Retry is for a FAILED READ only (`docs/design/screens/ai-config.md`): a
/// denial cannot be flipped by retrying, and a read that ANSWERED `unknown` has
/// nothing new to fetch — the state is the server's answer, not a transport
/// problem of this screen.
class _ProviderHealthCard extends ConsumerWidget {
  const _ProviderHealthCard({required this.providerKey, required this.role});

  /// The provider's wire key ([_providerWireKey] — catalog-resolved when it is
  /// available, the canonical enum→wire mapping otherwise; never the Dart enum
  /// name, which the route answers with a `422`). `null` only for a caller that
  /// has no key to ask about (the extraction key is never null, the decision key
  /// is until the draft or the config names one).
  final String? providerKey;
  final _ProviderHealthRole role;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final key = providerKey;
    if (key == null) return const SizedBox.shrink();
    final l10n = l10nOf(context);
    final health = ref.watch(aiProviderHealthProvider(key));
    final roleLabel = switch (role) {
      _ProviderHealthRole.extraction =>
        l10n.aiConfigProviderHealthRoleExtraction,
      _ProviderHealthRole.decision => l10n.aiConfigProviderHealthRoleDecision,
    };

    var showRetry = false;
    var denied = false;
    final Widget body;
    switch (health) {
      case AsyncData(:final value):
        body = value.match((error) {
          if (error.code == kAiConfigCapabilityDeniedCode) {
            denied = true;
            return Text(
              l10n.aiConfigProviderHealthForbidden,
              key: const Key('ai-config-provider-health-forbidden'),
            );
          }
          showRetry = true;
          return Text(
            l10n.aiConfigProviderHealthFailed,
            key: const Key('ai-config-provider-health-failed'),
          );
        }, (view) => _ProviderHealthDetail(view: view));
      case AsyncError():
        showRetry = true;
        body = Text(
          l10n.aiConfigProviderHealthFailed,
          key: const Key('ai-config-provider-health-failed'),
        );
      default:
        body = Text(
          l10n.aiConfigProviderHealthChecking,
          key: const Key('ai-config-provider-health-checking'),
        );
    }

    return Card(
      key: const Key('ai-config-provider-health'),
      color: denied ? Theme.of(context).colorScheme.errorContainer : null,
      child: Padding(
        padding: const EdgeInsets.all(AppSpacing.space12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Icon(Icons.monitor_heart_outlined, size: 18),
                const SizedBox(width: AppSpacing.space4),
                Expanded(
                  child: Text(
                    l10n.aiConfigProviderHealthTitle(roleLabel, key),
                    key: const Key('ai-config-provider-health-title'),
                    style: const TextStyle(fontWeight: FontWeight.bold),
                  ),
                ),
              ],
            ),
            const SizedBox(height: AppSpacing.space8),
            body,
            if (showRetry) ...[
              const SizedBox(height: AppSpacing.space8),
              OutlinedButton(
                key: const Key('ai-config-provider-health-retry'),
                onPressed: () => ref.invalidate(aiProviderHealthProvider(key)),
                child: Text(l10n.commonRetry),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

/// The resolved provider-health answer, rendered as three separate facts:
/// account usability, remaining budget and the paused `(provider, model)` pairs.
class _ProviderHealthDetail extends StatelessWidget {
  const _ProviderHealthDetail({required this.view});

  final AiProviderHealthView view;

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    // A MEASURED verdict outranks the credential inference (review of #942 W5).
    // A local provider (`ProbeCapability::LocalTags`, Ollama) is probed over its
    // own endpoint and needs no Vault binding at all, so
    // `credential_configured: false` there means "no key held", not "we could
    // not tell" — letting the credential branch win would render "kein Schlüssel
    // hinterlegt" over a successful probe and hide a healthy account. The
    // server only reports `usable`/`not_usable` when it actually measured
    // something, so those two states are always the better fact.
    final status = switch (view.probeStatus) {
      AccountProbeStatus.usable => l10n.aiConfigProviderHealthUsable,
      AccountProbeStatus.notUsable => l10n.aiConfigProviderHealthNotUsable,
      // Nothing was measured: distinguish "the answer did not arrive" from
      // "there is no key to measure" — the second is actionable (store a key)
      // and is not the provider's fault.
      _ =>
        view.credentialConfigured
            ? l10n.aiConfigProviderHealthUnknown
            : l10n.aiConfigProviderHealthUnconfigured,
    };

    // Three-valued on purpose: absent `budget` = the provider reports none,
    // `remaining: null` = no limit configured, a number = a real figure. Never a
    // fabricated 0 (issue #942 W4/D6).
    final budget = view.budget;
    final budgetText = budget == null
        ? l10n.aiConfigProviderHealthBudgetUnknown
        : switch (budget.remaining) {
            final double remaining =>
              l10n.aiConfigProviderHealthBudgetRemaining(
                formatDecimal(context, remaining),
              ),
            _ => l10n.aiConfigProviderHealthBudgetUnlimited,
          };

    final held = view.breakers
        .where((breaker) => breaker.state != ProviderBreakerState.closed)
        .toList(growable: false);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(status, key: const Key('ai-config-provider-health-status')),
        const SizedBox(height: AppSpacing.space4),
        Text(budgetText, key: const Key('ai-config-provider-health-budget')),
        if (held.isNotEmpty) ...[
          const SizedBox(height: AppSpacing.space8),
          Text(
            l10n.aiConfigProviderHealthHeldTitle,
            style: const TextStyle(fontWeight: FontWeight.bold),
          ),
          for (final breaker in held)
            Text(
              _heldPairLabel(context, l10n, breaker),
              key: Key('ai-config-provider-health-held-${breaker.model}'),
            ),
        ],
      ],
    );
  }

  /// One paused pair: a granted trial reads differently from a scheduled probe,
  /// and an open pair without a probe time says so instead of inventing one.
  String _heldPairLabel(
    BuildContext context,
    AppLocalizations l10n,
    AiProviderBreakerView breaker,
  ) {
    if (breaker.state == ProviderBreakerState.halfOpen &&
        breaker.trialGranted) {
      return l10n.aiConfigProviderHealthTrial(breaker.model);
    }
    final until = breaker.retryAt;
    if (until == null) {
      return l10n.aiConfigProviderHealthHeldPairNoEta(breaker.model);
    }
    return l10n.aiConfigProviderHealthHeldPair(
      breaker.model,
      formatClock(context, until),
    );
  }
}
