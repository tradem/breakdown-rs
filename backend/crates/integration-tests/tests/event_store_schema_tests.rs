// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! ADR-044 (issue #1143): schema contract for the PostgreSQL event store.
//!
//! These tests apply the real migrations as `breakdown_migrator` after running
//! the production bootstrap script, then assert:
//!
//!   * the `event_store` tables and the `read_models` view exist and the view
//!     returns only wrapped, unarchived shooting days;
//!   * a duplicate `(stream_id, stream_version)` raises SQLSTATE `23505`;
//!   * a duplicate `event_id` raises SQLSTATE `23505`;
//!   * a non-JSON or non-object `payload` is rejected with SQLSTATE `23514`,
//!     while valid JSON objects (including `\\u0000` escapes) are accepted;
//!   * `breakdown_app` cannot `UPDATE` or `DELETE` rows in
//!     `event_store.es_events` (append-only event log enforced by the migration);
//!   * `breakdown_app` can use the mutable event-store tables and the derived
//!     view, and the down migration preserves a non-empty `read_models` schema
//!     while dropping an empty one;
//!   * re-running the production bootstrap preserves both append-only
//!     restrictions and reconciles the explicit event-store grants.
//!
//! Each test starts a fresh Postgres container.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test binary: unwrap/expect/panic are the assertion mechanism, AGENTS.md §3"
)]

mod fixtures;

use anyhow::{Context, Result, bail};
use testcontainers::runners::AsyncRunner;
use testcontainers_modules::postgres::Postgres as PostgresImage;
use uuid::Uuid;

/// Create the two roles, prepare the public schema, then run the production
/// bootstrap script (`02_grant_app_permissions.sql`) as superuser. The script
/// creates the `event_store`/`read_models` schemas and their default
/// privileges before the migrations run, matching the documented deploy order.
async fn setup_roles(pool: &sqlx::PgPool) -> Result<()> {
    sqlx::query(
        r#"
        DO $$
        BEGIN
            IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'breakdown_migrator') THEN
                CREATE ROLE breakdown_migrator WITH LOGIN PASSWORD 'breakdown_migrator' CREATEDB;
            END IF;
            IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'breakdown_app') THEN
                CREATE ROLE breakdown_app WITH LOGIN PASSWORD 'breakdown_app';
            END IF;
        END
        $$;
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query("GRANT CREATE ON DATABASE postgres TO breakdown_migrator")
        .execute(pool)
        .await?;
    sqlx::query("ALTER SCHEMA public OWNER TO breakdown_migrator")
        .execute(pool)
        .await?;
    sqlx::query("REVOKE CREATE ON SCHEMA public FROM PUBLIC")
        .execute(pool)
        .await?;

    sqlx::raw_sql(include_str!(
        "../../infra/bootstrap/02_grant_app_permissions.sql"
    ))
    .execute(pool)
    .await
    .context("apply bootstrap grant script")?;

    Ok(())
}

/// Start a role-separated Postgres container, run migrations as the migrator,
/// apply the post-migration audit REVOKE (mirroring `composition.rs`), and
/// return pools for migrator and app roles. The event-store append-only
/// REVOKE is deliberately NOT applied here: the migration itself must enforce it
/// so the table is never usable with UPDATE/DELETE after commit.
async fn spawn_role_separated_postgres() -> Result<(
    sqlx::PgPool,                                  // migrator_pool (breakdown_migrator)
    sqlx::PgPool,                                  // app_pool (breakdown_app)
    sqlx::PgPool,                                  // super_pool (postgres)
    testcontainers::ContainerAsync<PostgresImage>, // container guard
)> {
    let image = fixtures::build_postgres_container_request();
    let container = image.start().await?;
    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(5432).await?;

    let super_url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let super_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&super_url)
        .await?;
    sqlx::query("SELECT 1").fetch_one(&super_pool).await?;

    setup_roles(&super_pool).await.context("setup roles")?;

    let migrator_url =
        format!("postgres://breakdown_migrator:breakdown_migrator@{host}:{port}/postgres");
    let migrator_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&migrator_url)
        .await?;
    sqlx::migrate!("../infra/migrations")
        .run(&migrator_pool)
        .await
        .context("run migrations as breakdown_migrator")?;

    // Mirror composition.rs post-migration audit hardening. The event-store
    // hardening is asserted as a migration-time invariant by the tests below.
    sqlx::query("REVOKE UPDATE, DELETE ON projection_audit FROM breakdown_app")
        .execute(&migrator_pool)
        .await
        .context("revoke UPDATE/DELETE on audit table")?;

    let app_url = format!("postgres://breakdown_app:breakdown_app@{host}:{port}/postgres");
    let app_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&app_url)
        .await?;

    Ok((migrator_pool, app_pool, super_pool, container))
}

async fn insert_stream(pool: &sqlx::PgPool, stream_id: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO event_store.es_streams (stream_id, category, current_version) \
         VALUES ($1, 'test', 0)",
    )
    .bind(stream_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_event(
    pool: &sqlx::PgPool,
    event_id: Uuid,
    stream_id: &str,
    stream_version: i64,
) -> Result<(), sqlx::Error> {
    insert_event_with_payload(
        pool,
        event_id,
        stream_id,
        stream_version,
        br#"{"test":true}"#,
    )
    .await
}

async fn insert_event_with_payload(
    pool: &sqlx::PgPool,
    event_id: Uuid,
    stream_id: &str,
    stream_version: i64,
    payload: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO event_store.es_events
            (event_id, stream_id, stream_version, category, event_type, payload, metadata)
        VALUES ($1, $2, $3, 'test', 'TestEvent', $4, $5)
        "#,
    )
    .bind(event_id)
    .bind(stream_id)
    .bind(stream_version)
    .bind(payload)
    .bind(serde_json::json!({"test": true}))
    .execute(pool)
    .await
    .map(|_| ())
}

fn sqlstate(err: &sqlx::Error) -> Option<String> {
    err.as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .map(std::borrow::Cow::into_owned)
}

/// Insert three shooting days and assert the derived view exposes only the
/// wrapped, unarchived one. Also confirms the app role can read the view.
async fn seed_shooting_days(pool: &sqlx::PgPool) -> Result<(Uuid, Uuid, Uuid)> {
    let wrapped_unarchived = Uuid::now_v7();
    let wrapped_archived = Uuid::now_v7();
    let unwrapped_unarchived = Uuid::now_v7();

    for (id, archived, wrapped) in [
        (wrapped_unarchived, false, true),
        (wrapped_archived, true, true),
        (unwrapped_unarchived, false, false),
    ] {
        sqlx::query(
            r#"
            INSERT INTO projection_shooting_day
                (id, episode_id, label, order_key, date, source, archived, version,
                 updated_at, wrapped_at)
            VALUES ($1, $2, NULL, $3, CURRENT_DATE, '{"Manual":null}'::jsonb, $4, 1,
                    now(), CASE WHEN $5 THEN now() ELSE NULL END)
            "#,
        )
        .bind(id)
        .bind(Uuid::now_v7())
        .bind(id.simple().to_string())
        .bind(archived)
        .bind(wrapped)
        .execute(pool)
        .await?;
    }

    Ok((wrapped_unarchived, wrapped_archived, unwrapped_unarchived))
}

#[tokio::test]
async fn migrations_create_event_store_tables_and_read_models_view() -> Result<()> {
    let (migrator, app, _super, _container) = spawn_role_separated_postgres().await?;

    for table in [
        "event_store.es_streams",
        "event_store.es_events",
        "event_store.es_events_global_position_seq",
        "event_store.es_checkpoints",
        "event_store.es_uniqueness_claims",
        "read_models.v_unarchived_wrapped_shooting_days",
    ] {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&migrator)
            .await?;
        assert!(present, "{table} must exist after migrations");
    }

    let (wrapped_unarchived, _, _) = seed_shooting_days(&migrator).await?;

    let visible: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM read_models.v_unarchived_wrapped_shooting_days")
            .fetch_all(&app)
            .await
            .context("breakdown_app must be able to read the derived view")?;

    assert_eq!(visible, vec![wrapped_unarchived]);

    Ok(())
}

#[tokio::test]
async fn duplicate_stream_version_raises_unique_violation() -> Result<()> {
    let (migrator, _app, _super, _container) = spawn_role_separated_postgres().await?;

    insert_stream(&migrator, "stream-dup-version").await?;
    insert_event(&migrator, Uuid::now_v7(), "stream-dup-version", 1).await?;

    let result = insert_event(&migrator, Uuid::now_v7(), "stream-dup-version", 1).await;

    let Err(err) = result else {
        bail!("duplicate (stream_id, stream_version) must be rejected");
    };
    assert_eq!(sqlstate(&err).as_deref(), Some("23505"));

    Ok(())
}

#[tokio::test]
async fn duplicate_event_id_raises_unique_violation() -> Result<()> {
    let (migrator, _app, _super, _container) = spawn_role_separated_postgres().await?;

    let event_id = Uuid::now_v7();
    insert_stream(&migrator, "stream-event-id-a").await?;
    insert_stream(&migrator, "stream-event-id-b").await?;

    insert_event(&migrator, event_id, "stream-event-id-a", 1).await?;

    let result = insert_event(&migrator, event_id, "stream-event-id-b", 1).await;

    let Err(err) = result else {
        bail!("duplicate event_id must be rejected");
    };
    assert_eq!(sqlstate(&err).as_deref(), Some("23505"));

    Ok(())
}

#[tokio::test]
async fn non_json_or_non_object_payload_is_rejected() -> Result<()> {
    let (migrator, _app, _super, _container) = spawn_role_separated_postgres().await?;

    insert_stream(&migrator, "stream-payload-check").await?;

    // Invalid UTF-8 / not JSON at all.
    let garbage = insert_event_with_payload(
        &migrator,
        Uuid::now_v7(),
        "stream-payload-check",
        1,
        &[0x00, 0xff],
    )
    .await;
    let Err(garbage_err) = garbage else {
        bail!("non-JSON payload bytes must be rejected");
    };
    assert_eq!(sqlstate(&garbage_err).as_deref(), Some("23514"));

    // Valid JSON, but not an object (domain events serialize as JSON objects).
    let array = insert_event_with_payload(
        &migrator,
        Uuid::now_v7(),
        "stream-payload-check",
        2,
        b"[1,2,3]",
    )
    .await;
    let Err(array_err) = array else {
        bail!("JSON array payload must be rejected");
    };
    assert_eq!(sqlstate(&array_err).as_deref(), Some("23514"));

    // A valid JSON object is accepted.
    insert_event_with_payload(
        &migrator,
        Uuid::now_v7(),
        "stream-payload-check",
        3,
        br#"{"ok":true}"#,
    )
    .await
    .context("a JSON object payload must be accepted")?;

    // Valid JSON object containing a NUL escape: PostgreSQL's JSONB type rejects
    // it, but the BYTEA payload must still accept syntactically valid JSON.
    insert_event_with_payload(
        &migrator,
        Uuid::now_v7(),
        "stream-payload-check",
        4,
        br#"{"value":"\u0000"}"#,
    )
    .await
    .context("a JSON object with a NUL escape must be accepted")?;

    Ok(())
}

#[tokio::test]
async fn app_role_can_use_mutable_event_store_tables() -> Result<()> {
    let (_migrator, app, _super, _container) = spawn_role_separated_postgres().await?;

    insert_stream(&app, "stream-mutable-grants").await?;
    sqlx::query("UPDATE event_store.es_streams SET current_version = 1 WHERE stream_id = $1")
        .bind("stream-mutable-grants")
        .execute(&app)
        .await
        .context("breakdown_app must be able to update es_streams")?;

    sqlx::query(
        "INSERT INTO event_store.es_checkpoints (projector_name, last_global_position) \
         VALUES ('test-projector', 0)",
    )
    .execute(&app)
    .await
    .context("breakdown_app must be able to insert es_checkpoints")?;
    sqlx::query(
        "UPDATE event_store.es_checkpoints SET last_global_position = 1 \
         WHERE projector_name = 'test-projector'",
    )
    .execute(&app)
    .await
    .context("breakdown_app must be able to update es_checkpoints")?;

    let claim_key = "claim-mutable-grants";
    sqlx::query(
        "INSERT INTO event_store.es_uniqueness_claims \
             (claim_key, claim_kind, aggregate_id) \
         VALUES ($1, 'test', $2)",
    )
    .bind(claim_key)
    .bind(Uuid::now_v7())
    .execute(&app)
    .await
    .context("breakdown_app must be able to insert es_uniqueness_claims")?;
    sqlx::query("DELETE FROM event_store.es_uniqueness_claims WHERE claim_key = $1")
        .bind(claim_key)
        .execute(&app)
        .await
        .context("breakdown_app must be able to delete es_uniqueness_claims")?;

    Ok(())
}

#[tokio::test]
async fn down_migration_keeps_non_empty_read_models_schema() -> Result<()> {
    let (migrator, _app, _super, _container) = spawn_role_separated_postgres().await?;

    sqlx::query("CREATE VIEW read_models.v_other_view AS SELECT 1 AS id")
        .execute(&migrator)
        .await
        .context("create unrelated read_models object")?;

    sqlx::raw_sql(include_str!(
        "../../infra/migrations/20261217000001_postgresql_event_store.down.sql"
    ))
    .execute(&migrator)
    .await
    .context("run down migration")?;

    let other_view_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('read_models.v_other_view') IS NOT NULL")
            .fetch_one(&migrator)
            .await?;
    assert!(
        other_view_exists,
        "down migration must preserve a non-empty read_models schema"
    );

    let event_store_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('event_store.es_events') IS NOT NULL")
            .fetch_one(&migrator)
            .await?;
    assert!(!event_store_exists, "down migration must drop event_store");

    Ok(())
}

#[tokio::test]
async fn down_migration_drops_empty_read_models_schema() -> Result<()> {
    let (migrator, _app, _super, _container) = spawn_role_separated_postgres().await?;

    sqlx::raw_sql(include_str!(
        "../../infra/migrations/20261217000001_postgresql_event_store.down.sql"
    ))
    .execute(&migrator)
    .await
    .context("run down migration")?;

    let read_models_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'read_models')",
    )
    .fetch_one(&migrator)
    .await?;
    assert!(
        !read_models_exists,
        "down migration must drop an empty read_models schema"
    );

    Ok(())
}

#[tokio::test]
async fn bootstrap_rerun_preserves_restrictions_and_reconciles_grants() -> Result<()> {
    let (_migrator, _app, super_pool, _container) = spawn_role_separated_postgres().await?;

    // Re-running the production bootstrap on an already-migrated database must
    // restore the public-schema grants without re-opening the audit table, and
    // reconcile the explicit event-store grants/restrictions.
    sqlx::raw_sql(include_str!(
        "../../infra/bootstrap/02_grant_app_permissions.sql"
    ))
    .execute(&super_pool)
    .await
    .context("re-run bootstrap grant script")?;

    for (table, privilege, expected) in [
        ("projection_audit", "UPDATE", false),
        ("projection_audit", "DELETE", false),
        ("event_store.es_events", "UPDATE", false),
        ("event_store.es_events", "DELETE", false),
        ("event_store.es_streams", "UPDATE", true),
        ("event_store.es_checkpoints", "UPDATE", true),
        ("event_store.es_uniqueness_claims", "DELETE", true),
        (
            "read_models.v_unarchived_wrapped_shooting_days",
            "SELECT",
            true,
        ),
    ] {
        let allowed: bool =
            sqlx::query_scalar("SELECT has_table_privilege('breakdown_app', $1, $2)")
                .bind(table)
                .bind(privilege)
                .fetch_one(&super_pool)
                .await?;
        assert_eq!(
            allowed, expected,
            "breakdown_app {privilege} on {table} after bootstrap rerun"
        );
    }

    Ok(())
}

#[tokio::test]
async fn app_role_cannot_update_or_delete_event_rows() -> Result<()> {
    let (_migrator, app, _super, _container) = spawn_role_separated_postgres().await?;

    let event_id = Uuid::now_v7();
    insert_stream(&app, "stream-append-only").await?;
    insert_event(&app, event_id, "stream-append-only", 1)
        .await
        .context("breakdown_app must be able to append events")?;

    let update_result =
        sqlx::query("UPDATE event_store.es_events SET event_type = 'Hacked' WHERE event_id = $1")
            .bind(event_id)
            .execute(&app)
            .await;
    let Err(update_err) = update_result else {
        bail!("UPDATE on event_store.es_events must be denied for breakdown_app");
    };
    assert_eq!(sqlstate(&update_err).as_deref(), Some("42501"));

    let delete_result = sqlx::query("DELETE FROM event_store.es_events WHERE event_id = $1")
        .bind(event_id)
        .execute(&app)
        .await;
    let Err(delete_err) = delete_result else {
        bail!("DELETE on event_store.es_events must be denied for breakdown_app");
    };
    assert_eq!(sqlstate(&delete_err).as_deref(), Some("42501"));

    Ok(())
}
