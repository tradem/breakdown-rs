// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Character domain events.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::category::CharacterCategory;
use crate::shared::{AggregateVersion, SeasonId};

/// Payload for measurement fields updated as a God-Command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, ToSchema)]
pub struct CharacterMeasurements {
    // value_type must carry `Option` nullability (issue #423): a bare
    // `value_type = String` override drops `Option`'s nullable flag, so the
    // generated client declares non-nullable fields while the runtime
    // serializes `None` as JSON `null` — the deserializer then throws on
    // every character with unset measurements.
    #[schema(value_type = Option<String>)]
    pub shoe_size: Option<Decimal>,
    #[schema(value_type = Option<String>)]
    pub hat_size: Option<Decimal>,
    #[schema(value_type = Option<String>)]
    pub height: Option<Decimal>,
    #[schema(value_type = Option<String>)]
    pub weight: Option<Decimal>,
    #[schema(value_type = Option<String>)]
    pub chest: Option<Decimal>,
    #[schema(value_type = Option<String>)]
    pub waist: Option<Decimal>,
    #[schema(value_type = Option<String>)]
    pub hips: Option<Decimal>,
}

/// Payload for contact information updated as a God-Command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, ToSchema)]
pub struct ContactInfo {
    pub phone: Option<String>,
    pub email: Option<String>,
}

/// Events emitted by the Character aggregate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CharacterEvent {
    CharacterCreated {
        id: Uuid,
        season_id: SeasonId,
        name: String,
        category: CharacterCategory,
        measurements: CharacterMeasurements,
        contact_info: ContactInfo,
        version: AggregateVersion,
    },
    MeasurementsUpdated {
        id: Uuid,
        measurements: CharacterMeasurements,
        version: AggregateVersion,
    },
    ContactInfoUpdated {
        id: Uuid,
        contact_info: ContactInfo,
        version: AggregateVersion,
    },
    /// The role type changed (issue #678) — the manual correction path for a
    /// wrong import classification (#677).
    CategoryChanged {
        id: Uuid,
        category: CharacterCategory,
        version: AggregateVersion,
    },
    /// The Character was deleted (issue #770, dev data reset). The projector
    /// removes the row; the stream keeps its history and the audit row.
    CharacterDeleted { id: Uuid, version: AggregateVersion },
}

impl crate::es::DomainEvent for CharacterEvent {
    fn event_type(&self) -> &'static str {
        match self {
            Self::CharacterCreated { .. } => "CharacterCreated",
            Self::MeasurementsUpdated { .. } => "MeasurementsUpdated",
            Self::ContactInfoUpdated { .. } => "ContactInfoUpdated",
            Self::CategoryChanged { .. } => "CharacterCategoryChanged",
            Self::CharacterDeleted { .. } => "CharacterDeleted",
        }
    }
}
