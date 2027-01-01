<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Protocol model — AI worker lease / heartbeat / retry loop / circuit breaker

The stateright model adopted by **ADR-046** (issue #1191) from the spike of
issue #1178. It is an **on-demand tool**:

- it is **not** a workspace member — `exclude = ["spike"]` in
  `backend/Cargo.toml` plus its own `[workspace]` table keep it out of
  `cargo build/test --workspace`;
- it is **not** a PR check and **not** a CI workflow — run it when you change
  the worker protocol or the shared breaker state machine.

The directory name `spike/` is historical (the tool started as the issue #1178
spike). The TLA+/TLC cross-check copy was deleted by ADR-046.

## What is modelled

Two workers, one AI-import job, one `(provider, model)` circuit breaker,
bounded in-attempt retry budget, tick = 60 s.

| model | production source | value |
|---|---|---|
| tick | — | 60 s |
| `LEASE_TICKS` | `AI_IMPORT_LEASE_SECS` (clamp `30..=86400`) | 3 (180 s) |
| heartbeat cadence | `renewal_interval(lease)` = lease / 3 | 1 tick |
| `THRESHOLD` | `AI_IMPORT_BREAKER_FAILURE_THRESHOLD` | 2 |
| `MAX_IN_ATTEMPT_RETRIES` | `AI_IMPORT_MAX_ATTEMPT_RETRIES` | 1 |
| `MAX_JOB_RETRIES` | `AI_IMPORT_MAX_RETRIES` | 2 |
| `CAS_ATTEMPTS` | `PgProviderHealth` CAS loop | 4 |
| `TRIAL_WINDOW_TICKS` | `TRIAL_WINDOW_SECS = 300` | 5 |
| `PROBE_LEASE_TICKS` | `PROBE_LEASE_SECS = 120` | 2 |
| `STABLE_WINDOW_TICKS` | `STABLE_WINDOW_SECS = 600` | 10 |
| clock bound | — | `MAX_NOW = 12` ticks |

The breaker arithmetic is **not** re-implemented: `protocol-model` depends on
`breakdown_core` by path and calls `on_retryable_failure`, `on_success`,
`on_probe_failure`, `on_probe_success` — the shipped transition function. A
change to that state machine (or to `ProviderBreakerState`) therefore breaks
this crate's build: that is the drift rule of ADR-046, not a bug.

The pre-call ownership guard is modelled as production implements it since
issues #1188, #1202 and #1205: the local `LeaseHeartbeat` flag first, then the
owner-fenced, lease-fenced job-row read (`AiImportQueue::claim_is_held`,
`WHERE id = $1 AND status = 'running' AND worker_id = $2 AND lease_expires_at
IS NOT NULL AND lease_expires_at > now()`). `Loop → GuardOk` is the
attempt-boundary read and retains its result in `GuardPassed`; `PaidCallStart`
is the **fused** last read and send — the LLM client awaits the breaker read,
then the claim guard, then sends the HTTP request with no application `await`
in between, so no other modelled actor can interleave. The fusion **abstracts
the delivery of the read result**; it is not atomicity between the database
observation and the HTTP send across replicas (PostgreSQL can evaluate the
query while the lease is live, then the lease expires and another worker
reclaims before the client receives `true`). That residual window is bounded
by the query round-trip latency and falls within the accepted P7 one-chunk
overspend bound. A refused guard abandons the job without a lifecycle write; a
**failed** read is a plain failure (`mark_failed`), never a claim loss.

## Run

```bash
# stateright (prints one counterexample per violated property)
cd backend/spike/protocol-model
cargo run --release                 # DFS, deterministic, single-threaded
cargo run --release -- --bfs        # BFS: shortest counterexample per property
cargo run --release -- --coverage   # exhaust the space, count states
```

## Measured (2027-01-01, release build, 1 thread; post-#1188/#1189/#1190/#1202/#1205)

| run | reachable states | transitions | runtime | verdict |
|---|---|---|---|---|
| DFS | 2,977,669 unique | 9,729,118 | **5 s** (exhaustive) | P7 violated by design; P1/P2/P3/P4/P5/P6/P8/P9 hold over the whole space |
| BFS | same space | same | **5 s** | shortest counterexample: P7, depth 47 |

The preceding model (after #1188/#1189/#1190) exhausted 9,893,404 unique states
in 10 s DFS / 20 s BFS and violated P1, P2 and P7. The historical spike
measurements (issue #1178, before the fixes) are recorded in ADR-046: 13,873,718
unique states / 45,085,807 transitions / 10 s, with P1, P2, P5, P7 and P9
violated.

The P1/P2 "hold" verdicts describe this model's fused abstraction, not a
cross-replica guarantee: the residual read-result delivery window is bounded by
the database query round-trip latency and covered by the accepted P7
one-chunk overspend bound.

## Findings

1. **The pre-call ownership guard read a stale local flag (issue #1188, fixed).**
   `ensure_claim_holds` tested `LeaseHeartbeat::claim_lost()` only. The heartbeat
   task sets it on its *next* renewal tick, so an old owner could start a paid
   call after its lease expired and another worker reclaimed the row. Fixed: the
   guard now reads the job row. The remaining P1/P2 gaps are findings 4 and 6,
   closed by issues #1202 and #1205.
2. **`PgProviderHealth::cas` compared only `(state, consecutive_failures)`
   (issue #1189, fixed).** A decision computed from a stale snapshot
   (`flap_count`, `retry_at`, `closed_at`) still committed. Fixed: the predicate
   fences on every column the decision reads; P5 and P6 hold.
3. **`admits_paid_call()` admitted `half_open` for every caller (issue #1190,
   fixed).** `ProviderGate` carried `trial: bool` but did not consult it, so a
   stale worker's retryable failure escalated `flap_count` as a trial flap.
   Fixed: P9 holds.
4. **The guard read the owner column, not the lease deadline (issue #1202,
   fixed).** `claim_is_held` answered `Ok(true)` while the row still named this
   worker, even after the lease expired (three failed renewals = 900 s at the
   default). The worker then started paid calls on a reclaimable lease until
   another worker claimed the row, and each such call could overlap the new
   owner's call (P7's monitor). Fixed: `claim_is_held` now requires
   `lease_expires_at IS NOT NULL AND lease_expires_at > now()`; P2 holds and the
   avoidable path to P7 is gone.
5. **P7 (at most one paid call in flight) is violated by design, not by a stale
   owner.** A call started while the worker still held a live lease is not
   cancelled when the lease expires and another worker reclaims the row; the new
   owner starts its own call. `ai-import.instructions.md` accepts this: the
   overspend bound is one chunk per worker.
6. **The retained guard result is not a lock (issue #1205, fixed).** The guard
   result was retained, not locked: after three failed renewals the lease
   lapsed, another worker claimed the row, and the old owner started its paid
   call from the retained result. Production had the same window —
   `LlmClient::request_decoded` awaited `admits_billable_request` (a breaker
   read) between the last `claim_is_held` read and the billable request. Fixed:
   the guarded LLM client methods await the claim guard after the per-request
   breaker read and immediately before the HTTP send, with no `await` in
   between; the model fuses that last read with `PaidCallStart` as an
   abstraction of read-result delivery. P1 holds in that abstraction; the
   residual database-query round-trip window is bounded and accepted under P7.
