// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (neuralwatt)

//! Consolidated contract/coverage integration-test harness (issue #631).
//!
//! Groups the OpenAPI drift check, route/bundle coverage, the RFC 9457 error
//! surface and the problem-code golden file. The error-surface case file uses
//! the shared `common` module declared here.

mod common;

#[path = "bundle_coverage.rs"]
mod bundle_coverage;

#[path = "openapi_drift.rs"]
mod openapi_drift;

#[path = "problem_golden.rs"]
mod problem_golden;

#[path = "route_coverage.rs"]
mod route_coverage;

#[path = "http_error_surface.rs"]
mod http_error_surface;

// The corpus manifest reader (`ai_import_corpus_live/corpus.rs`) drives the live
// round-trip runner, which is a `harness = false` cucumber binary and therefore
// has no libtest. Its parsing is pure, so its contract is tested HERE — in the
// fast job, without a container, a corpus or a provider (issue #1047).
#[path = "ai_import_corpus_manifest.rs"]
mod ai_import_corpus_manifest;
#[path = "ai_import_projection_floor.rs"]
mod ai_import_projection_floor;

// Same reasoning, one level up (issue #1083): the round-trip harness reads back ONE
// episode and folds every `create` group of a replay onto it, so a preview whose
// headings number two episode groups applied into two and read one. Both rules are
// decidable from JSON alone, so they are tested here — in the fast job, without a
// container, a corpus or a provider.
#[path = "ai_import_applied_episodes.rs"]
mod ai_import_applied_episodes;

// And the third rule of the same read-back (CodeRabbit review, PR #1101): a shooting
// day is created per `(episode, day_ref)`, so the settle predicate may not count
// distinct day refs. JSON alone again, so it is tested in the fast job.
#[path = "ai_import_preview_days.rs"]
mod ai_import_preview_days;
