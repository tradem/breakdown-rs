<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->

# Screen Specs — Template & Conventions

This directory holds the living screen specifications of the app: **one
Markdown file per screen** at `docs/design/screens/<screen-name>.md`
(kebab-case, matching the feature screen). Every screen spec follows the
template below.

**Lifecycle:** a screen spec is authored (or updated) in the *same
OpenSpec change* that implements the screen, and merged together with
the code. Specs live outside `openspec/changes/<change>/` because they
must survive the change's archive step (Decision D1 of
`establish-design-doc-workflow`). Updating the spec is part of every
screen change's review checklist.

**Language:** specs are written in English; user-facing UI copy is
German and is sourced from the glossary (`docs/design/glossary.md`) by
copy key.

---

## Rule box (normative)

> **Salt = static layout only.** PlantUML Salt wireframes in the Layout
> section document *static structure* — component arrangement, grouping,
> hierarchy. Behavior, states, timing, animation, and interactions live
> in this document's Markdown sections and in tests — **never inside a
> Salt diagram** (team decision 7 of the UI/UX research report, §8).
> Salt cannot express M3 interactions (bottom sheets, FAB floating,
> rail typography); encoding behavior in Salt produces misleading
> wireframes.
>
> **Divider-free collapsible sections.** A collapsible section renders
> through the shared `SectionCard` component (`lib/design/components/`):
> card surface + whitespace, NO shape borders and NO `Divider` in any
> expansion state, collapsed by default, count kept in the header (issue
> #834 — the Material-3 `ExpansionTile` default border chrome reads as
> stray horizontal lines). A screen opts into an initially-open section
> only deliberately.
>
> **Platform neutrality.** Specs use generic Material 3 component
> vocabulary ("navigation bar", "extended FAB", "assist chip") — never
> Flutter widget names (`NavigationBar`, `FloatingActionButton`).
> Flutter-specific details are confined to the implementing change's
> task list and the code. The same spec must be able to seed Svelte,
> Slint, and GPUI implementations.
>
> **Every PlantUML block under `docs/design/` must compile.** CI runs
> `task dev:check-design-diagrams` (`devtool check-design-diagrams`, PlantUML `-checkonly`); a block
> that does not parse fails the pipeline with file name and error
> output.

---

## Template

Copy the skeleton below into `docs/design/screens/<screen-name>.md` and
fill every section (an unfilled section states `N/A` with a reason, it
is not deleted).

```markdown
# <ScreenName> — Screen Spec

## Purpose & Context
<!-- 1–2 sentences: what the screen is for, who uses it, when. -->

## Navigation
<!-- How the user reaches the screen (tab / drill-down / modal),
     where they can go from here, back behavior, route parameters,
     and the AUTHZ-GATE that applies before any protected call. -->

## Location & Context
<!-- Shell-owned hierarchy surfaces (issue #548): the location strip
     renders the PlanningLocation chain the screen was PUSHED with
     (RouteSettings.arguments); the scope chip renders the sticky active
     block filter. A screen participates by pushing the next hierarchy
     level with typed deepening (withBlock / withEpisode / withScene) —
     never by re-deriving context from a second projection call. Screens
     pushed without a location argument (direct-pumped tests/goldens)
     degrade gracefully: the strip stays hidden. State which levels this
     screen contributes and which location it expects to read. -->

## Layout
<!-- PlantUML Salt wireframe (fenced ```plantuml block, @startsalt…).
     Static structure only — see the rule box above.
     Provide a compact variant; add an expanded/adaptive variant when
     the screen differs across window-size classes. -->

## Components & Semantics
<!-- Table: Element → M3 component (generic vocabulary) → Semantics /
     meaning → Copy key (from docs/design/glossary.md). -->

## States
<!-- Loading / Empty / Data / Error / Stale / Optimistic — one row each;
     what the user sees and what state source drives it. -->

## Interactions
<!-- Actions the user can take, expected side effects (commands
     dispatched, projection refresh), debounce/cancellation rules.
     NO wireframe content — this section owns behavior. -->

## Input & Validation
<!-- If the screen has forms: fields, validation rules, problem-code →
     copy-key mapping for error display. Otherwise: N/A. -->

## Accessibility & i18n
<!-- Semantics labels, contrast requirements, visible-label compliance
     (glossary rule), copy keys instead of inline strings. -->

## Tests
<!-- Golden test names, widget-test keys, Gherkin tag if the screen is
     a designated critical flow (Soll/Ist report, continuity photo,
     outfit casting). -->
```

---

## Filled-in example (minimal)

A deliberately small example showing the template's tone and a Salt
wireframe in Layout. Full real-screen examples appear as the redesign
changes land their specs.

````markdown
# CostumeQuickCheck — Screen Spec

## Purpose & Context
Lets the costume department verify a character's assigned costume
directly before a take. Used on set, one-handed, short dwell time.

## Navigation
Reached from the Planen tab → Scene → character row. Back returns to
the scene. No route parameters beyond scene id. AUTHZ-GATE: costume
read requires an active membership; dispatch is gated client-side via
the membership check before any network call.

## Location & Context
The shell renders the location strip and scope chip above the content
(one surface, all morphologies). This screen is a scene-level leaf: its
push site deepens the chain with `withScene(...)` and passes it as the
route argument; the strip then shows Season → Block → Episode → Scene
with the full path announced by a single merged semantics node. The
scope chip (sticky active-block filter) is shell-owned — this screen
does not duplicate it.

## Layout

```plantuml
@startsalt
{
  {‹ Back} "Quick-Check — Szene 12"
  --
  {^ "Figur: Anna"
     "Kleidung: Rotkäppchen-Mantel" [›]}
  {^ "Figur: Jäger"
     "Kleidung: Feldjacke" [›]}
  --
  "Verbindung gestört" — Banner, nur wenn stale
}
@endsalt
```

### Header rule (every pushed screen, issue #824)

Every pushed screen's header is the shared `BreakdownAppBar` — back arrow,
title, optional actions. A screen spec therefore never states a header height
and never adds a top inset:

- **Height** comes from the theme (`HeaderMetrics.toolbarHeight`, the
  `component.appBar.height` design token): one title line (28 dp) plus two 8 dp
  breathing steps floored at the 48 dp Material interactive-dimension minimum
  the back button needs — 48 dp today, stated ONCE in
  `design/tokens/component.json`, NOT a per-screen `toolbarHeight` literal and
  not an arithmetic expression in code either (issue #838).
- **Title** is ONE line with a trailing ellipsis. A whole sentence (e.g. a
  scene summary) belongs in the body; the header states identity only.
- **Status bar** is counted exactly ONCE: the shell's top bar owns that inset,
  and the tab content below it is inset-removed at the shell seam. A pushed
  header starts directly where the shell bar ends.
- **Back affordance** keeps a ≥ 48 dp touch target and pops one route.

## Components & Semantics
| Element | M3 component | Semantics | Copy key |
|---|---|---|---|
| App bar title | Top app bar (`BreakdownAppBar`) | Screen identity — ONE line, ellipsized (see the header rule above) | `quickcheck.title` |
| Back affordance | Leading icon button | Returns to the pushing screen; ≥ 48 dp touch target | `commonBack` |
| Character row | List item | Opens costume detail | `nav.characters` |
| Stale banner | Banner | Connection lost indicator | `errors.connectionLost` |

## States
Loading: list skeleton. Data: rows above. Empty: no characters in
scene → hint text `quickcheck.empty`. Error: Problem-Details code
routed per `code`, never per `detail` text. Stale: banner from the
cache-freshness flag.

## Interactions
Tapping a character row opens the costume detail. No destructive
actions on this screen. Pull-to-refresh reconciles projector lag.

## Input & Validation
N/A — read-only screen.

## Accessibility & i18n
Every navigation destination and primary action shows a visible label
(glossary rule); icons reinforce only. Rows announce figure + costume
via semantics. All copy via keys.

## Tests
Widget test: rows render from state; golden `costume_quickcheck_data`.
Err-branch test: error state renders per problem code.
````
