-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Roll back ADR-044 (issue #1143): drop the derived view and the event_store
-- schema. Existing projection_* tables are untouched.

DROP VIEW IF EXISTS read_models.v_unarchived_wrapped_shooting_days;
DROP SCHEMA IF EXISTS read_models;

DROP TABLE IF EXISTS event_store.es_uniqueness_claims;
DROP TABLE IF EXISTS event_store.es_checkpoints;
DROP TABLE IF EXISTS event_store.es_events;
DROP FUNCTION IF EXISTS event_store.payload_is_json_object(BYTEA);
DROP TABLE IF EXISTS event_store.es_streams;
DROP SCHEMA IF EXISTS event_store;
