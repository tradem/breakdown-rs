// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]

use breakdown_core::es::{Aggregate, HandleCommand};
use breakdown_core::membership::aggregate::MembershipState;
use breakdown_core::membership::*;
use breakdown_core::shared::{BlockId, EventMetadata, ProjectId, Provenance, UserId};

/// Build the trusted command metadata for the given `actor` (`LeaveBlock`
/// reads the authenticated actor from it, Decision 6).
fn actor_metadata(actor: Option<UserId>) -> EventMetadata {
    EventMetadata {
        actor,
        provenance: Provenance::Human,
        project_id: None,
    }
}

/// Replay events onto the aggregate (membership uses a non-`()` metadata, so
/// `test_support::replay_events` does not apply).
fn replay(agg: &mut BlockMembership, events: impl IntoIterator<Item = MembershipEvent>) {
    for e in events {
        agg.apply(&e, &EventMetadata::default());
    }
}

/// Dispatch a command and apply its emitted events to `agg` in one step.
///
/// Takes a closure so the immutable borrow during `handle` ends before the
/// mutable borrow in `replay` — this avoids a borrow conflict in the caller
/// that would occur with `replay(&mut agg, agg.handle(..).unwrap())`.
fn run(
    agg: &mut BlockMembership,
    f: impl FnOnce(&BlockMembership) -> Result<Vec<MembershipEvent>, MembershipError>,
) {
    let events = f(agg).expect("command should succeed");
    replay(agg, events);
}

fn block_id() -> BlockId {
    BlockId::new()
}

fn project_id() -> ProjectId {
    ProjectId::new()
}

fn user(sub: &str) -> UserId {
    UserId::from_sub(sub.to_string())
}

#[test]
fn invite_emits_member_invited_and_is_pending() {
    let agg = BlockMembership::default();
    let cmd = InviteMember {
        block_id: block_id(),
        project_id: project_id(),
        user_id: user("alice"),
        role: Role::CostumeDesigner,
    };
    let events = agg.handle(cmd, 0).unwrap();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0],
        MembershipEvent::MemberInvited {
            role: Role::CostumeDesigner,
            ..
        }
    ));
}

#[test]
fn re_invite_existing_user_is_rejected() {
    let mut agg = BlockMembership::default();
    let cmd = InviteMember {
        block_id: block_id(),
        project_id: project_id(),
        user_id: user("alice"),
        role: Role::CostumeDesigner,
    };
    run(&mut agg, |a| a.handle(cmd.clone(), 0));

    let result = agg.handle(cmd, 0);
    assert!(matches!(
        result,
        Err(MembershipError::AlreadyInvited { .. })
    ));
}

#[test]
fn accept_pending_invitation_becomes_active() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let alice = user("alice");
    run(&mut agg, |a| {
        a.handle(
            InviteMember {
                block_id: b,
                project_id: project_id(),
                user_id: alice.clone(),
                role: Role::CostumeDesigner,
            },
            0,
        )
    });

    let events = agg
        .handle(
            AcceptInvitation {
                block_id: b,
                project_id: project_id(),
                user_id: alice.clone(),
            },
            0,
        )
        .unwrap();
    assert!(matches!(
        events[0],
        MembershipEvent::InvitationAccepted {
            role: Role::CostumeDesigner,
            ..
        }
    ));
    replay(&mut agg, events);
    assert!(matches!(
        agg.members.get(&alice),
        Some(MembershipState::Active {
            role: Role::CostumeDesigner
        })
    ));
}

#[test]
fn accept_without_pending_is_rejected() {
    let agg = BlockMembership::default();
    let result = agg.handle(
        AcceptInvitation {
            block_id: block_id(),
            project_id: project_id(),
            user_id: user("bob"),
        },
        0,
    );
    assert!(matches!(
        result,
        Err(MembershipError::NoPendingInvitation { .. })
    ));
}

#[test]
fn grant_role_to_active_member_replaces_role() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let bob = user("bob");
    run(&mut agg, |a| {
        a.handle(
            InviteMember {
                block_id: b,
                project_id: project_id(),
                user_id: bob.clone(),
                role: Role::CostumeDesigner,
            },
            0,
        )
    });
    run(&mut agg, |a| {
        a.handle(
            AcceptInvitation {
                block_id: b,
                project_id: project_id(),
                user_id: bob.clone(),
            },
            0,
        )
    });

    let events = agg
        .handle(
            GrantRole {
                block_id: b,
                project_id: project_id(),
                user_id: bob.clone(),
                role: Role::WardrobeSupervisor,
            },
            0,
        )
        .unwrap();
    assert!(matches!(
        events[0],
        MembershipEvent::RoleGranted {
            role: Role::WardrobeSupervisor,
            ..
        }
    ));
    replay(&mut agg, events);
    assert!(matches!(
        agg.members.get(&bob),
        Some(MembershipState::Active {
            role: Role::WardrobeSupervisor
        })
    ));
}

#[test]
fn grant_role_to_non_member_is_rejected() {
    let agg = BlockMembership::default();
    let result = agg.handle(
        GrantRole {
            block_id: block_id(),
            project_id: project_id(),
            user_id: user("carol"),
            role: Role::WardrobeSupervisor,
        },
        0,
    );
    assert!(matches!(
        result,
        Err(MembershipError::NotActiveMember { .. })
    ));
}

#[test]
fn remove_active_member_emits_member_removed() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let dave = user("dave");
    run(&mut agg, |a| {
        a.handle(
            InviteMember {
                block_id: b,
                project_id: project_id(),
                user_id: dave.clone(),
                role: Role::WardrobeSupervisor,
            },
            0,
        )
    });
    run(&mut agg, |a| {
        a.handle(
            AcceptInvitation {
                block_id: b,
                project_id: project_id(),
                user_id: dave.clone(),
            },
            0,
        )
    });

    let events = agg
        .handle(
            RemoveMember {
                block_id: b,
                project_id: project_id(),
                user_id: dave.clone(),
            },
            0,
        )
        .unwrap();
    assert!(matches!(events[0], MembershipEvent::MemberRemoved { .. }));
    replay(&mut agg, events);
    assert!(!agg.members.contains_key(&dave));
}

#[test]
fn remove_non_member_is_rejected() {
    let agg = BlockMembership::default();
    let result = agg.handle(
        RemoveMember {
            block_id: block_id(),
            project_id: project_id(),
            user_id: user("eve"),
        },
        0,
    );
    assert!(matches!(
        result,
        Err(MembershipError::NotActiveMember { .. })
    ));
}

#[test]
fn leave_block_as_active_member_removes_self() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let frank = user("frank");
    run(&mut agg, |a| {
        a.handle(
            InviteMember {
                block_id: b,
                project_id: project_id(),
                user_id: frank.clone(),
                role: Role::CostumeDesigner,
            },
            0,
        )
    });
    run(&mut agg, |a| {
        a.handle(
            AcceptInvitation {
                block_id: b,
                project_id: project_id(),
                user_id: frank.clone(),
            },
            0,
        )
    });

    let events = agg
        .handle_with_metadata(
            LeaveBlock {
                block_id: b,
                project_id: project_id(),
            },
            0,
            &actor_metadata(Some(frank.clone())),
        )
        .unwrap();
    assert!(matches!(
        events[0],
        MembershipEvent::MemberRemoved { ref user_id, .. }
            if *user_id == frank
    ));
    replay(&mut agg, events);
    assert!(!agg.members.contains_key(&frank));
}

#[test]
fn leave_block_without_actor_is_rejected() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let grace = user("grace");
    run(&mut agg, |a| {
        a.handle(
            InviteMember {
                block_id: b,
                project_id: project_id(),
                user_id: grace.clone(),
                role: Role::CostumeDesigner,
            },
            0,
        )
    });
    run(&mut agg, |a| {
        a.handle(
            AcceptInvitation {
                block_id: b,
                project_id: project_id(),
                user_id: grace.clone(),
            },
            0,
        )
    });

    let result = agg.handle(
        LeaveBlock {
            block_id: b,
            project_id: project_id(),
        },
        0,
    );
    assert!(matches!(result, Err(MembershipError::MissingActor)));
}

#[test]
fn leave_block_as_non_member_is_rejected() {
    let agg = BlockMembership::default();
    let result = agg.handle_with_metadata(
        LeaveBlock {
            block_id: block_id(),
            project_id: project_id(),
        },
        0,
        &actor_metadata(Some(user("heidi"))),
    );
    assert!(matches!(
        result,
        Err(MembershipError::NotActiveMember { .. })
    ));
}

#[test]
fn bootstrap_owner_seeds_first_active_member() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let owner = user("owner");
    let events = agg
        .handle_with_metadata(
            BootstrapOwner {
                block_id: b,
                project_id: project_id(),
                user_id: owner.clone(),
                role: Role::CostumeAssistant,
            },
            0,
            &actor_metadata(Some(owner.clone())),
        )
        .unwrap();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0],
        MembershipEvent::OwnerBootstrapped {
            role: Role::CostumeAssistant,
            ..
        }
    ));
    replay(&mut agg, events);
    assert!(matches!(
        agg.members.get(&owner),
        Some(MembershipState::Active {
            role: Role::CostumeAssistant
        })
    ));
}

#[test]
fn bootstrap_owner_twice_is_rejected() {
    let mut agg = BlockMembership::default();
    let b = block_id();
    let owner = user("owner");
    run(&mut agg, |a| {
        a.handle_with_metadata(
            BootstrapOwner {
                block_id: b,
                project_id: project_id(),
                user_id: owner.clone(),
                role: Role::CostumeAssistant,
            },
            0,
            &actor_metadata(Some(owner.clone())),
        )
    });

    let result = agg.handle_with_metadata(
        BootstrapOwner {
            block_id: b,
            project_id: project_id(),
            user_id: user("other"),
            role: Role::CostumeDesigner,
        },
        0,
        &actor_metadata(Some(owner)),
    );
    assert!(matches!(
        result,
        Err(MembershipError::BootstrapNotAllowed { .. })
    ));
}
