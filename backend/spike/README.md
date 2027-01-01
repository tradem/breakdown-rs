<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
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
issue #1188: the local `LeaseHeartbeat` flag first, then the owner-fenced
job-row read (`AiImportQueue::claim_is_held`, `WHERE id = $1 AND status =
'running' AND worker_id = $2`). The read and the call start are **separate**
steps, as in production: `GuardOk` retains the read result in `GuardPassed`,
and `PaidCallStart` starts the call without reading the row again — the result
is not a lock. A refused guard abandons the job without a write; a **failed**
read is a plain failure (`mark_failed`), never a claim loss. The read compares
no lease deadline — see findings 4 and 6.

## Run

```bash
# stateright (prints one counterexample per violated property)
cd backend/spike/protocol-model
cargo run --release                 # DFS, deterministic, single-threaded
cargo run --release -- --bfs        # BFS: shortest counterexample per property
cargo run --release -- --coverage   # exhaust the space, count states
```

## Measured (2027-01-01, release build, 1 thread; post-#1188/#1189/#1190)

| run | reachable states | transitions | runtime | verdict |
|---|---|---|---|---|
| DFS | 9,893,404 unique | 32,331,145 | **10 s** (exhaustive) | P1, P2 and P7 violated; P3/P4/P5/P6/P8/P9 hold over the whole space |
| BFS | same space | same | **20 s** | shortest counterexamples: depth 47 |

The historical spike measurements (issue #1178, before the fixes) are recorded
in ADR-046: 13,873,718 unique states / 45,085,807 transitions / 10 s, with P1,
P2, P5, P7 and P9 violated.

## Findings

1. **The pre-call ownership guard read a stale local flag (issue #1188, fixed).**
   `ensure_claim_holds` tested `LeaseHeartbeat::claim_lost()` only. The heartbeat
   task sets it on its *next* renewal tick, so an old owner could start a paid
   call after its lease expired and another worker reclaimed the row. Fixed: the
   guard now reads the job row. P1 still has a counterexample — see finding 6.
2. **`PgProviderHealth::cas` compared only `(state, consecutive_failures)`
   (issue #1189, fixed).** A decision computed from a stale snapshot
   (`flap_count`, `retry_at`, `closed_at`) still committed. Fixed: the predicate
   fences on every column the decision reads; P5 and P6 hold.
3. **`admits_paid_call()` admitted `half_open` for every caller (issue #1190,
   fixed).** `ProviderGate` carried `trial: bool` but did not consult it, so a
   stale worker's retryable failure escalated `flap_count` as a trial flap.
   Fixed: P9 holds.
4. **P2 is still reachable: the guard reads the owner column, not the lease
   deadline.** `claim_is_held` answers `Ok(true)` while the row still names this
   worker, even after the lease expired (three failed renewals = 900 s at the
   default). The worker then starts paid calls on a reclaimable lease until
   another worker claims the row, and each such call can overlap the new owner's
   call (P7's monitor). The exposure is one paid call per loop iteration for the
   window between lease expiry and the next claim. A lease-deadline comparison
   in the guard (or a local deadline check) would close it.
5. **P7 (at most one paid call in flight) is violated by design, not by a stale
   owner.** A call started while the worker still held a live lease is not
   cancelled when the lease expires and another worker reclaims the row; the new
   owner starts its own call. `ai-import.instructions.md` accepts this: the
   overspend bound is one chunk per worker.
6. **P1 is reachable again once the guard read is separated from the call start
   (issue #1205, open).** The guard result is retained, not locked: after three
   failed renewals the lease lapses, another worker claims the row, and the old
   owner starts its paid call from the retained result. Production has the same
   window — `LlmClient::request_decoded` awaits `admits_billable_request` (a
   breaker read) between the last `claim_is_held` read and the billable request.
