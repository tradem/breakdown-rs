<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — a paid call's usage survives a failing ledger write (issue #1093)

Intervention on the AI import's **billed-call ledger write path** (`crates/infra/src/ai/queue.rs`,
`crates/infra/src/ai/workers.rs`, `crates/infra/src/ai/preview_store.rs`,
`crates/infra/src/ai/payload_storage.rs`). No new dependency, no schema change, no wire change
(`openapi.yaml` untouched), no new problem code.

Tracking issue: **ASD-ST100** (AI import cost containment). Found in the review of PR #1091, round 4,
which accepted the risk; the issue generalises it — the same window exists for the orphaned usage of
an open chunk before a hold (#970), so the fix must not be a summary-repair special case.

## Problem (from the issue, verified against the code)

The #1081 summary repair makes a paid call and then writes its usage twice under **one** idempotency
key: `append_billed_calls_with_retry` (the real write) and, if that fails, `record_attempt_usage`
(the same key again, deliberately — a fresh key was the double count CodeRabbit found in PR #967
round 3). Both writes go to `ai_import.ai_import_job`:

- `billed_calls` — the append-only per-request ledger (issue #970);
- `progress->>'partial_usage_key'` — the single-slot idempotency guard of that ledger.

The job row and the ledger are the **same PostgreSQL database**, so a PostgreSQL outage that
outlives the six bounded tries loses the usage exactly as the guard intends to prevent: the worker
returns the error (correct), the attempt ends, and the next attempt seeds its accounting from
`recorded_billed_calls` — which no longer contains the call that was paid. The cost snapshot of the
job is then too low, silently.

The same window exists wherever a paid request's usage is written after the money was spent: the
primary chunk append, the zoning page append, the flat/page schedule appends, and the
`record_attempt_usage` hold/failure path of issue #970. One seam, not one special case.

## Decision

**A durable spool outside PostgreSQL, plus a per-entry ledger idempotency key.**

The audit of the alternatives (issue #1093 lists two):

1. *A durable store that is not the primary database* — available today and mandatory for the
   feature: the AI import's OpenDAL/S3 (Garage) payload store. `main.rs` refuses to boot with
   `AI_IMPORT_ENABLED` and no payload storage, and both workers already hold
   `Arc<dyn AiPreviewStore>` as `previews`, so the spool needs no new worker field (≈35
   construction sites otherwise).
2. *An "accounting incomplete" flag in the job telemetry* — **rejected as the sole mechanism**: the
   flag is a column on the very row that just refused the writes. During the outage it is meant to
   report, the flag write fails too, and if the process dies the fact is gone with it. It reports
   nothing the spool does not report better, and it improves no figure.

The second acceptance criterion ("the new write path is idempotent for each call, use the existing
key guard as the model") is **not** satisfied by the existing guard as it stands: `partial_usage_key`
remembers only the *last* key, so replaying an **older** spooled key would append the calls a second
time. The guard therefore moves from one transient slot to the ledger itself: every stored entry
carries the key that appended it, so a replay of **any** key is a permanent no-op — across
attempts, workers and restarts, without a schema change (the column is JSONB) and without touching
`BilledCall`, which stays a pure domain DTO (the field is added at serialization time only).

## Design

### 1. `AiUsageSpool` (crates/infra/src/ai/preview_store.rs)

```rust
pub struct SpooledUsage { pub key: Uuid, pub calls: Vec<BilledCall> }

#[async_trait]
pub trait AiUsageSpool: Send + Sync {
    async fn spool(&self, job_id: AiImportJobId, usage: SpooledUsage) -> Result<(), DomainError>;
    async fn spooled(&self, job_id: AiImportJobId) -> Result<Vec<SpooledUsage>, DomainError>;
    async fn release(&self, job_id: AiImportJobId, key: Uuid) -> Result<(), DomainError>;
}
```

Reached through the existing port with a defaulted accessor, so no construction site changes:

```rust
pub trait AiPreviewStore: Send + Sync {
    // …
    fn usage_spool(&self) -> &dyn AiUsageSpool { &NULL_USAGE_SPOOL }
}
```

Implementations: `OpenDalAiPayloadStorage` (production — one object per key under
`ai-import/{job_id}/usage-spool/{key}.json`), `MemoryAiPreviewStore` (the in-process double every
worker test harness already uses), and `NullUsageSpool` (the default: refuses loudly, never silently
accepts).

One object per key, not one array per job: `spool` must be **idempotent per key** (the drain may
re-spool the entry it could not append), and a read-modify-write of a shared object would open a
lost-update window between two of the three writers.

### 2. The spool write rides the existing failure path

`append_billed_calls_with_retry` keeps its bounded retry and, on final failure, spools the calls
under the same key, then still returns the error — every call site's control flow is unchanged (a
ledger failure stays fatal for the attempt, the #970 doctrine), but the usage is no longer lost. The
spool's own failure is logged with both errors; that is the honest last resort, as before.

### 3. The drain, at the top of every attempt

`drain_usage_spool` runs **before** `recorded_billed_calls` seeds the accumulator, in both workers
(`process_segmented_with_cast`, the schedule `run_once`). It appends each spooled entry under its own
key and releases it only after the append committed; a failed release leaves the entry in place,
where the per-entry key makes the re-append a no-op. It fails closed (propagates) — an attempt that
cannot write the ledger cannot do anything else either.

## Acceptance criteria mapping

| Criterion (issue #1093) | Where |
|---|---|
| Records a paid call later, if all ledger writes failed | `drain_usage_spool`, called before the seed in both workers |
| No call counted twice; the new write path is idempotent per call | per-entry `ledger_key` + `EXISTS` guard in `append_billed_calls` |
| A test makes both writes fail and shows the recovery | worker tests: `a_paid_call_whose_ledger_writes_all_failed_is_counted_by_the_next_attempt` (park, then a second attempt whose completion telemetry covers the drained entry — with the seed read modelled against the fake's own appends, so a drain AFTER the seed fails the test) and `a_ledger_that_recovers_inside_the_attempt_receives_the_parked_usage_at_once` (the post-park drain); plus the Postgres integration test for the older-key replay |

## Out of scope

- An "accounting incomplete" telemetry field (decision above); the spool makes its message wrong.
- Draining into a *terminal* job after the fact: a dead-lettered job is never claimed again, so the
  drain has to happen while the attempt still runs. It does — the top-of-attempt drain, and then a
  second, best-effort drain **after** `record_attempt_usage` parks its entry (the three append
  retries carry no backoff, so PostgreSQL can recover between the last one and the caller's terminal
  `mark_failed`; that second drain is what makes the recovery land, `a_ledger_that_recovers_inside_the_attempt_receives_the_parked_usage_at_once`).
  What remains out of scope is the narrower race: a database that fails the post-park drain and then
  answers the terminal write. The residue is then still spooled (and the payload GC does not walk it).
- GC of a spool object left behind by a job DELETED during such an outage. The payload cleanup walks
  the handles it recorded in `ai_payload_cleanup`, and the spool is deliberately not part of that
  bookkeeping; the residue is one small JSON object per parked entry. Every other path drains it.
