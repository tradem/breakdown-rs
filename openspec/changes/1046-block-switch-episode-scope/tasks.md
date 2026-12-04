<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Tasks — issue #1046

## 1. Scope-transition guard (the one real gap)

- [x] 1.1 `lib/auth/active_episode.dart` — `episodeScopeRestoreAllowed`
      (pure): a persisted episode document is replayable only when it agrees
      with the block scope (live scope for that season first, then the
      persisted per-season block document; no block scope anywhere → replay
      stands). Doc comment states why: the block scope is the authority over a
      block switch, and the eviction is asynchronous.
- [x] 1.2 `lib/features/shell/app_shell.dart` — `_restoreEpisodeScope` refuses a
      mismatching document (both in `build` and again in the deferred
      microtask, so a pick landing inside the gap is not undone).
- [x] 1.3 `lib/features/shell/app_shell.dart` — `_evictAbandonedEpisodeScope`:
      #879-style compare-and-remove on the episode id, one attempt per
      `<season>/<episode>` pair per shell lifetime (`_abandonedEpisodeScopes`),
      single `invalidate` after it settles. No rebuild loop.
- [x] 1.4 `lib/features/shell/app_shell.dart` — the restore DEFERS while the
      block document read is pending (a pending read is not "nothing to
      disagree with"; the two documents are unordered), and the deferred write
      re-checks the LIVE block scope against the document value this build
      resolved (CodeRabbit review on #1048).

## 2. Regression tests (the pick path itself already worked — pinned, not fixed)

- [x] 2.1 `test/auth/active_episode_test.dart` — unit coverage of the guard:
      live scope wins, persisted block document decides without a live scope,
      a foreign season's live scope is not the authority, no block scope at all
      → replay.
- [x] 2.2 `test/unit/scenes/season_script_controller_test.dart` — composition
      regression through the real notice seams: episode A of block A → pill
      switch to block B (episode cleared, block B's episodes read and composed)
      → episode pick in block B (narrowed) → back to block A (filter gone).
      Plus a counter-proof that a retained episode scope keeps block A's rows
      and never issues block B's read.
- [x] 2.3 `test/features/shell/block_switch_scope_test.dart` — widget level
      through the shell: cold start restore, block-pill switch (label, neutral
      episode chip, `script-loading` instead of old-block rows, `b-100` read
      issued, then only block 100's rows), episode pick in the new block, and
      the return switch. Second test: a rebuild inside the eviction window
      (`GatedEpisodeStore`) must not drag the abandoned block back. Third test:
      a cold-start mismatch is refused AND evicted.
- [x] 2.4 Test harness note recorded in the test file: the episode store must be
      constructed inside the fake-async zone (a `setUp`-created store's mutex
      `await` never resumes under `tester.pump`), otherwise the eviction
      assertions silently test nothing.
- [x] 2.5 The two pre-existing cold-start restore tests (`app_shell_test.dart`
      groups 5.4 / 5.6) now provide `activeBlockPersistedProvider` explicitly:
      the block document became an INPUT of the restore, and an un-stubbed store
      read leaves the restore deferred for the whole test. Verified load-bearing
      both ways — removing the pending-read guard makes the new widget tests
      fail on `ActiveEpisodeScope(blockId: b-98)` while the block document names
      block 100.
- [x] 2.6 `GatedEpisodeStore` holds BOTH removal paths (`removeScope` and
      `removeScopeIfMatch`) and the eviction-window test asserts its own premise
      — the document is readable before the forced rebuild, still readable
      after it, and gone only once the window closes (CodeRabbit review on
      #1048). Ungating `removeScopeIfMatch` makes that assertion fail
      (`Expected: true` / `Actual: <false>`), so the window is exercised rather
      than assumed.

## 3. Housekeeping

- [x] 3.1 `frontend-flutter/pubspec.yaml` — `0.5.0-alpha.4+159` →
      `0.5.0-alpha.5+160` (same convention as #879).
- [x] 3.2 Spec delta (`specs/flutter-navigation-shell/spec.md`): the existing
      "Episode Scope Implies Its Block Scope" requirement gains the persisted-
      document guard and its two scenarios.
- [x] 3.3 No backend change, no OpenAPI change, no generated-file edit, no new
      ARB key.
