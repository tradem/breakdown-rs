// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Block aggregate — framework-free event-sourced aggregate (`crate::es`).

use crate::es::{Aggregate, HandleCommand};
use jiff::civil::Date;
use uuid::Uuid;

use super::commands::{CreateBlock, UpdateBlockTimeSpan};
use super::error::BlockError;
use super::events::BlockEvent;
use crate::shared::{AggregateVersion, EventMetadata, ProjectId, SeasonId};
/// State persisted by the Block aggregate.
///
/// A Block is scoped to exactly one `SeasonId` and groups Episodes. Its
/// `project_id` is denormalized (immutable for the Block's lifetime) so the
/// project-global `(project_id, number)` numbering unique index can be enforced
/// directly in the projection.
#[derive(Debug, Clone, Default)]
pub struct BlockAggregate {
    pub id: Uuid,
    pub season_id: SeasonId,
    pub project_id: ProjectId,
    pub number: i32,
    pub start_date: Option<Date>,
    pub end_date: Option<Date>,
    pub version: AggregateVersion,
}

impl Aggregate for BlockAggregate {
    type Id = Uuid;
    type Event = BlockEvent;

    fn category() -> &'static str {
        "block"
    }

    fn apply(&mut self, event: &Self::Event, _meta: &EventMetadata) {
        match event {
            BlockEvent::BlockCreated {
                id,
                season_id,
                project_id,
                number,
                start_date,
                end_date,
                version,
            } => {
                self.id = *id;
                self.season_id = *season_id;
                self.project_id = *project_id;
                self.number = *number;
                self.start_date = *start_date;
                self.end_date = *end_date;
                self.version = *version;
            }
            BlockEvent::BlockTimeSpanUpdated {
                start_date,
                end_date,
                version,
                ..
            } => {
                self.start_date = *start_date;
                self.end_date = *end_date;
                self.version = *version;
            }
        }
    }
}

// ADR-002 (Event Sourcing / CQRS): Commands validate invariants and emit
// events. The aggregate state is never mutated directly — only via `apply`.
impl HandleCommand<CreateBlock> for BlockAggregate {
    type Error = BlockError;
    fn handle(&self, cmd: CreateBlock, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        Ok(vec![BlockEvent::BlockCreated {
            id: cmd.id,
            season_id: cmd.season_id,
            project_id: cmd.project_id,
            number: cmd.number,
            start_date: cmd.start_date,
            end_date: cmd.end_date,
            version: AggregateVersion::INITIAL,
        }])
    }
}

impl HandleCommand<UpdateBlockTimeSpan> for BlockAggregate {
    type Error = BlockError;
    fn handle(
        &self,
        cmd: UpdateBlockTimeSpan,
        _version: u64,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        if cmd.version != self.version {
            return Err(BlockError::VersionMismatch {
                expected: cmd.version,
                actual: self.version,
            });
        }
        let new_version = self.version.next();
        Ok(vec![BlockEvent::BlockTimeSpanUpdated {
            id: self.id,
            start_date: cmd.start_date,
            end_date: cmd.end_date,
            version: new_version,
        }])
    }
}
