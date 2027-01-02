// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash (neuralwatt)

# Security Guidelines

> **Authoritative security overview:** see
> [security-architecture.md](security-architecture.md) for the threat model,
> trust boundaries, authorization architecture (Deny-by-Default, fail-closed),
> OIDC/JWT validation, supply-chain posture, and the target security-test
> pyramid. This file stays focused on SQL & DB safety guidance.

## SQL Injection Prevention

### Hard rule

Every SQL statement passed to `sqlx::query(...)`, `sqlx::query_as(...)`, or
`sqlx::query_scalar(...)` **must** be a static `&str` literal (or `r#"..."#`).
All dynamic values go through `.bind()`. Identifiers (column/table names,
`ORDER BY` column) must come from a hardcoded allowlist, **never** from request
input — Postgres cannot bind identifiers.

```rust
// ✅ Safe — static literal with $1 placeholder + .bind()
sqlx::query(r#"SELECT * FROM projection_costume WHERE id = $1"#)
    .bind(costume_id)
    .fetch_optional(&self.pool)
    .await

// ⛔ Injectable — string interpolation in SQL text
sqlx::query(&format!("SELECT * FROM projection_costume WHERE id = '{id}'"))

// ⛔ Injectable — string concatenation in SQL text
sqlx::query("SELECT * FROM projection_costume WHERE id = '" + id + "'")
```

The CI job `no-string-interpolation-sql` in `.github/workflows/architecture-checks.yml`
enforces this mechanically with the ast-grep rule
`backend/rules/no-string-interpolation-sql.yml`, scanning every production file
under `crates/**/src/**`. It blocks `format!` and `+` inside the SQL argument of
`sqlx::query(...)` / `query_as(...)` / `query_scalar(...)` calls (plain and
turbofish shapes).

### Safe patterns for dynamic filters

When `list_*` endpoints gain free-text search, dynamic sort, or pagination:

| Feature | Safe pattern |
|---|---|
| **`ILIKE` search** | `escape_like_pattern(&input)` helper masks `%`, `_`, `\\`; pass `format!("%{}%", escaped)` **as a bound parameter**, not as SQL text. |
| **Sort columns** | Hardcoded `match` over an allowlist; never bind an identifier. |
| **Pagination** | Hard `LIMIT <= 100` clamp; always use `$1` / `.bind()`. |
| **Full-text search** | Postgres `to_tsquery($1)` (typed parameter). |
| **Dynamic `IN (...)` lists** | Use `sqlx::query(...).bind(slice)` with `= ANY($1)` and a Rust array/slice, or build the `$1, $2, ...` placeholders at query time **with a hardcoded upper bound** (e.g., max 100 items). |

### Review checklist for SQL changes

- [ ] Is the SQL string a static `&str` / `r#"..."#` literal? (No `format!`, no `+`)
- [ ] Are all dynamic values passed via `.bind()`?
- [ ] Are identifiers (column/table names) from a hardcoded allowlist, not user input?
- [ ] If `ILIKE` is used: is the input escaped via `escape_like_pattern`?
- [ ] If pagination: is there a `LIMIT` cap?
- [ ] If `IN (...)` is dynamically sized: is there an upper bound?

## DB Safety Posture

### Migration reversibility

Every database migration **must** have a matching `.down.sql` that cleanly
reverses the changes made by its `.up.sql`. This ensures production rollbacks
are safe and deterministic.

The CI test `migrations_are_reversible` in `crates/integration-tests`
enforces this:

1. Applies all migrations up (via the compile-time embedded migrator).
2. Undoes them one-by-one in reverse version order, calling `undo(&pool, target)`
   for each step down to version 0.
3. Asserts the `public` schema contains no tables other than the internal
   `_sqlx_migrations` table.
4. Re-applies all migrations up to confirm idempotency.

The test runs as a Tier-1 (Postgres-only) integration test via `testcontainers`
on every PR that touches migrations, with no additional container dependency.

### Non-reversible migrations

If a migration is intentionally non-reversible (e.g. a data backfill,
destructive column conversion), it must be explicitly opted out:

1. Add `-- no-undo` at the top of the `.down.sql` file.
2. Register the version and a documented reason in the
   `NON_REVERSIBLE_MIGRATIONS` allowlist inside the test file.

The test will:
- **Skip** the undo step for that version.
- **Fail loudly** if a `-- no-undo` marker exists without a matching
  allowlist entry.
- **Fail loudly** if an allowlist entry references a non-existent migration
  (stale entry).

This policy prevents silent additions of irreversible schema changes and
ensures every opt-out is intentional and documented.

## Test-only Fault Injection (issue #443)

The `X-Breakdown-Fault-Key` style of dev/test hooks is deliberately NOT used.
The deterministic fault injection for E2E scenarios lives in
`crates/api/src/fault_injection.rs` and is **entirely behind
`#[cfg(feature = "test-support")]`** — a release binary does not contain the
middleware, its one-shot latch, or the control route
(`POST /v1/__faults/block-conflict`) at all: inert by compile-time absence,
not runtime gating.
The route is also deliberately excluded from the utoipa derive, so it can
never appear in `backend/openapi.yaml` (the `openapi_drift` test fails if a
mounted route leaks into the documented contract — a structural guard, not a
review promise).

Boot rule: `cargo run --bin api --features api/test-support` is for local dev /
E2E acceptance runs only. Production boot scripts must never enable the
feature.
