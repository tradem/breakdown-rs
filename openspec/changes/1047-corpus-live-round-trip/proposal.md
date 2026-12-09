<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# 1047 — the Golden Corpus round trip through the public API

## Why

Issue #1045 shipped the acceptance suite (`api/tests/ai_import_round_trip`) with a
hand-written three-scene PDF and a local model double. Its harness doc-comment said
"the live/nightly mode reads the manifest instead — same assertions, real documents",
and **no such mode existed**: `grep manifest` in the runner found only that comment,
and no environment variable switched anything.

That is exactly the hole issue #1047 fell into. Its symptom was three uploaded scripts,
three created episodes and **zero persisted scenes** — with every gate green, because
nothing anywhere asserted a real document end to end:

| Gate | What it actually proved |
|---|---|
| `ai_import_round_trip` (PR) | the pipeline works on a hand-written PDF + double |
| `ai_document_eval_corpus` (infra, nightly) | the PARSER segments a real document correctly |
| `ai_llm_smoke_test` (nightly) | the provider answers on one chunk of a real document |
| — | **nothing asserted that a real document's scenes reach the read model** |

Criterion 10 of #1047 ("the full corpus API acceptance test … passes and would fail on
any recurrence of the empty-episode state") could therefore not be met by any existing
test, and criterion 1/2 could not be evaluated at all.

## What

A second Gherkin runner, `api/tests/ai_import_corpus_live` (`harness = false`, own
target), drives the **same** harness with `mode = None`:

- the document comes from `AI_EVAL_CORPUS_DIR`, its declared scene count and label
  sequence from `config/ai_eval_corpus.tsv` — the manifest the extraction sweep already
  reads, so one contract instead of two that can drift;
- the provider is the operator's (`AI_LLM_PROVIDER` / `AI_LLM_MODEL` /
  `AI_LLM_API_KEY`, the nightly LLM smoke's variables), so nothing is defaulted
  silently;
- the flow is upload → review → apply → read back → replay, all through the public
  HTTP API.

### Asserted (blocking)

1. the import job reaches `succeeded`;
2. the review carries the manifest's declared scene count;
3. **the read model carries every approved row — and not zero** (the #1047 symptom);
4. the read model carries the manifest's label sequence, in order (the #1023
   off-by-one that a count assertion could not see);
5. every completeness gap names a scene the read-back carries (a verdict about a
   document that was never written);
6. replaying the same review changes neither the fingerprint nor the write path
   (adopt, never duplicate).

### Reported, not asserted

The **gap count** and the fields those gaps name. A real script through a real model may
legitimately leave a blank synopsis or an undressed figure; a gate that went red for the
provider's honesty would be ignored within a week and would take the six assertions
above with it.

## How the harness was shared without duplicating it

`Harness::shared(Binding)` takes the model binding from the CALLER, never from the
environment:

- `Binding::Double` starts the local double and redirects provider calls
  (`AI_IMPORT_TEST_PROVIDER_BASE_URL`) — the PR gate, unchanged;
- `Binding::Live` uses the operator's provider and leaves that redirect alone, but
  **announces** it when set: an inherited redirect must never look like a paid sweep
  that passed. It is also the one affordable way to exercise this path without paying
  (used for the local dry run below).

`begin(Some(mode), label)` and `begin(None, label)` are the two document sources; the
settle condition and expectation become owned/optional so a corpus document's exact
per-row cast/beat counts can be **derived from its own preview** instead of being
relaxed to "at least one row" — the relaxation that would have let the empty-episode
defect pass.

## Verification performed

- Fixture suite (Docker, `BREAKDOWN_FULL_STACK_TESTS=1`): 4 scenarios / 23 steps pass
  — the shared harness did not regress.
- Live runner, local dry run against a fabricated one-document corpus plus an
  OpenAI-compatible stub (`AI_IMPORT_TEST_PROVIDER_BASE_URL`): 1 scenario / 5 steps pass,
  per-document report line emitted.
- Negative controls, both red as designed:
  - manifest declaring 4 scenes for a 3-scene document → "the document declares 4
    scene(s), the preview carries 3";
  - manifest declaring `labels=1|2|4` → "must list the document's declared scene
    numbers in order".
- `api_import_corpus_manifest` (9 unit tests, fast `contract` harness): the manifest
  parser, the label run/list forms, the partial-corpus failure, the cap.
- The committed manifest itself had one row with six of its seven documented columns
  (`Drehplan_1.pdf`, a schedule the round trip skips); the strict parser found it and
  the row now states its trailing `-`.

## Out of scope

- Making the nightly red when a real document is "not clean" (see "Reported").
- Rotating the sweep across documents to fit a smaller budget: `AI_EVAL_CORPUS_LIMIT`
  caps it instead, and the full manifest is one workflow dispatch away.
- Criteria 1/2 of #1047 remain a human judgement on a real backend; this change is what
  makes the evidence for them exist.
