// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The billed-usage ledger of [`DomainError`] (issue #970) is stored as a
//! `Box<[LlmCallUsage]>` (issue #1003), not as an `Arc<Vec<_>>`:
//! `crates/core` owns its errors uniquely, so the per-request ledger sits
//! behind a single fat pointer and a single allocation — no atomic refcount,
//! no `Arc` → `Vec` header → buffer double indirection.
//!
//! These tests pin the *observable* contract (`with_billed_usage` /
//! `billed_usage`) across that representation change, plus the enum size: the
//! value travels in every `Result` of the write path, so a silently widening
//! variant taxes every error.

use breakdown_core::ai::LlmCallUsage;
use breakdown_core::error::DomainError;

fn usage(tokens_in: u64, tokens_out: u64) -> LlmCallUsage {
    LlmCallUsage {
        tokens_in,
        tokens_out,
        ..LlmCallUsage::default()
    }
}

#[test]
fn the_per_request_ledger_round_trips_on_every_carrying_variant() {
    let calls = vec![usage(10, 4), usage(20, 8)];

    for error in [
        DomainError::validation("decode failed after billed answers")
            .with_billed_usage(calls.clone()),
        DomainError::service_unavailable("provider failed after billed answers")
            .with_billed_usage(calls.clone()),
        DomainError::llm_provider_quota_exhausted("quota gone after billed answers")
            .with_billed_usage(calls.clone()),
    ] {
        assert_eq!(
            error.billed_usage(),
            Some(calls.as_slice()),
            "the ledger must survive the Box<[LlmCallUsage]> representation: {error}"
        );
    }
}

#[test]
fn an_error_that_cannot_carry_usage_reports_none() {
    let error = DomainError::conflict("lost claim").with_billed_usage(vec![usage(1, 2)]);
    assert_eq!(
        error.billed_usage(),
        None,
        "with_billed_usage is a no-op on variants without a ledger"
    );
}

#[test]
fn domain_error_stays_small() {
    // Recorded deliberately (issue #1003): `Box<[_]>` is a fat pointer where the
    // former `Arc<Vec<_>>` was thin, so the largest variant grew from 56 to 64
    // bytes on a 64-bit target. That is the accepted price for dropping the
    // atomic refcount and the extra allocation from a uniquely owned error.
    // Re-check this bound (and the comment) before adding another inline field
    // to `ServiceUnavailable`-sized variants.
    let size = std::mem::size_of::<DomainError>();
    assert!(
        size <= 64,
        "DomainError grew to {size} bytes; every \
         `Result<_, DomainError>` in the write path pays for it"
    );
}
