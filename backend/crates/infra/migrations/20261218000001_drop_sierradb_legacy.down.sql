-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Recreate the legacy tables so the migration can be rolled back.

CREATE TABLE IF NOT EXISTS SIERRADB_EVENT_CHECKPOINTS (
    projection_id TEXT NOT NULL,
    partition_id SMALLINT NOT NULL,
    sequence BIGINT NOT NULL,
    PRIMARY KEY (projection_id, partition_id)
);

CREATE TABLE IF NOT EXISTS PROJECTION_NUMBER_RESERVATION (
    reservation_key TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN (
        'episode_number', 'season_number', 'block_number', 'scene_shoot_pair'
    )),
    aggregate_id UUID NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('reserved', 'released', 'consumed')),
    reserved_at TIMESTAMPTZ NOT NULL,
    released_at TIMESTAMPTZ,
    stream_version BIGINT NOT NULL,
    projector_version BIGINT NOT NULL DEFAULT 1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_projection_number_reservation_reaper
    ON PROJECTION_NUMBER_RESERVATION (reserved_at)
    WHERE state = 'reserved';

CREATE INDEX IF NOT EXISTS idx_projection_number_reservation_state
    ON PROJECTION_NUMBER_RESERVATION (state, kind);
