<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — every cast figure is dressed, offered a candidate, or named by the gap (issue #1108, ASD-ST100)

Intervention on the AI script import's **wardrobe-gap derivation and offer**
(`core::ai::continuity`, `core::ai::preview`, `infra::ai::outfit_continuity`,
the Flutter gap picker). No new provider call and no change to the extraction
prompt: the fix is representation, not generation.

## Discovery evidence

- **Index:** project `breakdown-rs`; `scripts/check-graph-freshness.sh` was FRESH at commit
  `95bff6b` (`generation 2026-12-15T10:54:37Z`) before this change touched a file.
- **Graph (meaning):** `search_graph` for `unapplied_outfits completeness gap undressed figure
  outfit beat` and `search_code` for `undressed_cast_gaps` locate the one derivation chain:
  `continuity::outfit_continuity_gaps` / `continuity_candidates` →
  `preview::validate_continuity_selections` + `preview::offered_continuity_gaps` →
  `completeness::scene_completeness`, with `outfit_continuity::run_outfit_continuity_pass`
  as the only runner.
- **Text (occurrence):** `rg 'unapplied_outfits'` and `rg 'offered_candidates'` —
  `unapplied_outfits` is only the binding-failure list; the live run log
  (`gh run view 49336590698 --log`) shows 140–182 `cast_look` gaps per document of which
  110–152 have `offered_candidates: []`, including the blank-synopsis scenes.
- **Coverage:** `check_index_coverage` over `core/src/ai/{continuity,preview,completeness}.rs`,
  `infra/src/ai/outfit_continuity.rs` and the Flutter `continuity_gap.dart` → no recorded issue
  (`metadata_changed` after the edits: source re-read after the graph call, best-effort tier).
- **Not the graph (and why):** the confidential corpus PDFs and the GitHub Actions run log are
  data, read directly.

## Root cause (measured in the live sweep)

After the reviewer picked every offered candidate, 69–95 of 99–125 completeness gaps stayed.
Two classes never received an offer:

1. **A first appearance has no prior outfit.** `continuity_candidates` only offered a
   `Kontext-Look (<location>)` when a prior appearance existed AND the context changed, so a
   figure the extraction never dressed had `offered_candidates: []` — the majority of the corpus
   gaps (background roles such as `OP-PERSONAL`, `KLINIKPERSONAL (OT)` never had a prior look).
2. **A scene without plausible action was excluded from every gap.** `outfit_continuity_gaps`
   skipped blank-summary/meta scenes, so their cast (e.g. `292.pdf` scene #2) appeared in
   `scene_completeness` as an offered-for-review=false / no-candidate gap and could never be
   dressed, while the corpus gate demands a look for every cast figure.

The picker also had no structural way to address an inferred-only offer: `Uncertainty` carries no
gap figure identity, and the Dart pairing resolved a gap only through a `continued` candidate's
source row.

## Decision

- **`undressed_cast_gaps` is the complete dressing gap set** (all cast figures with no outfit, no
  action filter). `outfit_continuity_gaps` remains the paid Decision-Model eligibility subset and
  is derived from it, preserving design D1 (a stub never buys a call).
- **A first appearance offers the scene's own context look** whenever the scene states a
  location (`Kontext-Look (<location>)`, no pieces — the same honest look Option B already
  produces). No location ⇒ the list stays empty and the completeness gap carries the unresolvable
  signal (`offered_candidates: []`, `offered_for_review: true`).
- **Pass 2 reports deterministic gap offers for actionless scenes without a Decision-Model call.**
  The worker invokes the pass even when no Decision Model is configured or its initialization
  failed, and a paid failure / lost claim still leaves deterministic offers for every remaining
  gap. Every stored offer is rebuilt against the final preview after attachments, so its
  candidates match what `validate_continuity_selections` derives from that stored preview.
- **`DraftOutfitCandidate.character_identity`** (additive optional wire field, `serde(default)`)
  names the gap figure a candidate belongs to, so the client addresses an inferred-only offer
  directly instead of parsing the note. A stored preview without the field keeps the old pairing.
- **The apply summary already states completeness from one source** (`unresolved_completeness` +
  `is_complete`, #1045); this change makes the offers it names resolvable so the corpus gate's
  `every figure in every scene wears at least one look` passes after the reviewer picks them.

## Non-goals

- No fabricated garment: the context look carries no pieces and is explicitly an inferred look;
  a scene without a location still gets no candidate.
- No change to the extraction prompt, no new paid call, no weakening of the corpus gate.
