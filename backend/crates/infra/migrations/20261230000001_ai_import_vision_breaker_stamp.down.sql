-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Restore the pre-#1190 snapshot shape: a schedule PDF row carried the
-- assistant pair. The rollback target gates half-open on the assistant stamp
-- and admits the Vision pair's half-open call, so this is the shape it wrote.
WITH active AS (
    SELECT DISTINCT ON (user_id)
        user_id,
        provider,
        assistant_model
    FROM ai_import.projection_ai_config
    WHERE revoked = FALSE
    ORDER BY user_id, updated_at DESC
)
UPDATE ai_import.ai_import_job AS job
SET breaker_provider = active.provider,
    breaker_model = active.assistant_model,
    updated_at = now()
FROM active
WHERE active.user_id = job.user_id
  AND job.document_kind = 'schedule'
  AND job.source_format = 'pdf'
  AND job.status IN ('pending', 'running', 'failed')
  AND (job.breaker_provider, job.breaker_model)
      IS DISTINCT FROM (active.provider, active.assistant_model);
