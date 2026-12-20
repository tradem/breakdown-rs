// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! `migrate_event_store` — the ADR-044 §5 SierraDB → PostgreSQL migration tool
//! (issue #1146).
//!
//! Two subcommands, both read-only against SierraDB:
//!
//! ```text
//! migrate_event_store backfill   # idempotent copy of every domain stream
//! migrate_event_store verify     # parity verifier, exit 1 on any mismatch
//! ```
//!
//! The engine lives in `infra::event_store_migration`; this binary only parses
//! the arguments, connects the two stores, renders the report and sets the exit
//! code. Runbook: `docs/operations/runbooks.md` → "Event Store Migration and
//! Blue-Green Cutover (ADR-044)".
//!
//! A CLI's output *is* its product, so `print_stdout`/`print_stderr` are allowed
//! here (the workspace denies them to keep server logs on `tracing`).

#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI-boundary binary: its progress output is the user interface, not server logging"
)]

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use infra::event_store_migration::{self, BackfillReport, VerifyReport};
use redis::Client as RedisClient;
use sqlx::postgres::PgPoolOptions;

const USAGE: &str = "\
migrate_event_store — SierraDB to PostgreSQL event-store backfill and verifier (ADR-044)

USAGE:
  migrate_event_store <backfill|verify>

SUBCOMMANDS:
  backfill   Copy every domain stream from SierraDB into event_store.es_streams /
             es_events (ON CONFLICT (event_id) DO NOTHING) and derive
             es_uniqueness_claims from the realized SeasonCreated, BlockCreated,
             EpisodeCreated and SceneShootPlanned events. Idempotent: re-running
             over an unchanged store inserts nothing. reservation-* bookkeeping
             streams are never copied.
  verify     Compare SierraDB and event_store per stream (identity, payload,
             metadata, recorded_at), compare the audit event_key sets of both
             stores and of projection_audit, compare the derived uniqueness
             claims with the stored rows, assert that every domain and audit
             projector caught up with the SierraDB partition tails, assert that
             no reservation-* stream was copied, compare the entity-owned
             projection_* row counts with the rows the backfilled events imply,
             and assert that every cross-aggregate reference holds a later
             global_position than its parent's create event. Exit code 1 on any
             mismatch.

ENVIRONMENT:
  DATABASE_URL               required. PostgreSQL DSN of the target database.
  SIERRADB_URL               required. SierraDB RESP3 DSN of the source store.
  SIERRADB_TLS_ROOT_CERT     optional. PEM root certificate to pin when SierraDB
                             is reached through the TLS sidecar (rediss://…).

The tool never writes to SierraDB, but it reads stream ids from the read model, so
a pass is a complete copy only when no writer is running and every projector has
caught up (`verify` checks that). Apply the PostgreSQL migrations first (booting
the API once does that). See the runbook for the four Blue-Green phases, the
cleared-store final pass and the rollback boundary.
";

/// Which subcommand was requested.
enum Command {
    Backfill,
    Verify,
}

fn parse_args() -> Result<Option<Command>> {
    let mut args = std::env::args().skip(1);
    let Some(first) = args.next() else {
        println!("{USAGE}");
        return Ok(None);
    };
    let command = match first.as_str() {
        "backfill" => Command::Backfill,
        "verify" => Command::Verify,
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            return Ok(None);
        }
        other => bail!("unknown subcommand {other:?}\n\n{USAGE}"),
    };
    if let Some(extra) = args.next() {
        bail!("unexpected argument {extra:?} after {first}\n\n{USAGE}");
    }
    Ok(Some(command))
}

fn render_backfill(report: &BackfillReport) -> String {
    format!(
        "backfill: {} domain stream(s) enumerated, {} event(s) read from SierraDB\n\
         backfill: {} event(s) inserted, {} already present (idempotent skip)\n\
         backfill: {} uniqueness claim(s) inserted, {} already present",
        report.streams,
        report.events_scanned,
        report.events_inserted,
        report.events_already_present,
        report.claims_inserted,
        report.claims_already_present
    )
}

fn render_verify(report: &VerifyReport) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    for check in &report.checks {
        let status = if check.passed() { "ok" } else { "MISMATCH" };
        // Writing into a `String` cannot fail.
        let _ = writeln!(out, "verify: [{status}] {} — {}", check.name, check.summary);
        for mismatch in &check.mismatches {
            let _ = writeln!(out, "verify:   - {mismatch}");
        }
    }
    let total = report.checks.len();
    let failures = report.failures();
    if failures == 0 {
        let _ = writeln!(out, "verify: all {total} check(s) passed");
    } else {
        let _ = writeln!(out, "verify: {failures} of {total} check(s) FAILED");
    }
    out
}

/// Connects the SierraDB link exactly like the composition root does: the
/// production sidecar speaks TLS on `rediss://…` with a pinned step-ca root,
/// the dev default is a plain `redis://…` RESP3 URL.
async fn connect_sierra(sierradb_url: String) -> Result<redis::aio::MultiplexedConnection> {
    let redis_client: Arc<RedisClient> = {
        let root_cert = infra::tls::root_cert_from_env("SIERRADB_TLS_ROOT_CERT")
            .map_err(|e| anyhow::anyhow!("invalid SIERRADB_TLS_ROOT_CERT: {e}"))?;
        match root_cert {
            Some(pem_path) => {
                let pem = std::fs::read(&pem_path).map_err(|e| {
                    anyhow::anyhow!(
                        "failed to read SIERRADB_TLS_ROOT_CERT {}: {e}",
                        pem_path.display()
                    )
                })?;
                Arc::new(RedisClient::build_with_tls(
                    sierradb_url,
                    redis::TlsCertificates {
                        client_tls: None,
                        root_cert: Some(pem),
                    },
                )?)
            }
            None => Arc::new(RedisClient::open(sierradb_url)?),
        }
    };
    Ok(redis_client.get_multiplexed_async_connection().await?)
}

#[tokio::main]
async fn main() -> Result<()> {
    let Some(command) = parse_args()? else {
        return Ok(());
    };

    // Logs go to stderr; the report is the stdout product.
    if let Err(error) = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init()
    {
        eprintln!("warning: tracing subscriber not installed: {error}");
    }

    let database_url = std::env::var("DATABASE_URL")
        .context("DATABASE_URL is required (PostgreSQL DSN of the target database)")?;
    let sierradb_url = std::env::var("SIERRADB_URL")
        .context("SIERRADB_URL is required (SierraDB RESP3 DSN of the source store)")?;

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&database_url)
        .await
        .context("connect PostgreSQL")?;
    let mut connection = connect_sierra(sierradb_url).await?;

    match command {
        Command::Backfill => {
            let report = event_store_migration::backfill(&mut connection, &pool)
                .await
                .context("event-store backfill failed")?;
            println!("{}", render_backfill(&report));
            Ok(())
        }
        Command::Verify => {
            let report = event_store_migration::verify(&mut connection, &pool)
                .await
                .context("event-store verification failed")?;
            println!("{}", render_verify(&report));
            if report.is_clean() {
                Ok(())
            } else {
                // Anyhow's `Err` from `main` exits with code 1 — the documented
                // signal that the two stores (or the read model) have diverged.
                bail!(
                    "verify found {} mismatched check(s) — do not cut over",
                    report.failures()
                );
            }
        }
    }
}
