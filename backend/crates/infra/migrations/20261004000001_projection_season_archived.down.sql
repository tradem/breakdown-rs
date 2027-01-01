-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2026-2027 Breakdown RS Contributors
-- Co-authored-by: glm-5.3-flash (opencode-go)

-- Roll back the season lifecycle flag (issue #533).

ALTER TABLE projection_season
    DROP COLUMN archived;
