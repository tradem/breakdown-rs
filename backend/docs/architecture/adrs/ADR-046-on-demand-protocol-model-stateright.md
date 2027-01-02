<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# ADR-046: On-Demand Protocol Model of the AI Import Worker Protocol with stateright

**Status**: Accepted
**Date**: 2027-01-01
**Author**: Tobias Rademacher (@tradem); deepseek-v4.1-flash (opencode-go)
**Related**: ADR-045 (selective Kani verification, deferred), ADR-030 (AI import bounded context), ADR-017 (architecture testing), ADR-044 (PostgreSQL event store), issues #1178, #1188, #1189, #1190, #1191, #1202, #1205
**Source change**: tracked in GitHub issue #1191 (the model came from the spike in issue #1178)
**Writing standard**: ASD-STE100 Issue 9, Simplified Technical English

---

## Context

### 1. Decision Goal

Issue #1178 asked one question: can a small protocol model find interleaving
defects in `breakdown-rs` that unit tests, property tests and integration tests
cannot list?

An interleaving defect is not a wrong function. It is a wrong **sequence** of
correct actions from two or more actors that share state. Example: two worker
replicas read and write the same job row and the same `(provider, model)`
circuit-breaker row in an order that no single-threaded test produces.

The spike had a Go / No-Go gate (issue #1178). A permanent protocol model is
allowed only if all three conditions hold:

1. The model runs in less than 60 s locally with deterministic results.
2. The model finds at least one real interleaving gap, or it checks a
   non-trivial invariant that the existing tests cannot list.
3. The maintenance cost stays small: one small standalone model, no effect on
   normal Cargo builds.

### 2. The Risk Area

The AI import workers share four mechanisms (ADR-030, issue #942):

- **job lease** — one `ai_import.ai_import_job` row holds `worker_id` and
  `lease_expires_at`; a worker renews the lease through `mark_running` at one
  third of the lease window (`LeaseHeartbeat`);
- **reclaim** — `claim_next` can take a `running` job again when its lease is
  expired;
- **retry loop** — `retry_bounded` retries a transient provider failure a
  bounded number of times, and asks the ownership guard and the breaker between
  the tries;
- **shared circuit breaker** — one `ai_import.provider_health` row per
  `(provider, model)` pair, with a compare-and-set write (`PgProviderHealth::cas`)
  and a single `half_open` trial token.

The existing controls cannot list these schedules. Sequential tools (Kani,
`proptest`) examine one function with one input. PostgreSQL integration tests
examine one committed order of statements (issue #1180 added deterministic
multi-worker regression tests for the three defects found here, but the tests
name the schedules that the model found; they do not enumerate schedules).

### 3. Spike Result

The spike (issue #1178) built the same model two times: in TLA+ and in
`stateright` 0.31. The model has two workers, one job, one breaker and the
in-attempt retry budget. It found three defects.

| Defect | Property that failed | Fixed by |
|---|---|---|
| The pre-call ownership guard read the local `LeaseHeartbeat::claim_lost()` flag, not the job row. The heartbeat task sets that flag on its next renewal tick, so an old owner could start a paid call after a new owner had claimed the job. | P1, P2, P7 | issue #1188 (PR #1201) |
| `PgProviderHealth::cas` compared `state` and `consecutive_failures` only. A decision computed from a stale `flap_count`, `retry_at` and `closed_at` could still commit. | P5 | issue #1189 (PR #1193) |
| `ProviderGate` carried a `trial: bool` field, but `admits_paid_call()` admitted `half_open` for every caller. A non-holder's retryable failure then counted as a trial flap. | P9 | issue #1190 (PR #1192) |

The other properties held over the complete reachable state space (P3, P4, P6,
P8).

The review of PR #1203 found that three of those results did not prove what
they claimed, and that the model collapsed two production steps into one. The
model now:

- separates the owner-fenced row read (`GuardOk` → `GuardPassed`) from the paid
  call start, as production does — the retained guard result is not a lock;
- reads the **enabled action set** for P8, so a disabled `BeginProbe` fails P8;
- records P3 from the pre-state owner against the worker that changed the job
  row, so a removed write fence fails P3;
- records P4 from the pre/post breaker row of a worker whose last outcome was
  `Out::Permanent`, so routing that outcome through the breaker CAS fails P4;
- fences `closed_at` in the CAS only for the `closed → open` decision, as
  `fences_closed_at` in `PgProviderHealth::cas` does.

Measured runs (release build, one thread, 2026-12-27 to 2027-01-01):

| Model state | Reachable states | Transitions | Runtime | Verdict |
|---|---|---|---|---|
| Spike, before the fixes | 13,873,718 unique | 45,085,807 | 10.0 s | P1, P2, P5, P7, P9 violated; P3, P4, P6, P8 hold |
| After the #1190 trial-token gate model | 10,283,444 unique | 33,369,293 | 15.0 s | P9 holds |
| After the #1189 CAS predicate model | 9,508,220 unique | 31,162,465 | 10.0 s | P5 holds; P6 still holds |
| After the #1188 job-row guard model (before the review round) | 5,467,540 unique | 18,053,994 | 5 s DFS, 10 s BFS | P2 and P7 violated; P1, P3, P4, P5, P6, P8, P9 hold |
| After the review-round model | 9,893,404 unique | 32,331,145 | 10 s DFS, 20 s BFS | P1, P2 and P7 violated; P3, P4, P5, P6, P8, P9 hold |
| **After the #1202/#1205 pre-send guard model** (this ADR) | **2,977,669 unique** | **9,729,118** | **5 s DFS, 5 s BFS** | **P7 violated by design; P1, P2, P3, P4, P5, P6, P8, P9 hold** |

The TLA+/TLC cross-check copy reached 198,770 distinct states in 322 s with
`-workers 4` (about 620 states/s), stopped before the end of the state space,
and showed the same P1, P2 and P7 counterexamples. The stateright model
exhausted its whole space in 10 s (about 1.4 million states/s).

The model after the #1188 guard update shows one further gap, recorded as issue
#1202: `claim_is_held` compares the owner column and `status = 'running'`, but
it does not compare `lease_expires_at`. Therefore property P2 still has a
counterexample: a worker whose lease expired (three failed renewals, 900 s at
the default) but whose row still names it starts paid calls until another
worker claims the row.

The separated guard read showed a second gap, recorded as issue #1205: the
guard result is retained, but it is not a lock. A worker whose last row read
answered "held" could start its paid call after three failed renewals let the
lease lapse and another worker claimed the row. Production had the same window:
after the last `claim_is_held` read, `LlmClient::request_decoded` awaited
`admits_billable_request` (a breaker read) before the billable request. P1
therefore had a counterexample: 47 steps in the BFS run.

Issues #1202 and #1205 close both gaps. `claim_is_held` now also compares
`lease_expires_at > now()`, and the clients await the ownership guard after the
per-request breaker read and immediately before the HTTP request (no `await` in
between; `LlmClient::chat_constrained_guarded` and its siblings). The model
fuses that last read with `PaidCallStart` and re-run shows P1 and P2 hold **in
that abstraction**. The fused step abstracts the **delivery of the read result**
into the send; it is not atomicity between the database observation and the HTTP
send across replicas. PostgreSQL can evaluate `claim_is_held` while the lease is
live, then the lease can expire and another worker can reclaim the row before
the client receives `true`. This residual window is bounded by the database
query round-trip latency and falls within the accepted P7 one-chunk overspend
bound; the P1/P2 verdicts are not a cross-replica guarantee that no paid call
can start after a reclaim. P7 remains violated by design (the accepted
two-in-flight overspend bound).

### 4. What the Model Does Not Cover

The model is a bounded abstraction. These items are out of its scope:

- the projector interleaving (issue #1178 §6, optional) — not modelled;
- a second job of the same `(provider, model)` pair — the one-job bound cannot
  reach the `flap_count`-reset variant of the breaker;
- a failed breaker **read** — `provider_admits` fails open on purpose
  (`map_or(true, ..)`), so the model does not model that path;
- `retry_after` hints — the model always uses `None` (they only lengthen
  `retry_at`);
- the duration of a paid call — a call is an atomic start/return pair, so only
  the fact that time can pass (and the lease can expire) while it is in flight
  matters;
- the **read-result delivery window** between PostgreSQL evaluating
  `claim_is_held` (a non-locking `SELECT`) and the client receiving its answer.
  The fused `PaidCallStart` abstracts that delivery as one step; the window is
  bounded by the query round-trip latency and covered by the accepted P7
  one-chunk overspend bound.

## Decision

### 1. Adopt One Standalone stateright Model as an On-Demand Tool

The model lives at `backend/spike/protocol-model`. The name `spike/` is
historical. `backend/Cargo.toml` has `exclude = ["spike"]`, and the crate has
its own `[workspace]` table. Therefore it is not a member of the backend
workspace.

### 2. Scope: 2 Workers, 1 Job, 1 Breaker, the Retry Budget

The model has two worker replicas, one AI import job, one `(provider, model)`
breaker row, the in-attempt retry budget and the job retry budget. One tick is
60 s. The model checks these nine safety properties over the complete reachable
state space:

| Property | Statement |
|---|---|
| P1 | No paid call starts after this worker lost ownership of the job row. |
| P2 | No paid call starts on an expired (reclaimable) lease. |
| P3 | No stale owner overwrites state (all lifecycle writes are owner-fenced). |
| P4 | A permanent provider failure never opens the breaker. |
| P5 | No breaker decision that was computed from a stale row commits. |
| P6 | `flap_count` changes only in the way the pure state machine permits. |
| P7 | At most one paid call is in flight at a time. |
| P8 | The breaker is never wedged (a held job always has a way forward). |
| P9 | `half_open` admits the trial holder only. |

### 3. Parameter Table

Each model parameter is derived from a production constant:

| Model parameter | Production source | Value |
|---|---|---|
| tick | — | 60 s |
| lease | `AI_IMPORT_LEASE_SECS` (clamp `30..=86400`) | 3 ticks = 180 s |
| heartbeat cadence | `renewal_interval(lease)` = lease / 3 | 1 tick |
| failure threshold | `AI_IMPORT_BREAKER_FAILURE_THRESHOLD` (1..=10) | 2 |
| in-attempt retry budget | `AI_IMPORT_MAX_ATTEMPT_RETRIES` (0..=10) | 1 |
| job retry budget | `AI_IMPORT_MAX_RETRIES` | 2 |
| CAS attempts | `PgProviderHealth::CAS_ATTEMPTS` | 4 |
| trial window | `TRIAL_WINDOW_SECS = 300` | 5 ticks |
| probe lease | `PROBE_LEASE_SECS = 120` | 2 ticks |
| stable window | `STABLE_WINDOW_SECS = 600` | 10 ticks |
| clock bound | — | `MAX_NOW = 12` ticks |

The lease value 180 s is a legal non-default value, not the 900 s default. It
keeps the tick arithmetic exact and keeps the state space small.

### 4. Run Command

```bash
# stateright: prints one counterexample per violated property
cd backend/spike/protocol-model
cargo run --release                 # DFS, deterministic, single-threaded
cargo run --release -- --bfs        # BFS: shortest counterexample per property
cargo run --release -- --coverage   # exhaust the space, count states
```

The tool has these exact dependencies and no network access: `stateright 0.31`,
`jiff 1`, and `breakdown_core` by path. Commit `Cargo.lock`.

### 5. Drift Rule

The model does not copy the breaker arithmetic. It depends on `breakdown_core`
by path and calls the shipped pure functions:

- `on_retryable_failure`
- `on_success`
- `on_probe_failure`
- `on_probe_success`
- `ProviderBreakerState`

Therefore a change to the breaker state machine or its types **breaks the
model build**. That is the intended signal: the same PR updates the model (or
records why the change does not touch the modelled transition function). Do not
add a second copy of the arithmetic to the model.

The other production facts the model mirrors are not compile-checked: the SQL
fence columns of `mark_running`, `ensure_claim_owned`, `claim_is_held` (the
owner column and, since issue #1202, the `lease_expires_at > now()` deadline)
and `PgProviderHealth::cas` (including `fences_closed_at`, which fences
`closed_at` only for the `closed → open` decision), the lease arithmetic, and
the order of the guard and breaker checks in `retry_bounded` plus the client's
last pre-send guard (issue #1205). When the worker protocol changes, compare
the model comments with the code.

### 6. Boundary: On-Demand Tool Only

- **No required PR check.** A pull request does not fail when the model shows a
  counterexample.
- **No CI workflow.** No workflow builds, caches or runs the model.
- **`cargo build --workspace` must not compile the model.** `exclude = ["spike"]`
  in `backend/Cargo.toml` and the crate's own `[workspace]` table guarantee
  this. `cargo test --workspace` must not run it.
- **Use:** run the model when a change touches the worker lease, the heartbeat,
  the retry loop, the provider breaker or their SQL fences. Also run it after a
  defect in this area is found, to test if a schedule can still reach it.

### 7. Delete the TLA+/TLC Cross-Check Copy

The TLA+ copy (`backend/spike/tla/Spike1178.tla` and `.cfg`) is **deleted**. It
was a spike artefact on the branch `spike/1178-protocol-model` only; it never
lands in `backend/spike/`.

Reasons:

1. TLC examined 198,770 states in 322 s and did not finish the space. The
   stateright model examines the same space in 10 s.
2. TLA+ is a second copy of the state machine in a second language. It is not
   compile-checked against `breakdown_core`, so the drift rule of §5 cannot
   protect it.
3. It needs a Java runtime and a manual `tla2tools.jar` download. Local
   reproduction is not simple.

The measurements of the TLA+ run stay recorded in this ADR (§3).

### 8. Status of the Properties After This ADR

The model is updated to the code that issues #1188, #1202 and #1205 shipped:
the guard reads the job row and compares its lease deadline, and the client
awaits the guard after its per-request breaker read and immediately before the
HTTP request, with no `await` in between. The result of the exhaustive run:

- **Hold in the model's fused abstraction:** P1, P2, P3, P4, P5, P6, P8, P9.
  P1 and P2 hold because `PaidCallStart` abstracts the delivery of the last
  guard read's result; the residual database-query round-trip window (a result
  delivered after expiry or a reclaim) is outside the model and bounded by the
  accepted P7 overspend bound.
- **P7 has a counterexample (by design):** a call that started on a live lease
  is not cancelled when the lease expires and another worker reclaims the row;
  the accepted overspend bound is one chunk per worker
  (`ai-import.instructions.md`). Issue #1202 removed the second, avoidable path
  to P7 (a call that started on an already-expired lease).

A future change to the lease, heartbeat, guard or breaker checks must run the
model again, and must keep P1 and P2 passing.

## Consequences

### Positive

- The three concurrent defects that no test could list were found in 10 s, and
  the model verifies that the #1188, #1189 and #1190 fixes close them: the stale
  local guard flag is gone, the CAS fences every column the decision reads
  (P5) and `half_open` admits the trial holder only (P9). Issues #1202 and
  #1205 close the remaining P1 and P2 windows within the model's fused
  abstraction: the row read compares the lease deadline, and the client awaits
  that read immediately before the billable request. The residual query
  round-trip delivery window stays bounded by the accepted P7 overspend bound.
- The model has no effect on normal builds, CI time or the workspace
  dependency graph.
- The model is deterministic: one thread, one fixed parameter set, no clock.
- A breaker state-machine change cannot drift from the model without a build
  error in the model crate.

### Negative

- The model is a second description of the worker protocol. It is not
  compile-checked except for the breaker functions; a SQL fence or the lease
  arithmetic can drift silently until a person runs the model.
- A run uses about 3 million unique states and several GB of memory at
  `MAX_NOW = 12`. A larger clock bound is not practical on a developer machine.
- One property (P7) is violated by design (the accepted overspend bound), so a
  default run is not "green". Read the property list, not only the exit.
- The property set covers one job and one breaker row only. A multi-job
  interleaving needs a model change.

## Alternatives Considered

1. **TLA+ / TLC** — rejected. TLC reached about 620 states/s (198,770 states in
   322 s) and did not finish the space. TLA+ also needs a second copy of the
   state machine in a second language, a Java runtime and a manual tool
   download. It runs no slower than the model for the same counterexamples, but
   it cannot exhaust the space, and it has no compile-time drift check.
2. **Kani** — rejected in ADR-045. Kani is a sequential bounded model checker
   for pure functions. It cannot enumerate multi-actor schedules, which is the
   defect class that matters here.
3. **No model** — rejected. Issues #1188, #1189 and #1190 were invisible to the
   unit tests, the property tests and the PostgreSQL integration tests: the
   tests examine one committed order, not all interleavings. Two of the three
   defects needed a schedule with two workers.
4. **A workspace crate with a CI check** — rejected. The run takes 5 to 15 s and
   a lot of memory, the model is changed rarely, and a red property can be an
   accepted bound (P7) or an open defect (P2). A required check would block
   unrelated pull requests for a change in a different subsystem.

## Notes

### Issue Links

- Issue #1178 — the spike that built the model (TLA+ and stateright).
- Issue #1188 — the pre-call guard read a stale local flag, not the job row
  (P1, P2, P7). Fixed: the guard now reads the job row, so that path cannot
  start a paid call. The remaining P1 window — the retained read is not a lock —
  is issue #1205.
- Issue #1189 — the breaker CAS did not compare `flap_count`, `retry_at` and
  `closed_at` (P5). Fixed.
- Issue #1190 — `half_open` admitted callers without the trial token (P9).
  Fixed.
- Issue #1191 — this ADR and the landing of the model in the repository.
- Issue #1202 — the guard did not compare `lease_expires_at` (P2, P7). Fixed:
  `claim_is_held` now fences on the lease deadline (database clock); P2 holds.
- Issue #1205 — the guard result was not a lock: a paid call could start after
  another worker claimed the job (P1). Fixed: the guarded LLM clients await the
  claim guard after their per-request breaker read and immediately before the
  HTTP send; P1 holds in the model's fused abstraction (the residual query
  round-trip delivery window is bounded by the accepted P7 overspend bound).

### Model History

| Commit | Content |
|---|---|
| `ce60b2c5` (spike branch) | First model: parameter table, P1–P9, the three defects |
| `229b5c23` (spike branch) | Models the #1190 trial-token gate; P9 holds |
| `0d8f31e1` (spike branch) | Models the #1189 CAS predicate; P5 holds |
| issue #1191 | Models the #1188 job-row guard; P1 holds; TLA+ copy deleted; model in the repository |
| issue #1191, review round | Guard read separated from the call start; P3/P4/P8 monitors and the conditional `closed_at` fence made real; P1 now has a counterexample (issue #1205) |
| issues #1202, #1205 | Lease deadline in `claim_is_held`; model fuses the client's last guard read with `PaidCallStart` as an abstraction of read-result delivery; P1 and P2 hold in that abstraction (residual query round-trip window bounded by P7), P7 remains by design |

### Local Project Sources

- `backend/crates/infra/src/ai/workers/retry.rs` (`ensure_claim_holds`,
  `CallFailure`, `retry_bounded`)
- `backend/crates/infra/src/ai/heartbeat.rs` (`LeaseHeartbeat`)
- `backend/crates/infra/src/ai/queue.rs` (`claim_is_held`, `mark_running`)
- `backend/crates/infra/src/ai/provider_health.rs` (`PgProviderHealth::cas`)
- `backend/crates/infra/src/ai/workers/provider_gate.rs` (`ProviderGate`)
- `backend/crates/core/src/ai/provider_health.rs` (`on_retryable_failure`,
  `on_success`, `on_probe_failure`, `on_probe_success`)
- `backend/crates/core/src/ai/ports.rs` (`ProviderBreakerSnapshot::admits_paid_call`)
- `backend/spike/protocol-model/src/main.rs`, `backend/spike/README.md`
- `backend/.github/instructions/ai-import.instructions.md`

### External Sources

- stateright (Rust model checker), version 0.31: <https://github.com/stateright/stateright>
- TLA+ / TLC (TLA+ tools, version 1.8.0): <https://github.com/tlaplus/tlaplus>
