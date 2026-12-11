-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Revert the persisted summary repair (issue #1081). The column is derived work:
-- dropping it makes a resumed attempt re-buy the repair, it never loses a
-- preview, a job state or a retry budget.
ALTER TABLE ai_import.ai_import_job_chunk
    DROP COLUMN IF EXISTS repair;
