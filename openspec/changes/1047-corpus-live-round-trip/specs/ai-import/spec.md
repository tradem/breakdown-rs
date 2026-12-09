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

The round trip SHALL NOT be blocking on the completeness verdict being clean: a real
script through a real model may leave a blank synopsis or an undressed figure, and the
gap count SHALL be reported per document instead.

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

#### Scenario: An incomplete document is reported, not failed

- **WHEN** a real document applies with completeness gaps that each name a written
  scene
- **THEN** the sweep reports the gap count and the fields those gaps name
- **AND** the scenario passes

#### Scenario: Replaying an applied review changes nothing

- **WHEN** the same stored review is applied a second time
- **THEN** the replay appended no event and the read-model fingerprint is unchanged
