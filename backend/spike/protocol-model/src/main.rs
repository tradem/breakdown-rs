// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Spike #1178 — exhaustive protocol model of the AI-import **worker lease +
//! heartbeat + retry loop + shared provider circuit breaker**.
//!
//! Scope (issue #1178 §4): 2 workers, 1 job, 1 `(provider, model)` breaker,
//! bounded in-attempt retry budget. Every model parameter is derived from a
//! production constant:
//!
//! | model parameter | production source | value |
//! |---|---|---|
//! | 1 tick | — | 60 s |
//! | `LEASE_TICKS` | `AI_IMPORT_LEASE_SECS` (clamped `30..=86400`) | 180 s = 3 ticks |
//! | heartbeat cadence | `renewal_interval(lease)` = lease / 3 | 1 tick |
//! | `THRESHOLD` | `AI_IMPORT_BREAKER_FAILURE_THRESHOLD` (1..=10) | 2 |
//! | `MAX_IN_ATTEMPT_RETRIES` | `AI_IMPORT_MAX_ATTEMPT_RETRIES` (0..=10) | 1 |
//! | `MAX_JOB_RETRIES` | `AI_IMPORT_MAX_RETRIES` | 2 |
//! | `CAS_ATTEMPTS` | `PgProviderHealth::cas` loop | 4 |
//! | `TRIAL_WINDOW_TICKS` | `TRIAL_WINDOW_SECS = 300` | 5 ticks |
//! | `PROBE_LEASE_TICKS` | `PROBE_LEASE_SECS = 120` | 2 ticks |
//! | `STABLE_WINDOW_TICKS` | `STABLE_WINDOW_SECS = 600` | 10 ticks |
//!
//! The breaker arithmetic is **not** re-implemented: each CAS step calls the
//! production pure functions in `breakdown_core::ai::provider_health`
//! (`on_retryable_failure`, `on_success`, `on_probe_failure`,
//! `on_probe_success`), so the model's transition function is the shipped one.
//!
//! Deliberate abstractions (over-approximations are marked):
//! * A paid provider call is an atomic action pair (`PaidCallStart` /
//!   `CallReturn`) — its wall-clock duration is irrelevant, only that time can
//!   pass (and the lease can lapse) while it is in flight.
//! * `gate.admits()` is read atomically with the call start (over-approximates
//!   the single-call overspend the docs already accept: the real code reads the
//!   breaker and then starts the call).
//! * A failed breaker **read** fails open (`provider_admits` uses
//!   `map_or(true, ..)`) — that path is deliberate and not modelled.
//! * `retry_after` hints are always `None` (they only lengthen `retry_at`).
//! * The projector interleaving (issue #1178 §6, optional) is NOT modelled.
//!
//! Ownership guard (issues #1188, #1202, #1205): `ensure_claim_holds` is the
//! local `LeaseHeartbeat` flag **and** the owner-fenced, lease-fenced job-row
//! read (`AiImportQueue::claim_is_held`, `WHERE id = $1 AND status = 'running'
//! AND worker_id = $2 AND lease_expires_at IS NOT NULL AND lease_expires_at >
//! now()`). The guard sits at the top of the `retry_bounded` loop, again after
//! `gate.admits()`, and — since issue #1205 — the LLM client's guarded call
//! awaits it again after its per-request breaker read and immediately before
//! the billable HTTP request.
//!
//! `Loop → GuardOk` is the attempt-boundary row read. `GuardPassed →
//! PaidCallStart` is the **fused** last step: it abstracts the **delivery of
//! the guard read's result** into the send. Production runs the client's last
//! ownership read (with the lease deadline) and then sends with no application
//! `await` in between, so no other modelled actor (`Tick`, another worker's
//! `Claim`) can interleave. That fusion is an abstraction of read-result
//! delivery, not atomicity between the database observation and the HTTP send:
//! PostgreSQL can evaluate `claim_is_held` while the lease is live and the
//! client can receive its `true` after the lease expired and another worker
//! reclaimed the row. The residual window is bounded by the database query's
//! round-trip latency and falls within the accepted P7 one-chunk overspend
//! bound. P1 and P2 therefore hold in the model's abstraction, not as a
//! cross-replica guarantee that no paid call can ever start after a reclaim.
//! A `Conflict` from the guard abandons the job without a lifecycle write
//! (`AbandonLost` / `PaidCallStart` → `Done`); a failed ownership **read** is a
//! plain failure (`GuardReadFailed` → `mark_failed`), never a claim loss and
//! never a paid call.

use breakdown_core::ai::provider_health::{
    BreakerCounters, on_probe_failure, on_probe_success, on_retryable_failure, on_success,
};
use breakdown_core::ai::views::ProviderBreakerState;
use jiff::{SignedDuration, Timestamp};
use stateright::{Checker, Model, Property};
use std::time::Instant;

// ---------------------------------------------------------------- parameters

const TICK_SECS: i64 = 60;
/// `AI_IMPORT_LEASE_SECS` — a legal non-default value (the clamps admit
/// `30..=86400`); 180 s keeps the tick algebra exact.
const LEASE_TICKS: u32 = 3;
/// `AI_IMPORT_BREAKER_FAILURE_THRESHOLD`.
const THRESHOLD: u32 = 2;
/// `AI_IMPORT_MAX_ATTEMPT_RETRIES`.
const MAX_IN_ATTEMPT_RETRIES: u8 = 1;
/// `AI_IMPORT_MAX_RETRIES` (job level).
const MAX_JOB_RETRIES: u8 = 2;
/// `PgProviderHealth::CAS_ATTEMPTS`.
const CAS_ATTEMPTS: u8 = 4;
/// `TRIAL_WINDOW_SECS` = 300 s.
const TRIAL_WINDOW_TICKS: u32 = 5;
/// `PROBE_LEASE_SECS` = 120 s.
const PROBE_LEASE_TICKS: u32 = 2;
/// `STABLE_WINDOW_SECS` = 600 s.
const STABLE_WINDOW_TICKS: u32 = 10;
/// Clock bound of the finite model (the stable window must still be reachable).
const MAX_NOW: u32 = 12;
const N_WORKERS: usize = 2;

/// `core::ai::provider_health` window lengths are multiples of 60 s, so the
/// tick <-> `Timestamp` round trip is exact.
fn ts(tick: u32) -> Timestamp {
    Timestamp::UNIX_EPOCH
        .checked_add(SignedDuration::from_secs(i64::from(tick) * TICK_SECS))
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

fn to_ticks(stamp: Timestamp) -> u32 {
    let secs = stamp.duration_since(Timestamp::UNIX_EPOCH).as_secs();
    u32::try_from(secs / TICK_SECS).unwrap_or(0)
}

// ------------------------------------------------------------------- breaker

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum BState {
    Closed,
    Open,
    HalfOpen,
}

impl BState {
    fn core(self) -> ProviderBreakerState {
        match self {
            BState::Closed => ProviderBreakerState::Closed,
            BState::Open => ProviderBreakerState::Open,
            BState::HalfOpen => ProviderBreakerState::HalfOpen,
        }
    }

    fn from_core(state: ProviderBreakerState) -> Self {
        match state {
            ProviderBreakerState::Closed => BState::Closed,
            ProviderBreakerState::Open => BState::Open,
            ProviderBreakerState::HalfOpen => BState::HalfOpen,
            // `Expired` is a job-hold state only; it never reaches this row.
            ProviderBreakerState::Expired => BState::Closed,
        }
    }
}

/// One row snapshot, as `read_or_create` returns it before the CAS is built.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Observed {
    state: BState,
    cf: u8,
    flap: u8,
    closed_at: Option<u32>,
    retry_at: Option<u32>,
}

/// `ai_import.provider_health` for the single `(provider, model)` pair.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Br {
    state: BState,
    cf: u8,
    flap: u8,
    closed_at: Option<u32>,
    retry_at: Option<u32>,
    /// `trial_job_id = <our one job>` (issue #942 W1).
    trial_job: bool,
    probe_lease: Option<u32>,
    probe_started: Option<u32>,
}

impl Br {
    const INIT: Br = Br {
        state: BState::Closed,
        cf: 0,
        flap: 0,
        closed_at: None,
        retry_at: None,
        trial_job: false,
        probe_lease: None,
        probe_started: None,
    };

    fn observed(&self) -> Observed {
        Observed {
            state: self.state,
            cf: self.cf,
            flap: self.flap,
            closed_at: self.closed_at,
            retry_at: self.retry_at,
        }
    }

    fn counters(observed: Observed) -> BreakerCounters {
        BreakerCounters {
            state: observed.state.core(),
            consecutive_failures: u32::from(observed.cf),
            flap_count: u32::from(observed.flap),
            closed_at: observed.closed_at.map(ts),
            retry_at: observed.retry_at.map(ts),
        }
    }

    /// `probe_lease_is_live`.
    fn probe_lease_live(&self, now: u32) -> bool {
        self.probe_started
            .is_some_and(|started| started + PROBE_LEASE_TICKS > now)
    }

    /// `admits_paid_call(holds_trial)` (issues #942 W1, #1190): `closed` admits
    /// every caller; `half_open` admits only the holder of the trial token.
    fn admits_paid_call(&self, holds_trial: bool) -> bool {
        match self.state {
            BState::Closed => true,
            BState::HalfOpen => holds_trial,
            BState::Open => false,
        }
    }

    /// The claim predicate's breaker filter (`claim_next`): only `closed`, or
    /// `half_open` for the holder of the trial token.
    fn admits_claim(&self) -> bool {
        match self.state {
            BState::Closed => true,
            BState::HalfOpen => self.trial_job,
            BState::Open => false,
        }
    }
}

// ----------------------------------------------------------------------- job

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum JobStatus {
    Pending,
    Running,
    Failed,
    Succeeded,
    DeadLettered,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Job {
    status: JobStatus,
    owner: Option<u8>,
    lease_expires: Option<u32>,
    next_attempt: Option<u32>,
    hold_until: Option<u32>,
    retries: u8,
}

impl Job {
    const INIT: Job = Job {
        status: JobStatus::Pending,
        owner: None,
        lease_expires: None,
        next_attempt: None,
        hold_until: None,
        retries: 0,
    };

    /// `AiImportQueue::claim_is_held` (issues #1188, #1202): the
    /// owner-fenced, lease-fenced row read
    /// `WHERE id = $1 AND status = 'running' AND worker_id = $2
    ///  AND lease_expires_at IS NOT NULL AND lease_expires_at > now()`.
    ///
    /// A row whose lease deadline has passed is reclaimable and refuses its old
    /// owner at the guard, even while it still names that worker.
    fn owned_by(&self, id: u8, now: u32) -> bool {
        self.status == JobStatus::Running
            && self.owner == Some(id)
            && self.lease_expires.is_some_and(|at| at > now)
    }

    /// `claim_next`'s runnable predicate.
    fn runnable(&self, now: u32) -> bool {
        match self.status {
            JobStatus::Pending => true,
            JobStatus::Failed => self.next_attempt.is_none_or(|at| at <= now),
            JobStatus::Running => self.lease_expires.is_some_and(|at| at <= now),
            JobStatus::Succeeded | JobStatus::DeadLettered => false,
        }
    }

    /// `donor_jobs` / the `begin_provider_trial` candidate: a held job of the pair.
    fn is_donor(&self) -> bool {
        self.status == JobStatus::Failed && self.hold_until.is_some()
    }
}

// -------------------------------------------------------------------- worker

/// The outcome of one paid provider call, chosen by the environment.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Out {
    Success,
    Retryable,
    Permanent,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum CasKind {
    Success,
    Failure,
}

/// The worker's terminal lifecycle write (all owner-fenced in `queue.rs`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Term {
    Succeeded,
    Failed,
    Held,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Phase {
    /// Between jobs (`claim_next`).
    Idle,
    /// Top of the `retry_bounded` loop.
    Loop { attempt: u8 },
    /// `ensure_claim_holds` answered "held" at the attempt boundary. The paid
    /// call is then issued by `PaidCallStart`, which fuses the client's last
    /// ownership read (after the breaker read, with no `await` before the send)
    /// with the call start itself (issues #1202, #1205). The fused step
    /// abstracts read-result delivery; the database-query round-trip window is
    /// outside the model and bounded by the accepted P7 overspend bound.
    GuardPassed { attempt: u8 },
    /// A paid provider call is in flight.
    InFlight { attempt: u8 },
    /// Sleeping between in-attempt retries (`ATTEMPT_BACKOFF`).
    Backoff { until: u32, attempt: u8 },
    /// `record_success` / `record_failure` needs a fresh row snapshot.
    CasRead {
        kind: CasKind,
        attempt: u8,
        tries: u8,
    },
    /// Holding `observed` — the next action is the compare-and-set.
    CasPending {
        kind: CasKind,
        attempt: u8,
        tries: u8,
        observed: Observed,
    },
    /// The owner-fenced lifecycle write is pending.
    Terminal { kind: Term },
    /// Finished or abandoned; the heartbeat is dropped.
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct W {
    phase: Phase,
    /// `LeaseHeartbeat::claim_lost` — the flag the pre-call guard reads.
    lost: bool,
    /// `ProviderGate.trial`: whether this attempt's gate holds the half-open
    /// trial token (issue #942 W1, read by the gate since issue #1190).
    trial: bool,
    /// This worker's last paid call returned `Out::Permanent` (`!is_transient`,
    /// issue #637). Any breaker write that follows it is a P4 violation.
    permanent: bool,
}

impl W {
    const INIT: W = W {
        phase: Phase::Idle,
        lost: false,
        trial: false,
        permanent: false,
    };

    /// The heartbeat task exists while the worker holds a phase of the job.
    fn heartbeat_active(&self) -> bool {
        !matches!(self.phase, Phase::Idle | Phase::Done)
    }
}

// --------------------------------------------------------------------- model

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Probe {
    /// The tick the lease was stamped — the fence key `finish_probe` compares
    /// against (`probe_lease_id` in production; a takeover re-dates it).
    started: u32,
}

/// `Check` runs the property checks; `Coverage` explores the whole reachable
/// state space with a single never-failing property so the exact state-space
/// size can be reported.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Mode {
    Check,
    Coverage,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct M {
    mode: Mode,
    now: u32,
    job: Job,
    br: Br,
    w: [W; N_WORKERS],
    probe: Option<Probe>,
    // ---- monitor flags (one per checked property; set by a transition) ----
    /// A paid call started while the job is NOT owned by this worker.
    paid_after_loss: bool,
    /// A paid call started while this worker still owns the job but its lease
    /// has expired (the job is already reclaimable).
    paid_on_expired_lease: bool,
    /// Two workers had a paid call in flight at the same time.
    inflight_overlap: bool,
    /// An owner-fenced lifecycle write was applied without matching the fence.
    stale_overwrite: bool,
    /// A permanent provider failure changed the breaker.
    permanent_opened: bool,
    /// A CAS committed a decision computed from a row that had since changed.
    stale_cas_committed: bool,
    /// `flap_count` changed in a way the pure state machine cannot justify.
    illegal_flap_change: bool,
    /// A paid call was admitted by `half_open` while this worker's gate did
    /// not hold the trial token (issue #1190).
    paid_half_open_non_owner: bool,
}

impl M {
    fn initial(mode: Mode) -> Self {
        M {
            mode,
            now: 0,
            job: Job::INIT,
            br: Br::INIT,
            w: [W::INIT; N_WORKERS],
            probe: None,
            paid_after_loss: false,
            paid_on_expired_lease: false,
            inflight_overlap: false,
            stale_overwrite: false,
            permanent_opened: false,
            stale_cas_committed: false,
            illegal_flap_change: false,
            paid_half_open_non_owner: false,
        }
    }

    /// A non-closed breaker whose window is due, with a waiting held job and no
    /// live probe, must always have a way forward: a probe to begin, a trial to
    /// grant, or a claimable job (the trial holder). If none of those holds the
    /// breaker is wedged — the "permanently stuck open" failure mode.
    ///
    /// The check reads the **enabled action set** of this state, not a
    /// predicate that repeats the guards of `actions()`: a predicate that
    /// restates them is true by construction, so disabling `BeginProbe` would
    /// leave it passing. Asking `actions()` means a removed or disabled
    /// progress transition fails P8.
    fn breaker_wedged(&self, s: &M) -> bool {
        if s.br.state == BState::Closed {
            return false;
        }
        let due = s.br.retry_at.is_some_and(|at| at <= s.now);
        if !due || !s.job.is_donor() {
            return false;
        }
        if s.probe.is_some() || s.br.probe_lease_live(s.now) {
            return false;
        }
        let mut enabled = Vec::new();
        self.actions(s, &mut enabled);
        !enabled
            .iter()
            .any(|act| matches!(act, Act::BeginProbe | Act::GrantTrial | Act::Claim(_)))
    }

    fn inflight_count(&self) -> usize {
        self.w
            .iter()
            .filter(|w| matches!(w.phase, Phase::InFlight { .. }))
            .count()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Act {
    /// Advance one tick; every active worker's heartbeat renews (or observes
    /// the loss of its claim).
    Tick,
    /// Same, but worker `w`'s renewal hits a transient database error
    /// (`LeaseHeartbeat`'s retry-next-tick branch).
    TickHbFailed(u8),
    Claim(u8),
    /// `ensure_claim_holds` at the top of the retry loop: the local flag or the
    /// owner-fenced row read refused, so the loop ends with `domain.conflict`
    /// and writes nothing (issue #1092, #1188).
    AbandonLost(u8),
    /// `ensure_claim_holds`: the owner-fenced, lease-fenced row read answered
    /// "held". `Phase::GuardPassed` only records that the attempt-boundary gate
    /// passed; the paid call itself re-reads in `PaidCallStart`.
    GuardOk(u8),
    /// The owner-fenced row read itself failed (database unavailable): a plain
    /// failure, never a claim loss and never a paid call (issue #1188). Also an
    /// outcome of the client's last guard read right before the send (#1205).
    GuardReadFailed(u8),
    /// `gate.admits()` refused: the breaker-open sentinel → `hold_job`.
    AdmitRefused(u8),
    PaidCallStart(u8),
    CallReturn(u8, Out),
    CasRead(u8),
    CasApply(u8),
    BackoffDone(u8),
    TerminalWrite(u8),
    /// `try_begin_probe`: open (or stale half_open) → probe lease.
    BeginProbe,
    /// `finish_probe`, fenced on the lease id.
    FinishProbe {
        usable: bool,
    },
    /// `begin_provider_trial`: mint the single half-open trial token.
    GrantTrial,
}

impl Model for M {
    type State = M;
    type Action = Act;

    fn init_states(&self) -> Vec<M> {
        vec![M::initial(self.mode)]
    }

    fn actions(&self, s: &M, actions: &mut Vec<Act>) {
        // ---- clock + heartbeats -------------------------------------------
        if s.now < MAX_NOW {
            actions.push(Act::Tick);
            for w in 0..N_WORKERS {
                if s.w[w].heartbeat_active() && !s.w[w].lost {
                    actions.push(Act::TickHbFailed(w as u8));
                }
            }
        }

        // ---- workers ------------------------------------------------------
        for (idx, w) in s.w.iter().enumerate() {
            let id = idx as u8;
            match w.phase {
                Phase::Idle => {
                    if s.job.runnable(s.now) && s.br.admits_claim() {
                        actions.push(Act::Claim(id));
                    }
                }
                Phase::Loop { .. } => {
                    // `ensure_claim_holds`: the free local flag first, then the
                    // owner-fenced job-row read (issue #1188).
                    if w.lost {
                        actions.push(Act::AbandonLost(id));
                    } else {
                        // the read can fail whatever the row holds; a failure is
                        // a plain failure, not a claim loss (issue #1188)
                        actions.push(Act::GuardReadFailed(id));
                        if s.job.owned_by(id, s.now) {
                            // the row is still held with a live lease
                            actions.push(Act::GuardOk(id));
                        } else {
                            // the row names another worker or its lease expired:
                            // Conflict → abandon
                            actions.push(Act::AbandonLost(id));
                        }
                    }
                }
                Phase::GuardPassed { .. } => {
                    // The breaker read admits, then the client's last ownership
                    // read is fused with the send (issues #1202, #1205): no
                    // other modelled action can interleave between that read
                    // and the billable request. The fusion abstracts the
                    // delivery of the read result; the residual database-query
                    // round-trip window is outside the model (see module docs).
                    if s.br.admits_paid_call(w.trial) {
                        actions.push(Act::PaidCallStart(id));
                        actions.push(Act::GuardReadFailed(id));
                    } else {
                        // `gate.admits()` refuses → the breaker-open sentinel →
                        // `hold_job` (`mark_held`).
                        actions.push(Act::AdmitRefused(id));
                    }
                }
                Phase::InFlight { .. } => {
                    actions.push(Act::CallReturn(id, Out::Success));
                    actions.push(Act::CallReturn(id, Out::Retryable));
                    actions.push(Act::CallReturn(id, Out::Permanent));
                }
                Phase::Backoff { until, .. } => {
                    if s.now >= until {
                        actions.push(Act::BackoffDone(id));
                    }
                }
                Phase::CasRead { .. } => actions.push(Act::CasRead(id)),
                Phase::CasPending { .. } => actions.push(Act::CasApply(id)),
                Phase::Terminal { .. } => actions.push(Act::TerminalWrite(id)),
                Phase::Done => {}
            }
        }

        // ---- provider watch sweep ----------------------------------------
        // Only the pair-single job exists, so "donors non-empty" == is_donor().
        let donor = s.job.is_donor();
        let due = s.br.retry_at.is_some_and(|at| at <= s.now);
        if donor && s.probe.is_none() && !s.br.probe_lease_live(s.now) {
            // `try_begin_probe`
            let open_branch = s.br.state == BState::Open && due;
            let half_open_branch = s.br.state == BState::HalfOpen && (!s.br.trial_job || due);
            if open_branch || half_open_branch {
                actions.push(Act::BeginProbe);
            }
            // the standalone trial grant (window elapsed, no holder, no lease)
            if s.br.state == BState::HalfOpen
                && !s.br.trial_job
                && s.br.probe_lease.is_none()
                && due
            {
                actions.push(Act::GrantTrial);
            }
        }
        if s.probe.is_some() {
            actions.push(Act::FinishProbe { usable: true });
            actions.push(Act::FinishProbe { usable: false });
        }
    }

    #[allow(clippy::too_many_lines)]
    fn next_state(&self, s: &M, act: Act) -> Option<M> {
        let mut n = *s;
        match act {
            Act::Tick | Act::TickHbFailed(_) => {
                if s.now >= MAX_NOW {
                    return None;
                }
                n.now = s.now + 1;
                let failing = match act {
                    Act::TickHbFailed(w) => Some(usize::from(w)),
                    _ => None,
                };
                for idx in 0..N_WORKERS {
                    if !n.w[idx].heartbeat_active() || n.w[idx].lost {
                        continue;
                    }
                    if failing == Some(idx) {
                        // transient DB error: the renewal is skipped
                        continue;
                    }
                    // `mark_running`: owner-fenced renewal.
                    if n.job.status == JobStatus::Running && n.job.owner == Some(idx as u8) {
                        n.job.lease_expires = Some(n.now + LEASE_TICKS);
                    } else {
                        // `DomainError::Conflict` → the flag, then the task stops
                        n.w[idx].lost = true;
                    }
                }
                Some(n)
            }
            Act::Claim(id) => {
                let idx = usize::from(id);
                if s.w[idx].phase != Phase::Idle || !s.job.runnable(s.now) || !s.br.admits_claim() {
                    return None;
                }
                n.job.status = JobStatus::Running;
                n.job.owner = Some(id);
                n.job.lease_expires = Some(s.now + LEASE_TICKS);
                n.job.hold_until = None;
                n.w[idx] = W {
                    phase: Phase::Loop { attempt: 0 },
                    lost: false,
                    // `trial_pending` / `ProviderGate.trial` at attempt start.
                    trial: n.br.state == BState::HalfOpen && n.br.trial_job,
                    permanent: false,
                };
                Some(n)
            }
            Act::AbandonLost(id) => {
                let idx = usize::from(id);
                // the attempt-boundary guard refused: either the local flag
                // or the row read (owner or lease deadline)
                if !matches!(s.w[idx].phase, Phase::Loop { .. })
                    || (!s.w[idx].lost && s.job.owned_by(id, s.now))
                {
                    return None;
                }
                n.w[idx].phase = Phase::Done;
                Some(n)
            }
            Act::GuardOk(id) => {
                let idx = usize::from(id);
                let attempt = match s.w[idx].phase {
                    Phase::Loop { attempt } => attempt,
                    _ => return None,
                };
                // `ensure_claim_holds`: the local flag and the owner-fenced,
                // lease-fenced row read both hold.
                if s.w[idx].lost || !s.job.owned_by(id, s.now) {
                    return None;
                }
                n.w[idx].phase = Phase::GuardPassed { attempt };
                Some(n)
            }
            Act::GuardReadFailed(id) => {
                let idx = usize::from(id);
                if !matches!(
                    s.w[idx].phase,
                    Phase::Loop { .. } | Phase::GuardPassed { .. }
                ) || s.w[idx].lost
                {
                    return None;
                }
                // `CallFailure::guard_failed` (non-Conflict) → `mark_failed`
                n.w[idx].phase = Phase::Terminal { kind: Term::Failed };
                Some(n)
            }
            Act::AdmitRefused(id) => {
                let idx = usize::from(id);
                // The gate refuses off the retained guard result; the hold it
                // writes is owner-fenced (`mark_held` → `TerminalWrite`), so a
                // worker that lost the row meanwhile is refused there.
                if !matches!(s.w[idx].phase, Phase::GuardPassed { .. })
                    || s.br.admits_paid_call(s.w[idx].trial)
                {
                    return None;
                }
                n.w[idx].phase = Phase::Terminal { kind: Term::Held };
                Some(n)
            }
            Act::PaidCallStart(id) => {
                let idx = usize::from(id);
                let attempt = match s.w[idx].phase {
                    Phase::GuardPassed { attempt } => attempt,
                    _ => return None,
                };
                if !s.br.admits_paid_call(s.w[idx].trial) {
                    return None;
                }
                // Issues #1202, #1205 — the FUSED last guard read + send.
                // Production awaits the client's breaker read, then the claim
                // guard (`claim_is_held`, whose predicate now compares
                // `lease_expires_at > now()`), then sends the HTTP request
                // with no further `await` in between. This single transition
                // abstracts the DELIVERY of that read result into the send; it
                // does NOT make the database observation and the HTTP send
                // atomic across replicas. The residual window (PostgreSQL
                // evaluates the query while the lease is live; another worker
                // reclaims before the client receives `true`) is bounded by the
                // query round-trip latency and covered by the accepted P7
                // one-chunk overspend bound. Within that abstraction, a row
                // that no longer names this worker, or whose lease deadline has
                // passed, refuses the send (Conflict → abandon, no lifecycle
                // write) instead of starting a paid call.
                if s.w[idx].lost || !s.job.owned_by(id, s.now) {
                    n.w[idx].phase = Phase::Done;
                    return Some(n);
                }
                // Monitors kept as tripwires: a future edit that weakens the
                // fused pre-send check fails P1/P2 here.
                if s.job.status != JobStatus::Running || s.job.owner != Some(id) {
                    n.paid_after_loss = true;
                } else if s.job.lease_expires.is_none_or(|at| at <= s.now) {
                    n.paid_on_expired_lease = true;
                }
                if s.br.state == BState::HalfOpen && !s.w[idx].trial {
                    n.paid_half_open_non_owner = true;
                }
                n.w[idx].permanent = false;
                n.w[idx].phase = Phase::InFlight { attempt };
                if n.inflight_count() > 1 {
                    n.inflight_overlap = true;
                }
                Some(n)
            }
            Act::CallReturn(id, out) => {
                let idx = usize::from(id);
                let attempt = match s.w[idx].phase {
                    Phase::InFlight { attempt } => attempt,
                    _ => return None,
                };
                match out {
                    // ok → record_success → Ok(value) → the chunk continues
                    Out::Success => {
                        n.w[idx].phase = Phase::CasRead {
                            kind: CasKind::Success,
                            attempt,
                            tries: 0,
                        };
                    }
                    // retryable provider failure → record_failure
                    Out::Retryable => {
                        n.w[idx].phase = Phase::CasRead {
                            kind: CasKind::Failure,
                            attempt,
                            tries: 0,
                        };
                    }
                    // permanent 4xx: `!is_transient` → the breaker is never
                    // touched, the job fails through mark_failed (#637).
                    //
                    // P4 monitor: the outcome is recorded on the worker and the
                    // breaker is compared pre/post — not a flag that is merely
                    // set. Routing `Out::Permanent` through the breaker CAS
                    // would make `CasApply` see `permanent == true` on a breaker
                    // change and fail P4.
                    Out::Permanent => {
                        n.w[idx].permanent = true;
                        if n.br != s.br {
                            n.permanent_opened = true;
                        }
                        n.w[idx].phase = Phase::Terminal { kind: Term::Failed };
                    }
                }
                Some(n)
            }
            Act::CasRead(id) => {
                let idx = usize::from(id);
                let (kind, attempt, tries) = match s.w[idx].phase {
                    Phase::CasRead {
                        kind,
                        attempt,
                        tries,
                    } => (kind, attempt, tries),
                    _ => return None,
                };
                if tries >= CAS_ATTEMPTS {
                    return None;
                }
                n.w[idx].phase = Phase::CasPending {
                    kind,
                    attempt,
                    tries,
                    observed: s.br.observed(),
                };
                Some(n)
            }
            Act::CasApply(id) => {
                let idx = usize::from(id);
                let (kind, attempt, tries, observed) = match s.w[idx].phase {
                    Phase::CasPending {
                        kind,
                        attempt,
                        tries,
                        observed,
                    } => (kind, attempt, tries, observed),
                    _ => return None,
                };
                // The pure production decision, from the OBSERVED counters.
                let decision = match kind {
                    CasKind::Success => on_success(Br::counters(observed)),
                    CasKind::Failure => {
                        on_retryable_failure(Br::counters(observed), THRESHOLD, ts(s.now), None)
                    }
                };
                // `cas` WHERE state = $10 AND consecutive_failures = $11
                //   AND flap_count = $12
                //   AND retry_at IS NOT DISTINCT FROM $13
                //   AND (NOT $15 OR closed_at IS NOT DISTINCT FROM $14)
                //   (issue #1189).
                //
                // `$15` is production's `fences_closed_at`: ONLY the
                // `closed → open` decision reads the column
                // (`flap_count_on_open`). Every other decision writes a value
                // that does not depend on it, and a healthy success stamps
                // `closed_at = now()` on every paid call — so fencing it there
                // rejects a below-threshold failure or a concurrent success
                // that the moved stamp did not make stale.
                let fences_closed_at = observed.state == BState::Closed && decision.opened;
                let cas_won = s.br.state == observed.state
                    && s.br.cf == observed.cf
                    && s.br.flap == observed.flap
                    && s.br.retry_at == observed.retry_at
                    && (!fences_closed_at || s.br.closed_at == observed.closed_at);
                if cas_won {
                    // -- monitor: the row moved under the decision? ----------
                    // Unreachable once the predicate fences on every column the
                    // decision reads (issue #1189); kept as the P5 tripwire, so
                    // dropping a column from `cas_won` fails the model again.
                    // `closed_at` only counts when the decision reads it — the
                    // same condition production fences on.
                    if s.br.flap != observed.flap
                        || (fences_closed_at && s.br.closed_at != observed.closed_at)
                        || s.br.retry_at != observed.retry_at
                    {
                        n.stale_cas_committed = true;
                    }
                    let new_flap = u8::try_from(decision.flap_count).unwrap_or(u8::MAX);
                    if new_flap < s.br.flap {
                        let legal_reset = s.br.state == BState::Closed
                            && decision.state == ProviderBreakerState::Open
                            && s.br
                                .closed_at
                                .is_none_or(|at| s.now.saturating_sub(at) >= STABLE_WINDOW_TICKS);
                        if !legal_reset {
                            n.illegal_flap_change = true;
                        }
                    }
                    // -- the CAS write (see PgProviderHealth::cas) -----------
                    let new_state = BState::from_core(decision.state);
                    n.br.state = new_state;
                    n.br.cf = u8::try_from(decision.consecutive_failures).unwrap_or(u8::MAX);
                    n.br.flap = new_flap;
                    n.br.retry_at = decision.retry_at.map(to_ticks);
                    if decision.closed {
                        n.br.closed_at = Some(s.now);
                        n.br.probe_lease = None;
                        n.br.probe_started = None;
                        n.probe = None;
                        // release_held_jobs
                        if n.job.status == JobStatus::Failed {
                            n.job.hold_until = None;
                        }
                    }
                    if new_state != BState::HalfOpen {
                        n.br.trial_job = false;
                    }
                    // -- P4 monitor: did a permanent outcome's breaker write ---
                    // land here? `Out::Permanent` must never touch the breaker
                    // (#637); observed as a pre/post difference driven by the
                    // worker whose last outcome was permanent, so routing that
                    // outcome through `CasKind::Failure` fails P4.
                    if s.w[idx].permanent && n.br != s.br {
                        n.permanent_opened = true;
                    }
                    // -- what the caller does with the decision ---------------
                    match kind {
                        CasKind::Success => {
                            n.w[idx].phase = Phase::Terminal {
                                kind: Term::Succeeded,
                            };
                        }
                        CasKind::Failure => {
                            if decision.opened {
                                // breaker-open sentinel → hold_job
                                n.w[idx].phase = Phase::Terminal { kind: Term::Held };
                            } else if attempt >= MAX_IN_ATTEMPT_RETRIES {
                                n.w[idx].phase = Phase::Terminal { kind: Term::Failed };
                            } else {
                                n.w[idx].phase = Phase::Backoff {
                                    until: s.now + 1,
                                    attempt: attempt + 1,
                                };
                            }
                        }
                    }
                } else {
                    // Lost the CAS: re-read and re-decide, up to CAS_ATTEMPTS.
                    let next_tries = tries + 1;
                    if next_tries >= CAS_ATTEMPTS {
                        // `record_failure` returns opened = false on the error
                        // path (`ProviderGate::record_failure`), so the loop
                        // continues; `record_success` logs and returns.
                        match kind {
                            CasKind::Success => {
                                n.w[idx].phase = Phase::Terminal {
                                    kind: Term::Succeeded,
                                };
                            }
                            CasKind::Failure => {
                                if attempt >= MAX_IN_ATTEMPT_RETRIES {
                                    n.w[idx].phase = Phase::Terminal { kind: Term::Failed };
                                } else {
                                    n.w[idx].phase = Phase::Backoff {
                                        until: s.now + 1,
                                        attempt: attempt + 1,
                                    };
                                }
                            }
                        }
                    } else {
                        n.w[idx].phase = Phase::CasRead {
                            kind,
                            attempt,
                            tries: next_tries,
                        };
                    }
                }
                Some(n)
            }
            Act::BackoffDone(id) => {
                let idx = usize::from(id);
                let (until, attempt) = match s.w[idx].phase {
                    Phase::Backoff { until, attempt } => (until, attempt),
                    _ => return None,
                };
                if s.now < until {
                    return None;
                }
                n.w[idx].phase = Phase::Loop { attempt };
                Some(n)
            }
            Act::TerminalWrite(id) => {
                let idx = usize::from(id);
                let kind = match s.w[idx].phase {
                    Phase::Terminal { kind } => kind,
                    _ => return None,
                };
                // `ensure_claim_owned`: WHERE id = $1 AND status = 'running'
                // AND worker_id = $2.
                let fence = s.job.status == JobStatus::Running && s.job.owner == Some(id);
                if fence {
                    match kind {
                        Term::Succeeded => {
                            n.job.status = JobStatus::Succeeded;
                            n.job.owner = None;
                            n.job.lease_expires = None;
                            n.job.hold_until = None;
                            n.job.next_attempt = None;
                        }
                        Term::Failed => {
                            n.job.retries = s.job.retries.saturating_add(1);
                            n.job.owner = None;
                            n.job.lease_expires = None;
                            n.job.hold_until = None;
                            if n.job.retries >= MAX_JOB_RETRIES {
                                n.job.status = JobStatus::DeadLettered;
                                n.job.next_attempt = None;
                            } else {
                                n.job.status = JobStatus::Failed;
                                n.job.next_attempt = Some(s.now + 1);
                            }
                        }
                        Term::Held => {
                            let until = s.br.retry_at.unwrap_or(s.now + 1);
                            n.job.status = JobStatus::Failed;
                            n.job.owner = None;
                            n.job.lease_expires = None;
                            n.job.hold_until = Some(until);
                            n.job.next_attempt = Some(until);
                        }
                    }
                }
                // P3 monitor, computed from the two states and NOT from `fence`:
                // whichever worker changed the job row must have been named by
                // its owner column in the pre-state. Dropping the fence
                // therefore fails P3 instead of leaving it silently green.
                if n.job != s.job && s.job.owner != Some(id) {
                    n.stale_overwrite = true;
                }
                // a rejected write is a Conflict: the worker abandons the job
                n.w[idx].phase = Phase::Done;
                Some(n)
            }
            Act::BeginProbe => {
                let donor = s.job.is_donor();
                let due = s.br.retry_at.is_some_and(|at| at <= s.now);
                if !donor || s.probe.is_some() || s.br.probe_lease_live(s.now) {
                    return None;
                }
                let open_branch = s.br.state == BState::Open && due;
                let half_open_branch = s.br.state == BState::HalfOpen && (!s.br.trial_job || due);
                if !(open_branch || half_open_branch) {
                    return None;
                }
                n.probe = Some(Probe { started: s.now });
                n.br.state = BState::HalfOpen;
                n.br.probe_lease = Some(s.now);
                n.br.probe_started = Some(s.now);
                Some(n)
            }
            Act::FinishProbe { usable } => {
                let probe = s.probe?;
                n.probe = None;
                // fenced on the lease id: a stale prober is discarded
                if s.br.probe_lease != Some(probe.started) {
                    return Some(n);
                }
                n.br.probe_lease = None;
                n.br.probe_started = None;
                if usable {
                    // finish_probe(Usable): half_open, cf = 0, retry_at = now(),
                    // trial cleared — it does NOT close (issue #942 F2).
                    n.br.state = BState::HalfOpen;
                    n.br.cf = 0;
                    n.br.retry_at = Some(s.now);
                    n.br.trial_job = false;
                } else {
                    let observed = s.br.observed();
                    let decision = on_probe_failure(Br::counters(observed), ts(s.now));
                    n.br.state = BState::from_core(decision.state);
                    n.br.cf = u8::try_from(decision.consecutive_failures).unwrap_or(u8::MAX);
                    n.br.flap = u8::try_from(decision.flap_count).unwrap_or(u8::MAX);
                    n.br.retry_at = decision.retry_at.map(to_ticks);
                    n.br.trial_job = false;
                }
                let _ = on_probe_success; // referenced for parity with the shipped path
                Some(n)
            }
            Act::GrantTrial => {
                let due = s.br.retry_at.is_some_and(|at| at <= s.now);
                if !s.job.is_donor()
                    || s.br.state != BState::HalfOpen
                    || s.br.trial_job
                    || s.br.probe_lease.is_some()
                    || !due
                {
                    return None;
                }
                n.br.trial_job = true;
                n.br.retry_at = Some(s.now + TRIAL_WINDOW_TICKS);
                n.job.next_attempt = Some(s.now);
                Some(n)
            }
        }
    }

    fn properties(&self) -> Vec<Property<Self>> {
        if self.mode == Mode::Coverage {
            return vec![Property::always("coverage only (no properties)", |_, _| {
                true
            })];
        }
        vec![
            Property::always("P1 no paid call after ownership loss", |_, s: &M| {
                !s.paid_after_loss
            }),
            Property::always(
                "P2 no paid call on an expired (reclaimable) lease",
                |_, s: &M| !s.paid_on_expired_lease,
            ),
            Property::always("P3 no stale state overwrite", |_, s: &M| !s.stale_overwrite),
            Property::always(
                "P4 permanent failure never opens the breaker",
                |_, s: &M| !s.permanent_opened,
            ),
            Property::always("P5 no breaker CAS from a stale row", |_, s: &M| {
                !s.stale_cas_committed
            }),
            Property::always("P6 flap_count changes legally", |_, s: &M| {
                !s.illegal_flap_change
            }),
            Property::always(
                "P7 at most one paid call in flight at a time",
                |_, s: &M| !s.inflight_overlap,
            ),
            Property::always("P8 breaker is never wedged", |model, s: &M| {
                !model.breaker_wedged(s)
            }),
            Property::always("P9 half_open admits only the trial holder", |_, s: &M| {
                !s.paid_half_open_non_owner
            }),
        ]
    }

    fn within_boundary(&self, state: &Self::State) -> bool {
        state.now <= MAX_NOW
    }
}

fn main() {
    let bfs = std::env::args().any(|a| a == "--bfs");
    let coverage = std::env::args().any(|a| a == "--coverage");
    let started = Instant::now();
    let mode = if coverage {
        Mode::Coverage
    } else {
        Mode::Check
    };
    let builder = M::initial(mode).checker().threads(1);
    if bfs {
        return drive(builder.spawn_bfs(), started, "BFS");
    }
    drive(builder.spawn_dfs(), started, "DFS");
}

fn drive<C: Checker<M>>(checker: C, started: Instant, label: &str) {
    while !checker.is_done() {
        std::thread::sleep(std::time::Duration::from_secs(5));
        eprintln!(
            "[progress] unique={} total={} depth={} elapsed={:?}",
            checker.unique_state_count(),
            checker.state_count(),
            checker.max_depth(),
            started.elapsed()
        );
    }
    let elapsed = started.elapsed();

    println!("=== spike #1178 stateright model ({label}) ===");
    println!("unique states : {}", checker.unique_state_count());
    println!("total states  : {}", checker.state_count());
    println!("max depth     : {}", checker.max_depth());
    println!("elapsed       : {elapsed:?}");

    let mut discoveries: Vec<_> = checker.discoveries().into_iter().collect();
    discoveries.sort_by_key(|(name, _)| *name);
    for (name, path) in discoveries {
        println!("\n--- counterexample: {name} ---");
        for (state, action) in path.into_vec() {
            let phase = format!("{:?}", state.w);
            println!(
                "  t={:2} act={:?} | job={:?} owner={:?} hold={:?} | br={:?} cf={} flap={} closed_at={:?} retry_at={:?} trial={} | w={}",
                state.now,
                action,
                state.job.status,
                state.job.owner,
                state.job.hold_until,
                state.br.state,
                state.br.cf,
                state.br.flap,
                state.br.closed_at,
                state.br.retry_at,
                state.br.trial_job,
                phase,
            );
        }
    }
}
