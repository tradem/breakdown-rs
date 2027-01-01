-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2026-2027 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Issue #1190: a page-streamed PDF schedule is gated on the Vision pair, but
-- rows created before that fix carry the assistant pair snapshot. The claim
-- filter reads that snapshot before any worker can refresh it, so an open or
-- half-open assistant breaker can block the job from ever reaching the fact
-- that its extraction only calls the (healthy) Vision pair — and the Vision
-- pair's trial selection could never pick it.
--
-- Repair the existing non-terminal rows from each user's active configuration
-- (the same DISTINCT ON ordering `find_worker_config` uses). New rows keep the
-- NULL snapshot the upload edge writes, and the config-change edge +
-- `hold_if_breaker_open` keep the stamp on the extraction pair afterwards.
WITH active AS (
    SELECT DISTINCT ON (user_id)
        user_id,
        vision_provider,
        vision_model,
        vision_vault_key_id
    FROM ai_import.projection_ai_config
    WHERE revoked = FALSE
    ORDER BY user_id, updated_at DESC
)
UPDATE ai_import.ai_import_job AS job
SET breaker_provider = active.vision_provider,
    breaker_model = active.vision_model,
    updated_at = now()
FROM active
WHERE active.user_id = job.user_id
  AND job.document_kind = 'schedule'
  AND job.source_format = 'pdf'
  AND job.status IN ('pending', 'running', 'failed')
  AND active.vision_provider IS NOT NULL
  AND btrim(active.vision_provider) <> ''
  AND active.vision_model IS NOT NULL
  AND btrim(active.vision_model) <> ''
  AND active.vision_vault_key_id IS NOT NULL
  AND btrim(active.vision_vault_key_id) <> ''
  AND (job.breaker_provider, job.breaker_model)
      IS DISTINCT FROM (active.vision_provider, active.vision_model);
