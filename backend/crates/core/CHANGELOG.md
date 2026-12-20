<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: hy4-flash-free (opencode-go) -->
<!-- Co-authored-by: space-bunny-free (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (neuralwatt) -->
<!-- Co-authored-by: longcat-2.0-free (opencode) -->
<!-- Co-authored-by: hy4-preview (opencode-go) -->
<!-- Co-authored-by: muse-spark-1.3-contributor (opencode-go) -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->
<!-- Co-authored-by: gemini-4-argon (opencode-go) -->

# Changelog

All notable changes to the `core` crate are documented here. Versioning
follows per-crate Semantic Versioning (ADR-020 D2); this changelog is the
crate-level companion to the release notes generated from conventional
commits (ADR-020 D5).

## [0.98.0] - Unreleased
### Added (issue #1147, ADR-044 Wave 4.2)

- `From<ProjectMembershipError> for DomainError`, mapping a non-costume
  project-scope grant to the registered `membership.validation` problem code so
  the PostgreSQL command backend can surface it through the shared error surface.

## [0.97.0] - Unreleased
### Changed (issues #1141, #1142, ADR-044)

- **All 15 domain aggregates implement the framework-free `crate::es` traits.**
  `SeasonAggregate`, `BlockAggregate`, `EpisodeAggregate`, `BlockMembership`,
  `ProjectMembership`, `SettingsAggregate` and `AiConfig` (batch 1, issue
  #1141) plus `SceneAggregate`, `ShootingDayAggregate`, `SceneShootAggregate`,
  `CharacterAggregate`, `CostumeCategoryAggregate`, `PieceAggregate`,
  `OutfitAggregate` and `PhotoAggregate` (batch 2, issue #1142) now implement
  `es::Aggregate`, `es::HandleCommand<C>`, `es::DomainEvent` and
  `es::CommandName` — replacing the external actor-framework traits. The
  `apply` hook takes `&Self::Event` and `&EventMetadata`; `handle` takes the
  canonical domain `version: u64`. `is_state_idempotent` became
  `HandleCommand::is_idempotent(cmd, version)`; `LeaveBlock` reads the
  authenticated actor through `handle_with_metadata`.
- **The external actor-framework dependencies are removed from `[dependencies]`**
  (ADR-044 Wave 2). `crates/core` no longer depends on an actor framework or
  event-store client; `crates/architecture` locks this as an architecture test
  and the domain keeps its event-sourcing vocabulary in `core::es`.
- Event serde formats, category strings, command names and error types are
  unchanged (byte-identical persisted payloads).

## [0.96.0] - Unreleased
### Added (issue #1140, ADR-044)

- **Framework-free Event Sourcing ports in `core::es`.** `DomainEvent`,
  `CommandName`, `Aggregate`, `HandleCommand`, `ExpectedVersion`,
  `StoredEvent`, `AppendResult`, the `EventStore` port and the
  `GivenAggregate` test harness now live in a framework-free module with no
  actor-framework/`sqlx`/`Arc` imports. `HandleCommand` also offers
  metadata-aware `handle_with_metadata`/`is_idempotent_with_metadata` hooks
  (defaulting to the metadata-free methods) so the authenticated actor reaches
  migrated handlers, and `GivenAggregate::when_command_with_metadata` supplies
  that metadata in tests. Existing aggregates are unchanged (migration follows
  in the Wave 2 batch issues).

## [0.95.0] - Unreleased
### Added (issue #1139, ADR-044)

- **Domain ports for AI payload storage and report data loading moved into
  `core`.** `ai::ports` defines `AiPreviewStore`, `AiDocumentStore`,
  `AiDocumentSource`, `AiUsageSpool`, `SpooledUsage` and `NullUsageSpool`;
  `reporting` defines `ReportDataLoader`. Their signatures use only core types,
  and `infra` implements them while keeping `#[deprecated]` re-exports at the
  old paths.

## [0.94.0] - Unreleased
### Added (issue #1138, ADR-044)

- **Three read-only Query Ports for internal projection consumers.**
  `ai::ports::AppliedEpisodeSummaryQuery` derives the AI-import applied-episode
  summary for one or more jobs, `shooting_day::ports::ArchivalCandidateQueries`
  lists wrapped, unarchived days without a succeeded archival job, and
  `photo::ports::PhotoReferenceCountQuery` counts the wardrobe links of a photo.
  Each replaces inline `projection_*` SQL in an `infra` adapter; the domain core
  gains no storage dependency.

## [0.93.0] - Unreleased
### Added (issue #1113, ASD-ST100)

- **`ai::parse_location_from_heading`: deterministic place of a scene
  heading.** Parses the German short form (`"11 I/T - KLINIKUM / MAGISTRALE /
  TREPPE"` → `"KLINIKUM / MAGISTRALE / TREPPE"`) and the long forms (`"INT.
  KITCHEN - DAY"` → `"KITCHEN"`, `"INNEN WOHNUNG - NACHT"` → `"WOHNUNG"`)
  without ever reading the time-of-day tail as a location. The script worker
  backfills a blank model `location` from it (same server-truth doctrine as
  `scene_number`/`mood`), and `neighbor_brackets` now uses the same parser, so
  a first-appearance figure in a scene whose extraction omitted `location`
  still offers its `Kontext-Look (<location>)`.

## [0.92.0] - Unreleased
### Fixed (issue #1108)

- **Every undressed cast figure is now a candidate gap, and a first appearance
  offers its scene context.** `undressed_cast_gaps` is the complete dressing
  gap set (it keeps scenes without plausible action); `outfit_continuity_gaps`
  stays the paid Decision-Model eligibility subset. `continuity_candidates`
  now offers the scene's `Kontext-Look (<location>)` for a first appearance
  (no prior outfit) whenever the scene states a location, so the preview can
  offer a script-grounded look instead of silently leaving the figure
  undressed. `DraftOutfitCandidate` gains an additive optional
  `character_identity` naming the gap figure a candidate belongs to (client
  1.15.0 → 1.16.1; `openapi.yaml` gains the field), so an inferred-only offer
  is addressable by the reviewer and the apply. Dependency pins only:
  `infra` 0.100.1 → 0.100.2, `api` 0.77.0 → 0.78.0.

## [0.91.0] - Unreleased
### Added (issue #1107)

- **`ai::recover_declared_cast`: the cast sheet restores a declared figure the
  extraction omitted.** The `CastDirectory` (issue #961) was authoritative for a
  figure's CATEGORY but was only consulted for figures the model happened to
  return, so a `KOMPARSEN` extra printed on a scene's own cast-list line vanished
  when the model left it out of `characters` — `293.pdf`'s `Monika Koch` and
  `Drehbuch_1.pdf`'s `Heiko Neubert` were both absent from the read model after
  the live sweep. The new guard scans the chunk's own cast/cue lines and appends
  an entry the directory declares (with its declared category) only when the
  block names it on a line of its own; prose mentions never add a figure and an
  existing cue in any spelling suppresses the duplicate. The worker runs it
  before `verify_draft_outfits_with_normalized` so a look the model attached to
  that figure is kept too.
- **`ai::recover_unplaced_declared_cast`: a declared `KOMPARSEN` figure named
  only in a scene's action line still reaches the read model.** Corpus run
  49402933236 showed `292.pdf`'s `Mutter mit Kind` absent after the line guard:
  the entry is declared under `KOMPARSEN` on page 2, the scene 28 action line
  describes a mother with a child, but no cast/cue line ever prints the name.
  This document-level fallback runs once after every chunk, considers only an
  entry absent from every preview row, requires at least two distinctive name
  words (honorifics and function words dropped) and attaches the figure only
  when exactly one scene contains all of them; ambiguous or unmatched entries
  stay untouched rather than guessed.

## [0.90.0] - Unreleased
### Added (issue #1089, lever 5)

- **`ai::extraction_band`: the measured extraction-quality band as a catalogue
  verdict, and the save-time refusal it enables.** `ExtractionBandVerdict`
  (`InBand` / `OutOfBand` / `Unmeasured`) is read per `(provider, model)` pair from
  one table whose rows name the runs that produced them
  (`config/ai_model_parity.tsv`, `docs/ai/model-parity-band.md`).
  `extraction_model_acceptable` refuses ONLY a measured out-of-band pair — an
  unmeasured one is neither asserted nor refused, because a boolean would have to
  lie about it in one direction or the other.
  `supports_script_extraction` mirrors it for the catalogue (`true` only for an
  in-band pair). `AiConfig`'s create/update handlers call
  `validate_extraction_model`, which — like `validate_vision_config` — skips an
  UNCHANGED pair, so a configuration stored before the measurement stays editable,
  and refuses a new choice with `AiConfigError::ExtractionModelOutOfBand`
  (`422 ai-config.extraction-model-out-of-band`). No model leaves the catalogue.

## [0.87.0] - Unreleased
### Added (issue #1080)

- **`names_a_figure` and `verify_draft_characters`: a value that cannot name a figure is not a cast
  member.** A live import of `292.pdf` put nine non-names into the season's cast list — punctuation
  (`:`, `:{`, `,`, `.`), truncated JSON (`}]}],`) and the extraction's own field vocabulary
  (`draft_ref`, `name_placeholder`) — and each became a `Character`, was cast in scenes and was
  counted by the completeness verdict like a real figure. `names_a_figure` is the ONE predicate for
  "this value can identify somebody": no JSON structural character, no underscore (a printed name
  carries none, so every snake_case value is a schema field or a prompt placeholder), and at least one
  alphanumeric run that is not the extraction's vocabulary (`EXTRACTION_VOCABULARY`). The run may be of
  ANY length and the vocabulary match is CASE-SENSITIVE: `M`/`K` are roles a script prints, and a cast
  list capitalises a role (`KIND 1`) while the answer's own field names are lowercase (`kind`). Both
  refinements are review findings — reusing `identity_tokens` dropped the one-letter role, and matching
  the vocabulary case-insensitively dropped the German child role `KIND`, each with its figure's look.
  It is deliberately conservative — `Dr. Leyla Sherbaz (8, OT)`, `O'Brien`, `Müller, Hans`, `ANNA:`,
  `PFLEGER 2`, `KIND 1` and `M` all answer `true`, `LEYLA SHERBAZ` still applies while `>LEYLA SHERBAZ`
  is dropped — because a false positive silently loses a real figure. `verify_draft_characters` applies it per CHARACTER and
  returns the dropped values so the caller can report them; `DraftCharacter::name` now states the
  contract where the field is documented. `plan_scene_apply` consults the same predicate, so a preview
  STORED before the guard existed cannot create the debris `Character` on a re-apply either. No wire
  shape changes: the predicate and the filter are new public functions, the DTOs are untouched.

## [0.86.0] - Unreleased
### Added (issue #1081)

- **The extraction-side vocabulary and the measurement for a scene that arrives without a TL;DR.**
  A quarter of the scenes of a 40-scene corpus import reached the preview with `summary: null` and
  nothing said why. Four additive items make that answerable in one place instead of per consumer:
  `UNCERTAINTY_FIELD_SUMMARY` (`"summary"`, the `Uncertainty.field` a dropped synopsis is reported
  under — the extraction-side twin of `CompletenessField::Synopsis`), `SUMMARY_PROSE_MIN_WORDS`
  (24, calibrated on the Golden Corpus: with the cast-list and cut-reference lines excluded, the
  documents' cross-cut stubs state at most 13 alphabetic words of body text while the shortest real
  action block states 40), `block_body_states_prose` (whether a chunk body states prose a TL;DR can
  summarise — it skips a `Wechselschnitt` line, a bare `Bild`/`Foto` reference and a numbered entry
  of at most five words, because a stub listing thirty cast names and no action is not prose) and
  `has_summary` (the ONE definition of "the row carries a TL;DR"; whitespace-only is blank, matching
  the completeness contract). `StoredChunk` gains `repair: Option<ScriptContext>` (additive,
  `#[serde(default)]`): the bounded re-request's answer, stored next to the answer it repairs so a
  crash-resume replays it instead of paying for it twice. No wire shape changes: the field is a
  `String` on an existing DTO, `StoredChunk` is an internal port type, and the row schema is
  untouched (the migration adds a nullable column).
### Added (issue #1047)

- **Twelve registered problem codes for the expected AI-import apply-request refusals.** The apply
  endpoint answered `422 domain.validation` for all of them, which is content-free by construction:
  the client could not tell a duplicated mapping decision from an unknown episode group, and every
  case rendered as "the apply failed (domain.validation)". New registry entries (each declaring its
  S0 extension whitelist — the values are client-supplied in the request body, ADR-031 D4):
  `AI_IMPORT_APPLY_CONTRADICTORY_OUTCOME` (`edit_distance`), `AI_IMPORT_APPLY_DUPLICATE_MAPPING`
  (`draft_ref`), `AI_IMPORT_APPLY_MAPPING_COUNT_EXCEEDED` (`mapping_count`, `preview_scene_count`),
  `AI_IMPORT_APPLY_OUTFIT_DECISION_COUNT_EXCEEDED` (`decision_count`, `preview_outfit_count`),
  `AI_IMPORT_APPLY_EPISODE_GROUP_COUNT_EXCEEDED` (`group_count`, `preview_group_count`),
  `AI_IMPORT_APPLY_DUPLICATE_EPISODE_GROUP` (`episode_ref`),
  `AI_IMPORT_APPLY_UNKNOWN_EPISODE_GROUP` (`episode_ref`),
  `AI_IMPORT_APPLY_DUPLICATE_CREATE_NUMBER` (`number`),
  `AI_IMPORT_APPLY_UNKNOWN_ACKNOWLEDGEMENT` (`scene_index`, `field`),
  `AI_IMPORT_APPLY_SHOOTING_DAY_GROUP_COUNT_EXCEEDED` (`day_group_count`,
  `preview_day_group_count`), `AI_IMPORT_APPLY_DUPLICATE_SHOOTING_DAY_GROUP` (`day_ref`) and
  `AI_IMPORT_APPLY_UNKNOWN_SHOOTING_DAY_GROUP` (`day_ref`). The `unknown-*` codes are deliberately
  distinct from the existing `apply-missing-*` pair: "the preview has something the request does not
  decide" and "the request names something the preview does not carry" are opposite staleness
  directions with different reviewer fixes. Additive only — `PROBLEM_CODE_COUNT` 121 → 133, no
  published code changed or removed.
### Added (issue #1045)

- **Scene completeness of a planned script apply.** New `ai::completeness` module:
  `CompletenessField` (`Synopsis` / `Cast` / `CastLook` / `ShootingDay`), `CompletenessGap`
  and `scene_completeness(&ScriptApplyPlan)`. The verdict compares what the plan is about to
  write against the completeness contract — a non-blank source-grounded synopsis, the
  source-derived cast, at least one look per cast member, exactly one shooting-day
  assignment — because an apply that ends in `done` with `unapplied_outfits: []` was
  measured leaving 85 of 126 cast links without a look: that list only records outfits the
  extraction *produced* and the apply could not bind, so a figure the extraction never
  dressed disappeared silently. `ScriptApplyPlan` gains `offered_gaps:
  Vec<OfferedContinuityGap>`, the continuity gaps the preview offered for review with the
  candidates each carried and whether the request resolved one, so the report can tell "the
  reviewer left an offer unselected" from "the server had nothing script-grounded to offer"
  (the extraction defect). The verdict is reported, never enforced: `ensure_script_applyable`
  keeps the pre-review gate, and refusing a whole apply for one incomplete row would discard
  the complete ones and re-charge a paid import. `ApplyImportSummary` carries the list as
  `unresolved_completeness` (additive on the wire with a serde default, ADR-021) plus the
  `is_complete()` predicate, so a client or an acceptance test branches on one call instead
  of inferring completeness from an empty `unapplied_outfits`.
### Changed (issue #1004)

- **Borrowed parameters in the cost and schedule-legend helpers (deliberate breaking change).**
  `cost_breakdown_unpriced`, `cost_breakdown` and `cost_breakdown_grouped` take
  `Option<&DecisionCostBreakdown>` instead of `Option<DecisionCostBreakdown>`, and
  `normalize_schedule_legend_entry` takes `&ScheduleLegendEntry`. All four only read the
  value (the breakdown clones it exactly once, into the returned `CostBreakdown`), so the
  caller now decides whether a clone is needed at all — the `clippy::pedantic`
  `needless_pass_by_value` finding, i.e. the Google Rust Style Guide "borrow instead of
  consuming" rule. `GDriveCredentialBundle::from_secret_value` takes `&SecretValue` for the
  same reason (the bundle copies the material it needs). No wire contract, problem code or
  persisted payload changed.
- **`clippy::pedantic` is enabled workspace-wide, and the crate is clean under it.** The
  crate carries the bulk of the findings fixed here (`map_unwrap_or`, `unnecessary_literal_bound`,
  `redundant_closure_for_method_calls`, `uninlined_format_args`, `single_match_else`,
  `format_collect`, …). Deviations are allow-listed **with a reason** in
  `[workspace.lints.clippy]` (`backend/Cargo.toml`), never as per-item `#[expect]` farms —
  e.g. `assert_is_empty`, whose suggested rewrite is `assert_eq!(x, [] as [T; 0])`.

### Changed (issue #1003)

- **`DomainError`'s billed-usage ledger is a `Box<[LlmCallUsage]>`, not an `Arc<Vec<_>>`
  (deliberate breaking change).** `DomainError` is a uniquely owned error value, not shared
  concurrent state: `Validation`, `ServiceUnavailable` and `LlmProviderQuotaExhausted` now
  carry `Option<Box<[LlmCallUsage]>>` and `BreakerOpen` carries `Box<[LlmCallUsage]>`, so the
  per-request ledger sits behind one fat pointer and one allocation instead of
  `Arc` → `Vec` header → buffer. This was the last `Arc` in `crates/core`, so the crate now
  honours the Poor Man's DI doctrine that reserves `Arc<T>` for the `infra`/`api`
  composition roots (issue #1000). `with_billed_usage` / `billed_usage` keep their
  signatures (`Vec<LlmCallUsage>` in, `Option<&[LlmCallUsage]>` out), so no call site changes
  shape — only the field types do. The cost is recorded instead of hidden: the enum grows
  56 → 64 bytes on a 64-bit target (a fat pointer where `Arc<Vec<_>>` was thin), and
  `tests/error_billed_usage.rs` pins both that bound and the ledger round-trip on every
  carrying variant. No wire contract, persisted payload or problem code changed.
- **Explicit imports in the four aggregates that used production glob imports.** The
  `costume_category`, `outfit`, `photo` and `piece` aggregates now name the command/event
  types they use instead of `use super::commands::*;` / `use super::events::*;`, so a rename
  or removal is a compile error at the use site rather than a silent resolution change — the
  prerequisite for the `wildcard_imports` lint (issue #1002). Test modules keep their
  `use super::*;`.

## [0.85.0] - Unreleased
### Added (issue #1024)

- **`PageTextLayer` on the document IR: a page now says whether its source carries
  a text layer at all.** `StructuredPage` gains `text_layer` (`Unknown` | `Text` |
  `ImageOnly`, default `Unknown` for every adapter that does not classify pages, so
  the pre-#1024 behaviour is byte-identical) plus `StructuredPage::with_text_layer`.
  The new pure-Rust PDF engine asks `pdf-inspector` for a full per-page
  classification, so it knows which pages are scans.
- **`PageZone::ImageOnly` (`"image_only"`).** `classify_document_zones` decides an
  image-only page BEFORE reading any text signal and never demotes it to
  `ScriptBody`: such a page has no prose to contribute, and calling it prose would
  make `fell_back_to_script_body()` report "this document has body text" for a
  document whose body is a picture — which is exactly the verdict that suppresses
  the VLM zoning fallback (ADR-041 `D3`). A scanned document therefore reaches the
  fallback instead of being silently treated as unreadable prose.

### Documentation (issue #1024)

- The port and IR docs name the live engine (`pdf-inspector-v1`) instead of the
  retired Poppler adapters; the header/footer band constants are unchanged and are
  still the contract every adapter normalises against.

## [0.84.4] - Unreleased
### Fixed (issue #1033)

- **A label match no longer silences a contradictory heading.** A body that numbers every
  heading never reaches the ordered alignment (`align_chunks_to_index` returns early when
  each chunk states a label), so the reconciliation in `scene_index_uncertainties` compared
  LABELS only. The index row `1 INT. OP` and the body heading `1 INT. LABOR` agreed on `1`,
  the counts agreed, and no finding occurred — the preview carried a scene with a place the
  document never connects to that number. A label-matched pair now also compares the
  layout-free heading key (`scene_heading_key`): when both sides state one and they differ,
  the pair produces a blocking `scene_number` finding naming both headings. The comparison
  runs on a folded form of the key (`heading_keys_agree` → `folded_heading_key`, which the
  tie-break inside `assign_one_to_one` shares) because the typography BETWEEN two words is
  layout as well: the index joins set fragments with `+` where the body prints `/`, and a
  wrapped slug carries whitespace where the other side carries a separator, so all three
  fold into one separator with the padding around it dropped. The words themselves stay
  verbatim, so `… / OP` and `… / LABOR` still differ, and a side that states no key (a bare
  `1` row) agrees with nothing and reports nothing. The path for rows WITHOUT numbers (the
  ordered alignment) is untouched. No public API change; no existing finding text changed.
  Golden Corpus 6/6 ok.

## [0.84.3] - Unreleased
### Fixed (issue #1032)

- **The index reconciliation is one-to-one, not membership.** `SceneIndexEntry::matches`
  answers "may this entry describe a scene with this label", and the reconciliation
  asked exactly that — so ONE entry answered it for EVERY body chunk printing that
  label. Two chunks carrying scene `1` in two episodes both looked reconciled against
  the single row the document lists, and a chunk printing the label of an entry that
  already identified another chunk stayed silent. The comparison is an ASSIGNMENT now:
  one entry identifies one chunk, one chunk is identified by one entry, and each
  unmatched side is a blocking `scene_number` finding. `align_chunks_to_index` asks
  "does the index list this label?" against the entries the alignment does not consume
  (a chunk whose label is taken by an earlier chunk is reported), and
  `scene_index_uncertainties` pairs chunks with entries by a maximum bipartite
  matching (the label is the primary key, the episode scope must agree, the heading key
  only breaks a tie between two rows of one label), so a document whose index and body
  disagree in multiplicity is reported instead of passing on equal counts. A row whose
  label the index lists only through entries that already identify another scene is
  named PER ROW on both paths — `align_chunks_to_index` and `scene_index_uncertainties`
  both emit the row-specific "not in the scene index" finding for it. The
  document-level count finding needs differing totals AND a drift the row findings do
  not already cover, with one exception: when an unmatched body row's label was already
  consumed, the count is reported as well — so index `1` against the body `1`, `1`
  gives the body row AND the count, while index `1`, `2` against body `1` gives the
  entry row alone. No public API change; the finding texts are unchanged. Golden Corpus
  6/6 ok.

## [0.84.2] - Unreleased
### Fixed (issue #1030)

- **The scene index is read per page.** `scene_index_entries` picked ONE layout
  for the whole document — one-line rows (`1 I/T - ORT 1`) or two blocks (a narrow
  number column beside one wide heading column). A document that printed both, for
  example on different index pages, lost every row of the layout it did not pick:
  those scenes reached the preview with `scene_number = None` and no finding was
  raised for them. The verdict is now taken inside the page loop, from the rows of
  that page, and `index_columns` / `inline_index_entries` hand their rows over
  tagged with the page they were read on — so the number and heading columns of one
  page are zipped on their own and a page that is a row short cannot shift the
  pairing of the pages after it. The one-stray-number rule is unchanged: a single
  standalone number on a page that prints its rows inline is the printed page
  number, not a column. No public API change; the Golden Corpus is unchanged (6/6
  ok, `declared == chunks`, `labels = 1..N`).
- **A page break through an index row no longer loses its day column or its
  wrapped tail.** The heading a trailing day column (`Tag 1` below its row) or a
  wrapped continuation (`OP`) belongs to was looked up as "the last heading of the
  last page group". A page break that splits a row prints that line on the NEXT
  page, whose number column has already opened that page's — still heading-less —
  group, so the day was dropped (the row silently kept the day it inherited) and
  the tail was discarded (the heading stayed truncated). The row a continuation
  belongs to is now tracked by position, independently of the page cursor; a NEW
  heading still lands in the group of the page that printed it.

## [0.84.1] - Unreleased
### Fixed (issue #1031)

- **One boundary per heading prefix in the merged index line.** Two boundary
  rules of `split_index_headings` were wrong in opposite directions. A label
  behind a leader hid the heading printed behind it — `INT. HOF ---- 12A-EXT.
  STREET` read as ONE entry, because the run's verdict (taken at the leader,
  where the strip stops at `A`) was reused for the label, whose own parse stops at
  `EXT.`. And a number ending the previous heading became a boundary of its own —
  `I/T - RAUM 7 I/N - FLUR` produced the pieces `["I/T - RAUM", "7", "I/N -
  FLUR"]`, which shifted the number/heading column pairing by one row and removed
  the room number from its heading. A candidate now reuses a run's verdict only
  when its label parse lands on the same heading start, a candidate whose strip
  stops at a word start yields to the candidate that word starts, and a boundary
  that sits INSIDE a strippable run leaves only the LEADER (never a number printed
  in front of it: `I/T - RAUM 7 ---- 12A-EXT. STREET` keeps its `7`) out of both
  pieces. No public API change; the Golden Corpus is unchanged (6/6 ok).

## [0.84.0] - Unreleased
### Changed (issue #1023)

- **The document's `SCRIPT REPORT` scene index is the contract for the scene
  set.** The real index pages print the scene NUMBER as its own narrow block in
  the left margin and every heading in ONE wide block beside it, so no body
  heading carries a number and the pre-#1023 reader (a leading label had to sit
  on the heading line) found nothing: measured on five production imports, 0 of
  40/42/43/42/42 chunks carried a `scene_number`, and the reconciliation that
  exists for exactly this drift reported an empty list. `scene_index_entries` now
  reads both shapes — one-line rows unchanged, and the two-block shape by
  zipping the numeric column with the heading column — splits sibling headings
  that `pdftotext` merged into one `<line>`, and filters the numeric column by
  the document's own ASCENDING numbering (the printed page number sits in the
  same header band as the page's first scene number, so geometry cannot separate
  them).
- **Ordered alignment of body chunks against the index.** `scene_heading_key`
  folds the typographical differences (leading label, day column, look-alike
  dashes, whitespace) while keeping word content verbatim; a bounded LCS over
  those keys anchors the two lists and the gaps between anchors are paired
  positionally when both sides agree on the count. `chunk.scene_number` and a
  missing `chunk.shooting_day` come from the aligned index entry, so the number
  and the day are DERIVED from the document instead of guessed by the model.
  Zero anchors means no alignment at all — the single document-level
  `could not be reconciled` finding stands rather than a positional guess.
- **`SegmentedScript::declared_scene_count`** (new, `Option<usize>`): how many
  scenes the document declares. `None` for a document without an index, so the
  caller falls back to the chunk count it always had.
- **A half-read index is a finding, not an empty list.** Numbers without
  headings, or a count mismatch between the two columns, becomes a blocking
  `UNCERTAINTY_FIELD_SCENE_NUMBER` `FieldAmbiguity`.
- `ai::preview::scene_heading_key(line)` and `ai::document::is_scene_index_banner(line)`
  are newly public: the worker needs the same fold to recognise a model row that
  restates its chunk, and the index reader needs the banner vocabulary without
  re-deriving it (the running header ends at 0.095 of the page height, i.e.
  outside `HEADER_BAND_MAX_Y1`).
- `CHUNKER_VERSION` is deliberately unchanged: chunks are cut exactly as before,
  only the scene IDENTITY changes, so no `#871` chunk-set invalidation applies.

## [0.83.0] - Unreleased
### Added (issue #1013)

- `ai::preview::extract_scenes_with_zones(document, &zones)`: the slicer takes an
  ALREADY DECIDED zone plan, and `extract_scenes_from_structured` delegates to it.
  The zoning decision therefore stays outside the pure slicer, so the VLM
  structural pass is a different PRODUCER of zones, not a second slicer —
  verbatim block slicing, header/footer/continuation exclusion, `SceneIndex`
  reconciliation and the cast directory are identical on both paths.
- `ai::document::{ZoneLabelAnswer, ZoneLabelPage, ZoneLabelError}`: the VLM
  structural answer. **Labels and anchors only** — the type has no prose field,
  so a model that transcribes the page cannot leak it into a chunk (`D3`).
  `validate(&document)` refuses an empty answer, a missing/duplicated/unknown
  page number, an unknown zone and an anchor outside the document's
  `BlockAnchor` space; `parse_zone_label` / `parse_block_anchor` are the wire
  spellings.
- `StructuralPlan::source` + `PlanSource` (`deterministic` | `vlm`), diagnostic
  only: deliberately NOT part of `canonical_form`, so the `#871` fingerprint does
  not change when only the producer changed.
- A widened verdict now records ONE non-blocking `Uncertainty { field:
  "zone_detection" }` (`ZONE_DETECTION_FIELD`): the silent widening the issue
  reports is visible in the preview from now on.
- `LlmClient::chat_vision_zone_labels` port method (defaulted to a `validation`
  error, so a client without a vision transport simply cannot answer).
- `is_scene_heading` is exported: a caller that decides zones outside the slicer
  must classify with the SAME detector, or the plan and the cuts disagree.

## [0.82.0] - Unreleased
### Added (issue #1013)

- `ai::vision` — the pure vision (page-image) model catalogue:
  `curated_vision_model_ids(provider)` lists the models this workspace has
  VERIFIED as image-capable (Scaleway, OVHcloud, Nebius, evidence per entry in
  the module docs), `is_curated_vision_model` matches exactly (a provider's IDs
  are case-sensitive), and `is_vision_model_acceptable` answers the save-time
  question — a provider with a verified catalogue must name one of its models,
  while a provider whose catalogue cannot be verified from here (a local
  `ollama` tag, a reseller upstream) accepts what the operator names. The
  egress gate stays the unconditional check.
- `ModelInfo.supports_vision` (`#[serde(default)]`, additive): `true` only for a
  verified vision model, so a client can filter its vision picker instead of
  offering a model that answers `400` on the first page. Live provider
  catalogues never assert it.
- `AiConfigError::VisionModelUnknown` → `422 ai-config.vision-model-unknown`,
  raised only for a CHANGED vision model (catalogue-rotation safety: a
  catalogue update must never brick an unrelated edit of an existing config).

## [0.81.0] - Unreleased
### Added (issue #1013)

- `AiConfig` gained the **Vision slot**: `vision_provider`, `vision_model`,
  `vision_vault_key_id` and `vision_zdr_attested`, all-or-nothing like the
  `decision` triple from #722. It names the provider/model/credential that
  carries **page images** (the page-streaming schedule extractor and the VLM
  structural-zoning pass); `vision_* = None` means "use the assistant pair",
  which is byte-identical to every configuration written before the slot
  existed. `image_model` is deliberately NOT reused — it is the diffusion
  *generation* seam (#673) and is read by no worker.
- `CreateAiConfig` / `UpdateAiConfig` carry the slot (update side tri-state:
  omitted keeps, `Some(None)` clears, `Some(Some(..))` replaces).
  `AiConfigEvent::{Created,Updated}` carry it with `#[serde(default)]`, so a
  pre-#1013 event replays as "no vision slot".
- `AiConfigError` grew five variants, each mapped to its own registered
  problem code: `ai-config.vision-incomplete`, `ai-config.vision-model-empty`,
  `ai-config.vision-vault-key-empty`, `ai-config.vision-vault-key-mismatch`
  (same-key reuse across providers) and `ai-config.vision-provider-unsupported`
  (the ADR-041 `D2` egress gate).
- `validate_vision_config` refuses a non-compliant vision provider at **save**
  time (`vision_egress_compliant(vision_egress_policy_for_config(..))`), so the
  refusal arrives before the first paid page call instead of on it. On update
  the slot is re-validated only when it CHANGED (or the extraction
  provider/key it references for same-key reuse changed), mirroring the
  catalogue-rotation safety of `reasoning_effort`/`decision`.
- The vision attestation is bound to the vision CREDENTIAL: an update that
  replaces `vision_vault_key_id` (or the vision provider) resolves an omitted
  `vision_zdr_attested` to `false` — the same #968 rule the extraction
  attestation already follows.

## [0.80.0] - Unreleased
### Changed (issue #1007)

- `ai::decision::curated_decision_model_ids` refreshed against the 2026-11-26
  catalogues: EURouter now lists `clef` (`clef-flash`, `clef`, `metis`) and
  OpenRouter's `liquid/d1` rotated to `liquid/d1.2` (same $0.02/1M input, zero
  output tokens). `liquid/d1` keeps its `curated_seed` pricing row, so a
  persisted config naming it still resolves — only NEW writes validate against
  the curated list, the worker accepts any non-empty model of a
  decision-capable provider. `perplexity/pplx-decider-flash-v1.2` stays (v1.3 is
  a free variant, not an automatic replacement) and the catalogue is
  deliberately not expanded to all 45 listed models.
- `ai::reasoning::supported_reasoning_efforts` follows the same rotation: all
  thirteen curated Neuralwatt ids declare the four representable efforts,
  EURouter's `deepseek-v4.1-flash-1017` replaces the rotated-out
  `deepseek-v4-flash`, OpenRouter gained `openai/gpt-6-luna`, and the OpenCode
  arms are provider-specific — `kimi-k3` advertises `low|high` on OpenCode but
  only the unmodelled `max` on OpenCode Go, while `deepseek-v4-pro` offers `high`
  alone on both (new shared `HIGH_ONLY` slice). A pair whose catalogue declares
  nothing representable resolves to `None`, never to `Some(&[])`.

### Added (issue #968)

- `ai::ports::LlmProvider` grew the three EU pay-as-you-go vision endpoints of
  ADR-041 `D2`: `Scaleway`, `Ovhcloud`, `Nebius` (wire keys `scaleway`,
  `ovhcloud`, `nebius`). `CURATED_PROVIDERS` is now `[LlmProvider; 11]`, so a
  forgotten insertion is a compile error; `as_str`, `curated_base_url_key` and
  `probe_capability` stay exhaustive.
- `vision_egress_policy` declares all three guarantees for `Scaleway` and
  `Ovhcloud` (verified 2026-11-25 against each provider's published policy) and
  deliberately declares `zero_data_retention: false` for `Nebius`, whose ZDR
  guarantee is an organization-level account switch this workspace cannot
  observe. New: `vision_zdr_requires_attestation(provider)` and
  `vision_egress_policy_for_config(provider, zdr_attested)` — the attestation
  lifts exactly the retention flag and can never invent a no-training or
  EU-residency promise. `vision_egress_compliant` is unchanged.
- `AiConfig` carries the operator's attestation: `zdr_attested` on
  `CreateAiConfig` / `UpdateAiConfig` (tri-state: omitted keeps the stored
  value), on `AiConfigEvent::{Created,Updated}` (`#[serde(default)]`, so every
  pre-#968 event replays as "unattested") and on `AiConfigView`.
- `LlmVisionRequest` gained `zdr_attested`, so the pre-egress gate resolves the
  policy of the CONFIGURED provider account rather than a compile-time default.

### Changed (issue #968 review)

- `UpdateAiConfig` binds the attestation to the CREDENTIAL it was given for: an
  omitted `zdr_attested` keeps the stored value only while `vault_key_id` is
  unchanged, and resolves to `false` when the same update replaces the key (a
  provider change always does — the `ProviderMismatch` guard requires a fresh
  key). The attestation asserts ONE account's `ZDR Mode`, which nothing in this
  workspace can observe, so an inherited `true` would let page images egress
  under a retention guarantee the replacement account does not provide.
- The `Scaleway` and `Nebius` declarations now carry their documented caveats in
  the code comment and in ADR-041 `D2.1` → "Accepted exceptions under D2"
  (Scaleway: the Serverless HTTP-500/misuse triage exception, ≤2 weeks, applies
  to our synchronous calls and is accepted with that scope; Nebius: `Region:
  Global`, the processing location can change, and `eu_data_residency` asserts
  the retained-copy/GDPR half only).

## [0.79.0] - Unreleased
### Added (issue #960)

- `ai::ports` grew the multimodal vision seam: `LlmVisionPageInput` (one page
  PNG plus an optional spatial text hint, consumed by value per page),
  `LlmVisionRequest`, `LlmClient::chat_vision_constrained` /
  `extract_schedule_page`, and the pre-egress provider-policy gate
  (`VisionEgressPolicy`, `vision_egress_policy`, `vision_egress_compliant`) —
  fail-closed for every provider that does not explicitly declare Zero Data
  Retention, no training on inputs and EU data residency (ADR-041 `D2`).
  Local `Ollama` is gate-exempt by design (zero external egress).
- `ai::preview` grew the additive schedule metadata for the page-streaming
  path: `ScheduleRoleModifier` (`none`/`dummy`/`voice_only`/`extra_ot`),
  `ScheduleLegendEntry`, `ScheduleCastMember`, `cast_legend` on
  `ShootingSchedule` and `shot_suffix` / `cast_refs` on `ShootingScheduleRow`
  (all `#[serde(default)]`, so pre-`[P4]` S3 previews deserialize cleanly),
  `SchedulePageExtraction` / `SchedulePageRow` / `ScheduleCarryOver`,
  `extract_schedule_page_from_structured` /
  `extract_schedule_from_structured` (deterministic spatial schedule
  extraction incl. the page-schedule footer-band rule), legend normalization
  (truncated `(Dummy` / `(Nur Stimme` / `(Ot` cells, actor-name stripping),
  cast-code resolution that silently drops unknown codes, day-banner
  carry-over with `"Drehfrei"` exclusion, `parse_schedule_date` /
  `parse_date_from_day_banner`, and the reading-order
  `render_schedule_page_spatial_hint`.
- `parse_schedule_scene_ref` now returns the pick-up shot suffix
  (`"300.37N"` → `(Some(300), Some(37), Some("N"))`) while `"SB7.2"` / `"T3"`
  degrade to `(None, None, None)` honestly (ADR-041 `D5`).
- `ai::document` grew the document-wide rendered-byte ceiling for the
  page-streaming loop: `AI_IMPORT_MAX_RENDERED_TOTAL_BYTES_ENV`,
  `DEFAULT_MAX_RENDERED_TOTAL_BYTES` (64 MiB, `const`-asserted ≥ the per-page
  ceiling), `MAX_RENDERED_TOTAL_BYTES_LIMIT` and the bounded env parser
  (deferred from task 1.4).

## [0.78.0] - Unreleased
### Added (issue #961)

- `ai::document` grew `CastDirectory` / `CastDirectoryEntry`, the static
  `CAST_SECTION_MAPPING`, `parse_cast_directory` (over `CastList` lines) and
  `parse_cast_directory_from_text` (flat-text seam). Comma-separated extra
  lists are split outside parentheticals; trailing `(44)` / `(8, OT)` / `(MT)`
  markers are stripped from the canonical name while `inline_ot` keeps the fact.
- `ai::document::normalize_kerning` repairs Ghostscript intra-word splits only
  when the joined run matches a multi-character name from that document's cast
  directory — ordinary German prose is byte-identical. `SegmentedScript` now
  carries the owned `cast_directory`.
- `ai::preview::resolve_character_category` implements the pure precedence
  ladder (cast section → existing season cast → strict inline background marker
  → zero-dialogue generic role → `main_cast`) with one `characters` uncertainty
  only for a genuine two-section conflict. Added `ExistingSeasonCharacter`,
  `NeighborSceneBrief`, `SceneNeighbors`, `neighbor_brackets`,
  `render_document_context`, `verify_draft_outfits_with_normalized` and
  `zero_dialogue_generic_roles`, plus `cast_directory_matches` as the shared
  exact/short-name directory lookup for the resolver and the eval harness.
- `ai::continuity::continuity_state` now includes the `previous_scene` /
  `next_scene` transition metadata (`same_script_day` included) in the Pass-2
  decision payload.

## [0.77.0] - Unreleased
### Added (issue #959)

- `ai::document` grew the **Pass 0 page zoning** of ADR-041 `D3`/`D4`:
  `PageZone` (`TitlePage`, `CastList`, `SceneIndex`, `FrontMatter`,
  `ScriptBody`), `LineRole` (`Body`/`Header`/`Footer`/`Continuation`),
  `PageZoneRecord`, `DocumentZones` (`zone_of`, `has_script_body`,
  `widen_to_script_body`, `fell_back_to_script_body`, `uniform`),
  `ZonedLine` (`is_scene_prose`), `classify_document_zones(document, is_scene_heading)`
  and `zoned_lines(document, zones)`, plus the pure
  `is_continuation_marker` filter (`"2 CONTINUED: (2)"`, `"FORTSETZUNG"`).
  The heading detector is **injected** rather than re-implemented, so the zoning
  verdict and the chunker's split decision can never disagree.
- `ai::document::StructuralPlan` / `PlanPage` — the accepted structural anchor
  plan (per-page zone plus the block anchors the chunker cut at) with a
  deterministic `canonical_form()`. It is the digest input that keeps a partial
  extraction from splicing chunks cut under two different plans.
- `ai::preview::SegmentedScript` (`chunks`, `block_number`, `plan`,
  `uncertainties`, `plan_canonical_form`), `extract_scenes_from_structured` and
  `SegmentedScript::from_flat_text` — segmentation emits `SceneChunk`s from
  `ScriptBody` prose only, sliced verbatim from the document blocks (never
  re-transcribed, so `verify_draft_outfits` keeps verifying real quotes).
- `ai::preview::UNCERTAINTY_FIELD_SCENE_NUMBER` and the `SceneIndex`→`ScriptBody`
  reconciliation: a scene the index lists but the body lacks (or vice versa)
  becomes a targeted `FieldAmbiguity` naming the label instead of a silent
  scene-count drift.
- `ExtractionFingerprint` gained `structural_plan_digest: String`
  (`#[serde(default)]`), and `changed_components` reports it.

### Fixed (issue #959, found by running the real broadcast corpus)

- **The scene-index banner is a running header, not a section heading.** The
  real documents print `BL98/294-SCRIPT REPORT` and
  `DJÄ_BL98_294_DREH210805 -- SCRIPT REPORT  2`, both in the top band. The
  banner is now matched anywhere on a *banner line* (top band or the page's
  first line) instead of as a line prefix, and the banner scan reads every band
  instead of skipping the header band — without both, neither index page was
  recognised, every index entry parsed as a scene, and the counts were
  67/69/70 instead of 40/42/43 (measured on 292/293/294.pdf).
- **Indentation alone is not a scene signal.** A cover page's centred title block
  sits in the very columns a character cue uses (`x0` around 0.30), so the
  dialogue counter turned the title page of every real script into script prose.
  A page now needs at least one heading to be `ScriptBody`; without one it is
  `TitlePage`/`FrontMatter` (or a continuation page once the script started).
- Restricting the anywhere-banner match to a banner slot keeps a dialogue
  sentence that merely mentions the phrase from relabelling a script page.

### Changed (issue #959)

- [`ai::preview::CHUNKER_VERSION`] is now `2`: the zone pass changes what a chunk
  **is** (ScriptBody-only prose, stripped header/footer/continuation lines), so a
  chunk set written by chunker `1` is invalidated instead of resumed.
- `is_german_scene_heading` and `parse_mood_from_heading` share one short-form
  grammar (`LOC (('/'|'+') LOC)? '/' TOKEN`) and accept the combined headings
  `"A+I/T"`, `"I+A/T"`, `"A/I/T"`, `"I/A/T"`, all normalized to the canonical
  three-component mood `I/A/<Time>`. Before this, every `A+I/T` heading was
  rejected and its scene silently merged into the previous one.
- `extract_scenes(&str)` is now the **flat-text seam** of
  `extract_scenes_from_structured`: it wraps the string in a single `ScriptBody`
  page (so the string-level merge/heading behaviour is unchanged) but it also
  strips page-turn continuation markers.

## [0.76.0] - Unreleased
### Added (issue #958)

- New `ai::document` module — the canonical document-structure IR of ADR-041
  `D1`: `StructuredDocument` (parser fingerprint + pages), `StructuredPage`
  (1-based number, page box in PDF points, reading-order blocks),
  `DocumentBlock` (`BlockAnchor`, `BlockKind`, `NormalizedBBox`, verbatim text,
  preserved `<table>` markup), `NormalizedBBox` (clamped `0.0..=1.0` geometry
  with the header/footer band predicates `HEADER_BAND_MAX_Y1` /
  `FOOTER_BAND_MIN_Y0`), `ExtractionOptions` / `RenderOptions` /
  `RenderedPage`. `StructuredDocument::flattened_text()` keeps the old flat
  `pdftotext -layout` view so the line-based segmentation keeps seeing the text
  it saw before: for `legacy-pdftotext` the result is byte-for-byte that
  adapter's raw output, while `spatial` and `docling` join the blocks **their**
  parser produced (different block text and boundaries, so their flattened view
  differs from `pdftotext -layout` by design). The IR carries **no** page images:
  `RenderedPage` is returned on demand by the port.
- New `ai::ports::DocumentStructureExtractor` port: `parser_fingerprint()` plus
  native RPITIT `extract` / `render_page` futures (no `#[async_trait]` boxing,
  no `Arc<dyn ...>` — the two import workers are generic over it and dispatch
  statically).
- `ExtractionFingerprint` gained `parser_fingerprint: String`
  (`#[serde(default)]`, so previously stored chunk-set rows still deserialize)
  and `changed_components` now reports it. A switch of document-structure
  adapter therefore invalidates the `#871` chunk set instead of resuming a
  prefix cut by another parser.

### Changed (issue #950)

- `ai::reasoning::supported_reasoning_efforts` now lists
  `eurouter/mistral-large-4` (`low|medium|high`, from the provider's
  `supported_parameters`). It is the curated eurouter recommendation since
  #950 — the previous default, `mistral-large-3`, declares no
  `reasoning_effort` at all, so the #949 picker stayed empty on exactly the
  config a new deployment creates. `mistral-large-3` keeps resolving to `None`:
  rotated out of the curated set, but still referenced by persisted
  `AiConfig` records.

### Added (issue #942 W4)

- New `ProviderAccountProbe` port + `AccountProbeRequest`: the account-scoped
  usability read of ONE caller's credential (the breaker's `ProviderProbe` reads
  a donor job's and stays fleet-wide, so the two never share a signature).
- New `AccountProbeStatus` (`usable`/`not_usable`/`unknown`), `AccountBudget`
  (three-valued: absent / no limit / a figure) and `AccountProbeSnapshot` with
  `admits_paid_call()` — `Unknown` is a first-class answer for the display and
  never admits a paid call.

### Added (2026-11-20 output-budget investigation)

- `LlmChatRequest::reasoning_effort: Option<String>` — the provider-side
  `reasoning_effort`, additive and **optional by design**: `None` sends no field
  at all, so every existing caller keeps a byte-identical request body. The
  capability is provider-declared (`reasoning_effort` in an OpenRouter-style
  `supported_parameters`, or Neuralwatt's `capabilities.reasoning_effort`), so
  callers must not set it blind — an unsupported parameter answers `400`.
  Introduced because a reasoning model that spends its whole output ceiling
  before its first content token returns `content: null` with
  `finish_reason: "length"`; the nightly of 2026-11-20 measured 8 192 output
  tokens in 70–85 s for a 4 KB scene chunk, i.e. the model's reasoning, not the
  answer.

## [0.74.0] - Unreleased
### Changed (issue #942 W1/W2/W3)

- **BREAKING** `ProbeOutcome` variants are `Usable`/`NotUsable` (were
  `Reachable`/`Unreachable`): a preflight verdict is about *account usability*,
  not about "something answered".
- **BREAKING** `ProviderBreakerSnapshot` and `OpenBreaker` carry `trial_job`
  (`provider_health.trial_job_id`); `BreakerDecision` carries `trial_due`.
- `on_probe_success` now returns `half_open` + `trial_due` instead of closing the
  breaker: only a real paid call (`on_success`) closes it.
- A retryable failure in `half_open` is a flap (`flap_count + 1`) and re-opens
  the breaker immediately.
- New `ProbeCapability` + `probe_capability` (curated per-provider preflight).
- New `HoldEvidence`; `AiImportQueue::mark_held` takes it and persists one
  attempt row per hold series; new `ProviderHealth::begin_provider_trial`.
- `DomainError::LlmProviderQuotaExhausted` renders
  `ai-import.provider-quota-exhausted` (402) instead of the outage code.

## [0.73.0] - Unreleased

### Changed — BREAKING: the time type is `jiff::Timestamp`, not `chrono::DateTime<Utc>` (issue #929, ADR-040)

- Every public timestamp is now `jiff::Timestamp` (was `chrono::DateTime<Utc>`),
  every date is `jiff::civil::Date` (was `chrono::NaiveDate`), every wall-clock
  datetime is `jiff::civil::DateTime` (was `chrono::NaiveDateTime`) and every
  duration is `jiff::SignedDuration` (was `chrono::Duration`/`TimeDelta`).
  `Utc::now()` → `Timestamp::now()`. `chrono` is gone from the dependency graph
  because `RUSTSEC-2026-0543` declares it unmaintained for **all** versions with
  no safe upgrade.
- **This is a public-API MAJOR** under ADR-020 D2 (a `pub` struct field
  retyped), hence the `0.72.0 → 0.73.0` bump; `infra` and `api` cascade per
  D3. The *wire* contract does not move: `jiff::Timestamp`'s serde rendering is
  byte-identical to chrono's (RFC 3339, `Z`, 0/3/6/9 fractional digits,
  `fractions`-less whole seconds included), which
  `crates/integration-tests/tests/event_fixture_contract_tests.rs` now pins as
  a regression test (`pre_migration_timestamps_round_trip_byte_identically`,
  JSON **and** CBOR, plus `legacy_offset_spellings_still_replay`).
- Why this matters beyond compilation: `projection_audit.event_key` is derived
  from the **re-serialized** event payload (ADR-035 layer 2), so a serializer
  that normalized `.123` to `.123000000` or dropped the fraction would silently
  duplicate every replayed audit row. The regression test is the gate for that,
  not the JSON diff.
- `ApplyProgress::STALE_AFTER` and friends keep their names and meanings;
  durations switched type only. Arithmetic follows jiff's shape
  (`a - b` → `SignedDuration`, `a + SignedDuration`, `checked_add`), and
  `DateTime`'s infallible `From<SystemTime>` conversions are `TryFrom` now —
  the event-store paths surface that as `InvalidTimestamp`, never a silent
  clamp.
- `SceneShoot`'s request DTOs keep accepting a naive wall-clock instant
  (`jiff::civil::DateTime`) and pin it to UTC in the handler; `utoipa` has no
  schema bridge for that civil type, so the field carries an explicit
  `#[schema(value_type = Option<String>, format = DateTime)]`. `openapi.yaml` is
  byte-identical after the migration.

## [0.72.0] - Unreleased

### Added — a quota-exhausted provider failure is its own, terminal variant (issue #927)

- `DomainError::LlmProviderQuotaExhausted { reason }` (constructor
  `llm_provider_quota_exhausted(reason)`): the provider refuses to serve this
  account because its quota is exhausted (OpenAI `insufficient_quota` /
  `credit_balance_exhausted`, Gemini's per-day quota id, OpenRouter's daily
  free-tier cap). It renders the **existing** registered
  `ai-import.llm-provider-unavailable` code (#822 D-X1 decided against a new code
  for provider narratives, so the client keeps aggregating it and no registry or
  Fluent entry changes) and is **non-retryable by construction**:
  `is_retryable()` still matches only `ServiceUnavailable`, so the worker
  dead-letters the job on the first attempt instead of burning paid calls that
  are answered `429` for a fact the first response already stated (the #871
  waste pattern).
- Why a variant and not a field: the retryability of a `429` is exactly the fact
  the response body carries, and making `ServiceUnavailable` polymorphic in
  retryability would silently break every `matches!(…, ServiceUnavailable { .. })`
  site that means "retryable". A separate variant is fail-safe — nothing matches
  it, so `is_retryable()` is the only thing a caller can ask.
- No `retry_after`: a terminal failure has nothing left to schedule. The
  narrative names the provider's own code, so the attempt row
  (`ai_import.ai_import_job_attempt.error_summary` + `error_code`) says *why* it
  was terminal.

## [0.71.0] - Unreleased

### Changed — a provider's own retry hint is carried across the error boundary (issue #926)

- `DomainError::ServiceUnavailable` gains `retry_after: Option<Duration>`: the
  wait the dependency itself asked for (`Retry-After` / `X-RateLimit-Reset`).
  Deliberately a sibling field, not a new variant — a `429` already renders the
  registered `ai-import.llm-provider-unavailable` code, and a new variant would
  need its own ADR-031 problem-code story. `Duration` is `Copy`, so the error
  stays `Clone + Send + 'static` and the hint survives the `await` between a
  provider call and the retry scheduler.
- `DomainError::llm_provider_unavailable_with_hint(reason, retry_after)`,
  `DomainError::with_retry_after(…)` and the accessor `DomainError::retry_after()`
  are the new surface; `service_unavailable(…)` and `llm_provider_unavailable(…)`
  keep their signatures and pass `None`. The **narrative** is composed at the
  `infra` classification boundary, so `core` gains no presentation `format!`
  (ADR-031) and the typed value and the attempt row's text cannot disagree.
- `AiImportQueue::mark_failed` takes a `retry_after: Option<Duration>`, and
  `ProviderHealth::record_failure` / `ProviderOutcome::RetryableFailure` carry
  it, so the job-level ladder and the breaker probe schedule honour the hint.
- `AiImportBounds::attempt_worst_case_secs` uses the backoff **ceiling**
  `max(MAX_ATTEMPT_BACKOFF_SECS, MAX_IN_ATTEMPT_HINT_SECS)` with the new
  `MAX_IN_ATTEMPT_HINT_SECS = 120`: **22 min** hosted / **28 min** Ollama with
  the defaults (19/25 min before). A `const` assertion keeps the ceiling ≥ both
  clamps.
- `provider_health::on_retryable_failure` takes the hint and sets
  `retry_at = now + max(open window, hint)`, clamped to the new
  `MAX_PROBE_DEFER_SECS` (= `MAX_OPEN_SECS`, 30 min) so a remote party cannot
  defer a probe beyond the breaker's own maximum window. Because `retry_at` is
  also a held job's `ProviderHold::until`, the hold inherits it.

## [0.68.0] - Unreleased

### Changed — the retry precedence is now a documented rule (issue #871, workstream C)

- `AiImportBounds::attempt_worst_case_secs(inner_retries)` renders the analytic
  permit window of ONE attempt across both nested retry layers:
  `(1 + max_attempt_retries) × (1 + inner_retries) × request_timeout_secs +
  max_attempt_retries × 30 s` = **19 min** hosted / **25 min** Ollama with the
  defaults. Before #871 the outer layer alone was 14.5 min, because both layers
  shared one knob.
- `HOSTED_INNER_RETRIES` (2), `OLLAMA_INNER_RETRIES` (3) and
  `MAX_ATTEMPT_BACKOFF_SECS` (30) are declared here and read by `infra`'s clients,
  so the number the clients use and the number the bound multiplies are the same.

### Changed — intentional cost change

- The **in-attempt** retry count is 2 by default, down from the 5 both layers used
  to share. One chunk could previously cost `5 × 5 = 25` paid calls before
  anything surfaced. This is a deliberate cost change (D-C1); the breaker, not a
  long retry ladder, is what handles an outage.

## [0.67.0] - Unreleased

### Added — a retried attempt resumes instead of re-paying (issue #871, workstream B)

- `AiImportProgress.resumed_from` (additive, `serde(default)`): "n chunks are
  already stored and paid for; this attempt continues at n + 1". `chunk` keeps its
  documented meaning, so a resumed attempt's first frame reports
  `chunk = resumed_from` and the bar does not snap back to zero.
- `AiImportChunkStore` port (`begin_extraction`, `load`, `put`, `clear`),
  `StoredChunk`, `ChunkSetState` and the pure `resume_cursor`. The cursor is the
  **contiguous prefix length**, never `MAX + 1`: over indices `0, 1, 3` that would
  answer 4 and quietly omit chunk 2 from the preview. Derived, never stored — a
  stored cursor can disagree with the rows after a lost write.
- `ExtractionFingerprint` + `changed_components` and `preview::CHUNKER_VERSION`, so
  an invalidation can NAME what changed (model, prompt, chunker) instead of only
  that something did.

## [0.66.0] - Unreleased

### Added — a provider outage stops costing money (issue #871, workstream A)

- `AiImportBounds` splits the retry layers: `max_attempt_retries` (default 2, env
  `AI_IMPORT_MAX_ATTEMPT_RETRIES`, `0..=10`) bounds the in-attempt loop while
  `max_retries` keeps its job-level meaning. One knob allowed `5 × 5 = 25` paid
  calls for a single chunk before anything surfaced.
- `breaker_failure_threshold` (default 3), `breaker_enabled`
  (`AI_IMPORT_BREAKER_ENABLED`, default true) and `max_provider_hold_secs`
  (default 6 h). A compile-time assert ties the defaults
  (`max_attempt_retries + 1 >= breaker_failure_threshold`); the runtime predicate
  `breaker_threshold_exceeds_attempt_budget()` reports a legal-but-slower
  configuration instead of rejecting it — the counter is per pair across all
  jobs, chunks and replicas, so the breaker still opens.
- `ProviderBreakerState` (`closed`/`open`/`half_open`/`expired`) and
  `ProviderHold` on the wire, plus the additive `AiImportJob.provider_hold`,
  `.provider` and `.model` (`serde(default)`, so a pre-#871 payload still
  decodes). `expired` is documented as a **job-hold** state only: the breaker's
  own state never takes it, and the distinction is what lets a client tell "the
  provider never came back" from "your retries are used up".
- `core::ai::provider_health` — the breaker state machine as pure functions
  (`min_open`, `flap_count_on_open`, `on_retryable_failure`, `on_success`,
  `on_probe_failure`, `on_probe_success`), so the transition table is testable as
  a table instead of through a database.
- `AiImportQueue::mark_held`, `hold_runnable_jobs`, `refresh_held_jobs`,
  `expire_provider_holds` and the `provider_breaker`/`provider_admits` consult;
  `AiImportEnqueueRequest.provider`/`.model`. `mark_held` defaults to
  `release_claim` — never `mark_failed`, which would charge the very budget the
  write exists to protect.
- The `ProviderHealth` port (`state`, `record_failure`, `record_success`,
  `try_begin_probe`, `finish_probe`, `open_breakers`).

## [0.65.0] - Unreleased

### Added — a failed attempt can name the LLM provider (issue #822)

- `problem_codes!` entry `AI_IMPORT_LLM_PROVIDER_UNAVAILABLE`
  (`ai-import.llm-provider-unavailable`, HTTP 503, no extension fields). The
  context segment follows the thirteen existing AI-import codes (`ai-import.*`)
  rather than the issue text's `ai_import.*` spelling: published codes are never
  renamed (ADR-021), and a second spelling for one context would make the
  registry's `{context}.{reason}` rule unenforceable. `PROBLEM_CODE_COUNT`
  112 → 113.
- `DomainError::llm_provider_unavailable` — the retryable
  `ServiceUnavailable` shape carrying the provider's registry entry. Reusing the
  variant is the point: `is_retryable()`, the 503 status and the
  backoff/attempt-persistence path are unchanged, while the attempt row's `code`
  (written from `error.code().code`) becomes an **attribution** signal the client
  can aggregate. `domain.service-unavailable` stays for the mapping DB, the
  pricing read model, payload storage and the model catalog — none of them is the
  provider, and a client that refuses to parse the free-form `error_summary`
  could not tell them apart before.
- `AiImportAttempt::code` and `AiImportJob::attempts` document the attribution
  and the list read: a consecutive run of the provider code is what a
  degraded-provider state is derived from, and the free-form summary never
  participates.
- Tests: the constructor's registry code, 503 status and retryability (and that
  it is not the generic code), plus the existing retry-classification set.

## [0.62.0] - Unreleased

### Added — the age of a claim that never published (issue #863)

- `ApplyRunState::owner_claimed_at` — the instant the current apply run **took
  the slot**, stamped by the claim and by nothing else. It is the column the
  single-flight claim's steal predicate judges an owner that published
  **nothing** by (`OR (apply_progress IS NULL AND COALESCE(apply_claim_at,
  updated_at) < cutoff)`), and before this read exposed it, the refusal had no
  way to report the stamp that decision was made on — a run that died before its
  first frame stayed unageable on the wire, so a client could only wait the
  window out. Deliberately **not** the job row's `updated_at` (which the claim
  also stamps): that column is bumped by every run-scoped write, including a
  previous apply's post-apply summary, so it could describe a dead owner as
  fresher than it is and delay the steal by that gap (review follow-up).
- `ApplyRunState::owner_silence_at(now)` — the ONE definition of the age a
  `409 ai-import.apply-in-flight` reports, in the claim's own fallback order:
  the payload's `updated_at` when a frame was published, otherwise the claim
  instant, otherwise `None` (nothing to age, never `0`). The reported verdict and
  the steal therefore read one owner-scoped instant and cannot disagree. Future
  stamps are clamped to zero, so clock skew never reports a negative age.
- The `apply_run_state` port default reports no claim instant (`None`): a job DTO
  carries none, and guessing one from the row's `updated_at` is exactly the
  substitution the review rejected. The owner is derived from the payload there,
  so an age still comes from that payload.

## [0.61.0] - Unreleased

### Added — the blocking apply run's age on the refusal (issue #805)

- `ai-import.apply-in-flight` declares two S1 extensions: `apply_run_age_seconds`
  (how long the owning run had been silent, SERVER-measured at the refusal) and
  `stale_after_seconds` (the server's own `ApplyProgress::STALE_AFTER` window).
  They are what turns "something is in flight" into a decision: `age >= window`
  is the server's own "abandoned" verdict, and below it the run is live. The age
  is deliberately not an absolute timestamp — a client clock that is minutes off
  would classify a live run as dead — and it is absent when the owner published
  nothing yet (no age exists; `0` would claim "just published").
  No new code, no count change (112).

## [0.60.0] - Unreleased

### Added — the set-once target attach (issue #829)

- `AiImportQueue::set_target_once(id, block_id, block_number)` returning
  `TargetAttachOutcome` (`Attached` / `Unchanged` / `AlreadySet { .. }` /
  `AlreadyApplied` / `NotFound`). The four distinguishable outcomes are the
  contract: a repeated attach of the same block is a successful no-op, while
  "taken" and "already applied" are refusals with different narratives, and
  collapsing them would force the handler to re-read state the adapter observed
  atomically. The default implementation refuses loudly instead of returning a
  benign value — an adapter that cannot attach must not look like it succeeded.
- `TargetAttachOutcome::NoTargetSeason` — the adapter's refusal for a job that
  carries no target season and therefore cannot receive a block (storing the
  number alone would leave a target that cannot decode). No path produces the
  state; the outcome exists so the refusal is truthful instead of borrowing
  another variant's name.
- `AiImportTargetRequest { block_id }` — the attach body. One field: the block.
  The season, the number and the job identity are server-resolved.
- Registered code `ai-import.target-immutable` (`409`, S1 `existing_block_id` /
  `applied`); registry count 111 → 112. (`ai-import.target-missing` and the
  job-scope fix travel with the upload in PR 1.)

## [0.59.0] - Unreleased

### Added — `ai-import.target-missing` (issue #829)

- A registered `409` for the state the block-less upload introduces: a succeeded,
  authorized job whose target block was never attached may not be applied. The S1
  `season_id` extension names the job's target season. Registry count 110 → 111.
  It travels with the upload rather than with the attach, so no commit leaves a
  block-less job applicable without a write target.

### Changed — the import target may name a season without a block (issue #829)

- `AiImportTarget::block_number` is `Option<i32>`. A block-less upload (the
  caller sent `X-Declared-Season` and no `X-Active-Block`) starts a job whose
  target names its season — always known, because that season IS the upload's
  authorization scope — with `block_number: None` until the target block is
  attached. `None` is honest absence ("no target block chosen yet"), never `0`
  and never a placeholder, mirroring `AiImportProgress::block_number`'s contract.
  Nothing changes for a block-scoped upload: the snapshot still carries all three
  values, and the decade-long rule that the snapshot is display metadata (never a
  second write target) is untouched. Additive in the read direction — a stored
  frame renders `null` where a number used to be.

## [0.58.0] - Unreleased

### Added — the script's own block number, next to the episodes (issue #827)

- `extract_block_number(document)` reads the production block out of the page
  headers at zero LLM cost: `Block: 2`, `Block 2`, and the glued
  `Block: 098/Ep.: 294` (→ `98`, the leading digits only — everything after the
  `/` belongs to the next field). The scan is SHAPE-driven, not casing-driven
  (page headers also arrive as `BLOCK: 2`): 1-3 digits, a NON-alphanumeric
  digit boundary (`Block 2a`/`Block 2A` are scene or set labels, not a block
  number), and behind them either a `/`/`|`/`·` separator, the end of the line,
  or a KNOWN header field label (`Ep`, `Episode`, `Folge`, `Tag`, `Drehtag`,
  `Spieltag`, `Seite`, `Page`). Prose (`Block 2 wurde am Montag gedreht.`,
  `Wir drehen Block 2 Anfang Mai.`), a scene heading
  (`1. I/T - Block 2 - WOHNUNG`) and a set label (`Block 2A - WOHNUNG`) therefore
  never parse — a capitalized German noun is not a header field. The FIRST
  occurrence wins, so a page header repeated on every page is one fact, not a
  flip-flop. (Both boundary rules were tightened after the CodeRabbit review of
  PR #850.)
- `AiImportProgress::block_number: Option<i32>` — the block the SCRIPT states,
  additive with `serde(default)` so frames written before the field existed
  still deserialize (as `None`, never a fabricated number). Deliberately a
  separate field from `AiImportTarget::block_number` (the import TARGET): the
  two are different facts, and only because both travel can a client show
  "Skript: Block 2 · Importziel: Block 1" and flag the mismatch before the
  apply's cross-block guard refuses the run.
- `ScriptContext::block_number: Option<i32>` — the same fact on the stored
  preview, filled from the scan or, when the scan finds no marker, from the
  model's answer.
- No existing public API removed: **0.57.1 → 0.58.0** (MINOR).

## [0.57.1] - Unreleased

### Fixed — one canonical uncertainty field name for cast classification (issue #826)

- `category_conflict_uncertainties` now reports `field: "characters"` instead of
  `"category"`. The review panel renders the model's `field` string verbatim and
  the #663 acknowledgement keys on `(scene_index, field)`, so the previous split
  — `category`, `characters.category`, `character_category`, `role_type` for ONE
  concept — made a single doubt look like several and fed issue #821's
  duplicate-pair aggregation.
- New `pub const UNCERTAINTY_FIELD_CHARACTERS = "characters"`: the single source
  for that name, emitted by the document-global conflict scan and required by the
  script prompt. `infra::ai::catalog_misc_tests` asserts prompt and server agree,
  so the two can no longer drift apart silently.
- Previews stored before this change keep their `"category"` string (a stored
  preview is an immutable payload blob); only newly extracted previews carry the
  new name. The apply gate is unaffected — both strings block identically.
- No public API removal: **0.57.0 → 0.57.1** (PATCH).

## [0.57.0] - Unreleased

### Changed — a Decision Model question carries its rubric, not a level count (issue #808)

The System One surface validates every question as a strict discriminated
union: each carries **`instructions`**, and `score` / `choice` additionally
carry **`criteria`** — the label ladder and the option map the model actually
conditions on. The domain model could express neither (`description` plus
`levels: u8`, and `options: Vec<String>`), and the provider rejects the *whole*
body over one malformed question, so every script chunk deterministically
answered `400 Invalid request` and the Decision Model never produced a score
against a live provider.

- `DecisionQuestion::Noul { instructions }` (was `description`).
- `DecisionQuestion::Score { instructions, ladder: Vec<String> }` (was
  `description` + `levels: u8`). A level *count* cannot tell a model what level
  `4` means — the ladder is rubric content. `SCORE5_LADDER` names the canonical
  five levels (`wrong | poor | fair | good | exact`), `score5(instructions)`
  seeds them, and `score(instructions, ladder)` builds an explicit ladder
  (`None` below `SCORE_MIN_LEVELS` = 2).
- `DecisionQuestion::Choice { instructions, options: Vec<ChoiceOption> }` (was
  `description` + `Vec<String>`). `ChoiceOption { name, description }` keeps the
  stable answer key together with the text the model reads.
- `DecisionQuestion::{instructions, score_ladder}` read the new fields off any
  question kind.
- `DecisionAnswer` is unchanged — it is the normalization target the adapter maps
  the provider's `probabilities` / `legend` envelope onto.

`continuity_questions()` carries the three continuity options with their
descriptions; the answer's `choice` distribution stays keyed by the same option
names, so `resolve_continuity_outcome` is unchanged.

## [0.56.0] - Unreleased

### Added — an apply run names itself and proves it happened (issue #800)

- `ApplyRunId` (wire `run_id`, additive with `serde(default)`) is the identity
  of one apply run. The progress slot was keyed by job id alone, so two accepted
  applies of one `succeeded` job overwrote each other's counters and the first
  run to finish cleared the slot out from under the other. `ApplyProgress.run_id`
  is also the client's **run boundary**: two frames with different ids are two
  runs, so a re-apply resets the counters and the ETA instead of looking like a
  jump backwards. A pre-#800 payload decodes to the nil id, which never owns a
  claim.
- `ApplyRunState` (`owner`, `seq`, `progress`) is the run slot as the apply
  stream reads it. `seq` is bumped on every claim and never cleared, which is the
  missing fact behind the "a run started and ended between two reads" bug: a
  non-zero delta since the subscriber's baseline proves a run happened even when
  its payload is already gone (`ApplyRunState::advanced_since`).
- `AiImportJob.applied` (additive with `serde(default)`) is the persisted
  "already imported" fact, derived by the adapter from the recorded apply
  telemetry. Never inferred from `applied_episodes`, which is empty for a
  schedule apply by design.

### Changed — the apply queue port is run-scoped and single-flight (issue #800)

- `AiImportQueue::claim_apply_run` wins the slot atomically, steals a claim whose
  payload is older than `ApplyProgress::STALE_AFTER` (so a crashed run blocks
  later applies for at most one window) and bumps the run counter.
- `AiImportQueue::mark_apply_progress` takes the run identity; a write from a run
  that no longer owns the slot is a no-op, and `None` releases the ownership
  while keeping the counter.
- `AiImportQueue::apply_run_state` reads the slot (owner + counter + payload).
  All three default to "no slot", so adapters without one keep compiling.
- New problem code `ai-import.apply-in-flight` (409): a second apply of one job
  is refused while a live run owns the slot instead of interleaving two runs.

## [0.55.0] - Unreleased

### Added — apply-run progress for AI imports (issue #762)

- `ApplyProgress` (`stage`, `applied`, `total`, `started_at`, `updated_at`) is
  the state of one **apply run**: an apply is a `POST` against a job that is
  already `succeeded`, so its progress cannot ride the job status, and the job
  stream has already closed on its terminal frame.
- `ApplyStage` (`applying` | `finalizing`) says whether rows are still being
  dispatched or the run is closing out.
- `AiImportJob.apply_progress` (additive with `serde(default)`) carries it on
  the job read; `None` means "no apply in flight", which a client renders as
  nothing at all. It is **advisory**: every progress write (the run's first one
  included) is best-effort, so an active run can read as `None` until the next
  throttled write lands — a client must render `None` as "no progress
  published", never as proof that nothing is running.
- `ApplyProgressFrame` (`job_id` + optional progress) is the payload of the
  dedicated apply stream; a `null` progress is the run's **end** signal, so a
  client closes on a definite event instead of a timeout.
- `ApplyProgress::is_stale_at` / `fraction` keep the two decisions that matter
  pure and testable: a payload older than `STALE_AFTER` describes a run whose
  process died (the stream drops it rather than holding a connection open), and
  a percentage is never derived from an empty plan.
- `AiImportQueue::mark_apply_progress` (default no-op) publishes or clears the
  payload. Not owner-fenced — the job is terminal while it runs — so adapters
  guard on the status instead, exactly like `record_telemetry`.
- Public API change: **0.54.0 → 0.55.0** (MINOR; purely additive).

## [0.54.0] - Unreleased

### Added — ETA anchor and byte budget on AI-import progress (issue #762)

- `AiImportProgress.started_at` (`Option<DateTime<Utc>>`, `serde(default)`): the
  claim timestamp of the **current attempt**, published on every progress frame.
  The counters had no time anchor, so a client could only run a stopwatch while
  its own screen stayed open — a reconnecting or restarted client could not
  reconstruct a rate, and a retry silently inherited nothing at all.
- `AiImportProgress.done_bytes` / `total_bytes` (`Option<u64>`, `serde(default)`):
  the source-text bytes already extracted and the document's total budget, both
  computed from the deterministic chunk scan. One chunk is one scene and scene
  lengths differ by an order of magnitude, so bytes are a materially better ETA
  basis than a chunk count. `None` is honest absence (a schedule job is a single
  extraction unit) — never a fabricated zero.
- `AiImportProgress.written_at` (`serde(default)`): the server stamp of the
  frame itself. `written_at - started_at` is extraction time, so a client never
  counts the time its screen was closed as work; a heartbeat-refreshed
  `updated_at` cannot serve that role (it also hides a stopped stream).
- `AiImportProgress::set_byte_budget` / `record_done_bytes`: the pair's
  invariants live in core rather than in the worker — the numerator saturates
  and is clamped to the budget, so a client dividing the two can never see a
  progress value above 1.
- The ETA itself is advisory visibility data, like `progress` today: it never
  blocks, never induces a retry, and is never correctness state.
- Public API change: **0.53.0 → 0.54.0** (MINOR; purely additive).

## [0.42.0] - Unreleased

### Added — deterministic set-shorthand mood + lossless `<Episode>.<Scene>` schedule refs (issue #721)

- `SceneChunk.mood` (`#[serde(default)]`, additive on the wire): the
  deterministic `parse_mood_from_heading` scan normalizes the heading's
  interior/exterior + time-of-day tokens into the canonical set shorthand
  (`I/T`, `A/N`, `I/D`, `I/M`, `I/AB`, the `A/*` counterparts, combined
  `I/A/T`) from German short form (`12 I/T - WERKSTATT`), German long form
  (`INNEN WOHNUNG - NACHT`) and English (`INT. KITCHEN - DAY`) headings.
  Headings without a canonical time token yield `None` — the model's grounded
  `mood` then stands, an invented one is never papered over.
- `ShootingScheduleRow.episode_number` (`#[serde(default)]`, additive) plus
  `parse_schedule_scene_ref`: dot-separated `<Episode>.<Scene>` references
  (`"294.10"`, `"03.05"`) split as two integer components — never a decimal
  float, which read scene 10 as scene 1.
- `MergeInput.episode_numbers` (`#[serde(default)]`, prepared at the API
  boundary): `merge_schedule_to_scenes` now matches rows carrying an episode
  number by `(episode_number, scene_number)`; a pair that matches no scene
  stays unmatched instead of falling back across the episode boundary, and
  scene-number-only matching applies exactly when episode context is
  unavailable.
- Public API change: **0.41.0 → 0.42.0** (MINOR).

## [0.27.0] - Unreleased

### Added — AI-import attempt failure codes + `DomainError::code()` (issue #639)

- `DomainError::code()` exposes the variant's registry entry (ADR-031 D2) — the
  single source of a failure's stable `code` for operational consumers and the
  HTTP boundary, so a persisted attempt code cannot drift from the problem
  document the same error renders.
- `AiImportAttempt.code` carries the stable problem `code` of the failure that
  ended the attempt, letting a client localize the reason without parsing the
  free-form `error_summary`.
- `AiImportQueue::mark_failed` / `mark_payload_unavailable` take the error
  `code` alongside the summary (breaking for trait implementors; a 0.x MINOR
  bump covers it).
- Public API change: **0.26.0 → 0.27.0** (MINOR).

## [0.26.0] - Unreleased

### Added — Vault auth-failure classification + AI-import attempt observability (issue #637)

- `DomainError::DependencyAuthFailed` (HTTP 503, registered code
  `dependency.auth-failed`) with constructor `dependency_auth_failed`, distinct
  from `ServiceUnavailable` so a rejected dependency credential is treated as
  permanent rather than transient. `DomainError::is_retryable()` centralises the
  worker retry policy (only `ServiceUnavailable` is retryable).
- `AiImportJob.next_attempt_at` and `AiImportJob.attempts` (new
  `AiImportAttempt` type) expose retry timing and per-attempt failure history —
  `last_error` alone is overwritten on every attempt.
- `AiImportQueue::list_attempts` (default empty) backs the single-job read.
- Public API change: **0.25.0 → 0.26.0** (MINOR; purely additive).

## [0.25.0] - Unreleased

### Added — per-character appearances read model (issue #621)

- `CharacterAppearanceView` (scene reference + script-order `scene_number` +
  `synopsis` + the character's own `costumes`) and `AppearanceCostumeView`
  (costume identity + category + beat `order` + `note`) — the role-extract
  read shape for `GET /v1/characters/{id}/appearances`.
- `CharacterRepository::character_appearances(character_id)` (additive port
  method). The previously unused `appearances` → `Vec<EpisodeId>` helper is
  removed.
- Public API change: **0.24.0 → 0.25.0** (MINOR; the removed `appearances`
  method had no out-of-tree implementor).

## [0.18.0] - Unreleased

### Added — aggregated Soll-Ist report types (issue #571)

- `AggregateSollIstDiffRow` (`scene_id` + `shooting_day_id` +
  `shooting_day_label` + the diff flags; `reshot_candidate` scoped to the
  report scope) and `AggregateSollIstReport` (`rows`, server-derived
  `is_final`, `total_shooting_days` / `wrapped_shooting_days`).
- `SceneShootReportRepository::season_soll_ist_report(SeasonId)` /
  `episode_soll_ist_report(EpisodeId)` (additive port methods).
- `ReportKind::SeasonSollIst` / `EpisodeSollIst` (kebab-case
  `season-soll-ist` / `episode-soll-ist`; render-only, never archivable).

## [0.17.0] - Unreleased

### Added — AI script import extracts EPISODES (issue #581)

- `DraftEpisode` (`{ number, title }`) and `DraftScene.episode` /
  `SceneChunk.episode` (additive on the wire, `#[serde(default)]` —
  previews stored before this field existed still load): the episode in
  effect at a row's heading. Rows without metadata apply to the explicitly
  picked target episode (backwards compatible).
- Deterministic `Ep.:` marker scan in `extract_scenes`: production
  scripts mark episodes as `Ep.: 3 (Titel)` / `Ep: 3 (Titel)` — on the
  first page and repeated in page headers (next to the `Block:` field).
  Detection runs on the same normalized copy as the scene-heading detector
  (NBSP/en-dash folding); the extracted title keeps the document's verbatim
  bytes. The `Ep` token is matched case-sensitively so a lowercase prose
  mention never flips the episode in effect.
- `DraftEpisode::group_key()` (`ep:<n>` / `ep-t:<title>`) and
  `episode_group_refs(preview)`: the stable group identity the reviewer's
  per-group decisions are keyed by.
- `EpisodeTarget` (`Existing { episode_id }` / `Create { number, name }`),
  `EpisodeGroupPlan`, `PlannedEpisode` and the extended
  `plan_scene_apply(..., episode_groups)`: per-group episode resolution at
  plan time; a group the request forgot is a distinct
  `ApplyGateError::MissingEpisodeGroup` instead of a silent default.
  `SceneApplyPlan.episode` carries the resolution; the wrapped
  `CreateScene` of a `New` row holds the default episode id as a
  documented placeholder — dispatch resolves the created id.
- `mapping_kind::EPISODE`: one mapping row per created episode, keyed by
  the group ref — the idempotency anchor of the apply's create path.

## [0.16.0] - Unreleased

### Added — AI-import persistence of the scene relation (issue #546 §5.8)

- `mapping_kind::SCENE_COSTUME_BEAT`: one mapping row per applied costume
  beat, addressed by the figure's preview-wide mapping reference (the same
  `draft_ref` the `character` rows use) plus the costume's PER-FIGURE
  position — per-figure, not the row-flat ordinal, because two figures of
  one row would otherwise share a row and the second figure's first beat
  would silently never be applied. `aggregate_id` is the scene the beat was
  added to.
- `scene_beat_lanes` (+ `SceneBeatLane`/`CostumeBeatSlot`): pure re-grouping
  of a draft row's flat costume list into per-figure beat lanes — filter by
  `character_identity`, plan order kept, numbered per figure 0..n-1. No
  extraction behaviour, no LLM call.
- `UnappliedCostumeReason::BeatRejected` (additive wire enum value): a
  costume that exists and is bound but whose `AddCostumeBeat` was refused
  (e.g. a concurrent manual edit removed the figure from the scene) — never
  to be confused with the plan-time `CharacterNotPlanned` drop, where the
  costume never came into existence at all.
- **No additional bump:** additive API — rides with the open, still-
  unreleased 0.16.0 window.

### Added — ordered scene costume beats (issue #546)

- New aggregate state `SceneAggregate.costume_beats:
  Vec<SceneCostumeBeat>` with `SceneCostumeBeat { character_id, costume_id,
  order: u32, note: Option<String> }` — the ordered per-(scene, character)
  casting relation; `on change` (two costumes of one character in one
  scene) is now first-class.
- Three commands (`AddCostumeBeat`, `UpdateCostumeBeat`,
  `RemoveCostumeBeat`) and four `SceneEvent` variants
  (`CostumeBeatAdded`/`Updated`/`Removed`/`BeatsCleared`). `order` is
  aggregate-computed (`max + 1`, dense zero-based per character), never
  client-supplied on the add path; `UpdateCostumeBeat` never changes
  `order` (reordering is remove + add).
- New `SceneError` variants `CharacterNotInScene` (a beat may only exist
  for a character in `assigned_characters`), `BeatNotFound` and
  `NoCostumeBeats` (the empty clear surfaces the dedicated 422
  `scene.beat-not-found`, not the generic `scene.validation`);
  `From<SceneError> for DomainError` maps them to the new registry codes
  422 `scene.character-not-in-scene` / 422 `scene.beat-not-found`.
- `RemoveCharacter` clears the character's beats first (`CostumeBeatsCleared`
  before `CharacterRemoved`, versions advancing in order) so no orphan beat
  survives a character removal (CodeRabbit review on this PR).
- `SceneView.costume_beats: Vec<SceneCostumeBeatView>` — additive on the
  wire; enrichment (character name, costume identity) is best-effort by
  join (`None` on a projection miss).
- **No version bump:** the pending, still-unreleased 0.16.0 window already
  carries the MINOR bump for the 0.16 additive API.

### Added — costume details are editable and deletable (issue #544)

- New event `CostumeEvent::DetailUpdated { id, detail, version }` carrying
  the **full** detail, not a patch: a patch-merge would leave the field
  merging to the client and turn an emptied `subject` into an ambiguity
  (cleared on purpose vs. lost). The projector reuses the existing
  `projection_costume_detail` upsert — no migration.
- New command `UpdateCostumeDetail { id, detail, series_id, version }`,
  validated in the aggregate: version fence first, then
  `DetailNotFound` when the `detail_id` is absent, so an unknown detail
  errors **without** emitting an event and a typo can never create a
  second row. `Apply` replaces the entry **in place** (the `details` vec
  has no ordering key, so the position must survive an edit).
- New `CostumeCommands::update_detail` port method (a required trait
  method — implementors must add it; absorbed by this already-unreleased
  MINOR window).
- `RemoveDetail` was fully implemented but unreachable; it now reports a
  real not-found instead of a `ValidationError` string (see below).
- New `CostumeError::DetailNotFound { id }` → `DomainError::NotFound` with
  the new registry entry `COSTUME_DETAIL_NOT_FOUND` (404
  `costume-detail.not-found`, extension `id`). A dedicated 404 rather than
  the existing `costume.validation` (422) so a client can tell "the detail
  is gone" apart from a real validation failure and reconcile by refetch.
- **No version bump:** this lands inside the already-open, still-unreleased
  0.16.0 window that issue #543's additive API opened — a second bump would
  imply a release boundary that does not exist.

### Added — one costume = one category (issue #543)

- `category_id` moves from the detail to the costume: the `CostumeAggregate`
  gains `category_id: Option<CostumeCategoryId>` as real state; the new
  command `SetCostumeCategory { id, category_id, version, series_id }`
  (`None` clears) emits `CostumeCategorySet { id, category_id, version }`.
  Re-dispatching the value the costume already carries is a **state-based
  no-op** (no event, `Ok` — issue #515 precedent), not a version conflict.
- **Replay-derivation rule (first-wins):** legacy events
  (`CostumeCreated`/`DetailAdded` with `detail.category_id != None`, no
  `CostumeCategorySet`) derive the costume category — the first detail
  category in event order (within one event: `detail_id` ASC) wins while the
  costume has none; a later categorized detail never overwrites; an explicit
  `CostumeCategorySet` always wins. `CostumeDetail` keeps `category_id` as a
  `#[serde(default)]` legacy event field only.
- `CostumeView` gains `category_id`/`category_name`; `CostumeDetailView`
  loses both (details are pure description).
- New `DomainError::CategorySeasonMismatch { category_id }` (409,
  `costume-category.season-mismatch`, S0 extension `category_id`) for the
  API-edge pre-check of the cross-aggregate season invariant; new registry
  entry `COSTUME_CATEGORY_SEASON_MISMATCH`.
- **MINOR bump (ADR-020 D2):** new public command/event/DomainError variant
  and registry constant — **0.15.0 → 0.16.0**.

## [0.15.0] - Unreleased

### Added — settings binding-ownership problem code (issue #555)

- New registry entry **403 `settings.binding-forbidden`**
  (`SETTINGS_BINDING_FORBIDDEN`) in the `problem_codes!` macro: the
  settings credential handlers (`GET`/`PATCH`/`DELETE /settings/{id}`)
  now require the addressed binding to be owned by the authenticated
  caller, not merely that the caller holds the credential role. A foreign
  binding and a legacy row with an unknown owner (`owner IS NULL`) fail
  closed into this code; the credential-role denial keeps its own
  `settings.forbidden`.
- **MINOR bump (ADR-020 D2):** new public registry constant —
  **0.14.0 → 0.15.0**.

## [0.14.0] - Unreleased

### Added — credential-binding ownership in the settings view (issue #552)

- `SettingsView` gains an additive `owner: Option<UserId>` field: the
  authenticated principal (`OIDC sub`) that created the credential binding,
  recovered by the projector from `EventMetadata.actor`. `None` only for
  legacy rows awaiting re-projection or rotation backfill — the AI-config
  API edge fails closed on an unknown owner.
- **MINOR bump (ADR-020 D2):** new public view field — **0.13.0 → 0.14.0**.

## [0.13.0] - Unreleased

### Added — `SceneSource` provenance discriminator (issue #517, EU AI Act Art. 50)

- New `SceneSource` enum (`Manual` | `AiExtracted { document_id, external_ref, confidence }`)
  records how a scene came into existence. `SceneCreated` gains an additive
  `source` field (serde default `Manual`, so historic events replay unchanged),
  `CreateScene` carries it and `SceneAggregate` keeps it; `SceneView` exposes
  it as an optional additive field (`Option<SceneSource>`, ADR-021 D3/MINOR).
- `ShootingDaySource::AiExtracted.confidence` is now `Option<f32>`: the apply
  records `None` (the preview carries no model confidence) instead of the
  misleading hard-coded `1.0`. Persisted events with a plain numeric value
  deserialize losslessly as `Some(...)`.
- **MINOR bump (ADR-020 D2):** new public enum + new public command field;
  `confidence` type change is serde-compatible but is part of the public type:
  **0.12.0 → 0.13.0**.

## [0.12.0] - Unreleased

### Fixed — photo thumbnail saga version-conflict crash-loop (issue #515)

- `NormalizeOriginal` / `GenerateVariant` are now **state-based idempotent
  no-ops** when the original / variant is already `Ready`, and the emitted
  event version is always derived from the aggregate's own state
  (`self.version.next()`) instead of the (stale) `version` field carried by a
  saga replay. Replaying `PhotoUploaded` after the aggregate has advanced no
  longer raises `VersionMismatch { expected: 1, actual: N }`; the saga
  converges instead of crash-looping under supervisor redelivery.
- `MarkVariantFailed` / `DeletePhoto` keep their strict optimistic-concurrency
  version check.

### Added — `AiConfigView` exposes the stored prompt texts (issue #490)

- `AiConfigView` gains `prompts: HashMap<DocumentKind, String>` — the same
  map the create/update commands accept — so the read views (`GET
  /v1/ai-import/config` list + by-id) expose the *stored prompt texts*, not
  just the active `prompt_kinds`. The client's configured/edit form renders
  them and an untouched save round-trips them instead of silently clearing
  the map (the update command replaces it wholesale).
- **MINOR bump (ADR-020 D2):** a required (non-defaulted) field on the
  public `AiConfigView` breaks struct-literal constructors downstream:
  **0.11.0 → 0.12.0**.

## [0.11.0] - Unreleased

### Added — `ModelInfo.recommended` flag for the AI-config suggestion (issue #471)

- `ModelInfo` gains `recommended: bool` — the curated models endpoint
  (`GET /v1/ai-import/providers/{key}/models`) flags exactly one model per
  provider as the suggested default for a new AI-config creation; models
  fetched live from a provider never carry the flag (`false`).
  `#[serde(default)]` keeps the field additive on the wire, so a backend that
  predates it deserializes as `false` (clients keep their first-model
  fallback). Additive response field — old clients ignore it.
- **No additional bump:** additive struct field — rides with the open
  0.11.0 MINOR.

### Added — costume season repertoire binding (issue #453)

- `CreateCostume` gains `season_id: Option<SeasonId>` — the optional
  **repertoire** season whose costume stream the costume appears in while
  unassigned. Previously a costume created without a character (`character_id
  IS NULL`) was invisible in every season's stream (the read query scoped
  exclusively through the character join), leaving no UI path to a costume's
  first assignment.
- `CostumeEvent::CostumeCreated` carries `season_id: Option<Uuid>` with
  `#[serde(default)]` — pre-#453 events (field absent) replay as `None`.
- **No additional bump:** additive optional command/event field — rides with
  the open 0.11.0 MINOR.

### Added — `ai-import.disabled` problem code (issue #422)

- New registered problem code `ai-import.disabled` (status 404,
  `AI_IMPORT_DISABLED` in the `problem_codes!` registry): the AI import
  surface refuses calls while `AI_IMPORT_ENABLED` is unset. Previously the
  three call sites (`POST /ai-import/{scripts,schedules}`, provider/model
  discovery) overloaded the generic `domain.not-found`, so the client —
  allowed to branch only on the stable `code`, never `detail` — could not
  distinguish "feature disabled on this instance" (no retry) from a genuine
  not-found/transport failure (futile retry card).
- New `ApiError::FeatureDisabled` variant in the api crate maps to the code
  (registry-constructed path, no per-handler status mapping).
- Fluent messages `problem-ai-import-disabled` added (en/de); golden
  snapshot regenerated; `openapi.yaml` now declares the 404 on the provider
  and model discovery routes (already declared on the upload routes).
- **No additional bump:** additive registry/API extension — rides with the
  open 0.11.0 MINOR (same convention as #409/#423).

### Added — scoped forbidden problem codes for AI-config/AI-import/settings gates (issue #470)

- Three new registered problem codes (status 403) in the `problem_codes!`
  registry: `ai-config.forbidden` (`AI_CONFIG_FORBIDDEN`, the credential-role
  gates on AI-config management/discovery), `ai-import.forbidden`
  (`AI_IMPORT_FORBIDDEN`, the season-role/ownership gates on the AI import
  job status/preview/apply/upload path), and `settings.forbidden`
  (`SETTINGS_FORBIDDEN`, the credential-role gates on the settings
  credential endpoints). Previously all three denial families collapsed into
  the generic `domain.forbidden`, so the client — allowed to branch only on
  the stable `code` — could not render the distinction between a
  credential-role denial ("administrator role required") and a
  season-scope job denial ("active costume role in this season").
- Fluent messages `problem-ai-config-forbidden` / `problem-ai-import-forbidden`
  / `problem-settings-forbidden` added (en/de); golden snapshots
  regenerated; `openapi.yaml` `x-code-registry` refreshed.
- **No additional bump:** additive registry extension — rides with the
  open 0.11.0 MINOR (same convention as #409/#422/#423).

### Added — scoped AI-import/AI-config error codes for the client's non-forbidden switches (issue #481)

Three new registered problem codes give the AI-import error switches stable
codes the backend actually emits (the sibling that #470's follow-up
flagged):

- `ai-import.unsupported-media-type` (`AI_IMPORT_UNSUPPORTED_MEDIA_TYPE`, 415)
  — the AI upload handlers now reject an unsupported document
  `Content-Type` with this scoped code instead of the generic
  `http.unsupported-media-type`, so the upload screen renders its
  document-kind narrative.
- `ai-import.not-found` (`AI_IMPORT_NOT_FOUND`, 404) — a missing/oracle-hidden
  AI job surfaces this scoped code instead of `domain.not-found`, so the
  job-status watch renders its "job gone" narrative.
- `ai-config.version-mismatch` (`AI_CONFIG_VERSION_MISMATCH`, 409) — the
  AI-config edit/revoke optimistic-lock conflict emits this scoped code
  (preserving the typed `expected_version`/`current_version` extensions)
  instead of the generic `concurrency.version-mismatch`, so the AI-config
  screen renders its "changed elsewhere — refresh" narrative.
- Fluent messages `problem-ai-config-version-mismatch` /
  `problem-ai-import-not-found` / `problem-ai-import-unsupported-media-type`
  added (en/de); golden snapshots regenerated; `openapi.yaml`
  `x-code-registry` refreshed (extensions-only, no schema change).
- The 413 oversize-document surface stays `http.payload-too-large`: the
  shared pre-handler `Bytes`/body-limit extractor rejects an oversized
  request before the handler runs, so a scoped code there would be
  unreachable in production (opencoded as an alignment, not scoped).
- **No additional bump:** additive registry/API extension — rides with the
  open 0.11.0 MINOR (same convention as #409/#422/#423/#470).

### Fixed — costume stale-version writes surface 409 `concurrency.version-mismatch` (issue #478)

- `CostumeError` gains a typed `VersionMismatch { expected, actual }` variant
  (mirroring `scene_shoot` / `shooting_day` / `costume_category`), and all
  seven mutating costume commands (`UpdateCostumeNotes`,
  `AssignCostumeToCharacter`, `UnassignCostume`, `AddDetail`, `RemoveDetail`,
  `LinkPhoto`, `UnlinkPhoto`) return it from their optimistic-concurrency
  guard instead of `ValidationError("Aggregate version mismatch")`.
- The `From<CostumeError> for DomainError` mapping translates it to
  `DomainError::VersionConflict`, so a stale-version costume write now renders
  RFC 9457 **409 `concurrency.version-mismatch`** with the
  `expected_version` / `current_version` extensions — no longer a
  wire-indistinguishable generic `domain.validation` 422. The Flutter client
  (keyed on the stable `concurrency.version-mismatch` code since #473) can
  now render the "pull to refresh" retry narrative for costume writes.
- **No additional bump:** additive error variant — rides with the open
  0.11.0 MINOR (same convention as #409/#422/#423/#470/#453).

### Fixed — remaining aggregates sweep stale-version writes onto 409 `concurrency.version-mismatch` (issue #488)

- The five aggregates that still guarded optimistic concurrency with a
  generic `ValidationError("Aggregate version mismatch")` — `character`
  (`UpdateMeasurements`, `UpdateContactInfo`), `scene` (`UpdateSceneDetails`,
  `AssignCharacter`, `RemoveCharacter`, `ScheduleSceneOnShootingDay`,
  `UnscheduleSceneFromShootingDay`), `block` (`UpdateBlockTimeSpan`), `episode`
  (`RenameEpisode`), `season` (`RenameSeason`) — now return a typed
  `VersionMismatch { expected, actual }` variant (mirroring `costume` (#478),
  `costume_category`, `scene_shoot`, `shooting_day`, `photo`).
- Each `From<XError> for DomainError` mapping translates it to
  `DomainError::VersionConflict`, so a stale-version write to any of these
  aggregates now renders RFC 9457 **409 `concurrency.version-mismatch`** with
  the `expected_version` / `current_version` extensions — no longer a
  wire-indistinguishable generic `domain.validation` 422. The Flutter client
  (keyed on the stable `concurrency.version-mismatch` code since #473) can now
  render the "pull to refresh" retry narrative for every aggregate write.
- **No additional bump:** additive error variants — rides with the open
  0.11.0 MINOR (same convention as #478).

### Fixed — `value_type` overrides drop `Option` nullability (issue #423)

- The bare `#[schema(value_type = String)]` overrides on all seven
  `CharacterMeasurements` fields and on the `Option<NaiveDate>` block fields
  (`BlockView.start_date`/`end_date`, `CreateBlock`, `UpdateBlockTimeSpan`)
  made utoipa emit **required, non-nullable** properties while the runtime
  serializes `None` as JSON `null` — the generated Dart client threw
  `null as String` on every character with unset measurements (the
  characters list was unusable for all freshly created characters). All 13
  overrides now carry `value_type = Option<String>` so the rendered schema
  is nullable and the properties are optional.
- New guard test `crates/core/tests/schema_nullability_guard.rs` renders the
  utoipa schemas and asserts nullability/optionality of every affected
  `Option<…>` property; a new ast-grep rule
  (`rules/openapi-value-type-nullable.yml`) fails on any recurrence.
- **No additional bump:** attribute-only change — the public Rust API
  (types, signatures, serde wire form) is unchanged; rides with the open
  0.11.0 MINOR.

### Added — deployment-scoped ops capability (issue #409)

- `membership::Role::OpsAdmin` (additive enum extension, token `ops_admin`):
  deployment-scoped operator capability riding on block-scoped membership
  rows but checked across all blocks. Token/wire-form pins extended in
  `membership_projection_tokens.rs`.
- `MembershipRepository::has_active_ops_role(user_id)`: active `ops_admin`
  membership in **any** block (default empty impl not needed — every impl
  updated).
- `AuthorizationPolicy::authorize_ops(user_id)`: fallible ops gate (default
  `Deny`), mirroring `authorize_credential_role`.
- New `ops` module: `DeadLetterEntry` / `CheckpointProgress` /
  `ProjectorHealthSnapshot` DTOs (moved from `infra` — which re-exports them
  for #37 compatibility) plus the `ProjectorHealthRepository` **port**; the
  sqlx adapter implements the port. Core stays free of `sqlx` (ADR-017).
- Rides with the open 0.11.0 MINOR; no additional bump.

### Added — cross-aggregate uniqueness problem codes (issue #404)

- `season.number-already-exists`, `block.number-already-exists`,
  `episode.number-already-exists` (409): registered problem codes backing the
  API-edge pre-checks for the series-numbering invariants (the
  `scene-shoot.pair-already-exists` code already existed). The projection
  unique indexes stay authoritative; the pre-checks are advisory.
- Rides with the open 0.11.0 MINOR; no additional bump.

### Added — `SeasonRepository::list_all` (issue #377)

- Unscoped season list (`ORDER BY number, id`, `LIMIT`/`OFFSET`), backing
  `GET /v1/seasons` without `series_id`. The table stays small, so no scope
  parameter is required; `list_by_series` keeps serving the narrowed read.
- Rides with the open 0.11.0 MINOR; no additional bump.

### Added — AI import discovery lists + typed preview envelope (issue #337)

- `AiConfigRepository::list_for_user` / `AiImportQueue::list_for_user`:
  owner-scoped, newest-first paginated reads backing `GET /v1/ai-import/config`
  and `GET /v1/ai-import/jobs`. Both carry a default empty impl so test-only
  backends keep compiling; production adapters override them.
- `AiPreviewPayload` (`script` / `schedule` / `merged` tagged union over
  `ScriptContext` / `ShootingSchedule` / `MergedPreview`) and
  `AiImportPreviewResponse` (`job_id`, `document_kind`, `status`, `preview`):
  the typed 200 body of `GET /v1/ai-import/jobs/{id}/preview`, replacing the
  untyped `object` so generated clients consume preview rows structurally.
- **MINOR bump (ADR-020 D2):** new public types and trait methods are additive
  API surface: **0.10.0 → 0.11.0**.

### Added — Series-scoped membership predicate (issue #342)

- `MembershipRepository::has_active_membership_in_series(series_id, user_id)`:
  the tenant counterpart of `is_active_member`. It answers “is `user_id` an
  *active* member of any block of `series_id`?” and backs the `GET /v1/audit`
  gate, whose data is selected by a `series_id` **query parameter** rather
  than by the caller's active block. Deliberately role-agnostic — the audit
  journal is an operational record of the whole production, not a
  costume-department artefact.
- **Breaking (MAJOR, ADR-020 D2):** new required method on the public
  `MembershipRepository` trait — every implementor must provide it. A trait
  signature change is MAJOR per ADR-020 D2, which in this workspace's 0.x
  scheme bumps the MINOR component: **0.9.0 → 0.10.0**.

### Added — Plain-text storage tokens for `Role` / `MembershipStateKind`

- `Role::as_str` / `Role::from_token` and `MembershipStateKind::as_str` /
  `MembershipStateKind::from_token` are the single source for the **storage**
  representation of `projection_membership.role` / `.state`
  (`costume_assistant`, `active`). They are deliberately distinct from the
  serde wire form (`"costume_assistant"`, `"active"`), which is unchanged:
  the membership authorization predicates compare those columns against plain
  SQL string literals, so JSON-quoted values matched nothing and the gates
  denied every caller. `crates/core/tests/membership_projection_tokens.rs`
  pins both representations to the same `snake_case` token.
- **MINOR (additive):** `Role::as_str` / `Role::from_token` and
  `MembershipStateKind::as_str` / `MembershipStateKind::from_token` are new
  `pub` items. Subsumed by the MAJOR bump above.

## [0.9.0] - 2026-08-23

### Changed — Bump MSRV to 1.98 (issue #257)

- **Breaking (MAJOR, ADR-020 D2):** `rust-version` raised from `1.94` to `1.98` (workspace floor + Dockerfile builder `rust:1.98-bookworm`). Consumers must build with Rust ≥ 1.98.

## [0.8.0] - 2026-08-13

### Changed — Structured `DomainError` variants + problem-code registry (issue #230)

`DomainError` is restructured from string-carrying variants to structured ones
that carry their registry entry (`code`) and typed S0/S1 data:
`NotFound { resource, id }`, `VersionConflict { expected, current }`, …;
`membership` errors drop the S2 `user_id` entirely. All 12 `From<*Error>`
impls are ported; interpolated `format!` messages are deleted from the wire
path (`Display` is log-only).

- **Breaking:** every consumer matching on `DomainError` variants must switch
  to the structured fields (`code` + typed ids). ~460 construction sites
  across the workspace were ported (ast-grep-assisted).
- The code registry (`error_registry`) grows from 19 to 73 codes — every
  aggregate error gets `{context}.{reason}` with status, constant English
  title and declared S0/S1 extension whitelists; per-context validation
  codes; S1 gating audit documented.
- `problem_code(&str)` resolves a registry entry by code (registry + lint
  lookup).

### Changed — Single-source problem-code registry (issue #232)

- The `error_registry` is rewritten as a single-source `problem_codes!`
  macro: every `pub const …: ProblemCode` and its `PROBLEM_CODES` array
  entry are now emitted from one invocation, so a code that is not
  registered cannot exist (previously a new constant omitted from
  `PROBLEM_CODES` compiled silently and `problem_code()` returned `None`).
  No public API change — all 73 codes, values, ordering and documentation
  are preserved (verified by the unchanged golden snapshots).

## [0.7.0] - Unreleased

### Added — Persisted source document format for AI imports (issue #221)

- `SourceFormat` (`csv` | `pdf` | `plain_text`): the declared format of an AI
  import source document, captured at the API edge from the upload's
  `Content-Type` and persisted on the job so the schedule worker can route
  CSV natively and PDF/plain-text through the LLM extraction path.
  `SourceFormat::uses_native_csv()` is the routing predicate; scripts are
  always `Pdf`.
- **Breaking:** `AiImportJob` and `AiImportEnqueueRequest` gain a required
  `source_format: SourceFormat` field. Every constructor must set it; the
  schedule worker derives the extraction path from the job instead of a
  caller-supplied `native_csv` flag.

### Added — Non-resumable AI import jobs (issue #181)

- `JobStatus::PayloadUnavailable` (`"payload_unavailable"`): a terminal status
  for a job whose durable payload — source document or preview blob — is gone.
  It is deliberately distinct from `DeadLetter`: a dead-lettered job exhausted
  its retries against a real failure, this one has no input left to retry
  *with*. Only *absence* leads here; storage that is merely unreachable stays
  on the retryable path.
  *Note for exhaustive `match`es on `JobStatus`* — the enum is not
  `#[non_exhaustive]`, so an exhaustive match must add the arm.
- `JobStatus::is_terminal()` / `JobStatus::is_non_resumable()`. `is_terminal`
  deliberately excludes `Failed`, which is the *retryable* backoff state:
  payload retention keys off this predicate, and misclassifying `Failed` would
  delete the source document of a job that is still scheduled to run.
- `AiImportQueue::mark_payload_unavailable(id, worker_id, error_summary)`,
  **defaulted** (delegates to `mark_failed(.., retryable = false)`) so
  in-memory and test queues need no change. Owner-fenced like the other worker
  transitions.

### Added — AI import permit reconciliation ports (issue #180)

- `AiImportQueue` gains three **defaulted** (non-breaking) methods:
  `claim_next_reconciling` / `claim_next_kind_reconciling` — claim a job and
  report the concurrency permit orphaned by the worker that previously held it;
  `attach_permit` — link the acquired permit to the claim; and `release_claim`
  — hand a claimed job back unrun, without charging a retry, when the
  concurrency ceiling is saturated. The defaults claim normally, report no
  orphan, and no-op, so in-memory and test queues (which have no permit link
  and no lease) need no change.

### Changed — Retry-safe schedule-side apply (issue #179)

- **Breaking:** `AiImportMappingRepository` gains a required `reserve(mapping)
  -> AiImportMapping` method. It is insert-if-absent and MUST return the
  **winning** row (the existing one on conflict), so a retried AI apply
  converges on one aggregate id instead of minting a fresh one. Every
  implementor must add it. `insert` is now documented as strictly monotonic in
  `aggregate_version` — it must never roll a confirmed row back.
- `ScheduleSceneOnShootingDay` is now **state-idempotent**: `SceneAggregate`
  implements the event framework's `is_state_idempotent` for it, so re-scheduling a day
  the scene already links yields `ExecuteResult::Idempotent` (the unchanged
  current version) instead of a `Conflict`. Previously a retried schedule-apply
  hit `SceneError::AlreadyScheduled` and could never confirm its idempotency
  mapping. Optimistic concurrency is unchanged — the expected-version check
  still runs first, so a stale command fails with a version conflict.
  `handle` keeps returning `AlreadyScheduled` as a defensive guard for direct
  calls, so "emit no duplicate event" holds at both layers.
  *API-visible:* `POST /scenes/{id}/shooting-days` for an already-scheduled day
  now returns `200 OK` with the unchanged version instead of `409 Conflict`.

### Added — mapping reservation state (issue #179)

- `AiImportMapping::reservation(..)`, `AiImportMapping::is_reserved()` and
  `AiImportMapping::RESERVED_VERSION` describe the two-phase
  reserve-then-confirm mapping state. A reservation carries
  `aggregate_version = 0` — the established "no version yet" sentinel — so no
  schema change was needed.

### Changed

- **Breaking:** the worker-originated `AiImportQueue` lifecycle methods take
  the claiming `worker_id` (issue #177):
  `mark_running(id, worker_id)`, `mark_succeeded(id, worker_id, preview_handle)`,
  `mark_failed(id, worker_id, error_summary, retryable)` and the new
  `record_worker_telemetry(id, worker_id, telemetry)`.
  Worker leases let a second worker reclaim a job whose lease expired, so two
  workers can briefly run the same job. Implementors MUST fence every
  transition on the claim owner and reject a write from a displaced worker
  with `DomainError::Conflict` — otherwise a stale worker silently overwrites
  the new owner's result. Every implementor must add the parameter.
- **Breaking:** telemetry is split in two. `record_worker_telemetry` is the
  owner-fenced write used by queue workers; `record_telemetry` stays unfenced
  for the API apply path, where the job is already terminal and no claim
  exists. Without the split a displaced worker's metrics would commit even
  though its `mark_succeeded` is rejected, describing work that was discarded.

### Added

- `AiImportQueue::lease_window()` (defaulted to `None`) exposes the adapter's
  claim lease so workers can derive a heartbeat interval. Implementations
  without a lease (in-memory, tests) inherit the default and need no change.

## [0.6.0] - Unreleased

### Added — fallible authorization policy checks (issue #175)

- New defaulted `AuthorizationPolicy` methods `authorize_season_result` and
  `authorize_credential_role` in `membership::policy`: both are *fallible*
  (`Result<PolicyDecision, DomainError>`) so API handlers on
  `Authenticated`-only privileged routes can route their authorization gates
  through the policy while keeping read-model failures visible as mapped
  server errors instead of silently becoming a `403`. Defaults return
  `Ok(PolicyDecision::Deny)`, so existing policy implementations are
  unaffected.

## [0.5.0] - Unreleased

### Added — CQRS-safe merge input type (issue #172)

- New `MergeInput` struct in `ai::preview`: an immutable blob carrying the
  `ShootingSchedule` and pre-loaded `SceneView` slices, prepared at the
  authorized API/query boundary and stored before the merge job is claimed.
  The write-side merge worker reads only this blob — never a read-model
  projection (CQRS boundary, AGENTS.md §1).
- New `merge_from_input(input: &MergeInput) -> Result<MergedPreview, DomainError>`
  pure function: CQRS-safe entry point that performs the deterministic
  schedule-to-scene join against the pre-loaded scenes.

## [0.4.0] - 2026-08-07

### Changed — AI import telemetry apply-state contract (issue #171)

- `Telemetry` no longer carries `accept_as_is: Option<bool>` and
  `edit_distance: u32` as independent fields. They are replaced by a single
  `apply_state: TelemetryApplyState` discriminator:
  - `TelemetryApplyState::NotApplied` — the job never reached apply; its
    `edit_distance` is explicitly NULL, not a misleading `0`.
  - `TelemetryApplyState::Applied { accept_as_is: bool, edit_distance: u32 }`
    — an applied outcome; zero user edits stays `edit_distance = 0` and is
    distinguishable from a never-applied job.
- New public enum `TelemetryApplyState` (serde `snake_case`, `ToSchema`,
  `Default` = `NotApplied`) with accessor helpers `accept_as_is()` and
  `edit_distance()` returning `Option<T>` for persistence.
- **Breaking change under major-zero semver** (released as MINOR, ADR-020 D2):
  `Telemetry`'s removed pub fields change any construction site; acceptance
  and edit-rate calculations SHALL exclude `NotApplied` jobs. This is the
  first `core` release (per-crate tag `core-v0.4.0`).
