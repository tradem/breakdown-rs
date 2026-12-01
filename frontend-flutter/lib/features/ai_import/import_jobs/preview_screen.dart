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
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/problem_error.dart';
import '../../../design/components/ai_score_stars.dart';
import '../../../design/scene_mood_label.dart';
import '../../../design/spacing.dart';
import '../../../l10n/app_localizations_provider.dart';
import '../../../l10n/generated/app_localizations.dart';
import '../../../data/ai_import_providers.dart';
import '../../blocks/blocks_controller.dart';
import '../../blocks/create_block_sheet.dart';
import '../../episodes/episodes_controller.dart';
import 'apply_controller.dart';
import 'apply_screen.dart';
import 'continuity_gap.dart';
import 'decision_outcome.dart';
import 'job_status_controller.dart';
import 'import_state.dart';
import 'import_target.dart';
import 'script_block_scope.dart';
import '../naming_line.dart';
import '../../../design/components/breakdown_app_bar.dart';

/// The preview screen (`flutter-ai-import-workflow` task 4.1): typed
/// `AiImportPreviewResponse` / `AiPreviewPayload` rendering
/// (`kind`/`data`: script → `ScriptContext`, schedule →
/// `ShootingSchedule`, merged → `MergedPreview`).
///
/// D1 discipline: rows render FROM the typed payload — never retyped
/// DTOs, never silent coercion. An unknown future `kind` (the generated
/// oneOf rejects it) surfaces as the explicit degraded error card with
/// the stable `ai_import.preview_kind_unknown` code; a 404 (no preview)
/// is the explicit "no preview available" state with the path back to
/// the job's terminal status. No fabricated rows, ever.
class AiPreviewScreen extends ConsumerWidget {
  const AiPreviewScreen({required this.jobId, super.key});

  final String jobId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final preview = ref.watch(aiPreviewProvider(jobId));
    // The previewed job's DOCUMENT KIND (issue #1014): the warning about page
    // images keys off the job's own wire fact, never a client-side guess about
    // what the payload looks like. `null` while loading or when the kind is
    // unknown to this build — silent, like every other unresolved state.
    final previewDocumentKind = switch (preview) {
      AsyncData(:final value) => value.match(
        (_) => null,
        (response) => response.documentKind,
      ),
      _ => null,
    };

    return Scaffold(
      appBar: BreakdownAppBar(title: l10nOf(context).aiPreviewTitle),
      body: ListView(
        key: const Key('ai-preview-screen'),
        padding: const EdgeInsets.all(16),
        children: [
          // Provider/model HEADER CARD (EU AI Act Art. 50, issues #608/#760):
          // the preview names the import machinery above the AI-extracted rows
          // at header weight — a `bodySmall` line between the app bar and the
          // scene cards disappeared in a long preview. Since issue #831 the
          // card names the pair the JOB ran with (its telemetry) and only adds
          // the configured pair when that one differs; honest degradation when
          // the job recorded no telemetry, the account is unconfigured or the
          // discovery is still pending.
          AiNamingCard(jobId: jobId, key: const Key('ai-preview-naming')),
          // The EFFECTIVE Decision Model and what its scoring pass did
          // (issue #767): the header card above names the EXTRACTION model,
          // which is a different model from the one that produced the stars
          // — and the one the reporter configured. Silent when the job
          // recorded no outcome (pre-#767 rows).
          AiDecisionOutcomeLine(jobId: jobId),
          // A configuration WITHOUT a Decision Model (issue #760): the import
          // is valid, the Pass-2 continuity suggestions and the scene/synopsis
          // ratings simply do not run — stated non-blockingly here, one card
          // above the payload, because the apply section sits directly below
          // in the same scroll view (a second instance at the dispatch point
          // would be duplicate UI, not extra information). Renders nothing
          // when a Decision Model is configured, while the discovery is
          // pending, or when the read failed (a failed read is not "unset").
          const AiDecisionModelWarning(),
          // The page images have no vision model of their own (issue #1014): the
          // Drehplan import sends them to the ASSISTANT pair, which the screen
          // never said. Silent for every state that cannot back the claim: a
          // pending or failed configuration read is not the fact "unset", a
          // script or merged job sends no page images, and this screen cannot
          // tell a PDF schedule from a CSV one — the preview payload exposes
          // `document_kind` only and the job row carries no source field
          // (issue #1014 review). The disclosure therefore lives on the SUBMIT
          // path, which holds the picked file and is the moment the wrong model
          // is still cheap to fix; claiming page images here for a CSV import
          // would be false.
          AiVisionModelWarning(documentKind: previewDocumentKind),
          const SizedBox(height: 8),
          switch (preview) {
            AsyncData(:final value) => value.match(
              (err) => _DegradedCard(error: err),
              (response) => _TypedPreviewBody(jobId: jobId, response: response),
            ),
            AsyncError(:final error) => _DegradedCard(
              error: error is ProblemError
                  ? error
                  : ProblemError(code: 'unknown', detail: '$error'),
            ),
            _ => const SizedBox(
              key: Key('ai-preview-loading'),
              height: 48,
              child: Center(child: CircularProgressIndicator()),
            ),
          },
        ],
      ),
    );
  }
}

/// The degraded error card, keyed on the stable problem `code` — unknown
/// kinds, missing previews and transport faults each render their honest
/// state; nothing is guessed.
class _DegradedCard extends StatelessWidget {
  const _DegradedCard({required this.error});

  final ProblemError error;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final degraded = error.code == 'ai_import.preview_kind_unknown';
    return Card(
      key: const Key('ai-preview-degraded'),
      color: degraded ? scheme.tertiaryContainer : scheme.errorContainer,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (degraded)
              Text(
                key: const Key('ai-preview-kind-unknown'),
                l10nOf(context).aiPreviewKindUnknown,
              )
            else if (error.code == 'ai_import.preview_missing' ||
                error.status == 404)
              Text(
                key: const Key('ai-preview-missing'),
                l10nOf(context).aiPreviewMissing,
              )
            else
              Text(l10nOf(context).aiPreviewLoadError(error.code)),
          ],
        ),
      ),
    );
  }
}

/// The typed preview body: dispatches on the payload's `kind`/`data`
/// variant and renders rows from the typed DTOs. Also seeds the apply
/// controller with the actionable rows (verbatim `draft_ref`s).
class _TypedPreviewBody extends ConsumerStatefulWidget {
  const _TypedPreviewBody({required this.jobId, required this.response});

  final String jobId;
  final AiImportPreviewResponse response;

  @override
  ConsumerState<_TypedPreviewBody> createState() => _TypedPreviewBodyState();
}

class _TypedPreviewBodyState extends ConsumerState<_TypedPreviewBody> {
  /// The payload the apply rows were last seeded from. A provider
  /// refresh rebuilds this widget with a NEW response while Flutter
  /// reuses the element — the seed must follow the payload identity,
  /// otherwise `AiApplySection` builds mappings from stale `draft_ref`s
  /// and refreshed rows never reach the apply request.
  AiImportPreviewResponse? _seededResponse;

  /// The low-score review filter (issue #723): when active, only rows
  /// with at least one score `<= 3★` render. VIEW-ONLY state — the
  /// apply controller keeps the full row set, so filtering the visible
  /// list never drops rows from the apply request.
  bool _lowScoreOnly = false;

  @override
  Widget build(BuildContext context) {
    // The generated oneOf carries the variant object; `value` is
    // NULLABLE — a null means the variant never resolved, which is the
    // same honest "kind unknown" degradation as an unrecognized kind
    // (never an `as Object` throw during build).
    final dynamic value = widget.response.preview.oneOf.value;
    if (value == null) {
      return const _DegradedCard(
        error: ProblemError(code: 'ai_import.preview_kind_unknown'),
      );
    }
    final payload = value;

    // Seed the apply controller once per payload (idempotent); the rows
    // carry the payload's verbatim draft_refs and the persisted episode
    // context (design §2.3). Re-seeds when the payload changes (a
    // provider refresh reuses this element — the rows must follow).
    if (!identical(_seededResponse, widget.response)) {
      _seededResponse = widget.response;
      // The filter selection belongs to the PREVIOUS payload — a refreshed
      // preview (schedule → merged under the same job handle) must not
      // inherit it, or scored rows of the new payload could be hidden
      // behind a filter bar that no longer renders (CodeRabbit review).
      _lowScoreOnly = false;
      unawaited(() async {
        final context = await ref.read(
          aiJobContextProvider(widget.jobId).future,
        );
        if (!mounted) return;
        ref
            .read(aiApplyControllerProvider(widget.jobId).notifier)
            .seedRows(
              _actionableRows(this.context, payload),
              context,
              // Issue #663: the script payload's uncertainties seed the
              // apply card's acknowledgement panel (blocking
              // `field_ambiguity` entries only — the controller filters).
              uncertainties: payload is AiPreviewPayloadOneOf
                  ? payload.data.uncertainties.toList()
                  : const <Uncertainty>[],
              // Issue #745: the reviewer-selectable wardrobe gaps (Pass-2
              // `dropped_row` uncertainties whose candidates the script
              // supports), paired with the scene figure each one belongs to.
              continuityGaps: payload is AiPreviewPayloadOneOf
                  ? continuityGapsOf(payload.data)
                  : const <ContinuityGap>[],
            );
        // Auto-assign (user report 2026-10-19): resolve each episode group
        // against the project's live episodes — a group whose `Ep.:` number
        // already exists defaults to assign-EXISTING (no 409 dance), a
        // missing one keeps the create-new default (created during apply,
        // titled from the document's title-page heading). Resolve-optional:
        // ANY failure (offline, provider chain down, widget tests without a
        // bootstrap TLS override) keeps the create defaults — the backend
        // 409 recovery stays the backstop.
        if (context != null && context.projectId.isNotEmpty) {
          try {
            // Block-aware resolution (CodeRabbit review): without the job's
            // block the filter accepts every same-number episode in the
            // project — exactly the cross-block adoption the 403 loop was
            // made of. The anchor also drives the in-preview creation.
            final blockInfo = await ref.read(
              aiJobBlockInfoProvider(widget.jobId).future,
            );
            if (!mounted) return;
            if (blockInfo == null) return;
            final episodes = await ref
                .read(episodeRepositoryProvider)
                .listBySeries(context.projectId);
            if (!mounted) return;
            episodes.match((_) {}, (rows) {
              ref
                  .read(aiApplyControllerProvider(widget.jobId).notifier)
                  .resolveGroupDefaults(rows, jobBlockId: blockInfo.blockId);
            });
          } on Object {
            // Resolve is an optimization, never a gate.
          }
        }
        // In-preview episode CREATION (user request; found via the 294.pdf
        // empty-picker flow): every group still on a create target gets its
        // episode created RIGHT HERE, in the job's block — the reviewer
        // sees the episode exist before apply and the apply's cross-block
        // IDOR guard gets a valid context episode (a block with zero
        // episodes made apply unreachable before). Runs WITHOUT a remembered
        // context: the block anchor comes from the cached job row. Any
        // failure leaves the create-at-apply default; the backend 409
        // recovery stays the last backstop.
        try {
          // CodeRabbit review: a failed creation (offline, missing block
          // anchor, rejected create) used to fail silently — apply stayed
          // disabled with no explanation. Track any failure and surface the
          // same command error the "Ziel ändern" path uses, WITHOUT
          // overwriting an existing commandError (e.g.
          // ai_import.episode_number_other_block).
          var anyFailed = false;
          for (final groupRef in List.of(
            ref.read(aiApplyControllerProvider(widget.jobId)).groupRefs,
          )) {
            final target = ref
                .read(aiApplyControllerProvider(widget.jobId))
                .targetFor(groupRef);
            if (target is! CreateEpisodeGroupTarget) continue;
            final outcome = await ensureGroupEpisodeResolved(
              ref,
              widget.jobId,
              groupRef,
              target,
            );
            if (!mounted) return;
            // `superseded` (the reviewer re-pointed the group mid-flight) is
            // neither a failure nor ours to report any more.
            if (outcome == GroupResolution.failed) anyFailed = true;
          }
          if (anyFailed) {
            final current = ref.read(aiApplyControllerProvider(widget.jobId));
            if (current.commandError == null) {
              ref
                  .read(aiApplyControllerProvider(widget.jobId).notifier)
                  .setCommandError(
                    const ProblemError(code: 'ai_import.episode_create_failed'),
                  );
            }
          }
        } on Object {
          // Creation is an optimization, never a gate — create-at-apply
          // and the 409 recovery remain the fallbacks. A thrown error
          // (offline transport, disposed notifier) is ALSO a failure: mark
          // it so the reviewer gets the same explanation as a `false`
          // return, without overwriting an existing commandError. The
          // surface step is itself guarded — a disposed autoDispose
          // notifier must not turn the error handler into a new throw.
          try {
            final current = ref.read(aiApplyControllerProvider(widget.jobId));
            if (current.commandError == null) {
              ref
                  .read(aiApplyControllerProvider(widget.jobId).notifier)
                  .setCommandError(
                    const ProblemError(code: 'ai_import.episode_create_failed'),
                  );
            }
          } on Object {
            // Notifier gone — nothing left to explain to.
          }
        }
      }());
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        // AI-extracted banner (EU AI Act Art. 50, issue #538): the AI
        // framing precedes every typed payload. When Decision Model scores
        // are present (issue #723) the note frames the star ratings as
        // machine-evaluated review aids; when scores are absent the note
        // states the honest fact that the wire preview carries NO
        // machine-verified confidence values — per-row confidence chips
        // would be fabricated, so none render.
        Container(
          key: const Key('ai-preview-ai-banner'),
          margin: const EdgeInsets.only(bottom: 12),
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: Theme.of(context).colorScheme.tertiaryContainer,
            borderRadius: BorderRadius.circular(8),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Icon(
                    Icons.smart_toy_outlined,
                    color: Theme.of(context).colorScheme.tertiary,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      key: const Key('ai-preview-ai-banner-title'),
                      l10nOf(context).aiPreviewAiBanner,
                      style: const TextStyle(fontWeight: FontWeight.bold),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 4),
              Text(
                key: Key(
                  _hasAnyScore(payload)
                      ? 'ai-preview-ai-banner-note-scored'
                      : 'ai-preview-ai-banner-note',
                ),
                _hasAnyScore(payload)
                    ? l10nOf(context).aiPreviewAiNoteScored
                    : l10nOf(context).aiPreviewAiNote,
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ],
          ),
        ),
        _payloadHeader(context, payload),
        // The `ROLLEN` number legend of a schedule preview (issue #969): the
        // reference metadata the cast codes in the rows resolve against.
        // Collapsed by default and silent for an absent/empty map, so a
        // pre-`[P4]` stored preview renders exactly as before.
        if (payload is AiPreviewPayloadOneOf1)
          _CastLegendSection(
            entries:
                payload.data.castLegend?.values ??
                const <ScheduleLegendEntry>[],
          ),
        // Issue #827: what the SCRIPT states about its block, next to the block
        // this import writes into. The script value comes from the payload
        // itself (`ScriptContext.blockNumber`, persisted with the preview), so
        // it survives the job's progress being cleared on success; the target
        // is the job's own `target`.
        _PreviewBlockScope(
          jobId: widget.jobId,
          payloadBlock: _scriptBlockOf(payload),
        ),
        // Low-score review filter (issue #723): shown only when at least
        // one row carries a score — a filter over an all-null set would be
        // dead UI. Filtering is view-only; the apply payload is untouched.
        // Unscored payloads keep the plain 12px gap so the layout stays
        // byte-identical to the pre-#723 goldens.
        if (_hasAnyScore(payload)) ...[
          ..._filterChipBar(context, payload),
          const SizedBox(height: 12),
        ] else
          const SizedBox(height: 12),
        // The apply action FIRST (issue #581 UX): the reviewer reaches the
        // dispatch — context/picker, per-group target summary, review
        // acknowledgement — without scrolling past the whole preview list.
        // The rows (with their per-group headers and selectors) follow
        // below; the per-group summary lines in the apply card keep the EU
        // AI Act gate intact at the dispatch point.
        AiApplySection(
          jobId: widget.jobId,
          // The reviewed payload identity: a provider refresh delivers a NEW
          // response at the same element position, so the acknowledgement
          // must not carry over to the replacement rows (#538).
          reviewToken: widget.response,
        ),
        const SizedBox(height: 24),
        ..._payloadRows(context, payload),
      ],
    );
  }

  /// The block the SCRIPT states, read from the typed payload: only the script
  /// variant carries one (`ScriptContext.blockNumber`). Schedule and merged
  /// payloads have no script context — `null` is the honest answer, and the
  /// scope line then falls back to the job's progress or to the target-only
  /// wording.
  int? _scriptBlockOf(Object payload) => switch (payload) {
    AiPreviewPayloadOneOf() => payload.data.blockNumber,
    _ => null,
  };

  /// True when at least one preview row of [payload] carries a Decision
  /// Model score (issue #723) — gates the scored banner note and the
  /// filter chip bar (a filter over an all-null set is dead UI).
  bool _hasAnyScore(Object payload) => switch (payload) {
    AiPreviewPayloadOneOf() => payload.data.scenes.any(_rowHasScore),
    AiPreviewPayloadOneOf1() => payload.data.rows.any(
      (row) => row.shootingDayScore != null,
    ),
    AiPreviewPayloadOneOf2() => payload.data.scenes.any(_mergedHasScore),
    _ => false,
  };

  bool _rowHasScore(DraftScene scene) =>
      scene.sceneScore != null ||
      scene.synopsisScore != null ||
      scene.shootingDay?.score != null;

  /// The merged path carries the applied projection `SceneView` (no
  /// scene/synopsis scores on the wire) — only the schedule rows' day
  /// score is available there (issue #723, honest wire limitation).
  double? _mergedDayScore(MergedScene merged) {
    for (final row in merged.scheduleRows) {
      final score = row.shootingDayScore;
      if (score != null) return score;
    }
    return null;
  }

  bool _mergedHasScore(MergedScene merged) =>
      merged.scheduleRows.any((row) => row.shootingDayScore != null);

  /// The low-score predicate (`<= 3★`, design D3): at least one present
  /// score below the 3-star boundary. `null` scores never count as low.
  bool _rowIsLow(DraftScene scene) =>
      isLowAiScore(scene.sceneScore) ||
      isLowAiScore(scene.synopsisScore) ||
      isLowAiScore(scene.shootingDay?.score);

  bool _mergedIsLow(MergedScene merged) =>
      merged.scheduleRows.any((row) => isLowAiScore(row.shootingDayScore));

  /// The `All scenes (N)` / `Low score ≤ ★★★ (M)` chip bar (issue #723).
  /// Renders only when at least one row carries a score.
  List<Widget> _filterChipBar(BuildContext context, Object payload) {
    if (!_hasAnyScore(payload)) return const [];
    final (total, low) = switch (payload) {
      AiPreviewPayloadOneOf() => (
        payload.data.scenes.length,
        payload.data.scenes.where(_rowIsLow).length,
      ),
      AiPreviewPayloadOneOf1() => (
        payload.data.rows.length,
        payload.data.rows
            .where((row) => isLowAiScore(row.shootingDayScore))
            .length,
      ),
      AiPreviewPayloadOneOf2() => (
        payload.data.scenes.length,
        payload.data.scenes.where(_mergedIsLow).length,
      ),
      _ => (0, 0),
    };
    return [
      Row(
        key: const Key('ai-preview-filter-bar'),
        children: [
          FilterChip(
            key: const Key('ai-preview-filter-all'),
            label: Text(l10nOf(context).aiPreviewFilterAll('$total')),
            selected: !_lowScoreOnly,
            onSelected: (_) => setState(() => _lowScoreOnly = false),
          ),
          const SizedBox(width: 8),
          FilterChip(
            key: const Key('ai-preview-filter-low-score'),
            label: Text(l10nOf(context).aiPreviewFilterLowScore('$low')),
            selected: _lowScoreOnly,
            onSelected: (_) => setState(() => _lowScoreOnly = true),
          ),
        ],
      ),
    ];
  }

  Widget _payloadHeader(BuildContext context, Object payload) {
    final (title, subtitle) = _headerOf(context, payload);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          title,
          key: const Key('ai-preview-title'),
          style: const TextStyle(fontSize: 18, fontWeight: FontWeight.bold),
        ),
        if (subtitle.isNotEmpty)
          Text(subtitle, style: Theme.of(context).textTheme.bodySmall),
      ],
    );
  }

  (String, String) _headerOf(BuildContext context, Object payload) =>
      switch (payload) {
        AiPreviewPayloadOneOf() => (
          l10nOf(context).aiPreviewScriptTitle,
          _scriptSubtitle(l10nOf(context), payload.data),
        ),
        AiPreviewPayloadOneOf1() => (
          l10nOf(context).aiPreviewScheduleTitle,
          l10nOf(context)
              .aiPreviewScheduleSubtitle('${payload.data.rows.length}'),
        ),
        AiPreviewPayloadOneOf2() => (
          l10nOf(context).aiPreviewMergedTitle,
          l10nOf(context)
              .aiPreviewMergedSubtitle('${payload.data.scenes.length}'),
        ),
        _ => (l10nOf(context).aiPreviewFallbackTitle, ''),
      };

  /// The script-preview subtitle (issue #758).
  ///
  /// The row count alone let a 57-heading script that produced 4 model rows
  /// look like a 4-scene import. When the payload carries the server-derived
  /// reconciliation counters (`scenesDetected > 0`; `0` means "not recorded",
  /// e.g. a preview extracted before the counters existed), the subtitle also
  /// states what the DOCUMENT had versus what the model produced, and names
  /// the rows that had to be rebuilt from the document heading.
  String _scriptSubtitle(AppLocalizations l10n, ScriptContext data) {
    final base = l10n.aiPreviewScriptSubtitle('${data.scenes.length}');
    // All three counters are nullable on the wire: the generator models a
    // `serde(default)` field as optional, and a preview extracted before they
    // existed carries none. `null` means "not recorded", never zero.
    final detected = data.scenesDetected ?? 0;
    final extracted = data.scenesExtracted ?? 0;
    final synthesized = data.scenesSynthesized ?? 0;
    if (detected <= 0) return base;
    final reconciliation = l10n.aiPreviewScriptReconciliation(
      '$detected',
      '$extracted',
    );
    final rebuilt = synthesized > 0
        ? ' · ${l10n.aiPreviewScriptSynthesized('$synthesized')}'
        : '';
    return '$base · $reconciliation$rebuilt';
  }

  List<Widget> _payloadRows(
    BuildContext context,
    Object payload,
  ) => switch (payload) {
    // Script rows render GROUPED by their draft episode (issue #581): a
    // group header with the per-group target selector precedes the first
    // row of each group; unmarked rows render under the picked-target
    // header (the single-episode flow). The low-score filter (issue
    // #723) narrows the VISIBLE rows only — the apply controller keeps
    // the full set.
    AiPreviewPayloadOneOf() => [
      ..._scriptRowsGrouped(
        context,
        _lowScoreOnly
            ? payload.data.scenes.where(_rowIsLow).toList()
            : payload.data.scenes.toList(),
      ),
      for (final (index, uncertainty) in payload.data.uncertainties.indexed)
        // A piece the server dropped is reported here rather than vanishing:
        // the reviewer sees a MISSING entry with its reason slug
        // (`ungrounded_quote` / `unlisted_character`) instead of concluding the
        // script named no costuming. Its `kind` is `droppedRow`, which — unlike a
        // field ambiguity — does not block the apply (design D8), so it renders as
        // information, not as a gate error.
        //
        // Issue #745: a Pass-2 wardrobe gap whose candidates the script actually
        // supports renders as a one-tap picker instead; a gap without candidates
        // keeps this plain notice (never an invented option).
        _uncertaintyCard(context, index, uncertainty),
    ],
    AiPreviewPayloadOneOf1() => [
      // Pre-merge schedule rows are informative — the merge worker turns
      // them into actionable drafts; no decision chips on this shape.
      for (final row
          in (_lowScoreOnly
              ? payload.data.rows
                    .where((row) => isLowAiScore(row.shootingDayScore))
                    .toList()
              : payload.data.rows.toList()))
        _InfoRowCard(
          label: l10nOf(context).aiPreviewRowRef(
            row.rowRef,
            '${row.sceneNumber == null ? '' : 'Szene ${row.sceneNumber} · '}'
            '${row.shootingDayLabel ?? row.date?.toString() ?? l10nOf(context).aiPreviewUnscheduled}',
          ),
          dayScore: row.shootingDayScore,
          // The row's RESOLVED cast and its pick-up/insert suffix (issue
          // #969). A pre-merge schedule has no legend on screen next to it
          // otherwise, so the legend above these rows stays verifiable: an
          // unresolved code simply shows no chip.
          scheduleRow: row,
        ),
    ],
    AiPreviewPayloadOneOf2() => [
      for (final merged
          in (_lowScoreOnly
              ? payload.data.scenes.where(_mergedIsLow).toList()
              : payload.data.scenes.toList()))
        _PreviewRowCard(
          jobId: widget.jobId,
          draftRef: merged.scene.id,
          label: l10nOf(context).aiPreviewSceneWithSummary(
            '${merged.scene.sceneNumber ?? merged.scene.id}',
            '${merged.scene.summary == null ? '' : ' — ${merged.scene.summary}'}'
                '${l10nOf(context).aiPreviewScheduledRowCount('${merged.scheduleRows.length}')}',
          ),
          // Applied scene's set-shorthand mood (issue #721) — reinforcing
          // icons next to the visible text, display-only.
          mood: merged.scene.mood,
          // The merged path carries the applied projection `SceneView`, so
          // scene/synopsis scores are NOT on the wire here — only the day
          // score from the schedule rows (issue #723). Null renders nothing.
          dayScore: _mergedDayScore(merged),
          // The merge review's own metadata (issue #969): which cast codes
          // resolved on each schedule row, and whether a row is a pick-up or
          // insert shot of the scene (`300.37N`). A scene with two rows reads
          // as such instead of as a duplicate.
          scheduleRows: merged.scheduleRows,
        ),
      // Unmatched rows render as NON-actionable info cards — they are
      // excluded from the decisions and from one-tap accept-all (no
      // silent coercion into fabricated typed rows).
      for (final row in payload.data.unmatchedScheduleRows)
        _InfoRowCard(
          label: l10nOf(context).aiPreviewUnmatchedScheduleRow(row.rowRef),
          // A row the merge could not match still states what the schedule
          // itself resolved (issue #969) — the chips are read-only metadata,
          // never a suggestion that the row should have matched.
          scheduleRow: row,
        ),
      for (final scene in payload.data.unmatchedScriptScenes)
        _InfoRowCard(
          label: l10nOf(context).aiPreviewUnmatchedScriptScene(scene.id),
        ),
    ],
    _ => [_InfoRowCard(label: l10nOf(context).aiPreviewUnrecognizedShape)],
  };

  /// Script rows grouped by draft episode: a [_EpisodeGroupHeader] with the
  /// group's target selector is inserted before the first row of each
  /// group-run (document order — header repetitions in page headers are
  /// harmless, consecutive rows of one group cluster under one header).
  /// Rows without episode metadata cluster under the ungrouped header, which
  /// names the explicitly picked target episode — no selector there, the
  /// target lives in the apply card (the single-episode flow).
  /// Script rows in document order — WITHOUT the per-group headers: the
  /// episode-target area ("Ziel ändern") moved into the apply card right
  /// above the dispatch button (user UX request, 2026-10-19), so the target
  /// decisions sit where the apply happens, not scattered through the rows.
  List<Widget> _scriptRowsGrouped(
    BuildContext context,
    List<DraftScene> scenes,
  ) {
    final widgets = <Widget>[];
    for (final scene in scenes) {
      widgets.add(
        _PreviewRowCard(
          jobId: widget.jobId,
          draftRef: scene.draftRef,
          label: l10nOf(context).aiPreviewSceneWithSummary(
            '${scene.sceneNumber ?? '?'}',
            scene.summary == null ? '' : ' — ${scene.summary}',
          ),
          // The row's extracted shooting day (issue #706): display-only on
          // the row — the accept/reject decision lives in the apply card.
          shootingDay: scene.shootingDay,
          // The row's set-shorthand mood (issue #721) — reinforcing icons
          // next to the visible text, display-only.
          mood: scene.mood,
          // Decision Model scores (issue #723) — display-only stars;
          // null renders nothing (honest absence, never fabricated).
          sceneScore: scene.sceneScore,
          synopsisScore: scene.synopsisScore,
          dayScore: scene.shootingDay?.score,
          // Whether THIS row's own scoring request failed (issue #767). The
          // row then states the failure instead of leaving unexplained
          // empty space where the stars would be.
          scoringFailed: scene.scoring?.scoringFailed ?? false,
        ),
      );
    }
    return widgets;
  }

  /// One preview uncertainty card.
  ///
  /// A reviewer-selectable wardrobe gap (issue #745) renders the candidate
  /// picker; every other uncertainty keeps the plain notice whose note is
  /// rendered VERBATIM — it is server/model prose the client does not parse.
  /// The places where the wire carries a typed reason
  /// (`UnappliedOutfit.reason` on the apply result) are where localized copy is
  /// keyed instead.
  ///
  /// The gap is matched by its SOURCE INDEX, not by scene and note text: two
  /// uncertainties may legitimately repeat a note, and matching by content
  /// would render the same card — and the same widget key — twice.
  Widget _uncertaintyCard(
    BuildContext context,
    int index,
    Uncertainty uncertainty,
  ) {
    final gaps = ref
        .watch(aiApplyControllerProvider(widget.jobId))
        .continuityGaps;
    for (final gap in gaps) {
      if (gap.uncertaintyIndex == index) {
        return _ContinuityGapCard(jobId: widget.jobId, gap: gap);
      }
    }
    // The plain notice keeps its stable per-uncertainty key (issue #748): a
    // candidate-less wardrobe gap must be assertable on device WITHOUT matching
    // localized prose, and the const `ai-preview-info-row` key stays on the card
    // itself for the schedule-shape rows.
    return KeyedSubtree(
      key: Key('ai-preview-notice-$index'),
      child: _InfoRowCard(
        label: l10nOf(context)
            .aiPreviewUncertainty(uncertainty.field, uncertainty.note),
      ),
    );
  }

  /// The actionable rows (never the info cards): script scenes carry
  /// their `draft_ref`s; merged previews act on the merged scene ids.
  List<PreviewRow> _actionableRows(
    BuildContext context,
    Object payload,
  ) => switch (payload) {
    AiPreviewPayloadOneOf() => [
      for (final scene in payload.data.scenes)
        PreviewRow(
          draftRef: scene.draftRef,
          label: l10nOf(context).sceneTileLabel('${scene.sceneNumber ?? '?'}'),
          // The row's `Ep.:` marker (issue #581) — drives the group the row
          // belongs to and the pre-filled create-new target. `null` keeps the
          // single-episode flow.
          episode: scene.episode,
          // The row's extracted shooting day (issue #706). `null` leaves the
          // row unscheduled — correct, not a failure.
          shootingDay: scene.shootingDay,
          // `outfits` is null on a preview stored before the field existed:
          // not a failure, just a row with nothing to decide.
          outfits: [
            for (final (index, outfit)
                in (scene.outfits ?? <DraftOutfit>[]).indexed)
              PreviewOutfit(
                ordinal: index,
                characterName: outfit.characterName,
                name: outfit.name,
                sourceQuote: outfit.sourceQuote,
                // Issue #745: where the look came from, plus the Pass-2 payload
                // behind it (source row + scene number, confidence). `null` on
                // a pre-#745 stored preview — then no badge renders.
                origin: outfit.origin,
                provenance: outfit.provenance,
                pieces: [
                  for (final piece in outfit.pieces ?? <DraftPiece>[])
                    PreviewOutfitPiece(
                      name: piece.name,
                      categoryHint: piece.categoryHint,
                    ),
                ],
              ),
          ],
        ),
    ],
    AiPreviewPayloadOneOf2() => [
      for (final merged in payload.data.scenes)
        PreviewRow(
          draftRef: merged.scene.id,
          label: l10nOf(context)
              .sceneTileLabel('${merged.scene.sceneNumber ?? merged.scene.id}'),
        ),
    ],
    // Pre-merge schedule previews expose no actionable drafts yet.
    _ => const <PreviewRow>[],
  };
}

/// One actionable preview row: the verbatim `draft_ref` with its decision
/// chips (Create / Update / skip).
class _PreviewRowCard extends ConsumerWidget {
  const _PreviewRowCard({
    required this.jobId,
    required this.draftRef,
    required this.label,
    this.shootingDay,
    this.mood,
    this.sceneScore,
    this.synopsisScore,
    this.dayScore,
    this.scoringFailed = false,
    this.scheduleRows = const <ShootingScheduleRow>[],
  });

  final String jobId;
  final String draftRef;
  final String label;

  /// The row's Decision Model scores (issue #723) — display-only star
  /// ratings next to their visible labels. `null` renders nothing (the
  /// honest absence when no Decision Model ran; never fabricated).
  final double? sceneScore;
  final double? synopsisScore;
  final double? dayScore;

  /// `DecisionRubric.scoringFailed` of this row (issue #767): its own scoring
  /// request failed after the bounded retry, so its scores are honestly absent.
  /// The row says so instead of rendering nothing.
  final bool scoringFailed;

  /// The schedule rows the merge attached to this scene (issue #969). Each
  /// row's RESOLVED cast and its pick-up/insert shot suffix render as chips,
  /// so `300.37` + `300.37N` on one scene reads as two different shoots
  /// instead of a duplicate. Empty for the script variant.
  final Iterable<ShootingScheduleRow> scheduleRows;

  /// The row's extracted shooting day (issue #706) — display-only here;
  /// the accept/reject decision lives in the apply card. `null` on a
  /// preview stored before the field existed or a row without a day
  /// marker: both render without the day line (correct, not a failure).
  final DraftShootingDay? shootingDay;

  /// The row's set-shorthand mood (issue #721) — display-only, rendered
  /// with reinforcing icons next to the visible text. `null` on a preview
  /// stored before the field existed or a heading without a parsable
  /// time token: both render without the mood line (correct, not a failure).
  final String? mood;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(aiApplyControllerProvider(jobId));
    final controller = ref.read(aiApplyControllerProvider(jobId).notifier);
    RowDecision decision = const CreateDecision();
    for (final row in state.rows) {
      if (row.draftRef == draftRef) {
        decision = row.decision;
        break;
      }
    }
    return Card(
      key: Key('ai-preview-row-$draftRef'),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(label),
            // The scene score (issue #723): machine-evaluated star rating
            // next to its visible label — a review aid, never a decision.
            if (sceneScore != null)
              _ScoreLine(
                key: Key('ai-preview-row-scene-score-$draftRef'),
                label: l10nOf(context).aiPreviewSceneScore,
                score: sceneScore,
              ),
            // The synopsis (TL;DR) score (issue #723).
            if (synopsisScore != null)
              _ScoreLine(
                key: Key('ai-preview-row-synopsis-score-$draftRef'),
                label: l10nOf(context).aiPreviewSynopsisScore,
                score: synopsisScore,
              ),
            // The set-shorthand mood (issue #721): reinforcing icons next
            // to the visible text, so the reviewer can verify the heading
            // reading without opening the document.
            if (mood case final moodValue?)
              SceneMoodLabel(
                key: Key('ai-preview-row-mood-$draftRef'),
                mood: moodValue,
                textStyle: Theme.of(context).textTheme.bodySmall,
              ),
            // The extracted shooting day (issue #706): shown so the reviewer
            // can verify the day grouping without opening the document. The
            // verbatim marker text wins; the synthesized `Tag {n}` is the
            // fallback (mirrors `DraftShootingDay::display_label`).
            if (shootingDay != null &&
                (shootingDay!.number != null ||
                    (shootingDay!.label?.trim().isNotEmpty ?? false)))
              Row(
                key: Key('ai-preview-row-day-$draftRef'),
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Flexible(
                    child: Text(
                      l10nOf(context).aiPreviewShootingDay(
                        draftShootingDayLabel(shootingDay!),
                      ),
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ),
                  if (dayScore != null) ...[
                    const SizedBox(width: 8),
                    AiScoreStars(score: dayScore),
                  ],
                ],
              )
            else if (dayScore != null)
              _ScoreLine(
                key: Key('ai-preview-row-day-score-$draftRef'),
                label: l10nOf(context).aiPreviewShootingDayScore,
                score: dayScore,
              ),
            // A row whose scoring pass failed states the degradation once,
            // under its category lines — never a fabricated rating and never
            // silence (issue #767).
            if (scoringFailed) AiScoringFailedNote(draftRef: draftRef),
            // The merge review's own metadata (issue #969): which cast codes
            // resolved per schedule row and which row is a pick-up/insert
            // shot. Every chip is inert reference information — apply treats
            // all rows of a scene identically.
            _MergedScheduleRows(rows: scheduleRows),
            const SizedBox(height: 8),
            SegmentedButton<String>(
              key: Key('ai-row-decision-$draftRef'),
              segments: [
                ButtonSegment(
                  value: 'create',
                  label: Text(l10nOf(context).aiPreviewCreate),
                ),
                ButtonSegment(
                  value: 'update',
                  label: Text(l10nOf(context).aiPreviewUpdate),
                ),
                ButtonSegment(
                  value: 'skip',
                  label: Text(l10nOf(context).aiPreviewSkip),
                ),
              ],
              selected: {
                switch (decision) {
                  UpdateDecision() => 'update',
                  SkipDecision() => 'skip',
                  _ => 'create',
                },
              },
              onSelectionChanged: (selection) async {
                switch (selection.first) {
                  case 'create':
                    controller.decide(draftRef, const CreateDecision());
                  case 'skip':
                    controller.decide(draftRef, const SkipDecision());
                  case 'update':
                    // The Update target is picked from the episode's
                    // existing aggregates (ids + versions from the read
                    // DTOs — never invented).
                    final picked = await showExistingScenePicker(
                      context,
                      ref,
                      jobId,
                    );
                    if (picked != null) {
                      controller.decide(
                        draftRef,
                        UpdateDecision(
                          aggregateId: picked.id,
                          version: picked.version,
                        ),
                      );
                    }
                }
              },
            ),
            if (decision is UpdateDecision)
              Text(
                key: Key('ai-preview-row-picked-$draftRef'),
                l10nOf(context).aiPreviewUpdatesScene(
                  decision.aggregateId,
                  '${decision.version}',
                ),
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ..._pieceRows(context, state, controller),
          ],
        ),
      ),
    );
  }

  /// True when the row's source quote is the extraction's own evidence.
  ///
  /// A Pass-2 look (continued from an earlier scene, or inferred from the
  /// scene's context) quotes nothing by construction — the server leaves
  /// `source_quote` empty because there is no chunk to quote. Rendering that
  /// empty quote would read as if the script had stated the look (issue #745).
  bool _statesOwnQuote(DraftOutfitOrigin? origin) =>
      origin != DraftOutfitOrigin.continuedFromScene &&
      origin != DraftOutfitOrigin.inferredFromContext;

  /// The row's extracted outfits, each individually acceptable/rejectable,
  /// with the pieces the look decomposes into.
  ///
  /// The quoted source fragment is shown NEXT TO the outfit name on purpose:
  /// the reviewer must be able to verify the extraction against the script
  /// without opening the document (spec `ai-import`), and the server's grounding
  /// check only proves the quote exists — whether it is the right look is a
  /// human call. The pieces are read-only: the backend derives them from the
  /// grounded look, so the reviewer decides the look (spec
  /// `ai-costume-extraction`).
  List<Widget> _pieceRows(
    BuildContext context,
    AiApplyState state,
    AiApplyController controller,
  ) {
    PreviewRow? matched;
    for (final candidate in state.rows) {
      if (candidate.draftRef == draftRef) {
        matched = candidate;
        break;
      }
    }
    final outfits = matched?.outfits ?? const <PreviewOutfit>[];
    if (outfits.isEmpty) return const [];
    return [
      const SizedBox(height: 8),
      Text(
        key: Key('ai-preview-outfit-heading-$draftRef'),
        l10nOf(context).aiPreviewOutfitHeading('${outfits.length}'),
        style: Theme.of(context).textTheme.labelLarge,
      ),
      for (final outfit in outfits)
        Column(
          key: Key('ai-preview-outfit-$draftRef-${outfit.ordinal}'),
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Tooltip(
              message: l10nOf(context).aiPreviewOutfitToggleTooltip,
              child: CheckboxListTile(
                key: Key(
                  'ai-preview-outfit-toggle-$draftRef-${outfit.ordinal}',
                ),
                controlAffinity: ListTileControlAffinity.leading,
                dense: true,
                contentPadding: EdgeInsets.zero,
                value: outfit.accepted,
                onChanged: (value) => controller.decideOutfit(
                  draftRef,
                  outfit.ordinal,
                  value ?? true,
                ),
                title: Text(
                  l10nOf(context)
                      .aiPreviewOutfitFor(outfit.characterName, outfit.name),
                ),
                subtitle: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    // Issue #745: where the look came from (Pass-1 quote vs.
                    // Pass-2 continuation/inference). `null` origin (a stored
                    // pre-#745 preview) renders NO badge — no invented
                    // attribution.
                    if (outfit.origin case final origin?)
                      _OutfitOriginBadge(
                        key: Key(
                          'ai-preview-outfit-origin-$draftRef-${outfit.ordinal}',
                        ),
                        origin: origin,
                        provenance: outfit.provenance,
                      ),
                    if (_statesOwnQuote(outfit.origin))
                      Text(
                        // The quote is read-only evidence, never an editable
                        // value: it is what the server's grounding check verified
                        // against the chunk. Showing it NEXT TO the look is what
                        // lets the reviewer verify the extraction without opening
                        // the document (spec `ai-import`).
                        //
                        // A Pass-2 row quotes NOTHING (there is no chunk to
                        // quote): rendering its empty quote would read as if the
                        // script had stated the look.
                        l10nOf(context)
                            .aiPreviewOutfitQuote(outfit.sourceQuote),
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                    if (outfit.pieces.isNotEmpty)
                      Text(
                        key: Key(
                          'ai-preview-outfit-pieces-$draftRef-${outfit.ordinal}',
                        ),
                        l10nOf(context).aiPreviewOutfitPieces(
                          outfit.pieces
                              .map(
                                (piece) => piece.categoryHint == null
                                    ? piece.name
                                    : '${piece.name} (${piece.categoryHint})',
                              )
                              .join(', '),
                        ),
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                  ],
                ),
              ),
            ),
            if (!outfit.accepted)
              Text(
                key: Key(
                  'ai-preview-outfit-rejected-$draftRef-${outfit.ordinal}',
                ),
                l10nOf(context).aiPreviewOutfitRejectedStatus,
                style: TextStyle(
                  color: Theme.of(context).colorScheme.error,
                  fontSize: 12,
                ),
              ),
          ],
        ),
    ];
  }
}

/// One labeled score line: the visible category label plus the star
/// rating (issue #723).
class _ScoreLine extends StatelessWidget {
  const _ScoreLine({required this.label, required this.score, super.key});

  final String label;
  final double? score;

  @override
  Widget build(BuildContext context) => Row(
    mainAxisSize: MainAxisSize.min,
    children: [
      Text(label, style: Theme.of(context).textTheme.bodySmall),
      const SizedBox(width: 6),
      AiScoreStars(score: score),
    ],
  );
}

/// The per-group episode header (issue #581). Grouped rows get the draft
/// episode label from the `Ep.:` marker, the group's CURRENT target, and the
/// change affordance. The ungrouped variant (`groupRef == null`) names the
/// explicitly picked target episode and offers NO selector — those rows
/// follow the apply card's single-episode target (the backward-compatible
/// flow).
class _InfoRowCard extends StatelessWidget {
  const _InfoRowCard({required this.label, this.dayScore, this.scheduleRow});

  final String label;

  /// The row's day-assignment score (issue #723) — stars on schedule
  /// info cards; `null` renders nothing.
  final double? dayScore;

  /// The schedule row this card renders (issue #969). Its resolved cast and
  /// its pick-up/insert shot suffix render as chips under the label; `null`
  /// for the cards that ARE not schedule rows (uncertainty notices,
  /// unmatched script scenes).
  final ShootingScheduleRow? scheduleRow;

  @override
  Widget build(BuildContext context) {
    final row = scheduleRow;
    return Card(
      key: const Key('ai-preview-info-row'),
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(label, style: Theme.of(context).textTheme.bodySmall),
            if (dayScore != null) ...[
              const SizedBox(height: 4),
              AiScoreStars(score: dayScore),
            ],
            if (row != null && _rowSurfacesMetadata(row)) ...[
              const SizedBox(height: AppSpacing.space4),
              Wrap(
                spacing: AppSpacing.space4,
                runSpacing: AppSpacing.space4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: _scheduleRowChips(row),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

/// A merged scene's schedule rows that carry review metadata (issue #969).
///
/// One line per row that has something to state: the row's verbatim reference,
/// its pick-up/insert suffix chip and its resolved cast pills. A row whose
/// codes all failed to resolve (the server drops unknown codes, ADR-041 `D6`)
/// and that carries no suffix renders NOTHING — it is not an error state, so
/// no warning is invented (same doctrine as an absent `summary`).
class _MergedScheduleRows extends StatelessWidget {
  const _MergedScheduleRows({required this.rows});

  final Iterable<ShootingScheduleRow> rows;

  @override
  Widget build(BuildContext context) {
    final surfaced = [
      for (final row in rows)
        if (_rowSurfacesMetadata(row)) row,
    ];
    if (surfaced.isEmpty) return const SizedBox.shrink();
    final style = Theme.of(context).textTheme.bodySmall;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        for (final row in surfaced)
          Padding(
            padding: const EdgeInsets.only(top: AppSpacing.space4),
            // A Wrap, not a Row: one verbatim row reference plus several cast
            // pills has to reflow on a narrow phone instead of overflowing.
            child: Wrap(
              spacing: AppSpacing.space4,
              runSpacing: AppSpacing.space4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  row.rowRef,
                  key: Key('ai-preview-shoot-row-${row.rowRef}'),
                  style: style,
                ),
                ..._scheduleRowChips(row),
              ],
            ),
          ),
      ],
    );
  }
}

/// The schedule's `ROLLEN` number legend (`ShootingSchedule.castLegend`),
/// collapsed by default (issue #969).
///
/// A schedule page carries ~35 entries, so an expanded legend above the rows
/// would bury the payload it explains; the collapsed tile still states that a
/// legend exists and how many entries it holds. An EMPTY or absent map renders
/// nothing at all — a pre-`[P4]` stored preview carries no legend, and a “no
/// legend” placeholder would invent an error state that does not exist (the
/// same noise-suppression doctrine as `summary == null`).
class _CastLegendSection extends StatelessWidget {
  const _CastLegendSection({required this.entries});

  /// The legend entries as they arrive on the wire, keyed by cast code; the
  /// ORDER is the display order the client derives (numeric codes ascending).
  final Iterable<ScheduleLegendEntry> entries;

  @override
  Widget build(BuildContext context) {
    final sorted = _sortedLegendEntries(entries);
    if (sorted.isEmpty) return const SizedBox.shrink();
    final l10n = l10nOf(context);
    return Padding(
      padding: const EdgeInsets.only(top: AppSpacing.space8),
      child: Card(
        key: const Key('ai-preview-cast-legend'),
        child: ExpansionTile(
          key: const Key('ai-preview-cast-legend-tile'),
          // Collapsed by default: reference metadata, not the payload.
          initiallyExpanded: false,
          title: Text(
            l10n.aiPreviewCastLegendTitle(sorted.length),
            style: Theme.of(context).textTheme.titleSmall,
          ),
          subtitle: Text(
            l10n.aiPreviewCastLegendHint,
            style: Theme.of(context).textTheme.bodySmall,
          ),
          children: [
            for (final entry in sorted)
              _CastLegendEntryRow(
                key: Key('ai-preview-cast-legend-entry-${entry.code}'),
                entry: entry,
              ),
          ],
        ),
      ),
    );
  }
}

/// One `code → name (+ role modifier)` legend line (issue #969).
///
/// The code renders in tabular figures so a list of numbers stays scannable;
/// the modifier is a badge rather than a suffix of the name, because the same
/// modifier vocabulary also badges the ROWS' resolved cast.
class _CastLegendEntryRow extends StatelessWidget {
  const _CastLegendEntryRow({required this.entry, super.key});

  final ScheduleLegendEntry entry;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final modifier = entry.modifier;
    final modifierLabel = _roleModifierLabel(l10nOf(context), modifier);
    return Padding(
      padding: const EdgeInsets.symmetric(
        horizontal: AppSpacing.space16,
        vertical: AppSpacing.space4,
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          ConstrainedBox(
            // A token, not a magic width: the column only has to fit 4-digit
            // codes, and the name column absorbs the rest.
            constraints: const BoxConstraints(minWidth: AppSpacing.space32),
            child: Text(
              entry.code,
              style: theme.textTheme.bodyMedium?.copyWith(
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
            ),
          ),
          const SizedBox(width: AppSpacing.space8),
          Expanded(
            child: Text(entry.characterName, style: theme.textTheme.bodyMedium),
          ),
          if (modifier != null && modifierLabel != null) ...[
            const SizedBox(width: AppSpacing.space8),
            _RoleModifierBadge(modifier: modifier),
          ],
        ],
      ),
    );
  }
}

/// One resolved cast member of a schedule row (issue #969): the character name
/// the code resolved to, plus its role modifier when the schedule stated one.
///
/// A member whose code did NOT resolve never reaches the client (the server
/// drops unknown codes, ADR-041 `D6`), so an empty row renders no pill instead
/// of an “unknown cast” warning.
class _CastPill extends StatelessWidget {
  const _CastPill({required this.member, super.key});

  final ScheduleCastMember member;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final modifier = member.modifier;
    final stated = _roleModifierLabel(l10nOf(context), modifier) != null;
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        // Flexible, not a bare Container: the pill is a `Wrap` child, so it
        // receives the line width as a bounded maxWidth — a long character
        // name (or enlarged text) must WRAP here instead of concealing the
        // modifier badge that follows it. `FlexFit.loose` keeps a short name
        // at its intrinsic width, i.e. the compact pill, and lets the badge
        // keep the width it needs before the name claims the rest.
        Flexible(
          child: Container(
            padding: const EdgeInsets.symmetric(
              horizontal: AppSpacing.space8,
              vertical: AppSpacing.space2,
            ),
            decoration: BoxDecoration(
              color: scheme.surfaceContainerHighest,
              borderRadius: BorderRadius.circular(999),
            ),
            child: Text(
              member.characterName,
              style: theme.textTheme.labelSmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
          ),
        ),
        if (modifier != null && stated) ...[
          const SizedBox(width: AppSpacing.space4),
          _RoleModifierBadge(modifier: modifier),
        ],
      ],
    );
  }
}

/// The production role modifier the schedule stated for a cast code (`Dummy`,
/// `Nur Stimme`, `(OT)`) — the SAME vocabulary the extraction prompt uses.
///
/// `none`, an absent modifier and an unknown future value all state NOTHING:
/// the client never invents a modifier it did not receive.
class _RoleModifierBadge extends StatelessWidget {
  const _RoleModifierBadge({required this.modifier});

  final ScheduleRoleModifier modifier;

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    final label = _roleModifierLabel(l10n, modifier);
    if (label == null) return const SizedBox.shrink();
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    // Distinct and CONSISTENT per modifier, from M3 container roles only: each
    // `on*Container` pair is designed to pass AA in light AND dark.
    final (background, foreground) = switch (modifier) {
      ScheduleRoleModifier.dummy => (
        scheme.secondaryContainer,
        scheme.onSecondaryContainer,
      ),
      ScheduleRoleModifier.voiceOnly => (
        scheme.tertiaryContainer,
        scheme.onTertiaryContainer,
      ),
      ScheduleRoleModifier.extraOt => (
        scheme.primaryContainer,
        scheme.onPrimaryContainer,
      ),
      _ => (scheme.surfaceContainerHighest, scheme.onSurfaceVariant),
    };
    return Semantics(
      // The badge states the modifier AND its meaning: the container colour is
      // reinforcement, never the only carrier of the information.
      label: l10n.aiPreviewRoleModifierSemantics(label),
      excludeSemantics: true,
      child: Container(
        padding: const EdgeInsets.symmetric(
          horizontal: AppSpacing.space8,
          vertical: AppSpacing.space2,
        ),
        decoration: BoxDecoration(
          color: background,
          borderRadius: BorderRadius.circular(999),
        ),
        child: Text(
          label,
          style: theme.textTheme.labelSmall?.copyWith(color: foreground),
        ),
      ),
    );
  }
}

/// The pick-up/insert marker of a schedule row (issue #969): the suffix the
/// SCHEDULE stated (`300.37N` → `N`), rendered verbatim next to its row.
///
/// Informational only — apply treats `300.37` and `300.37N` identically. The
/// suffix alone is cryptic, so the chip carries a screen-reader label that
/// names what it means.
class _ShotSuffixChip extends StatelessWidget {
  const _ShotSuffixChip({required this.suffix, super.key});

  /// The verbatim suffix from `ShootingScheduleRow.shotSuffix`.
  final String suffix;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Semantics(
      label: l10nOf(context).aiPreviewShotSuffixSemantics(suffix),
      excludeSemantics: true,
      child: Container(
        padding: const EdgeInsets.symmetric(
          horizontal: AppSpacing.space8,
          vertical: AppSpacing.space2,
        ),
        decoration: BoxDecoration(
          // Outlined rather than filled: the suffix marks a DIFFERENT shoot of
          // the same scene, not a severity of its own.
          border: Border.all(color: scheme.outline),
          borderRadius: BorderRadius.circular(999),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.replay, size: 12, color: scheme.onSurfaceVariant),
            const SizedBox(width: AppSpacing.space2),
            Text(
              suffix,
              style: theme.textTheme.labelSmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The localized production label of a role modifier, or `null` when the wire
/// states none (`none`, absent, or a value this client does not know).
String? _roleModifierLabel(
  AppLocalizations l10n,
  ScheduleRoleModifier? modifier,
) => switch (modifier) {
  ScheduleRoleModifier.dummy => l10n.aiPreviewRoleModifierDummy,
  ScheduleRoleModifier.voiceOnly => l10n.aiPreviewRoleModifierVoiceOnly,
  ScheduleRoleModifier.extraOt => l10n.aiPreviewRoleModifierExtraOt,
  _ => null,
};

/// The verbatim shot suffix of [row], or `null` when it states none. A blank
/// suffix is absence, never an empty chip.
String? _shotSuffixOf(ShootingScheduleRow row) {
  final suffix = row.shotSuffix?.trim();
  return (suffix == null || suffix.isEmpty) ? null : suffix;
}

/// The cast members [row] actually resolved, in wire order. A member without a
/// name is dropped rather than rendered as an empty pill.
List<ScheduleCastMember> _castRefsOf(ShootingScheduleRow row) {
  final refs = row.castRefs;
  if (refs == null) return const <ScheduleCastMember>[];
  return [
    for (final member in refs)
      if (member.characterName.trim().isNotEmpty) member,
  ];
}

/// True when [row] has anything the review surfaces about it: a resolved cast
/// member or a pick-up/insert suffix (issue #969).
bool _rowSurfacesMetadata(ShootingScheduleRow row) =>
    _shotSuffixOf(row) != null || _castRefsOf(row).isNotEmpty;

/// The chips of ONE schedule row, flattened for a [Wrap].
List<Widget> _scheduleRowChips(ShootingScheduleRow row) {
  final suffix = _shotSuffixOf(row);
  return [
    if (suffix != null)
      _ShotSuffixChip(
        key: Key('ai-preview-shot-suffix-${row.rowRef}'),
        suffix: suffix,
      ),
    for (final member in _castRefsOf(row))
      _CastPill(
        key: Key('ai-preview-cast-ref-${row.rowRef}-${member.code}'),
        member: member,
      ),
  ];
}

/// The legend entries in display order: numeric codes ascending, then any
/// non-numeric code alphabetically. The wire map is keyed by code, so without
/// this the order would be insertion order — unreadable for a ~35-entry list.
List<ScheduleLegendEntry> _sortedLegendEntries(
  Iterable<ScheduleLegendEntry> entries,
) {
  final sorted = entries.toList();
  sorted.sort((a, b) {
    final left = int.tryParse(a.code);
    final right = int.tryParse(b.code);
    if (left != null && right != null && left != right) {
      return left.compareTo(right);
    }
    if ((left == null) != (right == null)) return left == null ? 1 : -1;
    return a.code.compareTo(b.code);
  });
  return sorted;
}

/// The per-row outfit provenance badge (OpenSpec
/// `ai-import-decision-outfit-continuity`, issue #745).
///
/// ONE localized label per `DraftOutfitOrigin`: a Pass-1 look was quoted from
/// the script or derived from it, a Pass-2 look continues an earlier scene's
/// wardrobe (naming that scene when the wire knows its number) or was inferred
/// from the scene's own context. An absent origin renders NOTHING (a preview
/// stored before the field existed has no attribution to state), and an
/// unrecognized future value degrades to nothing for the same reason — the
/// client never invents provenance.
class _OutfitOriginBadge extends StatelessWidget {
  const _OutfitOriginBadge({required this.origin, this.provenance, super.key});

  final DraftOutfitOrigin origin;

  /// The Pass-2 payload behind [origin] (source scene + confidence); `null`
  /// for every Pass-1 row.
  final DraftOutfitProvenance? provenance;

  @override
  Widget build(BuildContext context) {
    final l10n = l10nOf(context);
    final (icon, label) = switch (origin) {
      DraftOutfitOrigin.explicitQuote => (
        Icons.format_quote,
        l10n.aiPreviewOutfitOriginExplicit,
      ),
      DraftOutfitOrigin.derived => (
        Icons.auto_awesome_outlined,
        l10n.aiPreviewOutfitOriginDerived,
      ),
      DraftOutfitOrigin.continuedFromScene => (
        Icons.link,
        switch (provenance?.sourceSceneNumber) {
          final number? => l10n.aiPreviewOutfitOriginContinued('$number'),
          null => l10n.aiPreviewOutfitOriginContinuedNoScene,
        },
      ),
      DraftOutfitOrigin.inferredFromContext => (
        Icons.insights_outlined,
        l10n.aiPreviewOutfitOriginInferred,
      ),
      _ => (null, null),
    };
    if (icon == null || label == null) return const SizedBox.shrink();
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.only(bottom: 2),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
        decoration: BoxDecoration(
          color: scheme.tertiaryContainer,
          borderRadius: BorderRadius.circular(999),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(icon, size: 12, color: scheme.tertiary),
            const SizedBox(width: 2),
            Text(
              label,
              style: TextStyle(fontSize: 11, color: scheme.onTertiaryContainer),
            ),
          ],
        ),
      ),
    );
  }
}

/// One reviewer-selectable wardrobe gap (issue #745): the server's note
/// rendered verbatim, plus ONE chip per candidate the SCRIPT actually supports
/// and an explicit "leave the scene without a look" chip.
///
/// The picks are the script-grounded options only — a gap the server could
/// derive nothing for renders the plain notice instead, so an invented look is
/// never on offer (design D4 of `ai-import-decision-outfit-continuity`).
class _ContinuityGapCard extends ConsumerWidget {
  const _ContinuityGapCard({required this.jobId, required this.gap});

  final String jobId;
  final ContinuityGap gap;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l10n = l10nOf(context);
    final scheme = Theme.of(context).colorScheme;
    final state = ref.watch(aiApplyControllerProvider(jobId));
    final controller = ref.read(aiApplyControllerProvider(jobId).notifier);
    final picked = state.candidateFor(gap);
    final keyBase = '${gap.sceneIndex}-${gap.characterIdentity}';
    final sceneLabel = gap.sceneNumber == null ? '?' : '${gap.sceneNumber}';

    return Card(
      key: Key('ai-preview-gap-$keyBase'),
      color: scheme.surfaceContainerHighest,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              key: Key('ai-preview-gap-title-$keyBase'),
              l10n.aiPreviewContinuityGapTitle(gap.characterName, sceneLabel),
              style: Theme.of(context).textTheme.labelLarge,
            ),
            // The server's own note: prose the client renders but never parses.
            Text(gap.note, style: Theme.of(context).textTheme.bodySmall),
            const SizedBox(height: 4),
            Text(
              l10n.aiPreviewContinuityGapPrompt,
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 4),
            Wrap(
              spacing: 8,
              runSpacing: 4,
              children: [
                for (final candidate in gap.candidates)
                  ChoiceChip(
                    key: Key(
                      'ai-preview-gap-pick-$keyBase-'
                      '${_candidateSlug(candidate.origin)}',
                    ),
                    label: Text(
                      '${_candidateLabel(l10n, candidate)} · '
                      '${l10n.aiPreviewContinuityCandidateConfidence(_percent(candidate.confidence))}',
                    ),
                    selected: picked == _candidateKind(candidate.origin),
                    onSelected: (_) => controller.decideContinuityGap(
                      gap,
                      _candidateKind(candidate.origin),
                    ),
                  ),
                ChoiceChip(
                  key: Key('ai-preview-gap-pick-$keyBase-empty'),
                  label: Text(l10n.aiPreviewContinuityKeepEmpty),
                  selected: picked == null,
                  onSelected: (_) => controller.decideContinuityGap(gap, null),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  /// The wire selection value of a candidate's origin — `null` for an origin
  /// that is not a selectable candidate kind (never fabricated).
  OutfitContinuityCandidate? _candidateKind(
    DraftOutfitOrigin origin,
  ) => switch (origin) {
    DraftOutfitOrigin.continuedFromScene => OutfitContinuityCandidate.continued,
    DraftOutfitOrigin.inferredFromContext => OutfitContinuityCandidate.inferred,
    _ => null,
  };

  String _candidateSlug(DraftOutfitOrigin origin) => switch (origin) {
    DraftOutfitOrigin.continuedFromScene => 'continued',
    DraftOutfitOrigin.inferredFromContext => 'inferred',
    _ => 'unknown',
  };

  String _candidateLabel(
    AppLocalizations l10n,
    DraftOutfitCandidate candidate,
  ) => switch (candidate.origin) {
    DraftOutfitOrigin.continuedFromScene =>
      l10n.aiPreviewContinuityCandidateContinued(candidate.name),
    _ => l10n.aiPreviewContinuityCandidateInferred(candidate.name),
  };

  /// The candidate's confidence as a whole percentage (the Decision Model's
  /// calibrated probability; never re-invented, only rounded for display).
  String _percent(double confidence) => '${(confidence * 100).round()}';
}

/// The script-block scope line (issue #827): the block the SCRIPT states next
/// to the block this import writes into.
///
/// Three honest renderings, never a blank field:
///
/// - both values known and equal → one line naming each ("Skript: Block 2 ·
///   Importziel: Block 2");
/// - both known and DIFFERENT → a warning banner, non-blocking at this stage.
///   It is the strongest early hint that the document is being imported into
///   the wrong block; the apply's cross-block guard stays authoritative;
/// - the script states none → the import target is shown as the ASSOCIATED
///   block with explicit wording ("aus dem Importziel übernommen"), so the
///   reviewer still learns where the rows land.
///
/// The script value prefers the payload (`ScriptContext.blockNumber`, stored
/// with the preview) over the live progress — `mark_succeeded` clears the
/// progress, and the preview is reached exactly then. A merged/schedule payload
/// carries no script context, so there only the target is known.
///
/// The job read is a third axis (CodeRabbit review): `loading` renders nothing
/// (the line appears with the value), a `error` names only the script's block
/// and calls the target UNKNOWN, and `data` with a null target is the one case
/// that may say "not recorded".
class _PreviewBlockScope extends ConsumerWidget {
  const _PreviewBlockScope({required this.jobId, required this.payloadBlock});

  final String jobId;
  final int? payloadBlock;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final read = ref.watch(aiJobBlockScopeProvider(jobId));
    final loaded = read.value;
    final l10n = l10nOf(context);
    final scheme = Theme.of(context).colorScheme;

    // Review of #857: the attach actions must NOT depend on the summary line.
    // A block-less SCHEDULE preview has neither a script block nor a target
    // block, so every "nothing to say" early return used to hide the only way
    // to name a target — and the apply could never leave its disabled state.
    //
    // A read that has not answered yet is not a job that recorded no target:
    // while it is in flight nothing renders (it appears with the value), and a
    // FAILED read names the script's block with the target explicitly UNKNOWN —
    // never the "not recorded" wording, which is the `data`-with-null-target
    // case.
    final ScriptBlockScope scope;
    Widget? summary;
    if (loaded == null) {
      if (read.isLoading) return const SizedBox.shrink();
      if (payloadBlock == null) return const SizedBox.shrink();
      scope = ScriptBlockScope(scriptBlockNumber: payloadBlock);
      summary = Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Text(
          l10n.aiPreviewBlockScopeUnknownTarget('$payloadBlock'),
          key: const Key('ai-preview-block-scope'),
          style: Theme.of(context).textTheme.bodySmall,
        ),
      );
    } else {
      scope = ScriptBlockScope(
        scriptBlockNumber: payloadBlock ?? loaded.scriptBlockNumber,
        targetBlockNumber: loaded.targetBlockNumber,
        // The rebuilt scope must keep what the source carried, or the actions
        // below think the job never had a target season (review of #857).
        targetSeasonId: loaded.targetSeasonId,
        applied: loaded.applied,
      );
      final associated = scope.associatedBlockNumber;
      if (scope.mismatch) {
        summary = Container(
          key: const Key('ai-preview-block-scope-mismatch'),
          margin: const EdgeInsets.only(top: 8),
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: scheme.errorContainer,
            borderRadius: BorderRadius.circular(8),
          ),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(Icons.warning_amber_outlined, color: scheme.error),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  key: const Key('ai-preview-block-scope-mismatch-text'),
                  l10n.aiPreviewBlockScopeMismatch(
                    '${scope.scriptBlockNumber}',
                    '${scope.targetBlockNumber}',
                  ),
                  style: TextStyle(color: scheme.onErrorContainer),
                ),
              ),
            ],
          ),
        );
      } else if (associated != null) {
        final String line;
        if (scope.scriptStatesBlock && scope.targetBlockNumber != null) {
          line = l10n.aiPreviewBlockScope(
            '${scope.scriptBlockNumber}',
            '${scope.targetBlockNumber}',
          );
        } else if (scope.scriptStatesBlock) {
          line = l10n.aiPreviewBlockScopeScriptOnly(
            '${scope.scriptBlockNumber}',
          );
        } else {
          line = l10n.aiPreviewBlockScopeTargetOnly('$associated');
        }
        summary = Padding(
          padding: const EdgeInsets.only(top: 8),
          child: Text(
            line,
            key: const Key('ai-preview-block-scope'),
            style: Theme.of(context).textTheme.bodySmall,
          ),
        );
      }
    }

    // The actions render themselves (or nothing): keeping a second predicate
    // here would duplicate the decision and could drift from it.
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        ?summary,
        _PreviewTargetActions(jobId: jobId, scope: scope),
      ],
    );
  }
}

/// The late target attach of a **block-less** import (issue #829).
///
/// Shown only while the job has no target block yet: the reviewer then takes
/// the block the script states (`ScriptContext.blockNumber`, #827), creates it
/// when the target season does not have it, or picks any block of that season by
/// hand. Every path goes through the ONE seam — `PUT /v1/ai-import/jobs/{id}/target`
/// — so the block this card renders, the value the apply guard compares against
/// and the value the job view reports cannot differ.
///
/// Deliberately NOT an affordance on the submit screen: before extraction the
/// script's block is unknown, so offering "take it from the script" there would
/// be a promise the app cannot keep.
///
/// The card freezes once a preview group points at an EXISTING episode (the
/// client half of design D5): that episode id is bound to a block, so moving the
/// target afterwards would make the apply's cross-block guard refuse work the
/// reviewer already did. The server's backstop for the same rule is the
/// applied-job refusal; this one is the honest pre-emptive narrative.
class _PreviewTargetActions extends ConsumerStatefulWidget {
  const _PreviewTargetActions({required this.jobId, required this.scope});

  final String jobId;
  final ScriptBlockScope scope;

  @override
  ConsumerState<_PreviewTargetActions> createState() =>
      _PreviewTargetActionsState();
}

class _PreviewTargetActionsState extends ConsumerState<_PreviewTargetActions> {
  bool _busy = false;

  /// One adoption attempt per card lifetime (see [_scheduleAutoAdopt]).
  bool _autoAttempted = false;

  Future<void> _attach(String blockId) async {
    setState(() => _busy = true);
    final repo = ref.read(aiImportRepositoryProvider);
    final result = await repo.attachTarget(widget.jobId, blockId: blockId);
    if (!mounted) return;
    setState(() => _busy = false);
    final error = result.match((err) => err, (_) => null);
    if (error != null) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          key: const Key('ai-preview-target-attach-error'),
          content: Text(aiUploadErrorCopy(l10nOf(context), error)),
        ),
      );
      return;
    }
    // The job read and the block anchor are both stale now: the attach response
    // was cached, so re-reading is a cache hit, and the in-preview episode
    // creation becomes available with the new block.
    ref.invalidate(aiJobBlockScopeProvider(widget.jobId));
    ref.invalidate(aiJobBlockInfoProvider(widget.jobId));
  }

  /// The zero-tap adoption of the script's block (follow-up to #829).
  ///
  /// The review of #857 kept the adoption behind a tap, and a block-less import
  /// that never got a target ended in the apply's `409 ai-import.target-missing`
  /// — the refusal this card exists to pre-empt. So as soon as the card knows
  /// BOTH the script's block (#827) and the target season's block list, it
  /// adopts on its own: the block carrying that number when one exists,
  /// otherwise a block created with the script's number (and no dates — the
  /// script states none, and inventing a shooting window would be a fabricated
  /// fact the block list would then show).
  ///
  /// Exactly ONE attempt: a failed attach/create keeps the manual affordances
  /// and their code-keyed error, but never retries in a loop.
  void _scheduleAutoAdopt(int number, BlockView? match) {
    if (_autoAttempted || _busy) return;
    _autoAttempted = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      unawaited(_autoAdopt(number, match));
    });
  }

  Future<void> _autoAdopt(int number, BlockView? match) async {
    if (match != null) {
      await _attach(match.id);
      return;
    }
    setState(() => _busy = true);
    final seasonId = widget.scope.targetSeasonId!;
    final season = await ref.read(aiImportSeasonViewProvider(seasonId).future);
    if (!mounted) return;
    if (season == null) {
      // The shared form pre-fills its ids from the season row; an unreadable
      // row cannot be created against, so the manual action reports it.
      setState(() => _busy = false);
      return;
    }
    final created = await ref
        .read(blocksControllerProvider(seasonId).notifier)
        .create(season: season, number: number);
    if (!mounted) return;
    setState(() => _busy = false);
    final blockId = created.match((_) => null, (ack) => ack.id);
    // A failed create already renders the blocks screen's code-keyed banner via
    // the controller; the manual affordances stay as the retry.
    if (blockId == null) return;
    ref.invalidate(blocksListFetchProvider(seasonId));
    await _attach(blockId);
  }

  /// The picker's outcome: a block to attach, or "create one first".
  ///
  /// A sentinel rather than `null`, because `null` already means "the sheet was
  /// dismissed" — conflating the two made the create row close the sheet and do
  /// nothing (review finding).
  static const _createSentinel = 'create';

  Future<void> _pick() async {
    // A manual choice wins over the silent adoption: once the reviewer opens the
    // picker, the card stops adopting on its own (a retry that turns the block
    // list from failed to loaded would otherwise take the decision back).
    _autoAttempted = true;
    final seasonId = widget.scope.targetSeasonId!;
    // `ref.read(...future)`, not `ref.watch`: this runs from a tap, and watching
    // outside `build` is unsupported (it asserts in debug builds, which made the
    // sheet impossible to open — review finding).
    final List<BlockView> blocks;
    try {
      final fetch = await ref.read(blocksListFetchProvider(seasonId).future);
      if (!mounted) return;
      // CodeRabbit review of #857: a FAILED list used to open the picker EMPTY,
      // which reads exactly like a season that has no block yet — the reviewer
      // could not pick and was never told why. The picker opens only on a list
      // the client actually holds; a failure says so and offers the retry.
      final failed = fetch.match((error) => error, (_) => null);
      if (failed != null) {
        _surfaceBlockListFailure(seasonId, failed);
        return;
      }
      blocks = fetch.getOrElse((_) => const <BlockView>[]);
    } catch (_) {
      // A provider that THROWS (rather than answering `Err`) is still a failed
      // list — swallowed, it would surface as a picker with no rows.
      if (!mounted) return;
      _surfaceBlockListFailure(seasonId, null);
      return;
    }
    if (!mounted) return;
    final picked = await showModalBottomSheet<String>(
      context: context,
      // A season can carry many blocks: without this the sheet is bounded by the
      // default height and the last rows become unreachable (review finding).
      isScrollControlled: true,
      builder: (sheetContext) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            ListTile(
              title: Text(l10nOf(sheetContext).aiImportTargetPickBlock),
              subtitle: Text(l10nOf(sheetContext).aiImportTargetHint),
            ),
            Flexible(
              child: ListView(
                shrinkWrap: true,
                children: [
                  for (final block in blocks)
                    ListTile(
                      key: Key('ai-preview-target-pick-${block.id}'),
                      title: Text(
                        l10nOf(sheetContext).blockTileLabel('${block.number}'),
                      ),
                      trailing: const Icon(Icons.chevron_right),
                      onTap: () => Navigator.of(sheetContext).pop(block.id),
                    ),
                ],
              ),
            ),
            ListTile(
              key: const Key('ai-preview-target-pick-create'),
              leading: const Icon(Icons.add),
              title: Text(l10nOf(sheetContext).aiImportTargetCreateBlock),
              onTap: () => Navigator.of(sheetContext).pop(_createSentinel),
            ),
          ],
        ),
      ),
    );
    if (!mounted || picked == null) return;
    if (picked == _createSentinel) {
      // The script's number is the natural prefill; the shared form still asks
      // for it, so a season that has no such block ends up with the block the
      // reviewer confirms.
      await _create(widget.scope.scriptBlockNumber);
      return;
    }
    await _attach(picked);
  }

  /// The target season's block list could not be read: say so instead of
  /// opening a picker that looks like an empty season, and offer the retry
  /// that drops the cached failure and re-runs the picker
  /// (CodeRabbit review of #857).
  ///
  /// A THROWN provider error is still a failed list: it reaches the same
  /// narrative with the code-less copy, never the empty-season reading.
  void _surfaceBlockListFailure(String seasonId, ProblemError? error) {
    final l10n = l10nOf(context);
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        key: const Key('ai-preview-target-pick-error'),
        content: Text(
          error == null
              ? l10n.aiImportTargetBlocksUnavailable
              : aiUploadErrorCopy(l10n, error),
        ),
        action: SnackBarAction(
          key: const Key('ai-preview-target-pick-retry'),
          label: l10n.commonRetry,
          onPressed: () {
            ref.invalidate(blocksListFetchProvider(seasonId));
            unawaited(_pick());
          },
        ),
      ),
    );
  }

  Future<void> _create(int? number) async {
    final seasonId = widget.scope.targetSeasonId!;
    final season = await ref.read(aiImportSeasonViewProvider(seasonId).future);
    if (!mounted) return;
    if (season == null) {
      // The shared form pre-fills its ids from the season row, so an unreadable
      // row is reported instead of opening a form it cannot fill.
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          key: const Key('ai-preview-target-season-unavailable'),
          content: Text(l10nOf(context).aiImportTargetSeasonUnavailable),
        ),
      );
      return;
    }
    final created = await showCreateBlockSheet(
      context,
      ref,
      season,
      // The card just offered "create block N" from the script: opening an
      // empty field would ask back for the number it named.
      initialNumber: number,
    );
    if (!mounted || created == null) return;
    // The create route answers with an id only; the number the form already
    // holds is what the user typed (`CreatedBlock`), never a projection guess.
    // A block created with a DIFFERENT number than the script states is still
    // the reviewer's explicit choice — it is adopted as the target.
    await _attach(created.id);
  }

  @override
  Widget build(BuildContext context) {
    final scope = widget.scope;
    final l10n = l10nOf(context);
    final theme = Theme.of(context);

    // Design D5: the freeze is a REVIEW fact, not a server one — a group that
    // already points at an existing episode would be orphaned by a target move.
    // Review of #857: the locked reason is rendered even when the target is
    // already attached (and next to a script/target mismatch warning), because
    // that is exactly when a reviewer looks for a way to change it.
    final applyState = ref.watch(aiApplyControllerProvider(widget.jobId));
    final frozen = applyState.hasResolvedGroupEpisode;
    if (frozen || scope.applied) {
      return Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Text(
          l10n.aiImportTargetFrozen,
          key: const Key('ai-preview-target-frozen'),
          style: theme.textTheme.bodySmall,
        ),
      );
    }

    // Nothing to decide and nothing locked: no card at all.
    if (!scope.targetBlockUnset) return const SizedBox.shrink();

    if (_busy) {
      return const Padding(
        padding: EdgeInsets.only(top: 8),
        child: LinearProgressIndicator(
          key: Key('ai-preview-target-attach-busy'),
        ),
      );
    }

    final seasonId = scope.targetSeasonId!;
    // Only a list the client actually HOLDS may drive a decision: a pending or
    // FAILED read is `null`, never an empty season — the difference decides
    // whether the adopt affordances (and the silent adoption below) can name a
    // block at all.
    final rows = ref
        .watch(blocksListFetchProvider(seasonId))
        .whenData(
          (result) =>
              result.match<Iterable<BlockView>?>((_) => null, (rows) => rows),
        )
        .value;
    final scriptBlock = scope.scriptBlockNumber;
    BlockView? scriptMatch;
    if (scriptBlock != null && rows != null) {
      for (final block in rows) {
        if (block.number == scriptBlock) scriptMatch = block;
      }
      // Zero taps when the card can decide: adopt the script's block, or create
      // it when the season lacks it (issue #829 follow-up).
      _scheduleAutoAdopt(scriptBlock, scriptMatch);
    }

    // Which action the state can honestly offer: adopting the script's block
    // needs that block to EXIST, creating needs the script to state a number,
    // and picking always works.
    final Widget? primary = switch (scriptMatch) {
      final block? => TextButton.icon(
        key: const Key('ai-preview-target-attach-script'),
        onPressed: () => _attach(block.id),
        icon: const Icon(Icons.playlist_add_check),
        label: Text(
          l10n.aiImportTargetAttachFromScript(
            l10n.blockTileLabel('${block.number}'),
          ),
        ),
      ),
      null when scriptBlock != null => TextButton.icon(
        key: const Key('ai-preview-target-attach-create'),
        onPressed: () => _create(scriptBlock),
        icon: const Icon(Icons.add),
        label: Text(l10n.aiImportTargetAttachCreate('$scriptBlock')),
      ),
      null => null,
    };

    return Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 8,
        children: [
          // The season's block list in flight (or failed) means the adoption
          // affordance cannot say which block it would attach, so only the
          // manual picker is offered — never a guessed target.
          if (rows != null) ?primary,
          TextButton.icon(
            key: const Key('ai-preview-target-attach-pick'),
            onPressed: _pick,
            icon: const Icon(Icons.swap_horiz),
            label: Text(l10n.aiImportTargetAttachPick),
          ),
        ],
      ),
    );
  }
}
