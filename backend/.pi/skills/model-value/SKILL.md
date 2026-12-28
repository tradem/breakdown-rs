---
name: model-value
description: Answer "which model is the best value this billing period?" for the opencode-go and neuralwatt providers — run `task dev:model-value` for the mechanical price ranking, then close the blind spots the catalog cannot see (capability, remaining quota, free-tier eligibility, tier cliffs, output ceilings, repo-measured graph discipline). Use before choosing a provider/model for planning, architecture (openspec-explore) or deep research work, and whenever a new month starts or new models appear.
license: AGPL-3.0
compatibility: Requires `python3` and a pi model catalog at `~/.pi/agent/models-store.json` (`pi update --models` refreshes it). Read-only, no network.
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->

`task dev:model-value` is the mechanical half of the answer: it reads the local
pi model catalog and ranks models by the cost of one reference session. This
skill is the judgement half — the questions the catalog price cannot answer, and
the order to ask them in.

Never answer "best Preis-Leistung" from the price table alone. Price is the
denominator; the skill supplies the numerator.

---

## Step 1 — refresh and rank

```bash
pi update --models                 # refresh ~/.pi/agent/models-store.json
task dev:model-value               # opencode-go + neuralwatt, top 12 each
task dev:model-value -- --top 0    # all rows for the default providers
task dev:model-value -- --all-providers --top 0   # every provider in the catalog
task dev:model-value -- --json     # machine-readable rows
```

Options worth knowing: `--provider neuralwatt`, `--all-providers`,
`--session 300000:20000` (a big `openspec-explore` read), `--cached-fraction 1`
(pure cache case), `--include-classifiers`, `--max-age-days`, `--store PATH`.

Neither `--top 0` nor `--all-providers` changes the other axis: `--top 0` lifts
only the per-provider row cap, so it lists all rows for the *selected* providers
(default `opencode-go`, `neuralwatt`). Classifier rows stay excluded in every
mode unless `--include-classifiers` is passed — and even then they are only
listed, never a recommendation.

The footer of the command repeats what it does **not** model. Everything below
is that list, turned into a procedure.

## Step 2 — close the blind spots

| Blind spot | Why the catalog is silent | How to close it |
|---|---|---|
| **Capability / reasoning quality** | No score field exists; a cheaper model is not a better buy, it is a cheaper model | Reason from known tiers (frontier-class vs workhorse vs small), from the user's own session history, and from the role the model is being bought for. Say out loud that this part is judgement, not measurement |
| **Remaining quota / budget** | pi sees the price list, never the account | neuralwatt: `/neuralwatt:quota` — Subscription tab shows energy quota + billing period, Credits tab the balance, Usage tab the month. opencode-go: no local quota surface — check the provider dashboard. Under a flat-rate plan the list price is the *proxy* for how fast a model eats the allowance, not an invoice |
| **Free-tier eligibility** | A `$0` row means "priced at zero", not "claimable by you" | Models with `contributor` in the id are contributor tiers; treat them as conditional. Also check the separate `opencode` provider block (`--provider opencode`) — its `*-free` rows are the no-cost tier and are not metered against the plan |
| **Tier cliffs** | `cost.tiers[].inputTokensAbove` only bites above a threshold the default reference session may not reach | Rerun with the real prompt size. `--session 300000:20000` makes `[tier]` rows visible. A model that doubles in price mid-conversation is not the cheap pick it looks like |
| **Cache-read economics** | The blended number hides the multi-turn case | Long planning loops re-read the prompt every turn: run `--cached-fraction 1`. A model whose cache-read is 1/50 of its input price (deepseek-v4.1-flash, hy4-flash, mimo-*) wins on long sessions even when its input price loses |
| **Output-token ceiling** | `maxTokens` is a separate column, easy to read past | Research and analysis dumps get truncated at 16k–65k. If the role is "analyse the whole module", filter for the 128k+ rows; a model that truncates forces a second round and costs more than it saved |
| **Modalities** | `text`-only is a footnote and then a surprise | Flutter UI work, screenshots, diagrams, OCR: `text+image` only. Text-only models are fine for planning over code that someone else read |
| **Classifier rows** | Priced at input-only with zero output cost, so they sort to the top | The command excludes `type == "classifier"` by default. Never recommend one as a chat model, even when `--include-classifiers` shows it first |
| **Flex / spot capacity** | neuralwatt `-flex` rows are 25–35% cheaper with no field saying why | Flex is slower. In an interactive planning loop that trade can cost more time than it saves; recommend flex for batch/worker roles, the non-flex twin for interactive architecture work |
| **Repo-measured behaviour** | The catalog knows nothing about this repository | `AGENTS.md` §2 records the measured graph-tool discipline: `deepseek-v4.1-flash` reached for the graph in 0.28% of its tool calls, `glm-5.3-flash` 0.58%, `gpt-5.6-luna` 2.4%, `kimi-k2.7-code` 15.4%. For discovery-heavy architecture work a cheaper model that text-greps instead of using the graph costs more tokens than the price difference |
| **Snapshot freshness** | The ranking is only as current as `checkedAt` | The command warns on stderr past 10 days. Run `pi update --models` first; a new month's models are simply absent until you do |

## Step 3 — map roles, not a single winner

"Best value" is per role. Answer in roles:

- **Planning / architecture (`openspec-explore`)** — a reasoning-heavy model that
  survives a long, cache-heavy conversation. Prefer strong reasoning over a low
  input price, check the tier cliff at the prompt size the session will actually
  reach, and prefer the interactive (non-flex) twin when the user is waiting.
- **Deep research** — big context window, high output ceiling, low cache-read.
  Context and `maxTokens`, not the price column, are the gating columns here.
- **Worker / sub-agent / bulk edits** — the cheapest paid rows, or a `$0` model
  when the task is genuinely uncritical. This is where the price ranking is the
  whole answer.
- **Discovery-heavy sweeps in this repo** — weight graph discipline from the
  table above over list price.

Give two to three named picks per role with the reference-session cost beside
them, and say which rows you would *not* buy and why (tier cliff, 16k output
ceiling, text-only, contributor-tier uncertainty).

## Step 4 — say the assumption out loud

Billing period vs. credit balance changes the meaning of the ranking: a
flat-rate allowance makes the list price a consumption rate, a prepaid balance
makes it an invoice. State which one you assumed, and name the snapshot date
(`checkedAt`) the numbers came from so next month's answer is comparable.

## Guardrails

- The command is read-only. It never opens `~/.pi/agent/auth.json` and must
  never be extended to print keys — if you need credential state, ask the user.
- `~/.pi/agent/models-store.json` is machine-local: never commit prices,
  recommendations or the catalog into the repo, and never cite the ranking as a
  project fact in `docs/` or `openspec/`.
- Do not recommend a model by price alone when the role is architecture or
  research; do not recommend one by reputation alone when the user asked for
  value. The two halves together are the answer.
- If a provider block or the catalog is missing, or a model carries no usable
  `cost.input`/`cost.output`, the command exits 2 — that is a missing
  `pi update --models`, a wrong `--store`, or a hand-edited catalog, never an
  empty catalog. A usage error (bad `--session`, unknown flag) exits 64 before
  the catalog is read.
