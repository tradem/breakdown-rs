# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
#
# Issue #1045 acceptance criteria 1, 2, 6, 7, 8, 9, 10: a document goes
# `upload -> review -> apply -> read back` through the public HTTP API, and the
# completeness contract decides whether the result is a clean success.
#
# The scenarios say nothing about HOW the model answer is produced: in the
# deterministic PR gate a local double answers per chunk, in the nightly run the
# real provider reads the confidential corpus. Same steps, same assertions.
Feature: An imported script round-trips through the public API and its completeness is reported
  The pipeline is real (deterministic chunking, the extraction and apply workers,
  the projectors); only the model and the infrastructure are provided by the test.

  Scenario: A complete document applies and satisfies the completeness contract
    Given a composed backend with a "complete" model double
    When the document is imported, reviewed and applied
    Then the completeness verdict is clean
    And the vault accepts a token renewal
    And no projection was dead-lettered
    And the review acknowledged exactly the blocking ambiguity
    And every scene carries a non-blank synopsis
    And every scene carries its cast and one look per cast member
    And every scene is scheduled on exactly one shooting day
    And the apply reports exactly one created day
    And applying the same review again changes nothing

  Scenario: A blank synopsis is reported as an incomplete scene
    Given a composed backend with a "blank_synopsis" model double
    When the document is imported, reviewed and applied
    Then the completeness verdict is not clean
    And the verdict names the field "synopsis" for a scene
    And the verdict does not name the field "shooting_day"

  Scenario: A cast member without a look is reported as an incomplete scene
    Given a composed backend with a "undressed_cast_member" model double
    When the document is imported, reviewed and applied
    Then the completeness verdict is not clean
    And the verdict names the field "cast_look" for a scene
    And the verdict names the figure the gap belongs to

  Scenario: A scene without a shooting day is reported as an incomplete scene
    Given a composed backend with a "missing_day" model double
    When the document is imported, reviewed and applied
    Then the completeness verdict is not clean
    And the verdict names the field "shooting_day" for a scene
    And the verdict does not name the field "synopsis"

  # Issue #1083: a preview whose headings number TWO episode groups applies into two
  # episodes. The read-back is the union of both — reading `applied_episodes.first()`
  # alone saw one group's rows, disagreed with the document on the scene count and
  # reported the difference as missing rows (a false RED: written, never read).
  Scenario: A document with two numbered episode groups reads both back
    Given a composed backend with a "two_episodes" model double
    When the document is imported, reviewed and applied
    Then the read-back is the union of both applied episodes
