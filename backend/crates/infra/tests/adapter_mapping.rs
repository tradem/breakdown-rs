// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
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
use breakdown_core::scene::aggregate::SceneAggregate;
use breakdown_core::scene::error::SceneError;
use breakdown_core::scene::events::{SceneDetails, SceneEvent, SceneSource};
use breakdown_core::shared::{AggregateVersion, EpisodeId};
use infra::event_store::kameo_bridge::{KameoEntityBridge, KameoEventBridge};
use infra::event_store::{
    map_executed, map_executed_result, map_version_only, version_from_expected,
};
use infra::pg_event_store::command_backend::{CommandError, CommandOutcome, map_sierra_outcome};
use jiff::Timestamp;
use kameo_es::command_service::{AppendedEvent, ExecuteResult};
use kameo_es::error::ExecuteError;
use uuid::Uuid;

/// Build a single appended event carrying the given SierraDB (0-based) stream version.
fn appended_event(stream_version: u64) -> AppendedEvent<KameoEventBridge<SceneEvent>> {
    AppendedEvent {
        event: KameoEventBridge(SceneEvent::SceneCreated {
            id: Uuid::nil(),
            episode_id: EpisodeId::new(),
            details: SceneDetails::default(),
            assigned_characters: Vec::new(),
            version: AggregateVersion(1),
            source: SceneSource::Manual,
        }),
        event_id: Uuid::nil(),
        partition_id: 0,
        partition_sequence: 0,
        stream_version,
        timestamp: Timestamp::now(),
    }
}

fn sierra_outcome(
    result: ExecuteResult<KameoEntityBridge<SceneAggregate>>,
) -> Result<CommandOutcome, CommandError> {
    map_sierra_outcome::<KameoEntityBridge<SceneAggregate>>(result)
}

#[test]
fn map_executed_result_uses_last_event_stream_version() {
    let id = Uuid::now_v7();
    let result = sierra_outcome(ExecuteResult::Executed(vec![
        appended_event(0),
        appended_event(4),
    ]));
    let (rid, version) = map_executed_result(id, result).unwrap();
    assert_eq!(rid, id);
    // stream_version 4 -> domain version 5
    assert_eq!(version, AggregateVersion(5));
}

#[test]
fn map_executed_result_idempotent_current() {
    let id = Uuid::now_v7();
    let result = sierra_outcome(ExecuteResult::Idempotent {
        current_version: sierradb_client::CurrentVersion::Current(2),
    });
    let (rid, version) = map_executed_result(id, result).unwrap();
    assert_eq!(rid, id);
    assert_eq!(version, AggregateVersion(3));
}

#[test]
fn map_executed_result_idempotent_empty() {
    let id = Uuid::now_v7();
    let result = sierra_outcome(ExecuteResult::Idempotent {
        current_version: sierradb_client::CurrentVersion::Empty,
    });
    let (rid, version) = map_executed_result(id, result).unwrap();
    assert_eq!(rid, id);
    assert_eq!(version, AggregateVersion(0));
}

#[test]
fn map_executed_result_handle_error_is_domain_error() {
    let id = Uuid::now_v7();
    let error = CommandError::from_sierra::<SceneError>(ExecuteError::Handle(
        SceneError::ValidationError("boom".into()),
    ));
    assert!(error.rejected_before_append);
    let err = map_executed_result::<Uuid>(id, Err(error)).unwrap_err();
    assert!(matches!(
        err,
        breakdown_core::error::DomainError::Validation { .. }
    ));
}

#[test]
fn map_version_only_discards_id_and_returns_version() {
    let result = sierra_outcome(ExecuteResult::Executed(vec![appended_event(4)]));
    let version = map_version_only(result).unwrap();
    assert_eq!(version, AggregateVersion(5));
}

#[test]
fn map_executed_preserves_id_and_returns_version() {
    let id = Uuid::now_v7();
    let result = sierra_outcome(ExecuteResult::Executed(vec![appended_event(2)]));
    let (rid, version) = map_executed(id, result).unwrap();
    assert_eq!(rid, id);
    assert_eq!(version, AggregateVersion(3));
}

#[test]
fn version_from_expected_maps_exact_and_empty() {
    assert_eq!(
        version_from_expected(sierradb_client::ExpectedVersion::Exact(5)),
        AggregateVersion(5)
    );
    assert_eq!(
        version_from_expected(sierradb_client::ExpectedVersion::Empty),
        AggregateVersion::INITIAL
    );
    assert_eq!(
        version_from_expected(sierradb_client::ExpectedVersion::Any),
        AggregateVersion::INITIAL
    );
}
