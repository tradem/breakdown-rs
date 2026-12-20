-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- ADR-044 (issue #1148) Contract wave: drop the legacy SierraDB-era tables.
-- `ES_CHECKPOINTS` now lives in the `event_store` schema; uniqueness claims
-- are transactionally enforced in `event_store.es_uniqueness_claims`.
-- `projection_dead_letter` and `projection_audit` remain active.

DROP TABLE IF EXISTS SIERRADB_EVENT_CHECKPOINTS;
DROP TABLE IF EXISTS PROJECTION_NUMBER_RESERVATION;
