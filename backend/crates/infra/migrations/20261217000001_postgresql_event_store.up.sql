-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- ADR-044 (issue #1143): expand the schema with the PostgreSQL-native event
-- store and the first derived read-model view. Expand only: no existing
-- `projection_*` table or `sierradb_event_checkpoints` is touched, so the
-- current SierraDB write path stays active until the blue-green cutover.

CREATE SCHEMA IF NOT EXISTS event_store;

CREATE TABLE event_store.es_streams (
    stream_id       TEXT PRIMARY KEY,
    category        TEXT NOT NULL,
    current_version BIGINT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE event_store.es_events (
    global_position BIGSERIAL PRIMARY KEY,
    event_id        UUID NOT NULL UNIQUE,
    stream_id       TEXT NOT NULL REFERENCES event_store.es_streams(stream_id),
    stream_version  BIGINT NOT NULL,
    category        TEXT NOT NULL,
    event_type      TEXT NOT NULL,
    payload         BYTEA NOT NULL,
    metadata        JSONB NOT NULL,
    recorded_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (stream_id, stream_version)
);

CREATE INDEX idx_es_events_category_pos
    ON event_store.es_events (category, global_position);
CREATE INDEX idx_es_events_stream_ver
    ON event_store.es_events (stream_id, stream_version);

-- Guard the BYTEA payload against non-JSON bytes: payloads are UTF-8 JSON
-- objects produced by `serde_json`, kept as bytes so the serialized wire form
-- stays byte-identical (ADR-044 §1). Validate with the SQL/JSON `IS JSON OBJECT`
-- predicate rather than casting to `jsonb`: `jsonb` rejects valid JSON escapes
-- for NUL (\u0000) that PostgreSQL text cannot store, while still rejecting
-- arbitrary binary garbage or JSON scalars/arrays.
CREATE FUNCTION event_store.payload_is_json_object(data BYTEA)
RETURNS BOOLEAN
LANGUAGE plpgsql
IMMUTABLE
AS $$
DECLARE
    text_payload TEXT;
BEGIN
    text_payload := convert_from(data, 'UTF8');
    RETURN text_payload IS JSON OBJECT;
EXCEPTION WHEN others THEN
    RETURN FALSE;
END;
$$;

ALTER TABLE event_store.es_events
    ADD CONSTRAINT es_events_payload_is_json_object
    CHECK (event_store.payload_is_json_object(payload));

-- ADR-044 (issue #1143): enforce the append-only event log when the runtime
-- role is present. This runs inside the migration transaction as the table
-- owner, so the restriction is committed together with `es_events` itself
-- (never between table creation and a separate post-migration REVOKE).
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'breakdown_app') THEN
        EXECUTE 'REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app';
    END IF;
END
$$;

CREATE TABLE event_store.es_checkpoints (
    projector_name       TEXT PRIMARY KEY,
    last_global_position BIGINT NOT NULL DEFAULT 0,
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE event_store.es_uniqueness_claims (
    claim_key    TEXT PRIMARY KEY,
    claim_kind   TEXT NOT NULL,
    aggregate_id UUID NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE SCHEMA IF NOT EXISTS read_models;

CREATE OR REPLACE VIEW read_models.v_unarchived_wrapped_shooting_days AS
SELECT d.id, d.wrapped_at
FROM projection_shooting_day d
WHERE d.wrapped_at IS NOT NULL
  AND d.archived = false;

-- ADR-044 (issue #1143): establish the app role's event-store DML grants in
-- the same migration transaction. The bootstrap defaults grant only SELECT and
-- INSERT in `event_store` (append-only by default), so the mutable tables get
-- explicit UPDATE/DELETE here. Guarded because development/test databases may
-- run without the role-separated `breakdown_app` role.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'breakdown_app') THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE ON event_store.es_streams TO breakdown_app';
        EXECUTE 'GRANT SELECT, INSERT, UPDATE ON event_store.es_checkpoints TO breakdown_app';
        EXECUTE 'GRANT SELECT, INSERT, DELETE ON event_store.es_uniqueness_claims TO breakdown_app';
        EXECUTE 'GRANT SELECT, INSERT ON event_store.es_events TO breakdown_app';
        EXECUTE 'GRANT USAGE, SELECT ON SEQUENCE event_store.es_events_global_position_seq TO breakdown_app';
        EXECUTE 'GRANT SELECT ON read_models.v_unarchived_wrapped_shooting_days TO breakdown_app';
        EXECUTE 'REVOKE UPDATE, DELETE ON event_store.es_events FROM breakdown_app';
    END IF;
END
$$;
