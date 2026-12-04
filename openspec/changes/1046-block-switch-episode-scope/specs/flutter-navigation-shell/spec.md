<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# flutter-navigation-shell

## MODIFIED Requirements

### Requirement: Episode Scope Implies Its Block Scope

The client SHALL treat the episode scope and the block scope as one
consistent pair: an episode belongs to exactly one block, so writing the
episode scope SHALL also establish the block scope of that episode's block
for the same season, and the block scope SHALL NEVER move to a different
block while an episode scope from the previous block stays active.

The cascade SHALL live in the single episode-scope write seam
(`ActiveEpisode.set`) so no call site — scope-pill picker, Script view scene
row, schedule tab, episodes screen rows, cold-start restore — can establish
an episode scope without its block scope. The block-scope value SHALL be
sourced from the acted-on episode read DTO (`blockId`), with the block number
carried from the acted-on block DTO when the caller holds it; when no number
is in hand the scope SHALL stay number-less and the block pill SHALL keep its
existing explicit "unknown block" narrative until the CACHE-ONLY number
backfill resolves it. A caller that holds the acted-on block number SHALL
write it even when the block scope already names the same block but is still
number-less (a label-less scope restored from an older document shape), so the
label does not wait for a cache row that may not exist; a block scope that
already carries a number SHALL NOT be rewritten. No additional network read
and no second projection lookup SHALL be introduced, and no block number SHALL
be invented.

The reverse direction SHALL hold as well: switching the block scope to a
different block SHALL drop an episode scope that does not belong to it (from
memory, and — when that episode scope belongs to the switched season — from
its persisted per-season document, so a cold start cannot resurrect the
stale pair). A persisted episode scope restored on cold start SHALL cascade
its block scope for the ACTIVE season only; a scope remembered for a
different season SHALL NOT seed a block scope. Clearing the block scope and
sign-out SHALL keep their existing semantics.

**The block scope SHALL be the authority over a block switch, including
against the persisted documents.** Both scopes are persisted per season and
their evictions/writes are asynchronous, so between a block pick and the
settling of its eviction the persisted episode document still serves the
abandoned scope, and a failed write or a data reset can leave the two
documents permanently disagreeing. The two documents are also INDEPENDENT
reads, so either may arrive first: a still-pending block document SHALL NOT be
treated as "nothing to disagree with" — the replay SHALL be deferred until it
settles (the shell rebuilds when it does) — because admitting the episode would
cascade a block scope that then beats the document naming another block. A
persisted episode document SHALL therefore be replayed only when it agrees with
the block scope — the LIVE scope when that scope belongs to the season in
question, otherwise the RESOLVED persisted per-season block document — and the
agreement SHALL be re-checked in the deferred restore write, so a pick that
lands inside the deferral gap is never undone. With a settled block document
that names no block for the season the replay (and its cascade) SHALL stand
unchanged. A refused document SHALL be evicted with a compare-and-remove on
the episode id (never deleting a fresh pick) instead of being left in storage,
and the eviction SHALL be attempted at most once per season/episode pair per
shell lifetime so a non-idempotent store result cannot rebuild the shell into
the same refusal.

#### Scenario: Picking an episode with only a season selected sets the block scope

- **WHEN** only a season is active (no block scope) and the user picks an
  episode through the episode scope pill.
- **THEN** the episode scope is set from the picked episode, the block scope
  is set to that episode's block for the same season, and the block pill
  renders that block — with its number when the acted-on DTO carried one, or
  its honest "unknown block" narrative until the cache-only backfill resolves
  it.

#### Scenario: Opening a scene from the Script view sets both scopes

- **WHEN** the user taps a scene row in the Script view's season-wide
  composition.
- **THEN** both the episode scope and the block scope are set from the row's
  acted-on DTOs before the scene detail screen is pushed, and the block pill
  labels the block the row belongs to.

#### Scenario: A restored episode scope cascades its block scope

- **WHEN** the app cold-starts with a persisted episode scope for the active
  season and no in-memory block scope.
- **THEN** the restore sets the episode scope and cascades the block scope
  for that same season, so the shell never shows a highlighted episode pill
  next to an unset block pill.

#### Scenario: A foreign season's remembered episode never seeds a block scope

- **WHEN** a persisted episode scope exists for a season other than the active
  one.
- **THEN** no block scope is set from it; the existing season-switch handling
  (discard, or the active season's own remembered scope) decides the shell's
  scopes.

#### Scenario: Switching the block scope drops a foreign episode scope

- **WHEN** an episode scope belongs to block A and the user switches the block
  scope to block B.
- **THEN** the episode scope is cleared (memory and, for the same season, its
  persisted document), the shell never displays the pair "block B · episode of
  block A", and the episode pill falls back to its neutral arm for block B.
- **AND** the Script view composes block B: block B's episode list is read and
  rendered, the abandoned episode's rows are gone, and no loading or error
  state presents block A's rows as block B's data.

#### Scenario: A shell rebuild during the eviction window does not resurrect the abandoned scope

- **WHEN** the block scope has just been switched from block A to block B and
  the persisted episode document of block A has not been evicted yet (the
  secure-storage write is still in flight), and the shell rebuilds for any
  reason.
- **THEN** the persisted document is not replayed: the block scope stays block
  B and no episode scope is established from it.

#### Scenario: A cold start with disagreeing documents prefers the block document

- **WHEN** the app cold-starts with a persisted block document naming block B
  and a persisted episode document naming an episode of block A of the same
  season (a failed eviction, a dev data reset, or a pre-#765 document shape).
- **THEN** the episode document is not replayed (the block scope stays block
  B, the episode pill shows its neutral arm) and the stale document is evicted
  so the next cold start starts clean.

#### Scenario: The block document's read order does not decide the outcome

- **WHEN** the app cold-starts and the persisted episode document resolves
  BEFORE the persisted block document (the two reads share no ordering), and
  the documents disagree.
- **THEN** no episode scope is established while the block document is still
  pending (nothing is decided against an unknown authority, and no block scope
  is cascaded from the episode), and once it settles the disagreement is
  resolved in the block document's favour.
- **AND** when the documents AGREE, the deferral still ends in the replay
  (episode scope plus its block scope), so a cold start that remembers only an
  episode is not silently dropped.

#### Scenario: A known block number completes a label-less matching scope

- **WHEN** the block scope already names the acted-on episode's block but
  carries no block number, and the call site holds the block number from the
  acted-on block DTO.
- **THEN** the number is written into the block scope (the pill labels the
  block immediately instead of waiting for the cache-only backfill), the
  episode scope is untouched, and a scope that already carries a number is
  never rewritten.

#### Scenario: No fabricated block number

- **WHEN** the cascade establishes a block scope without a known block number.
- **THEN** the block pill shows its explicit unknown-block narrative until the
  existing cache-only backfill resolves the number, and no network request is
  issued to obtain it.
