// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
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
use breakdown_core::season::*;
use breakdown_core::shared::{AggregateVersion, ProjectId};
use kameo_es::{Apply, Command};
use test_support::make_ctx;
use uuid::Uuid;

fn project_id() -> ProjectId {
    ProjectId::new()
}

fn create_season() -> SeasonAggregate {
    let cmd = CreateSeason {
        id: Uuid::now_v7(),
        project_id: ProjectId::new(),
        number: 1,
        title: Some("Spring Run".into()),
    };
    let events = SeasonAggregate::default().handle(cmd, make_ctx()).unwrap();
    let mut agg = SeasonAggregate::default();
    test_support::replay_events(&mut agg, events);
    agg
}

#[test]
fn test_create_season_success() {
    let project_id = ProjectId::new();
    let cmd = CreateSeason {
        id: Uuid::now_v7(),
        project_id,
        number: 2,
        title: Some("Autumn Run".into()),
    };
    let result = SeasonAggregate::default().handle(cmd, make_ctx());
    assert!(result.is_ok());
    match result.unwrap().into_iter().next().unwrap() {
        SeasonEvent::SeasonCreated {
            id,
            project_id: sid,
            number,
            title,
            version,
        } => {
            assert_ne!(id, Uuid::nil());
            assert_eq!(sid, project_id);
            assert_eq!(number, 2);
            assert_eq!(title, Some("Autumn Run".into()));
            assert_eq!(version, AggregateVersion::INITIAL);
        }
        _ => panic!("Expected SeasonCreated"),
    }
}

#[test]
fn test_create_season_without_title() {
    let cmd = CreateSeason {
        id: Uuid::now_v7(),
        project_id: ProjectId::new(),
        number: 3,
        title: None,
    };
    let events = SeasonAggregate::default().handle(cmd, make_ctx()).unwrap();
    match events.into_iter().next().unwrap() {
        SeasonEvent::SeasonCreated { title, .. } => assert_eq!(title, None),
        _ => panic!("Expected SeasonCreated"),
    }
}

#[test]
fn test_rename_season_success() {
    let mut agg = create_season();
    let event = agg
        .handle(
            RenameSeason {
                id: agg.id,
                title: Some("Renamed".into()),
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut agg, event);
    assert_eq!(agg.title, Some("Renamed".into()));
    assert_eq!(agg.version, AggregateVersion(2));
}

#[test]
fn test_rename_season_idempotency() {
    let agg = create_season();
    let result = agg.handle(
        RenameSeason {
            id: agg.id,
            title: agg.title.clone(),
            project_id: Some(project_id()),
            version: agg.version,
        },
        make_ctx(),
    );
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SeasonError::ValidationError(ref m) if m.contains("unchanged")
    ));
}

#[test]
fn test_rename_season_wrong_version() {
    let agg = create_season();
    let result = agg.handle(
        RenameSeason {
            id: agg.id,
            title: Some("X".into()),
            project_id: Some(project_id()),
            version: AggregateVersion(99),
        },
        make_ctx(),
    );
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SeasonError::VersionMismatch {
            expected: AggregateVersion(99),
            actual: AggregateVersion::INITIAL,
        }
    ));
}

/// Verify that apply() actually mutates aggregate state — catches mutants
/// that replace the `apply` body with `()`.
#[test]
fn test_apply_updates_state() {
    use kameo_es::Metadata;
    let mut agg = SeasonAggregate::default();
    let id = Uuid::now_v7();
    let project_id = ProjectId::new();
    agg.apply(
        SeasonEvent::SeasonCreated {
            id,
            project_id,
            number: 7,
            title: Some("Liese".into()),
            version: AggregateVersion::INITIAL,
        },
        Metadata::default(),
    );
    assert_eq!(
        agg.title,
        Some("Liese".into()),
        "apply() should set the title"
    );
    assert_eq!(agg.id, id, "apply() should set the id");
    assert_eq!(agg.number, 7);
    assert_eq!(agg.project_id, project_id);
    assert_eq!(agg.version, AggregateVersion::INITIAL);
}

// --- ArchiveSeason (issue #533) -------------------------------------------

/// ArchiveSeason emits exactly one event with the bumped version, and the
/// subsequent apply sets the archived state.
#[test]
fn test_archive_season_success() {
    let mut agg = create_season();
    let events = agg
        .handle(
            ArchiveSeason {
                id: agg.id,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    assert_eq!(events.len(), 1, "ArchiveSeason emits exactly one event");
    match &events[0] {
        SeasonEvent::SeasonArchived { id, version } => {
            assert_eq!(*id, agg.id);
            assert_eq!(*version, AggregateVersion(2));
        }
        _ => panic!("Expected SeasonArchived"),
    }
    test_support::replay_events(&mut agg, events);
    assert!(agg.archived, "apply() sets the archived state");
    assert_eq!(agg.version, AggregateVersion(2), "version chain holds");
}

/// Redelivery of ArchiveSeason on an already-archived season is a no-op
/// (idempotent-reject): no further event, terminal-state error.
#[test]
fn test_archive_season_redelivery_is_rejected() {
    let mut agg = create_season();
    let events = agg
        .handle(
            ArchiveSeason {
                id: agg.id,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut agg, events);

    let result = agg.handle(
        ArchiveSeason {
            id: agg.id,
            project_id: Some(project_id()),
            version: agg.version,
        },
        make_ctx(),
    );
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SeasonError::ArchivedCannotBeMutated { .. }
    ));
}

/// RenameSeason is rejected once the season is archived (issue #533 lock).
#[test]
fn test_rename_season_rejected_when_archived() {
    let mut agg = create_season();
    let events = agg
        .handle(
            ArchiveSeason {
                id: agg.id,
                project_id: Some(project_id()),
                version: agg.version,
            },
            make_ctx(),
        )
        .unwrap();
    test_support::replay_events(&mut agg, events);

    let result = agg.handle(
        RenameSeason {
            id: agg.id,
            title: Some("After archive".into()),
            project_id: Some(project_id()),
            version: agg.version,
        },
        make_ctx(),
    );
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SeasonError::ArchivedCannotBeMutated { .. }
    ));
}

/// Version mismatch takes precedence: an ArchiveSeason with a stale version
/// is a concurrency conflict, not an archive.
#[test]
fn test_archive_season_wrong_version() {
    let agg = create_season();
    let result = agg.handle(
        ArchiveSeason {
            id: agg.id,
            project_id: Some(project_id()),
            version: AggregateVersion(99),
        },
        make_ctx(),
    );
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SeasonError::VersionMismatch {
            expected: AggregateVersion(99),
            actual: AggregateVersion::INITIAL,
        }
    ));
}

/// Verify that RenameSeason checks `!=` (not `==`) so passing the same
/// title correctly returns an idempotency error.
#[test]
fn test_rename_uses_not_equal() {
    use kameo_es::Metadata;
    let mut agg = SeasonAggregate::default();
    let id = Uuid::now_v7();
    agg.apply(
        SeasonEvent::SeasonCreated {
            id,
            project_id: ProjectId::new(),
            number: 1,
            title: Some("A".into()),
            version: AggregateVersion::INITIAL,
        },
        Metadata::default(),
    );
    agg.apply(
        SeasonEvent::SeasonRenamed {
            id,
            title: Some("B".into()),
            version: AggregateVersion(2),
        },
        Metadata::default(),
    );
    let result = agg.handle(
        RenameSeason {
            id,
            title: Some("B".into()),
            project_id: Some(project_id()),
            version: AggregateVersion(2),
        },
        make_ctx(),
    );
    assert!(
        result.is_err(),
        "identical title should be rejected (idempotency check)"
    );
}
