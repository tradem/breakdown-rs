<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Proposal — the read model stops asserting relations it cannot guarantee (issue #1074)

Tracking issue: **ASD-ST100**. One read-model rule, one migration, no wire change, no new
dependency, no domain change.

## Why

Four foreign keys in the projection schema span **two projectors**. Each projector has its
own `sierradb_event_checkpoints` row set and its own worker pool, so nothing orders their
writes: a `SceneShootPlanned` event can reach the `scene_shoot` projector before the
`SceneCreated`/`ShootingDayCreated` events that make its parent rows exist. The insert then
answers SQLSTATE 23503, `kameo_es`'s worker retries it 5× (single-digit seconds), and past
that budget `is_permanent_event_error()` classifies class 23 as permanent: the event is
dead-lettered and the child row is **silently dropped**, with one `tracing::error!` line as
the only evidence.

Measured on run `48363321738` (40-scene broadcast import through the real provider, the
Golden Corpus gate of PR #1072):

| Constraint | 23503 hits in one run | Child → parent |
|---|---:|---|
| `projection_scene_shoot_scene_id_fkey` | 42 | `projection_scene_shoot` → `projection_scene` |
| `projection_scene_shooting_day_shooting_day_id_fkey` | 26 | `projection_scene_shooting_day` → `projection_shooting_day` |
| `projection_scene_shoot_shooting_day_id_fkey` | 8 | `projection_scene_shoot` → `projection_shooting_day` |

All 76 recovered inside the budget, so `projection_dead_letter` was empty and the read
model carried every planned shoot. This is **latent** loss: the window is hit routinely and
only the backoff keeps it harmless. A fourth instance
(`projection_continuity_photo_scene_shoot_id_fkey`, photo projector → scene_shoot
projector) was found during discovery — the same defect class, never hit because continuity
photos are not part of an import.

## What

**Decide the design question first.** Referential integrity between two independently
projected tables is a property this read model does **not** want to guarantee: no foreign
key can distinguish "the parent is lagging" from "the parent will never exist", so the
constraint turns the first case into the second. Decision: **drop the four constraints**
(issue option 2), record the convention in ADR-042, and answer "lagging or lost?" by
counting against the plan after settle.

1. Migration `20261128000001_projection_cross_projector_fks`: drops the four constraints,
   with a `DO` block that raises if any of them survived (so the `IF EXISTS` form cannot
   hide a typo). The down migration re-adds them `NOT VALID` — a read model that ran
   without them may hold a child row whose parent never landed, and a validated re-add
   would fail the rollback.
2. The deleted `ON DELETE CASCADE` becomes explicit: `SceneProjector::SceneDeleted`,
   `ShootingDayProjector::ShootingDayDeleted` and `SceneShootProjector::SceneShootDeleted`
   delete their cross-projector children, children first; `dev_reset`'s wipe clears the two
   joins that own no aggregate category (`projection_scene_shooting_day`,
   `projection_continuity_photo`) before removing their parents.
3. `ADR-042` records the rule, the four constraints that stay (one projector owns both
   sides) and the accepted cost. `AGENTS.md` §1, the long-form hard rules and
   `docs/operations/runbooks.md` §8 name the referential case.
4. Tests: a Tier-4 test proves the convergence with a deliberately absent parent (the case
   that used to dead-letter), pins the schema rule against `pg_constraint` in both
   directions, and covers the explicit delete cleanup.

## Non-goals

- The retried-attempt log level (PR #1073) and the Vault token false alarm (PR #1075).
- `report_ops.report_job.shooting_day_id → projection_shooting_day`
  (`ON DELETE RESTRICT`): a job row created by the API against an existing day, not a
  projection row written by a projector.
- Any change to the wire contract: no field, route, problem code or OpenAPI entry moves.

## Risks

- **The database stops refusing a genuinely dangling reference.** Accepted and recorded in
  ADR-042; mitigated by the corpus gate's counter comparison and the runbook's join queries.
- **Delete cleanup becomes code.** A future projector that references another projector's
  table must delete its own rows; ADR-042 is the guard, `dev_reset`'s wipe is the backstop.
