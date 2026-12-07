---
description: Idiomatic Rust rules distilled from the Google Rust Style Guide, Microsoft Pragmatic Rust Guidelines, and the breakdown-rs Poor Man's DI Arc<T> doctrine — loaded when reading/editing backend Rust files.
applyTo:
  - "crates/**/*.rs"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Idiomatic Rust — decision tree and before/after examples

Normative one-liners live in `AGENTS.md` §1 (Poor Man's DI / `Arc<T>` doctrine) and
§3 ("Idiomatic Rust" bullet + handoff checklist); this file is the long form.
Sources: Google Rust Style Guide and Microsoft Pragmatic Rust Guidelines, filtered
to backend needs — no FFI, `no_std` or crates.io rules.

## 1. `Arc<T>` decision tree (Poor Man's DI doctrine)

```text
Q1  Does the type live in crates/core?
      → NO Arc / Rc / RefCell. Unique ownership, a borrow, or Box<[T]> to keep
        a large enum payload small. A domain value has exactly one owner.

Q2  Is it a port (trait object) or a composition-root dependency?
      → YES: Arc<dyn Port> / Arc<SharedClient> is the intended Poor Man's DI
        shape — wired once in the composition root (`crates/api/src/composition.rs`) /
        AppState / a spawned
        worker/projector/saga.

Q3  Is it genuine shared *mutable* state or an expensive immutable asset?
      → Allowed, but ONLY with a one-line justification comment plus
        // ast-grep-ignore: arc-non-di-container on the same item.
        Ask first whether unique ownership, a channel, or a kameo actor is
        simpler. Shared mutable state is a design decision, never a default.

Q4  Anything else — Arc<Vec<T>>, Arc<String>, Arc<Box<T>>, Rc<T>?
      → Forbidden. Box<[T]> / String / plain T plus a move or a borrow.
```

- **`crates/core` is `Arc`-free today** (no `Arc`/`Rc`/`RefCell` type in
  `crates/core/src`): the last one left with issue #1003, when `DomainError`
  stopped carrying its `LlmCallUsage` ledger in `Option<Arc<Vec<_>>>`. Keep it
  that way — `core` is pure domain logic, not shared runtime state.
- **Allowed with justification (Q3):** `Arc<Atomic*>`/`Arc<Mutex<_>>`/
  `Arc<RwLock<_>>` for real cross-task state, `OnceLock<Arc<FluentResource>>`
  caches (`crates/api/src/problems/locale.rs`), and a buffer handed to
  `spawn_blocking` (`Arc<[u8]>`, `crates/infra/src/ai/pdf_inspector.rs` — a
  refcounted *slice*, which the rule explicitly allows; `Arc<Vec<u8>>` would not pass).
  State the *why*: the `arc-non-di-container` ast-grep rule
  (`backend/rules/arc-non-di-container.yml`, issue #1001) enforces exactly this
  shape — an unjustified `Arc<Vec<T>>`/`Arc<String>`/`Arc<HashMap<…>>`/
  `Arc<Option<…>>`/`Arc<Mutex<…>>`/`Arc<RwLock<…>>`/`Arc<Atomic*>>` fails CI, and
  the justification above the line is what the rule asks you to write. `core`
  additionally has `backend/rules/no-arc-in-core.yml`, so no `Arc`/`Rc` at all.
- **Always write `Arc::clone(&x)`**, never `x.clone()`, when `x: Arc<T>`
  (Google Rust Style Guide): the explicit form separates a refcount bump from a
  deep clone at review time. The tree already does (`182 × Arc::clone(` against
  `904 × .clone()` in `crates/{infra,api}`).

## 2. Ownership & borrowing (Google Rust Style Guide)

- **Borrow instead of `.clone()`.** Never add a `.clone()` to silence the borrow
  checker — restructure lifetimes/ownership first; an unavoidable clone is
  called out in review, not smuggled in. An owned `String`/`Vec<T>` parameter
  the callee only reads is a bug in the signature, not a safety net.
- **Accept the flexible borrowed type** in signatures: `&str` (not `&String`),
  `&[T]` (not `&Vec<T>`), `&T` (not `&Box<T>`), `Option<&T>` (not `&Option<T>`).
  Callers pass `s.as_deref()`/the slice and stay allocation-free.
- **Iteration inputs:** `impl IntoIterator<Item = T>` for read-only iteration
  arguments; `impl Iterator<Item = &T>` (or `&[T]`) for internal returns when
  callers do not need an owned `Vec<T>`. Return `Vec<T>` only where the caller
  stores or sorts it.
- **`Cow<'_, str>`** when the common path borrows and only a transformation
  allocates.

## 3. Types, traits & module hygiene (Google + Rust API Guidelines)

- **Newtypes over bare primitives** for domain identity and semantics —
  `ProjectId`, `SeasonId`, `LexicalSortKey`. Two exchangeable `String`/`Uuid`
  parameters are a latent bug.
- **Explicit enums over `bool` parameters** in public/crate APIs: `bool` at a
  call site is unreadable and grows a third state badly.
- **Named structs over non-newtype tuple structs**, except a deliberate newtype
  where `.0` access is the point.
- **Implement the standard traits** — `From`/`TryFrom`, `Default`, `Display`,
  `AsRef`, `FromStr` — over ad-hoc `to_x()`/`x_from_y()` methods; prefer
  `#[derive(...)]` where it fits.
- **Generics over `dyn Trait` in domain/library code**; reserve `dyn` for the
  port boundaries where Poor Man's DI needs a trait object.
- **No glob imports** (`use foo::*;`) in production modules. Two permitted
  shapes: `use super::*;` inside an inline `#[cfg(test)] mod tests`, and
  `use Enum::*;` inside a focused method/match over that enum.

## 4. Modern Rust & lint discipline (Microsoft Pragmatic Rust Guidelines, Rust 2024)

- **`#[expect(lint, reason = "...")]` over `#[allow(lint)]`**: an `expect` that
  stops firing is itself a warning, so stale suppressions surface. The `reason`
  is enforced by the compiler **once the test-tree slice of #1004 lands**, which
  is the slice that turns `clippy::allow_attributes` and
  `clippy::allow_attributes_without_reason` to `deny` in
  `[workspace.lints.clippy]`; that pair cannot flip while any outer `#[allow]`
  is left in the tree, and removing them is exactly what the production-source
  migration does first. Until then the `expect` form is the review rule, not a
  build failure. This includes the
  panic/`unsafe` family: the shipped form is
  `#[expect(clippy::unwrap_used, reason = "const-time construction from a
  known-valid literal")]`, and a migration that finds the lint no longer firing
  **deletes** the attribute instead of falling back to `#[allow]`. Two shapes
  stay `#[allow]`, both deliberate: an inner `#![allow(...)]` (crate- or
  module-level, which `allow_attributes` does not police) and a
  `cfg`-conditional gate such as `#![cfg_attr(test, allow(...))]` — both carry a
  `reason = "..."` too. While the lint pair is still off, the enforced backstop
  against a reintroduced bare outer `#[allow]` is
  `backend/rules/allow-panic-lint-justification.yml` (panic/`unsafe` family
  only); once the pair is `deny`, a bare outer `#[allow]` is a build error
  anywhere and that rule is the narrower second line of defence.
- **`clippy::pedantic` is enabled** (`warn`; CI's `-D warnings` makes it an
  error) with a curated allow-list in `backend/Cargo.toml` — see the block
  "Curated `clippy::pedantic` baseline (issue #1004)". The policy is one of two,
  never a third: **fix it** when the finding is a real idiom
  (`map_unwrap_or`, `unnecessary_literal_bound`, `needless_pass_by_value`,
  `manual_let_else`, `uninlined_format_args`,
  `redundant_closure_for_method_calls`, `implicit_clone`,
  `cloned_instead_of_copied`, …), or **add it to the allow-list with a one-line
  reason** when it is a documentation-style preference (`doc_markdown`,
  `must_use_candidate`), a wire-contract shape the OpenAPI artefact owns
  (`option_option`, `struct_excessive_bools`), or a convention the backend
  applies on purpose (uniform `r#"…"#` SQL literals, `HashMap<K, ()>` sets).
  Per-item `#[expect]` farms for a lint that fires twice per file are the wrong
  answer, and a DTO must never be reshaped for a style lint (ADR-006).
- **No raw `std::thread::spawn`** in async backend code — `spawn_blocking` for
  blocking work (CPU-bound parsing, sync IO), `tokio::spawn` for tasks, a kameo
  actor for a supervised long-running worker.
- **Workspace overrides that beat generic Rust habits:**
  - Time: `jiff` (`Timestamp`, `civil::Date`, `SignedDuration`), never `chrono`
    (ADR-040, issue #929); DB binding/decoding via `infra::db_time`.
  - Errors: `DomainError` + the `problem_codes!` registry (ADR-031) — no ad-hoc
    `anyhow` in `core` or in HTTP handlers, no `format!` client text in `core`.
  - IDs: UUIDv7 only, `Uuid::now_v7()` — never UUIDv4.

## 5. Before/after from this repository

**A. A domain value owns its payload (`crates/core/src/error.rs`, issue #1003).**

```rust
// before — shared ownership on a uniquely owned error value, in crates/core
usage: Option<Arc<Vec<LlmCallUsage>>>,

// after — one heap allocation, no refcount, no `Arc` in core
usage: Option<Box<[LlmCallUsage]>>,
```

The trade was explicit: the enum grew 56 → 64 bytes on a 64-bit target (fat
pointer where the `Arc` pointer was thin), pinned by
`crates/core/tests/error_billed_usage.rs`.

**B. Refcount bumps are spelled out (`crates/infra/src/reporting/typst_renderer.rs`).**

```rust
// before — ambiguous at a glance: deep clone or refcount bump?
let fonts = self.fonts.clone();

// after — obviously cheap; `self.fonts: Arc<FontSet>` for spawn_blocking
let fonts = Arc::clone(&self.fonts);
```

**C. Flexible borrowed input (`crates/infra/src/queries/ai_config.rs`).**

```rust
// before — forces callers to hold a `String`
fn resolve_prompt(stored: Option<&String>, kind: &DocumentKind) -> Result<String, DomainError>

// after — callers pass `value.as_deref()`; no allocation either side
fn resolve_prompt(stored: Option<&str>, kind: &DocumentKind) -> Result<String, DomainError>
```
