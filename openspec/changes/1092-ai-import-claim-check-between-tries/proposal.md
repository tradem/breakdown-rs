<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — a retry after a lost claim starts no paid request (issue #1092)

Intervention on the AI import's **in-attempt retry seam** (`crates/infra/src/ai/workers.rs`,
`retry_bounded` and its four call sites). No new dependency, no schema change, no wire change
(`openapi.yaml` untouched), no new problem code.

Tracking issue: **ASD-ST100** (AI import cost containment). Found in the review of #1081 (PR #1091,
round 5); it is **not** a summary-repair defect — the repair only showed it, because the repair is
one of the three callers.

## Problem (from the issue, verified against the code)

`retry_bounded` checks the provider **breaker** (`gate.admits()`) at the top of every iteration and
again before the backoff sleep. It never checks the **job claim**. Those are two different facts
from two different tables: the breaker answers "is this `(provider, model)` pair allowed to be
called at all", the claim answers "may *this worker* still spend on *this job*".

The window the loop opens by itself is therefore unguarded:

1. the first paid call of a chunk fails transiently (503, timeout);
2. `ATTEMPT_BACKOFF` sleeps — up to `MAX_IN_ATTEMPT_HINT_SECS` when the provider sent a
   `Retry-After`/`X-RateLimit-Reset` hint (#926);
3. during that wait the claim lease (default `AI_IMPORT_LEASE_SECS = 900`) expires — the renewal
   task cannot reach the database, while the capacity permit (same default) survives, so the
   process keeps its slot but not its job;
4. another worker reclaims the `running` row;
5. the wait ends, `gate.admits()` still agrees (different table, still closed), the retry is sent;
6. the provider is paid; the ledger fence `ensure_claim_owned` then refuses the write — one request
   per remaining retry instead of the D-A5 one-request-in-flight bound, and the usage of that call
   is not recorded.

## Proposed change

- **One optional hook on the seam.** `retry_bounded` gains a fifth parameter
  `claim: ClaimHook<'_>` = `Option<&(dyn Fn() -> Result<(), DomainError> + Sync)>`. `None` is the
  no-lease (in-memory/test) configuration, never "the claim is held". A closure rather than a state
  object because the guard is a *question about now* (a test can answer it from an `AtomicBool`
  without a clock) and because the production answer — `ensure_claim_holds(&heartbeat, id, worker)`
  — already reads the live heartbeat flag. `Sync` keeps the future `Send` for the worker spawn.
- **Three checkpoints, the breaker's own two plus the last free one.** Top of every iteration (first
  attempt included), again before each backoff sleep, and — added after CodeRabbit review PR #1103 —
  once more after `gate.admits()` returns and immediately before `op()`. Asking only before the
  sleep would leave the same hole the breaker had before #871; asking only before the awaited
  breaker read leaves a narrower one, because that read is a PostgreSQL round trip during which the
  heartbeat can flag the claim as lost, and the client's own pre-flight check inspects provider
  health rather than job ownership.
- **The hook answers, the loop classifies.** A claim refusal ends the loop with
  `CallFailure { claim_lost: true }` carrying the claim's own `DomainError::Conflict` — no provider
  code, no provider narrative (`evidence: None`), no usage promise (the ledger fence would reject
  the write anyway; a re-drive re-pays and re-counts, which is honest).
- **Three callers, one seam.** `retry_chat` (primary chunk extraction **and** the #1081 summary
  repair), `retry_schedule` (flat schedule extraction) and `retry_schedule_page` (page-streaming
  schedule, #960) each take the hook and pass it through; each production call site wires it to
  `ensure_claim_holds(&heartbeat, job.id, worker_id)`.
- **The call sites abandon, they do not hold and they do not fail.** All four failure arms branch on
  `failure.claim_lost` and `return Err(failure.error)` before any `record_attempt_usage`, `hold_job`
  or `fail` write: `mark_failed` would charge the NEW owner's attempt a retry for a job this worker
  never lost, a hold would park a row it no longer owns, and both are fence-rejected anyway. The
  `Conflict` reaches the worker loop's edge, which by #222 leaves such a job to its new owner.
- **Measured by count, never by time** (AGENTS.md §4). `a_reclaimed_job_starts_no_second_paid_call`:
  the fake queue's claim is handed over while the first paid request is in flight, three retries are
  on offer, the client sees **exactly one** call, and the failure is `domain.conflict` with
  `claim_lost` set and no evidence. `an_already_lost_claim_costs_zero_paid_calls`: the guard is also
  asked at the top, so an already-lost claim costs **zero** calls.
  `a_claim_lost_after_the_breaker_read_costs_zero_paid_calls`: the hook answers once and is gone for
  the ask that follows the awaited breaker read — **zero** calls, and the hook was asked exactly
  twice (the third checkpoint, pinned by order rather than by a timer).

## Why not a new problem code

`claim_lost_error` already exists (#970 round 14) and answers `DomainError::conflict`, i.e.
`domain.conflict` (409). The acceptance criterion asks for "a claim problem code **or** a conflict
problem code"; adding a registry entry would make a claim loss look like a client-facing verdict when
it is one worker telling itself to stop. `domain.conflict` is also what the fence itself answers, so
the surface stays consistent.

## Scope and non-goals

- **In scope:** the retry seam, its four call sites, and the two call-count tests.
- **Out of scope:** the pre-request guards that already exist and stay (`ensure_claim_holds` before
  each chunk, each schedule page and each zoning page, plus the pre-write re-checks); the claim
  lease/renewal mechanics (`AI_IMPORT_LEASE_SECS`, `LeaseHeartbeat`); the ledger fence
  (`ensure_claim_owned`), which stays the authoritative write guard — this change makes the *spend*
  stop before the request instead of after it.

## Discovery evidence

- Index: project `breakdown-rs`; `scripts/check-graph-freshness.sh` → FRESH (index at `7d04682` =
  HEAD before the change).
- Graph (meaning): `search_graph` with
  `.*retry_bounded.*|.*ensure_claim_holds.*|.*claim_lost_error.*` filtered to
  `backend/crates/infra/src/ai/**` → `workers.rs:retry_bounded` (in 19 / out 24),
  `workers.rs:ensure_claim_holds` (in 2 / out 5), `workers.rs:claim_lost_error` (in 3 / out 4), plus
  the two `worker_mutation_tests` cases that already pin the guard's verdict.
- Graph (callers): `trace_path(function_name="retry_bounded", direction="inbound", depth=2)` → 26
  callers, exactly `retry_chat` / `retry_schedule` / `retry_schedule_page` in production and 23 test
  functions in `provider_gate_tests` — i.e. the three real callers the issue names, and nothing else
  in the workspace calls the seam.
- Text (occurrence): `grep -n -F "retry_bounded"` / `"ensure_claim_holds"` / `"&mut billed"` across
  `crates/` to enumerate the mechanical test call sites that need the new `None` argument (17
  `retry_bounded` + 1 `retry_chat` in `provider_gate_tests.rs`).
- Coverage: `check_index_coverage(paths=[workers.rs, provider_gate_tests.rs, heartbeat.rs,
  worker_loop.rs])` → `no_recorded_issue` for all four; `workers.rs` / `provider_gate_tests.rs` are
  flagged `metadata_changed` (this change edits them), so both were read in source rather than
  trusted to the graph.
- Not the graph (and why): `rg`/`grep` for the literal argument lists (a text question about a
  call's shape, not a symbol question — the graph reports edges, not argument lists), and
  `worker_loop.rs::finalize_job_result`'s `Conflict` classification read directly, because "what
  happens to a `Conflict` returned from `process()`" is a control-flow question the edge set does
  not answer.

## Acceptance criteria (from the issue)

- [x] A retry after a lost claim starts no paid request — asserted as a call count of the fake
      client (`a_reclaimed_job_starts_no_second_paid_call`).
- [x] The failure carries `domain.conflict`, never `ai-import.llm-provider-*`.
- [x] The primary extraction, the schedule path and the summary repair use one hook on one seam.
- [x] The `retry_bounded`, breaker-hold and #926 hint tests stay green.

## Version bumps

| Crate | Previous | New | Bump type | Reason |
|---|---|---|---|---|
| `infra` | 0.98.4 | 0.98.5 | PATCH | Behaviour fix in the private retry seam; no public API change |
| `api` | 0.76.5 | 0.76.5 | none | No API code change; only re-pins `infra` |
| `core` | 0.89.0 | 0.89.0 | none | No domain change |
