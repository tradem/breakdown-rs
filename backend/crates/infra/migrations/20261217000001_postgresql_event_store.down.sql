-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Roll back ADR-044 (issue #1143): drop the derived view and the event_store
-- schema. Existing projection_* tables are untouched.

DROP VIEW IF EXISTS read_models.v_unarchived_wrapped_shooting_days;

-- Drop read_models only when it is empty. `DROP SCHEMA IF EXISTS` still fails
-- on a non-empty schema; preserve unrelated tables/views/functions/types that
-- another migration or operator may have added instead of using CASCADE.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'read_models')
       AND NOT EXISTS (
           SELECT 1
           FROM pg_class c
           JOIN pg_namespace n ON n.oid = c.relnamespace
           WHERE n.nspname = 'read_models'
       )
       AND NOT EXISTS (
           SELECT 1
           FROM pg_proc p
           JOIN pg_namespace n ON n.oid = p.pronamespace
           WHERE n.nspname = 'read_models'
       )
       AND NOT EXISTS (
           SELECT 1
           FROM pg_type t
           JOIN pg_namespace n ON n.oid = t.typnamespace
           WHERE n.nspname = 'read_models'
       )
    THEN
        EXECUTE 'DROP SCHEMA read_models';
    END IF;
END
$$;

DROP TABLE IF EXISTS event_store.es_uniqueness_claims;
DROP TABLE IF EXISTS event_store.es_checkpoints;
DROP TABLE IF EXISTS event_store.es_events;
DROP FUNCTION IF EXISTS event_store.payload_is_json_object(BYTEA);
DROP TABLE IF EXISTS event_store.es_streams;
DROP SCHEMA IF EXISTS event_store;
