// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! BlockMembership aggregate — framework-free event-sourced aggregate (`crate::es`).

use std::collections::HashMap;

use crate::es::{Aggregate, HandleCommand};
use uuid::Uuid;

use crate::shared::{BlockId, EventMetadata};

use super::commands::{
    AcceptInvitation, BootstrapOwner, GrantRole, InviteMember, LeaveBlock, RemoveMember,
};
use super::error::MembershipError;
use super::events::MembershipEvent;

/// Audit/actor metadata attached to every membership command.
///
/// **Deprecated:** Use [`crate::shared::EventMetadata`] instead.
/// This type is retained temporarily as a type alias for downstream compatibility
/// during the transition to the shared `EventMetadata` type.
pub type MembershipMetadata = EventMetadata;

/// Per-user membership state within a block.
///
/// Distinguishes a *pending* invitation (not yet an active member) from an
/// *active* member with a role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipState {
    Pending { role: super::Role },
    Active { role: super::Role },
}

/// State persisted by the `BlockMembership` aggregate.
///
/// One stream per `BlockId`. Holds only the membership map — never block
/// metadata (see `block-membership` spec, "Membership does not own block
/// lifecycle").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockMembership {
    pub block_id: BlockId,
    pub members: HashMap<crate::shared::UserId, MembershipState>,
}

impl Aggregate for BlockMembership {
    type Id = Uuid;
    type Event = MembershipEvent;

    fn category() -> &'static str {
        "membership"
    }

    fn apply(&mut self, event: &Self::Event, _meta: &EventMetadata) {
        match event {
            MembershipEvent::MemberInvited {
                block_id,
                user_id,
                role,
            } => {
                self.block_id = *block_id;
                self.members
                    .insert(user_id.clone(), MembershipState::Pending { role: *role });
            }
            MembershipEvent::InvitationAccepted {
                block_id,
                user_id,
                role,
            } => {
                self.block_id = *block_id;
                self.members
                    .insert(user_id.clone(), MembershipState::Active { role: *role });
            }
            MembershipEvent::RoleGranted {
                block_id,
                user_id,
                role,
            } => {
                self.block_id = *block_id;
                if let Some(MembershipState::Active { role: r }) = self.members.get_mut(user_id) {
                    *r = *role;
                }
            }
            MembershipEvent::MemberRemoved { block_id, user_id } => {
                self.block_id = *block_id;
                self.members.remove(user_id);
            }
            MembershipEvent::OwnerBootstrapped {
                block_id,
                user_id,
                role,
            } => {
                self.block_id = *block_id;
                self.members
                    .insert(user_id.clone(), MembershipState::Active { role: *role });
            }
        }
    }
}

// ADR-002 (Event Sourcing / CQRS): apply replays past events to rebuild
// aggregate state. Every command handler emits events that are applied here.
// `apply` MUST be idempotent: the projector redelivers events, so re-applying
// the same event leaves state unchanged (insert/remove are naturally
// idempotent; role replacement only touches an existing active member).

// ADR-002 (Event Sourcing / CQRS): Commands validate invariants and emit
// events. The aggregate state is never mutated directly — only via `apply`.
impl HandleCommand<InviteMember> for BlockMembership {
    type Error = MembershipError;
    fn handle(&self, cmd: InviteMember, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        if self.members.contains_key(&cmd.user_id) {
            return Err(MembershipError::AlreadyInvited {
                user_id: cmd.user_id,
            });
        }
        Ok(vec![MembershipEvent::MemberInvited {
            block_id: cmd.block_id,
            user_id: cmd.user_id,
            role: cmd.role,
        }])
    }
}

impl HandleCommand<AcceptInvitation> for BlockMembership {
    type Error = MembershipError;
    fn handle(
        &self,
        cmd: AcceptInvitation,
        _version: u64,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        let role = match self.members.get(&cmd.user_id) {
            Some(MembershipState::Pending { role }) => *role,
            _ => {
                return Err(MembershipError::NoPendingInvitation {
                    user_id: cmd.user_id,
                });
            }
        };
        Ok(vec![MembershipEvent::InvitationAccepted {
            block_id: cmd.block_id,
            user_id: cmd.user_id,
            role,
        }])
    }
}

impl HandleCommand<GrantRole> for BlockMembership {
    type Error = MembershipError;
    fn handle(&self, cmd: GrantRole, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        match self.members.get(&cmd.user_id) {
            Some(MembershipState::Active { .. }) => Ok(vec![MembershipEvent::RoleGranted {
                block_id: cmd.block_id,
                user_id: cmd.user_id,
                role: cmd.role,
            }]),
            _ => Err(MembershipError::NotActiveMember {
                user_id: cmd.user_id,
            }),
        }
    }
}

impl HandleCommand<RemoveMember> for BlockMembership {
    type Error = MembershipError;
    fn handle(&self, cmd: RemoveMember, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        match self.members.get(&cmd.user_id) {
            Some(MembershipState::Active { .. }) => Ok(vec![MembershipEvent::MemberRemoved {
                block_id: cmd.block_id,
                user_id: cmd.user_id,
            }]),
            _ => Err(MembershipError::NotActiveMember {
                user_id: cmd.user_id,
            }),
        }
    }
}

impl HandleCommand<LeaveBlock> for BlockMembership {
    type Error = MembershipError;

    // The leaving member is the authenticated actor (Decision 6): it is
    // carried in the command metadata, not in the payload, so this command
    // reads it through `handle_with_metadata`.
    fn handle_with_metadata(
        &self,
        cmd: LeaveBlock,
        _version: u64,
        metadata: &EventMetadata,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        let user_id = metadata
            .actor
            .clone()
            .ok_or(MembershipError::MissingActor)?;
        match self.members.get(&user_id) {
            Some(MembershipState::Active { .. }) => Ok(vec![MembershipEvent::MemberRemoved {
                block_id: cmd.block_id,
                user_id,
            }]),
            _ => Err(MembershipError::NotActiveMember { user_id }),
        }
    }

    fn handle(&self, _cmd: LeaveBlock, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        Err(MembershipError::MissingActor)
    }
}

impl HandleCommand<BootstrapOwner> for BlockMembership {
    type Error = MembershipError;
    fn handle(&self, cmd: BootstrapOwner, _version: u64) -> Result<Vec<Self::Event>, Self::Error> {
        // Bootstrap is only allowed on an empty block: once any member exists
        // the chicken-and-egg is already broken and ownership must change via
        // the normal invite/accept/grant flow, not by re-bootstrapping.
        if !self.members.is_empty() {
            return Err(MembershipError::BootstrapNotAllowed { id: cmd.block_id });
        }
        Ok(vec![MembershipEvent::OwnerBootstrapped {
            block_id: cmd.block_id,
            user_id: cmd.user_id,
            role: cmd.role,
        }])
    }
}
