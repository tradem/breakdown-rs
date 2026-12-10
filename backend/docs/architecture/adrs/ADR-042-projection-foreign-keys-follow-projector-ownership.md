<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# ADR-042: A Projection Foreign Key May Only Assert a Relation One Projector Owns

**Status**: Accepted
**Date**: 2026-12-10
**Author**: Tobias Rademacher (@tradem); deepseek-v4.1-flash (opencode-go)
**Related**: ADR-015 (SierraDB + Postgres projections), ADR-016 (integration-test tiers), ADR-036 (ES-native reservation streams), ADR-037 (SceneShoot pair join), `openspec/specs/persistence-projections`
**Source change**: tracked in GitHub issue #1074 (`openspec/changes/1074-drop-cross-projector-fks/`)

---

## Context

The read model is written by **one `kameo_es` `PostgresProcessor` per aggregate**, each
with its own worker pool and its own `sierradb_event_checkpoints` row set
(`openspec/specs/persistence-projections` states this as a hard requirement: "A single
composite handler SHALL NOT be used"). Two consequences follow directly:

1. **No causal order across projectors.** A `SceneShootPlanned` event can reach the
   `scene_shoot` projector before the `SceneCreated` / `ShootingDayCreated` events that
   make its parent rows exist. Nothing in the architecture orders them: the projectors
   poll independent SierraDB streams from independent checkpoints.
2. **No way to wait.** A handler that cannot insert yet has exactly one mechanism — the
   processor's retry budget (`kameo_es`: `ExponentialBuilder … with_max_times(5)`,
   single-digit seconds). Past that budget `is_permanent_event_error()` classifies
   SQLSTATE class 23 as **permanent**, the event is written to `projection_dead_letter`,
   the checkpoint advances past it, and the child row is **silently dropped** with one
   `tracing::error!` line as the only evidence.

Four foreign keys in the read model asserted a relation across exactly such a boundary:

| Constraint | Child table (writer) | Parent table (writer) |
|---|---|---|
| `projection_scene_shoot_scene_id_fkey` | `projection_scene_shoot` (scene_shoot) | `projection_scene` (scene) |
| `projection_scene_shoot_shooting_day_id_fkey` | `projection_scene_shoot` (scene_shoot) | `projection_shooting_day` (shooting_day) |
| `projection_scene_shooting_day_shooting_day_id_fkey` | `projection_scene_shooting_day` (scene) | `projection_shooting_day` (shooting_day) |
| `projection_continuity_photo_scene_shoot_id_fkey` | `projection_continuity_photo` (photo) | `projection_scene_shoot` (scene_shoot) |

`projection_outfit_piece.piece_id` had already been created **without** an FK, with the
reason written into `crates/infra/src/projectors/outfit.rs`: "stream replay order across
aggregates is not guaranteed, and a missing piece row must never poison the projector".
That was the right call; it was simply never generalised.

**Evidence that the window is real, not theoretical.** On a 40-scene broadcast import
through the real provider (Golden Corpus gate, run `48363321738`, PR #1072) three of these
four constraints were violated **76 times in one run** — 42 ×
`projection_scene_shoot_scene_id_fkey`, 26 ×
`projection_scene_shooting_day_shooting_day_id_fkey`, 8 ×
`projection_scene_shoot_shooting_day_id_fkey`. Every one of them recovered inside the
retry budget, so `projection_dead_letter` stayed empty and the read model carried all 40
planned shoots. The defect is therefore **latent data loss, not observed data loss**: the
window is hit routinely and only the backoff keeps it harmless. A lost
`projection_scene_shoot` row reads as "a scene without its planned costume shoot"; a lost
`projection_scene_shooting_day` row as "an unscheduled scene" — and the read routes cannot
tell "lagging" from "missing".

## Decision

**A foreign key inside the read model may only assert a relation that ONE projector owns
both sides of.** Where two different projectors write the two tables, the reference is a
plain `UUID` column, the constraint is absent, and the dependent row is written whenever
its own event arrives.

Applied by migration `20261128000001_projection_cross_projector_fks` to the four
constraints above. Kept, because one projector owns both sides:

- `projection_scene_character.scene_id`, `projection_scene_outfit_assignment.scene_id`,
  `projection_scene_shooting_day.scene_id` → `projection_scene` (scene projector writes
  both the parent and the join)
- `projection_outfit_piece.outfit_id`, `projection_outfit_photo.outfit_id` →
  `projection_outfit` (outfit projector)
- `projection_piece_detail.piece_id`, `projection_piece_photo.piece_id`,
  `projection_piece_season.piece_id` → `projection_piece` (piece projector)
- `projection_continuity_photo.photo_id` → `projection_photo` (photo projector writes the
  binding rows and the photo rows)

**Delete semantics move into the projector that owns the parent row.** `ON DELETE CASCADE`
was a second, invisible writer; with the constraint gone, the three `*Deleted` handlers
(`SceneProjector`, `ShootingDayProjector`, `SceneShootProjector`) delete their cross-projector
children explicitly, children first, and `dev_reset`'s wipe clears the two joins that own no
aggregate category (`projection_scene_shooting_day`, `projection_continuity_photo`) before it
removes their parents.

**The read model stops REFUSING a dangling reference, deliberately.** No foreign key can
distinguish "the parent is lagging" from "the parent will never exist" — the constraint
answered both with the same 23503 and the same dead letter. The consequence of dropping it
is accepted and bounded: a child row whose parent never arrives is present in its own table
and invisible in the joins, i.e. exactly the read-model shape a lagging parent already
produces. Telling the two apart is a **count** question, not a constraint question, and it
is answered where the plan is known:

- `crates/api/tests/ai_import_corpus_live` compares `projection_scene_shoot` against the
  apply's own `planned_shoots` counter and asserts every scene sits on exactly one shooting
  day after settle (issue #1047 criterion 10, issue #1074 criterion 2).
- `ProjectorHealthRepository::checkpoint_progress` + the dead-letter count answer "is a
  projector advancing at all?" — a stalled parent shows as a stalled checkpoint, not as a
  violation count.

## Consequences

### Positive

- A child event that arrives before its parent **converges** once the parent lands. No
  timer, no retry budget, no lost row — the property the issue asks for.
- The 23503 flood disappears from the logs, so the `warn!` on a retried attempt (PR #1073)
  and the `error!` of a dead letter mean what they say again: a retried attempt is now an
  actual anomaly, and an ERROR from a projector still means an event was dropped.
- The convention is now written down (this ADR + a comment in each writer), so the next
  projection table cannot plausibly re-introduce the mistake.
- A `23503` on a projection table becomes diagnostic on its own: with the cross-projector
  cases gone, a remaining violation is a **same-projector** bug and can be treated as one.

### Negative

- **Referential integrity against a genuinely dangling reference is no longer enforced** by
  the database. A bug that writes a child row for a nonexistent parent is now a silent
  orphan instead of a dead letter. Mitigation: the corpus gate's counter comparison and
  the runbook's join-based checks; and the same class of bug already existed for
  `projection_outfit_piece`.
- **Delete cleanup is now code, not schema.** A new projector that writes a table
  referencing another projector's table must remember to delete its own rows; forgetting
  is caught by `dev_reset`'s wipe test at best, so the ADR rule is the actual guard.
- The four `ON DELETE CASCADE` paths became four extra statements in hot-ish delete paths
  (dev-reset only in practice).
- The rollback migration re-adds the constraints `NOT VALID` — a read model that ran with
  them absent may hold orphans, so a validated re-add would fail the rollback.

## Alternatives Considered

1. **A longer, referential-aware retry window for class-23 FK violations** (issue #1074
   option 1). Cheap: extend the retry budget to minutes for 23503 only, keeping the
   constraints. Rejected because it is still a **timer** — a parent that lags past the new
   window loses the row exactly as today, and the failure mode is silent. It also puts a
   projection-specific policy into the vendored `kameo_es` processor, which every future
   projector inherits whether or not it has cross-projector references.
2. **One projector (shared checkpoint) for `scene` + `shooting_day` + `scene_shoot`**
   (option 3). Removes the race for rows landing in the same batch and keeps the
   constraints. Rejected on two counts: it contradicts the
   `persistence-projections` requirement that a single composite handler SHALL NOT be used
   (independent failure isolation and independent catch-up are the reasons that rule
   exists), and it does not actually close the window — with 16 workers and per-partition
   ordering only, a child event in an earlier batch still precedes its parent.
3. **A deferrable constraint or a trigger-based recheck.** `DEFERRABLE INITIALLY DEFERRED`
   only defers to the end of the transaction; the parent lands in a *different*
   transaction, so this changes nothing. A "retry later" trigger would be a queue inside
   the database with no failure path of its own.

## Notes

- Runtime/ops: `docs/operations/runbooks.md` §8 "Projector dead-letter health (issue #37)"
  now names the referential case and states that a count mismatch against the apply's
  counters — not a 23503 — is how a missing child row is detected.
- Doctrine: `AGENTS.md` §1 "Cross-aggregate invariant doctrine" carries the rule as a
  fourth check ("is this constraint between two independently projected tables?").
- Test: `crates/integration-tests/tests/projector_cross_projector_fks.rs` proves the
  convergence with a deliberately absent parent (the old behaviour dead-lettered the child
  row after its retry budget), pins the schema rule itself against `pg_constraint`, and
  covers the explicit delete cleanup.
- Related, unchanged: `report_ops.report_job.shooting_day_id → projection_shooting_day`
  (`ON DELETE RESTRICT`) is a **job queue** row created by the API against an existing day,
  not a projection row written by a projector, so it is outside this rule.
