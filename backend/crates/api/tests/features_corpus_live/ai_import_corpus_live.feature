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
# It also holds every document to its END PARAMETERS — the state a costume
# department actually works from, asserted on the read model rather than on the
# apply's own opinion of itself:
#   (a) every scene carries a non-blank synopsis, or the apply's completeness
#       verdict names the blank (`field = "synopsis"`; issues #1081, #1106),
#       asserted on `SceneView.summary`
#   (b) every scene WITH a synopsis carries a Decision Model star rating
#       (`synopsis_score`; a blank stub has nothing to score)
#   (c) every figure the document declares is present with
#       the category it declares                             (manifest `cast=`)
#   (d) every figure a scene casts wears a look in that scene (`outfit_beats`)
#   (e) every scene sits on exactly one shooting day          (`shooting_day_ids`)
#
# The five parameter steps REPORT their tallies; the single `Then every end
# parameter of every document holds` is what fails, with ALL violations at once —
# cucumber stops a scenario at the first failing step, and a gate that answers one
# question per paid sweep is a gate nobody runs.
#
# (b) is why the live binding requires a Decision Model slot: without one every
# score is honestly `None`, and the assertion would be about the configuration
# instead of the document. (c) is the explicit cast check — the expected names and
# categories come from the manifest's `cast=` column, the same statement the
# extraction sweep reads, so the two suites cannot disagree about who is expected.
#
# These are HARD assertions on a CURATED corpus (deliberate, 2026-12-10): a
# document whose figures stay undressed or whose scenes lose their day is a
# finding, not the provider's honesty — except (a)/(b), which since issue #1106
# state the API's own accepted rule: a blank synopsis is allowed when the apply's
# completeness verdict names it (the #1081 stub class), and a scene with a
# synopsis must carry its star rating. The apply's completeness verdict is still
# reported as well, so a red gate shows both what was written and what the apply
# thought about it.
Feature: The Golden Corpus round-trips through the public API
  The pipeline is real (chunking, the extraction and apply workers, the projectors);
  only the infrastructure is provided by the test, and the provider is the operator's.

  Scenario: Every corpus document persists its declared scenes
    Given the live provider and the golden corpus
    When every corpus script is imported, reviewed, gap-resolved and replayed
    Then every document persists exactly its declared scenes
    And every scene carries a non-blank synopsis or is named by the apply verdict
    And every scene with a synopsis carries a star rating
    And every expected cast member is present with its category
    And every figure in every scene wears at least one look
    And every scene is scheduled on exactly one shooting day
    And every end parameter of every document holds
    And every completeness gap names a scene the read-back carries
    And no projection was dead-lettered and every planned shoot landed
    And replaying the gap-resolved review changes nothing
