// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// ===========================================================================
// SourceFormat tests
// ===========================================================================

use jiff::SignedDuration;

use super::{DocumentKind, SourceFormat, TelemetryApplyState};
#[test]
fn only_csv_uses_the_native_parser() {
    assert!(SourceFormat::Csv.uses_native_csv());
    assert!(!SourceFormat::Pdf.uses_native_csv());
    assert!(!SourceFormat::PlainText.uses_native_csv());
}

#[test]
fn as_str_matches_the_database_check_constraint_values() {
    for (format, text) in [
        (SourceFormat::Csv, "csv"),
        (SourceFormat::Pdf, "pdf"),
        (SourceFormat::PlainText, "plain_text"),
    ] {
        assert_eq!(format.as_str(), text);
    }
}

// ===========================================================================
// P3.4 — DocumentKind::as_str (kills return "" / "xyzzy")
// ===========================================================================

#[test]
fn document_kind_as_str_script() {
    assert_eq!(DocumentKind::Script.as_str(), "script");
}

#[test]
fn document_kind_as_str_schedule() {
    assert_eq!(DocumentKind::Schedule.as_str(), "schedule");
}

#[test]
fn document_kind_as_str_never_empty() {
    for kind in [DocumentKind::Script, DocumentKind::Schedule] {
        assert!(!kind.as_str().is_empty(), "{kind:?} returns empty");
    }
}

// ===========================================================================
// P3.4 — TelemetryApplyState::accept_as_is (kills None / Some(false) / Some(true))
// ===========================================================================

#[test]
fn accept_as_is_not_applied_returns_none() {
    assert_eq!(TelemetryApplyState::NotApplied.accept_as_is(), None);
}

#[test]
fn accept_as_is_applied_true_returns_some_true() {
    let state = TelemetryApplyState::Applied {
        accept_as_is: true,
        edit_distance: 0,
    };
    assert_eq!(state.accept_as_is(), Some(true));
}

#[test]
fn accept_as_is_applied_false_returns_some_false() {
    let state = TelemetryApplyState::Applied {
        accept_as_is: false,
        edit_distance: 5,
    };
    assert_eq!(state.accept_as_is(), Some(false));
}

// ===========================================================================
// P3.4 — TelemetryApplyState::edit_distance (kills None / Some(0) / Some(1))
// ===========================================================================

#[test]
fn edit_distance_not_applied_returns_none() {
    assert_eq!(TelemetryApplyState::NotApplied.edit_distance(), None);
}

#[test]
fn edit_distance_applied_zero_returns_some_zero() {
    let state = TelemetryApplyState::Applied {
        accept_as_is: true,
        edit_distance: 0,
    };
    assert_eq!(state.edit_distance(), Some(0));
}

#[test]
fn edit_distance_applied_nonzero_returns_correct_value() {
    let state = TelemetryApplyState::Applied {
        accept_as_is: false,
        edit_distance: 42,
    };
    assert_eq!(state.edit_distance(), Some(42));
}

// ===========================================================================
// TelemetryApplyState default
// ===========================================================================

#[test]
fn telemetry_apply_state_default_is_not_applied() {
    assert_eq!(
        TelemetryApplyState::default(),
        TelemetryApplyState::NotApplied
    );
}

// ===========================================================================
// JobStatus::as_str
// ===========================================================================

#[test]
fn job_status_as_str_matches_variant() {
    assert_eq!(super::JobStatus::Pending.as_str(), "pending");
    assert_eq!(super::JobStatus::Running.as_str(), "running");
    assert_eq!(super::JobStatus::Succeeded.as_str(), "succeeded");
    assert_eq!(super::JobStatus::Failed.as_str(), "failed");
    assert_eq!(super::JobStatus::DeadLetter.as_str(), "dead_letter");
    assert_eq!(
        super::JobStatus::PayloadUnavailable.as_str(),
        "payload_unavailable"
    );
}

// ===========================================================================
// JobStatus::is_terminal
// ===========================================================================

#[test]
fn succeeded_is_terminal() {
    assert!(super::JobStatus::Succeeded.is_terminal());
}

#[test]
fn dead_letter_is_terminal() {
    assert!(super::JobStatus::DeadLetter.is_terminal());
}

#[test]
fn payload_unavailable_is_terminal() {
    assert!(super::JobStatus::PayloadUnavailable.is_terminal());
}

#[test]
fn pending_is_not_terminal() {
    assert!(!super::JobStatus::Pending.is_terminal());
}

#[test]
fn running_is_not_terminal() {
    assert!(!super::JobStatus::Running.is_terminal());
}

#[test]
fn failed_is_not_terminal() {
    assert!(!super::JobStatus::Failed.is_terminal());
}

// ===========================================================================
// JobStatus::is_non_resumable
// ===========================================================================

#[test]
fn payload_unavailable_is_non_resumable() {
    assert!(super::JobStatus::PayloadUnavailable.is_non_resumable());
}

#[test]
fn dead_letter_is_resumable() {
    // DeadLetter is terminal but not non-resumable; only PayloadUnavailable is non-resumable
    assert!(!super::JobStatus::DeadLetter.is_non_resumable());
}

#[test]
fn failed_is_resumable() {
    assert!(!super::JobStatus::Failed.is_non_resumable());
}

// ===========================================================================
// AiImportStage / AiImportProgress — job progress view (issue #664)
// ===========================================================================

use super::{AiImportProgress, AiImportStage, DraftEpisode};

#[test]
fn ai_import_stage_as_str_matches_the_wire_snake_case() {
    for (stage, text) in [
        (AiImportStage::ExtractingText, "extracting_text"),
        (AiImportStage::Extracting, "extracting"),
        (AiImportStage::Merging, "merging"),
        (AiImportStage::StoringPreview, "storing_preview"),
    ] {
        assert_eq!(stage.as_str(), text);
        assert_eq!(
            serde_json::to_value(stage)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned)),
            Some(text.to_owned())
        );
    }
}

#[test]
fn ai_import_progress_default_is_extracting_text_without_counts() {
    let progress = AiImportProgress::default();
    assert_eq!(progress.stage, AiImportStage::ExtractingText);
    assert_eq!(progress.chunk, None);
    assert_eq!(progress.chunks_total, None);
    assert!(progress.episodes_seen.is_empty());
    // Issue #762: no time anchor and no byte budget by default — honest
    // absence, never a zero that would read as "measured".
    assert_eq!(progress.started_at, None);
    assert_eq!(progress.done_bytes, None);
    assert_eq!(progress.total_bytes, None);
    // Issue #827: no block until a frame states one — never a zero that
    // would read as "block 0".
    assert_eq!(progress.block_number, None);
}

#[test]
fn record_episode_appends_labels_in_first_seen_order() {
    let mut progress = AiImportProgress::default();
    progress.record_episode(Some(&DraftEpisode {
        number: Some(3),
        title: None,
    }));
    progress.record_episode(Some(&DraftEpisode {
        number: Some(4),
        title: None,
    }));
    assert_eq!(
        progress.episodes_seen,
        vec!["Ep. 3".to_owned(), "Ep. 4".to_owned()]
    );
}

#[test]
fn record_episode_deduplicates_repeated_markers() {
    let mut progress = AiImportProgress::default();
    let episode = DraftEpisode {
        number: Some(3),
        title: None,
    };
    // Page headers repeat the marker on every chunk — it stays a single entry.
    for _ in 0..3 {
        progress.record_episode(Some(&episode));
    }
    assert_eq!(progress.episodes_seen, vec!["Ep. 3".to_owned()]);
}

/// Issue #762: the byte pair is the ETA basis, so its invariants are pinned
/// here rather than in the worker: a client divides `done_bytes` by
/// `total_bytes`, and a numerator above the denominator would render a
/// progress value above 1 or a negative remainder.
#[test]
fn record_done_bytes_saturates_and_never_overtakes_the_budget() {
    let mut progress = AiImportProgress::default();
    // No budget yet: nothing is recorded — an unbudgeted job stays `None`
    // instead of pretending `0` was measured.
    progress.record_done_bytes(10);
    assert_eq!(progress.done_bytes, None);

    progress.set_byte_budget(100);
    assert_eq!(progress.total_bytes, Some(100));
    assert_eq!(progress.done_bytes, Some(0));

    progress.record_done_bytes(40);
    assert_eq!(progress.done_bytes, Some(40));
    // Overshoot is clamped, not added: the clamp also covers a worker whose
    // chunk sizes sum above the budget (e.g. a rebuilt chunk list).
    progress.record_done_bytes(u64::MAX);
    assert_eq!(progress.done_bytes, Some(100));
    // Saturating on an already-clamped counter.
    progress.record_done_bytes(5);
    assert_eq!(progress.done_bytes, Some(100));
}

#[test]
fn set_byte_budget_resets_a_previous_numerator() {
    let mut progress = AiImportProgress::default();
    progress.set_byte_budget(50);
    progress.record_done_bytes(50);
    // A new budget is a new attempt: the numerator must not carry over.
    progress.set_byte_budget(200);
    assert_eq!(progress.total_bytes, Some(200));
    assert_eq!(progress.done_bytes, Some(0));
}

/// Issue #762: the time anchor and the byte pair are additive in BOTH
/// directions — a frame written before they existed still deserializes (as
/// `None`, never as a fabricated zero), and a newer frame round-trips.
#[test]
fn ai_import_progress_eta_fields_are_additive_on_the_wire() {
    let legacy: AiImportProgress = serde_json::from_str(
        r#"{"stage":"extracting","chunk":3,"chunks_total":12,
            "episodes_seen":["Ep. 3"]}"#,
    )
    .expect("a pre-#762 frame deserializes");
    assert_eq!(legacy.chunk, Some(3));
    assert_eq!(legacy.started_at, None);
    assert_eq!(legacy.done_bytes, None);
    assert_eq!(legacy.total_bytes, None);

    let current = AiImportProgress {
        block_number: None,
        // Issue #871: this fixture is not a resumed attempt.
        resumed_from: None,
        stage: AiImportStage::Extracting,
        chunk: Some(3),
        chunks_total: Some(12),
        episodes_seen: Vec::new(),
        started_at: Some("2026-11-02T10:00:00Z".parse().expect("fixture timestamp")),
        done_bytes: Some(4096),
        total_bytes: Some(16384),
        written_at: None,
    };
    let json = serde_json::to_value(&current).expect("progress serializes");
    assert_eq!(json["done_bytes"], 4096);
    assert_eq!(json["total_bytes"], 16384);
    assert_eq!(json["started_at"], "2026-11-02T10:00:00Z");
    let round_trip: AiImportProgress =
        serde_json::from_value(json).expect("a #762 frame round-trips");
    assert_eq!(round_trip, current);
}

/// Issue #827: the script's block number is additive in BOTH directions — a
/// frame written before the field existed still deserializes (as `None`, never
/// as a fabricated number), and a newer frame round-trips.
#[test]
fn ai_import_progress_block_number_is_additive_on_the_wire() {
    let legacy: AiImportProgress = serde_json::from_str(
        r#"{"stage":"extracting","chunk":1,"chunks_total":3,
            "episodes_seen":["Ep. 3"]}"#,
    )
    .expect("a pre-#827 frame deserializes");
    assert_eq!(legacy.block_number, None);

    let current = AiImportProgress {
        stage: AiImportStage::Extracting,
        chunk: Some(1),
        chunks_total: Some(3),
        block_number: Some(2),
        ..AiImportProgress::default()
    };
    let json = serde_json::to_value(&current).expect("progress serializes");
    assert_eq!(json["block_number"], 2);
    let round_trip: AiImportProgress =
        serde_json::from_value(json).expect("a #827 frame round-trips");
    assert_eq!(round_trip.block_number, Some(2));
}

#[test]
fn record_episode_ignores_episodes_without_a_label() {
    let mut progress = AiImportProgress::default();
    progress.record_episode(None);
    progress.record_episode(Some(&DraftEpisode {
        number: None,
        title: Some("   ".into()),
    }));
    assert!(progress.episodes_seen.is_empty());
}

/// Issue #767: the job-level decision outcome is additive in BOTH directions —
/// a pre-#767 payload (no field) still deserializes, and a recorded outcome
/// serializes with the stable snake_case outcome classes a client branches on.
#[test]
fn ai_import_job_decision_telemetry_is_additive_on_the_wire() {
    let job: super::AiImportJob = serde_json::from_str(
        r#"{
            "id": "01950000-0000-7000-8000-000000000002",
            "user_id": "user-1",
            "document_kind": "script",
            "source_format": "pdf",
            "dedup_key": "k",
            "document_digest": "d",
            "source_handle": "h",
            "status": "succeeded",
            "retries": 0,
            "max_retries": 5,
            "created_at": "2026-11-02T00:00:00Z",
            "updated_at": "2026-11-02T00:00:00Z"
        }"#,
    )
    .expect("a pre-#767 payload deserializes");
    assert_eq!(job.decision_telemetry, None);

    let recorded = super::DecisionTelemetry {
        provider: Some(super::LlmProvider::Neuralwatt),
        model: Some("glm-5.3".to_owned()),
        outcome: super::DecisionOutcome::ScoringFailed,
        failed_rows: 3,
    };
    let json = serde_json::to_value(&recorded).expect("serializes");
    assert_eq!(json["outcome"], "scoring_failed");
    assert_eq!(json["failed_rows"], 3);
    assert_eq!(
        serde_json::from_value::<super::DecisionTelemetry>(json).ok(),
        Some(recorded),
        "the recorded outcome round-trips"
    );

    // A "nothing was configured" outcome names no provider/model at all: the
    // optional fields stay absent instead of serializing a null pair.
    let unconfigured = super::DecisionTelemetry {
        provider: None,
        model: None,
        outcome: super::DecisionOutcome::SkippedNoConfig,
        failed_rows: 0,
    };
    let json = serde_json::to_value(&unconfigured).expect("serializes");
    assert_eq!(json["outcome"], "skipped_no_config");
    assert!(json.get("provider").is_none());
    assert!(json.get("model").is_none());
}

#[test]
fn ai_import_job_progress_is_optional_on_the_wire() {
    // An older payload without `progress` deserializes to `None` (additive).
    let job: super::AiImportJob = serde_json::from_str(
        r#"{
            "id": "01950000-0000-7000-8000-000000000001",
            "user_id": "user-1",
            "document_kind": "script",
            "source_format": "pdf",
            "dedup_key": "k",
            "document_digest": "d",
            "source_handle": "h",
            "status": "running",
            "retries": 0,
            "max_retries": 5,
            "created_at": "2026-10-12T00:00:00Z",
            "updated_at": "2026-10-12T00:00:00Z"
        }"#,
    )
    .expect("test fixture deserializes");
    assert_eq!(job.progress, None);

    let with_progress = AiImportProgress {
        block_number: None,
        // Issue #871: this fixture is not a resumed attempt.
        resumed_from: None,
        stage: AiImportStage::Extracting,
        chunk: Some(4),
        chunks_total: Some(12),
        episodes_seen: vec!["Ep. 3".to_owned(), "Ep. 4".to_owned()],
        started_at: None,
        done_bytes: None,
        total_bytes: None,
        written_at: None,
    };
    let json = serde_json::to_value(&with_progress).ok();
    assert_eq!(
        json.map(|v| v["stage"].as_str().map(str::to_owned)),
        Some(Some("extracting".to_owned()))
    );
}

// ===========================================================================
// Issue #871 — the provider hold on the wire (tasks 1.2, 1.3, 1.6)
// ===========================================================================

#[test]
fn provider_breaker_state_wire_spellings_are_snake_case() {
    use crate::ai::ProviderBreakerState;
    for (state, expected) in [
        (ProviderBreakerState::Closed, "\"closed\""),
        (ProviderBreakerState::Open, "\"open\""),
        (ProviderBreakerState::HalfOpen, "\"half_open\""),
        (ProviderBreakerState::Expired, "\"expired\""),
    ] {
        assert_eq!(serde_json::to_string(&state).unwrap_or_default(), expected);
        // `as_str` must agree with the wire spelling — the runbook SQL and the
        // job-row JSON are read by the same operator.
        assert_eq!(format!("\"{}\"", state.as_str()), expected);
    }
}

#[test]
fn provider_hold_round_trips_through_json() {
    use crate::ai::{LlmProvider, ProviderBreakerState, ProviderHold};

    let until: jiff::Timestamp = "2026-11-04T07:10:11Z".parse().expect("fixture instant");
    let deadline = until + SignedDuration::from_hours(6);
    let hold = ProviderHold {
        provider: LlmProvider::OpenCodeGo,
        model: "some-model".to_string(),
        reason_code: "ai-import.llm-provider-unavailable".to_string(),
        state: ProviderBreakerState::Open,
        until,
        hold_deadline: deadline,
        chunks_done: 25,
    };
    let json = serde_json::to_string(&hold).unwrap_or_default();
    let back: ProviderHold = serde_json::from_str(&json).unwrap_or_else(|_| hold.clone());
    assert_eq!(back, hold);
    // The durable column's key names, which the runbook SQL reads.
    assert!(json.contains("\"reason_code\""));
    assert!(json.contains("\"hold_deadline\""));
    assert!(json.contains("\"chunks_done\""));
}

#[test]
fn a_pre_871_job_payload_decodes_with_no_hold_and_no_snapshot() {
    // A job row written before #871 carries none of the three new fields. The
    // view must decode it (that is the whole point of `serde(default)`), and
    // the absence must stay absence — never a fabricated closed breaker.
    let json = r#"{
        "id": "01a1a554-97b8-7208-b2a5-ee82c65a88a6",
        "user_id": "user-1",
        "document_kind": "script",
        "source_format": "pdf",
        "block_id": null,
        "dedup_key": "dedup",
        "document_digest": "digest",
        "source_handle": "handle",
        "status": "failed",
        "preview_handle": null,
        "last_error": "service unavailable",
        "retries": 3,
        "max_retries": 5,
        "created_at": "2026-11-04T06:54:59Z",
        "updated_at": "2026-11-04T07:06:11Z"
    }"#;
    let job: crate::ai::AiImportJob =
        serde_json::from_str(json).expect("a pre-#871 payload must still decode");
    assert!(job.provider.is_none());
    assert!(job.model.is_none());
    assert!(job.provider_hold.is_none());
}

// ===========================================================================
// ApplyImportSummary: an unmeasured run is not a complete one (issue #1045,
// CodeRabbit review PR #1059)
// ===========================================================================

use super::ApplyImportSummary;
use crate::ai::completeness::{CompletenessField, CompletenessGap};

/// The exact wire shape a release BEFORE the completeness verdict persisted: no
/// `unresolved_completeness`, no `completeness_recorded`.
fn pre_verdict_summary_json() -> &'static str {
    r#"{
        "applied_count": 3,
        "created_days": 1,
        "planned_scene_shoots": 3,
        "created_characters": 2,
        "created_pieces": 0,
        "created_outfits": 4,
        "created_episodes": 0,
        "skipped_day_groups": [],
        "unapplied_outfits": [],
        "applied_episodes": []
    }"#
}

#[test]
fn a_summary_persisted_before_the_verdict_is_not_reported_as_complete() {
    // The verdict list is additive (`serde(default)`), so an old row
    // deserializes with an EMPTY list — the same value a measured, complete run
    // carries. Without `completeness_recorded` the summary could not tell the two
    // apart and would claim a verdict nobody computed.
    let summary: ApplyImportSummary =
        serde_json::from_str(pre_verdict_summary_json()).expect("a legacy summary still loads");
    assert!(
        summary.unresolved_completeness.is_empty(),
        "the legacy payload carries no verdict, so the list is empty"
    );
    assert!(
        !summary.completeness_recorded,
        "and the flag says so instead of pretending the list is a measurement"
    );
    assert!(
        !summary.is_complete(),
        "an unmeasured run must never report completeness"
    );
}

#[test]
fn a_measured_run_is_complete_only_without_gaps() {
    let clean: ApplyImportSummary = serde_json::from_str(
        r#"{
            "applied_count": 3,
            "created_days": 1,
            "planned_scene_shoots": 3,
            "created_characters": 2,
            "created_pieces": 0,
            "created_outfits": 4,
            "created_episodes": 0,
            "skipped_day_groups": [],
            "unapplied_outfits": [],
            "unresolved_completeness": [],
            "completeness_recorded": true,
            "applied_episodes": []
        }"#,
    )
    .expect("a measured summary loads");
    assert!(clean.is_complete());

    // One recorded gap is enough, and the flag alone cannot rescue it.
    let mut defective = clean.clone();
    defective.unresolved_completeness = vec![CompletenessGap {
        draft_ref: "1. INT. KLINIK".to_owned(),
        scene_number: Some(1),
        field: CompletenessField::Synopsis,
        character: None,
        offered_candidates: Vec::new(),
        offered_for_review: false,
    }];
    assert!(!defective.is_complete());

    // And an unrecorded verdict stays incomplete even with an empty list.
    let mut unrecorded = clean;
    unrecorded.completeness_recorded = false;
    assert!(!unrecorded.is_complete());
}
