// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

mod apply_heartbeat;
mod apply_worker;
mod decision;
mod job_ops;
mod merge_job;
mod provider_gate;
mod retry;
mod schedule_worker;
mod script_worker;
mod usage;

pub use super::provider_health::{BREAKER_OPEN_REASON, breaker_open_error, is_breaker_open};
pub use apply_worker::{
    ApplyScriptRequest, ApplyWorker, ScriptApplyResult, UuidVersion, validate_chunk_count,
};
/// Display identity of one episode an apply may land rows in (issue #763).
///
/// Resolved where a projection read is legitimate — the API edge — and carried
/// into the apply so the write path never queries one (CQRS boundary). The
/// worker only ever *labels* with it.
///
/// Since issue #899 the type lives in `core` next to the **persisted** apply
/// request ([`breakdown_core::ai::ApplyRunRequest`]): the durable run carries it
/// across a request boundary, so it has to be a serializable domain type rather
/// than an infra-local one. Re-exported here so the worker's own signature
/// keeps reading in its historical vocabulary.
pub use breakdown_core::ai::AppliedEpisodeIdentity;
pub use decision::{DecisionPass, DecisionResolution, ScheduleVision};
pub use merge_job::MergeWorker;
pub use schedule_worker::ScheduleImportWorker;
pub use script_worker::ScriptImportWorker;

#[cfg(test)]
pub(super) use apply_heartbeat::ApplyRunGuard;
#[cfg(test)]
pub(super) use apply_heartbeat::ApplyRunHeartbeat;
#[cfg(test)]
pub(super) use apply_heartbeat::apply_heartbeat_interval;
#[cfg(test)]
pub(crate) use apply_worker::APPLY_ROW_CONCURRENCY;
pub(crate) use decision::{schedule_extraction_pair, streams_page_images};
pub(crate) use job_ops::fail_payload_load;
pub(crate) use job_ops::publish_progress;
#[cfg(test)]
pub(super) use job_ops::resolved_reasoning_effort;
pub(super) use provider_gate::ProviderGate;
#[cfg(test)]
pub(super) use script_worker::fold::fold_chunk_rows;
#[cfg(test)]
pub(super) use script_worker::fold::restates_chunk_heading;
#[cfg(test)]
pub(super) use script_worker::fold::retained_scene_number;
#[cfg(test)]
pub(super) use script_worker::fold::retry_row_for;
#[cfg(test)]
pub(super) use script_worker::fold::summary_signals;
pub(super) use usage::hold_job;

#[cfg(test)]
use retry::{
    CallFailure, MAX_HOLD_SUMMARY_CHARS, claim_lost_error, ensure_claim_holds, hold_evidence,
    retry_bounded, retry_chat,
};

#[cfg(test)]
#[path = "../worker_interleaving_tests.rs"]
mod worker_interleaving_tests;

#[cfg(test)]
#[path = "../worker_mutation_tests.rs"]
mod worker_mutation_tests;

#[cfg(test)]
#[path = "../provider_gate_tests.rs"]
mod provider_gate_tests;
