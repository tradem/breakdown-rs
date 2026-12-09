// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'dart:async';

import 'package:breakdown_api/breakdown_api.dart';
import 'package:built_collection/built_collection.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:fpdart/fpdart.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../auth/active_block.dart';
import '../../../auth/auth_providers.dart';
import '../../../core/problem_error.dart';
import '../../../data/ai_import_providers.dart';
import '../../../data/cache/hierarchy_cache_dao.dart';
import '../../../data/cache/clock.dart';
import '../../../data/cache/relative_time.dart';
import '../../../design/components/ai_score_stars.dart';
import '../../../l10n/app_localizations_provider.dart';
import '../../../l10n/generated/app_localizations.dart';
import '../../../data/cache/seasons_cache_providers.dart';
import '../../episodes/episodes_controller.dart';
import '../../scenes/scenes_controller.dart';
import 'apply_controller.dart';
import 'script_block_scope.dart';
import 'continuity_gap.dart';
import 'import_submit_screen.dart';
import 'job_eta.dart';
import 'job_status_controller.dart';
import 'post_import_report.dart';
import '../naming_line.dart';

part 'apply_screen.g.dart';

/// The apply section (`flutter-ai-import-workflow` task 4.2): the
/// persisted episode context (or the REQUIRED explicit episode picker),
/// the accept-as-is / edit-distance readout, the apply dispatch with the
/// ambiguous-timeout reconciliation, and the outcome summary card with
/// deep navigation.
///
/// `apply_as_is` + `edit_distance` come from the REAL selection state —
/// never invented (the controller reports them; the backend rejects
/// `accept_as_is` with a non-zero `edit_distance`).
///
/// The apply dispatch is gated behind an explicit review acknowledgement
/// (EU AI Act Art. 50, issue #538): the checkbox is widget state (ephemeral
/// acknowledgement, not domain state), the submit button stays disabled
/// until it is checked — together with the existing context gate.
///
/// [reviewToken] ties the acknowledgement to the PAYLOAD it was given for:
/// a refreshed preview reseeds the controller rows at the same element
/// position, so a stale acknowledgement would otherwise carry over and let
/// the replacement rows be applied unreviewed. A new token resets the
/// checkbox (the acknowledged content is gone, the acknowledgement with it).
class EpisodeGroupHeader extends ConsumerWidget {
  const EpisodeGroupHeader({
    required this.jobId,
    required this.groupRef,
    super.key,
  });

  final String jobId;
  final String? groupRef;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiApplyControllerProvider(jobId));
    final ref_ = groupRef;
    if (ref_ == null) {
      final target = state.context?.episodeId;
      return _groupHeaderCard(
        context,
        key: const Key('ai-preview-ungrouped-header'),
        title: target == null
            ? l10nOf(context).aiApplyUngroupedHeadingNoTarget
            : l10nOf(context).aiApplyUngroupedHeading(target),
      );
    }
    final episode = state.episodeOfGroup(ref_);
    final label = episode == null
        ? ref_
        : draftEpisodeLabel(l10nOf(context), episode.number, episode.title);
    return _groupHeaderCard(
      context,
      key: Key('ai-preview-group-header-$ref_'),
      title: label,
      subtitle: groupTargetLabel(l10nOf(context), state.targetFor(ref_)),
      trailing: TextButton(
        key: Key('ai-preview-group-target-change-$ref_'),
        onPressed: () => showGroupTargetSheet(context, ref, jobId, ref_),
        child: Text(l10nOf(context).aiApplyGroupTargetChange),
      ),
    );
  }

  Widget _groupHeaderCard(
    BuildContext context, {
    required Key key,
    required String title,
    String? subtitle,
    Widget? trailing,
  }) => Card(
    key: key,
    color: Theme.of(context).colorScheme.surfaceContainerHighest,
    margin: const EdgeInsets.only(top: 8),
    child: ListTile(
      dense: true,
      title: Text(title, style: Theme.of(context).textTheme.titleSmall),
      subtitle: subtitle == null ? null : Text(subtitle),
      trailing: trailing,
    ),
  );
}

/// The per-group target sheet (issue #581): switch the group between an
/// EXISTING episode (the job's block, live-fetched — ids never guessed) and
/// a NEW one (number + name, pre-filled from the heading). The dispatch
/// stays one explicit reviewed apply — this only edits the mapping.
Future<void> showGroupTargetSheet(
  BuildContext context,
  WidgetRef ref,
  String jobId,
  String groupRef,
) async {
  final controller = ref.read(aiApplyControllerProvider(jobId).notifier);
  final choice = await showModalBottomSheet<String>(
    context: context,
    builder: (sheetContext) => SafeArea(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          ListTile(
            key: const Key('ai-group-target-pick-existing'),
            leading: const Icon(Icons.playlist_add_check_outlined),
            title: Text(l10nOf(sheetContext).aiApplyGroupTargetPickExisting),
            onTap: () => Navigator.of(sheetContext).pop('existing'),
          ),
          ListTile(
            key: const Key('ai-group-target-create'),
            leading: const Icon(Icons.add),
            title: Text(l10nOf(sheetContext).aiApplyGroupTargetEditCreate),
            onTap: () => Navigator.of(sheetContext).pop('create'),
          ),
        ],
      ),
    ),
  );
  if (choice == null || !context.mounted) return;
  switch (choice) {
    case 'existing':
      final picked = await showEpisodePicker(context, ref, jobId);
      if (picked == null || !context.mounted) return;
      // CodeRabbit review: the picker falls back to the cache-wide read when
      // the job row carries no block id — a picked episode from ANOTHER block
      // would become the apply context episode and the backend cross-block
      // guard would 403 every apply. Validate against the job's block BEFORE
      // adoption. An unavailable anchor means a BLOCK-LESS (legacy/uncached)
      // job — the backend guard is `if let Some(job_block)`, so it permits
      // any episode there and the client must not refuse a server-permitted
      // flow; only a KNOWN job block with a differing episode is refused
      // (mirroring exactly the 403 the backend would answer).
      final blockInfo = await ref.read(aiJobBlockInfoProvider(jobId).future);
      if (!context.mounted) return;
      final jobBlock = blockInfo?.blockId;
      if (jobBlock != null &&
          jobBlock.isNotEmpty &&
          picked.blockId != jobBlock) {
        final current = ref.read(aiApplyControllerProvider(jobId));
        if (current.commandError == null) {
          controller.setCommandError(
            const ProblemError(code: 'ai-import.forbidden'),
          );
        }
        return;
      }
      // Adopt (not just set): the picked episode lives in the job's block,
      // so the apply context moves with it — the cross-block IDOR guard
      // needs a context episode from THAT block.
      final numberLabel = l10nOf(context).episodeTileLabel('${picked.number}');
      final pickedName = picked.name?.trim();
      controller.adoptCreatedEpisode(
        groupRef,
        episodeId: picked.id,
        number: picked.number,
        projectId: picked.projectId,
        label: pickedName == null || pickedName.isEmpty
            ? numberLabel
            : '$numberLabel \u00b7 $pickedName',
      );
    case 'create':
      final state = ref.read(aiApplyControllerProvider(jobId));
      final current = state.targetFor(groupRef);
      final initial = current is CreateEpisodeGroupTarget
          ? current
          : const CreateEpisodeGroupTarget();
      final result = await showGroupCreateDialog(context, initial: initial);
      // The dialog can outlive the notifier (a preview refresh replaced the
      // payload, or navigation disposed the autoDispose provider) — the same
      // guard the existing-episode branch applies after its await.
      if (result == null || !context.mounted) return;
      // The target is only the INTENT — the episode is created RIGHT HERE
      // (in the job's block) and adopted, so "Import anwenden" activates on
      // a resolved episode (user UX rule). On failure fall back to the
      // create target (apply stays disabled; the backend 409 recovery is
      // the backstop).
      controller.setGroupTarget(groupRef, result);
      // CodeRabbit review: the resolution can fail (offline getBlock, disposed
      // notifier) — never leak the exception through the sheet; surface a
      // command error instead so the reviewer sees WHY apply stays disabled.
      bool resolved = false;
      try {
        final outcome = await ensureGroupEpisodeResolved(
          ref,
          jobId,
          groupRef,
          result,
        );
        // `superseded`: the reviewer re-pointed this group while the create
        // was in flight — their pick wins and nothing failed.
        resolved = outcome != GroupResolution.failed;
      } on Object {
        resolved = false;
      }
      if (!resolved && context.mounted) {
        final current = ref.read(aiApplyControllerProvider(jobId));
        if (current.commandError == null) {
          ref
              .read(aiApplyControllerProvider(jobId).notifier)
              .setCommandError(
                const ProblemError(code: 'ai_import.episode_create_failed'),
              );
        }
      }
  }
}

/// The create-new editor: the wire-required number (a marker without one
/// leaves the target incomplete and apply disabled) plus the optional name,
/// both pre-filled from the heading the group was extracted from.
Future<CreateEpisodeGroupTarget?> showGroupCreateDialog(
  BuildContext context, {
  required CreateEpisodeGroupTarget initial,
}) {
  final numberController = TextEditingController(
    text: initial.number?.toString() ?? '',
  );
  final nameController = TextEditingController(text: initial.name ?? '');
  final formKey = GlobalKey<FormState>();
  return showDialog<CreateEpisodeGroupTarget>(
    context: context,
    builder: (dialogContext) => AlertDialog(
      key: const Key('ai-group-create-dialog'),
      title: Text(l10nOf(dialogContext).aiApplyGroupTargetEditCreate),
      content: Form(
        key: formKey,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextFormField(
              key: const Key('ai-group-create-number'),
              controller: numberController,
              keyboardType: TextInputType.number,
              decoration: InputDecoration(
                labelText: l10nOf(dialogContext).aiApplyGroupCreateNumberLabel,
              ),
              validator: (value) => int.tryParse(value ?? '') == null
                  ? l10nOf(dialogContext).aiApplyGroupNumberInvalid
                  : null,
            ),
            TextFormField(
              key: const Key('ai-group-create-name'),
              controller: nameController,
              decoration: InputDecoration(
                labelText: l10nOf(dialogContext).aiApplyGroupCreateNameLabel,
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(dialogContext).pop(),
          child: Text(l10nOf(dialogContext).commonCancel),
        ),
        FilledButton(
          key: const Key('ai-group-create-save'),
          onPressed: () {
            if (!(formKey.currentState?.validate() ?? false)) return;
            final name = nameController.text.trim();
            Navigator.of(dialogContext).pop(
              CreateEpisodeGroupTarget(
                number: int.parse(numberController.text),
                name: name.isEmpty ? null : name,
              ),
            );
          },
          child: Text(l10nOf(dialogContext).commonSave),
        ),
      ],
    ),
  );
}

/// Non-actionable preview row card (info only — excluded from the
/// decisions and from accept-all).

class AiApplySection extends ConsumerStatefulWidget {
  const AiApplySection({required this.jobId, this.reviewToken, super.key});

  final String jobId;

  /// Identity of the reviewed payload (the preview response instance). `null`
  /// keeps the acknowledgement across rebuilds that carry the same content
  /// (the standalone/integration usages without a preview parent).
  final Object? reviewToken;

  @override
  ConsumerState<AiApplySection> createState() => _AiApplySectionState();
}

class _AiApplySectionState extends ConsumerState<AiApplySection> {
  /// The explicit review acknowledgement (EU AI Act Art. 50, issue #538):
  /// a persistent, per-entry checkbox — the submit button never dispatches
  /// while it is unchecked. Widget state on purpose (ephemeral
  /// acknowledgement, not domain state; resets when the section re-enters,
  /// when the outcome renders, or when [AiApplySection.reviewToken] changes
  /// because a refreshed preview replaced the reviewed rows).
  bool _reviewAcknowledged = false;

  /// Widget-local busy flag: the apply dispatches dozens of commands (one
  /// scene = create + figures + beats) and takes many seconds — without a
  /// visible busy state the reviewer re-tapped the (still enabled) button,
  /// piling up duplicate idempotent dispatches, and navigating away mid-apply
  /// dropped the outcome entirely (autoDispose notifier: no state write, no
  /// cache invalidation). Spinner on the button + disabled while running.
  bool _applying = false;

  /// The one-tap "create the missing episodes" run (beta.59 report): the button
  /// spins while the per-group creations are in flight, so a slow call is never
  /// another silent tap.
  bool _resolvingGroups = false;

  /// Set when a SUCCESSFUL apply could not be routed to its imported material  /// (issue #759) although the server knows a target episode — a season, block
  /// or episode number the read caches do not hold. The outcome card then says so
  /// instead of leaving the user to wonder why the screen did not change. A job
  /// with NO target episode at all (a schedule merge, or nothing ever applied)
  /// keeps the card without that hint: there is no imported episode to open
  /// (issue #864 gives that distinction a name, [PostImportResolution]).
  bool _navigationUnresolved = false;

  /// The reviewer-rejected day groups (issue #706), resolved to their display
  /// labels from the apply state's own preview rows — reported, never silent.
  /// Shared by the inline outcome card and the destination report (issue #759).
  List<String> _skippedDayLabels(AiApplyState state) => [
    for (final ref in state.outcome?.skippedDayGroups ?? BuiltList<String>())
      state.shootingDayOfGroup(ref) == null
          ? ref
          : draftShootingDayLabel(state.shootingDayOfGroup(ref)!),
  ];

  /// Leaves the review screen for the imported material (issue #759).
  ///
  /// The destination is the Script view under the imported episode's scope; the
  /// apply's report travels with it ([PostImportReport]) because the inline
  /// outcome card dies with this route. A target that cannot be resolved
  /// honestly keeps the user HERE with the full outcome card plus an explicit
  /// hint — a half-navigation (wrong season, no episode scope) would show the
  /// imported rows nowhere while pretending to have opened them.
  Future<void> _openImportedEpisode(ApplyImportSummary outcome) async {
    final state = ref.read(aiApplyControllerProvider(widget.jobId));
    final (:target, :hadCandidates) = await resolvePostImportTarget(
      ref,
      jobId: widget.jobId,
      outcome: outcome,
      requestEpisodeId: state.context?.episodeId,
    );
    if (!mounted) return;
    if (target == null) {
      // CodeRabbit #802: a SCHEDULE apply dispatches no episode at all (it
      // merges onto the project's existing scenes and days), so "the imported
      // episode could not be opened" would be a claim about something that does
      // not exist. The hint is for the real failure — a target episode IS known
      // (from the response, or from the job's durable summary since issue #864)
      // but the destination is not resolvable from the read caches.
      setState(() => _navigationUnresolved = hadCandidates);
      return;
    }
    openImportedEpisode(
      context,
      ref,
      target: target,
      report: PostImportReport(
        outcome: outcome,
        episodeId: target.episodeId,
        others: target.others,
        skippedDayLabels: _skippedDayLabels(state),
      ),
    );
  }

  @override
  void didUpdateWidget(AiApplySection oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.reviewToken != widget.reviewToken) {
      // New payload → the reviewed content is replaced: the old
      // acknowledgement must not authorize the new rows.
      _reviewAcknowledged = false;
    }
  }

  /// Ticks once a second while a refused dispatch names a blocking run
  /// (issue #805), so the notice's age and countdown advance — and the takeover
  /// appears — without asking the server again (it would answer the same
  /// refusal until its own window passed).
  Timer? _inFlightTicker;

  void _syncInFlightTicker({required bool needed}) {
    if (needed && _inFlightTicker == null) {
      _inFlightTicker = Timer.periodic(const Duration(seconds: 1), (_) {
        if (mounted) setState(() {});
      });
      return;
    }
    if (!needed && _inFlightTicker != null) {
      _inFlightTicker?.cancel();
      _inFlightTicker = null;
    }
  }

  @override
  void dispose() {
    _inFlightTicker?.cancel();
    _inFlightTicker = null;
    super.dispose();
  }

  /// Dispatch the apply. The submit button and the in-flight TAKEOVER (issue
  /// #805) both go through here: the takeover is the same idempotent dispatch,
  /// only its precondition differs (the server's staleness window has passed).
  ///
  /// [confirmBeforeApply] is skipped for the takeover: the notice itself is the
  /// confirmation (it states that the blocking run is abandoned), so a second
  /// "apply again?" dialog would only repeat the question the user just
  /// answered.
  Future<void> _dispatchApply({
    required bool knownApplied,
    required bool confirmBeforeApply,
  }) async {
    if (_applying) return;
    try {
      if (confirmBeforeApply &&
          !await _confirmReapply(knownApplied: knownApplied)) {
        return;
      }
      if (!mounted) return;
      setState(() => _applying = true);
      final applied = await ref
          .read(aiApplyControllerProvider(widget.jobId).notifier)
          .apply();
      // The result is consumed explicitly: an `Err` renders the code-keyed
      // narrative (controller state), a `Ok` opens the imported material and
      // carries the report along (issue #759).
      final response = applied.match<ApplyImportSummary?>(
        (_) => null,
        (value) => value,
      );
      if (response == null) return;
      // The apply outlives the review screen: a pop while the POST was in flight
      // must not route a disposed section into the imported material (the
      // navigation reads `ref`, which throws after dispose).
      if (!mounted) return;
      // Reaching the material is a SEPARATE path from the dispatch (CodeRabbit
      // review): `_openImportedEpisode` reads the Drift caches, and a cache read
      // can throw. Letting that reach the outer handler would call
      // `reportDispatchFailure`, which CLEARS the successful outcome and turns a
      // completed import into "the dispatch failed, outcome unknown". The apply
      // is what succeeded here, so the outcome stays and only the navigation is
      // reported as unresolved (the same honest state a target the caches cannot
      // resolve already produces).
      try {
        await _openImportedEpisode(response);
      } on Object catch (error, stackTrace) {
        debugPrint(
          '[ai-import] opening the imported episode failed for job '
          '${widget.jobId}: $error\n'
          '$stackTrace',
        );
        if (mounted) setState(() => _navigationUnresolved = true);
      }
    } on Object catch (error, stackTrace) {
      // The one failure mode this tap must never have (beta.59 report: two
      // script previews, every box checked, the button ENABLED and the tap
      // did nothing at all). An exception thrown here is swallowed by the
      // async `onPressed` callback, and because `setState(_applying = true)`
      // and the `finally` reset land in the same turn, not even a spinner
      // reaches the screen. So it becomes a surfaced, code-keyed narrative
      // (`ai_import.apply_dispatch_failed`) plus a log line for the report.
      debugPrint(
        '[ai-import] apply dispatch failed for job ${widget.jobId}: $error\n'
        '$stackTrace',
      );
      if (!mounted) return;
      ref
          .read(aiApplyControllerProvider(widget.jobId).notifier)
          .reportDispatchFailure(
            ProblemError(
              code: 'ai_import.apply_dispatch_failed',
              detail: '$error',
            ),
          );
    } finally {
      if (mounted) setState(() => _applying = false);
    }
  }

  /// The reviewer-facing label of one preview group, for the blocker notice:
  /// the `Ep.:`-derived label, else the bare group ref (never an invented
  /// number).
  String _groupLabel(BuildContext context, AiApplyState state, String ref) {
    final episode = state.episodeOfGroup(ref);
    final label = episode == null
        ? ref
        : draftEpisodeLabel(l10nOf(context), episode.number, episode.title);
    return label.isEmpty ? ref : label;
  }

  /// Ask before a **second** apply of an already-imported preview (issue #800).
  ///
  /// True runs the apply. The dialog names what the second run does — re-apply
  /// is idempotent per row, so it completes what a crashed run left undone
  /// instead of importing everything twice. When the applied state could not be
  /// read, the body says so instead of claiming an import that may not exist.
  Future<bool> _confirmReapply({required bool knownApplied}) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) {
        final l10n = l10nOf(dialogContext);
        return AlertDialog(
          key: const Key('ai-apply-reapply-dialog'),
          title: Text(l10n.aiApplyReapplyTitle),
          content: Text(
            knownApplied
                ? l10n.aiApplyReapplyBody
                : l10n.aiApplyReapplyBodyUnknown,
          ),
          actions: [
            TextButton(
              key: const Key('ai-apply-reapply-cancel'),
              onPressed: () => Navigator.of(dialogContext).pop(false),
              child: Text(l10n.commonCancel),
            ),
            FilledButton(
              key: const Key('ai-apply-reapply-confirm'),
              onPressed: () => Navigator.of(dialogContext).pop(true),
              child: Text(l10n.aiApplyReapplyConfirm),
            ),
          ],
        );
      },
    );
    return confirmed ?? false;
  }

  @override
  Widget build(BuildContext context) {
    final jobId = widget.jobId;

    final state = ref.watch(aiApplyControllerProvider(jobId));
    final controller = ref.read(aiApplyControllerProvider(jobId).notifier);
    // Issue #829: an apply writes into the job's target block, so an unattached
    // target is a REFUSAL the button can state instead of discovering: the
    // server answers `409 ai-import.target-missing` and the copy is the same.
    // Only a RESOLVED "no target yet" disables — a pending or failed scope read
    // never denies (design D3), and the localized 409 stays the backstop.
    final targetScope = ref.watch(aiJobBlockScopeProvider(jobId)).value;
    final targetMissing = targetScope?.targetBlockUnset ?? false;
    final canApply =
        controller.canApply && _reviewAcknowledged && !targetMissing;
    // Issue #821: the acknowledge panel renders one row per DECISION
    // (`(scene_index, field)` pair), never one per preview entry — the
    // backend acknowledges by pair, so duplicate entries are one question
    // with several notes, not several questions.
    final uncertaintyGroups = state.blockingUncertaintyGroups;
    // Issue #705 (CodeRabbit review): the cross-block recovery's job-block
    // source of truth is the CACHED JOB ROW, not the apply context — the
    // missing-context episode picker stores the picked episode + project but
    // drops `blockId`, so an empty context value would hide the scope-switch
    // recovery on a cross-block 409 and leave the 403-bound assign-existing
    // tap visible. The context value stays as fallback (older cached rows).
    // Issue #800: has this preview already been imported? Server-owned fact from
    // the cached row; it decides the button's copy and the confirmation, never
    // whether the apply is allowed — the server stays authoritative.
    // `null` is "not known yet" (the cached row is still loading, the read
    // failed, or no row exists) and it must ASK rather than assume a first
    // apply: the server accepts a repeat apply, so a silent re-apply is exactly
    // what this confirmation exists to prevent. Only a KNOWN `false` skips it.
    final appliedState = ref.watch(aiJobAppliedProvider(jobId)).value;
    final knownApplied = appliedState == true;
    final confirmBeforeApply = appliedState != false;
    final cachedJobBlock = ref.watch(aiJobBlockInfoProvider(jobId)).value;
    final jobBlockId = (cachedJobBlock?.blockId.isNotEmpty ?? false)
        ? cachedJobBlock!.blockId
        : (state.context?.blockId.isNotEmpty ?? false)
        ? state.context!.blockId
        : null;

    // Issue #805: a refusal that NAMED its blocking run is a live decision, not
    // an error. The card ticks (see [_syncInFlightTicker]) so the age grows and
    // the takeover appears on its own once the server's window has passed.
    final inFlight = state.applyInFlight;
    _syncInFlightTicker(needed: inFlight != null);
    final now = ref.watch(clockProvider).now();
    // While the blocking run is still inside the server's window, an apply
    // cannot succeed (the server would refuse it again) — the submit button
    // says so by being disabled instead of producing that refusal. Only a KNOWN
    // age supports that claim: a run that published nothing blocks nothing the
    // client can prove, so it must not lock the action (issue #805 review).
    final blockedByLiveRun =
        inFlight != null && inFlight.age != null && !inFlight.isStaleAt(now);

    // The episode-side blocker, NAMED (beta.59 report): a script whose `Ep.:`
    // markers are episodes the target block does not have yet seeds create-new
    // targets, so `hasResolvedGroupTargets` keeps the submit button disabled —
    // and the card used to say nothing about it. Every checkbox could be
    // ticked and "Import anwenden" stayed grey, which reads as a broken button.
    final creatableGroups = state.creatableGroupRefs;
    final creatableNumbers = state.creatableGroupNumbers;
    final incompleteGroups = state.incompleteGroupRefs;
    final duplicateCreateNumbers = state.hasDuplicateCreateNumbers;

    /// One tap for the whole episode side: the same per-group resolution the
    /// "Ziel ändern" sheet runs, iterated (see [resolveAllCreateGroups]).
    Future<void> resolveGroups() async {
      if (_resolvingGroups) return;
      setState(() => _resolvingGroups = true);
      try {
        await resolveAllCreateGroups(ref, jobId);
      } finally {
        if (mounted) setState(() => _resolvingGroups = false);
      }
    }

    // The explicit episode pick over the season's episodes from the read DTOs
    // — ids never guessed.
    Future<void> pickEpisode() async {
      final picked = await showEpisodePicker(context, ref, jobId);
      if (picked == null) return;
      controller.setContext(
        AiJobContext(episodeId: picked.id, projectId: picked.projectId),
      );
    }

    return Card(
      key: const Key('ai-apply-section'),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              l10nOf(context).aiApplyTitle,
              style: const TextStyle(fontWeight: FontWeight.bold),
            ),
            const SizedBox(height: 4),
            // Provider/model labelling line (EU AI Act Art. 50, issue
            // #608): the configured wire naming travels with the section
            // so the reviewer always sees WHICH provider/model the
            // configured import runs with (degraded honestly when
            // unconfigured — until per-job provenance arrives from the
            // backend, the configured value is the honest approximation).
            AiNamingLine(key: const Key('ai-apply-naming')),
            const SizedBox(height: 8),
            // The episode-target area ("Ziel ändern") sits ABOVE the apply
            // button (user UX request, 2026-10-19): the reviewer settles
            // WHO the rows belong to right where they dispatch — each
            // group's episode is created/adopted at this point, and "Ziel
            // ändern" can still swap it afterwards.
            for (final groupRef in state.groupRefs)
              EpisodeGroupHeader(jobId: widget.jobId, groupRef: groupRef),
            if (state.context != null)
              ListTile(
                key: const Key('ai-apply-context'),
                dense: true,
                leading: const Icon(Icons.movie_creation_outlined),
                title: Text(
                  l10nOf(context)
                      .aiApplyContextEpisode(state.context!.episodeId),
                ),
                subtitle: Text(l10nOf(context).aiApplyContextRemembered),
              )
            else if (state.groupRefs.isEmpty ||
                state.rows.any(
                  // CodeRabbit review: a MIXED import (grouped + ungrouped
                  // rows) keeps a null top-level context for the ungrouped
                  // rows even after every group resolved — the notice must
                  // not hide behind the non-empty groupRefs.
                  (row) =>
                      row.episode == null ||
                      draftEpisodeGroupRef(row.episode!) == null,
                ))
              Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  // No episode markers in the document (single-episode flow):
                  // the explicit pick is required. WITH groups the episodes are
                  // created/assigned automatically above ("Ziel ändern") — the
                  // picker tile would be noise (user report, 2026-10-19).
                  const _EpisodePickerRequired(),
                  // Issue #831: the picker affordance renders ONLY while the
                  // context is missing. It used to sit unconditionally BELOW
                  // the submit button, where it read as a stray control on the
                  // normal (resolved-context) path; now it lives with the
                  // notice that explains it, so the `state.context == null`
                  // recovery is never orphaned and nothing extra sits under
                  // "Import anwenden". Same test key, moved with the
                  // affordance.
                  TextButton(
                    key: const Key('ai-apply-pick-episode'),
                    onPressed: pickEpisode,
                    child: Text(l10nOf(context).aiApplyPickEpisode),
                  ),
                ],
              ),
            const SizedBox(height: 8),
            // Issue #706: per-day-group decisions — accepted (default)
            // creates the day and schedules the group's scene rows; a
            // rejection leaves them unscheduled. The section renders only
            // when the preview carries day metadata; the client always
            // sends one decision per group, so the backend's
            // missing-decision gate never trips.
            if (state.dayRefs.isNotEmpty) ...[
              Text(
                key: const Key('ai-apply-shooting-days-title'),
                l10nOf(context).aiApplyShootingDaysHeading,
                style: Theme.of(context).textTheme.titleSmall,
              ),
              for (final dayRef in state.dayRefs)
                Builder(
                  builder: (context) {
                    final day = state.shootingDayOfGroup(dayRef);
                    final label = day == null
                        ? dayRef
                        : draftShootingDayLabel(day);
                    final accepted = state.dayAccepted(dayRef);
                    // The day group's aggregated Decision Model score
                    // (issue #723): stars next to the day label — a
                    // machine-evaluated review aid, rendered only when a
                    // score exists (honest absence otherwise).
                    return CheckboxListTile(
                      key: Key('ai-apply-day-decision-$dayRef'),
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      controlAffinity: ListTileControlAffinity.leading,
                      value: accepted,
                      onChanged: (checked) =>
                          controller.decideDay(dayRef, checked ?? true),
                      title: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Flexible(child: Text(label)),
                          if (day?.score != null) ...[
                            const SizedBox(width: 8),
                            AiScoreStars(
                              key: Key('ai-apply-day-score-$dayRef'),
                              score: day!.score,
                            ),
                          ],
                        ],
                      ),
                      subtitle: accepted
                          ? null
                          : Text(
                              key: Key('ai-apply-day-rejected-status-$dayRef'),
                              l10nOf(context).aiApplyDayRejectedStatus,
                            ),
                    );
                  },
                ),
              const SizedBox(height: 4),
            ],
            Text(
              key: const Key('ai-apply-selection-summary'),
              state.acceptAsIs
                  ? l10nOf(context).aiApplyAcceptAsIs
                  : l10nOf(context).aiApplySelectionSummary(
                      '${state.rows.where((r) => r.decision is UpdateDecision).length}',
                      '${state.rows.where((r) => r.decision is SkipDecision).length}',
                      '${state.editDistance}',
                    ),
            ),
            // Per-group target summary (issue #581, EU AI Act review gate):
            // the reviewer sees WHICH episode each draft-episode group (and
            // each to-be-created episode) lands in, right at the dispatch.
            for (final groupRef in state.groupRefs)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: Text(
                  key: Key('ai-apply-group-target-$groupRef'),
                  groupTargetSummaryLine(l10nOf(context), state, groupRef),
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ),
            // Per-day decision summary (issue #706, EU AI Act review gate):
            // the reviewer sees WHICH days the apply creates (and which it
            // deliberately leaves unscheduled), right at the dispatch.
            for (final dayRef in state.dayRefs)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: Text(
                  key: Key('ai-apply-day-summary-$dayRef'),
                  _daySummaryLine(l10nOf(context), state, dayRef),
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ),
            // Issue #745 (EU AI Act review gate): the reviewer's wardrobe-gap
            // picks, stated at the dispatch — which look each gap scene will
            // wear, or that it deliberately stays without one.
            for (final gap in state.continuityGaps)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: Text(
                  key: Key(
                    'ai-apply-continuity-gap-${gap.sceneIndex}-'
                    '${gap.characterIdentity}',
                  ),
                  continuityGapSummaryLine(l10nOf(context), state, gap),
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ),
            const SizedBox(height: 12),
            // Issue #663: blocking uncertainties are resolved IN the apply
            // card — one acknowledge checkbox each. Apply stays disabled
            // until every question is confirmed, so the gate never produces a
            // surprise 409; the copy says what confirming means. Issue #821:
            // one row per `(scene_index, field)` pair — the extraction may
            // report several entries for one pair, and they are ONE question
            // (the preview screen still lists every entry with its note).
            if (uncertaintyGroups.isNotEmpty) ...[
              Text(
                key: const Key('ai-apply-uncertainties-title'),
                l10nOf(context).aiApplyUncertaintiesTitle,
                style: Theme.of(context).textTheme.titleSmall,
              ),
              for (var i = 0; i < uncertaintyGroups.length; i++)
                Builder(
                  builder: (context) {
                    final group = uncertaintyGroups[i];
                    final acknowledged = state.acknowledgedKeys.contains(
                      group.key,
                    );
                    return CheckboxListTile(
                      key: Key('ai-apply-uncertainty-ack-$i'),
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      controlAffinity: ListTileControlAffinity.leading,
                      value: acknowledged,
                      onChanged: (checked) => controller.acknowledgeUncertainty(
                        group.sceneIndex,
                        group.field,
                        checked ?? false,
                      ),
                      title: Text(
                        l10nOf(context)
                            .aiPreviewUncertainty(group.field, group.note),
                      ),
                      subtitle: Text(
                        l10nOf(context).aiApplyAcknowledgeUncertainty,
                      ),
                    );
                  },
                ),
              const SizedBox(height: 4),
            ],
            if (state.commandError != null)
              Padding(
                padding: const EdgeInsets.only(bottom: 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      key: const Key('ai-apply-error'),
                      aiApplyErrorCopy(l10nOf(context), state.commandError!),
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.error,
                      ),
                    ),
                    // Issue #1047: WHICH entry the refusal is about. The
                    // narrative above says what is wrong; without this line the
                    // reviewer of a 40-row preview was left with the generic
                    // "the apply failed" text and no place to look. Absent (no
                    // placeholder) for codes that carry no such context, so an
                    // older backend degrades to the narrative alone.
                    if (aiApplyErrorContext(
                          l10nOf(context),
                          state.commandError!,
                        )
                        case final contextLine?)
                      Text(
                        key: const Key('ai-apply-error-context'),
                        contextLine,
                        style: TextStyle(
                          color: Theme.of(context).colorScheme.error,
                        ),
                      ),
                    // Issue #663: the server's `blocking_uncertainties`
                    // extension lists exactly what still blocks — render the
                    // items inline so the reviewer can resolve without
                    // leaving the card (the shape is optional wire metadata;
                    // an unrecognized shape degrades to no items).
                    for (final (sceneIndex, field, note)
                        in blockingUncertaintyItems(state.commandError!))
                      Text(
                        key: Key('ai-apply-error-blocker-$sceneIndex-$field'),
                        l10nOf(context).aiPreviewUncertainty(field, note),
                        style: TextStyle(
                          color: Theme.of(context).colorScheme.error,
                        ),
                      ),
                    // Issue #665: one-tap recovery from the create-number
                    // collision — flip the affected group(s) to assign-existing
                    // with the id the 409 carried; the retry then lands in the
                    // existing episode (idempotent continuation: the backend
                    // skips already-applied rows). Issue #705: only for a
                    // SAME-BLOCK conflict — an existing episode in another
                    // block would 403 at the apply's cross-block IDOR gate;
                    // the scope-switch button below owns that path.
                    Builder(
                      builder: (context) {
                        final conflict = episodeNumberConflict(
                          state.commandError!,
                        );
                        if (conflict == null) return const SizedBox.shrink();
                        if (crossBlockScopeRecovery(
                              state.commandError!,
                              jobBlockId: jobBlockId,
                            ) !=
                            null) {
                          return const SizedBox.shrink();
                        }
                        // CodeRabbit #690: hide the recovery affordance when
                        // no group's effective create target carries the
                        // colliding number any more (the reviewer changed it
                        // after the 409, or the number belongs to a group
                        // the preview does not carry) — dismissing the error
                        // without changing any target would make the next
                        // apply hit the same 409 with the recovery gone.
                        final matching = groupRefsForCreateNumber(
                          state,
                          conflict.$2,
                        );
                        if (matching.isEmpty) return const SizedBox.shrink();
                        return TextButton(
                          key: const Key('ai-apply-assign-existing-instead'),
                          onPressed: () {
                            final controller = ref.read(
                              aiApplyControllerProvider(jobId).notifier,
                            );
                            final label = l10nOf(context)
                                .episodeTileLabel('${conflict.$2}');
                            for (final groupRef in matching) {
                              controller.setGroupTarget(
                                groupRef,
                                ExistingEpisodeGroupTarget(
                                  episodeId: conflict.$1,
                                  label: label,
                                ),
                              );
                            }
                            // Dismiss only after a target actually changed.
                            controller.dismissCommandError();
                          },
                          child: Text(
                            l10nOf(context).aiApplyAssignExistingInstead,
                          ),
                        );
                      },
                    ),
                    // Issue #705: one-tap recovery from a CROSS-BLOCK number
                    // conflict — switch the sticky scope directly to the
                    // conflicting episode's home season+block (bypassing the
                    // season-scoped chip picker) and land on the upload
                    // screen; the re-upload binds the new job to the home
                    // block, where the number collision resolves through the
                    // adopt-in-job-block branch. The dead-end refusal is
                    // dismissed only after the switch landed.
                    Builder(
                      builder: (context) {
                        final recovery = crossBlockScopeRecovery(
                          state.commandError!,
                          jobBlockId: jobBlockId,
                        );
                        if (recovery == null) return const SizedBox.shrink();
                        return TextButton(
                          key: const Key('ai-apply-switch-scope'),
                          onPressed: () async {
                            final controller = ref.read(
                              aiApplyControllerProvider(jobId).notifier,
                            );
                            final block = await ref
                                .read(episodeRepositoryProvider)
                                .blockById(recovery.blockId);
                            // Disposal mid-await: neither mutate the GLOBAL
                            // scope after the fact (ActiveBlock.set only
                            // guards its persistence callback) nor touch
                            // the autoDispose notifier — the State's
                            // `mounted` owns both gates (CodeRabbit review).
                            if (!mounted || !context.mounted) return;
                            final blockView = block.fold((_) => null, (b) => b);
                            if (blockView == null) {
                              // CodeRabbit review: a failed home-block lookup
                              // (offline, transport) must not swallow the
                              // tap — the cross-block refusal (and its
                              // recovery button) STAYS in place; the failure
                              // surfaces as a transient, code-keyed message.
                              final err = block.getLeft().toNullable();
                              ScaffoldMessenger.of(context).showSnackBar(
                                SnackBar(
                                  key: const Key(
                                    'ai-apply-switch-scope-failed',
                                  ),
                                  content: Text(
                                    l10nOf(context).aiApplySwitchScopeFailed(
                                      err?.code ?? 'unknown',
                                    ),
                                  ),
                                ),
                              );
                              return;
                            }
                            ref
                                .read(activeBlockProvider.notifier)
                                .set(
                                  seasonId: blockView.seasonId,
                                  blockId: blockView.id,
                                  blockNumber: blockView.number,
                                );
                            controller.dismissCommandError();
                            await Navigator.of(context).push(
                              MaterialPageRoute<void>(
                                builder: (_) => const AiImportSubmitScreen(),
                              ),
                            );
                          },
                          child: Text(
                            l10nOf(context).aiApplySwitchScopeRecovery,
                          ),
                        );
                      },
                    ),
                  ],
                ),
              ),
            if (state.outcome != null)
              _OutcomeCard(
                outcome: state.outcome!,
                skippedDayLabels: _skippedDayLabels(state),
                navigationUnresolved: _navigationUnresolved,
              )
            else ...[
              // The EU AI Act transparency panel (issue #608): the same
              // Art. 4/Art. 50 copy as the dedicated About-AI disclosure
              // screen, collapsed by default to keep the review section
              // compact — the expand affordance itself is always visible
              // (transparency, never a blocker in the flow).
              _AiActPanel(),
              CheckboxListTile(
                key: const Key('ai-apply-review-checkbox'),
                dense: true,
                contentPadding: EdgeInsets.zero,
                controlAffinity: ListTileControlAffinity.leading,
                value: _reviewAcknowledged,
                onChanged: (checked) =>
                    setState(() => _reviewAcknowledged = checked ?? false),
                title: Text(l10nOf(context).aiApplyReviewCheckbox),
              ),
              if (targetMissing)
                Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: Text(
                    l10nOf(context).aiImportTargetMissing,
                    key: const Key('ai-apply-target-missing'),
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
              // The episode side, NAMED (beta.59 report): `canApply` also
              // requires every group to resolve to an EXISTING episode, and a
              // script whose `Ep.:` markers are new episodes in this block
              // starts on create targets. Without this notice the reviewer saw
              // a disabled button, ticked every checkbox and had no way to
              // learn what was missing.
              if (creatableGroups.isNotEmpty ||
                  incompleteGroups.isNotEmpty ||
                  duplicateCreateNumbers)
                _UnresolvedGroupsNotice(
                  numbers: creatableNumbers,
                  creatableCount: creatableGroups.length,
                  incompleteLabels: [
                    for (final ref in incompleteGroups)
                      _groupLabel(context, state, ref),
                  ],
                  duplicateNumbers: duplicateCreateNumbers,
                  resolving: _resolvingGroups,
                  onResolve: resolveGroups,
                ),
              // Issue #805: the blocking run, named. Live → what it is and
              // when a takeover becomes possible; abandoned → the explicit
              // takeover (never an automatic steal); unaged → the server decides.
              if (inFlight != null) ...[
                // Only mounted while a notice can settle: the run's stream tells
                // us the moment the block is gone, so the countdown is a bound
                // and not the only truth (issue #805 review).
                _ApplyInFlightSettledWatcher(
                  jobId: jobId,
                  onRunning: controller.refreshApplyInFlight,
                  onSettled: controller.dismissApplyInFlight,
                ),
                Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: _ApplyInFlightNotice(
                    inFlight: inFlight,
                    now: now,
                    // The takeover is the normal apply dispatch, so it obeys the
                    // normal preconditions: a revoked review acknowledgement (or
                    // an unresolved target) must disable it, not be bypassed.
                    onTakeover: (_applying || !canApply)
                        ? null
                        : () => _dispatchApply(
                            knownApplied: knownApplied,
                            // The notice IS the confirmation: it states that the
                            // blocking run is abandoned.
                            confirmBeforeApply: false,
                          ),
                  ),
                ),
              ],
              FilledButton(
                key: const Key('ai-apply-submit'),
                onPressed: (canApply && !_applying && !blockedByLiveRun)
                    ? () => _dispatchApply(
                        knownApplied: knownApplied,
                        confirmBeforeApply: confirmBeforeApply,
                      )
                    : null,
                child: _applying
                    ? const SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : Text(
                        knownApplied
                            ? l10nOf(context).aiApplyReapplySubmit
                            : l10nOf(context).aiApplySubmit,
                      ),
              ),
              // The apply used to be a bare spinner for however long a
              // 57-row preview took (issue #762). While the POST is out, the
              // run's own push stream reports rows applied and a coarse ETA;
              // a run that never starts degrades to the indeterminate line
              // rather than a guessed number.
              if (_applying) ...[
                const SizedBox(height: 12),
                AiApplyProgressCard(jobId: jobId),
              ],
            ],
          ],
        ),
      ),
    );
  }
}

/// The episode-side blocker of the apply, NAMED (beta.59 report: two script
/// previews, every checkbox ticked, the button permanently disabled and nothing
/// on screen explaining it).
///
/// Three states, each with its own reason — and the creatable one gets the one
/// tap that resolves it:
///
/// - **creatable** (`{numbers}`): create-new targets that already carry their
///   wire-required number. They block the dispatch until the episodes exist, so
///   the notice offers [onResolve], the iterated per-group creation the "Ziel
///   ändern" sheet runs.
/// - **incomplete** (`{groups}`): create-new targets without a number — nothing
///   can be created for them, so the copy points at "Ziel ändern" instead of
///   offering an action that could not work.
/// - **duplicate numbers**: two groups would create the same number; the server
///   answers `409 episode.number-already-exists`, so the copy routes to the same
///   editor — and the bulk action stays AWAY (creating one of them would
///   silently collapse both groups onto one episode instead of asking).
///
/// Nothing here dispatches an apply: it provisions the episodes the apply needs.
class _UnresolvedGroupsNotice extends StatelessWidget {
  const _UnresolvedGroupsNotice({
    required this.numbers,
    required this.creatableCount,
    required this.incompleteLabels,
    required this.duplicateNumbers,
    required this.resolving,
    required this.onResolve,
  });

  final List<int> numbers;
  final int creatableCount;
  final List<String> incompleteLabels;
  final bool duplicateNumbers;
  final bool resolving;
  final VoidCallback onResolve;

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        key: const Key('ai-apply-groups-unresolved'),
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (numbers.isNotEmpty && !duplicateNumbers) ...[
            Text(
              l10n.aiApplyGroupsMissingTitle(
                numbers.map((number) => '$number').join(', '),
              ),
              key: const Key('ai-apply-groups-missing'),
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 4),
            OutlinedButton.icon(
              key: const Key('ai-apply-groups-resolve'),
              onPressed: resolving ? null : onResolve,
              icon: resolving
                  ? const SizedBox(
                      width: 16,
                      height: 16,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  : const Icon(Icons.playlist_add_outlined),
              label: Text(l10n.aiApplyGroupsMissingAction('$creatableCount')),
            ),
          ],
          if (incompleteLabels.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                l10n.aiApplyGroupsIncompleteTitle(incompleteLabels.join(', ')),
                key: const Key('ai-apply-groups-incomplete'),
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ),
          if (duplicateNumbers)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                l10n.aiApplyGroupsDuplicateNumbers,
                key: const Key('ai-apply-groups-duplicate'),
                style: TextStyle(color: scheme.error),
              ),
            ),
        ],
      ),
    );
  }
}

/// The missing-context notice: apply stays DISABLED until an explicit
/// episode is picked (never dispatched with a guessed/empty episode_id).
class _EpisodePickerRequired extends StatelessWidget {
  const _EpisodePickerRequired();

  @override
  Widget build(BuildContext context) => ListTile(
    key: const Key('ai-apply-context-missing'),
    dense: true,
    leading: Icon(
      Icons.warning_amber_outlined,
      color: Theme.of(context).colorScheme.error,
    ),
    title: Text(l10nOf(context).aiApplyNoContextTitle),
    subtitle: Text(l10nOf(context).aiApplyNoContextSubtitle),
  );
}

/// The EU AI Act transparency panel (issue #608): reuses the dedicated
/// disclosure screen's copy keys (`aiDisclosureActTitle`/`aiDisclosureActBody`,
/// de/en) inside a collapsed-by-default `ExpansionTile` — compact review
/// section, always-visible expand affordance, zero new copy to translate.
class _AiActPanel extends StatelessWidget {
  const _AiActPanel();

  @override
  Widget build(BuildContext context) => ExpansionTile(
    key: const Key('ai-apply-act-panel'),
    tilePadding: EdgeInsets.zero,
    childrenPadding: const EdgeInsets.only(bottom: 8),
    leading: Icon(Icons.balance, color: Theme.of(context).colorScheme.tertiary),
    title: Text(l10nOf(context).aiDisclosureActTitle),
    subtitle: Text(
      l10nOf(context).aiDisclosureActBody,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
    ),
    children: [
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: Text(
          key: const Key('ai-apply-act-body'),
          l10nOf(context).aiDisclosureActBody,
        ),
      ),
    ],
  );
}

/// The apply card's per-day summary line (EU AI Act review gate): WHAT the
/// dispatch does with the day group — create (and schedule its rows) or
/// leave its rows unscheduled.
String _daySummaryLine(
  AppLocalizations l10n,
  AiApplyState state,
  String dayRef,
) {
  final day = state.shootingDayOfGroup(dayRef);
  final label = day == null ? dayRef : draftShootingDayLabel(day);
  return state.dayAccepted(dayRef)
      ? l10n.aiApplyDayCreateSummary(label)
      : l10n.aiApplyDaySkipSummary(label);
}

/// The apply card's per-gap summary line (issue #745, EU AI Act review gate):
/// WHICH look the gap scene will wear — the picked candidate's own name — or
/// that the reviewer left the scene without a wardrobe entry.
String continuityGapSummaryLine(
  AppLocalizations l10n,
  AiApplyState state,
  ContinuityGap gap,
) {
  final sceneLabel = gap.sceneNumber == null ? '?' : '${gap.sceneNumber}';
  final pick = state.candidateFor(gap);
  if (pick == null) {
    return l10n.aiApplyContinuityGapLeftEmpty(gap.characterName, sceneLabel);
  }
  final look = switch (pick) {
    OutfitContinuityCandidate.continued => gap.continued?.name,
    OutfitContinuityCandidate.inferred => gap.inferred?.name,
    _ => null,
  };
  if (look == null) {
    // The pick names a candidate this preview no longer carries (only a stale
    // screen state can): say so instead of inventing a look name.
    return l10n.aiApplyContinuityGapLeftEmpty(gap.characterName, sceneLabel);
  }
  return l10n.aiApplyContinuityGapPicked(gap.characterName, look, sceneLabel);
}

/// The 200 outcome summary (`applied_count`, `created_days`,
/// `planned_scene_shoots`) + deep navigation into the affected episode.
class _OutcomeCard extends StatelessWidget {
  const _OutcomeCard({
    required this.outcome,
    this.skippedDayLabels = const [],
    this.navigationUnresolved = false,
  });

  final ApplyImportSummary outcome;

  /// The reviewer-rejected day groups (issue #706), already resolved to
  /// their display labels — reported, never silent.
  final List<String> skippedDayLabels;

  /// Issue #759: the successful apply could not be routed to its imported
  /// material, so the user is still here. Said explicitly — a silent stay would
  /// read as "nothing happened".
  final bool navigationUnresolved;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Container(
        key: const Key('ai-apply-outcome'),
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: Theme.of(context).colorScheme.primaryContainer,
          borderRadius: BorderRadius.circular(8),
        ),
        child: Text(
          // A script apply that produced figures, pieces or outfits reports
          // them explicitly; the schedule wording stays the fallback so a
          // schedule apply — and a server that sends none of these fields —
          // renders exactly as before instead of showing invented counts. The
          // line itself is shared with the destination banner (issue #759), so
          // both tell the same story.
          aiApplyOutcomeLine(l10nOf(context), outcome),
        ),
      ),
      // Issue #759: a successful apply that could not be opened automatically
      // (no applied episode, or a season/episode the read caches do not hold)
      // says so, right where the outcome is.
      if (navigationUnresolved)
        Padding(
          padding: const EdgeInsets.only(top: 8),
          child: Text(
            key: const Key('ai-apply-navigation-unresolved'),
            l10nOf(context).aiApplyNavigationUnresolved,
            style: TextStyle(
              color: Theme.of(context).colorScheme.error,
              fontSize: 12,
            ),
          ),
        ),
      // Day groups the reviewer rejected: their rows applied unscheduled —
      // reported, never silent (issue #706).
      if (skippedDayLabels.isNotEmpty)
        Padding(
          padding: const EdgeInsets.only(top: 8),
          child: Text(
            key: const Key('ai-apply-skipped-days'),
            l10nOf(context)
                .aiApplySkippedDayGroups('${skippedDayLabels.length}'),
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ),
      // Rows that did NOT become an `Outfit` are named with their reason: a
      // partially applied row must never read as a fully applied one (spec
      // `ai-import` — "report the row as partially applied with the reason").
      // `reason` is a typed wire enum, so this copy is keyed on it and never
      // parsed out of server prose.
      for (final unapplied
          in outcome.unappliedOutfits?.toList() ?? const <UnappliedOutfit>[])
        Text(
          key: Key(
            'ai-apply-unapplied-outfit-${unapplied.draftRef}'
            '-${unapplied.ordinal}',
          ),
          l10nOf(context).aiApplyUnappliedOutfit(
            unapplied.characterName,
            unapplied.name,
            aiUnappliedOutfitReasonCopy(l10nOf(context), unapplied.reason),
          ),
          style: TextStyle(
            color: Theme.of(context).colorScheme.error,
            fontSize: 12,
          ),
        ),
      const SizedBox(height: 12),
      OutlinedButton(
        key: const Key('ai-apply-open-episode'),
        onPressed: () {
          // The apply flow carries only the episode id (no BlockView
          // navigation context), so a deep push into the episode's
          // screens is not available here. Return to the AI-import jobs
          // list when it is on the stack (the standard entry — the user
          // can review the job or start the next import); only a preview
          // reached WITHOUT the jobs screen falls back to the app start.
          Navigator.of(context).popUntil(
            (route) => route.isFirst || route.settings.name == 'ai-import-jobs',
          );
        },
        child: Text(l10nOf(context).aiApplyBackToImports),
      ),
    ],
  );
}

/// The Update-target picker: the episode's existing scenes, ids + versions
/// straight from the read DTOs (never invented).
Future<SceneView?> showExistingScenePicker(
  BuildContext context,
  WidgetRef ref,
  String jobId,
) {
  final context_ = ref.read(aiApplyControllerProvider(jobId)).context;
  final episodeId = context_?.episodeId;
  if (episodeId == null) return Future<SceneView?>.value(null);
  return showModalBottomSheet<SceneView>(
    context: context,
    builder: (sheetContext) => Consumer(
      builder: (context, sheetRef, _) {
        final scenes = sheetRef.watch(scenesListFetchProvider(episodeId));
        return SafeArea(
          child: switch (scenes) {
            AsyncData(:final value) => value.match(
              (err) => ListTile(
                key: const Key('ai-scene-picker-error'),
                title: Text(l10nOf(context).aiScenePickerError(err.code)),
              ),
              (rows) => ListView(
                key: const Key('ai-scene-picker'),
                shrinkWrap: true,
                children: [
                  for (final scene in rows)
                    ListTile(
                      key: Key('ai-scene-pick-${scene.id}'),
                      title: Text(
                        scene.sceneNumber == null
                            ? scene.id
                            : l10nOf(context)
                                  .sceneTileLabel('${scene.sceneNumber}'),
                      ),
                      subtitle: Text(scene.summary ?? 'v${scene.version}'),
                      onTap: () => Navigator.of(sheetContext).pop(scene),
                    ),
                  if (rows.isEmpty)
                    ListTile(
                      key: const Key('ai-scene-picker-empty'),
                      title: Text(l10nOf(context).aiScenePickerEmpty),
                    ),
                ],
              ),
            ),
            _ => const Padding(
              padding: EdgeInsets.all(24),
              child: Center(child: CircularProgressIndicator()),
            ),
          },
        );
      },
    ),
  );
}

/// The explicit episode picker (the missing-context → picker-required
/// path): the JOB'S BLOCK episodes, live-fetched from the read API — ids
/// never guessed, and the list never depends on what the user happened
/// to have visited before (the former cache-only read left fresh
/// installs with an empty picker, so the target episode could not be
/// assigned).
Future<EpisodeView?> showEpisodePicker(
  BuildContext context,
  WidgetRef ref,
  String jobId,
) {
  return showModalBottomSheet<EpisodeView>(
    context: context,
    builder: (sheetContext) => Consumer(
      builder: (context, sheetRef, _) {
        final episodes = sheetRef.watch(aiEpisodePickerRowsProvider(jobId));
        return SafeArea(
          child: SizedBox(
            height: 400,
            child: Column(
              children: [
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: Text(l10nOf(context).aiEpisodePickerTitle),
                ),
                Expanded(
                  child: switch (episodes) {
                    // Distinct loading/error branches (review): the
                    // empty-state copy ("open a production block first")
                    // is only TRUE for a successfully-loaded empty
                    // cache — a load failure must render its own state,
                    // never masquerade as guidance.
                    AsyncLoading() => const Center(
                      key: Key('ai-episode-picker-loading'),
                      child: CircularProgressIndicator(),
                    ),
                    AsyncError(:final error) => ListTile(
                      key: const Key('ai-episode-picker-error'),
                      title: Text(
                        l10nOf(context).aiEpisodePickerError(
                          error is ProblemError ? error.code : '$error',
                        ),
                      ),
                    ),
                    AsyncData(:final value) when value.isEmpty => ListTile(
                      key: const Key('ai-episode-picker-empty'),
                      title: Text(l10nOf(context).aiEpisodePickerEmpty),
                    ),
                    AsyncData(:final value) => ListView(
                      key: const Key('ai-episode-picker'),
                      children: [
                        for (final episode in value)
                          ListTile(
                            key: Key('ai-episode-pick-${episode.id}'),
                            title: Text(
                              l10nOf(context)
                                  .episodeTileLabel('${episode.number}'),
                            ),
                            subtitle: Text(episode.name ?? episode.id),
                            onTap: () =>
                                Navigator.of(sheetContext).pop(episode),
                          ),
                      ],
                    ),
                  },
                ),
              ],
            ),
          ),
        );
      },
    ),
  );
}

/// The picker's rows for ONE job: the job's `block_id` scopes a LIVE
/// `GET /v1/episodes?block_id=…` fetch through the shared
/// [episodesListFetchProvider] seam (tests override it with a fake;
/// the `seasonId` family slot is unused by the fetch and passed empty).
/// A failed fetch falls back to the block's CACHED rows (offline-first,
/// retained-stale-rows pattern — a transient failure never renders as an
/// empty list while stale rows exist); only a failure with an empty cache
/// surfaces the error. A FAILED cache read surfaces as a picker error —
/// it is never mistaken for "the job has no block", which would fall back
/// to the cache-wide read and offer episodes OUTSIDE the job's block. The
/// cache-wide fallback runs only after a successful lookup establishes
/// that the job carries no `block_id`.
@riverpod
Future<List<EpisodeView>> aiEpisodePickerRows(Ref ref, String jobId) async {
  final db = ref.watch(cacheDatabaseProvider);
  final repo = ref.watch(aiImportRepositoryProvider);

  // The job's block scope from the identity-scoped cache row (the same
  // discipline as `aiJobContext` — never navigation state, never a
  // second projection lookup for the command payload; the picked id IS
  // the apply command's own `episode_id`).
  String sub = '';
  try {
    final session = await ref.read(authSessionControllerProvider.future);
    sub = session?.sub ?? '';
  } on Object {
    sub = '';
  }
  // A failed cache read is a picker ERROR, never a silent "no block":
  // treating it as block-less would widen the picker beyond the job's
  // block and let the apply payload reference a foreign episode.
  final jobRows = switch (await repo.readCached(sub)) {
    Right(:final value) => value,
    Left(:final value) => throw value,
  };
  String? blockId;
  for (final row in jobRows) {
    if (row.id == jobId) {
      blockId = row.blockId;
      break;
    }
  }

  // No block scope (a job id from an older build, or an un-cached job)
  // → the legacy cache-wide read.
  final scopedBlock = blockId;
  if (scopedBlock == null || scopedBlock.isEmpty) {
    return EpisodeCacheDao(db).readAllEpisodes();
  }

  final fetch = await ref.watch(
    episodesListFetchProvider(scopedBlock, '').future,
  );
  return fetch.match((err) async {
    final cached = await EpisodeCacheDao(db).readByBlock(scopedBlock);
    if (cached.isNotEmpty) return cached;
    // Empty cache → surface the failure code (the sheet's error branch).
    throw err;
  }, (rows) async => rows);
}

/// The refused apply whose blocking run the server NAMED (issue #805).
///
/// Three states, all decided by the server's own facts, never by a client-side
/// guess:
///
/// * **live** (`age <= staleAfter`) — another run still owns the progress slot
///   and its last publication is inside the server's window. The copy names that
///   silence and when a takeover becomes possible; the submit button stays
///   disabled because a second apply would only be refused again.
/// * **abandoned** (`age > staleAfter`) — by the server's own predicate (strict:
///   `payload.updated_at < now - STALE_AFTER`) that payload is abandoned and the
///   next claim steals the slot. The card offers the **explicit** takeover
///   instead of stealing on its own: the blocking run may be this person's other
///   device, and the single-flight contract forbids a blind re-dispatch.
/// * **unaged** (`age == null`) — the owner claimed the slot but published no
///   progress, so no age exists to compare. The card claims neither liveness nor
///   abandonment: it says exactly that and leaves the action available, because
///   the server's claim decides anyway. Without this state a server that omits
///   the age would leave the apply disabled forever — the pre-#805 dead end.
///
/// Never an error card: nothing failed. The pre-#805 defect was exactly that —
/// a blocking narrative with no way out except restarting the app.
class _ApplyInFlightNotice extends StatelessWidget {
  const _ApplyInFlightNotice({
    required this.inFlight,
    required this.now,
    required this.onTakeover,
  });

  final AiApplyInFlight inFlight;
  final DateTime now;

  /// Dispatches the takeover; `null` while it must not be pressed (a dispatch is
  /// already out, or the apply preconditions are not met any more — e.g. the
  /// reviewer revoked the acknowledgement).
  final VoidCallback? onTakeover;

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    final theme = Theme.of(context);
    final age = inFlight.age;
    final stale = inFlight.isStaleAt(now);
    final unaged = age == null;
    // Whole minutes until the server would let a takeover through, rounded UP
    // from MICROSECONDS (a sub-second remainder would otherwise floor to zero
    // and promise "0 min" while the run is still live) and never below one.
    final remaining = inFlight.staleAfter - inFlight.ageAt(now);
    final remainingMicros = remaining.inMicroseconds;
    final remainingMinutes = remainingMicros <= 0
        ? 1
        : (remainingMicros + Duration.microsecondsPerMinute - 1) ~/
              Duration.microsecondsPerMinute;
    return Column(
      key: Key(
        stale
            ? 'ai-apply-in-flight-stale'
            : unaged
            ? 'ai-apply-in-flight-unaged'
            : 'ai-apply-in-flight-live',
      ),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          key: const Key('ai-apply-in-flight-copy'),
          unaged
              // No age to name: the copy states the gap instead of inventing a
              // last publication that never happened.
              ? l10n.aiApplyInFlightNoAge
              : stale
              ? l10n.aiApplyInFlightStale(_ageLabel(l10n, inFlight.ageAt(now)))
              : l10n.aiApplyInFlightLive(_ageLabel(l10n, inFlight.ageAt(now))),
          style: theme.textTheme.bodySmall,
        ),
        if (!stale) ...[
          const SizedBox(height: 2),
          Text(
            key: const Key('ai-apply-in-flight-countdown'),
            unaged
                ? l10n.aiApplyInFlightNoAgeHint
                : l10n.aiApplyInFlightTakeoverIn(remainingMinutes),
            style: theme.textTheme.bodySmall,
          ),
        ],
        if (stale || unaged) ...[
          if (stale) ...[
            const SizedBox(height: 2),
            Text(
              key: const Key('ai-apply-in-flight-hint'),
              l10n.aiApplyInFlightStaleHint,
              style: theme.textTheme.bodySmall,
            ),
          ],
          TextButton(
            key: const Key('ai-apply-in-flight-takeover'),
            onPressed: onTakeover,
            child: Text(
              unaged
                  ? l10n.aiApplyInFlightCheckAgain
                  : l10n.aiApplyInFlightTakeover,
            ),
          ),
        ],
      ],
    );
  }

  /// The age copy comes from the shared relative-time formatter (the same one
  /// the seasons card uses), so the wording lives in the ARB catalogs and every
  /// locale renders its own units.
  String _ageLabel(AppLocalizations l10n, Duration age) => relativeTimeSince(
    now.subtract(age),
    clock: Clock.fixed(now),
    copy: RelativeTimeCopy(
      justNow: l10n.seasonsStaleJustNow,
      minutes: (count) => l10n.seasonsStaleMinutes('$count'),
      hours: (count) => l10n.seasonsStaleHours('$count'),
      days: (count) => l10n.seasonsStaleDays('$count'),
    ),
  );
}

/// Keeps a stored blocked-run notice honest while it outlives the `POST` that
/// produced it (issue #805 review).
///
/// The notice's own countdown is a bound, not the truth, so it follows the same
/// dedicated apply stream the progress card uses:
///
/// * a **progress** frame (`AiApplyRunRunning`) proves the owning run is still
///   publishing, so the notice re-anchors its local silence to that frame. A run
///   that keeps working therefore can never be labelled abandoned by a countdown
///   that was started minutes ago — the reported defect. The re-anchor uses the
///   frame ARRIVAL (not the payload's server timestamp), so no clock comparison
///   between two machines is involved.
/// * the run's **end** frame (`AiApplyRunFinished`) clears the notice: the slot
///   is free, the apply action must be released instead of waiting out a
///   countdown for a run that no longer exists.
///
/// `AiApplyRunIdle` deliberately does NOTHING: the server documents
/// `apply_progress: None` as "no progress published", never as "idle"
/// (issue #762), so a subscribed-but-empty snapshot proves nothing about the
/// slot. Clearing on it would invent a free run.
///
/// Rendered only while a notice exists, so the SSE subscription exists exactly
/// as long as it can change something.
class _ApplyInFlightSettledWatcher extends ConsumerWidget {
  const _ApplyInFlightSettledWatcher({
    required this.jobId,
    required this.onRunning,
    required this.onSettled,
  });

  final String jobId;

  /// The owning run published again: re-anchor the notice's local silence.
  final VoidCallback onRunning;

  /// The owning run ended: the block is gone.
  final VoidCallback onSettled;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref.listen(aiApplyRunProvider(jobId), (previous, next) {
      switch (next.value) {
        case AiApplyRunRunning():
          onRunning();
        case AiApplyRunFinished():
          onSettled();
        case _:
          break;
      }
    });
    return const SizedBox.shrink();
  }
}

/// Live progress of the apply run in flight (issue #762).
///
/// Subscribes to the dedicated apply stream only while it is mounted — the
/// section owns the `POST`, so mounting it inside `_applying` makes the
/// subscription's lifetime exactly the run's. Nothing here polls: every frame
/// is pushed, and a run that has not started yet renders the indeterminate
/// line instead of a fabricated percentage.
///
/// The ETA is the SAME pure estimator the extraction phase uses
/// (`estimateEtaFrom`), so both phases obey one honesty contract: coarse
/// units, a range when the cadence is unsteady, nothing before two rows.
class AiApplyProgressCard extends ConsumerStatefulWidget {
  const AiApplyProgressCard({required this.jobId, super.key});

  final String jobId;

  @override
  ConsumerState<AiApplyProgressCard> createState() =>
      _AiApplyProgressCardState();
}

class _AiApplyProgressCardState extends ConsumerState<AiApplyProgressCard> {
  /// Coarse re-evaluation of the estimate/stall window; no network.
  static const Duration _tick = Duration(seconds: 30);

  Timer? _timer;

  /// The counter pair the current EMA was derived from (the guard that keeps
  /// the estimate from re-running on a ticker rebuild).
  int? _applied;

  /// The run [_eta] belongs to. A second apply of the same preview is a
  /// different run: its cadence says nothing about the first one's, so the
  /// smoothing state is dropped with it.
  ///
  /// Since issue #800 the run NAMES itself (`run_id`), which is the honest
  /// boundary — two runs can start on the same clock tick, and a re-apply resets
  /// the counters. A server that predates the field sends no `run_id`, so the
  /// boundary falls back to the frame's `startedAt`: that was the pre-#800 rule
  /// and it still separates two runs, it just cannot separate two that began in
  /// the same instant.
  String? _runBoundary;

  AiJobEta? _eta;

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(_tick, (_) {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    _timer = null;
    super.dispose();
  }

  AiJobEta? _estimate(ApplyProgress progress, DateTime now) {
    // `applied`/`total` are optional on the wire (additive fields, issue
    // #762); an absent pair means "no counter", never a zeroed one.
    final applied = progress.applied;
    final total = progress.total;
    if (applied == null || total == null) return null;
    final boundary =
        progress.runId ?? 'started:${progress.startedAt.toIso8601String()}';
    if (boundary != _runBoundary) {
      // A different run: never smooth across run boundaries.
      _eta = null;
      _runBoundary = boundary;
      _applied = null;
    }
    if (_applied != applied) {
      _applied = applied;
      _eta = estimateEtaFrom(
        startedAt: progress.startedAt,
        done: applied,
        total: total,
        // The run's own write stamp, not the screen clock: `updated_at` is set
        // by the worker on every apply frame, so the measured interval is apply
        // time — a client-side `now` would count the time since the last frame
        // as work and inflate the estimate the longer the screen stays open.
        now: progress.updatedAt,
        previous: _eta,
      );
    }
    return _eta;
  }

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    final run = ref.watch(aiApplyRunProvider(widget.jobId)).value;
    final now = ref.watch(clockProvider).now();
    final theme = Theme.of(context);

    switch (run) {
      case AiApplyRunRunning(:final progress):
        return _run(progress: progress, l10n: l10n, theme: theme, now: now);
      // The run's end frame arrived while the POST is still out: keep what the
      // run reached and say it is closing out — the pre-start waiting line
      // would claim a started run never started.
      case AiApplyRunFinished(:final last):
        return _run(
          progress: last,
          l10n: l10n,
          theme: theme,
          now: now,
          finished: true,
        );
      // A failed stream is surfaced (with the last counters, if any) instead
      // of degrading into the waiting line forever: the apply itself keeps
      // running server-side, so the copy stays factual and retry re-arms it.
      case AiApplyRunFailed(:final error, :final last):
        return Column(
          key: const Key('ai-apply-progress-failed'),
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (last != null)
              _run(
                progress: last,
                l10n: l10n,
                theme: theme,
                now: now,
                finished: true,
              ),
            Text(
              key: const Key('ai-apply-progress-error'),
              l10n.aiApplyProgressStreamError(error.code),
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.error,
              ),
            ),
            TextButton(
              key: const Key('ai-apply-progress-retry'),
              onPressed: () => ref.invalidate(aiApplyRunProvider(widget.jobId)),
              child: Text(l10n.aiApplyProgressRetry),
            ),
          ],
        );
      case AiApplyRunIdle():
      case null:
        return _waiting(l10n: l10n, theme: theme);
      // The client-side AUTHZ-GATE (D6) answered before any request: a
      // resolved denial renders the localized 403 narrative and issues no
      // stream call; an unresolved gate (pending membership / season scope)
      // keeps the waiting line — disabled, never denied (D3).
      case AiApplyRunDenied(isPending: true):
        return _waiting(l10n: l10n, theme: theme);
      case AiApplyRunDenied():
        // `checkAiImportCapability` resolves exactly one denial code
        // (`ai_import.forbidden`), i.e. the same access-neutral 403 narrative
        // the job watch renders — keyed on the gate, never on `detail`.
        return Text(
          key: const Key('ai-apply-progress-denied'),
          l10n.jobWatchForbidden,
          style: theme.textTheme.bodySmall?.copyWith(
            color: theme.colorScheme.error,
          ),
        );
    }
  }

  /// The pre-start column: an indeterminate bar and the honest "determining
  /// row progress" line. Nothing is estimated before a run exists.
  Widget _waiting({required AppLocalizations l10n, required ThemeData theme}) =>
      Column(
        key: const Key('ai-apply-progress-pending'),
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const LinearProgressIndicator(
            key: Key('ai-apply-progress-bar'),
            minHeight: 6,
          ),
          const SizedBox(height: 4),
          Text(l10n.aiApplyProgressWaiting, style: theme.textTheme.bodySmall),
        ],
      );

  /// The row-count column: bar, stage copy and (while rows are still being
  /// dispatched) a coarse ETA. [finished] renders the run's last known counters
  /// as the closing-out state — no estimate once the run has ended.
  Widget _run({
    required ApplyProgress progress,
    required AppLocalizations l10n,
    required ThemeData theme,
    required DateTime now,
    bool finished = false,
  }) {
    final applied = progress.applied;
    final total = progress.total;
    final appliedFraction = (applied != null && total != null && total > 0)
        ? (applied / total).clamp(0.0, 1.0)
        : null;
    // No row work is left once the run ended or reached its `finalizing`
    // boundary: an estimate there can only claim "almost done" next to a
    // finished row counter, so it is neither computed nor rendered.
    final noRowsLeft = finished || progress.stage == ApplyStage.finalizing;
    final eta = noRowsLeft ? null : _estimate(progress, now);
    final stalled =
        eta != null &&
        aiJobEtaStalled(eta: eta, lastFrameAt: progress.updatedAt, now: now);
    // The completion copy is only TRUE when the run reached its plan: an apply
    // that failed partway also ends with a frame (the worker clears the run),
    // and its row counter must stay visible.
    final complete = applied != null && total != null && applied >= total;
    return Column(
      key: Key(finished ? 'ai-apply-progress-finished' : 'ai-apply-progress'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        LinearProgressIndicator(
          key: const Key('ai-apply-progress-bar'),
          minHeight: 6,
          value: appliedFraction,
        ),
        const SizedBox(height: 4),
        Text(
          key: const Key('ai-apply-progress-stage'),
          complete && noRowsLeft
              ? l10n.aiApplyProgressFinalizing
              : l10n.aiApplyProgressRows('${applied ?? 0}', '${total ?? 0}'),
          style: theme.textTheme.bodySmall,
        ),
        if (!noRowsLeft) ...[
          const SizedBox(height: 2),
          Text(
            key: const Key('ai-apply-progress-eta'),
            aiJobEtaText(
              eta: eta,
              stalled: stalled,
              copy: AiJobEtaCopy(
                calculating: l10n.aiJobEtaCalculating,
                delayed: l10n.aiJobEtaDelayed,
                imminent: l10n.aiJobEtaImminent,
                minutes: (count) => l10n.aiJobEtaMinutes(count),
                hours: (count) => l10n.aiJobEtaHours(count),
                rangeMinutes: (lower, upper) =>
                    l10n.aiJobEtaRangeMinutes(lower, upper),
                rangeHours: (lower, upper) =>
                    l10n.aiJobEtaRangeHours(lower, upper),
              ),
            ),
            style: theme.textTheme.bodySmall,
          ),
        ],
      ],
    );
  }
}
