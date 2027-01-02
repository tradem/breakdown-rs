---
description: CI guardrails - ast-grep rule set, guardrail jobs and rule editing guidance.
applyTo:
  - "rules/**"
  - "rules-tests/**"
  - "scripts/**"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3 (neuralwatt) -->

# Mechanical Guardrails (CI) — detail


- **Mechanical Guardrails (CI):** The `architecture-checks.yml` workflow enforces the
  write-side CQRS boundary (`cqrs-boundary` job: no `find_by_id` in
  `crates/infra/src/event_store/` + `**/sagas/`, via the AST-based ast-grep rule
  `backend/rules/cqrs-boundary.yml`; `// ast-grep-ignore: cqrs-boundary` for non-audit
  reads) and blocks test-only helpers in production api code (`test-shim-leak` job:
  `test_profile`/`aggressive_*`/`spawn_*_with_config` without
  `ProjectorFlushConfig::default()`, via `backend/rules/test-shim-leak.yml`) — issue #148.
  The `no-string-interpolation-sql` job runs the ast-grep rule
  `backend/rules/no-string-interpolation-sql.yml` (issue #1194) over every production
  `crates/**/src/**` file (test files excluded): no `format!` or `+` in the SQL argument of
  `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar`, including turbofish call shapes.
  The `schema-ownership` job runs the ast-grep rule
  `backend/rules/schema-ownership.yml` (issue #1195) over every production
  `crates/**/src/**` file (test files excluded): SQL may only name an
  `ai_import`, `event_store` or `report_ops` table from the schema's owner
  modules (`crates/infra/src/ai/` + `projectors/ai_config.rs`,
  `crates/infra/src/reporting/`, `crates/infra/src/pg_event_store/` +
  `crates/infra/src/pg_projectors/`). The owner map lives in the rule's
  `metadata.owner_paths` and is applied by `devtool check-schema-ownership`
  (`task rust:schema-ownership`, also run by the pre-commit hook), because
  ast-grep's `ignores` is file-scoped for one rule and cannot express
  per-schema ownership; `crates/infra/src/queries/` and
  `crates/infra/src/dev_reset/` are path-allowlisted for every schema, as are
  the documented exception files (`projectors/shooting_day.rs`,
  `photo/sagas/mod.rs`, `api/src/composition.rs`).
  The `error-hygiene` job additionally enforces, on all production `crates/*/src` files
  (test modules excluded), that no fallible result is discarded with `let _ = <call>`
  (`backend/rules/discard-result.yml`) and that `*_for_test` helpers are gated behind
  `#[cfg(feature = "test-support")]` (`backend/rules/test-helper-gate.yml`) — issue #165
  review lessons. All rules accept an explicit `// ast-grep-ignore: <rule-id>` suppression
  with a justification comment — except `problem-code-registry`, which is
  deliberately non-suppressible: the shared checker rejects any
  `ast-grep-ignore: problem-code-registry` directive, because a suppressed
  standalone declaration would compile unregistered (issue #232). The
  "with a justification comment" half is itself enforced since issue #1185 by
  `devtool check-ignore-justification` (`task rust:ignore-justification`, a step of
  the `error-hygiene` job, also run by the pre-commit hook): every directive in a
  production `crates/*/src` file fails unless a `//` justification comment (real
  text, not itself a directive) sits on the directly preceding line — or, for a
  trailing directive, in the contiguous comment block directly above its statement
  (the walk is delimiter-aware, so a standalone `)` of a multi-line call keeps the
  statement open, and it stops at a blank line, a `;`/`,``/`{`/`}`-terminated line
  at nesting depth 0, or the `{` of an enclosing block — a justification is never
  borrowed from the previous statement, an enclosing block or a sibling struct
  field). A bare directive — `// ast-grep-ignore` without a rule id suppresses
  *every* rule, counted under `all` — a blank `//` above it and a justification
  separated by a block boundary are all rejected; the checker also prints the
  suppression count per rule so a growing waiver list stays visible in the log.
  The scan lexes Rust first (line/block/doc comments, raw strings, char literals),
  so a `//` inside a string literal is not a directive and a comment-shaped line
  inside a multi-line string is not a justification. It
  is a text checker rather than an ast-grep rule because ast-grep suppression is
  line-based while its relational rules only reach sibling *nodes*: for the
  trailing form `.call() // ast-grep-ignore: x` the previous sibling is a code
  token, never the previous source line, and a comment's parent kind does not
  distinguish a standalone from a trailing directive. The
  `problem-code-registry` job (issue #232) runs the
  shared, syntax-aware scanner `devtool check-problem-code-registry` (`task dev:check-problem-code-registry`)
  (rule `backend/rules/problem-code-registry.yml`, rule tests in
  `backend/rules-tests/`): every `pub const …: ProblemCode` must be declared
  through the `problem_codes!` macro in `error_registry.rs` — a standalone
  declaration compiles but is never registered. The `backend/git-hooks/pre-commit`
  hook mirrors these guardrails on staged files (warning only if ast-grep is not
  installed; CI remains the authoritative gate).
  Two further steps in the same `error-hygiene` job enforce the `Arc<T>` doctrine of
  `backend/AGENTS.md` §1 (issue #1001): `backend/rules/no-arc-in-core.yml` rejects any
  `Arc`/`Rc` in production `crates/core/src` files (the domain core uses unique ownership,
  borrowing or `Box<[T]>`; `crates/core/clippy.toml` bans them at compile time as well), and
  `backend/rules/arc-non-di-container.yml` rejects an `Arc` around a plain container in
  production `crates/infra/src` + `crates/api/src` files — `Arc<Vec<T>>`, `Arc<String>`,
  `Arc<HashMap<…>>`/`BTreeMap`/`HashSet`/`BTreeSet`, `Arc<Option<…>>`, `Arc<Mutex<…>>`,
  `Arc<RwLock<…>>`, `Arc<Atomic*>` — because in the adapter layers `Arc<T>` means *Poor
  Man's DI* (`Arc<dyn Port>`, a composition-root service handle, an immutable asset). The
  inner head decides: `Arc<dyn …>`, `Arc<RedisClient>`, `Arc<FontSet>`, `Arc<V>` and other
  handle structs never match — neither does a qualified spelling of a container
  (`std::vec::Vec`, `std::string::String`, `std::collections::hash_map::HashMap`,
  `core::sync::atomic::AtomicUsize`, `tokio::sync::RwLock`, …), and the atomic list is the
  complete standard set (`AtomicU8`, `AtomicPtr`, …). The rule also follows inference:
  `Arc::new(Mutex::new(0))`, `Arc::new(std::sync::Mutex::new(HashMap::new()))`,
  `Arc::new(vec![…])`, `Arc::new(String::from(…))` and `Arc::from(<container>::from(…))` are
  the same `Arc<container>` with nothing annotated, while service construction stays
  accepted (`Arc::new(Service::new())`, `Arc::new(Semaphore::new(4))`). Not modelled by
  design: a container reached by a method call other than `new`/`from`/`with_capacity`
  (`Arc::new(x.to_string())`) or through a type alias — that needs type information.
  `rc_buffer` sees only the `Arc<Vec<_>>`/`Arc<String>` shapes, so an aliased
  `Mutex`/`RwLock`/atomic stays outside *both* gates and is a review item (CodeRabbit
  review, PR #1053). Genuine shared mutable state or a cached immutable map is
  permitted only with a justification comment immediately above plus
  `// ast-grep-ignore: arc-non-di-container` on the declaration line — the same escape-hatch
  convention as `cqrs-boundary`. Both rules are syntax-level (they catch the container
  shapes Clippy's `rc_buffer` cannot see), and both exclude test code: the scan's `find`
  skips `*_tests.rs` / `*_test.rs` / `test_helpers.rs` / `tests.rs` and the
  `tests`/`test_helpers` directories, while inline test code is excluded structurally inside
  the rules — any item kind a `cfg` attribute can gate (`mod`, `fn`, `impl`, and a directly
  gated `struct`/`enum`/`static`/`const`/`use`/`type`), and only where the gate *requires*
  `test`: `cfg(test)` and `all(…)` with `test` as one of its own elements — after zero or
  more whole elements, each either a group (`any(…)`, `not(…)`) or a plain
  `key = "value"` — exclude the item, while `cfg(any(test, …))`, `cfg(all(any(test, …)))`,
  `cfg(all(any(feature = "x", test)))` and `cfg(feature = "test-support")` stay in scope
  because they also compile in a non-test build. Two look-alikes never count: a feature
  *name* containing "test" (`feature = "test-support"`) and a `test` inside a nested group
  — neither is a predicate of the list. `cfg_attr(…)` never counts either, because it may
  expand to nothing. The look-back reaches three attributes *between* the gate and the item
  — the limit is that distance, not the length of the attribute run — and every skipped
  sibling must itself be an attribute, so the look-back can never cross into a preceding
  declaration; a gate further above is not seen and the item is reported (a `#[cfg(test)] mod tests;` gate lives in the parent file, which is why the
  bare `tests.rs` needs the path exclusion). A final
  `error-hygiene` step runs the whole `ast-grep test -c sgconfig.yml -t rules-tests` suite
  (each rule's `valid` /
  `invalid` cases plus the checked-in snapshot baselines in
  `backend/rules-tests/__snapshots__/`), so a later edit cannot silently weaken or
  over-match a rule. The pinned ast-grep version lives in every install step of
  `architecture-checks.yml` (0.51.3, SHA-256-verified zip — keep all of them in lockstep and
  match it locally, otherwise snapshot formatting drifts).
  The `rust-security-ast-grep` job (Layer 9, issue #262) enforces two Rust
  security rules on all production `crates/*/src` files: no reqwest TLS bypass
  (`danger_accept_invalid_certs/hostnames(...)` with anything but the literal
  `false` — consts/variables/expressions are rejected fail-closed; CWE-295;
  ADR-024 mandates rustls + pinned root CAs) via
  `backend/rules/reqwest-no-dangerous-tls.yml`, and no hardcoded HTTP auth
  credentials (`.basic_auth`/`.bearer_auth` with an inline ordinary or raw
  string literal — CWE-798, complements the gitleaks text scan structurally)
  via `backend/rules/reqwest-no-hardcoded-auth.yml`. Both are vendored from
  [`coderabbitai/ast-grep-essentials`](https://github.com/coderabbitai/ast-grep-essentials)
  (upstream ids `reqwest-accept-invalid-rust` and
  `secrets-reqwest-hardcoded-auth-rust`, generalized to receiver-agnostic
  matching and re-severity'd to `error`) with provenance documented in the rule
  headers. Of the collection's 8 Rust security rules the remaining six are
  deliberately **not** vendored and should not be re-proposed without cause:
  the sqlx-builder pair (`empty-password-rust`, `hardcoded-password-rust`) does
  not even parse under ast-grep 0.45.0 (reserved characters in utility ids) and
  targets the `*ConnectOptions` builder API we do not use (`DATABASE_URL` via
  `PgPoolOptions` only); the `postgres`/`tokio-postgres` password rules target
  crates absent from the stack; and `ssl-verify-none-rust` targets `openssl`,
  which we never link (rustls exclusively). Revisit individually if one of these
  dependencies is ever introduced.
