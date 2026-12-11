-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Persist the bounded summary re-request (issue #1081).
--
-- The chunk row's `payload` is the FIRST paid call's parse result — that is what
-- the merge folds and what makes the resume unit equal the paid call (#871). The
-- repair is a SECOND paid call for the same chunk, so it cannot overwrite that
-- column without losing the cast, outfits and beats the first answer extracted.
-- It therefore rides in its own nullable column:
--
--   * a resume replays the repair instead of buying it again (one paid call per
--     affected chunk, not one per attempt);
--   * the pair (payload, repair) reproduces a repaired preview with no re-run,
--     which is what makes a blank synopsis forensically explainable;
--   * NULL means "no repair attempted yet" — every row written before this
--     migration, and every chunk that never needed one. The worker takes the paid
--     path for those, exactly as it would for a fresh chunk.
ALTER TABLE ai_import.ai_import_job_chunk
    ADD COLUMN repair JSONB;

COMMENT ON COLUMN ai_import.ai_import_job_chunk.repair IS
    'The bounded summary re-request''s parse result (issue #1081). NULL = no repair attempted yet; `payload` stays the first paid call so the merge is unaffected.';
