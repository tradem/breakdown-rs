// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: space-bunny (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)

// Tier 1 unit tests for the season-wide chronological script composition
// (issue #610, view "Script"). Pure merge logic first, then the provider
// against fake fetch seams — both the Ok AND the Err/partial branches
// (AGENTS.md §6: an unmatched error path is a visible coverage hole).
// No Flutter imports beyond the test harness.

import 'package:breakdown_api/breakdown_api.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_secure_storage_platform_interface/flutter_secure_storage_platform_interface.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fpdart/fpdart.dart';

import 'package:frontend_flutter/auth/active_block.dart';
import 'package:frontend_flutter/auth/active_episode.dart';
import 'package:frontend_flutter/core/problem_error.dart';
import 'package:frontend_flutter/core/result.dart';
import 'package:frontend_flutter/features/blocks/blocks_controller.dart';
import 'package:frontend_flutter/features/episodes/episodes_controller.dart';
import 'package:frontend_flutter/features/scenes/scenes_controller.dart';
import 'package:frontend_flutter/features/scenes/season_script_controller.dart';

import '../../support/fake_secure_storage.dart';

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

SceneView _scene(String id, String episodeId, {int? number, String? summary}) =>
    SceneView(
      (b) => b
        ..id = id
        ..episodeId = episodeId
        ..sceneNumber = number
        ..summary = summary
        ..assignedCharacters.replace(const <String>[])
        ..shootingDayIds.replace(const <String>[])
        ..isScheduleSet = false
        ..updatedAt = DateTime.utc(2026, 1, 1)
        ..version = 1,
    );

SeasonView _season() => SeasonView(
  (b) => b
    ..archived = false
    ..id = 'season-1'
    ..number = 1
    ..projectId = 'project-1'
    ..updatedAt = DateTime.utc(2026, 1, 1)
    ..version = 1,
);

void main() {
  group('mergeScriptParts (pure)', () {
    test('merges episodes into ONE scene_number-ordered list', () {
      final rows = mergeScriptParts([
        ScriptEpisodePart(
          block: _block('b-1', 1),
          episode: _episode('e-2', 2, 'b-1'),
          scenes: [
            _scene('s-13', 'e-2', number: 13),
            _scene('s-14', 'e-2', number: 14),
          ],
        ),
        ScriptEpisodePart(
          block: _block('b-1', 1),
          episode: _episode('e-1', 1, 'b-1'),
          scenes: [
            _scene('s-2', 'e-1', number: 2),
            _scene('s-1', 'e-1', number: 1),
          ],
        ),
      ]);

      expect(rows.map((r) => r.scene.id).toList(), [
        's-1',
        's-2',
        's-13',
        's-14',
      ], reason: 'the script is ONE continuous list, not per-episode groups');
    });

    test('a scene without a projected number sorts LAST', () {
      final rows = mergeScriptParts([
        ScriptEpisodePart(
          block: _block('b-1', 1),
          episode: _episode('e-1', 1, 'b-1'),
          scenes: [_scene('s-none', 'e-1'), _scene('s-3', 'e-1', number: 3)],
        ),
      ]);

      expect(rows.map((r) => r.scene.id).toList(), ['s-3', 's-none']);
    });

    test('equal scene numbers keep a deterministic episode order', () {
      final rows = mergeScriptParts([
        ScriptEpisodePart(
          block: _block('b-1', 1),
          episode: _episode('e-2', 2, 'b-1'),
          scenes: [_scene('s-b', 'e-2', number: 5)],
        ),
        ScriptEpisodePart(
          block: _block('b-1', 1),
          episode: _episode('e-1', 1, 'b-1'),
          scenes: [_scene('s-a', 'e-1', number: 5)],
        ),
      ]);

      expect(rows.map((r) => r.scene.id).toList(), ['s-a', 's-b']);
    });

    test('no parts yields no rows (not a crash)', () {
      expect(mergeScriptParts(const []), isEmpty);
    });
  });

  group('effectiveEpisodeScope (pure, issue #709)', () {
    test('no scope → no episode filter', () {
      expect(effectiveEpisodeScope(null, 'season-1'), isNull);
    });

    test('a foreign-season scope is ignored (the chip\'s rule)', () {
      final scope = ActiveEpisodeScope(
        seasonId: 'season-2',
        blockId: 'b-9',
        episodeId: 'e-9',
        episodeNumber: 9,
      );
      expect(effectiveEpisodeScope(scope, 'season-1'), isNull);
    });

    test('a same-season scope applies', () {
      final scope = ActiveEpisodeScope(
        seasonId: 'season-1',
        blockId: 'b-1',
        episodeId: 'e-1',
        episodeNumber: 1,
      );
      expect(effectiveEpisodeScope(scope, 'season-1'), same(scope));
    });
  });

  group('episode scope filtering (issue #709)', () {
    late ProviderContainer container;

    Result<List<BlockView>> blocksResult = Right(const []);
    Result<List<EpisodeView>> episodesResult = Right(const []);
    final sceneFetches = <String>[];
    final Map<String, Result<List<SceneView>>> scenesByEpisode = {};

    Future<void> setUpContainer() async {
      sceneFetches.clear();
      container = ProviderContainer(
        retry: (_, _) => null,
        overrides: [
          blocksListFetchProvider('season-1')
              .overrideWith((ref) async => blocksResult),
          episodesListFetchProvider(
            'b-1',
            'season-1',
          ).overrideWith((ref) async => episodesResult),
          for (final entry in scenesByEpisode.entries)
            scenesListFetchProvider(entry.key).overrideWith((ref) async {
              sceneFetches.add(entry.key);
              return entry.value;
            }),
        ],
      );
      addTearDown(container.dispose);
    }

    test(
      'the episode scope wins: only the scoped episode\'s scenes compose',
      () async {
        blocksResult = Right([_block('b-1', 1)]);
        episodesResult = Right([
          _episode('e-1', 1, 'b-1'),
          _episode('e-2', 2, 'b-1'),
        ]);
        scenesByEpisode.addAll({
          'e-1': Right([_scene('s-1', 'e-1', number: 1)]),
          'e-2': Right([_scene('s-2', 'e-2', number: 2)]),
        });
        await setUpContainer();
        container
            .read(activeEpisodeProvider.notifier)
            .state = ActiveEpisodeScope(
          seasonId: 'season-1',
          blockId: 'b-1',
          episodeId: 'e-2',
          episodeNumber: 2,
        );

        final result = await container.read(
          seasonScriptFetchProvider(_season()).future,
        );

        final script = result.getRight().toNullable()!;
        expect(script.isPartial, isFalse);
        expect(script.rows.map((r) => r.scene.id), ['s-2']);
        // Fewer reads, same result: the other episode is never fetched.
        expect(sceneFetches, ['e-2']);
      },
    );

    test('a foreign-season episode scope is ignored entirely', () async {
      blocksResult = Right([_block('b-1', 1)]);
      episodesResult = Right([
        _episode('e-1', 1, 'b-1'),
        _episode('e-2', 2, 'b-1'),
      ]);
      scenesByEpisode.addAll({
        'e-1': Right([_scene('s-1', 'e-1', number: 1)]),
        'e-2': Right([_scene('s-2', 'e-2', number: 2)]),
      });
      await setUpContainer();
      container.read(activeEpisodeProvider.notifier).state = ActiveEpisodeScope(
        seasonId: 'season-2',
        blockId: 'b-9',
        episodeId: 'e-9',
        episodeNumber: 9,
      );

      final result = await container.read(
        seasonScriptFetchProvider(_season()).future,
      );

      final script = result.getRight().toNullable()!;
      expect(script.rows.map((r) => r.scene.id).toList(), ['s-1', 's-2']);
    });

    test('a stale scope (episode not among the loaded parts) composes '
        'no rows — the honest empty state', () async {
      blocksResult = Right([_block('b-1', 1)]);
      episodesResult = Right([_episode('e-1', 1, 'b-1')]);
      scenesByEpisode.addAll({
        'e-1': Right([_scene('s-1', 'e-1', number: 1)]),
      });
      await setUpContainer();
      container.read(activeEpisodeProvider.notifier).state = ActiveEpisodeScope(
        seasonId: 'season-1',
        blockId: 'b-1',
        episodeId: 'e-gone',
        episodeNumber: 7,
      );

      final result = await container.read(
        seasonScriptFetchProvider(_season()).future,
      );

      final script = result.getRight().toNullable()!;
      expect(script.rows, isEmpty);
      // No failure: the scope is stale, not the reads — the view renders
      // its plain empty state, not a partial notice.
      expect(script.isPartial, isFalse);
    });
  });

  group('seasonScriptFetchProvider', () {
    late ProviderContainer container;

    Result<List<BlockView>> blocksResult = Right(const []);
    Result<List<EpisodeView>> episodesResult = Right(const []);
    Result<List<SceneView>> scenesResult = Right(const []);

    Future<void> setUpContainer() async {
      container = ProviderContainer(
        retry: (_, _) => null,
        overrides: [
          blocksListFetchProvider('season-1')
              .overrideWith((ref) async => blocksResult),
          episodesListFetchProvider(
            'b-1',
            'season-1',
          ).overrideWith((ref) async => episodesResult),
          scenesListFetchProvider('e-1')
              .overrideWith((ref) async => scenesResult),
        ],
      );
      addTearDown(container.dispose);
    }

    test('Ok: composes blocks → episodes → scenes into one list', () async {
      blocksResult = Right([_block('b-1', 1)]);
      episodesResult = Right([_episode('e-1', 1, 'b-1')]);
      scenesResult = Right([
        _scene('s-2', 'e-1', number: 2, summary: 'Zweiter'),
        _scene('s-1', 'e-1', number: 1, summary: 'Erster'),
      ]);
      await setUpContainer();

      final result = await container.read(
        seasonScriptFetchProvider(_season()).future,
      );

      expect(result.isRight(), isTrue);
      final script = result.getRight().toNullable()!;
      expect(script.isPartial, isFalse);
      expect(script.rows.map((r) => r.scene.id).toList(), ['s-1', 's-2']);
      // Each row carries the parent DTOs the detail push consumes (CQRS
      // boundary — no second lookup downstream).
      expect(script.rows.first.episode.id, 'e-1');
      expect(script.rows.first.block.id, 'b-1');
    });

    test('Err: an unreadable block list surfaces as Left', () async {
      blocksResult = const Left(ProblemError(code: 'blocks.forbidden'));
      await setUpContainer();

      final result = await container.read(
        seasonScriptFetchProvider(_season()).future,
      );

      expect(result.isLeft(), isTrue);
      expect(result.getLeft().toNullable()!.code, 'blocks.forbidden');
    });

    test('partial: a failing EPISODE-LIST read degrades VISIBLY too', () async {
      // CodeRabbit review (PR #620): a failed `episodesListFetch` used to
      // collapse to `[]`, so the block contributed nothing while the view
      // still claimed a COMPLETE script. Its scenes are unknown, not
      // empty — the composition now records the failed block.
      blocksResult = Right([_block('b-1', 1)]);
      episodesResult = const Left(ProblemError(code: 'episodes.network'));
      await setUpContainer();

      final result = await container.read(
        seasonScriptFetchProvider(_season()).future,
      );

      final script = result.getRight().toNullable()!;
      expect(script.isPartial, isTrue);
      expect(script.failedBlocks, ['b-1']);
      // Block ids must not be counted as episodes.
      expect(script.failedEpisodes, isEmpty);
      expect(script.rows, isEmpty);
    });

    test(
      'partial: a failing episode degrades VISIBLY, never silently',
      () async {
        blocksResult = Right([_block('b-1', 1)]);
        episodesResult = Right([_episode('e-1', 1, 'b-1')]);
        scenesResult = const Left(ProblemError(code: 'scenes.network'));
        await setUpContainer();

        final result = await container.read(
          seasonScriptFetchProvider(_season()).future,
        );

        final script = result.getRight().toNullable()!;
        expect(script.isPartial, isTrue);
        expect(script.failedEpisodes, ['e-1']);
        expect(script.rows, isEmpty);
      },
    );
  });

  // Issue #1046: a block switch is an explicit scope change. The episode scope
  // and the composition inputs must move with it — in BOTH directions, and the
  // evidence is the effective composition (which blocks/episodes are read and
  // which rows are rendered), never the pill label alone.
  group('block switch retargets the composition (issue #1046)', () {
    late ProviderContainer container;
    final episodeFetches = <String>[];

    final episodesByBlock = <String, List<EpisodeView>>{
      'b-98': [_episode('e-292', 292, 'b-98')],
      'b-100': [
        _episode('e-299', 299, 'b-100'),
        _episode('e-300', 300, 'b-100'),
      ],
    };
    final scenesByEpisode = <String, List<SceneView>>{
      'e-292': [_scene('s-292', 'e-292', number: 1)],
      'e-299': [_scene('s-299', 'e-299', number: 1)],
      'e-300': [_scene('s-300', 'e-300', number: 2)],
    };

    setUp(() {
      FlutterSecureStoragePlatform.instance = FakeSecureStoragePlatform();
      episodeFetches.clear();
      container = ProviderContainer(
        retry: (_, _) => null,
        overrides: [
          blocksListFetchProvider('season-1').overrideWith(
            (ref) async => Right([_block('b-98', 98), _block('b-100', 100)]),
          ),
          for (final entry in episodesByBlock.entries)
            episodesListFetchProvider(entry.key, 'season-1').overrideWith((
              ref,
            ) async {
              episodeFetches.add(entry.key);
              return Right(entry.value);
            }),
          for (final entry in scenesByEpisode.entries)
            scenesListFetchProvider(entry.key)
                .overrideWith((ref) async => Right(entry.value)),
        ],
      );
      addTearDown(container.dispose);
    });

    Future<Set<String>> composedSceneIds() async {
      final result = await container.read(
        seasonScriptFetchProvider(_season()).future,
      );
      return result
          .getRight()
          .toNullable()!
          .rows
          .map((row) => row.scene.id)
          .toSet();
    }

    test('episode A in block A → block B → episode B → block A', () async {
      container
          .read(activeEpisodeProvider.notifier)
          .set(
            seasonId: 'season-1',
            blockId: 'b-98',
            episodeId: 'e-292',
            episodeNumber: 292,
          );
      expect(await composedSceneIds(), {'s-292'});

      // The pill pick: the block scope moves, the episode scope goes with it.
      container
          .read(activeBlockProvider.notifier)
          .set(seasonId: 'season-1', blockId: 'b-100', blockNumber: 100);
      expect(container.read(activeEpisodeProvider), isNull);
      expect(await composedSceneIds(), {'s-299', 's-300'});
      expect(episodeFetches, contains('b-100'));

      // An explicit pick in the NEW block narrows the composition again.
      container
          .read(activeEpisodeProvider.notifier)
          .set(
            seasonId: 'season-1',
            blockId: 'b-100',
            episodeId: 'e-299',
            episodeNumber: 299,
          );
      expect(await composedSceneIds(), {'s-299'});

      // Back to block A: the episode filter is removed, its own rows compose.
      container
          .read(activeBlockProvider.notifier)
          .set(seasonId: 'season-1', blockId: 'b-98', blockNumber: 98);
      expect(container.read(activeEpisodeProvider), isNull);
      expect(await composedSceneIds(), {'s-292'});
    });

    test('a retained episode scope would keep the composition filtered — the '
        'regression this test exists for', () async {
      // Guard against a green test that proves nothing: with the episode scope
      // deliberately re-set after the block switch (the defect the issue
      // reports), the composition DOES keep the old episode, so the assertions
      // above are load-bearing.
      container
          .read(activeEpisodeProvider.notifier)
          .set(
            seasonId: 'season-1',
            blockId: 'b-98',
            episodeId: 'e-292',
            episodeNumber: 292,
          );
      container
          .read(activeEpisodeProvider.notifier)
          .state = const ActiveEpisodeScope(
        seasonId: 'season-1',
        blockId: 'b-98',
        episodeId: 'e-292',
        episodeNumber: 292,
      );
      container
          .read(activeBlockProvider.notifier)
          .set(seasonId: 'season-1', blockId: 'b-100', blockNumber: 100);
      // Retained by hand (bypassing the seam, as a stale replay would).
      container
          .read(activeEpisodeProvider.notifier)
          .state = const ActiveEpisodeScope(
        seasonId: 'season-1',
        blockId: 'b-98',
        episodeId: 'e-292',
        episodeNumber: 292,
      );

      // The stale scope wins over the block scope: the OLD episode's scenes
      // keep rendering and block 100's episodes are never even read — the
      // exact symptom issue #1046 reports.
      expect(await composedSceneIds(), {'s-292'});
      expect(episodeFetches, isNot(contains('b-100')));
    });
  });
}
