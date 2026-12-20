// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)

// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)

pub mod bytes_cleanup;
pub mod continuity_deletion;
pub mod deletion;
pub mod thumbnail;

use std::time::Duration;

use anyhow::Result;
use breakdown_core::error::DomainError;
use futures::Future;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::projectors::supervisor;

pub use bytes_cleanup::{
    PhotoBytesCleanupSaga, spawn_photo_bytes_cleanup_saga, spawn_photo_bytes_cleanup_saga_postgres,
};
pub use continuity_deletion::{
    ContinuityDeletionSaga, spawn_continuity_deletion_saga, spawn_continuity_deletion_saga_postgres,
};
pub use deletion::{
    PhotoDeletionSaga, spawn_photo_deletion_saga, spawn_photo_deletion_saga_postgres,
};
pub use thumbnail::{
    PhotoThumbnailSaga, spawn_photo_thumbnail_saga, spawn_photo_thumbnail_saga_postgres,
};

/// Upper bound for a single backoff delay when retrying transient saga work.
const TRANSIENT_MAX_DELAY: Duration = Duration::from_secs(30);

/// Every N consecutive transient attempts, escalate the log level so
/// operators can distinguish a saga stuck in a prolonged retry loop from a
/// one-off transient blip.
const TRANSIENT_ESCALATION_ATTEMPTS: usize = 10;

/// Retry an operation while it fails with a transient
/// `DomainError::ServiceUnavailable` (e.g. Vault unavailable for the photo
/// SSE-C key).
///
/// Transient failures are retried with exponential backoff **without a hard
/// attempt budget**: the underlying SierraDB subscription is ephemeral, so
/// abandoning the event would permanently drop the saga work. The loop fails
/// closed (returning `ServiceUnavailable`) until the dependency recovers and
/// the operation succeeds. Non-transient errors propagate immediately.
pub async fn retry_transient<F, Fut>(op: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<()>>,
{
    // Thin wrapper over the shared retry loop so the attempt counter,
    // transient classification, escalation logging, and backoff stay in one
    // place.
    retry_transient_value(op).await
}

/// Value-returning variant used by workers that need to retry an operation
/// without storing a result in a closure-captured mutable variable.
pub async fn retry_transient_value<F, Fut, T>(op: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    retry_transient_value_with_delay(op, |attempt| {
        supervisor::compute_backoff(attempt, TRANSIENT_MAX_DELAY)
    })
    .await
}

/// Retry a value-returning operation with an injected delay policy. Production
/// callers use [`retry_transient_value`]; tests can provide zero delay without
/// sleeping or relying on wall-clock timing.
pub async fn retry_transient_value_with_delay<F, Fut, T, D>(
    op: F,
    delay_for_attempt: D,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
    D: Fn(usize) -> Duration,
{
    let mut op = op;
    let mut attempt: usize = 0;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) if is_transient(&err) => {
                attempt += 1;
                let delay = delay_for_attempt(attempt);
                if attempt.is_multiple_of(TRANSIENT_ESCALATION_ATTEMPTS) {
                    tracing::error!(
                        attempt,
                        delay_ms = delay.as_millis(),
                        error = %err,
                        "dependency has been unavailable for {attempt} consecutive attempts; work is stalled"
                    );
                } else {
                    tracing::warn!(
                        attempt,
                        delay_ms = delay.as_millis(),
                        error = %err,
                        "transient dependency failure; retrying work"
                    );
                }
                tokio::time::sleep(delay).await;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Whether the error chain contains a transient `DomainError::ServiceUnavailable`.
///
/// Public so external tests (and future callers) can reuse the classification
/// used by [`retry_transient`].
pub fn is_transient(err: &anyhow::Error) -> bool {
    err.downcast_ref::<DomainError>()
        .is_some_and(|e| matches!(e, DomainError::ServiceUnavailable { .. }))
}

/// Recompute a photo's link refcount from the PostgreSQL event store inside the
/// projector runner's transaction.
///
/// The PostgreSQL saga handlers must not keep mutable in-memory refcounts: a
/// rolled-back batch would leave the map mutated, and a resumed checkpoint
/// skips the earlier link events. Reading the authoritative event prefix up to
/// the event being processed is both transaction-consistent and restart-safe.
pub(crate) async fn replay_photo_refcount<F>(
    tx: &mut Transaction<'_, Postgres>,
    categories: &[&str],
    event_types: &[&str],
    up_to_global_position: i64,
    photo_id: Uuid,
    mut decode: F,
) -> std::result::Result<u64, sqlx::Error>
where
    F: FnMut(&str, &str, &[u8]) -> std::result::Result<Option<(Uuid, i64)>, sqlx::Error>,
{
    let categories: Vec<String> = categories.iter().map(|c| (*c).to_owned()).collect();
    let event_types: Vec<String> = event_types.iter().map(|e| (*e).to_owned()).collect();
    let rows = sqlx::query(
        r#"
        SELECT category, event_type, payload
        FROM event_store.es_events
        WHERE category = ANY($1)
          AND event_type = ANY($2)
          AND global_position <= $3
        ORDER BY global_position ASC
        "#,
    )
    .bind(&categories)
    .bind(&event_types)
    .bind(up_to_global_position)
    .fetch_all(&mut **tx)
    .await?;

    let mut count: i64 = 0;
    for row in rows {
        let category: String = row.try_get("category")?;
        let event_type: String = row.try_get("event_type")?;
        let payload: Vec<u8> = row.try_get("payload")?;
        if let Some((event_photo_id, delta)) = decode(&category, &event_type, &payload)?
            && event_photo_id == photo_id
        {
            count = count.saturating_add(delta);
        }
    }
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}
