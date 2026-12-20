// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Read-side helpers for the SierraDB → PostgreSQL event-store migration
//! (ADR-044, issue #1146).
//!
//! The migration CLI has to enumerate **every domain stream**. SierraDB 0.3.1
//! offers no stream listing (`KEYS`, `SCAN` and `EDELETE` all answer
//! `-INVALIDARG unknown command`, see [`crate::dev_reset::events`]), so the
//! stream ids come from the PostgreSQL read model instead:
//!
//! * each aggregate category's own projection table holds one row per **live**
//!   entity, and
//! * `projection_audit` keeps one row per event and is therefore the only
//!   place a **deleted** entity's id still appears (its projection row was
//!   deleted by the `*Deleted` handler, its stream is still in SierraDB).
//!
//! The union of both is the authoritative id set, and each id becomes the
//! canonical stream id `<category>-<uuid>`.
//!
//! These statements live in `infra::queries` because `projection_*` reads are
//! allowed only here, in `infra::dev_reset` and in migrations (ast-grep rule
//! `projection-read-boundary`, ADR-044 §4). Every statement is a static
//! literal; the per-category tables are chosen from the hardcoded allowlist
//! [`DOMAIN_CATEGORIES`], never from input.
//!
//! **Known limit of the enumeration:** SierraDB cannot list its streams, so a
//! domain stream that has neither a projection row nor an audit row (an entity
//! whose `*Deleted` handler removed both) is invisible to the backfill and the
//! verifier. Deleted aggregates are covered because `projection_audit` is
//! append-only and keeps their ids; a future aggregate without an audit
//! projector must be added to [`DOMAIN_CATEGORIES`]`s `audit_entity_type` or it
//! needs a second (non-projection) id source.

use std::collections::BTreeSet;

use sqlx::PgPool;
use uuid::Uuid;

/// Stream id of one aggregate, `<category>-<uuid>` (the `kameo_es` convention
/// the PostgreSQL event store keeps, see [`crate::pg_event_store::stream_id_for`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DomainStream {
    pub category: &'static str,
    pub stream_id: String,
}

/// One aggregate category's read-model sources.
///
/// The rewrite of `reservation` is deliberately absent: ADR-036 reservation
/// streams are bookkeeping, never domain events, and the migration must not
/// copy them (`es_uniqueness_claims` is derived from the realized domain
/// events instead).
#[derive(Debug, Clone, Copy)]
pub struct DomainCategory {
    /// `Entity::category()` of the aggregate.
    pub category: &'static str,
    /// Projection table the category's read model lives in.
    pub projection_table: &'static str,
    /// Static `SELECT <id>` enumerating the live entity ids of the category.
    pub id_sql: &'static str,
    /// Static `SELECT count(*)` over [`Self::projection_table`].
    pub count_sql: &'static str,
    /// `projection_audit.entity_type` value when the category is audited. The
    /// audit log keeps the entity rows of deleted aggregates, so it extends the
    /// stream enumeration beyond the projection table.
    pub audit_entity_type: Option<&'static str>,
}

/// Every domain aggregate category (the 15 aggregates), in registry order.
///
/// `reservation` is intentionally **not** part of this list: it is derived,
/// not copied (see [`crate::event_store_migration::backfill`]).
pub const DOMAIN_CATEGORIES: [DomainCategory; 15] = [
    DomainCategory {
        category: "ai_config",
        projection_table: "ai_import.projection_ai_config",
        id_sql: "SELECT id FROM ai_import.projection_ai_config",
        count_sql: "SELECT count(*) FROM ai_import.projection_ai_config",
        audit_entity_type: None,
    },
    DomainCategory {
        category: "settings",
        projection_table: "projection_settings",
        id_sql: "SELECT id FROM projection_settings",
        count_sql: "SELECT count(*) FROM projection_settings",
        audit_entity_type: Some("settings"),
    },
    DomainCategory {
        category: "membership",
        projection_table: "projection_membership",
        id_sql: "SELECT DISTINCT block_id FROM projection_membership",
        count_sql: "SELECT count(*) FROM projection_membership",
        audit_entity_type: Some("membership"),
    },
    DomainCategory {
        category: "project_membership",
        projection_table: "projection_project_membership",
        id_sql: "SELECT DISTINCT project_id FROM projection_project_membership",
        count_sql: "SELECT count(*) FROM projection_project_membership",
        audit_entity_type: None,
    },
    DomainCategory {
        category: "season",
        projection_table: "projection_season",
        id_sql: "SELECT id FROM projection_season",
        count_sql: "SELECT count(*) FROM projection_season",
        audit_entity_type: Some("season"),
    },
    DomainCategory {
        category: "block",
        projection_table: "projection_block",
        id_sql: "SELECT id FROM projection_block",
        count_sql: "SELECT count(*) FROM projection_block",
        audit_entity_type: Some("block"),
    },
    DomainCategory {
        category: "episode",
        projection_table: "projection_episode",
        id_sql: "SELECT id FROM projection_episode",
        count_sql: "SELECT count(*) FROM projection_episode",
        audit_entity_type: Some("episode"),
    },
    DomainCategory {
        category: "scene",
        projection_table: "projection_scene",
        id_sql: "SELECT id FROM projection_scene",
        count_sql: "SELECT count(*) FROM projection_scene",
        audit_entity_type: Some("scene"),
    },
    DomainCategory {
        category: "scene_shoot",
        projection_table: "projection_scene_shoot",
        id_sql: "SELECT id FROM projection_scene_shoot",
        count_sql: "SELECT count(*) FROM projection_scene_shoot",
        audit_entity_type: Some("scene_shoot"),
    },
    DomainCategory {
        category: "shooting_day",
        projection_table: "projection_shooting_day",
        id_sql: "SELECT id FROM projection_shooting_day",
        count_sql: "SELECT count(*) FROM projection_shooting_day",
        audit_entity_type: Some("shooting_day"),
    },
    DomainCategory {
        category: "character",
        projection_table: "projection_character",
        id_sql: "SELECT id FROM projection_character",
        count_sql: "SELECT count(*) FROM projection_character",
        audit_entity_type: Some("character"),
    },
    DomainCategory {
        category: "piece",
        projection_table: "projection_piece",
        id_sql: "SELECT id FROM projection_piece",
        count_sql: "SELECT count(*) FROM projection_piece",
        audit_entity_type: Some("piece"),
    },
    DomainCategory {
        category: "outfit",
        projection_table: "projection_outfit",
        id_sql: "SELECT id FROM projection_outfit",
        count_sql: "SELECT count(*) FROM projection_outfit",
        audit_entity_type: Some("outfit"),
    },
    DomainCategory {
        category: "costume_category",
        projection_table: "projection_costume_category",
        id_sql: "SELECT id FROM projection_costume_category",
        count_sql: "SELECT count(*) FROM projection_costume_category",
        audit_entity_type: Some("costume_category"),
    },
    DomainCategory {
        category: "photo",
        projection_table: "projection_photo",
        id_sql: "SELECT photo_id FROM projection_photo",
        count_sql: "SELECT count(*) FROM projection_photo",
        audit_entity_type: Some("photo"),
    },
];

/// Enumerates every domain stream id from the read model.
///
/// Per category: the live entity ids from the category's projection table plus
/// — for audited categories — the entity ids `projection_audit` still knows
/// after the projection row was deleted. Streams are returned sorted, one entry
/// per `(category, stream_id)`.
///
/// # Errors
/// Any SQL error, or a `projection_audit.entity_id` that is not a UUID (the
/// audit column is `TEXT`; a non-UUID value means the read model is corrupt and
/// an id must never be guessed).
pub async fn domain_stream_ids(pool: &PgPool) -> Result<Vec<DomainStream>, sqlx::Error> {
    let mut streams = BTreeSet::new();
    for entry in &DOMAIN_CATEGORIES {
        let ids: Vec<Uuid> = sqlx::query_scalar(entry.id_sql).fetch_all(pool).await?;
        for id in ids {
            streams.insert((entry.category, format!("{}-{id}", entry.category)));
        }
        if let Some(entity_type) = entry.audit_entity_type {
            let audited: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT entity_id FROM projection_audit WHERE entity_type = $1",
            )
            .bind(entity_type)
            .fetch_all(pool)
            .await?;
            for raw in audited {
                let id = Uuid::parse_str(raw.trim()).map_err(|error| {
                    sqlx::Error::Decode(Box::new(std::io::Error::other(format!(
                        "projection_audit.entity_id {raw:?} for {entity_type} is not a UUID: {error}"
                    ))))
                })?;
                streams.insert((entry.category, format!("{}-{id}", entry.category)));
            }
        }
    }
    Ok(streams
        .into_iter()
        .map(|(category, stream_id)| DomainStream {
            category,
            stream_id,
        })
        .collect())
}

/// Row count of one domain category's projection table.
///
/// `count_sql` must be one of the `count_sql` literals in
/// [`DOMAIN_CATEGORIES`]; the value is never caller input.
pub async fn projection_row_count(
    pool: &PgPool,
    count_sql: &'static str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(count_sql).fetch_one(pool).await
}

/// Every `projection_audit.event_key` currently stored for `entity_type`.
pub async fn audit_event_keys(
    pool: &PgPool,
    entity_type: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT event_key FROM projection_audit WHERE entity_type = $1")
        .bind(entity_type)
        .fetch_all(pool)
        .await
}

/// The legacy projector checkpoints: `(projection_id, partition_id, sequence)`
/// from `sierradb_event_checkpoints`.
///
/// `sequence` is the 0-based SierraDB partition sequence of the last event the
/// projector handled, so a projector is caught up on a partition when it
/// reaches the partition tail (`EPSEQ`). Used by `verify`'s catch-up gate.
pub async fn projection_checkpoints(pool: &PgPool) -> Result<Vec<(String, i16, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT projection_id, partition_id, sequence \
         FROM sierradb_event_checkpoints \
         ORDER BY projection_id, partition_id",
    )
    .fetch_all(pool)
    .await
}
