<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Spike #1178 — lightweight protocol model (AI worker lease / breaker)

Throwaway spike artefacts for issue #1178. **Not** part of the workspace build
(`exclude = ["spike"]` in `backend/Cargo.toml`; the crate has its own
`[workspace]` table).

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
`on_probe_failure`, `on_probe_success` — the shipped transition function.

## Run

```bash
# stateright (properties; prints one counterexample per violated property)
cd backend/spike/protocol-model
cargo run --release                 # DFS, deterministic, single-threaded
cargo run --release -- --bfs        # BFS: shortest counterexample per property
cargo run --release -- --coverage   # exhaust the space, count states

# TLA+ / TLC (Java 21 + tla2tools.jar)
cd backend/spike/tla
curl -sL -O https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar
java -XX:+UseParallelGC -jar tla2tools.jar -workers 1 Spike1178.tla
```

## Measured (2026-12-30, 12 cores, release build)

| tool | reachable states | transitions | runtime | verdict |
|---|---|---|---|---|
| stateright 0.31 (DFS, 1 thread) | 13,873,718 unique | 45,085,807 | **10.0 s** (exhaustive) | properties P1/P2/P5/P7/P9 violated, P3/P4/P6/P8 hold over the whole space |
| TLC 2026-12-27 (`-workers 4`, 3 GB) | 198,770 distinct in 322 s | — | **5 m 22 s** (not exhaustive) | same P1/P2/P7 violations, stopped long before the full space |

## Findings

1. **The pre-call ownership guard reads a stale local flag.** `ensure_claim_holds`
   tests `LeaseHeartbeat::claim_lost()` (an `AtomicBool` set by the heartbeat task
   on its *next* renewal tick). It never reads the job row. Gap window: from lease
   expiry/reclaim until the next heartbeat tick — up to `lease / 3` (= 300 s at the
   900 s default) plus the renewal round trip.
2. **`PgProviderHealth::cas` compares only `(state, consecutive_failures)`.** A
   decision computed from a stale snapshot (`flap_count`, `retry_at`, `closed_at`)
   still commits. The `flap_count`-reset variant needs a second job of the pair
   (not reachable with the one-job bound); the `closed_at` rewrite is.
3. **`admits_paid_call()` admits `half_open` for every caller.** `ProviderGate`
   carries `trial: bool` but does not consult it, so a non-owner (stale) worker is
   admitted in `half_open`; its retryable failure then escalates `flap_count` as a
   trial flap (`on_retryable_failure` on `half_open`).
