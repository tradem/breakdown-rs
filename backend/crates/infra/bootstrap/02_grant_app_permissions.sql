-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
--
-- Bootstrap: Grant DML-only permissions to the app role.
--
-- Applied out-of-band after 01_create_roles.sql. For local dev, these
-- privileges are set automatically by `task dev:postgres-init-roles`.

-- Schema USAGE (required for any object access).
GRANT USAGE ON SCHEMA public TO breakdown_app;

-- Default privileges: any future table created by breakdown_migrator
-- automatically gets DML grants for breakdown_app.
ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO breakdown_app;

-- Existing tables (if any).
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO breakdown_app;

-- Sequences (for SERIAL/BIGSERIAL columns).
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO breakdown_app;

-- The audit table gets a narrower privilege set (INSERT-only).
-- This is applied as a post-migration step in main.rs because the
-- table does not exist at init time. In production, run this AFTER
-- migrations:
--   REVOKE UPDATE, DELETE ON projection_audit FROM breakdown_app;

-- ADR-044 (issue #1143): event_store and read_models schemas.
--
-- The expand migration creates these schemas, but this script runs before the
-- migration on a fresh deploy (and may be re-run after it). Create them as the
-- migrator owner here when absent — the migration's `CREATE SCHEMA IF NOT
-- EXISTS` stays a no-op — then register default privileges so the tables the
-- migrator creates later inherit the app grants.
CREATE SCHEMA IF NOT EXISTS event_store AUTHORIZATION breakdown_migrator;
CREATE SCHEMA IF NOT EXISTS read_models AUTHORIZATION breakdown_migrator;

GRANT USAGE ON SCHEMA event_store TO breakdown_app;
GRANT USAGE ON SCHEMA read_models TO breakdown_app;

-- Tables created by breakdown_migrator in event_store get SELECT, INSERT,
-- UPDATE. The append-only `es_events` table is narrowed to SELECT, INSERT by
-- the post-migration REVOKE in composition.rs (same pattern as
-- projection_audit above).
ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA event_store
    GRANT SELECT, INSERT, UPDATE ON TABLES TO breakdown_app;
ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA event_store
    GRANT USAGE, SELECT ON SEQUENCES TO breakdown_app;
ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA read_models
    GRANT SELECT ON TABLES TO breakdown_app;

-- Apply the same least-privilege grants to objects that already exist (a
-- re-run after migrations). Guarded so a pre-migration run stays clean.
DO $$
BEGIN
    IF to_regclass('event_store.es_streams') IS NOT NULL THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE ON event_store.es_streams TO breakdown_app';
    END IF;
    IF to_regclass('event_store.es_events') IS NOT NULL THEN
        EXECUTE 'GRANT SELECT, INSERT ON event_store.es_events TO breakdown_app';
        EXECUTE 'REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app';
    END IF;
    IF to_regclass('event_store.es_events_global_position_seq') IS NOT NULL THEN
        EXECUTE 'GRANT USAGE, SELECT ON SEQUENCE event_store.es_events_global_position_seq TO breakdown_app';
    END IF;
    IF to_regclass('event_store.es_checkpoints') IS NOT NULL THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE ON event_store.es_checkpoints TO breakdown_app';
    END IF;
    IF to_regclass('event_store.es_uniqueness_claims') IS NOT NULL THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE ON event_store.es_uniqueness_claims TO breakdown_app';
    END IF;
    IF to_regclass('read_models.v_unarchived_wrapped_shooting_days') IS NOT NULL THEN
        EXECUTE 'GRANT SELECT ON read_models.v_unarchived_wrapped_shooting_days TO breakdown_app';
    END IF;
END
$$;
