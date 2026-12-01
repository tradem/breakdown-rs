<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# 1014 — The AI-configuration screen gets a real Vision slot (and stops implying it already has one)

## Why

Issue #1014, client half of #1013. The operator asked the question this screen
invites — *"why can I configure either a VLM or an LLM, shouldn't I configure
both?"* — and the screen had two answers, both wrong:

- it has **three** pickers (assistant, image, decision) and **no** vision slot,
  while the Drehplan (schedule PDF) import sends its rendered page images to
  `assistant_model`;
- the `image` picker was labelled **„Bildmodell (optional)"**, which a user reads
  as *the* image model, and it is the **diffusion generation** seam (#673) read
  by **no worker** — it changes nothing about the import. The summary suffix
  `" · Bild: {image}"` reinforced the misreading.

Since #1013 (`[V1]` #1015, `[V2]` #1016, `[V3]` #1017) the wire contract exists:
`vision_provider` / `vision_model` / `vision_vault_key_id` /
`vision_zdr_attested` on the view and on both request bodies,
`GET /v1/ai-import/providers/{provider}/vision-models`
(`list_ai_vision_models`), and `ModelInfo.supports_vision`. The committed
`vendor/breakdown_api/` (**1.14.0**) already carries all of it, so this change is
a pure client change — Part A needs no wire field at all, Part B only consumes
fields that are already generated.

## What changes

### Part A — honest copy + disclosure (no wire dependency)

1. **The generation picker says what it is.** `aiConfigImageModelLabel` becomes
   „Bildgenerierung (optional)" / "Image generation (optional)", a new
   `aiConfigImageGenerationHint` under it states *"Erzeugt Bilder
   (Figuren-Vorschläge). Wird für den Drehplan-Import nicht verwendet."*, and
   `aiConfigImageSuffix` becomes `" · Bildgenerierung: {model}"` so the active
   configuration line cannot be read as "the vision model is set". The picker is
   **not** removed and **not** hidden: `AiConfig.image_model` is a real
   (dormant) field that #673 will consume.
2. **The assistant picker states the recipient of page images.**
   `aiConfigAssistantVisionHint` renders under it in every state (configured,
   first run, pending provider) — the sentence whose absence produced the
   question.
3. **The import surface discloses the missing slot.** `AiVisionModelWarning`
   (`naming_line.dart`) is the `AiDecisionModelWarning` contract verbatim:
   it renders only for a **resolved, non-failed** configuration with no vision
   slot and a **schedule** job in scope (`AiImportPreviewResponse.document_kind`
   — a wire fact, no client inference), offers the route into the AI
   configuration, and stays silent for a configured vision slot, an unconfigured
   account, a pending discovery and a failed discovery. It is a disclosure, not
   a blocker: the server stays the authority.
4. Docs + ARB + goldens (`docs/design/screens/ai-config.md`, the terminology
   glossary, de/en parity, regenerated German-template goldens).

### Part B — the fourth slot

5. **`_VisionSection`** after the assistant + image pickers, before the Decision
   section (issue Q1), in **both** the configured and the first-run form:
   - **Vision provider** dropdown, first entry „— wie Assistent —" (`null` = the
     fallback contract: the assistant pair carries the images);
   - **Vision model** picker fed by the **vision** catalogue
     (`list_ai_vision_models`), never the assistant list and never the
     generation list — with an explicit regression test for the #732 bug class;
     an empty catalogue collapses to „— keine —" + honest hint, and a pending /
     failed catalogue read renders its own state (never an empty picker that
     looks like "no models exist");
   - **„Gleichen Schlüssel wie Extraktion verwenden"** checkbox (the exact
     `aiConfigDecisionSameKey` pattern), rendered only when the vision provider
     IS the extraction provider, plus the key field / remembered-key line;
   - **ZDR attestation** switch for the vision provider;
   - the **refusal** is a rendered state: the six `ai-config.vision-*` problem
     codes get arms in `aiConfigErrorCopy`, so a `422
     ai-config.vision-provider-unsupported` renders its localized in-section
     narrative instead of the generic fallback.
6. **Controller + state**: `selectedVisionProviderKey`, `selectedVisionModelId`,
   `useSameVisionKey`, `visionZdrAttested`, `visionModels` on
   `AiConfigScreenState`, with the `*Touched` drafts (`visionProviderTouched`,
   `visionModelTouched`, `visionSameKeyTouched`) so an untouched field never
   overwrites a stored value, `hasUnsavedChanges` coverage for all four, and
   `setVisionZdrAttested` (turning it OFF is a real dispatched change).
7. **Commit discipline**: the `edit()` guard that re-sent the STORED vision
   triple (so a save could not wipe it) becomes the editor's job —
   `vision_provider`/`vision_model`/`vision_vault_key_id` are now sent from the
   screen state, where `null` is the explicit „— wie Assistent —" pick (the
   patched tri-state serializer emits the `null` the backend reads as "clear").
   A distinct vision provider resolves its credential through the hand-off store
   (new `vision:` namespace twin of `decision:`), and the client refuses a
   missing key with `ai_config.vision_key_missing` **before** dispatching — while
   the server re-validates every rule (defence in depth, never a client-only
   rule).
8. **`supports_vision` in the assistant picker** as a capability marker on the
   model rows (a hint only — never a filter, never a disable).

## Deviations from the issue, stated honestly

- **`vision_zdr_requires_attestation` is not on the wire.** The issue asks for
  the ZDR switch to render only "when the backend says the provider's ZDR is an
  account switch". #1013 shipped that as a server-side predicate only
  (`core::ai::ports::vision_zdr_requires_attestation`), exposed nowhere. The
  client therefore renders the vision ZDR switch whenever a vision provider is
  picked — exactly what the existing primary ZDR switch does — and its copy says
  what the attestation can and cannot do. Replicating the provider policy table
  client-side is forbidden (`AGENTS.md` §1 / §5: no client-side approximation of
  a server policy), so a wire field is the only honest fix and belongs to the
  backend follow-up.
- **The deferred-attestation confirmation machinery is not duplicated.** The
  primary attestation carries credential-identity binding, an edit generation and
  a deferred read-back confirmation (issue #968 review). The vision twin gets the
  semantics the issue names — a drafted value, a real OFF dispatch, a reset on
  provider change (an attestation describes ONE account) — and keeps the rest
  deliberately simple; the note is in the controller.
- **Part A's "no `vendor/breakdown_api` diff" holds**, and Part B needs none
  either: client 1.14.0 already carries the contract.

## Acceptance criteria

Issue #1014 §4, items 1–11, plus the deviations above documented in the screen
spec.

## Tasks

See `tasks.md`.
