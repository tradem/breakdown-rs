// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "cfg-conditional by design: test code asserts with unwrap/expect/panic, the non-test build keeps them denied (AGENTS.md §3)"
    )
)]
#![cfg_attr(
    test,
    allow(
        clippy::print_stdout,
        clippy::print_stderr,
        clippy::dbg_macro,
        reason = "cfg-conditional by design: test output/eprintln/dbg are debugging aids, the non-test build keeps them denied"
    )
)]
//! # Infra – Infrastruktur-Implementierungen
//!
//! Enthält:
//! - **EventStore**-Integration (Postgres via `kameo_es`)
//! - **Projectors** (Read-Model-Updater)
//! - **sqlx**-Queries für Projection-Tabellen
//!
//! ## Architektur-Regeln
//! - Implementiert die Port-Traits aus `core`.
//! - Darf `sqlx`, `axum` etc. verwenden.
//!
//! ## Ordner-Struktur
//! - `event_store/` – EventStore-Adapter
//! - `projectors/`  – Event-Handler / Projectoren
//! - `queries/`     – sqlx-Read-Queries

/// The crate's own semantic version, captured at compile time from
/// `CARGO_PKG_VERSION` (issue #656: reported by `GET /v1/meta/versions`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod ai;
// ADR-040 (issue #929): the one jiff <-> sqlx bridge for `timestamptz`/`date`.
pub mod db_time;
// Issue #770: dev-only data reset (maintenance binary, never an HTTP route).
pub mod dev_reset;
pub mod event_store;
// ADR-044 (issue #1146): SierraDB -> PostgreSQL event-store backfill + verifier.
pub mod event_store_migration;
pub mod pg_event_store;
pub mod pg_projectors;
pub mod photo;
pub mod projectors;
pub mod queries;
pub mod reporting;
pub mod reservations;
// Issue #925: the one retry/classification core the provider call sites (and the
// projector supervisor, and the photo/report retry paths) share. Crate-internal
// on purpose — this is transport plumbing, not a port; `core` stays untouched.
pub(crate) mod retry;
pub mod sagas;
pub mod tasks;
pub mod tls;
pub mod vault;
