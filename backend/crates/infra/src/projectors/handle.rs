// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! What a projector spawner hands back: the actor handle **and** the supervisor
//! that owns its subscription loop (issue #1066).
//!
//! The pair used to be split. The spawner returned an `ActorRef` and pushed its
//! `Supervisor` into a process-global registry that `build_app` drained, which
//! made registration something the *process* did rather than something the
//! caller did: a boot could take — or its error path could abort — supervisors
//! another caller (a test, a second composition) had started.
//!
//! Returning both values makes ownership local. The caller that spawns a
//! projector owns the loop, decides when it stops, and can wait for it:
//!
//! ```ignore
//! let scene = spawn_scene_projector(pool, redis, config).await?;   // keeps running
//! scene.stop_and_join().await;                                     // stops AND joined
//! ```
//!
//! The actor is still reachable (`Deref`/[`ProjectorHandle::actor`]) but nobody
//! has to hold it to keep the loop alive — the supervisor's epoch closure keeps
//! its own `ActorRef` clone for exactly that.

use kameo::actor::ActorRef;

use super::supervisor::Supervisor;

/// A spawned projector actor together with the supervisor of its loop.
///
/// Dropping this aborts the loop (via [`Supervisor::drop`]) rather than
/// stopping it, so a caller that must be able to say "the subscription loop and
/// its active epoch have ended" calls [`ProjectorHandle::stop_and_join`]. That
/// is as far as it goes: the **actor** is not joined and may still hold queued
/// work, because the epoch closure keeps its own `ActorRef` clone and the actor
/// outlives the loop.
#[must_use = "dropping a ProjectorHandle aborts its loop; call stop_and_join to stop and join it"]
pub struct ProjectorHandle<A>
where
    A: kameo::Actor,
{
    actor: ActorRef<A>,
    supervisor: Supervisor,
}

impl<A> ProjectorHandle<A>
where
    A: kameo::Actor,
{
    pub(crate) fn new(actor: ActorRef<A>, supervisor: Supervisor) -> Self {
        Self { actor, supervisor }
    }

    /// The projector actor, for a caller that wants to address it directly.
    #[must_use]
    pub fn actor(&self) -> &ActorRef<A> {
        &self.actor
    }

    /// Request the stop and wait until the loop — including its active epoch —
    /// has ended.
    pub async fn stop_and_join(self) {
        self.supervisor.stop_and_join().await;
    }

    /// Wait for the loop to end on its own (retry budget exhausted).
    pub async fn join(self) {
        self.supervisor.join().await;
    }

    /// Hand the loop to a caller that only needs to stop it, dropping the
    /// actor handle here.
    ///
    /// Legal because the supervisor's epoch closure holds its own `ActorRef`
    /// clone: the actor stays alive for as long as the loop does, so releasing
    /// this one cannot close the mailbox under a running subscription.
    ///
    /// No `#[must_use]` here: `Supervisor` carries its own, with the message
    /// that matters ("dropping it aborts the loop instead of stopping it").
    pub fn into_supervisor(self) -> Supervisor {
        self.supervisor
    }
}

impl<A> std::ops::Deref for ProjectorHandle<A>
where
    A: kameo::Actor,
{
    type Target = ActorRef<A>;

    fn deref(&self) -> &Self::Target {
        &self.actor
    }
}
