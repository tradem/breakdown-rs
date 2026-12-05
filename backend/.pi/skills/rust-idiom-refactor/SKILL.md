---
name: rust-idiom-refactor
description: Systematically audit and refactor backend Rust code for idiomatic ownership, Poor Man's DI Arc<T> discipline, Google/Microsoft Rust guidelines, and panic/async safety without changing behavior. Use when refactoring a Rust module, cleaning up a PR diff, or reviewing Rust idioms.
license: AGPL-3.0
compatibility: Requires `cargo`, `clippy` and `ast-grep` (0.51.3 — the version pinned in `.github/workflows/architecture-checks.yml`) plus the `codebase-memory` graph for project `breakdown-rs`.
metadata:
  author: breakdown-rs
  version: "1.0"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Rust Idiom Refactor

Audit and refactor `backend/` Rust code for idiomatic ownership, `Arc<T>`
discipline, Google/Microsoft Rust guidelines and panic/async safety — **without
changing behavior**.

This skill is the *procedure*. The *rules* live elsewhere and are not restated
here (one source of truth):

**Path base:** every path in this skill is relative to `backend/` — the area
root that also owns `.github/instructions/` (pi-rules resolves it per read file)
— unless the line says *(repo root)*, which applies to `scripts/`,
`.github/workflows/` and `.github/PULL_REQUEST_TEMPLATE/`.

| Read before touching code | What it owns |
|---|---|
| `AGENTS.md` §1 + §3 | Normative one-liners: `Arc<T>` doctrine, CQRS boundary, no-panic, idiomatic Rust |
| `.github/instructions/idiomatic-rust.instructions.md` | Long form: `Arc<T>` decision tree (Q1–Q4), ownership/borrowing, before/after examples |
| `.github/instructions/architecture-hard-rules.instructions.md` | CQRS boundary, no-panic rationale, SQL, AUTHZ-GATE |
| `Cargo.toml` `[workspace.lints.*]` + `clippy.toml` | The lints that already fail CI |
| `rules/*.yml` | The ast-grep rules that exist today |

## When to Use

- Targeting one module, one crate, or one PR diff for idiomatic cleanup.
- `Arc<T>` triage: containers in `crates/core`, unjustified shared mutable
  state, ambiguous `x.clone()` on an `Arc`.
- Reducing defensive `.clone()` calls, wrong borrowed-input signatures
  (`&String`, `&Vec<T>`, `&Option<T>`), production glob imports.
- Pre-PR Rust idiom and safety pass (panic-DoS, lock-across-await, secret
  handling) on code you just wrote.

## When NOT to Use

- **Behavior changes.** A feature, a bug fix with a semantic change, or a new
  invariant belongs in its own PR — do not launder it into a "refactor".
- **Wire-contract changes.** `openapi.yaml` must show zero diff; a new
  field or a changed `#[schema]` is an API change (ADR-006), not a refactor.
- **Event-schema changes.** Persisted serde keys (e.g. `series_id`), event
  variants and `jiff::Timestamp` rendering are frozen (ADR-040). Renaming them
  duplicates audit rows and breaks replay.
- **Unbounded whole-repo sweeps.** No scope ⇒ no work (see Step 1).

## Hard Invariants (never violate during a refactor)

1. **Never introduce `Arc`/`Rc`/`RefCell` in `crates/core`** — unique ownership,
   a borrow, or `Box<[T]>`. `core` is `Arc`-free today; keep it that way.
2. **Never introduce `unwrap()`/`expect()`/`panic!()`/`unreachable!()`/`todo!()`
   in production paths** — use `?` with `DomainError`/`anyhow`, or `match` with
   an explicit fallback.
3. **Never query a read-model projection from write-side code** (CQRS boundary):
   command adapters, sagas and aggregates must not call
   `*Repository::find_by_id` to resolve audit/derived context. The one permitted
   shape is a *non-audit* lookup carrying `// ast-grep-ignore: cqrs-boundary` on
   the call line with a justification comment directly **above** it (precedent:
   the `ExpectedVersion` concurrency guard in the photo deletion sagas). Never
   add such a read without both — the suppression sits on the line, the reason
   sits above it.
4. **Never rename persisted event serde keys or change `jiff` timestamp
   serialization** (ADR-040; regression gate:
   `pre_migration_timestamps_round_trip_byte_identically`).
5. **Never add `unsafe`** for a micro-optimization (`unsafe_code = "deny"`).
6. **Never leave `openapi.yaml` changed** — `UPDATE_OPENAPI=1` must produce no
   diff for a pure refactor.
7. **Never silence a lint to get green.** `#[allow]` needs a justification
   comment (`rules/allow-panic-lint-justification.yml`); prefer
   `#[expect(lint, reason = "...")]`.

## Step 1 — Bound the Scope and Gather Mechanical Findings

**Require an explicit scope** — exactly one of:

- `git diff main...HEAD` (the PR you are about to open),
- one module path (e.g. `crates/infra/src/ai/`),
- one crate (e.g. `-p breakdown_core`).

If the user gave no scope, ask. Never start a repo-wide sweep.

**Graph first, files second** (project `breakdown-rs`, the `project` argument is
optional in this repo):

```text
search_code(pattern="<SymbolOrLiteral>", mode="compact")   # location + in/out counts
get_file_outline("<path>")                                  # before reading a whole file
```

Freshness is a local duty: run `scripts/check-graph-freshness.sh` and, if stale,
`scripts/reindex-graph.sh --if-stale` (repo root) — an empty graph result for code
on disk means *stale index*, not *absent code*. `ast-bro` is the fallback only
where the graph models nothing (`analyze_ast_surface`, Dart construction sites).

**Mechanical findings for the scoped crate** (run from `backend/`):

```bash
cargo fmt --all -- --check
cargo clippy -p <crate> --all-targets -- -D warnings
# Rules that exist today (see rules/):
ast-grep scan -r rules/discard-result.yml           <paths>
ast-grep scan -r rules/allow-panic-lint-justification.yml <paths>
ast-grep scan -r rules/cqrs-boundary.yml            <write-side paths>
ast-grep scan -r rules/uuid-v7-only.yml             <paths>
```

Already `deny` in `[workspace.lints]` — a hit here is a CI failure, not a style
opinion: `unwrap_used`, `expect_used`, `panic`, `dbg_macro`, `print_stdout`,
`print_stderr`, `exit`, `await_holding_lock`, `await_holding_refcell_ref`,
`mem_forget`, `unsafe_code`.

**`clippy::pedantic` is on** (`warn`, so `-D warnings` makes it an error) with a
curated allow-list in `backend/Cargo.toml` under "Curated
`clippy::pedantic` baseline (issue #1004)". Treat a pedantic hit as one of two
things: a real idiom to fix (`map_unwrap_or`, `unnecessary_literal_bound`,
`needless_pass_by_value`, `implicit_clone`, `cloned_instead_of_copied`,
`manual_let_else`, `uninlined_format_args`, `redundant_closure_for_method_calls`,
…), or a finding whose entry belongs in the allow-list **with a one-line reason**
(doc-style preference, wire-contract shape, or a convention this backend applies
consistently). Do not scatter per-item `#[expect]`s for a lint that fires twice
per file, and never reshape a DTO/`openapi.yaml` for a style lint.

**Already mechanical — fix, do not argue:** clippy `deny`s `rc_buffer`,
`redundant_allocation`, `clone_on_ref_ptr` and `wildcard_imports` (issue
#1002), `crates/core/clippy.toml` bans `Arc`/`Rc`/`RefCell` there, and since
issue #1001 the two ast-grep rules `no-arc-in-core` (core stays refcount-free)
and `arc-non-di-container` (infra/api `Arc<T>` is Poor Man's DI only) cover the
container shapes clippy does not model (`Arc<HashMap<…>>`, `Arc<Option<…>>`,
`Arc<Mutex<…>>`, `Arc<RwLock<…>>`, `Arc<Atomic*>`). Genuine shared mutable
state therefore needs a justification comment **and**
`// ast-grep-ignore: arc-non-di-container` on the declaration line, or CI fails.

**Publish the Discovery evidence block** (canonical copy:
`.github/PULL_REQUEST_TEMPLATE/flutter.md` *(repo root)* → "Discovery evidence") — a
symbol question answered only with `rg` gets sent back:

```text
- Index: project `breakdown-rs`; `scripts/check-graph-freshness.sh` *(repo root)* → fresh (or stale → reindexed)
- Graph (meaning): `search_code("<x>")` → `path:Symbol (Label)`, in/out; `trace_path` → N edges
- Text (occurrence): `rg -n "<x>"` for <problem code / config value / prose>
- Coverage: `check_index_coverage(paths=[…])` → clean, or gaps: `path:ranges` verified by <read/rg>
- Not the graph (and why): <trait-object dispatch → analyze_ast_impact; text-only file → rg>
```

## Step 2 — Triage Matrix (fix P1 → P2 → P3)

Work top-down; finish a priority before starting the next. Each item names the
*decision*, not just the smell — a "wrong" `Arc` is often right by design.

### P1 — Ownership and `Arc<T>` hygiene

| Finding | Action |
|---|---|
| `Arc<Vec<T>>` / `Arc<String>` / `Arc<Box<T>>` / `Rc<T>` | `Box<[T]>` / `Box<str>` / `String` / plain `T` when ownership is unique (Q4) |
| `Arc`/`Rc`/`RefCell` in `crates/core` | Remove it — borrow, move, or `Box<[T]>` (Q1) |
| `Arc<dyn Port>` / composition-root dependency | Keep — that *is* Poor Man's DI (Q2) |
| `Arc<Mutex<_>>` / `Arc<RwLock<_>>` / `Arc<Atomic*>` outside DI | Ask: unique ownership, a channel, or a kameo actor? If shared state is truly required: one-line justification comment + `// ast-grep-ignore: arc-non-di-container` |
| `x.clone()` where `x: Arc<T>` | `Arc::clone(&x)` — moves the refcount-vs-deep-clone distinction into review |
| Large enum payload by value, in `core` | `Box<[T]>`, and pin the size with a `tests/` assertion (see `crates/core/tests/error_billed_usage.rs`) |

### P2 — Borrowing, cloning and API ergonomics (Google Rust Style Guide)

- Defensive `.clone()` → borrow (`&T`), move, or `Cow<'_, str>` when only the
  transformation allocates. Never clone to satisfy the borrow checker.
- `&String` → `&str`, `&Vec<T>` → `&[T]`, `&Box<T>` → `&T`, `&Option<T>` →
  `Option<&T>` (callers pass `as_deref()` / the slice).
- Owned parameter the callee only reads → borrow it (`impl IntoIterator<Item = T>`
  for iteration inputs; `impl Iterator<Item = &T>` / `&[T]` for internal returns).
- `bool` parameters in public/crate APIs → dedicated two-variant enum. This is a
  signature change, so update its call sites in the same commit — production
  callers and test *setup* may be edited; the assertions and expected outcomes
  stay untouched (see Guardrails).
- Bare `String`/`Uuid` carrying domain identity → newtype (`ProjectId`, `SeasonId`).
- Production `use foo::*;` → explicit imports (permitted: `use super::*;` in an
  inline `#[cfg(test)] mod tests`, `use Enum::*;` inside one match).
- `#[allow(lint)]` → `#[expect(lint, reason = "...")]`. Since issue #1004 this is
  **not optional**: `clippy::allow_attributes` and `allow_attributes_without_reason`
  are `deny` in `[workspace.lints.clippy]`, so a bare outer `#[allow]` is a build
  error. Two shapes stay `#[allow]` and still need `reason = "..."`: an inner
  `#![allow(...)]` (crate/module level, not policed by `allow_attributes`) and a
  `cfg`-conditional gate (`#![cfg_attr(test, allow(...))]`). A migrated `expect`
  that no longer fires is **deleted**, never downgraded back to `#[allow]`.
- Ad-hoc `to_x()`/`x_from_y()` → `From`/`TryFrom`/`Display`/`FromStr`.
- `std::thread::spawn` in async code → `spawn_blocking` (blocking CPU/sync IO),
  `tokio::spawn` (task), kameo actor (supervised worker).

### P3 — Backend safety and security spot-check (Trail of Bits style)

- **Panic-DoS:** `slice[i]` / `&s[a..b]` on a request-, DB- or file-derived index
  → `.get(i)` / `.get(a..b)` + `DomainError` (registered problem code).
- **Arithmetic on untrusted sizes/counts/amounts** → `checked_*`/`saturating_*`;
  no silent `as` truncation of a length or an ID.
- **Locks across `.await`:** `await_holding_lock` catches `std::sync` guards;
  for `tokio::sync` guards verify by reading the block — a guard must not span an
  `.await` that can block on the same lock (deadlock, not a warning).
- **Secrets/tokens:** `zeroize`-on-drop, no `Debug`/`tracing` field carrying
  credential material (`mem_forget` and `exit` are denied for exactly this
  reason), and never a hardcoded literal (gitleaks + `rules/reqwest-no-hardcoded-auth.yml`).
- **Async `Send`/`Sync`:** a `!Send` guard or `Rc` inside a future surfaces as a
  confusing `Send`-bound error — fix the ownership (move/own), never with
  `block_on` inside async code.

## Step 3 — Blast Radius Before Any Signature Edit

Before changing the signature of a function, method, struct field or trait
method:

1. `trace_path(function_name="<name>", direction="inbound")` — every caller, with
   edge kinds.
2. `check_index_coverage(paths=[…])` on every file you will touch; read the
   reported gaps by hand.
3. If the type derives `utoipa::ToSchema` or is used by a handler: treat it as a
   wire-contract change — either keep the signature or confirm
   `UPDATE_OPENAPI=1` shows zero diff.
4. If the type is an event payload: stop — invariant 4 applies.

## Step 4 — Atomic Edits and the Verification Loop

- One cohesive cluster per commit (e.g. "P1: `Arc` → `Box<[T]>` in `error.rs`").
  Never batch unrelated refactors — a broken test then points at one decision.
- Refactor in *small* steps and re-run the compiler between them; a
  borrow-checker detour is easier to undo than to debug.

Mandatory verification, in this order (from `backend/` unless noted):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p <affected-crate> --lib
cargo test -p architecture_tests          # rust_arkitect + core dependency ban
cargo deny check bans                     # ADR-017
cargo test -p api --test contract openapi_drift   # only if `api`/`core` views touched
ast-grep test -c sgconfig.yml -t rules-tests      # only if rules/ or an annotation changed
../scripts/add-spdx-headers.sh --check            # script lives at the repo root
```

**Wire-contract gate — two checks, not one.** `openapi_drift` only compares the
checked-in artifact against the *generated* schema, so it also passes when both
moved (an agent ran `UPDATE_OPENAPI=1` after changing a `#[schema]`). The
baseline is the committed file at the PR's merge base, so verify it separately
and require an empty result:

```bash
BASE=$(git merge-base main HEAD)
git diff --exit-code "$BASE" -- openapi.yaml          # working tree vs. baseline
git diff --cached --exit-code "$BASE" -- openapi.yaml # index vs. baseline (what a commit would add)
```

Both are required, and neither implies the other: `git diff "$BASE"` compares the
baseline with the **working tree**, so it reports nothing when a staged change was
undone in the working tree although a commit would still contain it — while
`--cached` compares the baseline with the **index** and would miss a later
unstaged edit. A non-empty result on either means the refactor changed the wire
contract — revert the schema-affecting edit, do not commit the regenerated file.

Optional extra when the touched crate has integration coverage worth exercising:
`cargo test -p integration-tests` (testcontainers, tiers 1–4 — see
`.github/instructions/integration-tests.instructions.md`).

## Step 5 — Report Format

Close with a short, scannable summary — the reviewer reads it instead of the
diff first:

```markdown
## Refactor Report — <scope>

**Scope:** `<git diff main...HEAD | module | crate>` (files touched: N)

### Findings fixed
- P1: <finding> → <change> (`path:line`)
- P2: …
- P3: …

### Intentionally deferred (with reason)
- <finding> — <why: out of scope / behavior change / pending issue #NNNN>

### Verification
- `cargo fmt --all -- --check`: clean
- `cargo clippy --workspace --all-targets -- -D warnings`: clean
- `cargo test -p <crate> --lib`: N passed
- `cargo test -p architecture_tests`: N passed
- `openapi.yaml`: both baseline diffs empty (`git diff "$(git merge-base main HEAD)" -- openapi.yaml` and `git diff --cached …`); `openapi_drift` green
- Discovery evidence: <block from Step 1>
```

## Guardrails

- Behavior preservation is the acceptance criterion. **Assertions are frozen**:
  no expected value, no assertion and no test name may be changed to make a
  refactor pass — that means the refactor changed behavior. Call sites, fixtures
  and test-setup plumbing *may* be updated mechanically where a signature
  change requires it (the `bool`-parameter → enum case in P2 is the normal
  example: update the caller, keep the asserted outcome), and the same applies
  to production callers. If a caller update would need a *new* decision rather
  than a mechanical argument, the refactor is too large — split it.
- Scope discipline: no new dependency, no `Cargo.toml` version bump for a pure
  refactor, no CI-workflow edit, no `rules/` edit (that is a guardrail
  change with its own PR), no third-party skill/package installation.
- `cargo mutants` is CI-only — never run it locally (it saturates the machine for
  hours).
- A finding that is real but outside the reviewed scope is *reported*, not
  silently fixed — and not automatically ticketed either (see
  `issue-implementation` Step 7).
