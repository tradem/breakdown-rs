-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2026-2027 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

ALTER TABLE projection_project_membership
    DROP COLUMN IF EXISTS stream_version;
