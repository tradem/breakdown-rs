// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.2 (neuralwatt)
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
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
//! Tier-3 / Tier-4 integration tests for the membership write path.
//!
//! These black-box tests drive the full `command → SierraDB → projector →
//! PostgreSQL projection → read-back` chain (ADR-016) against ephemeral
//! containers managed by `testcontainers`, mirroring
//! `audit_projector_tests.rs`. They are the membership analogue of the
//! `block-membership` spec's write-side acceptance criteria (task 10.5).

mod fixtures;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use breakdown_core::block::commands::CreateBlock;
use breakdown_core::block::ports::{BlockCommands, BlockRepository};
use breakdown_core::error::DomainError;
use breakdown_core::membership::events::MembershipEvent;
use breakdown_core::membership::views::{MembershipStateKind, MembershipView};
use breakdown_core::membership::{
    AcceptInvitation, BootstrapOwner, GrantRole, InviteMember, LeaveBlock, MembershipCommands,
    MembershipRepository, RemoveMember, Role,
};
use breakdown_core::shared::{BlockId, ProjectId, SeasonId, UserId};
use infra::event_store::{BlockCommandsImpl, MembershipCommandsImpl};
use infra::projectors::{spawn_block_projector, spawn_membership_projector};
use infra::queries::{BlockRepositoryImpl, MembershipRepositoryImpl};
use kameo_es::command_service::CommandService;
use redis::Client as RedisClient;
use sqlx::PgPool;
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

/// Bounded-retry window for the projector to catch up (ADR-015 eventual
/// consistency). Mirrors the scene/audit projector integration tests.
const PROJECTION_DEADLINE: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// Wait until the membership projection has at least `min` rows for `block_id`.
async fn await_membership_count(
    repo: &MembershipRepositoryImpl,
    block_id: BlockId,
    min: usize,
) -> Result<Vec<MembershipView>> {
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        let members = repo
            .list_by_block(block_id, 100, 0)
            .await
            .map_err(|e| anyhow!(e.to_string()))?;
        if members.len() >= min {
            return Ok(members);
        }
        if std::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: membership rows for Block({}) = {} (expected >= {min}) \
                 within {PROJECTION_DEADLINE:?}",
                block_id.0,
                members.len()
            );
        }
    }
}

/// Wait until `user_id`'s projected role equals `expected` (role-change lag).
async fn await_member_role(
    repo: &MembershipRepositoryImpl,
    block_id: BlockId,
    user_id: UserId,
    expected: Role,
) -> Result<MembershipView> {
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        if let Some(m) = repo
            .find(block_id, user_id.clone())
            .await
            .map_err(|e| anyhow!(e.to_string()))?
            && m.role == expected
        {
            return Ok(m);
        }
        if std::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: {user_id:?} role not updated to {expected:?} \
                 within {PROJECTION_DEADLINE:?}"
            );
        }
    }
}

/// Wait until `user_id` is no longer present in the projection (removal lag).
async fn await_member_absent(
    repo: &MembershipRepositoryImpl,
    block_id: BlockId,
    user_id: UserId,
) -> Result<()> {
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        let present = repo
            .find(block_id, user_id.clone())
            .await
            .map_err(|e| anyhow!(e.to_string()))?
            .is_some();
        if !present {
            return Ok(());
        }
        if std::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: {user_id:?} still present after removal \
                 within {PROJECTION_DEADLINE:?}"
            );
        }
    }
}

/// Wait until `user_id`'s projected membership state equals `expected`.
///
/// Distinct from [`await_member_role`]: an invite is projected with its final
/// role already set but `state = Pending`, so role alone cannot distinguish
/// "invited" from "accepted".
async fn await_member_state(
    repo: &MembershipRepositoryImpl,
    block_id: BlockId,
    user_id: UserId,
    expected: MembershipStateKind,
) -> Result<MembershipView> {
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        if let Some(m) = repo
            .find(block_id, user_id.clone())
            .await
            .map_err(|e| anyhow!(e.to_string()))?
            && m.state == expected
        {
            return Ok(m);
        }
        if std::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: {user_id:?} state not updated to {expected:?} \\
                 within {PROJECTION_DEADLINE:?}"
            );
        }
    }
}

/// Wait until the block projection row exists — the project-scoped audit gate
/// joins on `projection_block.project_id` (issue #342).
async fn await_block_projected(pool: &PgPool, block_id: Uuid) -> Result<()> {
    let blocks = BlockRepositoryImpl::new(pool.clone());
    let deadline = std::time::Instant::now() + PROJECTION_DEADLINE;
    loop {
        match blocks.find_by_id(block_id).await {
            Ok(_) => return Ok(()),
            // Projection lag: the row is not there yet — keep polling.
            Err(DomainError::NotFound { .. }) => {}
            // A genuine repository failure (SQL, row decoding) is not absence:
            // surface it immediately instead of masking it as projection lag.
            Err(other) => return Err(anyhow!(other.to_string())),
        }
        if std::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        } else {
            bail!(
                "projection lag: Block({block_id}) not projected \\
                 within {PROJECTION_DEADLINE:?}"
            );
        }
    }
}

/// `has_active_membership_in_project` with the `DomainError` mapped into
/// `anyhow` (test ergonomics).
async fn in_project(
    repo: &MembershipRepositoryImpl,
    project_id: ProjectId,
    user_id: UserId,
) -> Result<bool> {
    repo.has_active_membership_in_project(project_id, user_id)
        .await
        .map_err(|e| anyhow!(e.to_string()))
}

/// Spin up Postgres + SierraDB + the membership projector, and a SierraDB-backed
/// `CommandService` (full command → SierraDB → projector → PG chain).
fn test_project_id() -> ProjectId {
    ProjectId::from_uuid(uuid::Uuid::now_v7())
}

async fn init_membership() -> Result<(
    Projectors,
    PgPool,
    CommandService,
    ContainerAsync<Postgres>,
    ContainerAsync<fixtures::SierraDbImage>,
)> {
    let (pool, pg_guard) = fixtures::spawn_postgres().await?;
    let (sierra_client, _sierra_conn, sierra_guard) = fixtures::spawn_sierradb().await?;

    // Each spawner returns the `Supervisor` of its loop as well as the actor, and
    // that value is what keeps the loop alive — so it is handed to the case, not
    // dropped here (issue #1066; the process-global registry it used to go into
    // is gone).
    let projectors: Projectors = vec![
        // The membership projector (subscribes to `membership-*` streams).
        spawn_membership_projector(
            pool.clone(),
            Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
        // The block projector feeds `projection_block.project_id`, the column the
        // project-scoped audit gate joins on (issue #342).
        spawn_block_projector(
            pool.clone(),
            Arc::clone(&sierra_client),
            infra::projectors::ProjectorFlushConfig::test_profile(),
        )
        .await?
        .into_supervisor(),
    ];
    // Let the subscription settle before appending events.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let cmd_service = CommandService::new(sierra_client.get_multiplexed_async_connection().await?);
    Ok((projectors, pool, cmd_service, pg_guard, sierra_guard))
}

/// The projectors `init_membership` starts, owned by the caller for the case's
/// duration (issue #1066).
type Projectors = Vec<infra::projectors::supervisor::Supervisor>;

/// EAPPEND a `MembershipEvent` to a SierraDB stream (CBOR payload), mirroring
/// the audit projector round-trip helper.
async fn eappend_membership(
    client: &Arc<RedisClient>,
    stream_id: &str,
    event_name: &str,
    expected_version: &str,
    event: &MembershipEvent,
) -> Result<()> {
    let mut payload = Vec::new();
    ciborium::into_writer(event, &mut payload).map_err(|e| anyhow!("CBOR encode failed: {e}"))?;
    let now_ms = jiff::Timestamp::now()
        .as_millisecond()
        .try_into()
        .unwrap_or(0u64);
    let mut conn = client.get_multiplexed_async_connection().await?;
    let _resp: redis::Value = redis::cmd("EAPPEND")
        .arg(stream_id)
        .arg(event_name)
        .arg("EXPECTED_VERSION")
        .arg(expected_version)
        .arg("PAYLOAD")
        .arg(&payload)
        .arg("TIMESTAMP")
        .arg(now_ms.to_string().as_bytes())
        .query_async(&mut conn)
        .await
        .map_err(|e| anyhow!("EAPPEND {event_name} failed: {e}"))?;
    Ok(())
}

/// Tier-4: a full `BootstrapOwner` → `InviteMember` → `AcceptInvitation`
/// command sequence is written to SierraDB (via `MembershipCommandsImpl`) and
/// projected into the `projection_membership` read model (command → SierraDB →
/// projector → PG), then read back through `MembershipRepositoryImpl`.
#[tokio::test]
async fn command_invite_accept_round_trips_into_membership_projection() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let block_id = BlockId::from_uuid(Uuid::now_v7());
    let owner = UserId::from_sub("owner-a");
    let invitee = UserId::from_sub("invitee-b");

    // Bootstrap the block's first (owner) member.
    membership
        .bootstrap_owner(
            owner.clone(),
            BootstrapOwner {
                block_id,
                project_id: test_project_id(),
                user_id: owner.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await?;

    // Owner invites a second user (pending until accepted).
    membership
        .invite(
            owner.clone(),
            InviteMember {
                block_id,
                project_id: test_project_id(),
                user_id: invitee.clone(),
                role: Role::CostumeDesigner,
            },
        )
        .await?;

    // Invitee accepts → becomes an active member with the invited role.
    membership
        .accept_invitation(
            invitee.clone(),
            AcceptInvitation {
                block_id,
                project_id: test_project_id(),
                user_id: invitee.clone(),
            },
        )
        .await?;

    // Wait for the projection to reflect both active members.
    let members = await_membership_count(&repo, block_id, 2).await?;
    assert_eq!(members.len(), 2, "both members projected");

    // Owner: active, costume_assistant.
    let owner_view = repo
        .find(block_id, owner.clone())
        .await?
        .expect("owner must be projected");
    assert_eq!(owner_view.user_id, owner);
    assert_eq!(owner_view.role, Role::CostumeAssistant);
    assert_eq!(owner_view.state, MembershipStateKind::Active);

    // Invitee: active, costume_designer (role carried from the invitation).
    let invitee_view = repo
        .find(block_id, invitee.clone())
        .await?
        .expect("invitee must be projected");
    assert_eq!(invitee_view.user_id, invitee);
    assert_eq!(invitee_view.role, Role::CostumeDesigner);
    assert_eq!(invitee_view.state, MembershipStateKind::Active);

    Ok(())
}

/// Tier-4: a `GrantRole` → `RemoveMember` → `LeaveBlock` command sequence is
/// projected correctly — role replacement, full removal, and self-service
/// leave (the actor leaves themselves, not another member).
#[tokio::test]
async fn command_grant_remove_leave_round_trips_into_membership_projection() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let block_id = BlockId::from_uuid(Uuid::now_v7());
    let owner = UserId::from_sub("owner-a");
    let member = UserId::from_sub("member-c");

    membership
        .bootstrap_owner(
            owner.clone(),
            BootstrapOwner {
                block_id,
                project_id: test_project_id(),
                user_id: owner.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await?;
    membership
        .invite(
            owner.clone(),
            InviteMember {
                block_id,
                project_id: test_project_id(),
                user_id: member.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await?;
    membership
        .accept_invitation(
            member.clone(),
            AcceptInvitation {
                block_id,
                project_id: test_project_id(),
                user_id: member.clone(),
            },
        )
        .await?;

    // Owner grants the member a new role.
    membership
        .grant_role(
            owner.clone(),
            GrantRole {
                block_id,
                project_id: test_project_id(),
                user_id: member.clone(),
                role: Role::WardrobeSupervisor,
            },
        )
        .await?;

    let granted =
        await_member_role(&repo, block_id, member.clone(), Role::WardrobeSupervisor).await?;
    assert_eq!(granted.state, MembershipStateKind::Active);

    // Owner removes the member entirely.
    membership
        .remove_member(
            owner.clone(),
            RemoveMember {
                block_id,
                project_id: test_project_id(),
                user_id: member.clone(),
            },
        )
        .await?;
    await_member_absent(&repo, block_id, member.clone()).await?;

    // Owner leaves via self-service.
    membership
        .leave_block(
            owner.clone(),
            LeaveBlock {
                block_id,
                project_id: test_project_id(),
            },
        )
        .await?;
    await_member_absent(&repo, block_id, owner.clone()).await?;

    // The block is now empty.
    let remaining = repo
        .list_by_block(block_id, 100, 0)
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    assert!(remaining.is_empty(), "no members should remain");

    Ok(())
}

/// Tier-3: projector idempotency under event redelivery (ADR-016).
///
/// Appends `OwnerBootstrapped` for the owner, then re-appends the *same* event
/// (redelivery — a fresh SierraDB append with a new `event.id`), then appends a
/// *distinct* `MemberInvited`. Because the membership projector upserts on the
/// `(block_id, user_id)` key, the redelivery does not create a duplicate row:
/// exactly 2 membership rows appear (owner active + invitee pending).
#[tokio::test]
async fn membership_projector_is_idempotent_under_redelivery() -> Result<()> {
    let (pool, _pg) = fixtures::spawn_postgres().await?;
    let (redis_client, _sierra_conn, _sierra) = fixtures::spawn_sierradb().await?;

    let _mp = spawn_membership_projector(
        pool.clone(),
        Arc::clone(&redis_client),
        infra::projectors::ProjectorFlushConfig::test_profile(),
    )
    .await?;
    let repo = MembershipRepositoryImpl::new(pool);

    let block_id = Uuid::now_v7();
    let owner = UserId::from_sub("owner-a");
    let invitee = UserId::from_sub("invitee-b");
    // Stream id == block id (category "membership"), matching the command path.
    let stream_id = format!("membership-{block_id}");

    let bootstrap = MembershipEvent::OwnerBootstrapped {
        block_id: BlockId::from_uuid(block_id),
        user_id: owner.clone(),
        role: Role::CostumeAssistant,
    };

    eappend_membership(
        &redis_client,
        &stream_id,
        "OwnerBootstrapped",
        "EMPTY",
        &bootstrap,
    )
    .await?;
    let members = await_membership_count(&repo, BlockId::from_uuid(block_id), 1).await?;
    assert_eq!(members.len(), 1, "first bootstrap projected");
    assert_eq!(members[0].state, MembershipStateKind::Active);

    // Redelivery of the same logical event (fresh SierraDB append → new event.id).
    eappend_membership(
        &redis_client,
        &stream_id,
        "OwnerBootstrapped",
        "0",
        &bootstrap,
    )
    .await?;

    let invite = MembershipEvent::MemberInvited {
        block_id: BlockId::from_uuid(block_id),
        user_id: invitee.clone(),
        role: Role::CostumeDesigner,
    };
    eappend_membership(&redis_client, &stream_id, "MemberInvited", "1", &invite).await?;

    let members = await_membership_count(&repo, BlockId::from_uuid(block_id), 2).await?;
    assert_eq!(
        members.len(),
        2,
        "redelivery must not duplicate the membership row"
    );

    let owner_row = members
        .iter()
        .find(|m| m.user_id == owner)
        .expect("owner projected");
    assert_eq!(owner_row.state, MembershipStateKind::Active);
    assert_eq!(owner_row.role, Role::CostumeAssistant);

    let invitee_row = members
        .iter()
        .find(|m| m.user_id == invitee)
        .expect("invitee projected");
    assert_eq!(invitee_row.state, MembershipStateKind::Pending);
    assert_eq!(invitee_row.role, Role::CostumeDesigner);

    Ok(())
}

/// Tier-4: `has_active_membership_in_project` — the tenant predicate behind the
/// project-scoped audit gate (issue #342).
///
/// `GET /v1/audit` filters the journal by the `project_id` **query parameter**,
/// so its gate cannot rely on the caller's active block. The predicate walks
/// membership → block → project and must be true **only** for an *active* member
/// of a block that belongs to the queried project.
#[tokio::test]
async fn has_active_membership_in_project_scopes_the_audit_gate_by_project() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc.clone());
    let blocks = BlockCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let project_id = test_project_id();
    let foreign_project = test_project_id();
    let season_id = SeasonId::new();
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    let owner = UserId::from_sub("owner-a");
    let invitee = UserId::from_sub("invitee-b");
    let outsider = UserId::from_sub("outsider-z");

    // The block must be projected first: the query joins on
    // `projection_block.project_id`.
    blocks
        .create(
            owner.clone(),
            CreateBlock {
                id: block_id.0,
                season_id,
                project_id,
                number: 1,
                start_date: None,
                end_date: None,
            },
        )
        .await?;
    await_block_projected(&pool, block_id.0).await?;

    membership
        .bootstrap_owner(
            owner.clone(),
            BootstrapOwner {
                block_id,
                project_id,
                user_id: owner.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await?;
    await_membership_count(&repo, block_id, 1).await?;

    // (1) Active member of a block of the project → authorized.
    assert!(
        in_project(&repo, project_id, owner.clone()).await?,
        "active member of the project must be authorized"
    );

    // (1b) Regression guard for the shared encoding: the season-scoped
    //      predicate lives in the same file and compares the very same
    //      columns, so a broken `role`/`state` token breaks it too.
    assert!(
        repo.has_active_costume_role_in_season(season_id, owner.clone())
            .await
            .map_err(|e| anyhow!(e.to_string()))?,
        "the season-scoped piece-role predicate must match the projected row"
    );

    // (2) No membership row at all → denied.
    assert!(
        !in_project(&repo, project_id, outsider.clone()).await?,
        "a user without any membership must be denied"
    );

    // (3) A *foreign* project → denied. This is the tenant boundary the gate
    //     exists for; a single-tenant deployment has exactly one project, so
    //     this assertion is the regression guard for multi-project data.
    assert!(
        !in_project(&repo, foreign_project, owner.clone()).await?,
        "membership in one project must not authorize another project"
    );

    // (4) A pending invitee is not yet an *active* member → denied.
    membership
        .invite(
            owner.clone(),
            InviteMember {
                block_id,
                project_id,
                user_id: invitee.clone(),
                role: Role::CostumeDesigner,
            },
        )
        .await?;
    await_member_state(
        &repo,
        block_id,
        invitee.clone(),
        MembershipStateKind::Pending,
    )
    .await?;
    assert!(
        !in_project(&repo, project_id, invitee.clone()).await?,
        "a pending invitee must not be authorized"
    );

    // (5) After acceptance the invitee is active → authorized (role-agnostic:
    //     PieceDesigner is not a piece-dept-only grant).
    membership
        .accept_invitation(
            invitee.clone(),
            AcceptInvitation {
                block_id,
                project_id,
                user_id: invitee.clone(),
            },
        )
        .await?;
    await_member_state(
        &repo,
        block_id,
        invitee.clone(),
        MembershipStateKind::Active,
    )
    .await?;
    assert!(
        in_project(&repo, project_id, invitee.clone()).await?,
        "an active member must be authorized regardless of role"
    );

    // (6) Removal revokes access immediately (no stale grant).
    membership
        .remove_member(
            owner.clone(),
            RemoveMember {
                block_id,
                project_id,
                user_id: invitee.clone(),
            },
        )
        .await?;
    await_member_absent(&repo, block_id, invitee.clone()).await?;
    assert!(
        !in_project(&repo, project_id, invitee.clone()).await?,
        "a removed member must lose access"
    );

    Ok(())
}

/// Create a block in (`season_id`, `project_id`) and bootstrap `user` as its
/// owner with `role`, waiting until both the block row (the season/project
/// scope the predicates join on) and the membership row are projected.
#[expect(
    clippy::too_many_arguments,
    reason = "test helper takes the full fixture set explicitly; a params struct would only rename the arity"
)]
async fn seed_block_with_owner(
    blocks: &BlockCommandsImpl,
    membership: &MembershipCommandsImpl,
    pool: &PgPool,
    repo: &MembershipRepositoryImpl,
    season_id: SeasonId,
    project_id: ProjectId,
    user: UserId,
    role: Role,
    number: i32,
) -> Result<BlockId> {
    let block_id = BlockId::from_uuid(Uuid::now_v7());
    blocks
        .create(
            user.clone(),
            CreateBlock {
                id: block_id.0,
                season_id,
                project_id,
                number,
                start_date: None,
                end_date: None,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_block_projected(pool, block_id.0).await?;
    membership
        .bootstrap_owner(
            user.clone(),
            BootstrapOwner {
                block_id,
                project_id,
                user_id: user,
                role,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_membership_count(repo, block_id, 1).await?;
    Ok(block_id)
}

/// `has_active_report_archive_role_in_season` with the `DomainError` mapped
/// into `anyhow` (test ergonomics).
async fn archive_role(
    repo: &MembershipRepositoryImpl,
    season_id: SeasonId,
    user_id: UserId,
) -> Result<bool> {
    repo.has_active_report_archive_role_in_season(season_id, user_id)
        .await
        .map_err(|e| anyhow!(e.to_string()))
}

/// `has_active_costume_role_in_season` with the `DomainError` mapped into
/// `anyhow` (test ergonomics).
async fn piece_role(
    repo: &MembershipRepositoryImpl,
    season_id: SeasonId,
    user_id: UserId,
) -> Result<bool> {
    repo.has_active_costume_role_in_season(season_id, user_id)
        .await
        .map_err(|e| anyhow!(e.to_string()))
}

/// `has_active_credential_role` with the `DomainError` mapped into `anyhow`
/// (test ergonomics).
async fn credential_role(repo: &MembershipRepositoryImpl, user_id: UserId) -> Result<bool> {
    repo.has_active_credential_role(user_id)
        .await
        .map_err(|e| anyhow!(e.to_string()))
}

/// Tier-4: `has_active_report_archive_role_in_season` — the predicate behind
/// the manual report-archival gate (`manual_archive_reports`, issue #348).
///
/// The allowlist is `costume_designer` + `wardrobe_supervisor`:
/// `costume_assistant` is deliberately excluded (manual archival is a
/// deliberate remediation action, not routine season work). Denial must hold
/// for the right reasons — pending invitees, removed members, strangers, and
/// callers whose only active block lives in a *different* season.
#[tokio::test]
async fn report_archive_role_allowlist_round_trips_through_real_sql() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc.clone());
    let blocks = BlockCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let project_id = test_project_id();
    let season_id = SeasonId::new();
    let other_season = SeasonId::new();

    let designer = UserId::from_sub("archive-designer");
    let supervisor = UserId::from_sub("archive-supervisor");
    let assistant = UserId::from_sub("archive-assistant");
    let foreign = UserId::from_sub("archive-foreign-season");
    let pending = UserId::from_sub("archive-pending");
    let removed = UserId::from_sub("archive-removed");
    let stranger = UserId::from_sub("archive-stranger");

    let home = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        designer.clone(),
        Role::CostumeDesigner,
        1,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        supervisor.clone(),
        Role::WardrobeSupervisor,
        2,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        assistant.clone(),
        Role::CostumeAssistant,
        3,
    )
    .await?;
    // Active member of a block in a different season: must be denied here.
    // NOTE: block numbers are unique per *project*
    // (`idx_projection_block_project_number`), so the foreign-season block
    // takes number 4, not 1 — reusing 1 would violate the unique index and
    // the projector could never insert the row (silent rollback, lag timeout).
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        other_season,
        project_id,
        foreign.clone(),
        Role::CostumeDesigner,
        4,
    )
    .await?;

    // Pending invitee in the home season: invited, never accepted.
    membership
        .invite(
            designer.clone(),
            InviteMember {
                block_id: home,
                project_id,
                user_id: pending.clone(),
                role: Role::CostumeDesigner,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(&repo, home, pending.clone(), MembershipStateKind::Pending).await?;

    // Removed member: invited + accepted, then removed by the block owner.
    membership
        .invite(
            designer.clone(),
            InviteMember {
                block_id: home,
                project_id,
                user_id: removed.clone(),
                role: Role::WardrobeSupervisor,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    membership
        .accept_invitation(
            removed.clone(),
            AcceptInvitation {
                block_id: home,
                project_id,
                user_id: removed.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(&repo, home, removed.clone(), MembershipStateKind::Active).await?;
    membership
        .remove_member(
            designer.clone(),
            RemoveMember {
                block_id: home,
                project_id,
                user_id: removed.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_absent(&repo, home, removed.clone()).await?;

    // Allowlist: designer and supervisor are granted …
    assert!(
        archive_role(&repo, season_id, designer.clone()).await?,
        "an active costume_designer must hold the manual archive role"
    );
    assert!(
        archive_role(&repo, season_id, supervisor.clone()).await?,
        "an active wardrobe_supervisor must hold the manual archive role"
    );
    // … the assistant is excluded …
    assert!(
        !archive_role(&repo, season_id, assistant.clone()).await?,
        "an active costume_assistant must NOT hold the manual archive role"
    );
    // … and denial holds for the right reasons: foreign season, pending
    // invite, removed member, and a stranger with no membership at all.
    assert!(
        !archive_role(&repo, season_id, foreign.clone()).await?,
        "membership in another season must not grant the archive role"
    );
    assert!(
        !archive_role(&repo, season_id, pending.clone()).await?,
        "a pending invitee must not hold the manual archive role"
    );
    assert!(
        !archive_role(&repo, season_id, removed.clone()).await?,
        "a removed member must lose the manual archive role"
    );
    assert!(
        !archive_role(&repo, season_id, stranger.clone()).await?,
        "a user without any membership must not hold the manual archive role"
    );

    Ok(())
}

/// Tier-4: `has_active_costume_role_in_season` — the shared predicate behind
/// the photo gate family (`upload/get/delete_piece_photo`,
/// `link/unlink_continuity_photo`) and the JSON/PDF report family
/// (`dispo/shoot_day/soll_ist_report` and their `_pdf` twins, issue #348).
///
/// All three piece-dept roles grant access. This pins the deny side
/// against real SQL (only positive coverage existed before): pending and
/// removed members are denied, and so is a caller whose only active block is
/// in another season — the cross-season analogue of the audit gate's
/// tenant boundary.
#[tokio::test]
async fn piece_role_gate_families_round_trip_through_real_sql() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc.clone());
    let blocks = BlockCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let project_id = test_project_id();
    let season_id = SeasonId::new();
    let other_season = SeasonId::new();

    let designer = UserId::from_sub("piece-designer");
    let supervisor = UserId::from_sub("piece-supervisor");
    let assistant = UserId::from_sub("piece-assistant");
    let foreign = UserId::from_sub("piece-foreign-season");
    let pending = UserId::from_sub("piece-pending");
    let removed = UserId::from_sub("piece-removed");
    let stranger = UserId::from_sub("piece-stranger");

    let home = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        designer.clone(),
        Role::CostumeDesigner,
        1,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        supervisor.clone(),
        Role::WardrobeSupervisor,
        2,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        assistant.clone(),
        Role::CostumeAssistant,
        3,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        other_season,
        project_id,
        foreign.clone(),
        Role::CostumeDesigner,
        4, // project-unique (`idx_projection_block_project_number`); see note above.
    )
    .await?;

    membership
        .invite(
            designer.clone(),
            InviteMember {
                block_id: home,
                project_id,
                user_id: pending.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(&repo, home, pending.clone(), MembershipStateKind::Pending).await?;

    membership
        .invite(
            designer.clone(),
            InviteMember {
                block_id: home,
                project_id,
                user_id: removed.clone(),
                role: Role::CostumeDesigner,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    membership
        .accept_invitation(
            removed.clone(),
            AcceptInvitation {
                block_id: home,
                project_id,
                user_id: removed.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(&repo, home, removed.clone(), MembershipStateKind::Active).await?;
    membership
        .remove_member(
            designer.clone(),
            RemoveMember {
                block_id: home,
                project_id,
                user_id: removed.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_absent(&repo, home, removed.clone()).await?;

    // All three piece-dept roles open the photo and report gates …
    assert!(
        piece_role(&repo, season_id, designer.clone()).await?,
        "an active costume_designer must hold the piece role"
    );
    assert!(
        piece_role(&repo, season_id, supervisor.clone()).await?,
        "an active wardrobe_supervisor must hold the piece role"
    );
    assert!(
        piece_role(&repo, season_id, assistant.clone()).await?,
        "an active costume_assistant must hold the piece role"
    );
    // … while pending, removed, foreign-season, and stranger callers are
    // denied — the 403 side of every photo and report handler gate.
    assert!(
        !piece_role(&repo, season_id, pending.clone()).await?,
        "a pending invitee must not hold the piece role"
    );
    assert!(
        !piece_role(&repo, season_id, removed.clone()).await?,
        "a removed member must lose the piece role"
    );
    assert!(
        !piece_role(&repo, season_id, foreign.clone()).await?,
        "membership in another season must not grant the piece role"
    );
    assert!(
        !piece_role(&repo, season_id, stranger.clone()).await?,
        "a user without any membership must not hold the piece role"
    );

    Ok(())
}

/// Tier-4: `has_active_credential_role` — the predicate behind the settings
/// credential gate (`create/rotate_gdrive_credential`, `create_credential`,
/// `get/revoke_settings`, issue #348).
///
/// ADR-027 excludes `wardrobe_supervisor`: only `costume_designer` and
/// `costume_assistant` may manage AI-import credentials. The predicate is
/// global (any block, no season scope), so an active designer in *any* block
/// grants access while a removed member and a stranger are denied.
#[tokio::test]
async fn credential_role_allowlist_round_trips_through_real_sql() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc.clone());
    let blocks = BlockCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let project_id = test_project_id();
    let season_id = SeasonId::new();

    let designer = UserId::from_sub("credential-designer");
    let assistant = UserId::from_sub("credential-assistant");
    let supervisor = UserId::from_sub("credential-supervisor");
    let removed = UserId::from_sub("credential-removed");
    let stranger = UserId::from_sub("credential-stranger");

    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        designer.clone(),
        Role::CostumeDesigner,
        1,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        assistant.clone(),
        Role::CostumeAssistant,
        2,
    )
    .await?;
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        supervisor.clone(),
        Role::WardrobeSupervisor,
        3,
    )
    .await?;
    let leaver_block = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        removed.clone(),
        Role::CostumeDesigner,
        4,
    )
    .await?;
    // A designer who leaves their only block loses the credential role.
    membership
        .leave_block(
            removed.clone(),
            LeaveBlock {
                block_id: leaver_block,
                project_id,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_absent(&repo, leaver_block, removed.clone()).await?;

    // ADR-027 allowlist: designer + assistant granted …
    assert!(
        credential_role(&repo, designer.clone()).await?,
        "an active costume_designer must hold the credential role"
    );
    assert!(
        credential_role(&repo, assistant.clone()).await?,
        "an active costume_assistant must hold the credential role"
    );
    // … supervisor excluded …
    assert!(
        !credential_role(&repo, supervisor.clone()).await?,
        "an active wardrobe_supervisor must NOT hold the credential role (ADR-027)"
    );
    // … and former members plus strangers denied.
    assert!(
        !credential_role(&repo, removed.clone()).await?,
        "a member who left their only block must lose the credential role"
    );
    assert!(
        !credential_role(&repo, stranger.clone()).await?,
        "a user without any membership must not hold the credential role"
    );

    Ok(())
}

/// `has_active_ops_role` with the `DomainError` mapped into `anyhow`
/// (test ergonomics).
async fn ops_role(repo: &MembershipRepositoryImpl, user_id: UserId) -> Result<bool> {
    repo.has_active_ops_role(user_id)
        .await
        .map_err(|e| anyhow!(e.to_string()))
}

/// Tier-4: `has_active_ops_role` — the deployment-scoped predicate behind the
/// `GET /v1/ops/projector-health` gate and the ops escalation/demotion/
/// removal guards (issue #409, CodeRabbit review).
///
/// The predicate is global (any block, no season scope): an active
/// `ops_admin` in *any* block grants access. Deny side pinned against real
/// SQL per the #348 doctrine (fakes must not mask broken predicates): a
/// *pending* ops invite, a demoted ops holder, a member who left, every
/// piece-dept role and a stranger are all denied.
#[tokio::test]
async fn ops_role_gate_round_trips_through_real_sql() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc.clone());
    let blocks = BlockCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let project_id = test_project_id();
    let season_id = SeasonId::new();

    let ops = UserId::from_sub("ops-holder");
    let demoted = UserId::from_sub("ops-demoted");
    let pending = UserId::from_sub("ops-pending");
    let leaver = UserId::from_sub("ops-leaver");
    let designer = UserId::from_sub("ops-designer");
    let stranger = UserId::from_sub("ops-stranger");

    // 1) Active ops_admin in their own block — the grant path (bootstrap with
    //    the ops role; the membership API grant is covered by the handler
    //    tests and rides on the same GrantRole event).
    let ops_block = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        ops.clone(),
        Role::OpsAdmin,
        1,
    )
    .await?;
    assert!(
        ops_role(&repo, ops.clone()).await?,
        "an active ops_admin in any block must hold the ops role"
    );

    // 2) Demotion: GrantRole away from ops_admin must revoke the capability
    //    (the API edge guards this transition; the projection flip is what
    //    the gate actually reads).
    let demoted_block = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        demoted.clone(),
        Role::OpsAdmin,
        2,
    )
    .await?;
    membership
        .grant_role(
            demoted.clone(),
            GrantRole {
                block_id: demoted_block,
                project_id,
                user_id: demoted.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await?;
    await_member_role(
        &repo,
        demoted_block,
        demoted.clone(),
        Role::CostumeAssistant,
    )
    .await?;
    assert!(
        !ops_role(&repo, demoted.clone()).await?,
        "a demoted ops holder must lose the ops role"
    );

    // 3) Pending invite with the ops role: not yet active — denied.
    membership
        .invite(
            ops.clone(),
            InviteMember {
                block_id: ops_block,
                project_id,
                user_id: pending.clone(),
                role: Role::OpsAdmin,
            },
        )
        .await?;
    assert!(
        !ops_role(&repo, pending.clone()).await?,
        "a pending (not accepted) ops invite must NOT grant the ops role"
    );

    // 4) A member who leaves their only block loses the ops role.
    let leaver_block = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        leaver.clone(),
        Role::OpsAdmin,
        3,
    )
    .await?;
    membership
        .leave_block(
            leaver.clone(),
            LeaveBlock {
                block_id: leaver_block,
                project_id,
            },
        )
        .await?;
    await_member_absent(&repo, leaver_block, leaver.clone()).await?;
    assert!(
        !ops_role(&repo, leaver.clone()).await?,
        "a member who left their only block must lose the ops role"
    );

    // 5) The three piece-dept roles do NOT carry the ops capability.
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_id,
        project_id,
        designer.clone(),
        Role::CostumeDesigner,
        4,
    )
    .await?;
    assert!(
        !ops_role(&repo, designer.clone()).await?,
        "an active costume_designer must NOT hold the ops role"
    );

    // 6) Stranger: no membership at all.
    assert!(
        !ops_role(&repo, stranger.clone()).await?,
        "a user without any membership must not hold the ops role"
    );

    Ok(())
}

/// Tier-4: `has_active_costume_role_in_project` — the project-level predicate
/// behind the piece-photo gate as of issue #535 (ADR-035 B2/S2).
///
/// The truth table mirrors the season-scoped predicate one level up:
/// a piece-dept role in **any** active block of the project authorizes —
/// in particular a role in a *different season* of the same project (the
/// documented #535 widening) — while pending invitees, removed members,
/// non-piece roles and memberships of a *foreign* project stay denied.
#[tokio::test]
async fn piece_role_in_project_allowlist_round_trips_through_real_sql() -> Result<()> {
    let (_projectors, pool, cmd_svc, _pg, _sierra) = init_membership().await?;
    let membership = MembershipCommandsImpl::new(cmd_svc.clone());
    let blocks = BlockCommandsImpl::new(cmd_svc);
    let repo = MembershipRepositoryImpl::new(pool.clone());

    let project_id = test_project_id();
    let season_a = SeasonId::new();
    let season_b = SeasonId::new();
    let foreign_project = test_project_id();

    let designer = UserId::from_sub("project-designer");
    let assistant = UserId::from_sub("project-assistant");
    let cross_season = UserId::from_sub("project-cross-season");
    let pending = UserId::from_sub("project-pending");
    let removed = UserId::from_sub("project-removed");
    let stranger = UserId::from_sub("project-stranger");

    // (1) Active piece-dept role in a block of season A → authorized.
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_a,
        project_id,
        designer.clone(),
        Role::CostumeDesigner,
        1,
    )
    .await?;
    assert!(
        in_project_piece(&repo, project_id, designer.clone()).await?,
        "an active costume_designer in the project must be authorized"
    );

    // (2) Active piece-dept role in a block of season B (same project) →
    //     also authorized: the predicate is project-typed, the warm-up crew
    //     cross-season block carries the same grant.
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_b,
        project_id,
        cross_season.clone(),
        Role::WardrobeSupervisor,
        2,
    )
    .await?;
    assert!(
        in_project_piece(&repo, project_id, cross_season.clone()).await?,
        "an active wardrobe_supervisor in another season of the same project must be authorized (issue #535 widening)"
    );

    // (3) costume_assistant in a second block of season A → authorized.
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_a,
        project_id,
        assistant.clone(),
        Role::CostumeAssistant,
        3,
    )
    .await?;
    assert!(
        in_project_piece(&repo, project_id, assistant.clone()).await?,
        "an active costume_assistant in the project must be authorized"
    );

    // (4) Pending invitee: invited with a piece role, never accepted → denied.
    let invite_block = seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        season_a,
        project_id,
        designer.clone(),
        Role::CostumeDesigner,
        4,
    )
    .await?;
    membership
        .invite(
            designer.clone(),
            InviteMember {
                block_id: invite_block,
                project_id,
                user_id: pending.clone(),
                role: Role::CostumeDesigner,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(
        &repo,
        invite_block,
        pending.clone(),
        MembershipStateKind::Pending,
    )
    .await?;
    assert!(
        !in_project_piece(&repo, project_id, pending.clone()).await?,
        "a pending invitee must not be authorized"
    );

    // (5) After acceptance the invitee is active → authorized.
    membership
        .accept_invitation(
            pending.clone(),
            AcceptInvitation {
                block_id: invite_block,
                project_id,
                user_id: pending.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(
        &repo,
        invite_block,
        pending.clone(),
        MembershipStateKind::Active,
    )
    .await?;
    assert!(
        in_project_piece(&repo, project_id, pending.clone()).await?,
        "an accepted invitee must be authorized"
    );

    // (6) Removal revokes access immediately.
    membership
        .invite(
            designer.clone(),
            InviteMember {
                block_id: invite_block,
                project_id,
                user_id: removed.clone(),
                role: Role::CostumeAssistant,
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    membership
        .accept_invitation(
            removed.clone(),
            AcceptInvitation {
                block_id: invite_block,
                project_id,
                user_id: removed.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_state(
        &repo,
        invite_block,
        removed.clone(),
        MembershipStateKind::Active,
    )
    .await?;
    membership
        .remove_member(
            designer.clone(),
            RemoveMember {
                block_id: invite_block,
                project_id,
                user_id: removed.clone(),
            },
        )
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    await_member_absent(&repo, invite_block, removed.clone()).await?;
    assert!(
        !in_project_piece(&repo, project_id, removed.clone()).await?,
        "a removed member must lose access"
    );

    // (7) A *foreign* project → denied (the tenant boundary stays).
    seed_block_with_owner(
        &blocks,
        &membership,
        &pool,
        &repo,
        SeasonId::new(),
        foreign_project,
        stranger.clone(),
        Role::CostumeDesigner,
        1,
    )
    .await?;
    assert!(
        !in_project_piece(&repo, project_id, stranger.clone()).await?,
        "a piece role in another project must not authorize this project"
    );

    Ok(())
}

/// `has_active_costume_role_in_project` with the `DomainError` mapped into
/// `anyhow` (test ergonomics).
async fn in_project_piece(
    repo: &MembershipRepositoryImpl,
    project_id: ProjectId,
    user_id: UserId,
) -> Result<bool> {
    repo.has_active_costume_role_in_project(project_id, user_id)
        .await
        .map_err(|e| anyhow!(e.to_string()))
}
