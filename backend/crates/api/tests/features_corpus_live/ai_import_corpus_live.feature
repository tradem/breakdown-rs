# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
#
# Issue #1047 criterion 10 (and the live half of #1045 criteria 1 and 2): the REAL
# Golden Corpus goes `upload -> review -> apply -> read back` through the public
# HTTP API, with the operator's own provider.
#
# What a real document cannot be asked for is its own expectations — those come
# from `backend/config/ai_eval_corpus.tsv`, the one manifest that states what "the
# corpus" means, so the round trip and the extraction sweep assert the same
# contract instead of two that can drift.
#
# The assertions are the ones a document-independent gate can make, and each one
# stands for a defect that shipped:
#   * preview rows == the manifest's declared scene count  (a dropped chunk)
#   * persisted scenes == preview rows, and not zero        (the empty episode, #1047)
#   * scene numbers == the manifest's label sequence        (the off-by-one of #1023)
#   * every completeness gap names a scene that was written (a verdict about a
#     document that does not exist)
#   * replaying the same review changes nothing             (adoption, never duplication)
#
# What it deliberately does NOT assert: that a real script comes out "clean". A real
# model may leave a blank synopsis or an undressed figure, and a gate that went red
# for the provider's honesty would be ignored within a week. The gap count is
# printed per document instead.
Feature: The Golden Corpus round-trips through the public API
  The pipeline is real (chunking, the extraction and apply workers, the projectors);
  only the infrastructure is provided by the test, and the provider is the operator's.

  Scenario: Every corpus document persists its declared scenes
    Given the live provider and the golden corpus
    When every corpus script is imported, reviewed and applied twice
    Then every document persists exactly its declared scenes
    And every completeness gap names a scene the read-back carries
    And no projection was dead-lettered and every planned shoot landed
    And re-applying a document's review changes nothing
