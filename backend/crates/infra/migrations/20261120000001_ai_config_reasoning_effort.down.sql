-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2026-2027 Breakdown RS Contributors

ALTER TABLE ai_import.projection_ai_config
    DROP COLUMN IF EXISTS reasoning_effort;
