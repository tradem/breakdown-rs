// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: qwen3.6-35b (neuralwatt)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: grok-4.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Report-archival job enqueue triggers.
//!
//! Three sources, one pipeline:
//! 1. **Schedule** — periodic ticker
//! 2. **`ShootingDayWrapped` reaction** — saga-style enqueue (no aggregate change)
//! 3. **Manual** — HTTP endpoint (handled in `api`; uses the same queue)
//!
//! All triggers share the same dedup key so redeliveries / manual-after-wrap
//! are no-ops. Service jobs enforce season-scoped authorization internally
//! (configured destination); they are NOT a public authz bypass.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use anyhow::Result;
use breakdown_core::reporting::{
    ArchivalTrigger, EnqueueArchivalRequest, ReportArchivalQueue, ReportKind, ReportLocale,
    SnapshotIdentity, TEMPLATE_VERSION,
};
use breakdown_core::shared::{EventMetadata, ShootingDayId};
use breakdown_core::shooting_day::aggregate::ShootingDayAggregate;
use breakdown_core::shooting_day::events::ShootingDayEvent;
use breakdown_core::shooting_day::ports::ArchivalCandidateQueries;
use kameo_es::event_handler::{
    EntityEventHandler, EventHandler, EventHandlerError, EventHandlerStreamBuilder, EventProcessor,
};
use kameo_es::{Entity, Event};
use redis::Client as RedisClient;
use sierradb_client::SierraAsyncClientExt;
use sqlx::PgPool;
use tracing::{info, warn};

use crate::pg_projectors::{PgEventHandler, spawn_supervised_handler};
use crate::projectors::supervisor;
use crate::reporting::jobs::PgReportArchivalQueue;

/// All report kinds archived per trigger.
pub const ALL_KINDS: [ReportKind; 3] = [
    ReportKind::Dispo,
    ReportKind::ShootDay,
    ReportKind::PlannedVsActual,
];

/// Enqueue archival jobs for every report kind of a shooting day.
///
/// Idempotent via the shared dedup key. Returns the number of *new* jobs.
pub async fn enqueue_for_day(
    queue: &PgReportArchivalQueue,
    shooting_day_id: ShootingDayId,
    trigger: ArchivalTrigger,
) -> Result<usize> {
    let mut created = 0usize;
    for kind in ALL_KINDS {
        let req = EnqueueArchivalRequest {
            kind,
            shooting_day_id,
            locale: ReportLocale::de_de(),
            template_version: TEMPLATE_VERSION.to_string(),
            snapshot_identity: SnapshotIdentity::current(),
            trigger,
        };
        match queue.enqueue(req).await {
            Ok(res) => {
                if !res.already_enqueued {
                    created += 1;
                }
                info!(
                    job_id = %res.job_id,
                    already = res.already_enqueued,
                    kind = %kind,
                    day = %shooting_day_id.0,
                    trigger = trigger.as_str(),
                    "report archival enqueued"
                );
            }
            Err(e) => {
                warn!(
                    error = %e,
                    kind = %kind,
                    day = %shooting_day_id.0,
                    "failed to enqueue report archival job"
                );
            }
        }
    }
    Ok(created)
}

// ---------------------------------------------------------------------------
// Schedule ticker
// ---------------------------------------------------------------------------

/// Configuration for the scheduled archival ticker.
#[derive(Debug, Clone)]
pub struct ScheduleConfig {
    pub enabled: bool,
    pub interval: Duration,
}

impl ScheduleConfig {
    pub fn from_env() -> Self {
        let enabled = std::env::var("REPORT_BACKUP_SCHEDULE_ENABLED")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(true);
        let interval = Duration::from_secs(
            std::env::var("REPORT_BACKUP_SCHEDULE_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3600),
        );
        Self { enabled, interval }
    }
}

/// Spawn a ticker that enqueues archival jobs for recently-wrapped days.
///
/// Policy (v1): select shooting days with `wrapped_at IS NOT NULL` that do not
/// yet have a succeeded archival job for the Dispo kind (proxy for "needs
/// archival"). Static SQL only.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the config is moved into the spawned ticker task, which outlives this call; \
a reference cannot be captured by `tokio::spawn`"
)]
/// Spawn the schedule ticker loop.
///
/// Returns its join handle: the loop polls forever, and a discarded handle
/// detaches it (CodeRabbit review, PR #1060).
#[must_use]
pub fn spawn_schedule_ticker(
    queue: PgReportArchivalQueue,
    candidates: Arc<dyn ArchivalCandidateQueries>,
    config: ScheduleConfig,
) -> Option<tokio::task::JoinHandle<()>> {
    if !config.enabled {
        info!("report archival schedule ticker disabled");
        return None;
    }
    Some(tokio::spawn(async move {
        loop {
            if let Err(e) = run_schedule_once(candidates.as_ref(), &queue).await {
                warn!(error = %e, "report archival schedule tick failed");
            }
            tokio::time::sleep(config.interval).await;
        }
    }))
}

async fn run_schedule_once(
    candidates: &dyn ArchivalCandidateQueries,
    queue: &PgReportArchivalQueue,
) -> Result<()> {
    // Days wrapped but not yet successfully archived for `dispo` under the
    // current template version (query port in `infra::queries`).
    let rows = candidates
        .list_unarchived_wrapped_days(TEMPLATE_VERSION, 50)
        .await?;

    for id in rows {
        if let Err(e) = enqueue_for_day(queue, id, ArchivalTrigger::Schedule).await {
            // The sweep runs periodically; the next pass re-enqueues missing jobs.
            warn!(shooting_day_id = %id.0, error = %e, "failed to enqueue archival jobs");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ShootingDayWrapped reaction (saga-style, no aggregate mutation)
// ---------------------------------------------------------------------------

/// Projector reaction: on `ShootingDayWrapped`, enqueue archival jobs.
///
/// Dispatches no SierraDB command, mutates no aggregate, emits no domain event.
/// Mirrors the `SeasonSeedingSaga` EventProcessor pattern.
#[derive(Clone, Debug)]
pub struct ReportArchivalOnWrapSaga {
    queue: PgReportArchivalQueue,
}

impl ReportArchivalOnWrapSaga {
    pub fn new(queue: PgReportArchivalQueue) -> Self {
        Self { queue }
    }
}

impl EventHandler<()> for ReportArchivalOnWrapSaga {
    type Error = anyhow::Error;
}

impl EntityEventHandler<KameoEntityBridge<ShootingDayAggregate>, ()> for ReportArchivalOnWrapSaga {
    async fn handle(
        &mut self,
        _ctx: &mut (),
        _id: ShootingDayId,
        event: Event<KameoEventBridge<ShootingDayEvent>, EventMetadata>,
    ) -> Result<(), Self::Error> {
        if let ShootingDayEvent::ShootingDayWrapped { id, .. } = event.data.0 {
            let created = enqueue_for_day(&self.queue, id, ArchivalTrigger::Wrapped).await?;
            info!(
                day = %id.0,
                created,
                "ShootingDayWrapped enqueued report archival jobs"
            );
        }
        Ok(())
    }
}

impl EventProcessor<(KameoEntityBridge<ShootingDayAggregate>,), ReportArchivalOnWrapSaga>
    for ReportArchivalOnWrapSaga
{
    type Context = ();
    type Error = anyhow::Error;

    async fn start_from(&self) -> Result<HashMap<u16, u64>, Self::Error> {
        // Start from the beginning; enqueue is idempotent via dedup key.
        Ok(HashMap::new())
    }

    async fn process_event(
        &mut self,
        event: Event,
    ) -> Result<(), EventHandlerError<Self::Error, <Self as EventHandler<()>>::Error>> {
        if event.stream_id.category() != KameoEntityBridge::<ShootingDayAggregate>::category() {
            return Ok(());
        }
        let id = event
            .entity_id::<KameoEntityBridge<ShootingDayAggregate>>()
            .map_err(|_| EventHandlerError::ParseID(event.stream_id.cardinal_id().to_string()))?;
        let event = event
            .as_entity::<KameoEntityBridge<ShootingDayAggregate>>()
            .map_err(|(event, err)| EventHandlerError::DeserializeEvent {
                entity: KameoEntityBridge::<ShootingDayAggregate>::category(),
                event: event.name,
                err,
            })?;
        EntityEventHandler::<KameoEntityBridge<ShootingDayAggregate>, ()>::handle(
            self,
            &mut (),
            id,
            event,
        )
        .await
        .map_err(EventHandlerError::Handler)
    }
}

/// Spawn the wrap-reaction saga against SierraDB (supervised, background).
pub async fn spawn_wrap_archival_saga(
    queue: PgReportArchivalQueue,
    redis_client: Arc<RedisClient>,
) -> Result<supervisor::Supervisor> {
    let saga = ReportArchivalOnWrapSaga::new(queue);
    let redis_client_inner = Arc::clone(&redis_client);
    let handle = supervisor::run_with_restart("report_archival_on_wrap", move || {
        let mut saga = saga.clone();
        let client = Arc::clone(&redis_client_inner);
        async move {
            let mut manager = client.subscription_manager().await?;
            let mut stream = <(KameoEntityBridge<ShootingDayAggregate>,)>::event_handler_stream(
                &mut manager,
                &mut saga,
            )
            .await?;
            stream.run(&mut saga).await.map_err(anyhow::Error::from)
        }
    })?;
    Ok(handle)
}

/// PostgreSQL projector handler for the `ShootingDayWrapped` reaction.
///
/// Enqueues the three archival jobs through the same deduplicated queue as the
/// SierraDB saga; the runner persists its checkpoint atomically with the batch.
struct PgReportArchivalOnWrapHandler {
    queue: PgReportArchivalQueue,
}

#[async_trait::async_trait]
impl PgEventHandler for PgReportArchivalOnWrapHandler {
    fn projector_name(&self) -> &'static str {
        "pg_report_archival_on_wrap"
    }

    fn categories(&self) -> &'static [&'static str] {
        &["shooting_day"]
    }

    async fn handle(
        &self,
        _tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        event: &breakdown_core::es::StoredEvent,
    ) -> Result<(), sqlx::Error> {
        let day_event: ShootingDayEvent = serde_json::from_slice(&event.payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        if let ShootingDayEvent::ShootingDayWrapped { id, .. } = day_event {
            let created = enqueue_for_day(&self.queue, id, ArchivalTrigger::Wrapped)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            info!(
                day = %id.0,
                created,
                "ShootingDayWrapped enqueued report archival jobs"
            );
        }
        Ok(())
    }
}

/// Spawn the wrap-reaction saga against the PostgreSQL event store.
///
/// `runner_pool` serves the runner's batch transaction; the queue keeps its own
/// application pool for the archival-job inserts.
pub async fn spawn_wrap_archival_saga_postgres(
    runner_pool: PgPool,
    queue: PgReportArchivalQueue,
) -> Result<supervisor::Supervisor> {
    let handler = PgReportArchivalOnWrapHandler { queue };
    spawn_supervised_handler(
        runner_pool,
        std::sync::Arc::new(handler),
        "pg_report_archival_on_wrap",
    )
}
