<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

## ADDED Requirements

### Requirement: The Golden Corpus SHALL round-trip through the public API

The AI-import acceptance surface SHALL include a live round trip that drives every
script document listed in `config/ai_eval_corpus.tsv` through
`upload -> review -> apply -> read back -> replay` over the public HTTP API, using the
operator's configured provider (`AI_LLM_PROVIDER` / `AI_LLM_MODEL` /
`AI_LLM_API_KEY`). It SHALL read its expectations from the SAME manifest the
extraction sweep reads, so the two cannot state different contracts, and it SHALL be
gated on `BREAKDOWN_FULL_STACK_TESTS=1` plus `AI_EVAL_CORPUS_DIR` so a PR-gate run
neither starts a container nor spends money. A missing input SHALL skip with the
missing variable named, never silently assert nothing.

The round trip SHALL be blocking on: the import job reaching `succeeded`; the review
carrying the manifest's declared scene count; the read model carrying EVERY approved
row and not zero; the read model carrying the manifest's declared scene-number
sequence in order; every completeness gap naming a scene the read-back carries; and a
replay of the same review changing neither the write path nor the read-model
fingerprint.

The round trip SHALL additionally hold every document to its end parameters (see the
requirement below) and SHALL report the apply's completeness verdict (gap count and
the fields the gaps name) alongside them. The verdict is the apply's own opinion; the
end parameters are asserted on the READ MODEL, because that is what a client sees.

#### Scenario: A declared scene count that does not reach the review fails the sweep

- **WHEN** the manifest declares N scenes for a document and the stored preview carries
  M ≠ N
- **THEN** the sweep fails naming both counts and the document
- **AND** it does not proceed to assert the read model

#### Scenario: An approved row that never reaches the read model fails the sweep

- **WHEN** the reviewer approved M rows and the read model carries fewer than M scenes,
  or zero
- **THEN** the sweep fails naming the document, the approved count and the persisted
  count

#### Scenario: A read model that renumbers the document fails the sweep

- **WHEN** the read model lists scene numbers that differ from the manifest's declared
  sequence
- **THEN** the sweep fails naming the declared and the actual sequence
- **AND** the failure does not depend on the scene count matching

#### Scenario: The completeness verdict is reported next to the end parameters

- **WHEN** a document's apply reports completeness gaps
- **THEN** the sweep reports the gap count and the fields those gaps name
- **AND** the gate's pass/fail is decided by the end-parameter requirement below,
  naming the offending scenes

#### Scenario: Replaying an applied review changes nothing

- **WHEN** the same stored review is applied a second time
- **THEN** the replay appended no event and the read-model fingerprint is unchanged

### Requirement: The round trip SHALL hold every document to its end parameters

For every applied document, the round trip SHALL assert on the read model, as blocking
conditions:

1. every applied scene carries a **non-blank synopsis** (`SceneView.summary`);
2. every scene's synopsis carries a **Decision Model star rating**
   (`synopsis_score`, `0.0..=1.0`, which the client renders as 1–5 stars);
3. every figure the manifest's `cast=` column declares for that document is **present
   with its declared category** (`CharacterView.name` / `CharacterView.category`);
4. every figure a scene casts wears **at least one look in that scene**
   (`SceneView.outfit_beats` against `SceneView.assigned_characters`);
5. every scene is scheduled on **exactly one shooting day**
   (`SceneView.shooting_day_ids`).

Each failure SHALL name the document and the offending scene numbers (or figure names),
and an out-of-range score SHALL be reported apart from an absent one: the Decision
Model pass is best-effort by contract, so "unscored" and "scored wrongly" have
different causes.

Because requirement 2 cannot hold without a Decision Model slot, the live binding SHALL
include `AI_LLM_DECISION_PROVIDER` and `AI_LLM_DECISION_MODEL` (a curated decision model
of that provider), and a missing one SHALL skip with the variable named — never produce
a sweep that asserts unscored scenes. The slot SHALL reuse the extraction credential
(same-key reuse), so a split-billing decision provider is out of scope.

#### Scenario: A scene without a synopsis fails the sweep

- **WHEN** an applied scene's `summary` is absent or blank
- **THEN** the sweep fails naming the document and that scene number

#### Scenario: A synopsis without a star rating fails the sweep

- **WHEN** an applied scene's `synopsis_score` is `None`
- **THEN** the sweep fails naming the document and the unscored scene numbers
- **AND** the failure states that the Decision Model slot is required for the
  assertion to be meaningful

#### Scenario: A declared figure missing from the read model fails the sweep

- **WHEN** the manifest declares a figure (with a category) that the read model does not
  carry, or carries with another category
- **THEN** the sweep fails naming the figure, the declared category and the actual one

#### Scenario: A cast figure without a look fails the sweep

- **WHEN** a scene's `assigned_characters` contains a figure with no `outfit_beats` entry
- **THEN** the sweep fails naming the document, the scene number and the figure

#### Scenario: A scene without exactly one shooting day fails the sweep

- **WHEN** an applied scene carries zero or more than one shooting day
- **THEN** the sweep fails naming the document, the scene number and the day count
