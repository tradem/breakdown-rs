// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Season-seeding saga — the canonical "event-reactor-issues-commands" pattern.
//!
//! Subscribes to the `season` stream and, on every `SeasonCreated`, dispatches
//! `CreateCostumeCategory` commands for each entry of a configurable default
//! seed. It is replay-safe: before seeding it checks `count_for_season` and
//! skips when the season already has categories, so reprocessing `SeasonCreated`
//! on projector restart never double-seeds. This is the precedent for the
//! future AI-imported ShootingDay flow.

use crate::event_store::map_executed;
use crate::pg_event_store::CommandBackend;
use crate::pg_event_store::command_backend::BackendExecuteExt as _;
use crate::projectors::supervisor;
use crate::queries::CostumeCategoryRepositoryImpl;
use anyhow::Result;
use breakdown_core::costume_category::aggregate::CostumeCategoryAggregate;
use breakdown_core::costume_category::commands::CreateCostumeCategory;
use breakdown_core::costume_category::ports::CostumeCategoryRepository;
use breakdown_core::es::ExpectedVersion;
use breakdown_core::season::events::SeasonEvent;
use breakdown_core::shared::{EventMetadata, LexicalSortKey, ProjectId, Provenance, SeasonId};
use sqlx::PgPool;
use uuid::Uuid;

/// Monotonic seed order keys (single printable-ASCII, lexicographically ordered).
/// There is no concurrent insertion during seeding, so a simple sequence suffices.
const SEED_ORDER_KEYS: &[&str] = &["a", "b", "c", "d", "e"];

/// Hard-coded fallback used only if the embedded TOML fails to parse.
const DEFAULT_SEED_FALLBACK: &[&str] = &["Oberteil", "Unterteil", "Schuhe", "Jacke", "Accessoires"];

#[derive(Debug, Clone, serde::Deserialize)]
pub struct DefaultCostumeCategoriesToml {
    pub names: Vec<String>,
}

/// Load the configurable default costume-category seed.
///
/// Precedence: `DEFAULT_COSTUME_CATEGORIES` env var (comma-separated) overrides
/// the embedded `config/default_costume_categories.toml`. Parsed in `infra`
/// (never in `core`).
pub fn load_default_costume_categories() -> Vec<String> {
    if let Ok(raw) = std::env::var("DEFAULT_COSTUME_CATEGORIES") {
        let parsed: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }

    const EMBEDDED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config/default_costume_categories.toml"
    ));
    match toml::from_str::<DefaultCostumeCategoriesToml>(EMBEDDED) {
        Ok(cfg) => cfg.names,
        Err(_) => DEFAULT_SEED_FALLBACK
            .iter()
            .map(std::string::ToString::to_string)
            .collect(),
    }
}

/// The season-seeding saga subscriber.
///
/// Dispatches `CreateCostumeCategory` commands directly via
/// `CostumeCategoryAggregate::execute` (no trait adapter needed).
///
/// `project_id` is taken directly from the `SeasonCreated` event rather than
/// queried from the season projection — a saga must react to event data, not
/// read-model state (avoids coupling to projector presence / lag).
#[derive(Clone, Debug)]
pub struct SeasonSeedingSaga {
    commands: CommandBackend,
    repo: CostumeCategoryRepositoryImpl,
    seed: Vec<String>,
}

impl SeasonSeedingSaga {
    /// Build the saga over the PostgreSQL event store (ADR-044, issue #1147).
    #[must_use]
    pub fn new_postgres(
        pool: PgPool,
        repo: CostumeCategoryRepositoryImpl,
        seed: Vec<String>,
    ) -> Self {
        Self {
            commands: CommandBackend::postgres(pool),
            repo,
            seed,
        }
    }

    /// Idempotently seed one category per seed entry for `season_id`.
    pub(crate) async fn seed_for_season(
        &self,
        season_id: SeasonId,
        project_id: ProjectId,
    ) -> Result<()> {
        seed_season(
            &self.commands,
            &self.repo,
            &self.seed,
            season_id,
            project_id,
        )
        .await
    }
}

/// Generic seeding core, separated from the subscriber so it can be unit-tested
/// with in-memory fakes. Idempotent: skips when the season already has any
/// categories (the `count_for_season` guard), so replaying `SeasonCreated`
/// never double-seeds.
pub async fn seed_season<R>(
    commands: &CommandBackend,
    repo: &R,
    seed: &[String],
    season_id: SeasonId,
    project_id: ProjectId,
) -> Result<()>
where
    R: CostumeCategoryRepository,
{
    let count = repo
        .count_for_season(season_id)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    if count > 0 {
        return Ok(());
    }
    for (i, name) in seed.iter().enumerate() {
        let order_key = SEED_ORDER_KEYS.get(i).copied().unwrap_or("z");
        let id = Uuid::now_v7();
        let cmd = CreateCostumeCategory {
            id,
            season_id,
            project_id: Some(project_id),
            name: name.clone(),
            order_key: LexicalSortKey::from_static(order_key),
        };
        let result = CostumeCategoryAggregate::execute(commands, id, cmd)
            .expected_version(ExpectedVersion::Empty)
            .metadata(EventMetadata {
                actor: None,
                provenance: Provenance::Saga("SeasonSeedingSaga".to_string()),
                project_id: Some(project_id),
            })
            .await;
        map_executed(id, result).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    Ok(())
}

/// PostgreSQL projector handler for the season-seeding saga (ADR-044, issue
/// #1147). Reacts to `SeasonCreated` events in `event_store.es_events`.
#[derive(Clone, Debug)]
struct PgSeasonSeedingHandler {
    saga: SeasonSeedingSaga,
}

#[async_trait::async_trait]
impl crate::pg_projectors::PgEventHandler for PgSeasonSeedingHandler {
    fn projector_name(&self) -> &'static str {
        "pg_season_seeding_saga"
    }

    fn categories(&self) -> &'static [&'static str] {
        &["season"]
    }

    async fn handle(
        &self,
        _tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        event: &breakdown_core::es::StoredEvent,
    ) -> Result<(), sqlx::Error> {
        let season_event: SeasonEvent = serde_json::from_slice(&event.payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        if let SeasonEvent::SeasonCreated { id, project_id, .. } = season_event {
            self.saga
                .seed_for_season(SeasonId(id), project_id)
                .await
                .map_err(|error| {
                    sqlx::Error::Protocol(format!("season seeding failed: {error}"))
                })?;
        }
        Ok(())
    }
}

/// Spawn the season-seeding saga on the PostgreSQL event store.
///
/// `runner_pool` serves the runner's batch transaction; `app_pool` serves the
/// saga's nested category-count query and command dispatch. Keeping the pools
/// separate prevents a one-connection application pool from stalling the
/// runner while its handler needs a second connection.
pub async fn spawn_season_seeding_saga_postgres(
    runner_pool: PgPool,
    app_pool: PgPool,
) -> Result<supervisor::Supervisor> {
    let seed = load_default_costume_categories();
    let repo = CostumeCategoryRepositoryImpl::new(app_pool.clone());
    let handler = PgSeasonSeedingHandler {
        saga: SeasonSeedingSaga::new_postgres(app_pool, repo, seed),
    };
    crate::pg_projectors::spawn_supervised_handler(
        runner_pool,
        std::sync::Arc::new(handler),
        "pg_season_seeding_saga",
    )
}
