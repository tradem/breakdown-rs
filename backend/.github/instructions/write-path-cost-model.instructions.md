---
description: Write-path cost model - what one event-store append costs and how that shapes commands (ADR-044).
applyTo:
  - "crates/core/src/**"
  - "crates/infra/src/**"
  - "crates/api/src/**"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Write-path cost model (PostgreSQL event store)

**Decision record:** ADR-044 (`docs/architecture/adrs/ADR-044-postgresql-event-store-and-query-ports.md`).

## What one append costs

The PostgreSQL event store (`event_store.es_events`) writes in the **same database**
as the projections. One append is one transaction: a single-row lock/insert on
`es_streams`, the event row(s), the checkpoint/claim row when applicable, and a
`pg_notify` before commit. On the same host a single-row upsert is ~0.3 ms, so an
append is dominated by round trips and transaction overhead, not by fsync count.

## What that means for a command path

- **One command = one aggregate append** stays the rule (ADR-002). A command's
  whole event batch belongs in that one append (`Command::handle` returns
  `Vec<Event>` — use it).
- **No chatty write paths.** A "command per beat", "per figure" or "per row" loop
  multiplies the transaction count (the 49-scene AI-apply issues ~740 appends,
  issue #900). Batch at the domain level — one command carrying the rows —
  instead of looping the client.
- **No external I/O inside a transaction.** LLM requests, S3/Garage uploads and
  Vault calls stay outside the append transaction; trigger them after commit.
- **Never "fix" a slow write path by relaxing durability** (no-fsync, moving
  writes off the event store, fire-and-forget dispatch). Crash-safety is a product
  property: it needs an ADR, not an optimisation.
