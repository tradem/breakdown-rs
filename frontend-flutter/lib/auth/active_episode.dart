// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'dart:async' show unawaited;

import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../data/cache/clock.dart';
import '../data/cache/seasons_cache_providers.dart' show clockProvider;
import 'active_block.dart';
import 'active_block_store.dart';
import 'active_episode_store.dart';

part 'active_episode.g.dart';

/// Whether a PERSISTED episode document may be replayed into the in-memory
/// scope (issue #1046).
///
/// A block switch is an explicit scope change, and the block scope is the
/// authority for it: `ActiveBlock.set` already drops a foreign episode scope
/// in memory AND from the per-season document, but that eviction is an
/// asynchronous secure-storage write. Until it settles, the persisted map
/// still serves the abandoned document, and any shell rebuild in that window
/// would replay it — re-cascading the block the user just left. The same
/// mismatch survives a cold start whenever the two documents disagree (a
/// failed eviction, a data reset, or a restored pre-#765 document shape).
///
/// So a document may be replayed only when it agrees with the block scope:
/// the LIVE scope when it belongs to [seasonId] (that is the case the
/// eviction window leaves behind), otherwise the PERSISTED per-season block
/// document (the cold-start case, where the live scope is still unset — the
/// block resolution provider restores it from exactly that document). With
/// neither source present there is nothing to disagree with, and the replay
/// stands: a cold start that remembers only an episode still cascades its
/// block (issue #765).
bool episodeScopeRestoreAllowed({
  required PersistedEpisodeScope saved,
  required String seasonId,
  required ActiveScope? block,
  required PersistedBlockScope? persistedBlock,
}) {
  if (block != null && block.seasonId == seasonId) {
    return block.blockId == saved.blockId;
  }
  if (persistedBlock != null) return persistedBlock.blockId == saved.blockId;
  return true;
}

/// The client-side active-episode scope (issue #624).
///
/// The episode-level sibling of the active-block scope
/// (`active_block.dart`). The
/// shell's quick-create sheet needs an episode to resolve the two
/// context-sensitive entries ("Neue Szene" / "Neuer Drehtag") from, and the
/// shell tracks no episode today. This scope is set from the `EpisodeView`
/// the user acted on (CQRS boundary — never a second projection lookup)
/// whenever they enter an episode's context, and is changeable through the
/// shell's episode chip picker.
///
/// [episodeNumber] and [episodeName] carry the acted-on episode's
/// locale-neutral label parts so the chip renders a VISIBLE label without a
/// live fetch; the name wins when present, the number is the fallback.
///
/// The scope is persisted per season via [ActiveEpisodeStore] (issue #624):
/// every [set] writes through to secure storage so a cold start restores the
/// remembered pick. Persistence is best-effort — a store failure never
/// breaks the in-memory scope.
class ActiveEpisodeScope {
  const ActiveEpisodeScope({
    required this.seasonId,
    required this.blockId,
    required this.episodeId,
    required this.episodeNumber,
    this.episodeName,
  });

  /// The season the episode belongs to.
  final String seasonId;

  /// The block the episode belongs to (the picker's list scope).
  final String blockId;

  /// The episode id every create command sources its `episode_id` from.
  final String episodeId;

  /// The acted-on episode's number (label fallback).
  final int episodeNumber;

  /// The acted-on episode's name (`null` renders the number label).
  final String? episodeName;

  @override
  bool operator ==(Object other) =>
      other is ActiveEpisodeScope &&
      other.seasonId == seasonId &&
      other.blockId == blockId &&
      other.episodeId == episodeId &&
      other.episodeNumber == episodeNumber &&
      other.episodeName == episodeName;

  @override
  int get hashCode =>
      Object.hash(seasonId, blockId, episodeId, episodeNumber, episodeName);

  @override
  String toString() =>
      'ActiveEpisodeScope(seasonId: $seasonId, blockId: $blockId, '
      'episodeId: $episodeId, number: $episodeNumber)';
}

/// When the process last PICKED each season's episode (issue #879).
///
/// A pick is written *before* the server-side projector carries the new
/// episode and before `GET /v1/episodes` can serve it, so a successful
/// projection read inside that window is not yet evidence that the episode is
/// gone — the projector-lag window §4 of `frontend-flutter/AGENTS.md` models
/// optimistically. `activeEpisodeScopeRepairProvider` therefore refuses to
/// evict a pick younger than `kEpisodeScopeSettleWindow`.
///
/// Deliberately IN MEMORY and per season (bounded by the seasons the user
/// visited, overwritten on every pick): a persisted timestamp would be renewed
/// by the cold-start restore and could never expire, and a cold start must be
/// free to repair a scope the previous session picked.
@Riverpod(keepAlive: true)
class EpisodePickTimes extends _$EpisodePickTimes {
  /// The injectable clock, WATCHED in [build] (not read per `record` call):
  /// reading an auto-dispose provider from outside a build would create it
  /// without a subscription and leave its zero-duration disposal timer pending
  /// — a `testWidgets` teardown failure in every suite that touches a pick.
  Clock _clock = Clock.system;

  @override
  Map<String, ({String episodeId, DateTime at})> build() {
    _clock = ref.watch(clockProvider);
    return const {};
  }

  /// Records a real pick of [episodeId] in [seasonId] (never a restore).
  void record({required String seasonId, required String episodeId}) {
    state = {...state, seasonId: (episodeId: episodeId, at: _clock.now())};
  }
}

/// The sticky active-episode scope. `null` means no episode is in context
/// (fresh boot, signed out, or the scope was cleared) — the quick-create
/// sheet then offers only its context-free entries.
///
/// `keepAlive: true` so the scope survives screen pops; consumers set it on
/// navigation into episode context and clear it on sign-out.
@Riverpod(keepAlive: true)
class ActiveEpisode extends _$ActiveEpisode {
  @override
  ActiveEpisodeScope? build() => null;

  /// Sets the scope from the episode DTO the user acted on, and CASCADES the
  /// active-block scope from the same DTO (issue #765).
  ///
  /// **Invariant — an episode implies its block.** An episode belongs to
  /// exactly one block, so every write of the episode scope also establishes
  /// the block scope. That block scope is not cosmetic: `X-Active-Block` rides
  /// on every request (`ActiveBlockInterceptor`) and the backend rejects a
  /// MISSING header with 400 on the block-scoped routes (episodes, scenes,
  /// shooting days, scene shoots, pieces, characters) — an episode scope
  /// without its block scope would leave the app acting headerless. THIS
  /// method is the one seam: every `activeEpisodeProvider.notifier.set(...)`
  /// call site gets the block scope along, so no future picker or screen can
  /// forget it (the invariant is structural, not a review checklist item).
  ///
  /// The reverse direction — a BLOCK switch dropping an episode scope that no
  /// longer belongs to it — lives in `ActiveBlock.set`, so the two scopes can
  /// never disagree.
  ///
  /// The in-memory state updates synchronously (call sites must observe it
  /// before navigating); the per-season persistence follows fire-and-forget
  /// and refreshes [activeEpisodePersistedProvider] once settled so watchers
  /// converge. The refresh is `mounted`-guarded: the write may settle after
  /// the provider was invalidated or disposed (sign-out, test teardown).
  ///
  /// [blockNumber] is the acted-on block's number when the caller holds the
  /// `BlockView`; `null` is honest — the block chip's CACHE-ONLY number
  /// backfill then resolves the label (never a fabricated number, never a
  /// network fetch).
  ///
  /// [isRestore] marks a write that REPLAYS a persisted scope (the shell's
  /// cold-start restore) instead of a user pick. Only a real pick is recorded
  /// in [episodePickTimesProvider]; a restore must not look like one, or the
  /// repair's projector-lag grace window (issue #879, `activeEpisodeScopeRepair`)
  /// would be renewed on every boot and a dead scope would never be evicted.
  void set({
    required String seasonId,
    required String blockId,
    required String episodeId,
    required int episodeNumber,
    String? episodeName,
    int? blockNumber,
    bool isRestore = false,
  }) {
    state = ActiveEpisodeScope(
      seasonId: seasonId,
      blockId: blockId,
      episodeId: episodeId,
      episodeNumber: episodeNumber,
      episodeName: episodeName,
    );
    if (!isRestore) {
      ref
          .read(episodePickTimesProvider.notifier)
          .record(seasonId: seasonId, episodeId: episodeId);
    }
    unawaited(
      ref
          .read(activeEpisodeStoreProvider)
          .saveScope(
            seasonId: seasonId,
            blockId: blockId,
            episodeId: episodeId,
            episodeNumber: episodeNumber,
            episodeName: episodeName,
          )
          .then((r) {
            r.fold((_) {}, (_) {});
            if (!ref.mounted) return;
            ref.invalidate(activeEpisodePersistedProvider);
          }),
    );
    _cascadeBlockScope(
      seasonId: seasonId,
      blockId: blockId,
      blockNumber: blockNumber,
    );
  }

  /// Establishes the block scope the acted-on episode belongs to (issue #765).
  ///
  /// The existing scope is left untouched when there is nothing left to
  /// improve: it already names this season/block pair AND either already
  /// carries a `blockNumber` (a cascade must never degrade a known label back
  /// to "unknown", and a block id's number is stable) or the caller has no
  /// number to offer. That early return is also what keeps this from looping
  /// with `ActiveBlock.set`'s reverse cascade — the episode is already in
  /// place, so there is nothing to drop.
  ///
  /// A matching scope that is still LABEL-LESS (restored from the pre-#548
  /// document shape) IS completed when the call site holds the acted-on
  /// `BlockView`: the number is authoritative DTO data, so writing it beats
  /// waiting for the chip's cache-only backfill, which never resolves a block
  /// absent from the Drift cache (CodeRabbit review on #785).
  void _cascadeBlockScope({
    required String seasonId,
    required String blockId,
    int? blockNumber,
  }) {
    final current = ref.read(activeBlockProvider);
    if (current != null &&
        current.seasonId == seasonId &&
        current.blockId == blockId &&
        (current.blockNumber != null || blockNumber == null)) {
      return;
    }
    ref
        .read(activeBlockProvider.notifier)
        .set(seasonId: seasonId, blockId: blockId, blockNumber: blockNumber);
  }

  /// Drops the scope because the BLOCK scope moved to a different block
  /// (issue #765): an episode belongs to exactly one block, so the pair
  /// "Block B · Episode of block A" must never be displayable or acted on.
  ///
  /// The in-memory scope always goes (when it is foreign at all). A scope
  /// belonging to [seasonId] additionally has its persisted document evicted,
  /// so a cold start cannot resurrect the stale pair; a scope from ANOTHER
  /// season keeps its document — per-season memory is the season-switch
  /// path's concern (see [discard]).
  void clearForForeignBlock({
    required String seasonId,
    required String blockId,
  }) {
    final current = state;
    if (current == null || current.blockId == blockId) return;
    state = null;
    if (current.seasonId != seasonId) return;
    unawaited(
      ref.read(activeEpisodeStoreProvider).removeScope(seasonId).then((r) {
        r.fold((_) {}, (_) {});
        if (!ref.mounted) return;
        ref.invalidate(activeEpisodePersistedProvider);
      }),
    );
  }

  /// Clears the scope (sign-out / session teardown) including its persisted
  /// entry, so a new session never inherits it.
  void clear() {
    state = null;
    unawaited(
      ref.read(activeEpisodeStoreProvider).clear().then((r) {
        r.fold((_) {}, (_) {});
        if (!ref.mounted) return;
        ref.invalidate(activeEpisodePersistedProvider);
      }),
    );
  }

  /// Drops the IN-MEMORY scope without touching the persisted per-season
  /// documents (issue #624, CodeRabbit review): used when the active season
  /// changes and the new season has no remembered episode — the previous
  /// season's scope must not linger as a foreign chip, while each season
  /// keeps its own persisted entry. (A BLOCK switch uses
  /// [clearForForeignBlock] instead: there the pair is stale for good.)
  void discard() => state = null;
}
