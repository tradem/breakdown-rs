// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// Widget regressions for issue #1046 — a block switch is ONE coherent scope
// change: the block pill, the episode chip, the outgoing block-scoped reads and
// the rendered Script rows must all name the same block afterwards, and a
// persisted episode document may never drag an abandoned block back.
//
// The seams under test are the shell's own (`BlockScopePickerScaffold` through
// the scope pill, `AppShell`'s cold-start restore); the network is replaced at
// the `episodesListFetch` / `scenesListFetch` seams those paths use, so the
// assertions cover the requests the app would have sent, not a stub's return
// value.

import 'dart:async';
import 'dart:convert';
import 'dart:io' show SecurityContext;

import 'package:breakdown_api/breakdown_api.dart';
import 'package:drift/native.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_secure_storage_platform_interface/flutter_secure_storage_platform_interface.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fpdart/fpdart.dart';
import 'package:material_ui/material_ui.dart';

import 'package:frontend_flutter/auth/active_block.dart';
import 'package:frontend_flutter/auth/active_block_store.dart';
import 'package:frontend_flutter/auth/active_episode.dart';
import 'package:frontend_flutter/auth/active_episode_store.dart';
import 'package:frontend_flutter/auth/auth_providers.dart';
import 'package:frontend_flutter/auth/membership/membership_providers.dart';
import 'package:frontend_flutter/core/problem_error.dart';
import 'package:frontend_flutter/core/result.dart';
import 'package:frontend_flutter/data/ai_import_providers.dart';
import 'package:frontend_flutter/data/block_repository.dart';
import 'package:frontend_flutter/data/cache/ai_import_jobs_cache_dao.dart';
import 'package:frontend_flutter/data/cache/cache_database.dart';
import 'package:frontend_flutter/data/cache/hierarchy_cache_dao.dart';
import 'package:frontend_flutter/data/cache/season_cache_dao.dart';
import 'package:frontend_flutter/data/cache/seasons_cache_providers.dart';
import 'package:frontend_flutter/design/theme.dart';
import 'package:frontend_flutter/domain/reconciliation/reconciliation_scheduler.dart';
import 'package:frontend_flutter/features/ai_import/import_jobs/jobs_controller.dart';
import 'package:frontend_flutter/features/blocks/blocks_controller.dart';
import 'package:frontend_flutter/features/costume_categories/costume_categories_controller.dart';
import 'package:frontend_flutter/features/episodes/episodes_controller.dart';
import 'package:frontend_flutter/features/scenes/scenes_controller.dart';
import 'package:frontend_flutter/features/shell/app_shell.dart';
import 'package:frontend_flutter/features/shell/shell_controller.dart';
import 'package:frontend_flutter/features/shooting_days/shooting_days_controller.dart';
import 'package:frontend_flutter/l10n/app_localizations_delegates.dart';
import 'package:frontend_flutter/l10n/generated/app_localizations.dart';
import 'package:frontend_flutter/src/connectivity/connectivity_providers.dart';
import 'package:frontend_flutter/src/health/backend_health_providers.dart';
import 'package:frontend_flutter/src/network/api_client.dart';

import '../../support/fake_secure_storage.dart';
import '../../support/silent_connectivity.dart';
import '../ai_import/jobs_screen_test.dart' show FakeJobsRepository;
import '../seasons/seasons_test_fakes.dart';

/// An episode store whose `removeScope` can be held open: the block switch's
/// eviction is an asynchronous secure-storage write, and issue #1046 is about
/// what a shell rebuild does INSIDE that window.
class GatedEpisodeStore extends ActiveEpisodeStore {
  GatedEpisodeStore(super.storage);

  /// Held open by the caller. BOTH removal paths are gated: `removeScope` (the
  /// block switch's cascade) and `removeScopeIfMatch` (the restore's own
  /// eviction) — they are separate store operations, so gating one of them let
  /// the other empty the document inside the very window the test asserts
  /// (CodeRabbit review on #1048).
  Completer<void>? gate;

  Future<void> _waitForGate() async {
    final pending = gate;
    if (pending != null) await pending.future;
  }

  @override
  Future<Result<void>> removeScope(String seasonId) async {
    await _waitForGate();
    return super.removeScope(seasonId);
  }

  @override
  Future<Result<void>> removeScopeIfMatch({
    required String seasonId,
    required String episodeId,
  }) async {
    await _waitForGate();
    return super.removeScopeIfMatch(seasonId: seasonId, episodeId: episodeId);
  }
}

/// A block store whose cold-start `readScopes` can be held open: the block
/// document and the episode document are two INDEPENDENT secure-storage reads,
/// so their completion order is not guaranteed and a pending block read must
/// never be read as "no block scope" (CodeRabbit review on #1048).
class GatedBlockStore extends ActiveBlockStore {
  GatedBlockStore(super.storage);

  /// Held open by the caller; the FIRST `readScopes` (the cold-start read)
  /// waits on it.
  Completer<void>? gate;
  bool _coldStartRead = false;

  @override
  Future<Result<Map<String, PersistedBlockScope>>> readScopes() async {
    // Only the cold-start read is held: `saveScope`/`removeScope` do their own
    // read-modify-write through this same method and must not queue behind the
    // gate (that would deadlock the replay the tests are about to trigger).
    if (!_coldStartRead) {
      _coldStartRead = true;
      final pending = gate;
      if (pending != null) await pending.future;
    }
    return super.readScopes();
  }
}

BlockView _block(String id, int number) => BlockView(
  (b) => b
    ..id = id
    ..number = number
    ..seasonId = 'season-1'
    ..projectId = 'project-1'
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = 1,
);

EpisodeView _episode(String id, int number, String blockId) => EpisodeView(
  (b) => b
    ..id = id
    ..number = number
    ..blockId = blockId
    ..projectId = 'project-1'
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = 1,
);

SceneView _scene(String id, String episodeId, {int? number}) => SceneView(
  (b) => b
    ..id = id
    ..episodeId = episodeId
    ..sceneNumber = number
    ..assignedCharacters.replace(const <String>[])
    ..shootingDayIds.replace(const <String>[])
    ..isScheduleSet = false
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = 1,
);

/// Bounded frame pumps (never `pumpAndSettle` while an indeterminate spinner
/// may be on screen). No wall-clock assertions — deterministic-tests rule.
Future<void> pumpFrames(WidgetTester tester, {int n = 12}) async {
  for (var i = 0; i < n; i++) {
    await tester.pump(const Duration(milliseconds: 10));
  }
}

void main() {
  late CacheDatabase db;
  late FakeSecureStoragePlatform storage;
  GatedEpisodeStore? episodeStore;
  GatedBlockStore? blockStore;
  late ProviderContainer container;

  /// Episodes read per block, in call order — the app-level evidence for
  /// "the new block's `GET /v1/episodes?block_id=…` was issued".
  final episodeFetches = <String>[];

  /// Holds the block-100 episode read open so the transition's LOADING state
  /// can be asserted (old-block rows must not survive it).
  Completer<void>? loadGate;

  final episodesByBlock = <String, List<EpisodeView>>{
    'b-98': [_episode('e-292', 292, 'b-98')],
    'b-100': [_episode('e-299', 299, 'b-100'), _episode('e-300', 300, 'b-100')],
  };
  final scenesByEpisode = <String, List<SceneView>>{
    'e-292': [_scene('s-292', 'e-292', number: 1)],
    'e-299': [_scene('s-299', 'e-299', number: 1)],
    'e-300': [_scene('s-300', 'e-300', number: 2)],
  };

  setUp(() {
    storage = FakeSecureStoragePlatform();
    FlutterSecureStoragePlatform.instance = storage;
    episodeStore = null;
    blockStore = null;
    episodeFetches.clear();
    loadGate = null;

    db = CacheDatabase(NativeDatabase.memory());
    addTearDown(db.close);

    container = ProviderContainer(
      retry: (_, _) => null,
      overrides: [
        appConfigProvider.overrideWithValue(devAuthConfig),
        pinnedSecurityContextProvider.overrideWithValue(SecurityContext()),
        passiveConnectivitySourceProvider.overrideWithValue(
          const SilentPassiveSource(),
        ),
        backendHealthControllerProvider.overrideWithValue(
          const BackendHealthSnapshot(tier: BackendHealthTier.healthy),
        ),
        tokenStoreProvider.overrideWithValue(FakeTokenStore(null)),
        cacheDatabaseProvider.overrideWithValue(db),
        seasonRepositoryProvider.overrideWithValue(
          FakeSeasonRepository(BreakdownApi(), SeasonCacheDao(db)),
        ),
        reconciliationSchedulerProvider.overrideWith(
          (ref) => const ImmediateReconciliationScheduler(),
        ),
        activeEpisodeStoreProvider.overrideWith(
          (ref) =>
              episodeStore ??= GatedEpisodeStore(const FlutterSecureStorage()),
        ),
        activeBlockStoreProvider.overrideWith(
          (ref) => blockStore ??= GatedBlockStore(const FlutterSecureStorage()),
        ),
        seasonsListFetchProvider.overrideWith(
          (ref) async =>
              Right([season('season-1', number: 1, title: 'Shell Season')]),
        ),
        aiImportRepositoryProvider.overrideWithValue(
          FakeJobsRepository(BreakdownApi(), AiImportJobsCacheDao(db)),
        ),
        aiImportJobsFetchProvider.overrideWith(
          (ref) async => Right(<AiImportJob>[]),
        ),
        blockRepositoryProvider.overrideWithValue(
          BlockRepository(BreakdownApi(), BlockCacheDao(db)),
        ),
        blocksListFetchProvider('season-1').overrideWith(
          (ref) async => Right([_block('b-98', 98), _block('b-100', 100)]),
        ),
        for (final entry in episodesByBlock.entries)
          episodesListFetchProvider(entry.key, 'season-1').overrideWith((
            ref,
          ) async {
            episodeFetches.add(entry.key);
            if (entry.key == 'b-100') await loadGate?.future;
            return Right(entry.value);
          }),
        for (final entry in scenesByEpisode.entries)
          scenesListFetchProvider(entry.key)
              .overrideWith((ref) async => Right(entry.value)),
        for (final entry in scenesByEpisode.entries)
          shootingDaysListFetchProvider(entry.key)
              .overrideWith((ref) async => Right(const <ShootingDayView>[])),
        costumeCategoriesListFetchProvider('season-1')
            .overrideWith((ref) async => const Right([])),
        membershipFetchProvider('season-1')
            .overrideWith((ref) async => const Left(ProblemError(code: 'x'))),
      ],
    );
    addTearDown(container.dispose);
  });

  /// Seeds the per-season episode document exactly as a previous session left
  /// it (episode 292 of block 98).
  void seedEpisodeDocument({
    String seasonId = 'season-1',
    String blockId = 'b-98',
    String episodeId = 'e-292',
    int number = 292,
  }) {
    storage.store[ActiveEpisodeStore.key] = jsonEncode({
      seasonId: {'blockId': blockId, 'episodeId': episodeId, 'number': number},
    });
  }

  /// Whether the raw episode document still carries a scope for
  /// [seasonId] — read straight from the storage fake, so the assertion is
  /// about what the app can actually read back, not about a store result.
  bool episodeDocumentPresent([String seasonId = 'season-1']) {
    final raw = storage.store[ActiveEpisodeStore.key];
    if (raw == null) return false;
    final decoded = jsonDecode(raw);
    return decoded is Map && decoded.containsKey(seasonId);
  }

  /// Seeds the per-season BLOCK document exactly as a previous session left
  /// it — the authority an episode replay has to agree with.
  void seedBlockDocument({
    String seasonId = 'season-1',
    String blockId = 'b-98',
    int? number = 98,
  }) {
    storage.store[ActiveBlockStore.key] = jsonEncode({
      seasonId: {'blockId': blockId, 'number': number},
    });
  }

  /// A multi-block season at 900dp: the scope pills wrap onto one row, so the
  /// block pill is tappable in the shell's sticky top bar.
  Future<void> bootShell(WidgetTester tester) async {
    await container.read(authSessionControllerProvider.notifier).signIn();
    container
        .read(shellControllerProvider.notifier)
        .setActiveSeason(season('season-1', number: 1, title: 'Shell Season'));
    tester.view.physicalSize = const Size(900, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: AppThemes.light(),
          locale: const Locale('de'),
          supportedLocales: AppLocalizations.supportedLocales,
          localizationsDelegates: appLocalizationsDelegates,
          home: const AppShell(),
        ),
      ),
    );
    await pumpFrames(tester);
  }

  Future<void> openScriptTab(WidgetTester tester) async {
    await tester.tap(find.byKey(const Key('shell-destination-1')));
    await pumpFrames(tester);
  }

  Future<void> pickBlock(WidgetTester tester, String blockId) async {
    await tester.tap(find.byKey(const Key('active-scope-chip')));
    await pumpFrames(tester);
    await tester.tap(find.byKey(Key('block-scope-pick-$blockId')));
    await pumpFrames(tester, n: 24);
  }

  testWidgets(
    'a block pill switch retargets the episode scope, the reads and the rows',
    (tester) async {
      seedEpisodeDocument();
      await bootShell(tester);
      await openScriptTab(tester);

      // Cold start: the persisted episode 292 of block 98 is in scope, and
      // it cascaded its block (issue #765).
      expect(container.read(activeEpisodeProvider)?.episodeId, 'e-292');
      expect(container.read(activeBlockProvider)?.blockId, 'b-98');
      expect(find.byKey(const Key('script-scene-s-292')), findsOneWidget);

      // Block 100's episode read is held open, so the transition itself is
      // observable.
      loadGate = Completer<void>();
      await pickBlock(tester, 'b-100');

      // One coherent scope change: the episode scope is gone (not retained
      // from block 98), the pill names block 100, and the mounted Script shows
      // its LOADING state — never block 98's rows as if they were block 100's.
      expect(container.read(activeBlockProvider)?.blockId, 'b-100');
      expect(container.read(activeEpisodeProvider), isNull);
      expect(find.text('Filter: Block 100'), findsOneWidget);
      expect(find.byKey(const Key('active-episode-chip')), findsOneWidget);
      expect(find.byKey(const Key('script-scene-s-292')), findsNothing);
      expect(find.byKey(const Key('script-loading')), findsOneWidget);
      // The new block's own block-scoped read was issued.
      expect(episodeFetches, contains('b-100'));

      loadGate!.complete();
      loadGate = null;
      await pumpFrames(tester, n: 24);

      // The new block's episodes render; the old episode's rows are gone.
      expect(find.byKey(const Key('script-scene-s-299')), findsOneWidget);
      expect(find.byKey(const Key('script-scene-s-300')), findsOneWidget);
      expect(find.byKey(const Key('script-scene-s-292')), findsNothing);

      // Direction 2: an explicit pick in the NEW block narrows the Script to
      // that episode, and its block stays the active one.
      await tester.tap(find.byKey(const Key('active-episode-chip')));
      await pumpFrames(tester);
      await tester.tap(find.byKey(const Key('episode-scope-pick-e-299')));
      await pumpFrames(tester, n: 24);
      expect(container.read(activeEpisodeProvider)?.episodeId, 'e-299');
      expect(container.read(activeBlockProvider)?.blockId, 'b-100');
      expect(find.byKey(const Key('script-scene-s-299')), findsOneWidget);
      expect(find.byKey(const Key('script-scene-s-300')), findsNothing);

      // Direction 3: switching back to block 98 removes the episode filter
      // and composes block 98 again.
      await pickBlock(tester, 'b-98');
      expect(container.read(activeBlockProvider)?.blockId, 'b-98');
      expect(container.read(activeEpisodeProvider), isNull);
      expect(find.text('Filter: Block 98'), findsOneWidget);
      expect(find.byKey(const Key('script-scene-s-292')), findsOneWidget);
      expect(find.byKey(const Key('script-scene-s-299')), findsNothing);
    },
  );

  testWidgets('a persisted episode document replayed while the eviction is '
      'still in flight does not drag the abandoned block back', (tester) async {
    seedEpisodeDocument();
    await bootShell(tester);
    expect(container.read(activeEpisodeProvider)?.episodeId, 'e-292');

    // Hold the block switch's eviction open: the persisted document is still
    // readable for the whole window. Both removal paths are gated — the
    // cascade's `removeScope` and the restore's `removeScopeIfMatch` — so the
    // assertions below really run against a retained document.
    episodeStore!.gate = Completer<void>();
    await pickBlock(tester, 'b-100');
    expect(container.read(activeBlockProvider)?.blockId, 'b-100');
    expect(container.read(activeEpisodeProvider), isNull);
    expect(
      episodeDocumentPresent(),
      isTrue,
      reason: 'the eviction is still in flight, so the document is readable',
    );

    // A shell rebuild inside the window (a persisted-map re-read, a repair
    // pass, a token refresh — all of them rebuild this widget).
    container.invalidate(activeEpisodePersistedProvider);
    await pumpFrames(tester, n: 24);

    expect(
      container.read(activeBlockProvider)?.blockId,
      'b-100',
      reason: 'the abandoned block must not come back',
    );
    expect(
      container.read(activeEpisodeProvider),
      isNull,
      reason: 'the persisted episode must not be replayed',
    );
    expect(
      episodeDocumentPresent(),
      isTrue,
      reason:
          'the rebuild must have been refused against a READABLE document, '
          'not against one that was already gone',
    );

    episodeStore!.gate!.complete();
    episodeStore!.gate = null;
    await pumpFrames(tester, n: 24);
    expect(container.read(activeBlockProvider)?.blockId, 'b-100');
    expect(container.read(activeEpisodeProvider), isNull);
    expect(
      episodeDocumentPresent(),
      isFalse,
      reason: 'once the window closes the refused document is evicted',
    );
  });

  testWidgets('a pending block document read defers the episode replay instead '
      'of admitting an abandoned scope', (tester) async {
    // The two documents disagree (a failed eviction, a dev data reset): the
    // block scope remembers block 100, the episode document still names
    // episode 292 of block 98. Their reads settle in storage order, and nothing
    // in the app orders them — so hold the AUTHORITY (the block document) back
    // and let the episode document arrive first.
    seedEpisodeDocument();
    seedBlockDocument(blockId: 'b-100', number: 100);
    blockStore = GatedBlockStore(const FlutterSecureStorage());
    blockStore!.gate = Completer<void>();

    await bootShell(tester);

    // The window the bug lived in: previously a pending block read mapped to
    // "no document", the episode was replayed, and `ActiveEpisode.set`
    // cascaded block 98 — beating the block document that names block 100.
    expect(
      container.read(activeEpisodeProvider),
      isNull,
      reason: 'an unresolved block document is not "nothing to disagree with"',
    );
    expect(
      container.read(activeBlockProvider)?.blockId,
      isNot('b-98'),
      reason: 'a deferred replay must not cascade its block',
    );

    blockStore!.gate!.complete();
    await pumpFrames(tester, n: 24);

    // The rebuild after the read settles decides on the REAL document, and the
    // disagreement is resolved in the block document's favour — then evicted.
    expect(container.read(activeEpisodeProvider), isNull);
    expect(container.read(activeBlockProvider)?.blockId, isNot('b-98'));
    final persisted = await container.read(
      activeEpisodePersistedProvider.future,
    );
    expect(persisted.containsKey('season-1'), isFalse);
  });

  testWidgets('deferring on a pending block read does not lose an AGREEING '
      'replay', (tester) async {
    // The control for the guard above: with no disagreement to resolve, the
    // deferral must still end in the #765 replay (episode + its block), never
    // in a silently dropped cold-start scope.
    seedEpisodeDocument();
    seedBlockDocument(blockId: 'b-98', number: 98);
    blockStore = GatedBlockStore(const FlutterSecureStorage());
    blockStore!.gate = Completer<void>();

    await bootShell(tester);
    expect(container.read(activeEpisodeProvider), isNull);

    blockStore!.gate!.complete();
    await pumpFrames(tester, n: 24);

    expect(container.read(activeEpisodeProvider)?.episodeId, 'e-292');
    expect(container.read(activeBlockProvider)?.blockId, 'b-98');
  });

  testWidgets('a persisted episode document of another block is refused on '
      'cold start — and evicted', (tester) async {
    // The block scope is already block 100 (restored/remembered), while the
    // episode document still names block 98 — the stale pair a failed
    // eviction or a dev data reset leaves behind.
    seedEpisodeDocument();
    container
        .read(activeBlockProvider.notifier)
        .set(seasonId: 'season-1', blockId: 'b-100', blockNumber: 100);
    await bootShell(tester);

    expect(container.read(activeBlockProvider)?.blockId, 'b-100');
    expect(container.read(activeEpisodeProvider), isNull);

    // The stale document is evicted (compare-and-remove on the episode id), so
    // the next cold start starts clean.
    await pumpFrames(tester, n: 24);
    final persisted = await container.read(
      activeEpisodePersistedProvider.future,
    );
    expect(persisted.containsKey('season-1'), isFalse);
  });
}
