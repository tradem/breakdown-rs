// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
use breakdown_core::shared::{
    AggregateVersion, EpisodeId, LexicalSortKey, ProjectId, ShootingDayId,
};
use breakdown_core::shooting_day::*;
use jiff::SignedDuration;
use kameo_es::Command;
use test_support::make_ctx;

fn project_id() -> ProjectId {
    ProjectId::new()
}

fn create_day(order_key: &str) -> ShootingDayAggregate {
    let agg = ShootingDayAggregate::default();
    let id = ShootingDayId::new();
    let episode_id = EpisodeId::new();
    let events = agg
        .handle(
            CreateShootingDay {
                id,
                episode_id,
                project_id: Some(project_id()),
                label: Some("Tag 1".into()),
                order_key: LexicalSortKey::new(order_key).unwrap(),
                date: None,
                source: ShootingDaySource::Manual,
            },
            make_ctx(),
        )
        .unwrap();
    let mut applied = ShootingDayAggregate::default();
    test_support::replay_events(&mut applied, events);
    applied
}

#[test]
fn test_create_shooting_day_success() {
    let result = ShootingDayAggregate::default().handle(
        CreateShootingDay {
            id: ShootingDayId::new(),
            episode_id: EpisodeId::new(),
            project_id: Some(project_id()),
            label: Some("Tag 1".into()),
            order_key: LexicalSortKey::new("a").unwrap(),
            date: Some(jiff::civil::Date::new(2026, 1, 2).unwrap()),
            source: ShootingDaySource::Manual,
        },
        make_ctx(),
    );
    assert!(result.is_ok());
    let events = result.unwrap();
    assert_eq!(events.len(), 1);
    match events.into_iter().next().unwrap() {
        ShootingDayEvent::ShootingDayCreated { version, .. } => {
            assert_eq!(version, AggregateVersion::INITIAL);
        }
        _ => panic!("Expected ShootingDayCreated"),
    }
}

#[test]
fn test_rename_preserves_order_key() {
    let mut agg = create_day("a");
    let before = agg.order_key.clone();
    let events = agg
        .handle(
            RenameShootingDay {
                id: agg.id,
                label: Some("Renamed".into()),
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut agg, events);
    assert_eq!(agg.label.as_deref(), Some("Renamed"));
    assert_eq!(agg.order_key, before, "rename must not alter order_key");
}

#[test]
fn test_reschedule_sets_and_clears_date() {
    let mut agg = create_day("a");
    let date = jiff::civil::Date::new(2026, 3, 4).unwrap();
    let events = agg
        .handle(
            RescheduleShootingDay {
                id: agg.id,
                date: Some(date),
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut agg, events);
    assert_eq!(agg.date, Some(date));

    let events = agg
        .handle(
            RescheduleShootingDay {
                id: agg.id,
                date: None,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut agg, events);
    assert_eq!(agg.date, None, "reschedule to None unschedules the day");
}

#[test]
fn test_reorder_with_midpoint_emits_single_event_between_siblings() {
    let agg = create_day("a");
    let a = LexicalSortKey::new("a").unwrap();
    let b = LexicalSortKey::new("b").unwrap();
    let mid = LexicalSortKey::midpoint(&a, &b).unwrap();
    assert!(a < mid && mid < b, "midpoint invariant violated");

    let events = agg
        .handle(
            ReorderShootingDay {
                id: agg.id,
                order_key: mid.clone(),
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    assert_eq!(events.len(), 1, "reorder must emit exactly one event");
    match events.into_iter().next().unwrap() {
        ShootingDayEvent::ShootingDayReordered { order_key, .. } => {
            assert_eq!(order_key, mid);
            assert!(a < order_key && order_key < b);
        }
        other => panic!("expected ShootingDayReordered, got {other:?}"),
    }
}

#[test]
fn test_archive_is_terminal_and_blocks_mutations() {
    let mut agg = create_day("a");
    let events = agg
        .handle(
            ArchiveShootingDay {
                id: agg.id,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    assert_eq!(events.len(), 1);
    test_support::replay_events(&mut agg, events);
    assert!(agg.archived, "archive must flip the flag");

    // Subsequent mutations must be rejected.
    assert!(matches!(
        agg.handle(
            RenameShootingDay {
                id: agg.id,
                label: Some("x".into()),
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        ),
        Err(ShootingDayError::ArchivedCannotBeMutated { .. })
    ));
    assert!(matches!(
        agg.handle(
            RescheduleShootingDay {
                id: agg.id,
                date: None,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        ),
        Err(ShootingDayError::ArchivedCannotBeMutated { .. })
    ));
    assert!(matches!(
        agg.handle(
            ReorderShootingDay {
                id: agg.id,
                order_key: LexicalSortKey::new("z").unwrap(),
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        ),
        Err(ShootingDayError::ArchivedCannotBeMutated { .. })
    ));

    // Re-archiving an already-archived day is an idempotent-reject.
    assert!(matches!(
        agg.handle(
            ArchiveShootingDay {
                id: agg.id,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        ),
        Err(ShootingDayError::ArchivedCannotBeMutated { .. })
    ));
}

#[test]
fn test_version_mismatch_rejected() {
    let agg = create_day("a");
    let wrong = AggregateVersion(agg.version.0 + 5);
    assert!(matches!(
        agg.handle(
            RenameShootingDay {
                id: agg.id,
                label: Some("x".into()),
                project_id: Some(project_id()),
                version: wrong,
            },
            make_ctx(),
        ),
        Err(ShootingDayError::VersionMismatch { .. })
    ));
}

#[test]
fn test_view_shape_round_trips_source() {
    // Ensures the view + source discriminator serialise cleanly (used by the
    // JSONB projection and OpenAPI schema).
    let manual = ShootingDayView {
        id: ShootingDayId::new(),
        episode_id: EpisodeId::new(),
        label: None,
        order_key: LexicalSortKey::new("a").unwrap(),
        date: None,
        source: ShootingDaySource::Manual,
        archived: false,
        wrapped_at: None,
        version: AggregateVersion::INITIAL,
        updated_at: jiff::Timestamp::now(),
    };
    let json = serde_json::to_string(&manual).unwrap();
    assert!(json.contains("\"source\":{\"Manual\":null}") || json.contains("Manual"));

    let ai = ShootingDayView {
        source: ShootingDaySource::AiExtracted {
            document_id: uuid::Uuid::now_v7(),
            external_ref: Some("call-sheet-1".into()),
            confidence: Some(0.92),
        },
        ..manual
    };
    let json = serde_json::to_string(&ai).unwrap();
    assert!(json.contains("AiExtracted"));
}

// ─── 3.4: Wrap tests ────────────────────────────────────────────────────────

/// Write-side wrap-finality probe (PR #389 review): succeeds without events
/// on an open day.
#[test]
fn test_ensure_open_succeeds_without_events_on_open_day() {
    let state = create_day("a");

    let events = state
        .handle(EnsureShootingDayOpen { id: state.id }, make_ctx())
        .unwrap();

    assert!(events.is_empty());
}

/// Write-side wrap-finality probe (PR #389 review): rejects with `Wrapped`
/// on a wrapped day — this is what freezes execution transitions against
/// authoritative write-side state (the event stream), not the projection.
#[test]
fn test_ensure_open_rejects_wrapped_day() {
    let mut state = create_day("a");
    let events = state
        .handle(
            WrapShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version: state.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut state, events);
    assert!(state.wrapped_at.is_some());

    let err = state
        .handle(EnsureShootingDayOpen { id: state.id }, make_ctx())
        .unwrap_err();
    assert_eq!(err, ShootingDayError::Wrapped { id: state.id });
}

#[test]
fn test_wrap_sets_wrapped_at() {
    let mut state = create_day("a");
    let version = state.version;

    let events = state
        .handle(
            WrapShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut state, events.clone());

    assert_eq!(events.len(), 1);
    assert!(state.wrapped_at.is_some());
    match &events[0] {
        ShootingDayEvent::ShootingDayWrapped { wrapped_at, .. } => {
            // wrapped_at should be set to a recent timestamp
            assert!(*wrapped_at > jiff::Timestamp::now() - SignedDuration::from_secs(10));
        }
        other => panic!("expected ShootingDayWrapped, got {other:?}"),
    }
}

#[test]
fn test_wrap_is_idempotent() {
    let mut state = create_day("a");

    // First wrap
    let events = state
        .handle(
            WrapShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version: state.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut state, events);
    assert!(state.wrapped_at.is_some());
    let first_wrapped = state.wrapped_at;

    // Second wrap — idempotent, no new events
    let events = state
        .handle(
            WrapShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version: state.version,
            },
            make_ctx(),
        )
        .unwrap();
    assert_eq!(events.len(), 0);
    assert_eq!(state.wrapped_at, first_wrapped);
}

#[test]
fn test_wrap_does_not_block_archive() {
    let mut state = create_day("a");

    // Wrap first
    let events = state
        .handle(
            WrapShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version: state.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut state, events);
    assert!(state.wrapped_at.is_some());

    // Then archive
    let events = state
        .handle(
            ArchiveShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version: state.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut state, events);
    assert!(state.archived);
    assert!(state.wrapped_at.is_some()); // wrapped_at preserved
}

#[test]
fn test_wrap_rejects_version_mismatch() {
    let state = create_day("a");
    let wrong_version = AggregateVersion::INITIAL.next();

    let err = state
        .handle(
            WrapShootingDay {
                id: state.id,
                project_id: Some(project_id()),
                version: wrong_version,
            },
            make_ctx(),
        )
        .unwrap_err();

    assert!(
        matches!(err, ShootingDayError::VersionMismatch { .. }),
        "expected VersionMismatch, got {err:?}"
    );
}
