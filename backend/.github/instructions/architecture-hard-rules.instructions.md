---
description: Long form of the architectural hard rules (CQRS boundary, no panics, SQL, authz, error surface, reliability) - loaded when reading backend Rust files.
applyTo:
  - "crates/**/*.rs"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3 (neuralwatt) -->
<!-- Co-authored-by: omen-alpha (opencode-go) -->

# Hard-Rules — Langfassung und Begründung

Kompakte Einzeiler-Fassung und Enforcement-Zeiger stehen in `AGENTS.md` §1–§3;
dieser Text ist die vollständige Begründung mit Beispielen.

## CQRS-Boundary (hard rule)

**CQRS Boundary (hard rule):** Write-side code — Command adapters
(`*CommandsImpl`), Sagas, Aggregates — must **never** query a read-model
projection (`*Repository::find_by_id`) to resolve audit/derived context (such
as `project_id`). Such context must come from the **event data itself**
(e.g. `SeasonCreated.project_id`) or from a **command field** populated at the
API edge. The API layer (handlers) is the *only* legitimate consumer of
read-model queries and may enrich commands before dispatch. Violating this
creates a hidden coupling to projector presence and projection lag that
breaks tests and, in production, risks silent audit gaps when a parent
projector lags. The `cqrs-boundary` job in `architecture-checks.yml`
enforces this mechanically for `crates/infra/src/event_store/`,
`crates/infra/src/sagas/`, and `crates/infra/src/photo/sagas/` via the
AST-based ast-grep rule `backend/rules/cqrs-boundary.yml` (issue #148).
A non-audit read-model lookup (e.g. the `ExpectedVersion` concurrency guard
in the photo deletion sagas) is permitted only with an explicit
`// ast-grep-ignore: cqrs-boundary` suppression on the call line, carrying
a justification comment above it.

**Audit metadata must never block command processing:** resolve it
best-effort, returning `None`/default on projection misses.

## Cross-aggregate invariant doctrine (issues #404, #37)

Per-stream optimistic concurrency of the event store **cannot** enforce global
(cross-aggregate) invariants such as uniqueness — that is inherent to ES+CQRS,
not a defect. The failure mode observed in #404 arises one step later: an
invariant was silently delegated to a projection unique constraint **without
designing its failure path**. Consequence: the write path accepts the violating
command with **2xx** (the event sits in the event store and permanently violates the
invariant), the event becomes unprocessable for the projector (permanent 23505),
and — before the #37-minimal fix — panics the projector worker/coordinator.
From the user's perspective this is silent data loss: the write succeeded, the
read model (dispo/soll-ist reports) never updates.

**Doctrine — every cross-aggregate invariant must specify three things:**

1. **Authoritative enforcement point.** A projection unique constraint
   (`uq_projection_*`) is a legitimate backstop and remains the authority
   against races. It is the *last* line of defense, never the *only* one.
2. **Client-facing 409 via API-edge pre-check.** The handler (the only
   legitimate read-model consumer per the CQRS boundary) checks the invariant
   before dispatching the command and returns a clean 409 with a registered
   problem code (ADR-031: entry in `problem_codes!`, Fluent text in
   `crates/api/locales/<lang>/errors.ftl`). Pre-checks are advisory; the
   constraint remains authoritative against races.
3. **Projector failure behavior.** A permanent constraint violation reaching a
   projector must never panic-kill the worker/coordinator. Target state
   (#37, Launch-Blocker there): the event is classified and skipped into a
   durable poison/dead-letter table with a health signal. **State shipped
   with #404 + #37:** two layers — (a) the #404 savepoint-skip for the four
   authoritative uniqueness constraints (log-only warn, projection keeps the
   authoritative row, never reaches the retry budget), and (b) the generic
   #37 dead-letter path in the PostgreSQL projector runner for every other
   permanent error (SQLSTATE class 23/22, event deserialization): after the
   5× retry budget the event is recorded durably in
   `projection_dead_letter` (migration `20260815000001`) and the projector
   checkpoint is advanced past it in one transaction — no restart loop, no
   stall. The health signal is `infra::projectors::ProjectorHealthRepository`
   plus the runbook SQL (`docs/operations/runbooks.md` → "Projector
   dead-letter health (issue #37)"); each dead-letter is `tracing::error!`
-logged with the `#37` marker. Transient errors (connection, serialization
   failure 40001, deadlock 40P01) keep the propagate-and-restart behavior.

**Known instances (see #404 — closed by the #404 fix; pre-checks are advisory, the constraints stay authoritative):**

| Invariant | Projection constraint | Status |
|---|---|---|
| SceneShoot pair-uniqueness `(scene_id, shooting_day_id)` | `uq_projection_scene_shoot_pair` | closed: API-edge 409 (`scene-shoot.pair-already-exists`) + projector savepoint-skip + ADR-036 reservation claim (`sspair-{sha256-24}` key) |
| Season numbering `(project_id, number)` | `idx_projection_season_project_number` | closed: API-edge 409 (`season.number-already-exists`) + projector savepoint-skip + ADR-036 reservation claim (`seasnum-{project}-{n}` key) |
| Block numbering `(project_id, number)` | `idx_projection_block_project_number` | closed: API-edge 409 (`block.number-already-exists`) + projector savepoint-skip + ADR-036 reservation claim (`blocknum-{project}-{n}` key) |
| Episode numbering `(project_id, number)` | `idx_projection_episode_project_number` | closed: API-edge 409 (`episode.number-already-exists`) + projector savepoint-skip + ADR-036 reservation claim (`epnum-{project}-{n}` key; BOTH write paths — manual `POST /episodes` and the AI-apply worker — go through `EpisodeCommands::create`) |

The projector skip lives in `crates/infra/src/projectors/invariant_skip.rs`: a 23505 on
exactly these constraints is a *permanent* violation, isolated in a SAVEPOINT (a failed
statement aborts the batch transaction), logged with `tracing::warn!`, and the event is
acknowledged — the projection keeps the authoritative row. These four skips never reach
the retry budget; every *other* permanent error dead-letters via the generic #37 path
(`projection_dead_letter` + checkpoint advance, see "Projector failure behavior" above
and the runbook section "Projector dead-letter health (issue #37)").

**Replay of pre-#404 gift events (no manual checkpoint reset needed):** a pre-#404
coordinator died *at* the poison event, so its `sierradb_event_checkpoints` checkpoint
never advanced past it. After deploying this fix, a plain **restart** of the API makes the
projector re-process the stuck event, skip it (warn log), and advance the checkpoint.
Verify catch-up by (a) the warn backlog draining — each skipped event logs exactly once
per projector pass, so repeated identical warns across restarts mean the checkpoint is
still stuck — and (b) the projection containing the authoritative row (first event) for
the violating pair/number. Later events of a skipped duplicate stream are harmless by
construction: their handlers are `UPDATE ... WHERE id = $1` statements that affect 0 rows
and cannot create a projection row (regression test tracked in the #404 follow-up).

**Gift-record cleanup (upgrade path, #404):** deployments that ran a pre-#404 build may
hold invariant-violating events. **Dev:** volume reset (`docker compose -f
docker-compose.dev.yml down -v`) is sufficient. **Prod/upgrade:** after deploying this fix
a plain API restart replays the stuck checkpoint and the projectors skip the violating
events (warn log per skipped event — grep for "skipped invariant-violating event"; see
`docs/operations/runbooks.md` → "Replaying pre-#404 invariant-violating events" for the
procedure and the catch-up checks). The projection keeps the first (authoritative) row;
the duplicate stream sits in the event store unreferenced by the projection and is inert
for reports. A physical cleanup of duplicate event streams is optional and belongs with
the #37 DLQ design (do not ad-hoc delete events).

**Referential integrity across projector boundaries (ADR-042, issue #1074):** a
projection foreign key may only assert a relation **one projector owns both sides
of**. Two projectors have independent checkpoints, so no causal order exists between
their tables: a child event can arrive before its parent row, the insert answers 23503,
and the #37 classification above then turns a *lagging* parent into a *dropped* child
row. The fix is not a longer retry budget (still a timer) but the constraint: the four
cross-projector FKs are dropped (migration `20261128000001`), the reference stays a
plain `UUID` column, and `ON DELETE CASCADE` is spelled out in the parent projector's
`*Deleted` handler. The accepted cost: the database no longer refuses a **genuinely**
dangling reference, because no FK can distinguish it from lag. Detect it by counting
against the plan after settle (`projection_scene_shoot` == the apply's
`planned_shoots`, every scene on exactly one shooting day), and read lag vs loss off the
projector checkpoints — see `docs/operations/runbooks.md` §8. **A 23503 on a projection
table is therefore a same-projector bug now, never lag** — with one named exception that
stays: the deferred `report_ops.report_job.shooting_day_id → projection_shooting_day`
(`ON DELETE RESTRICT`, `report_job_shooting_day_fk`) is a **job-queue** row the API writes
against an existing day, not a projection row a projector writes. The `ShootingDayDeleted`
handler deletes the day's jobs first in the same transaction
(`crates/infra/src/projectors/shooting_day.rs`), so an attached job does not by itself
produce 23503. The concurrent race (issue #1179) is closed by **row-level locking** on the
day row, not by dropping the FK (task 3 of #1179): the projector locks the target row
first (`FOR UPDATE`) before the job cleanup, and `PgReportArchivalQueue::enqueue_job`
(`crates/infra/src/reporting/jobs.rs`) wraps its enqueue in a transaction that takes
`FOR KEY SHARE` on the same `projection_shooting_day` row — missing parent row ⇒
`ReportArchivalError::ShootingDayNotFound`, no 23503, no dead-letter. Both lock
statements live in `crates/infra/src/queries/shooting_day_lock.rs` (the one module
allowed to name `projection_*` SQL, ADR-044 §4 / issue #1138) instead of inline in the
projector or the queue. A job can no longer be created between the cleanup and the projection-row
delete; a day deleted by hand outside the handler still legitimately answers 23503 on
that constraint (clean the jobs first — do not drop the FK to silence it). Do not re-add a FK whose two
tables two projectors write; ADR-042 lists the ones that stay and why.

**Known non-issues (do not "fix"):** `projection_audit.event_key` dedup
(`ON CONFLICT (event_key) DO NOTHING` ✓), `dedup_key` job tables (report_ops /
ai_import — job queues are a Postgres strength, not an ES deficiency),
projector version guards (`WHERE version < $N` — standard at-least-once
idempotency).

**Uniqueness-claim layer (ADR-036 + ADR-044):** the exact race window the
doctrine still accepted — two commands passing the advisory pre-check before
either projection row exists — is closed at the write boundary for the four
invariants above: the command adapter inserts into
`event_store.es_uniqueness_claims` inside the **same PostgreSQL transaction**
as the aggregate event append; a competing claim answers the invariant's
registered 409 with **no losing aggregate event**. PostgreSQL rolls an
uncommitted claim back with its transaction, so there is no reaper and no
compensation window. The four savepoint-skips stay as last-line backstop. →
`docs/architecture/adrs/ADR-036-es-native-reservation-streams-cross-aggregate-uniqueness.md`
and `docs/architecture/adrs/ADR-044-postgresql-event-store-and-query-ports.md`.
Do not migrate NEW invariants without covering the same layers.

## No panics in production code (hard rule)

Panics are the "safe" equivalent of `unsafe` for crashing production: they
bypass structured error handling (`?` / `DomainError`/`anyhow`), produce no
tracing span, and (in spawned tasks like projectors and sagas) silently kill
the worker — defeating the entire tracing/audit effort.
**`unwrap()` / `expect()` / `panic!()` / `unreachable!()` / `todo!()` are
forbidden** in production code paths (adapters, sagas, projectors, handlers,
`main.rs`). Use `?` with `DomainError`/`anyhow`, or `match` with an explicit
fallback. The workspace clippy lints `clippy::unwrap_used`,
`clippy::expect_used`, `clippy::panic` are `deny` (CI-enforced via
`-D warnings`). The escape hatch is `#[expect(<lint>, reason = "...")]`,
acceptable only for (a) const-time construction from a known-valid literal
(e.g. `LexicalSortKey::from_static`) or (b) test code — the `reason` is
compiler-enforced once `clippy::allow_attributes_without_reason = "deny"` (issue
#1004; the test-tree slice of that change enables the pair), and a suppression
that stops firing must be deleted, never downgraded to `#[allow]`. A bare outer `#[allow]` in the panic/`unsafe` family is still
rejected by `backend/rules/allow-panic-lint-justification.yml` (backstop, with
rule tests in `backend/rules-tests/allow-panic-lint-justification.yml`).

## No string-interpolated SQL (hard rule)

Every SQL statement passed to `sqlx::query(...)`, `sqlx::query_as(...)`, or
`sqlx::query_scalar(...)` must be a static `&str` literal (or `r#"..."#`).
All dynamic values go through `.bind()`. Identifiers (column/table names,
`ORDER BY` column) must come from a hardcoded allowlist, **never** from
request input — Postgres cannot bind identifiers. The CI job
`no-string-interpolation-sql` in `architecture-checks.yml` enforces this
mechanically. See `docs/security/README.md` for detailed safe patterns.

## Authorization — handler-internal auth gates (photo handlers)

Handlers gated only by `Requirement::Authenticated` (e.g. photo endpoints
under `/costumes/*/photos*`) do **not** receive block-scoped membership
enforcement from the middleware. Every such handler MUST call the relevant
`AuthorizationPolicy` method (e.g. `has_active_costume_role_in_season`)
*inside the handler body* and return `403` on denial.

All three photo handlers (`upload_costume_photo`, `get_costume_photo_bytes`,
`delete_costume_photo`) are annotated with `// AUTHZ-GATE:` comments marking
their handler-internal authorization check. Any new handler under an
`Authenticated`-only route that performs a privileged action MUST follow the
same pattern — add a `// AUTHZ-GATE:` comment and call the appropriate policy
method. Reviewers `grep` for `AUTHZ-GATE` to verify no handler has missed
its gate.

Continuity photo handlers under
`/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos`
follow the same pattern (season-scoped membership via the
shooting_day → episode → block → season chain).

## HTTP error surface (ADR-031)

Every HTTP failure is an RFC 9457 `application/problem+json` document built
by the single problem builder (`crates/api/src/problems`) from the code
registry (`crates/core/src/error_registry.rs`). The registry is a
single-source `problem_codes!` macro: each entry expands to its `pub const`
*and* its `PROBLEM_CODES` array slot from one list, so a code that is not
registered cannot exist — a standalone `pub const ...: ProblemCode` outside
the invocation is rejected by the `problem-code-registry` CI job, and a
compile-time assertion keeps the registry count in sync (issue #232). New
codes MUST be added as entries in that invocation, never as a standalone
`pub const`. Handlers return `Result<_, ApiError>` and propagate with `?` —
there is no per-handler HTTP status mapping and no `map_err`-to-response
conversion. Clients branch on the stable `code` (`{context}.{reason}`),
never on `detail` text. Extension fields are whitelisted per code and
classified S0/S1/S2: S1 fields are emitted only after the handler's
`AUTHZ-GATE` has run; S2 data (OIDC `sub`, e-mail) is structurally banned.
`detail` is localized server-side via Fluent
(`crates/api/locales/<lang>/errors.ftl`, `de` default) — never build
client-facing error strings with `format!` in core. Golden snapshots
(`crates/api/tests/problem_golden.rs`), the bundle-coverage lint
(`crates/api/tests/bundle_coverage.rs`), and the `s2-extension-ban`
ast-grep rule enforce the surface mechanically. See `docs/errors/`.

## Reliability & error handling (issue #165 review lessons)

- **Never discard fallible results with `let _ = <call>`** in production
  code: a swallowed error defeats `retry_transient` and ack-after-success
  redelivery (a delete that never ran is acknowledged and lost). Propagate
  (`?` / `.map_err`), handle explicitly (`if let Err(e) = ... { warn!(...) }`),
  or suppress with `// ast-grep-ignore: discard-result` + justification. The
  `discard-result` rule in `architecture-checks.yml` enforces this.
- **Classify transient storage errors:** map OpenDAL errors with
  `is_temporary() == true` to `DomainError::ServiceUnavailable` so the saga
  `retry_transient` loop retries them in-loop; map permanent errors to
  `ValidationError` (reach ack-after-success redelivery). Ignore only
  not-found errors in delete paths.
- **Couple config invariants in code:** when two constants must stay ordered
  (e.g. batch size vs. subscription window), derive both from one shared
  named constant and add a compile-time assertion
  (`const _INVARIANT: () = assert!(...)`).
- **Flush partial batches on graceful shutdown:** any ack tracker must
  flush its final partial batch before `run()` returns `Ok(())`.
