// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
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
// test-only: proptest's `prop_oneof!` expands to a `TupleUnion` strategy that
// names `std::sync::Arc` inside the expansion. The domain-core ban in
// `crates/core/clippy.toml` targets hand-written domain types (there is no
// `Arc`/`Rc`/`RefCell` in `crates/core/src`), not an external macro's internals.
#![allow(
    clippy::disallowed_types,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
//! Property-based tests (proptest) for domain invariants.
//!
//! ## Properties tested
//!
//! 1. **`LexicalSortKey::midpoint`** – generated midpoint is strictly between
//!    its bounds; byte-length growth is bounded; invalid bounds are rejected.
//! 2. **UUIDv7 monotonicity** – sequences of `Uuid::now_v7()` are non-decreasing.
//! 3. **`UserId::from_sub` idempotency** – roundtrip identity and no panic.
//! 4. **`BlockMembership` state machine** – event idempotency, state invariants,
//!    and reapply determinism.
//! 5. **AI cost arithmetic** – non-negative results, zero/non-positive-rate
//!    invariants, capping bounds, and per-request capping versus aggregate
//!    capping.
//! 6. **Provider health state machine** – total transition sequences,
//!    open-window bounds, and permanent-failure no-op semantics.
//! 7. **SceneShoot aggregate** – version increments on accepted events,
//!    terminal/deleted rejection, and planned-order freezing.

use proptest::prelude::*;

use breakdown_core::ai::ProviderBreakerState;
use breakdown_core::ai::cost::{cap_energy_by_token, energy_cost_raw_nano, token_cost_nano};
use breakdown_core::ai::provider_health::{
    BASE_OPEN_SECS, BreakerCounters, MAX_OPEN_SECS, ProviderOutcome, min_open, on_outcome,
    on_probe_failure, on_probe_success, on_retryable_failure, on_success,
};
use breakdown_core::es::{Aggregate, HandleCommand};
use breakdown_core::membership::Role;
use breakdown_core::membership::aggregate::BlockMembership;
use breakdown_core::membership::aggregate::MembershipState;
use breakdown_core::membership::events::MembershipEvent;
use breakdown_core::scene_shoot::commands::DeleteSceneShoot;
use breakdown_core::scene_shoot::{
    FinishSceneShoot, PlanSceneShoot, ReplanSceneShoot, SceneShootAggregate, SceneShootError,
    SceneShootEvent, SetActualOrder, SkipSceneShoot, StartSceneShoot,
};
use breakdown_core::shared::{
    AggregateVersion, BlockId, EventMetadata, LexicalSortKey, LexicalSortKeyError, SceneShootId,
    SceneShootStatus, ShootingDayId, UserId,
};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

// ── Strategies ──────────────────────────────────────────────────────

/// Generate a valid `LexicalSortKey` (non-empty, bytes in `[b'!', b'~']`,
/// max 64 chars).
fn any_lexical_sort_key() -> impl Strategy<Value = LexicalSortKey> {
    prop::string::string_regex("[!-~]{1,64}")
        .expect("regex is valid")
        .prop_map(|s| LexicalSortKey::new(s).expect("regex guarantees valid key"))
}

/// Generate a prefix pair `a < b = a + suffix` with both keys valid.
fn prefix_lexical_sort_key_pair() -> impl Strategy<Value = (LexicalSortKey, LexicalSortKey)> {
    (
        prop::string::string_regex("[!-~]{1,32}").expect("regex is valid"),
        prop::string::string_regex("[!-~]{1,8}").expect("regex is valid"),
    )
        .prop_map(|(a, suffix)| {
            let b = format!("{a}{suffix}");
            (
                LexicalSortKey::new(a).expect("regex guarantees a valid key"),
                LexicalSortKey::new(b).expect("regex guarantees a valid key"),
            )
        })
}

/// Generate an adjacent-byte pair: one position of `b` is `a`'s byte plus one.
fn adjacent_lexical_sort_key_pair() -> impl Strategy<Value = (LexicalSortKey, LexicalSortKey)> {
    (
        prop::string::string_regex("[!-~]{0,31}").expect("regex is valid"),
        33u8..=125u8,
        prop::string::string_regex("[!-~]{0,31}").expect("regex is valid"),
    )
        .prop_map(|(prefix, byte, suffix)| {
            let a = format!("{prefix}{}{suffix}", char::from(byte));
            let b = format!("{prefix}{}{suffix}", char::from(byte + 1));
            (
                LexicalSortKey::new(a).expect("regex and byte range guarantee a valid key"),
                LexicalSortKey::new(b).expect("regex and byte range guarantee a valid key"),
            )
        })
}

/// Generate any `UserId` from an arbitrary string.
fn any_user_id() -> impl Strategy<Value = UserId> {
    ".*".prop_map(UserId::from_sub)
}

/// Generate a random `BlockId`.
fn any_block_id() -> impl Strategy<Value = BlockId> {
    any::<u128>().prop_map(|v| BlockId::from_uuid(Uuid::from_u128(v)))
}

/// Generate a random `Role`.
fn any_role() -> impl Strategy<Value = Role> {
    prop_oneof![
        Just(Role::CostumeDesigner),
        Just(Role::WardrobeSupervisor),
        Just(Role::CostumeAssistant),
    ]
}

/// Generate a random [`MembershipEvent`] with arbitrary payloads.
fn any_event() -> impl Strategy<Value = MembershipEvent> {
    prop_oneof![
        (any_block_id(), any_user_id(), any_role()).prop_map(|(block_id, user_id, role)| {
            MembershipEvent::MemberInvited {
                block_id,
                user_id,
                role,
            }
        },),
        (any_block_id(), any_user_id(), any_role()).prop_map(|(block_id, user_id, role)| {
            MembershipEvent::InvitationAccepted {
                block_id,
                user_id,
                role,
            }
        },),
        (any_block_id(), any_user_id(), any_role()).prop_map(|(block_id, user_id, role)| {
            MembershipEvent::RoleGranted {
                block_id,
                user_id,
                role,
            }
        },),
        (any_block_id(), any_user_id())
            .prop_map(|(block_id, user_id)| MembershipEvent::MemberRemoved { block_id, user_id },),
        (any_block_id(), any_user_id(), any_role()).prop_map(|(block_id, user_id, role)| {
            MembershipEvent::OwnerBootstrapped {
                block_id,
                user_id,
                role,
            }
        },),
    ]
}

/// Generate a sequence of up to 50 [`MembershipEvent`]s.
fn any_event_sequence() -> impl Strategy<Value = Vec<MembershipEvent>> {
    prop::collection::vec(any_event(), 0..=50)
}

// ── Property 1: LexicalSortKey::midpoint ───────────────────────────

proptest! {
    #[test]
    fn midpoint_strictly_between(
        a in any_lexical_sort_key(),
        b in any_lexical_sort_key(),
    ) {
        prop_assume!(a < b);
        if let Ok(m) = LexicalSortKey::midpoint(&a, &b) {
            prop_assert!(a < m, "midpoint({:?}, {:?}) = {:?} is not > a", a, b, m);
            prop_assert!(m < b, "midpoint({:?}, {:?}) = {:?} is not < b", a, b, m);
        }
        // Err is acceptable for degenerate bounds (key at max length, etc.)
    }

    #[test]
    fn midpoint_growth_bounded(
        a in any_lexical_sort_key(),
        b in any_lexical_sort_key(),
    ) {
        prop_assume!(a < b);
        if let Ok(m) = LexicalSortKey::midpoint(&a, &b) {
            let max_len = a.as_str().len() + b.as_str().len() + 1;
            prop_assert!(
                m.as_str().len() <= max_len,
                "midpoint({:?}, {:?}) len {} exceeds max_len {}",
                a, b, m.as_str().len(), max_len,
            );
        }
    }

    #[test]
    fn midpoint_rejects_invalid_bounds(
        a in any_lexical_sort_key(),
        b in any_lexical_sort_key(),
    ) {
        prop_assume!(a >= b);
        let result = LexicalSortKey::midpoint(&a, &b);
        prop_assert!(
            result.is_err(),
            "expected NoRoom for a={:?} >= b={:?} but got Ok({:?})",
            a, b, result,
        );
    }

    #[test]
    fn midpoint_produces_valid_key(
        a in any_lexical_sort_key(),
        b in any_lexical_sort_key(),
    ) {
        prop_assume!(a < b);
        if let Ok(m) = LexicalSortKey::midpoint(&a, &b) {
            let roundtrip = LexicalSortKey::new(m.as_str().to_owned());
            prop_assert!(
                roundtrip.is_ok(),
                "midpoint({:?}, {:?}) = {:?} is not a valid key: {:?}",
                a, b, m, roundtrip,
            );
            prop_assert_eq!(&roundtrip.unwrap(), &m);
        }
    }
}

proptest! {
    #[test]
    fn midpoint_prefix_pairs_are_strictly_between_or_no_room(
        (a, b) in prefix_lexical_sort_key_pair(),
    ) {
        prop_assert!(a < b);
        if b.as_str() == format!("{}!", a.as_str()) {
            prop_assert_eq!(
                LexicalSortKey::midpoint(&a, &b),
                Err(LexicalSortKeyError::NoRoom)
            );
        } else {
            let mid = LexicalSortKey::midpoint(&a, &b)
                .expect("prefix pair with room must have a midpoint");
            prop_assert!(a < mid && mid < b);
            prop_assert!(LexicalSortKey::new(mid.as_str().to_owned()).is_ok());
        }
    }

    #[test]
    fn midpoint_adjacent_byte_pairs_are_strictly_between(
        (a, b) in adjacent_lexical_sort_key_pair(),
    ) {
        prop_assert!(a < b);
        let mid = LexicalSortKey::midpoint(&a, &b)
            .expect("adjacent-byte pair below the length cap must have a midpoint");
        prop_assert!(a < mid && mid < b);
        prop_assert!(LexicalSortKey::new(mid.as_str().to_owned()).is_ok());
    }
}

// ── Property 2: UUIDv7 monotonicity ────────────────────────────────

// A sequence of Uuid::now_v7() calls produces monotonically non-decreasing
// values (UUIDv7 encodes a millisecond-precision timestamp, so rapid calls
// may share the same timestamp). This guards the event-stream ordering
// assumption used by projectors.
proptest! {
    #[test]
    fn uuid_v7_monotonicity(count in 1usize..100usize) {
        let mut prev = Uuid::now_v7();
        for _ in 0..count {
            let next = Uuid::now_v7();
            prop_assert!(
                prev <= next,
                "UUIDv7 sequence decreased: {:?} > {:?}",
                prev, next,
            );
            prev = next;
        }
    }
}

// ── Property 3: UserId::from_sub idempotency ───────────────────────

// UserId::from_sub(x).as_str() == x for any string – the UserId preserves
// the exact OIDC sub claim it was constructed from. Also verifies it
// never panics regardless of input.
proptest! {
    #[test]
    fn user_id_from_sub_roundtrip(sub in ".*") {
        let id = UserId::from_sub(sub.clone());
        prop_assert_eq!(
            id.as_str(),
            &sub,
            "UserId::from_sub({:?}).as_str() = {:?}",
            sub,
            id.as_str(),
        );
    }

    #[test]
    fn user_id_from_sub_never_panics(sub in "\\PC*") {
        let _id = UserId::from_sub(sub);
    }
}

// ── Helpers for BlockMembership property tests ─────────────────────

/// Create a deterministic initial aggregate for testing.
/// Uses a fixed `BlockId` so that `apply_events` produces idempotent
/// results even for empty event sequences.
fn initial_state() -> BlockMembership {
    BlockMembership {
        block_id: BlockId::from_uuid(uuid::Uuid::from_u128(0)),
        members: std::collections::HashMap::new(),
    }
}

/// Apply a slice of events onto a fresh aggregate, returning the
/// resulting state.
fn apply_events(events: &[MembershipEvent]) -> BlockMembership {
    let mut agg = initial_state();
    for event in events {
        agg.apply(&event.clone(), &EventMetadata::default());
    }
    agg
}

/// Check that every user in `Active` state has received at least one
/// `InvitationAccepted` or `OwnerBootstrapped` event in the history.
///
/// A user who was only `MemberInvited` (Pending) should never appear as
/// Active. Note that `RoleGranted` keeps them Active but is *not* a valid
/// activation event — the user must have been activated by either
/// `InvitationAccepted` or `OwnerBootstrapped` first.
fn invariant_active_members_have_activation_event(
    events: &[MembershipEvent],
    state: &BlockMembership,
) -> bool {
    for (user_id, member_state) in &state.members {
        if matches!(member_state, MembershipState::Active { .. }) {
            let was_activated = events.iter().any(|e| match e {
                MembershipEvent::InvitationAccepted { user_id: u, .. }
                | MembershipEvent::OwnerBootstrapped { user_id: u, .. } => u == user_id,
                _ => false,
            });
            if !was_activated {
                return false;
            }
        }
    }
    true
}

// ── Property 4: BlockMembership state machine ──────────────────────

// Idempotency: replaying the same event sequence on two fresh aggregates
// produces identical final states.
proptest! {
    #[test]
    fn membership_idempotent(events in any_event_sequence()) {
        let state1 = apply_events(&events);
        let state2 = apply_events(&events);
        prop_assert_eq!(
            state1, state2,
            "replaying the same events should produce identical state",
        );
    }
}

// State invariant: no user is in Active state without having received an
// InvitationAccepted or OwnerBootstrapped event.
proptest! {
    #[test]
    fn membership_active_must_have_acceptance_event(events in any_event_sequence()) {
        let state = apply_events(&events);
        prop_assert!(
            invariant_active_members_have_activation_event(&events, &state),
            "Active member without corresponding Accepted or Bootstrapped event",
        );
    }
}

// Reapply idempotency: applying the same event sequence twice on the same
// aggregate does not change state after the first pass.
proptest! {
    #[test]
    fn membership_reapply_does_not_change_state(events in any_event_sequence()) {
        let mut state = BlockMembership::default();
        for event in &events {
            state.apply(&event.clone(), &EventMetadata::default());
        }
        let state_after_first = state.clone();

        // Re-apply every event once more
        for event in &events {
            state.apply(&event.clone(), &EventMetadata::default());
        }
        prop_assert_eq!(
            state, state_after_first,
            "re-applying events should not change state",
        );
    }
}

// ── Property 5: AI cost arithmetic ──────────────────────────────────

fn optional_retry_after_secs() -> impl Strategy<Value = Option<u64>> {
    prop_oneof![Just(None), (0u64..=86_400).prop_map(Some)]
}

fn optional_signed_offset_secs() -> impl Strategy<Value = Option<i64>> {
    prop_oneof![Just(None), (-86_400i64..=86_400).prop_map(Some)]
}

proptest! {
    #[test]
    fn token_and_energy_cost_never_panic_and_are_non_negative(
        tokens in any::<u64>(),
        energy in any::<u64>(),
        rate in any::<i64>(),
    ) {
        prop_assert!(token_cost_nano(tokens, rate) >= 0);
        prop_assert!(energy_cost_raw_nano(energy, rate) >= 0);
    }

    #[test]
    fn zero_inputs_cost_zero_for_any_rate(rate in any::<i64>()) {
        prop_assert_eq!(token_cost_nano(0, rate), 0);
        prop_assert_eq!(energy_cost_raw_nano(0, rate), 0);
    }

    #[test]
    fn non_positive_rates_cost_zero(
        tokens in any::<u64>(),
        energy in any::<u64>(),
        rate in i64::MIN..=0,
    ) {
        prop_assert_eq!(token_cost_nano(tokens, rate), 0);
        prop_assert_eq!(energy_cost_raw_nano(energy, rate), 0);
    }

    #[test]
    fn cap_energy_by_token_respects_its_bounds(
        raw in any::<i64>(),
        token in any::<i64>(),
    ) {
        let (effective, capped) = cap_energy_by_token(raw, token);
        prop_assert!(effective <= raw);
        if token >= 0 {
            prop_assert!(effective <= token);
        }
        prop_assert_eq!(capped, raw > token);
    }

    #[test]
    fn per_request_cap_never_exceeds_aggregate_cap(
        calls in prop::collection::vec(
            (0i64..=1_000_000_000, 0i64..=1_000_000_000),
            0..=50,
        ),
    ) {
        let mut sum_min: i128 = 0;
        let mut sum_raw: i128 = 0;
        let mut sum_token: i128 = 0;
        for (raw, token) in calls {
            let (effective, _) = cap_energy_by_token(raw, token);
            sum_min += i128::from(effective);
            sum_raw += i128::from(raw);
            sum_token += i128::from(token);
        }
        prop_assert!(sum_min <= sum_raw.min(sum_token));
    }
}

// ── Property 6: Provider health state machine ───────────────────────

#[derive(Debug, Clone, Copy)]
enum BreakerTransitionKind {
    RetryableFailure,
    Success,
    ProbeFailure,
    ProbeSuccess,
}

#[derive(Debug, Clone, Copy)]
struct BreakerTransitionStep {
    kind: BreakerTransitionKind,
    elapsed_secs: u64,
    retry_after_secs: Option<u64>,
}

fn any_breaker_transition_step() -> impl Strategy<Value = BreakerTransitionStep> {
    (
        prop_oneof![
            Just(BreakerTransitionKind::RetryableFailure),
            Just(BreakerTransitionKind::Success),
            Just(BreakerTransitionKind::ProbeFailure),
            Just(BreakerTransitionKind::ProbeSuccess),
        ],
        0u64..=86_400,
        optional_retry_after_secs(),
    )
        .prop_map(
            |(kind, elapsed_secs, retry_after_secs)| BreakerTransitionStep {
                kind,
                elapsed_secs,
                retry_after_secs,
            },
        )
}

fn symbolic_base_time() -> Timestamp {
    Timestamp::from_second(1_700_000_000).expect("fixed timestamp is valid")
}

proptest! {
    #[test]
    fn provider_health_transition_sequence_is_total(
        state in prop_oneof![
            Just(ProviderBreakerState::Closed),
            Just(ProviderBreakerState::Open),
            Just(ProviderBreakerState::HalfOpen),
        ],
        consecutive_failures in any::<u32>(),
        flap_count in any::<u32>(),
        closed_ago_secs in optional_retry_after_secs(),
        stored_retry_offset_secs in optional_signed_offset_secs(),
        threshold in any::<u32>(),
        steps in prop::collection::vec(any_breaker_transition_step(), 0..=50),
    ) {
        let base = symbolic_base_time();
        let mut now = base;
        let closed_at = closed_ago_secs.map(|secs| base - SignedDuration::from_secs(secs as i64));
        let retry_at = stored_retry_offset_secs.map(|secs| base + SignedDuration::from_secs(secs));
        let mut counters = BreakerCounters {
            state,
            consecutive_failures,
            flap_count,
            closed_at,
            retry_at,
        };

        for step in steps {
            now += SignedDuration::from_secs(step.elapsed_secs as i64);
            let retry_after = step.retry_after_secs.map(std::time::Duration::from_secs);
            let decision = match step.kind {
                BreakerTransitionKind::RetryableFailure => {
                    on_retryable_failure(counters, threshold, now, retry_after)
                }
                BreakerTransitionKind::Success => on_success(counters),
                BreakerTransitionKind::ProbeFailure => on_probe_failure(counters, now),
                BreakerTransitionKind::ProbeSuccess => on_probe_success(counters, now),
            };
            let open_secs = min_open(decision.flap_count).as_secs();
            prop_assert!(
                (BASE_OPEN_SECS..=MAX_OPEN_SECS).contains(&open_secs),
                "min_open({}) = {} outside [{BASE_OPEN_SECS}, {MAX_OPEN_SECS}]",
                decision.flap_count,
                open_secs,
            );
            counters = BreakerCounters {
                state: decision.state,
                consecutive_failures: decision.consecutive_failures,
                flap_count: decision.flap_count,
                closed_at: if decision.closed { Some(now) } else { counters.closed_at },
                retry_at: decision.retry_at,
            };
        }
    }

    #[test]
    fn min_open_stays_within_bounds(flap_count in any::<u32>()) {
        let secs = min_open(flap_count).as_secs();
        prop_assert!((BASE_OPEN_SECS..=MAX_OPEN_SECS).contains(&secs));
    }

    #[test]
    fn permanent_failure_never_increments_or_opens_a_closed_breaker(
        consecutive_failures in any::<u32>(),
        flap_count in any::<u32>(),
        closed_ago_secs in optional_retry_after_secs(),
        stored_retry_offset_secs in optional_signed_offset_secs(),
        threshold in any::<u32>(),
    ) {
        let now = symbolic_base_time();
        let counters = BreakerCounters {
            state: ProviderBreakerState::Closed,
            consecutive_failures,
            flap_count,
            closed_at: closed_ago_secs.map(|secs| now - SignedDuration::from_secs(secs as i64)),
            retry_at: stored_retry_offset_secs
                .map(|secs| now + SignedDuration::from_secs(secs)),
        };
        let decision = on_outcome(
            counters,
            ProviderOutcome::PermanentFailure,
            threshold,
            now,
        );
        prop_assert_eq!(decision.state, ProviderBreakerState::Closed);
        prop_assert_eq!(decision.consecutive_failures, consecutive_failures);
        prop_assert_eq!(decision.flap_count, flap_count);
        prop_assert!(!decision.opened);
        prop_assert!(!decision.closed);
    }
}

// ── Property 7: SceneShoot aggregate state machine ──────────────────

#[derive(Debug, Clone, Copy)]
enum SceneShootCommandKind {
    Plan,
    Replan,
    Start,
    SetActualOrder,
    Finish,
    Skip,
    Delete,
}

fn any_scene_shoot_command_sequence() -> impl Strategy<Value = Vec<SceneShootCommandKind>> {
    prop::collection::vec(
        prop_oneof![
            Just(SceneShootCommandKind::Plan),
            Just(SceneShootCommandKind::Replan),
            Just(SceneShootCommandKind::Start),
            Just(SceneShootCommandKind::SetActualOrder),
            Just(SceneShootCommandKind::Finish),
            Just(SceneShootCommandKind::Skip),
            Just(SceneShootCommandKind::Delete),
        ],
        0..=30,
    )
}

fn scene_shoot_event_version(event: &SceneShootEvent) -> AggregateVersion {
    match event {
        SceneShootEvent::SceneShootPlanned { version, .. }
        | SceneShootEvent::SceneShootReplanned { version, .. }
        | SceneShootEvent::SceneShootStarted { version, .. }
        | SceneShootEvent::SceneShootActualOrderSet { version, .. }
        | SceneShootEvent::SceneShootFinished { version, .. }
        | SceneShootEvent::SceneShootSkipped { version, .. }
        | SceneShootEvent::ShootDayNoteAdded { version, .. }
        | SceneShootEvent::ShootDayNoteUpdated { version, .. }
        | SceneShootEvent::ShootDayNoteRemoved { version, .. }
        | SceneShootEvent::ContinuityPhotoLinked { version, .. }
        | SceneShootEvent::ContinuityPhotoUnlinked { version, .. }
        | SceneShootEvent::SceneShootDeleted { version, .. } => *version,
    }
}

fn seeded_scene_shoot() -> SceneShootAggregate {
    let cmd = PlanSceneShoot {
        id: SceneShootId::new(),
        scene_id: Uuid::now_v7(),
        shooting_day_id: ShootingDayId::new(),
        project_id: None,
        planned_order: LexicalSortKey::from_static("a"),
    };
    let mut agg = SceneShootAggregate::default();
    let events = agg.handle(cmd, 0).expect("seed plan is accepted");
    for event in &events {
        agg.apply(event, &EventMetadata::default());
    }
    agg
}

fn handle_scene_shoot_command(
    agg: &SceneShootAggregate,
    kind: SceneShootCommandKind,
    step: u64,
) -> Result<Vec<SceneShootEvent>, SceneShootError> {
    let id = agg.id;
    let day = agg.shooting_day_id;
    let version = agg.version;
    let order = LexicalSortKey::from_static("z");
    let timestamp = Timestamp::UNIX_EPOCH + SignedDuration::from_secs(step as i64);
    match kind {
        SceneShootCommandKind::Plan => agg.handle(
            PlanSceneShoot {
                id: SceneShootId::new(),
                scene_id: Uuid::now_v7(),
                shooting_day_id: day,
                project_id: None,
                planned_order: order,
            },
            0,
        ),
        SceneShootCommandKind::Replan => agg.handle(
            ReplanSceneShoot {
                id,
                planned_order: order,
                project_id: None,
                version,
            },
            0,
        ),
        SceneShootCommandKind::Start => agg.handle(
            StartSceneShoot {
                id,
                shooting_day_id: day,
                start_dt: timestamp,
                project_id: None,
                version,
            },
            0,
        ),
        SceneShootCommandKind::SetActualOrder => agg.handle(
            SetActualOrder {
                id,
                shooting_day_id: day,
                actual_order: order,
                project_id: None,
                version,
            },
            0,
        ),
        SceneShootCommandKind::Finish => agg.handle(
            FinishSceneShoot {
                id,
                shooting_day_id: day,
                end_dt: timestamp,
                project_id: None,
                version,
            },
            0,
        ),
        SceneShootCommandKind::Skip => agg.handle(
            SkipSceneShoot {
                id,
                shooting_day_id: day,
                project_id: None,
                version,
            },
            0,
        ),
        SceneShootCommandKind::Delete => agg.handle(DeleteSceneShoot { id }, 0),
    }
}

proptest! {
    #[test]
    fn scene_shoot_command_sequences_preserve_invariants(
        commands in any_scene_shoot_command_sequence(),
    ) {
        let mut agg = seeded_scene_shoot();
        for (step, kind) in commands.into_iter().enumerate() {
            let before = agg.clone();
            let result = handle_scene_shoot_command(&before, kind, step as u64);

            if before.deleted {
                if matches!(kind, SceneShootCommandKind::Delete) {
                    let events = result.expect("delete on a deleted aggregate is idempotent");
                    prop_assert!(events.is_empty());
                    prop_assert_eq!(agg.version, before.version);
                    prop_assert!(agg.deleted);
                    continue;
                }
                prop_assert!(
                    matches!(&result, Err(SceneShootError::Deleted { .. })),
                    "deleted aggregate must reject {:?}: {:?}",
                    kind,
                    result,
                );
            }

            let terminal = matches!(
                before.status,
                SceneShootStatus::Shot | SceneShootStatus::Skipped
            );
            if !before.deleted && terminal {
                match kind {
                    SceneShootCommandKind::Delete => {}
                    SceneShootCommandKind::Plan => prop_assert!(
                        matches!(&result, Err(SceneShootError::PairAlreadyExists)),
                        "planned aggregate must reject a second plan: {:?}",
                        result,
                    ),
                    _ => prop_assert!(
                        matches!(&result, Err(SceneShootError::TerminalState { .. })),
                        "terminal aggregate must reject {:?}: {:?}",
                        kind,
                        result,
                    ),
                }
            }

            if !before.deleted
                && !terminal
                && matches!(kind, SceneShootCommandKind::Replan)
                && (before.actual_order.is_some() || before.start_dt.is_some())
            {
                prop_assert!(
                    matches!(&result, Err(SceneShootError::PlannedOrderFrozen)),
                    "replan with execution data must be frozen: {:?}",
                    result,
                );
            }

            if let Ok(events) = result {
                let mut expected = before.version;
                for event in &events {
                    expected = expected.next();
                    prop_assert_eq!(
                        scene_shoot_event_version(event),
                        expected,
                        "accepted event must increment version by exactly one",
                    );
                    agg.apply(event, &EventMetadata::default());
                }
                prop_assert_eq!(agg.version, expected);
            } else {
                prop_assert_eq!(agg.version, before.version);
                prop_assert_eq!(agg.status, before.status);
                prop_assert_eq!(agg.deleted, before.deleted);
            }
        }
    }

    #[test]
    fn replan_is_frozen_once_execution_data_exists(
        actual_order in any::<bool>(),
        start_dt in any::<bool>(),
        version_raw in 1u64..=1_000_000u64,
    ) {
        prop_assume!(actual_order || start_dt);
        let mut agg = seeded_scene_shoot();
        agg.status = SceneShootStatus::InProgress;
        agg.actual_order = actual_order.then(|| LexicalSortKey::from_static("b"));
        agg.start_dt = start_dt.then_some(Timestamp::UNIX_EPOCH);
        agg.version = AggregateVersion(version_raw);
        let cmd = ReplanSceneShoot {
            id: agg.id,
            planned_order: LexicalSortKey::from_static("z"),
            project_id: None,
            version: agg.version,
        };
        let result = agg.handle(cmd, 0);
        prop_assert!(
            matches!(&result, Err(SceneShootError::PlannedOrderFrozen)),
            "expected PlannedOrderFrozen, got {:?}",
            result,
        );
    }
}
