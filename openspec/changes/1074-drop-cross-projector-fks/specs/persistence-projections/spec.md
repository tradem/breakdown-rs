<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

## ADDED Requirements

### Requirement: A projection foreign key may only assert a relation one projector owns

The projection schema SHALL NOT carry a foreign key between two tables that different
projectors write. Where such a relation exists, the reference SHALL be a plain `UUID`
column, the dependent row SHALL be written as soon as its own event arrives (regardless of
whether the parent row exists yet), and the relation SHALL become satisfiable when the
parent projector catches up. A foreign key between two tables that ONE projector writes
SHALL be kept.

The `ON DELETE CASCADE` such a constraint provided SHALL be reproduced explicitly by the
projector that owns the parent row, children first, and by the `dev_reset` wipe for joins
that own no aggregate category.

#### Scenario: A child event arrives before its parent row

- **WHEN** the `scene_shoot` projector processes `SceneShootPlanned` for a `(scene_id,
  shooting_day_id)` pair whose `projection_scene` and `projection_shooting_day` rows do
  not exist yet
- **THEN** the `projection_scene_shoot` row SHALL be written in that transaction
- **AND** no `projection_dead_letter` row SHALL be created for the event
- **AND** the row SHALL become visible to the read queries (which join the parent tables)
  once the scene and shooting_day projectors catch up, with no further action

#### Scenario: A permanently dangling reference is not a dead letter

- **WHEN** a child row is projected for a parent that is never written
- **THEN** the child row SHALL remain in its own projection table
- **AND** it SHALL be absent from the read queries that join the parent table
- **AND** telling this from lag SHALL be a counting question after settle (the read-model
  count against the apply's own counter, with the projector checkpoints as the lag/loss
  discriminator), never a constraint violation

#### Scenario: A same-projector relation keeps its foreign key

- **WHEN** the migrations are applied
- **THEN** `projection_scene_character.scene_id`,
  `projection_scene_outfit_assignment.scene_id` and
  `projection_scene_shooting_day.scene_id` SHALL still reference `projection_scene`
- **AND** `projection_scene_shoot.scene_id`, `projection_scene_shoot.shooting_day_id`,
  `projection_scene_shooting_day.shooting_day_id` and
  `projection_continuity_photo.scene_shoot_id` SHALL NOT reference their parent table

#### Scenario: Deleting a parent still removes its cross-projector children

- **WHEN** the scene projector processes `SceneDeleted`, or the shooting_day projector
  processes `ShootingDayDeleted`, or the scene_shoot projector processes
  `SceneShootDeleted`
- **THEN** the child rows in the other projector's tables SHALL be deleted in the same
  transaction, children first
- **AND** a business data reset SHALL leave `projection_scene_shooting_day` and
  `projection_continuity_photo` empty
