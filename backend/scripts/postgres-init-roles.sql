-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)
--
-- Bootstrap script for the dev Postgres container (docker-compose.dev.yml).
-- Creates the migrator and app roles with least-privilege DML rights.
-- Runs automatically on first container start via docker-entrypoint-initdb.d.
-- Idempotent: safe to re-run on container restart with persisted volume.
--
-- The per-table REVOKE on projection_audit (INSERT-only enforcement) cannot
-- run here because the table does not exist yet at init time. It is applied
-- as a post-migration step in main.rs.

    -- Create roles if they don't exist (idempotent via DO block)
    DO $$
    BEGIN
        IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'breakdown_migrator') THEN
            CREATE ROLE breakdown_migrator WITH LOGIN PASSWORD 'breakdown_migrator';
        END IF;
        IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'breakdown_app') THEN
            CREATE ROLE breakdown_app WITH LOGIN PASSWORD 'breakdown_app';
        END IF;
    END
    $$;

    -- Transfer schema ownership to the migrator role so it can run DDL.
    ALTER SCHEMA public OWNER TO breakdown_migrator;

    -- Grant schema USAGE to the app role (required for any object access).
    GRANT USAGE ON SCHEMA public TO breakdown_app;

    -- Default privileges: any table created by breakdown_migrator in the future
    -- automatically grants DML to breakdown_app. This keeps migrations clean:
    -- no per-table GRANT statements needed.
    ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA public
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO breakdown_app;

    -- Grant DML on all existing tables (the public schema may already have
    -- tables from previous boots with a persisted volume).
    GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO breakdown_app;

    -- Grant USAGE on all sequences (needed for any SERIAL/BIGSERIAL columns).
    GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO breakdown_app;

    -- ADR-044 (issue #1143): event_store and read_models schemas. Mirrors
    -- crates/infra/bootstrap/02_grant_app_permissions.sql. The schemas are
    -- created before migrations run so the migrator owns them and the default
    -- privileges cover the tables the expand migration creates later.
    CREATE SCHEMA IF NOT EXISTS event_store AUTHORIZATION breakdown_migrator;
    CREATE SCHEMA IF NOT EXISTS read_models AUTHORIZATION breakdown_migrator;

    GRANT USAGE ON SCHEMA event_store TO breakdown_app;
    GRANT USAGE ON SCHEMA read_models TO breakdown_app;

    ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA event_store
        GRANT SELECT, INSERT, UPDATE ON TABLES TO breakdown_app;
    ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA event_store
        GRANT USAGE, SELECT ON SEQUENCES TO breakdown_app;
    ALTER DEFAULT PRIVILEGES FOR ROLE breakdown_migrator IN SCHEMA read_models
        GRANT SELECT ON TABLES TO breakdown_app;
