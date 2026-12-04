<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# 1046 — A block switch is one coherent scope change, and a persisted episode never re-cascades an abandoned block

## Why

Issue #1046 reports that changing the block through the shell's scope pill does
not reliably retarget the Script view: episodes and scenes of the previous block
stay visible, the new block's episodes never appear, and after an AI import the
imported episode looks as though it was never created. The likely root cause it
names is `BlockScopePickerScaffold` "setting only `activeBlockProvider`" and
`seasonScriptFetch` giving a same-season episode scope precedence over the block
scope.

**Verified against `main` (87e61925) — the pick path is already correct.** The
pill's picker goes through `ActiveBlock.set`, which since #765 (PR #785) calls
`ActiveEpisode.clearForForeignBlock`: memory always, and the per-season document
for the same season, so the stale pair cannot survive either. Measured, not
argued:

- a provider-level run (episode 292 of block 98 in scope, pill-switch to block
  100) clears the episode scope and recomposes to block 100's episodes — with
  `GET /v1/episodes?block_id=b-100` issued;
- the same at widget level through the real shell (`active-scope-chip` →
  `block-scope-picker` → `block-scope-pick-b-100`): the pill reads
  `Filter: Block 100`, the episode chip falls back to its neutral arm, and the
  Script renders only block 100's rows — in both directions and on the return
  switch.

So the reported symptom is real but its identified cause is not the one that
survives on this tree. What DOES survive is the second half of the issue's
implementation notes: *"Guard asynchronous restore/repair writes so an old
persisted episode cannot re-cascade its block after the user has picked a new
one."*

`ActiveBlock.set`'s eviction is an asynchronous secure-storage write, while
`AppShell._restoreEpisodeScope` replays `activeEpisodePersistedProvider` on
**every** shell build (tab switch, token refresh, repair pass, persisted-map
re-read). Between the pick and that write settling, the persisted map still
serves the abandoned document, the restore sees an empty in-memory scope and
replays it — and because replaying goes through `ActiveEpisode.set`, it
re-cascades the block the user just left. The same mismatch is reachable
without any race: a failed eviction write, a dev data reset, or a pre-#765
document shape leaves a persisted block document and a persisted episode
document that name different blocks, and on the next cold start the episode
document wins (it is replayed last and cascades).

Reproduced deterministically before the fix: a widget test holding the eviction
write open (`GatedEpisodeStore`), forcing a shell rebuild inside the window
(`invalidate(activeEpisodePersistedProvider)`) replayed episode 292 and put the
block scope back to 98 — the pill and the Script then named the abandoned block,
which is exactly the "episodes of the newly selected block never appear"
symptom.

## Decision

- **D1 — the block scope is the authority over a block switch.** A persisted
  episode document is replayed only when it agrees with the block scope: the
  LIVE scope when it belongs to that season (the eviction-window case),
  otherwise the PERSISTED per-season block document (the cold-start case, where
  the live scope is still unset and the block resolution restores it from
  exactly that document). With neither present there is nothing to disagree
  with, so the replay (and its #765 cascade) stands. The rule is one pure
  function — `episodeScopeRestoreAllowed` in `lib/auth/active_episode.dart` — so
  both sources are unit-testable without a widget tree.
- **D2 — the guard is checked twice: in `build` and again in the deferred
  microtask.** The restore has always been deferred (mutating a provider during
  build throws); a pick that lands inside that gap must not be undone by a
  decision taken before it.
- **D3 — a refused document is evicted, not merely ignored.** Otherwise a stale
  pair would sit in secure storage forever (the #879 repair only evicts
  episodes a *loaded projection* no longer serves — a still-existing episode of
  the wrong block is not dead, only abandoned). The eviction is the #879-style
  compare-and-remove on the episode id (`removeScopeIfMatch`), so a fresh pick
  that landed after the read is never deleted.
- **D4 — one eviction attempt per pair per shell lifetime.** The store's
  `removeScopeIfMatch` cannot distinguish "evicted" from "already gone", so an
  unconditional `invalidate` after it would rebuild the shell into the same
  refusal forever. `AppShellState` records the attempted `<season>/<episode>`
  pairs and invalidates once; a failed write costs that one attempt, and the
  in-memory guard keeps the refusal correct regardless.
- **D5 — a pending block document is not "nothing to disagree with".** The two
  documents are independent secure-storage reads, so either can arrive first;
  mapping a *pending* block read to `null` would admit the episode exactly when
  the authority is still unknown, and its cascade would then beat the document
  that names another block. The restore therefore DEFERS while the block
  document is unresolved — the shell rebuilds when it settles and the retry
  decides on the real document — and the deferred write re-checks only the LIVE
  block scope, since every write moves the live scope before the document
  (re-reading a pending document there would reopen the same hole). A settled
  read with no document for the season keeps the #765 replay, so a cold start
  that remembers only an episode still cascades its block.
- **D6 — no new seam, no new request, no backend change.** The block pick path,
  `seasonScriptFetch`'s episode precedence (#709/#765) and the Drift/Hierarchy
  cache keys stay exactly as they are; their correctness is now pinned by
  regression tests instead of being assumed. The fix is client-side only; no
  data migration, no projection change (episode 292 and its 40 scenes stay
  untouched).

## Non-goals

- Re-litigating the scope seams that already work (`ActiveBlock.set`'s reverse
  cascade, `seasonScriptFetch`'s episode precedence): they are covered with
  tests, not rewritten.
- Caching semantics of the read seams (`episodesListFetch`,
  `scenesListFetch`): the caches are keyed by block/episode and were verified
  to be scope-clean, so no "last-good rows across scopes" defect exists to fix.
- An offline queue, or any change to the AI-import apply flow itself: the
  post-import navigation sets both scopes through the same seams and now
  inherits the guard.

## Risks

- **A legitimate replay could be refused** if the persisted block document is
  stale while the episode document is fresh. That ordering is already the
  contract (#765: a block switch drops the episode scope, so the block document
  is the newer of the two); a genuinely newer episode pick always writes both.
- **The eviction adds one secure-storage write** on the mismatch path only
  (a cold start or a rebuild inside the eviction window).

## Validation

- Unit: `episodeScopeRestoreAllowed` (live-scope, persisted-scope,
  foreign-season, neither-source branches); the composition-level switch
  regression in `season_script_controller_test.dart` — including a
  counter-proof that a retained episode scope keeps the OLD block's rows and
  never issues the new block's read, so the passing assertions are load-bearing.
- Widget: `block_switch_scope_test.dart` — cold start → pill switch → the pill
  label, the neutral episode chip, the loading state (no old-block rows), the
  new block's read, both directions plus the return switch; the eviction-window
  re-play; the cold-start mismatch (refused + evicted); the pending-document
  deferral (a mismatching episode is NOT admitted while the block document is
  unresolved, and the resolved document then wins) with the agreeing-replay
  control (D5).

Both halves of the deferral were verified load-bearing: with the pending-read
check removed, the mismatching cold start admits episode 292 **and** cascades
block 98 (`ActiveEpisodeScope(… blockId: b-98 …)` on the failing expectation),
which is the finding restated.
