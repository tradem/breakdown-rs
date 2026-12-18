// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Block-scoped membership Bounded Context.
//!
//! Models membership and roles per `BlockId` (Decision 3). The aggregate
//! `BlockMembership` is event-sourced via `crate::es` and owns only the
//! membership map — never block metadata (see `block-membership` spec).

pub mod aggregate;
pub mod commands;
pub mod error;
pub mod events;
pub mod policy;
pub mod ports;
pub mod views;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use aggregate::{BlockMembership, MembershipMetadata};
pub use commands::{
    AcceptInvitation, BootstrapOwner, GrantRole, InviteMember, LeaveBlock, RemoveMember,
};
pub use error::MembershipError;
pub use events::MembershipEvent;
pub use ports::{MembershipCommands, MembershipRepository};
pub use views::{MembershipStateKind, MembershipView};

/// Block-scoped costume-department role.
///
/// Roles are **domain-local** and **block-scoped** (Decision 4): the same
/// `UserId` may hold a different `Role` in two blocks of the same season
/// because staff rotate roles at Block boundaries. The initial v1 set is
/// `CostumeDesigner` + `WardrobeSupervisor`, plus `CostumeAssistant` which is
/// the default role assigned to the block creator during the owner bootstrap
/// (see `BootstrapOwner`).
///
/// **Ubiquitous Language is English.** The enum variants and their `snake_case`
/// serde form are the canonical domain vocabulary, so events and projection
/// rows are persisted as English strings (`"costume_designer"`,
/// `"wardrobe_supervisor"`, `"costume_assistant"`).
///
/// The enum is **open for additive extension** (see `block-membership` spec,
/// "Initial role set"): adding a new variant is a non-breaking change for
/// writers, but renaming or removing an existing variant is a breaking change
/// requiring a separate proposal. Variants are serialized by their stable
/// `snake_case` name, so events/rows written today stay readable after a
/// future addition.
///
/// `OpsAdmin` (issue #409) is the one deployment-scoped capability: it rides
/// on block-scoped membership rows like every other role, but the ops
/// predicates check it across **all** blocks (`has_active_ops_role`) because
/// projector health is deployment-wide infrastructure state, not production
/// data. It cannot be granted through the block-scoped membership API by
/// non-ops callers (API-edge escalation guard in the `invite_member` /
/// `grant_role` handlers); the first ops holder is bootstrapped via the
/// `OPS_ADMIN_SUBS` environment allowlist (see the API policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Costume designer (Kostümbildner*in*).
    CostumeDesigner,
    /// Wardrobe supervisor (Garderobier*in*).
    WardrobeSupervisor,
    /// Costume assistant (Kostümassistent*in*) — default role for the block
    /// creator owner bootstrap (see `BootstrapOwner` / Decision A).
    CostumeAssistant,
    /// Deployment-scoped operator capability (issue #409): grants access to
    /// the ops surface (`GET /v1/ops/projector-health`) and the right to
    /// grant further ops roles. Checked across all blocks; see the enum doc.
    OpsAdmin,
}

impl Role {
    /// Plain-text token of the variant — the **storage representation** of
    /// the `projection_membership.role` column.
    ///
    /// Deliberately distinct from the serde form: `Role` serializes to JSON
    /// (`"costume_designer"`) on the wire, while the column stores the bare
    /// token (`costume_designer`) so the membership authz predicates can
    /// compare it against a plain SQL string literal. A unit test pins both
    /// representations to the same `snake_case` token so they cannot drift.
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::CostumeDesigner => "costume_designer",
            Role::WardrobeSupervisor => "wardrobe_supervisor",
            Role::CostumeAssistant => "costume_assistant",
            Role::OpsAdmin => "ops_admin",
        }
    }

    /// Inverse of [`Role::as_str`]: `None` for an unknown token.
    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "costume_designer" => Some(Role::CostumeDesigner),
            "wardrobe_supervisor" => Some(Role::WardrobeSupervisor),
            "costume_assistant" => Some(Role::CostumeAssistant),
            "ops_admin" => Some(Role::OpsAdmin),
            _ => None,
        }
    }
}
