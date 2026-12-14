<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Tasks — issue #1074

## 1. Schema

- [x] `20261128000001_projection_cross_projector_fks.up.sql`: drop
  `projection_scene_shoot_scene_id_fkey`,
  `projection_scene_shoot_shooting_day_id_fkey`,
  `projection_scene_shooting_day_shooting_day_id_fkey`,
  `projection_continuity_photo_scene_shoot_id_fkey`; assert none survived.
- [x] `.down.sql`: re-add all four `NOT VALID` (a rollback must survive the orphan rows the
  constraints were absent for).
- [x] Applied up and down against a real Postgres 16 with a dangling child row present.

## 2. Delete cleanup (the cascade the constraints carried)

- [x] `SceneProjector::SceneDeleted` — continuity bindings, then the scene's
  `projection_scene_shoot` rows.
- [x] `ShootingDayProjector::ShootingDayDeleted` — continuity bindings, `projection_scene_shoot`,
  `projection_scene_shooting_day`.
- [x] `SceneShootProjector::SceneShootDeleted` — continuity bindings.
- [x] `dev_reset` wipe: `CASCADE_LESS_JOIN_DELETES` for `projection_continuity_photo` and
  `projection_scene_shooting_day` before the category loop.

## 3. Doctrine and operations

- [x] `ADR-042-projection-foreign-keys-follow-projector-ownership.md` + index row.
- [x] `AGENTS.md` §1 — the referential case as part of the cross-aggregate doctrine.
- [x] `.github/instructions/architecture-hard-rules.instructions.md` — long form.
- [x] `docs/operations/runbooks.md` §8 — lag vs loss, counting queries, "a 23503 is now a
  same-projector bug".
- [x] Comments at each writer (`scene_shoot`, `scene`, `photo` projector inserts).

## 4. Tests

- [x] Tier-4 `projector_cross_projector_fks.rs`:
  - child row lands with NO parent projector running and no dead letter (the stalled-parent
    case — this is what used to dead-letter after the retry budget);
  - the join converges once the parent projectors start;
  - schema assertion in both directions against `pg_constraint`;
  - the explicit delete cleanup for all three handlers.
- [x] `cargo test -p infra --lib` (dev-reset const tests included).
- [x] `cargo clippy -p infra -p integration-tests`, `cargo fmt`.

## 5. Release mechanics

- [x] `infra` PATCH bump + re-pin its consumers; `CHANGELOG.md` entries.
