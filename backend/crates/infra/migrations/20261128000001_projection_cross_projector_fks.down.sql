-- SPDX-License-Identifier: AGPL-3.0
-- Copyright (C) 2024-2026 Breakdown RS Contributors
-- Co-authored-by: deepseek-v4.1-flash (opencode-go)

-- Roll back issue #1074 / ADR-042: re-add the four cross-projector foreign keys.
--
-- `NOT VALID`, deliberately: a read model that ran with the constraints absent
-- may now hold a child row whose parent has not landed yet, and a validated
-- re-add would fail the rollback on exactly the rows the rollback is meant to
-- bring back under the old rule. `NOT VALID` still enforces every INSERT and
-- UPDATE that follows, which is what the pre-#1074 behaviour enforced in
-- practice — the pre-existing rows were satisfied by the retry budget, never by
-- the constraint.
--
-- The projectors' explicit child deletes (scene / shooting_day / scene_shoot
-- `*Deleted` handlers) stay as they are: they reproduce the `ON DELETE CASCADE`
-- these constraints carry, and a double cascade is a no-op.

ALTER TABLE projection_scene_shoot
    ADD CONSTRAINT projection_scene_shoot_scene_id_fkey
    FOREIGN KEY (scene_id) REFERENCES projection_scene (id) ON DELETE CASCADE NOT VALID;

ALTER TABLE projection_scene_shoot
    ADD CONSTRAINT projection_scene_shoot_shooting_day_id_fkey
    FOREIGN KEY (shooting_day_id) REFERENCES projection_shooting_day (id) ON DELETE CASCADE NOT VALID;

ALTER TABLE projection_scene_shooting_day
    ADD CONSTRAINT projection_scene_shooting_day_shooting_day_id_fkey
    FOREIGN KEY (shooting_day_id) REFERENCES projection_shooting_day (id) ON DELETE CASCADE NOT VALID;

ALTER TABLE projection_continuity_photo
    ADD CONSTRAINT projection_continuity_photo_scene_shoot_id_fkey
    FOREIGN KEY (scene_shoot_id) REFERENCES projection_scene_shoot (id) ON DELETE CASCADE NOT VALID;
