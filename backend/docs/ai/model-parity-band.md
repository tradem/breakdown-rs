<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Extraction model parity — the measured band (issue #1089, ASD-ST100)

Which curated extraction model an operator picks may decide **price and latency**.
It must not decide whether an import works or how good the result is — that is what
this file is about. It records what the models actually do on the same document,
states the band every curated model is held to, and says how the band is
re-measured. Every floor and ceiling below is derived from a checked-in
measurement, and the two metrics that a second run **refuted** say so instead of
being quietly kept.

Issue context: #1089 (this band), #1079 (the effort pin), #1080/#1081 (the two
defects that had to be fixed first), #1090 (which model the nightly sweep runs),
ADR-041 `D1`/`D2`/`D4`.

## Two harnesses, two questions, one band

| Question | Harness | Artefact |
|---|---|---|
| What does the **extraction** emit? (scenes, cast groundings, outfits, tokens, money) | the reasoning-effort probe's document pass, `crates/integration-tests/tests/ai_llm_smoke_test.rs` | [`config/ai_model_parity.tsv`](../../config/ai_model_parity.tsv) — written by the probe, never typed |
| What does the **read model** carry? (synopsis rate, looks rate, days) | the nightly corpus gate, `crates/api/tests/ai_import_corpus_live` | the run's `end-parameter row` lines, stored verbatim in the run summary (issue #1089 AC6) |

They are not interchangeable and neither can replace the other. The probe measures
the *answer* (does the model invent cast, does it name a figure it never listed),
costs one paid call per chunk, and only sees one response at a time. The gate
measures the *pipeline result* on the same documents — the only place a synopsis
rate or a looks rate can come from, because those are properties of what was
persisted after the merge, never of a single response. A model inside the band on
one half and outside it on the other is a real finding, not a contradiction.

## The matrix

The authoritative matrix is [`config/ai_model_parity.tsv`](../../config/ai_model_parity.tsv);
its header is `MATRIX_COLUMNS` in the probe, and
`the_checked_in_matrix_matches_the_probe_columns` refuses a checked-in file whose
header or row width drifts from it.

**Two runs, same three models, same document (`292.pdf`), same effort (`low`), same
production output budget (8 192):**

- run [48618473618](https://github.com/tradem/breakdown-rs/actions/runs/48618473618) — 2026-12-10, a throw-away branch (the job was lost; this file replaces it)
- run [48822388215](https://github.com/tradem/breakdown-rs/actions/runs/48822388215) — 2026-12-11, `AI Import Model Matrix` on `chore/1089-model-parity-matrix`

Prices: 1.45 in / 4.50 out USD per Mtok, identical for all three pairs, so the cost
column is purely a token count.

| metric | `glm-5.3` | `glm-5.3-flash` | `deepseek-v4.1-flash` |
|---|---|---|---|
| chunks failed | 0 / 0 | 0 / 0 | 0 / 0 |
| chunks with content (of 40) | 40 / 40 | 39 / 39 | 40 / 39 |
| raw scene rows | 40 / 41 | 39 / **51** | 40 / 40 |
| draft-ref grounding | 97 % / 97 % | 97 % / 98 % | **92 % / 92 %** |
| scenes without any character | 9 / 13 | 4 / 1 | 14 / 15 |
| characters extracted | 115 / 96 | 141 / 178 | **70 / 68** |
| character grounding | 98 % / 95 % | 100 % / 100 % | **87 % / 89 %** |
| outfits extracted | 29 / 27 | 20 / 21 | 23 / 25 |
| outfits with an ungrounded quote | 3 / 3 | 3 / 2 | 4 / 2 |
| outfits naming an **unlisted** character | 3 / 1 | **0 / 0** | **7 / 9** |
| tokens out | 15 987 / 15 629 | 17 488 / **29 196** | **77 770 / 82 513** |
| wall clock | 145 s / 107 s | 132 s / 229 s | 339 s / 334 s |
| cost per document | $0.287 / $0.286 | $0.294 / $0.351 | **$0.594 / $0.610** |

What the matrix says, and what it does **not** say:

- **The spread is mostly our representation, not model intelligence.** The two GLM
  models differ mainly in *binding tightness* (`scenes_without_characters` 1–13 vs
  9–13, `outfits_unlisted_character` 0–3 vs 0–9) — both are exactly the
  free-text-reference class lever (1) removes at its source.
- **`deepseek-v4.1-flash` is the weakest on every quality metric *and* 2–5× the
  output tokens and money** on this document, in both runs. That is a statement
  about this document and this prompt family, never about the model in general —
  which is why the answer is a band plus levers, not a catalogue removal (non-goal
  of #1079/#1089).
- **`scenes_returned` is a RAW ROW count, not the document's scene count.** The
  probe counts rows per chunk before the merge folds them, so `glm-5.3-flash`
  returning 51 rows for 40 chunks (it split scenes across rows) is a folding
  question, and the run before it returned 39. The read model's scene count is the
  corpus gate's question; the probe cannot answer it.
- **Cost is reported, never capped.** A flash tier and a flagship will never cost
  the same, and pretending otherwise would trade quality for a number nobody
  decided to optimise. The band is about acceptance and completeness.
- **Run-to-run variance is real and is not a rounding error.** Same model, same
  effort, same document, one day apart: cast-less scenes 9 → 13, raw rows 39 → 51,
  output tokens 17 488 → 29 196. Any metric whose own swing is wider than the
  spread between models cannot discriminate, and is handled as such below.

### The cast binding has its own column (issue #1089, lever 1)

`outfits_bound_by_ref` counts the outfits whose `character_ref` resolved to a cast
entry of their own row. It is the lever's own instrument, and it answers what no
other column can: **`outfits_unlisted_character` falling is only evidence if the
models actually USE the self-reference.** A model that ignores the field leaves
`outfits_bound_by_ref` at 0 and the unlisted count exactly where it was — a
statement about the prompt, not about the schema.

The six published rows carry an EMPTY cell on purpose: they were measured before
the column (and before the prompt ever asked for a ref). EMPTY means "not
measured", never `0` — writing `0` would claim that three models refused a field
nobody had offered them yet.

### Lever (1), measured: the self-reference works where it arrives (issue #1089)

**Two runs per model, the ADOPTED prompt wording, `292.pdf`, `low`, 40 chunks**
(49001211068 and 49002853059):

| metric | `glm-5.3` | `glm-5.3-flash` | `deepseek-v4.1-flash` |
|---|---|---|---|
| `outfits_bound_by_ref` | **31 / 31 · 22 / 22** | **25 / 25 · 33 / 33** | 15 / 21 · 19 / 26 |
| `outfits_unlisted_character` | 0 · 0 | 0 · 0 | 6 · 7 |
| `character_grounding_pct` | 100 · 100 | 99 · 100 | 93 · 89 (floor 90) |
| `scenes_without_characters` | 4 · 9 | 2 · 1 | 16 · 17 |
| band verdict | 1 gap · **inside** | 1 gap · **inside** | 3 gaps · 2 gaps |

The `1 gap` of the first adopted run is `scenes_with_content == scenes_returned`,
and it is named rather than left inside a verdict column: both GLM pairs returned
**one row carrying no scene identity** (39 of 40 for `glm-5.3`, 53 of 54 for
`glm-5.3-flash`), and the second run closed it (40 / 40, 64 / 64). That is the one
number in this lever's measurement that moved the WRONG way, and it is new for
these pairs — neither baseline run had an empty row for them. `deepseek-v4.1-flash`
behaved as it always had: one empty row in run 48618473618 (39 of 40), one in
49001211068 (39 of 40), none in 49002853059 (42 / 42).

**The defect is exactly the ref-less remainder.** `outfits_unlisted_character`
equals `outfits_total` minus `outfits_bound_by_ref` in all **six** measured passes
(two runs × three models): `glm-5.3` 31 − 31 = 0 and 22 − 22 = 0,
`glm-5.3-flash` 25 − 25 = 0 and 33 − 33 = 0, `deepseek-v4.1-flash` 21 − 15 = 6
and 26 − 19 = 7 — every equation read off the two adopted runs, never carried over
from a baseline row. The lever removes the `outfits_unlisted_character` class at
its source wherever the field arrives; what is left is a model declining the
field, not a schema gap.

Adoption is complete on the two GLM pairs (100 % in both runs) and ~72 % on
`deepseek-v4.1-flash` — which is also the only pair still outside the band on this
metric. Its `character_grounding` was **below** the floor before the lever
(87 / 89) and is 93 / 89 with it, so one run now clears the floor while the
other stays at its own baseline. The lever repairs the binding of a model that
EMITS the field; it does not repair one that declines it — which is the same
thing the `outfits_bound_by_ref` column says, read on the other axis.

No metric the lever targets regressed. One reported metric moved the other way and
is named rather than smoothed over: `scenes_without_characters` went **14 / 15 →
16 / 17** for `deepseek-v4.1-flash`, whose own pre-lever runs were the narrow
14 / 15. The move is **larger** than that pair's observed drift, which is exactly
why it is written down instead of dismissed.

It is still not a regression claim, and the reason is the column's discriminating
power rather than this pair's history: `scenes_without_characters` has swung
**9 → 13** for `glm-5.3` on the same document one day apart with no code change in
between — four scenes of run-to-run drift on a 40-scene document. A 1–2 scene move
is smaller than that demonstrated noise, so the column cannot attribute it to the
lever (or to anything else), and two runs cannot establish this pair's own range.
That is why it is a reported metric and not a band (see "Variance: `n` is part of
the statement"); reopening the question needs more runs of the same pair, not
another reading of these two.

#### Three passes that are NOT the measurement, and why

1. **The first two measured a HARNESS defect.** Runs 48993507751 (full document)
   and 48995550000 (`chunks: 3`) reported `outfits_bound_by_ref = 0` for every
   model, which reads as "the models ignore the field". The provider-facing strict
   mirror (`ScriptContextSchema`) had no `character_ref`, and `strict: true` sends
   `additionalProperties: false` with every property required — so the provider was
   FORBIDDEN to answer it. Both runs are excluded from
   `config/ai_model_parity.tsv`; the drift guard
   `the_outfit_mirror_declares_every_answerable_core_field` is what keeps the
   mirror honest from now on. This is ASD-ST100's own thesis in one incident: a
   harness weakness that presents as a model weakness.
2. **The mandatory wording was REJECTED by measurement.** Run 48997436899 declared
   `character_ref` REQUIRED and added a shape example to `<output>`. Adoption was
   fine (26 / 29, 24 / 24, 11 / 24), but `deepseek-v4.1-flash`
   `character_grounding` fell **97 → 60 %** — far below its own 87 / 89 baseline
   and below the floor. The mechanism is the one to remember: a REQUIRED index
   into `characters` gives a model a reason to **pad** that list so it has
   something to point at. The conditional wording ("emit it whenever the figure IS
   in that list") was restored, adoption went UP (15 / 21 and 19 / 26 against
   11 / 24) and `character_grounding` recovered to 93 / 89. The rejected variant
   stays out of the matrix because the columns do not record the prompt variant,
   and mixing them would make the band numbers incomparable.
3. **A third run died before the document pass** (49002427323): the one-chunk A/B
   step failed on a provider timeout, so nothing was measured and nothing was
   bought beyond three chunk calls. The step aborts the whole job by design; that
   is noted in the PR, not ticketed here.

## The band

`ModelParityBand` in the probe owns the numbers; this table explains them. A row
outside the band is *named* — with its metric and value — in the probe's log and in
the matrix workflow's run summary.

| metric | band | why this number |
|---|---|---|
| `chunks_failed` | `== 0` | A failed chunk is a reported, retried, paid failure — never inside a band. |
| `chunks_with_content` | `>= 95 %` of chunks sent | The per-chunk success criterion the docs already assert ("a pin that is cheap because it truncates is worse than no pin"): a chunk that answers nothing needs a paid re-request in production. Measured 40/40, 40/40, 39/40, 39/40 — a 95 % floor tolerates one lost chunk in twenty and refuses a model that loses one per batch. |
| `scenes_with_content` | `== scenes_returned` | Structural, not statistical: a row carrying no scene number, location, mood, summary or day is a preview card nobody can review. Measured equal in five of six rows; `deepseek` returned 40 rows with 39 content-bearing ones in run one, and that is exactly the row the band should name. |
| `draft_ref_grounding_pct` | `>= 95 %` | The identity the review/apply chain keys on, and the counter is the STRICT identity check (the fold resolves whitespace/case differences that this counter still sees). Stable across both runs (97/97, 97/98, 92/92), so 95 % separates the two families without re-deciding a borderline row nightly. |
| `character_grounding_pct` | `>= 90 %` | A name that occurs nowhere in the chunk is invented or garbled. 90 %, not 95 %: the shipping GLM pairs measured 95–100 % and swung 3 points between runs, while the outlier measured 87 / 89 %. The floor sits in that gap — margin for the honest pair, refusal for the outlier. |
| `outfits_unlisted_character` | `<= 15 %` of outfits extracted | The free-text-reference defect lever (1) removes at its source. The ceiling is where the best shipping models already are (0–10 %), not where the weakest is (30–36 %), so the lever has room to close the gap without the band being renegotiated first. |

Percentages are floored and an absent denominator (no chunk sent, no scene
returned, no outfit extracted) is an EMPTY matrix cell and never a band gap: "no
character was extracted at all" is not "0 % of the characters were grounded", and
the count comparisons already name that failure.

### Two metrics the second run refuted

The issue proposed `scenes returned == chunks sent` and `scenes without any
character <= 10 of 40`. A second run rejected both, and the measurement is the
reason — keeping them would have made the band wrong in opposite directions:

| proposed | what one more run showed | verdict |
|---|---|---|
| `scenes_returned == chunks_sent` | 39 → 51 raw rows for the same 40 chunks and the same model: the probe counts rows **before the merge folds them**, so the metric compares two different units. | **rejected** — `scenes_with_content == scenes_returned` is the structural statement that survives, and the document's scene count stays the corpus gate's assertion. |
| `scenes_without_characters <= 10 of 40` (25 %) | the SAME model swung 9 → 13 (22 % → 32 %), i.e. its own variance is wider than the 1 → 15 spread between models. `glm-5.3` — the best pair — violated it in run two. | **demoted to a reported metric**: it stays a matrix column to be read, never a band, until lever (1) removes the free-text binding it is measuring. |

This is the discipline the issue asks for in AC3: a lever or a threshold carries
its own measurement, or it carries the measurement that rejected it. `band_gaps`
deliberately has no branch for either.

### The read-model half

The gate's `end-parameter row` carries the metrics the probe cannot see. Each is
**reported, not asserted** for now (roadmap decision of 2026-12-10: "reporting,
until the band is in force"), because the levers that move them have not all
shipped:

| cell | meaning | band |
|---|---|---|
| `scenes` | scenes the read model carries | must equal the manifest's declared count — already asserted by the gate (#1023/#1047) |
| `scenes_without_cast` | scenes applied with no cast member | report (same refuted-variance caveat as the probe's cast counter) |
| `scenes_without_synopsis` | scenes with a blank `SceneView.summary` | a floor, annotated — see the stub bound below |
| `scenes_undressed` | scenes with a cast member who wears no look | report; the #1045 `CastLook` gap is the actionable signal |
| `scenes_off_single_day` | scenes not on exactly one shooting day | `== 0`, already asserted (one day per scene is the export contract) |
| `beats_for_uncast_figures` | looks handed to a figure the scene does not cast | `<= 15 %` of beats; the read-model mirror of `outfits_unlisted_character` |
| `declared_cast` / `declared_cast_missing` | the manifest's figures and how many the read model lacks | `declared_cast_missing == 0`, already asserted |

**The synopsis floor carries a stub bound.** 23 of the corpus's 209 scene chunks
are cross-cut stubs (`Tag 1`, a cast list, `Wechselschnitt mit Bild <n>`, `***`) —
measured in #1081, with `SUMMARY_PROSE_MIN_WORDS = 24` sitting in the gap between
the stub maximum (13 alphabetic words) and the shortest real action block (40). A
stub can never carry a TL;DR, so a document's synopsis rate has a ceiling that has
to be read next to it: blank scenes are legitimate only when the apply's own
`CompletenessField::Synopsis` verdict names them. Do not raise the floor to "40/40"
— that would demand a summary the document does not contain.

## The levers: what shipped, and what each one is measured by

The issue's levers are the *answers*; the band above is the *scoreboard*. A lever
is only adopted with a measurement, so each one states the measurement it carries
— including the levers that were deliberately **not** taken.

| lever | state | what measures it |
|---|---|---|
| (2) deterministic post-normalization (cast debris, #1080) | shipped (#1094) | `characters_ungrounded` in the matrix + the per-row `DroppedRow` note |
| (3) bounded repair of a missing required field, for `summary` | shipped (#1091) | the `summary_gaps` / `summaries_retried` pair in the job log, plus the `scenes_without_synopsis` end parameter |
| (3) **generalised past `summary`** — the seam is field-driven | shipped, **measured** | `characters_retried` / `character_gaps` in the worker log and the `characters` uncertainty; offline `script_worker_repairs_the_cast_from_the_same_bounded_re_request` (two calls, two fields); live (corpus gate, `glm-5.3`, `292.pdf`, **job-level** counters — they accumulate over the whole document, not per chunk): **`gaps=12 retried_filled=4`** in both run 49005293064 and run 49012127928. The first counted at the seam, so its 4 were **candidate fills**; the second ran the post-verifier counter and repeated 4, which makes them **confirmed recoveries** — 16 job-level gaps, 4 closed by the call a TL;DR gap already paid for. Read model: `scenes_without_cast` 16 → 14 → **13**, `declared_cast_missing` 1 → 0 against run 48881677841 |
| (1) self-referential cast schema (`character_ref`) | shipped, **measured** | the `outfits_bound_by_ref` column and the `outfits_unlisted_character` remainder — two runs per model on `292.pdf` at their pinned effort (49001211068 / 49002853059): adoption 100 % on both GLM pairs, ~72 % on `deepseek-v4.1-flash`, and `outfits_unlisted_character` equals the ref-less remainder in all six measured passes. See "Lever (1), measured" above |
| (3) a cast-only gap buying its OWN re-request | **rejected** | it would add up to one extra paid call per prose chunk. That is real money with no measurement behind it, so the gate stays `needs_summary`; `characters_retried` vs `character_gaps` is the pair that would reopen the decision |
| (5) catalogue capability + config-save refusal | shipped, **measured** (see "Lever (5), shipped") | the same matrix: `deepseek-v4.1-flash` is out-of-band in BOTH runs, so its pair is refused at config save (`422 ai-config.extraction-model-out-of-band`, naming the model) while the model itself stays in the catalogue |

The lever-(3) number is a **corpus-gate** number, not a matrix number, and that is
deliberate: the probe calls `verify_draft_outfits` directly and never runs the
worker's chunk loop, so the repair seam is invisible to it. The gate runs the whole
pipeline (`PR label run-ai-corpus` → one document, ~$0.04), which is where the
counters and the read-model `scenes_without_cast` live. Its `n = 1` caveat is the
same one every reported metric carries.

Two properties of the generalised seam matter for reading the matrix:

- **A cast gap is repaired at zero added spend, not at zero cost.** The repair
  rides the call a TL;DR gap already bought; the two gaps co-occur because both
  are the same under-answering behaviour. The matrix's
  `scenes_without_characters` column (9–15 of 40 across both runs) is therefore
  partly *this* seam's input and partly what a paid cast-only request would still
  have to buy — `character_gaps` after `characters_retried` separates them, and
  the **corpus run's worker log** is what turns that separation into a number. A
  matrix run cannot: the probe calls the client directly and never executes the
  worker's repair, so it produces neither counter.
- **The pair is read as `gaps` (still open, after repair) plus `retried_filled`
  (supplied by the repair), and both are job-level.** They are two halves of the
  same document run, not a numerator and a denominator: `gaps=12
  retried_filled=4` means 16 gaps and 4 supplied over the whole job — never
  "4 of 12", and never per chunk. `characters_retried` is counted **after** the #1080 verifier, so a
  repaired cast that named nobody is a gap and never both — which also means a
  log from a revision that counted at the seam reports **candidate fills**, and
  only a run of the shipped revision reports confirmed recoveries. Both runs of
  this lever produced `retried_filled=4`, so the distinction cost no number here;
  it is stated because a revision that drops debris WOULD have lost one. And a
  candidate-fill run's number may not be added to a remaining-gap count from a
  different run: the 16 above comes from the post-verifier run's own two halves.
- **No metric in the band moved.** The seam is model-agnostic server work: it
  changes what the server does with an answer, not the prompt, the schema or the
  effort pin. Acceptance criterion 4 ("no metric regresses while another is
  brought in") is therefore satisfied by construction for this lever, and the
  next matrix run is a confirmation, not the evidence.

## Lever (5), shipped: the catalogue refuses what the band already refused

The levers above remove defects. Lever (5) is the honest end of the chain: when a
pair is still outside the band **after** them, the product says so at the cheapest
possible moment — when the configuration is saved, not after an import has spent
its output budget.

**Which pair, and why it is the only one.** `neuralwatt/deepseek-v4.1-flash` is
the one measured pair outside the band, in both post-lever runs:
`outfits_unlisted_character` 6 of 21 (29 %) and 7 of 26 (27 %) against the 15 %
ceiling, and `character_grounding` straddling the 90 % floor (93 / 89). Its own
pre-lever baseline was 7 of 23 (30 %) and 9 of 25 (36 %), so lever (1) moved the
class and did not remove it — this is not a threshold that needs one more run, it
is a model that declines the self-reference, stated by the `outfits_bound_by_ref`
column itself (adoption 15/21 and 19/26 against 100 % on both GLM pairs).

**Three verdicts, not a boolean.**
`ExtractionBandVerdict` (`core::ai::extraction_band`) has `InBand`, `OutOfBand`
and `Unmeasured`, and only the middle one refuses a save. A boolean would have to
collapse "never measured" into one of the two, and both collapses lie: `true`
asserts a capability nobody verified, `false` refuses a model no measurement
faulted. It follows that the same model on another provider
(`opencode-go/deepseek-v4.1-flash`) is **not** refused: the band is measured per
pair, and a second provider's default effort or request shaping is not the first
one's.

**The capability is a hint; the refusal is the measurement.**
`ModelInfo.supports_script_extraction` is `true` only for a pair measured inside
the band, so a picker can show which models a corpus run accepted — while the save
edge (`extraction_model_acceptable`) accepts everything except the measured
out-of-band pair. A client must therefore not filter on the flag: a `false` row may
still be perfectly saveable (unmeasured). That asymmetry is deliberate and it is
the reason the flag is documented on `ModelInfo` itself.

**Only a CHANGED pair is revalidated.** A configuration saved before the
measurement keeps working and stays editable: the aggregate compares the submitted
pair with the stored one and skips the band check when they match (the
`validate_vision_config` rule, issue #1013). Retroactively bricking a stored
configuration would trade one refusal for an unrelated one — the operator could no
longer change prompts, keys or the cost preference without also replacing the
model.

**What the refusal looks like on the wire.** `422`
`ai-config.extraction-model-out-of-band`, with the S1 `model` extension and a
localized `detail` that names the model (ADR-031: the client branches on `code`,
the detail is Fluent-rendered). Nothing is removed from the catalogue, and the
model stays usable for every other slot.

**What would re-open it.** Two new measurement runs per model — never a
renegotiation of the ceiling. A pair moves out of `OutOfBand` the way it moved in:
by a matrix run whose row is inside the band.

## Variance: `n` is part of the statement

The same model produced **32/40 and 31/40** synopses on the same document in two
runs (#1081), and the affected scene numbers moved run to run except `#10`, `#14`,
`#39`. Sampling is not deterministic, so:

- **Every row carries its `run_id` and `measured_at`.** `n` per model is readable
  from the file — never assume it from the table above.
- **A band decision needs `n >= 2` per model**, at the same effort on the same
  document. One row is evidence that a gap exists; two rows are what turned two
  proposed metrics into rejected ones.
- **A metric enters the band only if its run-to-run swing is narrower than the
  gap between models.** That test is what separated `draft_ref_grounding` (stable,
  discriminating) from `scenes_without_characters` (unstable, non-discriminating),
  and it is the test to apply to the next proposed metric.
- **Counts are floors with tolerance, never equalities** — except where the
  statement is structural (a content-bearing row, one day per scene), where a
  single violation is already the defect being measured.

## The sweep's pin: `neuralwatt/glm-5.3` (issue #1090)

This file's first consumer is the nightly corpus gate. Its model is the repository variable
`AI_CORPUS_MODEL`, and since issue #1090 it points at **`glm-5.3`** — chosen by this file's own
decision rule, not by a run log:

1. **Inside the band in both runs** — `glm-5.3` and `glm-5.3-flash` have zero gaps; `deepseek-v4.1-flash`
   (the previous pin) has 4 then 3, in the same metrics both times.
2. **Cheapest of the two** — $0.286–0.287 against $0.294–0.351 per 40-scene document. At the flat
   1.45 in / 4.50 out USD per Mtok the probe charges all three pairs, `cost_micro_usd` is a token
   count, and the flash tier emitted 17 488 then 29 196 output tokens where the flagship emitted
   15 987 then 15 629.
3. **The tie-breaker did not have to fire**, but it points the same way: `glm-5.3` is
   `recommended_model(Neuralwatt)`, so the sweep measures what a new deployment gets.

The effort matches by construction: the gate sends no `reasoning_effort`, and
`default_reasoning_effort(Neuralwatt, "glm-5.3")` is `low` — the condition every row in the matrix
was measured at. Change the pin and you must change this sentence, or the band stops describing the
sweep.

**What the sweep now costs:** the manifest is 209 scene chunks across its five scripts
(40 + 42 + 43 + 42 + 42) plus one schedule, so a full night is ≈ **$1.50** of extraction at the
measured per-chunk cost — against ≈ **$3.10** for the previous `deepseek-v4.1-flash` pin, which also
bought the weaker signal. `AI_EVAL_CORPUS_LIMIT` is the cost lever; the decision slot (`clef-flash`,
one call per chunk) is a second, cheaper line.

That pin is documented next to the variable and in
`.github/instructions/ai-import.instructions.md` §"Which model the nightly sweep runs".

## Re-measuring (and adding a row)

Dispatch `AI Import Model Matrix` (`.github/workflows/ai-import-model-matrix.yml`,
`workflow_dispatch`, no schedule) with the models, document and effort to measure.
It runs the one-chunk A/B first, then one document pass per model, and produces:

1. `ai_model_parity.tsv` — the probe's own rows (artifact, and the file a new matrix
   row is copied from),
2. the same rows as a table in the run summary, followed by the probe's own
   **`band verdict`** line per pass (`model=… effort=… gaps=N — …`, thresholds read
   from `ModelParityBand`, never restated in the workflow), so a report-only run
   still shows an outlier in the summary instead of only in a log,
3. one `reasoning-effort band gap` log line per violated metric, or none.

`enforce_band: true` turns a gap into a red run. The default is `false` on purpose:
the outlier named above has not been brought inside the band yet, and a nightly red
for an already-named gap teaches everyone to ignore it.

Then **copy the new rows into `config/ai_model_parity.tsv`** (never retype a number)
and, if a metric moved outside the band, name both runs — before and after — in the
PR body. A lever without its measurement is not a lever.

## Not the goal

- No cost or latency parity between a flash tier and a flagship.
- No removal of a model from the catalogue (`ModelParityBand` is not a catalogue
  filter, and #1079's AC5 forbids it). A model that still cannot serve this prompt
  family after the levers becomes a **capability** the client reads and a
  config-save refusal naming it (lever 5, shipped — see below) — never a
  `domain.validation` after 40 000 paid output tokens.
- No new harness: this file is produced by the probe that already existed.
