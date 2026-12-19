<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->

# Bootstrap: Postgres Role Separation

This directory contains reference SQL scripts for deploying the two-role
Postgres security model described in ADR-### (Issue #87).

## Files

| File | Purpose |
|------|---------|
| `01_create_roles.sql` | Creates `breakdown_migrator` and `breakdown_app` roles |
| `02_grant_app_permissions.sql` | Grants DML-only permissions to `breakdown_app` |

## Deploy order (production)

These scripts are applied **out-of-band** by ops (deploy bootstrap), NOT via
`sqlx::migrate!` (chicken-and-egg: roles must exist before the migrator can
connect).

1. Run `01_create_roles.sql` as a Postgres superuser / `cloudsqlsuperuser`.
2. Run `02_grant_app_permissions.sql` as a Postgres superuser.
3. Deploy the application binary with:
   - `MIGRATOR_DATABASE_URL` → connect as `breakdown_migrator`
   - `DATABASE_URL` → connect as `breakdown_app`
4. On boot, the binary runs `sqlx::migrate!()` on the migrator pool (DDL),
   then drops it and serves requests on the app pool (DML only).
5. The expand migration enforces the append-only event log inside its own
   transaction (`REVOKE UPDATE, DELETE ON event_store.es_events FROM
   breakdown_app`); after migrations, boot reconciles `projection_audit`
   (INSERT-only) and verifies/re-applies the event-store REVOKE, failing closed
   when hardening cannot be applied. Re-running
   `02_grant_app_permissions.sql` reconciles existing-object grants and
   preserves both restrictions (`event_store` defaults grant only SELECT/INSERT;
   mutable tables receive explicit UPDATE/DELETE grants).

## Dev runtime

For local dev, the equivalent logic is in ``task dev:postgres-init-roles``,
which is mounted into the Postgres container's `/docker-entrypoint-initdb.d/`
directory by `docker-compose.dev.yml`.

## Role privileges

| Privilege | `breakdown_migrator` | `breakdown_app` |
|-----------|---------------------|-----------------|
| Schema `public` | OWNER | USAGE |
| Schema `event_store`, `read_models` | OWNER | USAGE |
| `CREATE TABLE`, `ALTER`, indexes | ✅ | ❌ |
| `SELECT`, `INSERT`, `UPDATE`, `DELETE` on `projection_*` | via ownership | ✅ |
| `INSERT` on `projection_audit` | via ownership | ✅ |
| `UPDATE`, `DELETE` on `projection_audit` | via ownership | ❌ (revoked) |
| `SELECT`, `INSERT` on `event_store.es_events` | via ownership | ✅ |
| `UPDATE`, `DELETE` on `event_store.es_events` | via ownership | ❌ (revoked at migration time and at boot) |
| `SELECT`, `INSERT`, `UPDATE` on `event_store.es_streams` / `es_checkpoints` | via ownership | ✅ |
| `SELECT`, `INSERT`, `DELETE` on `event_store.es_uniqueness_claims` | via ownership | ✅ |
| `SELECT` on `read_models.*` | via ownership | ✅ |
| `DROP TABLE`, `TRUNCATE` | ✅ | ❌ |
