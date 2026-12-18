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
-- stays byte-identical (ADR-044 §1). A CHECK constraint keeps `breakdown_app`
-- (and any direct SQL write) from storing arbitrary binary garbage or a JSON
-- scalar/array in the event log.
CREATE FUNCTION event_store.payload_is_json_object(data BYTEA)
RETURNS BOOLEAN
LANGUAGE plpgsql
IMMUTABLE
AS $$
BEGIN
    RETURN jsonb_typeof(convert_from(data, 'UTF8')::jsonb) = 'object';
EXCEPTION WHEN others THEN
    RETURN FALSE;
END;
$$;

ALTER TABLE event_store.es_events
    ADD CONSTRAINT es_events_payload_is_json_object
    CHECK (event_store.payload_is_json_object(payload));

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
