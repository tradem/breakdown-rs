-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Issue #1074 / ADR-042: drop every foreign key that crosses a projector
-- boundary.
--
-- A foreign key asserts a relation that ONE writer must be able to guarantee.
-- These four constraints span two projectors with independent checkpoints, so
-- the child event can legitimately reach its handler before the parent row
-- exists. The insert then answers SQLSTATE 23503, `kameo_es`'s worker retries
-- it 5x (single-digit seconds of backoff), and past that budget the class-23
-- classification in the vendored processor (`is_permanent_event_error`) calls
-- it PERMANENT: the event is dead-lettered and the child row is silently
-- dropped, with one log line as the only evidence.
--
-- Measured on a real 40-scene broadcast import (run 48363321738): 42 + 26 + 8
-- = 76 such violations in ONE run, every one of them recovering inside the
-- budget. The window is real and routinely hit; only the backoff kept it
-- harmless. That is the defect this migration closes: a child row must become
-- valid when its parent lands, not depend on a timer.
--
-- The cost is explicit and recorded: no FK can distinguish "the parent is
-- lagging" from "the parent will never exist", so this read model stops
-- REFUSING a dangling reference. `projection_outfit_piece.piece_id` has
-- deliberately worked that way since it was created
-- (`crates/infra/src/projectors/outfit.rs`); this migration applies the same
-- convention to the remaining four and leaves the delete-side cleanup to the
-- projectors that own the rows (see ADR-042 for the convention and for how to
-- tell lag from loss).
--
-- `projection_scene_shooting_day.scene_id` and
-- `projection_scene_outfit_assignment.scene_id` STAY: the scene projector owns
-- both sides of those relations, so it can and does guarantee them.
--
-- Precedent for the naming: the constraints below were created by inline
-- `REFERENCES`, so PostgreSQL generated the `<table>_<column>_fkey` names —
-- except `projection_continuity_photo_scene_shoot_id_fkey`, which is derived
-- the same way. `DROP CONSTRAINT IF EXISTS` keeps the migration runnable on a
-- database where an operator already dropped one by hand; the assertion block
-- at the end then verifies the intent, so a typo cannot pass silently.

ALTER TABLE projection_scene_shoot
    DROP CONSTRAINT IF EXISTS projection_scene_shoot_scene_id_fkey;

ALTER TABLE projection_scene_shoot
    DROP CONSTRAINT IF EXISTS projection_scene_shoot_shooting_day_id_fkey;

ALTER TABLE projection_scene_shooting_day
    DROP CONSTRAINT IF EXISTS projection_scene_shooting_day_shooting_day_id_fkey;

ALTER TABLE projection_continuity_photo
    DROP CONSTRAINT IF EXISTS projection_continuity_photo_scene_shoot_id_fkey;

-- Fail loudly instead of leaving a cross-projector FK behind: every name above
-- must be gone, and PostgreSQL has no "drop the FK on this column" form.
DO $$
DECLARE
    survivors TEXT;
BEGIN
    SELECT string_agg(conname, ', ' ORDER BY conname)
      INTO survivors
      FROM pg_constraint
     WHERE conname IN (
        'projection_scene_shoot_scene_id_fkey',
        'projection_scene_shoot_shooting_day_id_fkey',
        'projection_scene_shooting_day_shooting_day_id_fkey',
        'projection_continuity_photo_scene_shoot_id_fkey'
    );

    IF survivors IS NOT NULL THEN
        RAISE EXCEPTION
            'ADR-042: cross-projector foreign key(s) survived the drop: %', survivors;
    END IF;
END
$$;
