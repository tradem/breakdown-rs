// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Ephemeral container fixtures shared by every test binary (issue #1045, 4a).
//!
//! These helpers used to live in `crates/integration-tests/tests/fixtures.rs`,
//! where only that crate's test binaries could reach them. The AI-import
//! acceptance harness has to live in `crates/api/tests/` (the `integration-tests`
//! crate may not depend on `api`, AGENTS.md §4) and needs the very same four
//! containers, so the fixtures moved here — the documented home for helpers
//! shared across test binaries — and `fixtures.rs` re-exports them unchanged.
//!
//! **Feature-gated (`containers`).** The module pulls `testcontainers`, `sqlx`,
//! `redis` and `infra`; gating it keeps `test_support`'s default build as cheap
//! as it was for the unit-test users (`crates/core` dev-depends on this crate).
//!
//! Provides ephemeral container helpers (`spawn_postgres`, `spawn_sierradb`,
//! `spawn_garage`, `spawn_vault`) and fixture structs (`TestApp`, `TestScene`,
//! `VaultFixture`) mirroring the former `infra::testing` API, so that Tier-1 to
//! Tier-4 tests can spin up real infrastructure deterministically.
//!
//! **Fresh, isolated, no dev stack.** Nothing here reads the developer's
//! `docker compose` stack or `.env.local`: every dependency is a container that
//! starts on a random host port and dies with its guard, which is what issue
//! #1045's "use fresh isolated infrastructure" asks for.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    reason = "test-support module: unwrap/expect/panic are the fixture's failure mechanism and a tolerated container-CLI answer is reported on stderr, AGENTS.md §3"
)]

use std::collections::HashMap;
use std::env;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use breakdown_core::error::DomainError;
use breakdown_core::photo::ports::PhotoRepository;
use breakdown_core::photo::views::PhotoView;
use breakdown_core::scene::ports::{SceneCommands, SceneRepository};
use breakdown_core::shared::PhotoId;
use infra::photo::repository::PhotoRepositoryImpl;
use infra::photo::storage::OpenDalPhotoStorage;
use redis::Client as RedisClient;
use sqlx::PgPool;
use testcontainers::core::{ContainerPort, ExecCommand, Mount, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ContainerRequest, Image, ImageExt, ReuseDirective};
use testcontainers_modules::hashicorp_vault::HashicorpVault;
use testcontainers_modules::postgres::Postgres as PostgresImage;

use kameo_es::command_service::CommandService;
use tempfile::NamedTempFile;

// ---------------------------------------------------------------------------
// Container helpers
// ---------------------------------------------------------------------------

/// Starts an ephemeral Postgres container and returns a configured pool.
pub async fn spawn_postgres() -> Result<(PgPool, ContainerAsync<PostgresImage>)> {
    spawn_postgres_with_connections(5).await
}

/// `spawn_postgres` with a caller-chosen connection ceiling. Multi-projector
/// round trips (e.g. the issue #706 shooting-day test: scene + shooting-day +
/// scene-shoot projectors, 2 workers each, plus the command-side gate) exceed
/// the 5-connection default while events are in flight.
pub async fn spawn_postgres_with_connections(
    max_connections: u32,
) -> Result<(PgPool, ContainerAsync<PostgresImage>)> {
    let (url, container) = spawn_postgres_url().await?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&url)
        .await?;

    sqlx::query("SELECT 1").fetch_one(&pool).await?;
    sqlx::migrate!("../infra/migrations").run(&pool).await?;

    Ok((pool, container))
}

/// Starts an ephemeral Postgres container and returns its connection URL only —
/// **no pool, no migrations**. For a consumer that composes its own pools and
/// migration step (the `api::composition::build_app` seam, issue #1045): it reads
/// `DATABASE_URL` and migrates itself, so a fixture-owned pool would be a second
/// connection budget and a second migration run.
pub async fn spawn_postgres_url() -> Result<(String, ContainerAsync<PostgresImage>)> {
    let request = build_postgres_container_request();
    let container = request.start().await?;

    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(5432).await?;
    let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");

    Ok((url, container))
}

/// Builds the Postgres container request.
///
/// Honors `POSTGRES_IMAGE` (the CI workflow exports and pre-pulls this exact
/// image with retries — e.g. `docker.io/postgres:16-alpine`), so the test
/// pull is a cache hit instead of a live Docker Hub dependency (the
/// transient "failed to pull the image ... bytes remaining on stream" CI
/// failure of this test was exactly that: the testcontainers-modules
/// default tag `11-alpine` was never pre-pulled). Repo prefix like
/// `docker.io/` is normalized away — the fixture keeps the module's default
/// `postgres` repository and overrides only the tag.
/// Local default is `postgres:16-alpine` (ADR-044 event-store migration).
pub fn build_postgres_container_request() -> ContainerRequest<PostgresImage> {
    let tag = env::var("POSTGRES_IMAGE").ok().and_then(|image| {
        let image = image.trim();
        let tag = image.rsplit(':').next()?;
        // The module default tag must stay overridable but sane; accept
        // anything that looks like a plain tag (no `/` → not a repo).
        (!tag.is_empty() && !tag.contains('/') && image.contains(':')).then(|| tag.to_owned())
    });

    let image = PostgresImage::default();

    let base = if env::var("TESTCONTAINERS_REUSE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        image.with_reuse(ReuseDirective::Always)
    } else {
        image.into()
    };
    let base = match tag {
        Some(tag) => base.with_tag(tag),
        // ADR-044 (issue #1147): the PostgreSQL event store migration uses the
        // SQL/JSON `IS JSON OBJECT` predicate, which requires PostgreSQL 16
        // (the module default `11-alpine` fails it). Keep the fixture aligned
        // with the CI image (`postgres:16-alpine`).
        None => base.with_tag("16-alpine"),
    };
    // Allow enough connections for many projectors to hold long-lived
    // transactions simultaneously + concurrent test queries.
    // The official Postgres image ignores POSTGRES_MAX_CONNECTIONS, so pass
    // max_connections to the server command instead of setting an env var.
    base.with_cmd(["-c", "fsync=off", "-c", "max_connections=600"])
        .with_startup_timeout(Duration::from_secs(120))
}

// ---------------------------------------------------------------------------
// SierraDB
// ---------------------------------------------------------------------------

/// SierraDB container image (tqwewe/sierradb:0.3.1, ADR-016).
pub const SIERRADB_IMAGE_TAG: &str = "0.3.1";

#[derive(Debug, Default, Clone, Copy)]
pub struct SierraDbImage;

impl Image for SierraDbImage {
    fn name(&self) -> &'static str {
        "tqwewe/sierradb"
    }
    fn tag(&self) -> &str {
        SIERRADB_IMAGE_TAG
    }

    fn ready_conditions(&self) -> Vec<WaitFor> {
        vec![WaitFor::message_on_either_std(
            "ready to receive connections",
        )]
    }

    fn expose_ports(&self) -> &[ContainerPort] {
        static PORTS: [ContainerPort; 1] = [ContainerPort::Tcp(9090)];
        &PORTS
    }

    fn env_vars(
        &self,
    ) -> impl IntoIterator<
        Item = (
            impl Into<std::borrow::Cow<'_, str>>,
            impl Into<std::borrow::Cow<'_, str>>,
        ),
    > {
        HashMap::from([
            ("SIERRADB_NETWORK__CLUSTER_ENABLED", "false"),
            // Mirror the dev/prod compose runtime (ADR-016 §6, issue #901): the
            // idle sync poll defaults to 50 ms, which a sequential append pays in
            // full. Nested keys use a literal dot; the value must stay strictly
            // below `sync.interval_ms` (5 ms) because of the upstream validator.
            ("SIERRA_SYNC.IDLE_INTERVAL_MS", "4"),
        ])
    }
}

/// Starts an ephemeral SierraDB container, waits until it answers `ESVER`, and
/// returns its RESP3 URL + guard — the shape a consumer that opens its own
/// connection needs (the `api::composition::build_app` seam, issue #1045).
pub async fn spawn_sierradb_url() -> Result<(String, ContainerAsync<SierraDbImage>)> {
    let request = build_sierradb_container_request();
    let container = request.start().await?;

    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(9090).await?;
    let url = format!("redis://{host}:{port}/0?protocol=resp3");

    let client = RedisClient::open(url.as_str())?;

    // Retry loop: SierraDB may need a few hundred milliseconds to fully initialise.
    let mut last_err = None;
    for _ in 0..60 {
        match client.get_multiplexed_async_connection().await {
            Ok(mut conn) => {
                match redis::cmd("ESVER")
                    .arg("__sierradb_probe__")
                    .query_async::<Option<u64>>(&mut conn)
                    .await
                {
                    Ok(_) => return Ok((url, container)),
                    Err(err) => last_err = Some(err),
                }
            }
            Err(err) => last_err = Some(err),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Err(anyhow!(
        "SierraDB did not become ready: {}",
        last_err.map_or_else(|| "unknown".into(), |e| e.to_string())
    ))
}

/// Starts an ephemeral SierraDB container and returns the client + multiplexed
/// connection + guard.
pub async fn spawn_sierradb() -> Result<(
    Arc<RedisClient>,
    redis::aio::MultiplexedConnection,
    ContainerAsync<SierraDbImage>,
)> {
    let (url, container) = spawn_sierradb_url().await?;
    let client = Arc::new(RedisClient::open(url.as_str())?);
    let conn = client.get_multiplexed_async_connection().await?;
    Ok((client, conn, container))
}

fn build_sierradb_container_request() -> ContainerRequest<SierraDbImage> {
    let image = SierraDbImage;
    let base = if env::var("TESTCONTAINERS_REUSE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        image.with_reuse(ReuseDirective::Always)
    } else {
        image.into()
    };
    base.with_startup_timeout(Duration::from_secs(120))
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Garage container image (dxflrs/garage:v1.0.1, ADR-019).
#[derive(Debug, Default, Clone, Copy)]
pub struct GarageImage;

impl Image for GarageImage {
    fn name(&self) -> &'static str {
        "dxflrs/garage"
    }
    fn tag(&self) -> &'static str {
        "v1.0.1"
    }

    fn ready_conditions(&self) -> Vec<WaitFor> {
        vec![WaitFor::message_on_either_std("S3 API server listening on")]
    }

    fn expose_ports(&self) -> &[ContainerPort] {
        static PORTS: [ContainerPort; 2] = [ContainerPort::Tcp(3900), ContainerPort::Tcp(3902)];
        &PORTS
    }

    fn env_vars(
        &self,
    ) -> impl IntoIterator<
        Item = (
            impl Into<std::borrow::Cow<'_, str>>,
            impl Into<std::borrow::Cow<'_, str>>,
        ),
    > {
        HashMap::from([
            ("GARAGE_ADMIN_TOKEN", "test_admin_token"),
            (
                "GARAGE_RPC_SECRET",
                "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a1b2", // gitleaks:allow — test-only Garage RPC secret for an ephemeral container
            ),
            ("GARAGE_METRICS_TOKEN", "test_metrics_token"),
        ])
    }
}

/// Credentials returned by [`spawn_garage`].
#[derive(Debug, Clone)]
pub struct GarageCredentials {
    pub endpoint: String,
    pub access_key: String,
    pub secret_key: String,
    pub bucket: String,
}

const GARAGE_ADMIN_TOKEN: &str = "test_admin_token";

/// Run a `garage` CLI command inside the container and return stdout as a string.
async fn garage_exec(container: &ContainerAsync<GarageImage>, args: &[&str]) -> Result<String> {
    let mut cmd = vec![
        "/garage".to_string(),
        "-c".to_string(),
        "/etc/garage/config.toml".to_string(),
    ];
    cmd.extend(args.iter().map(std::string::ToString::to_string));
    let exec = ExecCommand::new(cmd).with_env_vars([("GARAGE_ADMIN_TOKEN", GARAGE_ADMIN_TOKEN)]);
    let mut result = container.exec(exec).await?;
    let stdout = result.stdout_to_vec().await?;
    Ok(String::from_utf8_lossy(&stdout).to_string())
}

/// Start an ephemeral Garage container, provision it (layout, key, bucket),
/// and return the S3 credentials.
pub async fn spawn_garage() -> Result<(GarageCredentials, ContainerAsync<GarageImage>)> {
    let image = GarageImage;

    // Garage requires a config.toml at /etc/garage/config.toml.
    // We create one on the fly and mount it via a temp directory.
    let garage_cfg_dir = tempfile::tempdir()?;
    let config_path = garage_cfg_dir.path().join("config.toml");
    // Write config.toml with literal values (no env var references —
    // Garage v1.0.1 does not expand $VARIABLE in config files).
    // Garage v1.0.x expects a flat config structure (no TOML sections).
    let config_content = format!(
        r#"metadata_dir = "/tmp/garage/meta"
data_dir = "/tmp/garage/data"
db_engine = "sqlite"
block_size = 1048576
replication_mode = "none"

rpc_bind_addr = "0.0.0.0:{rpc_port}"
rpc_public_addr = "127.0.0.1:{rpc_port}"
rpc_secret = "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a1b2" # gitleaks:allow (test-only RPC secret; container is ephemeral)
bootstrap_peers = []

[s3_api]
api_bind_addr = "0.0.0.0:{s3_port}"
s3_region = "garage"

[admin]
admin_token = "test_admin_token"
metrics_token = "test_metrics_token"
"#,
        s3_port = 3900,
        rpc_port = 3901,
    );
    std::fs::write(&config_path, &config_content)?;

    let request: ContainerRequest<GarageImage> = if env::var("TESTCONTAINERS_REUSE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        image
            .with_reuse(ReuseDirective::Always)
            .with_mount(Mount::bind_mount(
                garage_cfg_dir.path().to_str().unwrap(),
                "/etc/garage",
            ))
            .with_cmd(["/garage", "-c", "/etc/garage/config.toml", "server"])
            .with_startup_timeout(Duration::from_secs(120))
    } else {
        image
            .with_mount(Mount::bind_mount(
                garage_cfg_dir.path().to_str().unwrap(),
                "/etc/garage",
            ))
            .with_cmd(["/garage", "-c", "/etc/garage/config.toml", "server"])
            .with_startup_timeout(Duration::from_secs(120))
    };

    let container = request.start().await?;
    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(3900).await?;
    let endpoint = format!("http://{host}:{port}");

    // Wait for the Garage node to be ready by polling `garage status` until
    // it lists the node ID. A `garage --version` probe is NOT sufficient: it
    // succeeds before the server node registers itself, and a one-shot
    // `status` read then races to empty output in CI ("Could not parse node
    // ID from garage status:"). Retry until the 16-char hex node ID appears
    // (Garage v1.0.1 requires the actual node hex ID, not a container
    // hostname, for layout assignment).
    let parse_node_id = |status_out: &str| {
        status_out.lines().find_map(|l| {
            let trimmed = l.trim();
            // Skip header/separator lines; a data line starts with a 16-char hex node ID.
            if trimmed.starts_with("====") || trimmed.starts_with("ID") || trimmed.is_empty() {
                return None;
            }
            let first = trimmed.split_whitespace().next()?;
            if first.len() == 16 && first.chars().all(|c| c.is_ascii_hexdigit()) {
                Some(first.to_string())
            } else {
                None
            }
        })
    };
    let mut node_id = None;
    for i in 0..60 {
        node_id = match garage_exec(&container, &["status"]).await {
            Ok(status_out) => parse_node_id(&status_out),
            Err(_) => None,
        };
        if node_id.is_some() {
            break;
        }
        if i == 59 {
            let status_out = garage_exec(&container, &["status"])
                .await
                .unwrap_or_else(|_| "<status exec failed>".to_string());
            anyhow::bail!("Garage node ID not available within 60s, last status:\n{status_out}");
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
    let node_id = node_id.expect("node_id is Some after successful wait loop");

    // Configure the cluster layout (single node).
    garage_exec(
        &container,
        &["layout", "assign", "-z", "dc1", "-c", "1G", &node_id],
    )
    .await?;
    garage_exec(&container, &["layout", "apply", "--version", "1"]).await?;

    // Create an access key (positional name; Garage v1.0.1 removed the --name flag).
    let key_out = garage_exec(&container, &["key", "create", "breakdown-test"]).await?;
    let access_key = key_out
        .lines()
        .find_map(|l| l.trim().strip_prefix("Key ID:"))
        .map(|s| s.trim().to_string())
        .ok_or_else(|| anyhow!("Could not parse access key from: {key_out}"))?;
    let secret_key = key_out
        .lines()
        .find_map(|l| l.trim().strip_prefix("Secret key:"))
        .map(|s| s.trim().to_string())
        .ok_or_else(|| anyhow!("Could not parse secret key from: {key_out}"))?;

    // Create the bucket.
    let bucket = "piece-photos-test".to_string();
    // A repeat create is the expected answer on a reused container
    // (`TESTCONTAINERS_REUSE=1`): Garage reports an error for a bucket that
    // already exists. The `bucket allow` below is the authoritative check that
    // the bucket is there, so the create is tolerated — and reported, because a
    // silently discarded result is how a genuinely broken fixture used to hide
    // (`discard-result`, AGENTS.md §3).
    if let Err(error) = garage_exec(&container, &["bucket", "create", &bucket]).await {
        eprintln!("garage bucket create reported: {error} (tolerated on a reused container)");
    }

    // Grant the key read/write/owner permissions on the bucket.
    garage_exec(
        &container,
        &[
            "bucket",
            "allow",
            "--read",
            "--write",
            "--owner",
            "--key",
            &access_key,
            &bucket,
        ],
    )
    .await?;

    Ok((
        GarageCredentials {
            endpoint,
            access_key,
            secret_key,
            bucket,
        },
        container,
    ))
}

// ---------------------------------------------------------------------------
// Shared photo-test helpers
// ---------------------------------------------------------------------------

/// Deterministic test-only customer key; production keys come from Vault.
pub const PHOTO_TEST_SSE_C_KEY: [u8; 32] = [0x42; 32];

/// Build a storage adapter from test Garage credentials.
pub fn build_storage(creds: &GarageCredentials) -> OpenDalPhotoStorage {
    let op = infra::tls::s3_builder_with_customer_key(
        &creds.endpoint,
        &creds.access_key,
        &creds.secret_key,
        &creds.bucket,
        None,
        &PHOTO_TEST_SSE_C_KEY,
    )
    .expect("Failed to build SSE-C S3 operator");

    OpenDalPhotoStorage::new(op)
}

/// Await a photo view from the projection (retry on NotFound).
pub async fn await_photo(
    repo: &PhotoRepositoryImpl,
    photo_id: PhotoId,
    deadline: tokio::time::Instant,
) -> Result<PhotoView> {
    loop {
        match repo.find_by_id(photo_id).await {
            Ok(view) => return Ok(view),
            Err(_) if tokio::time::Instant::now() > deadline => {
                anyhow::bail!("Timed out waiting for photo projection");
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// Pre-configured harness: Postgres + SierraDB + Redis client.
pub struct TestApp {
    pub pool: PgPool,
    pub sierra_client: Arc<RedisClient>,
    pg_guard: Option<ContainerAsync<PostgresImage>>,
    sierra_guard: Option<ContainerAsync<SierraDbImage>>,
}

impl TestApp {
    /// Start Postgres + SierraDB containers and return a ready-to-use fixture.
    pub async fn new() -> Result<Self> {
        let (pool, pg_guard) = spawn_postgres().await?;
        let (sierra_client, _conn, sierra_guard) = spawn_sierradb().await?;

        Ok(Self {
            pool,
            sierra_client,
            pg_guard: Some(pg_guard),
            sierra_guard: Some(sierra_guard),
        })
    }
}

/// Full test fixture: Postgres + SierraDB + command service + scene adapter.
pub struct TestScene {
    pub cmd_service: CommandService,
    pub scene_commands: infra::event_store::SceneCommandsImpl,
    pub pool: PgPool,
    pub scene_repo: infra::queries::SceneRepositoryImpl,
    _sierra_guard: SierraConnGuard,
    _pg_guard: ContainerAsync<PostgresImage>,
}

/// Test user for commands that require actor identification.
pub fn test_user() -> breakdown_core::shared::UserId {
    breakdown_core::shared::UserId("test-user".into())
}

impl TestScene {
    /// Build a `TestScene` from a pre-built [`TestApp`].
    /// The passed-in `app.pool` is cloned so the caller retains it for spawning projectors.
    pub async fn new(mut app: TestApp) -> Result<Self> {
        let pool_clone = app.pool.clone();
        let conn_for_cmd_service = app.sierra_client.get_multiplexed_async_connection().await?;
        let conn_guard = SierraConnGuard {
            conn: conn_for_cmd_service,
            _container: app
                .sierra_guard
                .take()
                .ok_or_else(|| anyhow!("sierradb guard lost"))?,
        };

        let cmd_service = CommandService::new(conn_guard.conn.clone());

        let scene_commands = infra::event_store::SceneCommandsImpl::new(cmd_service.clone());
        let scene_repo = infra::queries::SceneRepositoryImpl::new(pool_clone.clone());

        Ok(Self {
            cmd_service,
            scene_commands,
            pool: pool_clone,
            scene_repo,
            _sierra_guard: conn_guard,
            _pg_guard: app
                .pg_guard
                .take()
                .ok_or_else(|| anyhow!("pg guard lost"))?,
        })
    }

    /// Execute a `CreateScene` command and return `(scene_id, reply_version)`.
    pub async fn create_scene(
        &self,
        cmd: breakdown_core::scene::commands::CreateScene,
    ) -> Result<(uuid::Uuid, breakdown_core::shared::AggregateVersion), DomainError> {
        use SceneCommands;
        self.scene_commands.create(test_user(), cmd).await
    }

    /// Execute an `UpdateSceneDetails` command and return `reply_version`.
    pub async fn update_scene(
        &self,
        cmd: breakdown_core::scene::commands::UpdateSceneDetails,
    ) -> Result<breakdown_core::shared::AggregateVersion, DomainError> {
        use SceneCommands;
        self.scene_commands.update_details(test_user(), cmd).await
    }

    /// Query the projection for a scene by ID.
    pub async fn find_by_id(
        &self,
        scene_id: uuid::Uuid,
    ) -> Result<breakdown_core::scene::views::SceneView, DomainError> {
        use SceneRepository;
        self.scene_repo.find_by_id(scene_id).await
    }
}

/// Holds a SierraDB RESP3 connection alongside the CommandService.
pub struct SierraConnGuard {
    pub conn: redis::aio::MultiplexedConnection,
    _container: ContainerAsync<SierraDbImage>,
}

/// Ephemeral Vault fixture configured for the production `VaultClient` API.
/// The container is kept alive by the returned guard; the temporary token file
/// is removed with the guard after the test.
pub struct VaultFixture {
    pub address: String,
    pub token: String,
    token_file: NamedTempFile,
    _container: ContainerAsync<HashicorpVault>,
}

impl VaultFixture {
    /// The token file `VaultClient::from_env` reads from `VAULT_APP_TOKEN_FILE`
    /// — the composition root builds its own client from the environment
    /// (issue #1045), so it needs the path, not a ready-made client.
    #[must_use]
    pub fn token_file_path(&self) -> &std::path::Path {
        self.token_file.path()
    }

    pub fn client(&self) -> infra::vault::VaultClient {
        infra::vault::VaultClient::for_test(
            &self.address.clone(),
            Some(self.token_file.path().to_path_buf()),
        )
    }
}

/// Dev-mode root token supplied by `HashicorpVault::default()`.
const VAULT_ROOT_TOKEN: &str = "myroot";

/// Start HashiCorp Vault in dev mode and enable the Transit and KV-v2 mounts
/// expected by `infra::vault::VaultClient`.
pub async fn spawn_vault() -> Result<VaultFixture> {
    let container = HashicorpVault::default()
        .start()
        .await
        .map_err(|error| anyhow!("start Vault testcontainer: {error}"))?;
    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(8200).await?;
    let address = format!("http://{host}:{port}");

    vault_exec(&container, &["vault", "secrets", "enable", "transit"]).await?;
    vault_exec(
        &container,
        &["vault", "secrets", "enable", "-path=kv", "kv-v2"],
    )
    .await?;

    // Production bootstraps a 24 h PERIODIC token (`-period=24h`) and renews it at
    // half the period (issue #637). Dev mode instead hands out the ROOT token, and
    // Vault REFUSES to renew a root token (`auth/token/renew-self` → 400), so every
    // composed stack logged
    //
    //   ERROR infra::vault: failed to renew Vault app token; Vault access will lapse
    //
    // once per run — a false alarm (a dev root token has no TTL to lapse) AND a
    // coverage gap: the renewal path was never actually exercised. Create a periodic
    // token carrying the `root` POLICY (renewable, same privileges as the root token
    // the CLI keeps using) and hand THAT to the client (issue #1047).
    let periodic = vault_exec_stdout(
        &container,
        &[
            "vault",
            "token",
            "create",
            "-period=24h",
            "-orphan",
            "-policy=root",
            "-display-name=breakdown-app-token",
            "-field=token",
        ],
    )
    .await?;
    let token = periodic.trim().to_owned();
    if token.is_empty() {
        return Err(anyhow!(
            "Vault created no periodic token; the client would fall back to the \
             non-renewable root token"
        ));
    }

    let mut token_file = NamedTempFile::new()?;
    use std::io::Write;
    token_file.write_all(token.as_bytes())?;
    token_file.as_file().sync_all()?;

    Ok(VaultFixture {
        address,
        token,
        token_file,
        _container: container,
    })
}

async fn vault_exec(container: &ContainerAsync<HashicorpVault>, command: &[&str]) -> Result<()> {
    vault_exec_stdout(container, command).await.map(|_| ())
}

/// [`vault_exec`], returning the command's stdout — for the calls whose OUTPUT is
/// the point (a created token), not just their exit status.
async fn vault_exec_stdout(
    container: &ContainerAsync<HashicorpVault>,
    command: &[&str],
) -> Result<String> {
    let exec = ExecCommand::new(command.iter().copied()).with_env_vars([
        ("VAULT_ADDR", "http://127.0.0.1:8200"),
        ("VAULT_TOKEN", VAULT_ROOT_TOKEN),
    ]);
    let mut result = container.exec(exec).await?;
    let stdout = result.stdout_to_vec().await?;
    let stderr = result.stderr_to_vec().await?;
    let exit_code = result.exit_code().await?;
    if exit_code != Some(0) {
        return Err(anyhow!(
            "Vault command failed ({exit_code:?}): {} {}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}
