// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'dart:async' show unawaited;

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../l10n/generated/app_localizations.dart';
import '../../l10n/generated/app_localizations_de.dart';
import '../../design/components/glass_bottom_bar.dart';
import '../../design/components/plus_action_fab.dart';
import '../../design/material_icons.dart';
import '../../auth/active_block.dart';
import '../../auth/active_block_store.dart';
import '../../auth/active_episode.dart';
import '../../auth/active_episode_store.dart';
import '../../auth/auth_providers.dart';
import 'active_season_store.dart';
import 'active_episode_scope_repair.dart';
import 'quick_create_sheet.dart';
import 'account_drawer.dart';
import 'cast_tab_screen.dart';
import 'planning_location_route_observer.dart';
import 'offline_pill.dart';
import 'schedule_tab_screen.dart';
import 'script_tab_screen.dart';
import 'shell_controller.dart';
import 'shell_top_bar.dart';
import 'window_size_class.dart';

/// Semantic traversal labels: Material's NavigationBar/Rail/Drawer add the
/// framework `MaterialLocalizations.tabLabel` semantics to every destination
/// automatically, so the "Cast, Tab 1 von 3" traversal pattern is announced
/// without hand-rolled Semantics wrappers. This helper builds the
/// concatenated form for the NavigationBar tooltip (carried into its
/// semantics) and documents the contract for tests.
///
/// The destination TOTAL is a placeholder, not a baked-in literal (issue
/// #610 reduced the shell from four destinations to three): it is derived
/// from the destination-list length, so a future destination change updates
/// the announcement by construction. The placeholder is deliberately named
/// `total`, not `count` — `count` is reserved by the ICU message parser and
/// would be read as a plural selector.
String tabSemanticLabel(
  AppLocalizations l10n,
  int index,
  String label, {
  int total = kDestinationCount,
}) => l10n.seasonTabSemantic(label, index + 1, total);

/// How many destinations the shell renders (issue #610: three).
const int kDestinationCount = 3;

/// Bottom clearance the compact morphology reserves for the shell's
/// extended plus FAB (CodeRabbit review #623, now issue #823): the value
/// lives with the affordance itself
/// ([kPlusActionFabBottomClearance]), because the AI-import jobs screen
/// needs the same band below its list.

/// The adaptive three-destination navigation shell (issue #610, spec
/// `flutter-navigation-shell`, design D1–D3).
///
/// Resolves the window size class from the window width (MediaQuery, no
/// extra package) and renders the navigation suite in the matching
/// morphology: bottom [NavigationBar] (compact), side [NavigationRail]
/// (medium) or permanent [NavigationDrawer] (expanded). Every destination
/// renders a VISIBLE label (glossary rule — icon-only navigation is
/// forbidden).
///
/// Destinations are TASK-oriented (issue #610): Cast (roster + pieces +
/// category vocabulary), Script (the season's chronological scenes) and
/// Schedule/Dispo (the season's shooting days). The former Season, Planen,
/// Kleidung and Mehr tabs are dissolved: seasons and the production spine
/// are reached from the season scope pill's picker, and the profile entries
/// from the shell's top-bar profile action (issue #638 owns the top bar —
/// row 1: profile + scope pills, row 2: view title + breadcrumb + search).
///
/// Tab content: an [IndexedStack] keeps all three nested navigators
/// alive (fast re-entry, per-tab state such as scroll offsets survives
/// a switch). Since issue #707 the position MEMORY is gone (former
/// design D2, consciously overridden): every destination selection —
/// switching OR re-tapping the active destination — pops the TARGET
/// tab's nested navigator back to its root route, so the destination's
/// start screen is always what you land on (Material convention "re-tap
/// = back to start"). System back pops within the active destination's
/// navigator first; at a destination root it never hops destinations —
/// at the initial (Cast) destination root it issues the app-exit intent
/// per platform convention (D3).
///
/// The shell renders only for a resolved authenticated session (it sits
/// below `AuthGate`; the gate contract is unchanged).
class AppShell extends ConsumerStatefulWidget {
  const AppShell({super.key});

  /// Root screen per destination (issue #610): Cast = roster/pieces,
  /// Script = chronological scene overview, Schedule/Dispo = day board.
  static const List<Widget> _tabRoots = [
    CastTabScreen(),
    ScriptTabScreen(),
    ScheduleTabScreen(),
  ];

  @override
  ConsumerState<AppShell> createState() => AppShellState();
}

class AppShellState extends ConsumerState<AppShell> {
  /// Nested-navigator keys, one per tab — INSTANCE state (CodeRabbit
  /// review fix: `static final` keys would throw the duplicate-GlobalKey
  /// assertion if two shells were ever mounted side by side, e.g. a
  /// preview or a lingering test tree).
  final List<GlobalKey<NavigatorState>> tabNavigatorKeys = [
    GlobalKey<NavigatorState>(debugLabel: 'shell-tab-0-cast'),
    GlobalKey<NavigatorState>(debugLabel: 'shell-tab-1-script'),
    GlobalKey<NavigatorState>(debugLabel: 'shell-tab-2-schedule'),
  ];

  /// One location observer per destination navigator (issue #548): the
  /// context bar resolves the ACTIVE destination's location from its
  /// topmost route's `RouteSettings.arguments`; pop/switch updates come
  /// free.
  final List<LocationRouteObserver> tabLocationObservers = [
    for (var i = 0; i < 3; i++) LocationRouteObserver(),
  ];

  /// `<seasonId>/<episodeId>` pairs whose persisted document the block scope
  /// has abandoned (issue #1046) and which this shell lifetime already tried
  /// to evict. The removal is a compare-and-remove whose result cannot tell
  /// "evicted" from "already gone", so the attempt is recorded here instead of
  /// being retried on every rebuild (no rebuild loop, one shot per pair).
  final Set<String> _abandonedEpisodeScopes = <String>{};

  @override
  Widget build(BuildContext context) {
    final state = ref.watch(shellControllerProvider);
    final controller = ref.read(shellControllerProvider.notifier);
    final widthDp = MediaQuery.sizeOf(context).width;
    final sizeClass = resolveWindowSizeClass(widthDp);
    // Standalone shell previews/tests use the canonical German suite;
    // the production App supplies resolved delegates for the device locale.
    final l10n =
        Localizations.of<AppLocalizations>(context, AppLocalizations) ??
        AppLocalizationsDe();

    // Issue #624 (CodeRabbit review): restore the persisted active-episode
    // scope for the active season on cold start. Watched unconditionally so
    // the shell rebuilds once the persisted map resolves.
    final episodePersisted = ref.watch(activeEpisodePersistedProvider);
    // Issue #1046: the BLOCK document is the authority a replayed episode has
    // to agree with. Watched unconditionally (Riverpod: every `ref.watch` runs
    // on every build, never inside a branch) and handed to the restore.
    final blockPersisted = ref.watch(activeBlockPersistedProvider);
    _restoreEpisodeScope(
      state.activeSeason?.id,
      episodePersisted,
      blockPersisted,
    );

    // Issue #817 (repair half of #809): a persisted active-season anchor and
    // the persisted per-season block scopes can name data a dev data reset
    // deleted. Watched unconditionally so the shell performs the eviction as
    // soon as the seasons projection has loaded; the provider is a side
    // effect, its value is unused.
    ref.watch(activeScopeRepairProvider);

    // Issue #879 (C5 of #809): the persisted per-season EPISODE scope had the
    // same shape of staleness and is repaired against a loaded projection too
    // (a vanished season, or an episode the active season's own block
    // projection no longer serves). Same contract as above: watched
    // unconditionally, side effect, value unused.
    ref.watch(activeEpisodeScopeRepairProvider);

    // Issue #707: the destination-selection seam for ALL three
    // morphologies (bar / rail / drawer go through this one handler).
    // The controller distinguishes switch vs re-tap vs rejected; both
    // valid kinds reset the TARGET tab's nested navigator to its root,
    // so a switch always shows the destination's start screen and a
    // re-tap follows the Material "back to start" convention. At a tab
    // root `popUntil` is a no-op, not an error. Settings/About/Jobs
    // pushed by the AccountDrawer onto a tab's navigator (#653 seam)
    // are therefore never "stuck" across tab switches.
    void onDestinationSelected(int index) {
      final selection = controller.selectTab(index);
      if (selection == ShellTabSelection.rejected) return;
      tabNavigatorKeys[index].currentState?.popUntil((route) => route.isFirst);
    }

    final content = PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, result) async {
        if (didPop) return;
        // Inner navigator pops first (task 3.3): within-tab back.
        final navigator = tabNavigatorKeys[state.selectedIndex].currentState;
        final popped = await navigator?.maybePop() ?? false;
        if (popped) return;
        // At the destination root: NO destination hopping (D3). The
        // initial (Cast) destination issues the app-exit intent per
        // platform convention; any other root stays put (the OS back
        // intent is consumed — back is never a destination-history step).
        if (state.selectedIndex == kCastTabIndex) {
          await SystemNavigator.pop();
        }
      },
      // Issue #824: the shell's top bar above this subtree ALREADY consumed the
      // status-bar inset (`ShellTopBar` wraps itself in `SafeArea`). Because
      // the tab content is its SIBLING, not its child, `padding.top` was still
      // intact here and every pushed screen's `AppBar` (`primary: true`)
      // applied it a SECOND time as blank space above the toolbar (~24–40 dp
      // on device, invisible in goldens — they render zero view padding).
      //
      // Issue #991: the removal moved INTO [contentWithLocation]'s `Builder`,
      // because this `context` sits ABOVE the shell `Scaffold` and
      // `MediaQuery.removePadding` therefore rebuilt the whole MediaQuery from
      // the OUTER one — which discarded the bottom inset the Scaffold injects
      // for an extended body (`extendBody: true`). The single-count rule for
      // the status bar is unchanged; only the seam that applies it is lower.
      child: IndexedStack(
        key: const Key('shell-tab-stack'),
        index: state.selectedIndex,
        children: [
          for (var i = 0; i < AppShell._tabRoots.length; i++)
            Navigator(
              key: tabNavigatorKeys[i],
              restorationScopeId: 'shell-tab-$i',
              observers: [tabLocationObservers[i]],
              onGenerateRoute: (settings) => MaterialPageRoute<void>(
                settings: settings,
                builder: (_) => AppShell._tabRoots[i],
              ),
            ),
        ],
      ),
    );

    // Issue #548: the hierarchy context surface lives in the SHELL (not in
    // each screen's app bar) — one surface, all three morphologies, the
    // ~60 per-feature goldens pump their screens directly and stay
    // untouched. [bottomClearance] reserves space under the destination's
    // plus action so the LAST list row never renders beneath it
    // (CodeRabbit review #623 — compact-only: the medium/expanded FAB
    // floats over the content area's bottom-right where no tab list ends —
    // and, since issue #823, only on the destination that actually renders
    // the action).
    //
    // Issue #991: the plus action's band is delivered as an ADDITIONAL body
    // bottom inset on top of whatever the Scaffold already reserved for the
    // bottom bar (with `extendBody: true` that is the bar's laid-out height
    // including the system inset; 0 in medium/expanded, which have no bottom
    // bar). It is deliberately NOT a Column band any more: a band shrinks the
    // viewport, so the translucent bar would have nothing behind it and the
    // glass would be invisible. Scrollables turn a null `padding` into exactly
    // this MediaQuery padding (`BoxScrollView.buildSlivers`), which is what
    // keeps the last row reachable while content still scrolls UNDER the bar.
    Widget contentWithLocation({double fabClearance = 0}) => Builder(
      // The Scaffold injects its body MediaQuery (the bottom-bar inset) BELOW
      // this closure's `context`, so the inset must be read inside the body.
      builder: (context) {
        final mediaQuery = MediaQuery.of(context);
        return Column(
          children: [
            // Issue #638: the shell owns the sticky two-row top bar (row 1:
            // profile + scope pills, row 2: view title + breadcrumb + search)
            // and insets it below the system status bar. The title comes from
            // the destination spec so it can never drift from the destinations.
            // It keeps the FULL ambient padding — the status-bar removal below
            // applies to the tab content only.
            ShellTopBar(
              title: ShellDestinations.viewTitle(state.selectedIndex, l10n),
              navigatorKey: tabNavigatorKeys[state.selectedIndex],
              observer: tabLocationObservers[state.selectedIndex],
            ),
            // Issue #654: the offline pill lives in the shell content column —
            // one surface visible on every destination and every pushed route
            // inside the tabs; it animates in/out with connectivity changes.
            const OfflinePill(),
            Expanded(
              child: MediaQuery(
                data: mediaQuery.copyWith(
                  padding: mediaQuery.padding.copyWith(
                    // Issue #824's single-count rule: the shell top bar above
                    // this subtree already consumed the status-bar inset, so
                    // the tab content starts with none of it (both `padding`
                    // and `viewPadding`, exactly as `MediaQuery.removePadding`
                    // did).
                    top: 0,
                    // Issue #991: the bar's inset (plus the plus action's band
                    // where it renders) — always present, so the destination
                    // navigators below never remount on a destination switch.
                    bottom: mediaQuery.padding.bottom + fabClearance,
                  ),
                  viewPadding: mediaQuery.viewPadding.copyWith(top: 0),
                ),
                child: content,
              ),
            ),
            if (fabClearance > 0)
              // Issue #823's per-destination contract, kept greppable: the key
              // exists on exactly the destination that renders the plus
              // action, and on no other. Its RESERVATION now lives in the
              // MediaQuery inset above, so the marker itself has no extent —
              // "the band is present" and "nothing is reserved twice" are both
              // true (issue #991 reconciled the band with the bottom bar; the
              // old Column band stacked 80 dp on top of the bar).
              const SizedBox.shrink(key: Key('shell-plus-fab-clearance')),
          ],
        );
      },
    );

    // AUTHZ-GATE (issue #612, client-side mirror, Decision D6): the
    // quick-create sheet is `Requirement::Authenticated`-gated UI — the
    // backend create/import handlers are auth-gated server-side, so the
    // plus action renders only for a RESOLVED authenticated session
    // (a pending/erroring session shows nothing, same rule as the seasons
    // FAB). The pushed flows gate further inside their controllers BEFORE
    // any network call; the sheet itself issues no request, so the
    // `grep AUTHZ-GATE` contract travels with this comment.
    //
    // Issue #823: the plus action is NO LONGER a shell-level affordance.
    // It renders on the SCRIPT destination only — the one destination whose
    // create entries (context-scoped Szene/Drehtag, plus Import and the
    // setup wizard) make sense there. Cast (roster/pieces) and Schedule
    // (day board) carry their own per-screen FABs for what they actually
    // create, and a generic „Erstellen" there advertised flows that did not
    // apply to them. The scope is the DESTINATION, not the route: a pushed
    // scene detail inside the Script tab keeps the destination's plus
    // action.
    final session = ref.watch(authSessionControllerProvider);
    final canCreate = session is AsyncData && session.value != null;
    final showsPlusAction = canCreate && state.selectedIndex == kScriptTabIndex;
    // Explicit accessible BUTTON role: see [PlusActionFab] — the shared
    // component (issue #823) states the semantics rationale once, for both
    // surfaces that render the plus action.
    final plusFab = showsPlusAction
        ? PlusActionFab(
            fabKey: const Key('shell-plus-fab'),
            label: l10n.shellPlusFabLabel,
            onPressed: () {
              final activeSeasonId = ref
                  .read(shellControllerProvider)
                  .activeSeason
                  ?.id;
              final scope = ref.read(activeEpisodeProvider);
              unawaited(
                showQuickCreateSheet(
                  context,
                  actions: shellQuickCreateActions(
                    l10n,
                    // Never offer scene/day for a scope whose season differs
                    // from the active season (foreign-scope guard).
                    episode: scope != null && scope.seasonId == activeSeasonId
                        ? scope
                        : null,
                  ),
                ),
              );
            },
          )
        : null;

    // The shell carries its own Scaffold so the plus action is a
    // destination-scoped affordance (issue #823 — it used to be shell-level
    // on all three destinations): in the compact morphology it sits on
    // `bottomNavigationBar` and DOCKS above the bar (Material's FAB slot); in
    // medium/expanded it floats at the content's bottom-right (no tab root
    // carries its own FAB since #610, so there is no overlap). The FAB is
    // `null` on Cast and Schedule, which removes the affordance there without
    // touching the destination contract.
    // Issue #653: the shell hosts the user ACCOUNT DRAWER (M3
    // NavigationDrawer, Spotify-style side overlay — never a bottom
    // sheet) on every morphology's Scaffold. It sits on the ROOT
    // navigator (its scrim covers top bar + destination bar), and its
    // About/Settings pushes target the ACTIVE destination's nested
    // navigator, which is passed here so the drawer can never drift from
    // the shell's destination state.
    Widget accountDrawer() =>
        AccountDrawer(navigatorKey: tabNavigatorKeys[state.selectedIndex]);

    return switch (sizeClass) {
      WindowSizeClass.compact => Scaffold(
        drawer: accountDrawer(),
        // Issue #991: the body runs UNDER the translucent bar — without this
        // the transparency only reveals the Scaffold's own background and the
        // glass effect is invisible. `extendBody` also hands the body a
        // MediaQuery bottom padding of the laid-out bar height (Scaffold's
        // `_BodyBuilder`), which is precisely the content inset the bar needs:
        // `NavigationBar` wraps itself in a `SafeArea`, so that height is 80 dp
        // PLUS the system bottom inset — no hardcoded 80 reaches the content,
        // and the last row stays reachable on gesture-nav devices too.
        extendBody: true,
        body: contentWithLocation(
          // CodeRabbit review #623: the extended FAB sits docked above the
          // bar (its 56 height + the 16 docked margin); without clearance
          // the final list row renders BENEATH it. Issue #823: the inset is
          // gated on the SAME predicate as the FAB — a destination without a
          // plus action must not keep an 80 px dead strip at the bottom of
          // every list.
          fabClearance: showsPlusAction ? kPlusActionFabBottomClearance : 0,
        ),
        // Issue #991: the glass surface (blur + tinted plane) belongs to the
        // bar slot, and only to the compact morphology — the rail and the
        // drawer have no "content scrolling under it" story.
        bottomNavigationBar: GlassBottomBar(
          child: ShellDestinations.navigationBar(
            selectedIndex: state.selectedIndex,
            onSelected: onDestinationSelected,
            l10n: l10n,
          ),
        ),
        floatingActionButton: plusFab,
      ),
      WindowSizeClass.medium => Scaffold(
        drawer: accountDrawer(),
        body: Row(
          children: [
            ShellDestinations.navigationRail(
              selectedIndex: state.selectedIndex,
              onSelected: onDestinationSelected,
              l10n: l10n,
            ),
            const VerticalDivider(width: 1, thickness: 1),
            Expanded(child: contentWithLocation()),
          ],
        ),
        floatingActionButton: plusFab,
      ),
      WindowSizeClass.expanded => Scaffold(
        drawer: accountDrawer(),
        body: Row(
          children: [
            ShellDestinations.navigationDrawer(
              selectedIndex: state.selectedIndex,
              onSelected: onDestinationSelected,
              l10n: l10n,
            ),
            Expanded(child: contentWithLocation()),
          ],
        ),
        floatingActionButton: plusFab,
      ),
    };
  }

  /// Cold-start restore of the persisted active-episode scope (issue #624,
  /// CodeRabbit review): the in-memory scope starts `null`, so seed it from
  /// the persisted per-season document for the active season. Deferred to a
  /// microtask (never mutate a provider during build); double-guarded so the
  /// resulting rebuilds converge.
  ///
  /// Season switch: the guard compares the current scope's season, not mere
  /// presence — when the active season changes, the new season's remembered
  /// scope replaces a scope from the previous season (or the stale scope is
  /// dropped when the new season has none).
  ///
  /// Issue #765: a restored scope also CASCADES its block scope — through the
  /// same `ActiveEpisode.set` seam every other call site uses, so the restore
  /// inherits the "episode implies its block" invariant instead of re-stating
  /// it. Because the document is looked up by the ACTIVE season id, the
  /// cascaded block scope can only ever belong to that season (a foreign
  /// season's remembered episode never seeds one); the block chip's
  /// cache-only number backfill then turns the bare id into a label without a
  /// network fetch.
  ///
  /// Issue #1046: that cascade is why a document may not be replayed blindly.
  /// The block scope is the AUTHORITY over a block switch, so a document that
  /// names another block is refused ([episodeScopeRestoreAllowed]) — the shell
  /// rebuilds often between the pick and the (asynchronous) eviction settling,
  /// and a replay in that window would drag the abandoned block back and leave
  /// the Script view filtered to the old episode. A refused document is evicted
  /// once per shell lifetime (compare-and-remove, so a fresh pick is never
  /// deleted) instead of lingering until the next boot.
  void _restoreEpisodeScope(
    String? seasonId,
    AsyncValue<Map<String, PersistedEpisodeScope>> persisted,
    AsyncValue<Map<String, PersistedBlockScope>> persistedBlocks,
  ) {
    if (seasonId == null) return;
    final current = ref.read(activeEpisodeProvider);
    // Already showing the right season's scope.
    if (current != null && current.seasonId == seasonId) return;
    final saved = switch (persisted) {
      AsyncData(:final value) => value[seasonId],
      _ => null,
    };
    if (saved == null) {
      // The new season has no remembered episode: drop the previous
      // season's in-memory scope so its foreign chip does not linger. The
      // persisted documents are untouched (each season keeps its own).
      if (current == null) return;
      unawaited(
        Future.microtask(() {
          if (!mounted) return;
          final live = ref.read(activeEpisodeProvider);
          if (live == null || live.seasonId == seasonId) return;
          ref.read(activeEpisodeProvider.notifier).discard();
        }),
      );
      return;
    }
    // The block document is the authority the replay has to AGREE with, so an
    // unresolved read is not "nothing to disagree with": mapping a pending
    // read to `null` would admit the document, and `ActiveEpisode.set` would
    // then cascade its block — beating a persisted block document that names
    // another block (CodeRabbit review on #1048: the two reads are unordered,
    // so either can lose that race). Defer instead; this shell rebuilds when
    // the read settles and the retry decides on the real document. A settled
    // read with no document for the season is the #765 case and still
    // replays.
    if (persistedBlocks.isLoading) return;
    final persistedBlock = switch (persistedBlocks) {
      AsyncData(:final value) => value[seasonId],
      _ => null,
    };
    if (!episodeScopeRestoreAllowed(
      saved: saved,
      seasonId: seasonId,
      block: ref.read(activeBlockProvider),
      persistedBlock: persistedBlock,
    )) {
      _evictAbandonedEpisodeScope(seasonId, saved.episodeId);
      return;
    }
    unawaited(
      Future.microtask(() {
        if (!mounted) return;
        if (ref.read(activeEpisodeProvider)?.seasonId == seasonId) return;
        // Re-checked against the LIVE block scope: the microtask may run after
        // a block pick (issue #1046), and a replay would undo exactly that
        // pick. The DOCUMENT half is the value this build already resolved —
        // it cannot be more recent than the live scope, which every write
        // moves first, and re-reading it here would reopen the "pending read
        // looks like no document" hole the guard above closes.
        if (!episodeScopeRestoreAllowed(
          saved: saved,
          seasonId: seasonId,
          block: ref.read(activeBlockProvider),
          persistedBlock: persistedBlock,
        )) {
          return;
        }
        ref
            .read(activeEpisodeProvider.notifier)
            .set(
              seasonId: seasonId,
              blockId: saved.blockId,
              episodeId: saved.episodeId,
              episodeNumber: saved.episodeNumber,
              episodeName: saved.episodeName,
              // A replayed document, not a pick: it must not renew the
              // repair's projector-lag grace window (issue #879), or a dead
              // scope restored on every boot could never be evicted.
              isRestore: true,
            );
      }),
    );
  }

  /// Evicts a persisted episode document the block scope has abandoned
  /// (issue #1046): memory and the per-season document already went through
  /// `ActiveBlock.set` → `ActiveEpisode.clearForForeignBlock`, so this is the
  /// CONVERGENCE half for the window in which that asynchronous write had not
  /// settled (or failed outright).
  ///
  /// Once per (season, episode) pair per shell lifetime: the removal is a
  /// compare-and-remove whose result cannot distinguish "evicted" from
  /// "already gone", so an unconditional `invalidate` after it would rebuild
  /// this shell into the same refusal forever. The pair stays in
  /// [_abandonedEpisodeScopes] for the session; a failed write costs that one
  /// attempt only, and the in-memory guard keeps the refusal correct.
  ///
  /// The removal is the [#879]-style compare-and-remove on the EPISODE id, so a
  /// fresh pick that landed after the read is never deleted.
  void _evictAbandonedEpisodeScope(String seasonId, String episodeId) {
    if (!_abandonedEpisodeScopes.add('$seasonId/$episodeId')) return;
    unawaited(
      ref
          .read(activeEpisodeStoreProvider)
          .removeScopeIfMatch(seasonId: seasonId, episodeId: episodeId)
          .then((r) {
            r.fold((_) {}, (_) {});
            if (!mounted) return;
            ref.invalidate(activeEpisodePersistedProvider);
          }),
    );
  }
}

/// The shell navigation suite: the three M3 morphologies built from ONE
/// destination list (glossary icons + visible labels + "Tab N of 3"
/// semantics). Public (non-private) so the semantics/touch-target widget
/// tests pump the EXACT suite widgets the shell renders — the framework's
/// test semantics pipeline prunes sibling-subtree annotations when an
/// IndexedStack hosts nested Navigators, so the traversal contract is
/// asserted against the suite standalone (same widget code).
class ShellDestinations {
  ShellDestinations._();

  static List<_DestinationSpec> _specs(AppLocalizations l10n) => [
    for (var i = 0; i < kDestinationCount; i++)
      _DestinationSpec.destination(i, l10n),
  ];

  /// The visible view-bar title for a destination (issue #638): the same
  /// glossary label the destination renders, so the shell's sticky top bar
  /// can never drift from the destination list.
  ///
  /// Issue #709: the Script destination is the one exception — its bottom
  /// bar label stays the short "Script" while the view bar carries the
  /// descriptive "Szenen aus dem Skript" (a long nav label would stretch
  /// the bottom bar). Every other destination keeps label == view title.
  static String viewTitle(int index, AppLocalizations l10n) =>
      index == 1 ? l10n.viewTitleScript : _DestinationSpec._label(index, l10n);

  /// Compact morphology: bottom [NavigationBar].
  static Widget navigationBar({
    required int selectedIndex,
    required ValueChanged<int> onSelected,
    AppLocalizations? l10n,
  }) => NavigationBar(
    key: const Key('shell-navigation-bar'),
    selectedIndex: selectedIndex,
    onDestinationSelected: onSelected,
    destinations: [
      for (final d in _specs(l10n ?? AppLocalizationsDe()))
        NavigationDestination(
          key: Key(d.keySuffix),
          icon: Icon(d.outlineIcon),
          selectedIcon: Icon(d.filledIcon),
          label: d.label,
          // Carries the "Tab N of 4" semantics (tooltip).
          tooltip: d.semanticLabel,
        ),
    ],
  );

  /// Medium morphology: side [NavigationRail] (labels always visible).
  static Widget navigationRail({
    required int selectedIndex,
    required ValueChanged<int> onSelected,
    AppLocalizations? l10n,
  }) => NavigationRail(
    key: const Key('shell-navigation-rail'),
    selectedIndex: selectedIndex,
    onDestinationSelected: onSelected,
    labelType: NavigationRailLabelType.all,
    destinations: [
      for (final d in _specs(l10n ?? AppLocalizationsDe()))
        NavigationRailDestination(
          icon: Icon(d.outlineIcon),
          selectedIcon: Icon(d.filledIcon),
          // Explicit "<label>, Tab N of 4" traversal semantics on the
          // label node (excludeSemantics: the bare Text label would
          // otherwise be announced twice). The shared destination key
          // rides on this wrapper (NavigationRailDestination has no key
          // parameter) — one key per destination across ALL morphologies
          // (CodeRabbit review fix).
          label: Semantics(
            key: Key(d.keySuffix),
            label: d.semanticLabel,
            excludeSemantics: true,
            container: true,
            explicitChildNodes: true,
            child: Text(d.label),
          ),
        ),
    ],
  );

  /// Expanded morphology: permanent [NavigationDrawer].
  static Widget navigationDrawer({
    required int selectedIndex,
    required ValueChanged<int> onSelected,
    AppLocalizations? l10n,
  }) => NavigationDrawer(
    key: const Key('shell-navigation-drawer'),
    selectedIndex: selectedIndex,
    onDestinationSelected: onSelected,
    children: [
      Padding(
        padding: const EdgeInsets.all(16),
        child: Text((l10n ?? AppLocalizationsDe()).appTitleBreakdown),
      ),
      for (final d in _specs(l10n ?? AppLocalizationsDe()))
        NavigationDrawerDestination(
          icon: Icon(d.outlineIcon),
          selectedIcon: Icon(d.filledIcon),
          // See the rail destination: explicit traversal semantics + the
          // shared destination key on the label wrapper.
          label: Semantics(
            key: Key(d.keySuffix),
            label: d.semanticLabel,
            excludeSemantics: true,
            container: true,
            explicitChildNodes: true,
            child: Text(d.label),
          ),
        ),
    ],
  );
}

/// One shell destination's static metadata: glossary icon, visible label
/// and the "Tab N of 3" semantics label.
class _DestinationSpec {
  _DestinationSpec.destination(int index, AppLocalizations l10n)
    : keySuffix = _keySuffixes[index],
      label = _label(index, l10n),
      outlineIcon = _outlineIcons[index],
      filledIcon = _filledIcons[index],
      semanticLabel = tabSemanticLabel(l10n, index, _label(index, l10n));

  /// Keys (`shell-destination-<n>`) for semantic/touch-target tests.
  final String keySuffix;
  final String label;
  final IconData outlineIcon;
  final IconData filledIcon;
  final String semanticLabel;

  static String _label(int index, AppLocalizations l10n) => switch (index) {
    0 => l10n.navCast,
    1 => l10n.navScript,
    _ => l10n.navSchedule,
  };
  static const _keySuffixes = [
    'shell-destination-0',
    'shell-destination-1',
    'shell-destination-2',
  ];
  // Glossary (`docs/design/glossary.md`, issue #610): face/Cast,
  // menu_book/Script, calendar_month/Schedule/Dispo.
  static const _outlineIcons = [
    BreakdownMaterialIcons.shellCastOutline,
    BreakdownMaterialIcons.shellScriptOutline,
    BreakdownMaterialIcons.shellScheduleOutline,
  ];
  static const _filledIcons = [
    BreakdownMaterialIcons.shellCastFilled,
    BreakdownMaterialIcons.shellScriptFilled,
    BreakdownMaterialIcons.shellScheduleFilled,
  ];
}
