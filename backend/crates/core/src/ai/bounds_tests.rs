// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use super::{
    AiImportBounds, HOSTED_INNER_RETRIES, MAX_ATTEMPT_BACKOFF_SECS, MAX_IN_ATTEMPT_HINT_SECS,
    OLLAMA_INNER_RETRIES, bounded_u32, bounded_u64,
};

// ---------------------------------------------------------------------------
// Helper: a stand-in environment.
//
// `std::env::set_var`/`remove_var` are `unsafe` in edition 2024 because a
// concurrent `env::var` reader can observe a torn environment, and Cargo runs
// the tests of one binary in **parallel threads** (nothing in the workspace
// passes `--test-threads=1`). A module-local mutex cannot fix that either: it
// would also have to wrap every `from_env`/`bounded_*` call in every other test
// module of this binary, i.e. every library reader. So these tests do not touch
// the process environment at all — they inject the lookup that
// `AiImportBounds::from_lookup` and the `bounded_*` helpers take.
//
// Side benefit: the results no longer depend on the developer's ambient
// `AI_IMPORT_*` variables, and nothing has to be restored on panic.
// ---------------------------------------------------------------------------

/// A lookup answering exactly one key.
fn env_with(key: &'static str, value: &str) -> impl Fn(&str) -> Option<String> {
    let value = value.to_owned();
    move |name| (name == key).then(|| value.clone())
}

/// The "no variable is set anywhere" environment.
fn env_unset() -> impl Fn(&str) -> Option<String> {
    |_| None
}

// ===========================================================================
// P3.1 — AiImportBounds::validate / bounded_u32 / bounded_u64
// ===========================================================================

// --- validate: zero-field guards (kills || → && mutations) ----------------

#[test]
fn validate_rejects_zero_max_chunks() {
    let b = AiImportBounds {
        max_chunks_per_script: 0,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_err());
}

#[test]
fn validate_rejects_zero_max_tokens() {
    let b = AiImportBounds {
        max_tokens_per_req: 0,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_err());
}

#[test]
fn validate_rejects_zero_global_concurrency() {
    let b = AiImportBounds {
        max_concurrent_jobs_global: 0,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_err());
}

#[test]
fn validate_rejects_zero_user_concurrency() {
    let b = AiImportBounds {
        max_concurrent_jobs_per_user: 0,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_err());
}

/// Two fields zero at once — the &&-mutated version would short-circuit.
#[test]
fn validate_rejects_two_zero_fields_simultaneously() {
    let b = AiImportBounds {
        max_chunks_per_script: 0,
        max_tokens_per_req: 0,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_err());
}

// --- validate: per-user vs global (kills > → >=) --------------------------

#[test]
fn validate_accepts_per_user_equal_to_global() {
    let b = AiImportBounds {
        max_concurrent_jobs_global: 4,
        max_concurrent_jobs_per_user: 4,
        ..AiImportBounds::default()
    };
    // equal is fine; only strictly greater is forbidden
    assert!(b.validate().is_ok());
}

#[test]
fn validate_rejects_per_user_exceeding_global() {
    let b = AiImportBounds {
        max_concurrent_jobs_global: 2,
        max_concurrent_jobs_per_user: 3,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_err());
}

#[test]
fn validate_accepts_per_user_below_global() {
    let b = AiImportBounds {
        max_concurrent_jobs_global: 10,
        max_concurrent_jobs_per_user: 1,
        ..AiImportBounds::default()
    };
    assert!(b.validate().is_ok());
}

// --- validate: all-valid path ---------------------------------------------

#[test]
fn validate_ok_for_defaults() {
    assert!(AiImportBounds::default().validate().is_ok());
}

// --- bounded_u32: boundary values (kills >= / <= / && mutations) -----------

#[test]
fn bounded_u32_returns_default_when_var_unset() {
    let result = bounded_u32(&env_unset(), "AI_IMPORT_TEST_UNSET_U32", 42, 1, 100);
    assert_eq!(result, 42);
}

#[test]
fn bounded_u32_returns_default_for_unparseable_value() {
    let env = env_with("AI_IMPORT_TEST_UNPARSE_U32", "not-a-number");
    let result = bounded_u32(&env, "AI_IMPORT_TEST_UNPARSE_U32", 42, 1, 100);
    assert_eq!(result, 42);
}

#[test]
fn bounded_u32_returns_default_for_zero_when_min_is_one() {
    let env = env_with("AI_IMPORT_TEST_ZERO_U32", "0");
    let result = bounded_u32(&env, "AI_IMPORT_TEST_ZERO_U32", 42, 1, 100);
    assert_eq!(result, 42);
}

#[test]
fn bounded_u32_returns_value_at_min_boundary() {
    let env = env_with("AI_IMPORT_TEST_MIN_U32", "1");
    let result = bounded_u32(&env, "AI_IMPORT_TEST_MIN_U32", 42, 1, 100);
    assert_eq!(result, 1);
}

#[test]
fn bounded_u32_returns_value_at_max_boundary() {
    let env = env_with("AI_IMPORT_TEST_MAX_U32", "100");
    let result = bounded_u32(&env, "AI_IMPORT_TEST_MAX_U32", 42, 1, 100);
    assert_eq!(result, 100);
}

#[test]
fn bounded_u32_returns_default_above_max() {
    let env = env_with("AI_IMPORT_TEST_ABOVEMAX_U32", "101");
    let result = bounded_u32(&env, "AI_IMPORT_TEST_ABOVEMAX_U32", 42, 1, 100);
    assert_eq!(result, 42);
}

#[test]
fn bounded_u32_returns_default_below_min() {
    let env = env_with("AI_IMPORT_TEST_BELOWMIN_U32", "0");
    // min=5, value=0 → rejected
    let result = bounded_u32(&env, "AI_IMPORT_TEST_BELOWMIN_U32", 42, 5, 100);
    assert_eq!(result, 42);
}

#[test]
fn bounded_u32_allows_zero_when_min_is_zero() {
    let env = env_with("AI_IMPORT_TEST_ALLOWZERO_U32", "0");
    let result = bounded_u32(&env, "AI_IMPORT_TEST_ALLOWZERO_U32", 42, 0, 100);
    assert_eq!(result, 0);
}

// --- bounded_u64: boundary values (kills >= / <= / && mutations) -----------

#[test]
fn bounded_u64_returns_default_when_var_unset() {
    let result = bounded_u64(&env_unset(), "AI_IMPORT_TEST_UNSET_U64", 99, 1, 1000);
    assert_eq!(result, 99);
}

#[test]
fn bounded_u64_returns_default_for_unparseable_value() {
    let env = env_with("AI_IMPORT_TEST_UNPARSE_U64", "nope");
    let result = bounded_u64(&env, "AI_IMPORT_TEST_UNPARSE_U64", 99, 1, 1000);
    assert_eq!(result, 99);
}

#[test]
fn bounded_u64_returns_value_at_min_boundary() {
    let env = env_with("AI_IMPORT_TEST_MIN_U64", "1");
    let result = bounded_u64(&env, "AI_IMPORT_TEST_MIN_U64", 99, 1, 1000);
    assert_eq!(result, 1);
}

#[test]
fn bounded_u64_returns_value_at_max_boundary() {
    let env = env_with("AI_IMPORT_TEST_MAX_U64", "1000");
    let result = bounded_u64(&env, "AI_IMPORT_TEST_MAX_U64", 99, 1, 1000);
    assert_eq!(result, 1000);
}

#[test]
fn bounded_u64_returns_default_above_max() {
    let env = env_with("AI_IMPORT_TEST_ABOVEMAX_U64", "1001");
    let result = bounded_u64(&env, "AI_IMPORT_TEST_ABOVEMAX_U64", 99, 1, 1000);
    assert_eq!(result, 99);
}

#[test]
fn bounded_u64_returns_default_below_min() {
    let env = env_with("AI_IMPORT_TEST_BELOWMIN_U64", "0");
    let result = bounded_u64(&env, "AI_IMPORT_TEST_BELOWMIN_U64", 99, 5, 1000);
    assert_eq!(result, 99);
}

#[test]
fn bounded_u64_allows_zero_when_min_is_zero() {
    let env = env_with("AI_IMPORT_TEST_ALLOWZERO_U64", "0");
    let result = bounded_u64(&env, "AI_IMPORT_TEST_ALLOWZERO_U64", 99, 0, 1000);
    assert_eq!(result, 0);
}

// --- from_env: env-driven overrides (kills from_env → Default::default()) -

#[test]
fn from_env_clamps_user_concurrency_to_global() {
    // The invariant must hold for an *arbitrary* environment, not just the
    // developer's: hand it a configuration where per-user exceeds global by a
    // factor of ten and assert the clamp, instead of reading the ambient env.
    let env = |name: &str| match name {
        "AI_IMPORT_MAX_CONCURRENT_JOBS_PER_USER" => Some("100".to_owned()),
        "AI_IMPORT_MAX_CONCURRENT_JOBS_GLOBAL" => Some("10".to_owned()),
        _ => None,
    };
    let b = AiImportBounds::from_lookup(&env);
    assert_eq!(b.max_concurrent_jobs_global, 10);
    assert_eq!(
        b.max_concurrent_jobs_per_user, 10,
        "clamped to the global cap"
    );
    assert!(
        b.max_concurrent_jobs_per_user <= b.max_concurrent_jobs_global,
        "per-user ({}) should be <= global ({})",
        b.max_concurrent_jobs_per_user,
        b.max_concurrent_jobs_global
    );
}

#[test]
fn from_env_reads_all_fields() {
    // An empty environment yields exactly the defaults (no env var mutation —
    // safe for parallel runs, and independent of the ambient environment).
    let b = AiImportBounds::from_lookup(&env_unset());
    assert!(b.max_chunks_per_script > 0);
    assert!(b.max_tokens_per_req > 0);
    assert!(b.max_concurrent_jobs_global > 0);
    assert!(b.max_concurrent_jobs_per_user > 0);
    assert!(b.max_document_bytes > 0);
    assert!(b.request_timeout_secs > 0);
    assert!(b.max_concurrent_jobs_per_user <= b.max_concurrent_jobs_global);
}

// --- worst_case_tokens: multiplication ------------------------------------

#[test]
fn worst_case_tokens_multiplies_chunks_times_tokens() {
    let b = AiImportBounds {
        max_chunks_per_script: 10,
        max_tokens_per_req: 500,
        ..AiImportBounds::default()
    };
    assert_eq!(b.worst_case_tokens(), 5_000);
}

#[test]
fn worst_case_tokens_one_chunk() {
    let b = AiImportBounds {
        max_chunks_per_script: 1,
        max_tokens_per_req: 8192,
        ..AiImportBounds::default()
    };
    assert_eq!(b.worst_case_tokens(), 8_192);
}

// ===========================================================================
// Issue #871 — the breaker / in-attempt retry bounds (tasks 1.1, 1.6)
// ===========================================================================

#[test]
fn defaults_split_the_two_retry_layers() {
    let b = AiImportBounds::default();
    // The job budget keeps its documented value; the in-attempt budget is the
    // new, much smaller knob (D-C1: 1 + 2 = 3 attempts per chunk).
    assert_eq!(b.max_retries, 5);
    assert_eq!(b.max_attempt_retries, 2);
    assert_eq!(b.breaker_failure_threshold, 3);
    assert!(b.breaker_enabled);
    assert_eq!(b.max_provider_hold_secs, 6 * 60 * 60);
}

#[test]
fn default_threshold_is_reachable_within_one_chunk() {
    // The compile-time assert ties the DEFAULTS; this is its runtime twin, so a
    // future edit that only touches one constant fails a test as well as the
    // build.
    let b = AiImportBounds::default();
    assert!(b.breaker_failure_threshold <= b.max_attempt_retries + 1);
    assert!(!b.breaker_threshold_exceeds_attempt_budget());
}

#[test]
fn threshold_above_the_attempt_budget_is_reported_not_rejected() {
    let b = AiImportBounds {
        breaker_failure_threshold: 10,
        max_attempt_retries: 2,
        ..AiImportBounds::default()
    };
    // A legitimate operator choice: the counter is per pair across all jobs,
    // chunks and replicas, so the breaker still opens — just more slowly.
    assert!(b.breaker_threshold_exceeds_attempt_budget());
    assert!(b.validate().is_ok());
}

#[test]
fn a_disabled_breaker_never_reports_a_threshold_problem() {
    let b = AiImportBounds {
        breaker_enabled: false,
        breaker_failure_threshold: 10,
        ..AiImportBounds::default()
    };
    assert!(!b.breaker_threshold_exceeds_attempt_budget());
}

#[test]
fn max_u32_values_do_not_overflow_the_attempt_budget_comparison() {
    let b = AiImportBounds {
        max_attempt_retries: u32::MAX,
        breaker_failure_threshold: u32::MAX,
        ..AiImportBounds::default()
    };
    assert!(!b.breaker_threshold_exceeds_attempt_budget());
}

#[test]
fn attempt_retries_env_override_is_bounded() {
    let env = env_with("AI_IMPORT_MAX_ATTEMPT_RETRIES", "7");
    assert_eq!(AiImportBounds::from_lookup(&env).max_attempt_retries, 7);
    // Out of range (0..=10) falls back to the default rather than clamping.
    let env = env_with("AI_IMPORT_MAX_ATTEMPT_RETRIES", "11");
    assert_eq!(AiImportBounds::from_lookup(&env).max_attempt_retries, 2);
    let env = env_with("AI_IMPORT_MAX_ATTEMPT_RETRIES", "not-a-number");
    assert_eq!(AiImportBounds::from_lookup(&env).max_attempt_retries, 2);
}

#[test]
fn breaker_threshold_env_override_is_bounded() {
    let env = env_with("AI_IMPORT_BREAKER_FAILURE_THRESHOLD", "1");
    assert_eq!(
        AiImportBounds::from_lookup(&env).breaker_failure_threshold,
        1
    );
    // Zero is not a valid threshold (1..=10): a breaker that opens on no
    // failure would hold every job forever.
    let env = env_with("AI_IMPORT_BREAKER_FAILURE_THRESHOLD", "0");
    assert_eq!(
        AiImportBounds::from_lookup(&env).breaker_failure_threshold,
        3
    );
}

#[test]
fn breaker_switch_accepts_the_documented_spellings() {
    for value in ["true", "1", "yes", "TRUE"] {
        let env = env_with("AI_IMPORT_BREAKER_ENABLED", value);
        assert!(AiImportBounds::from_lookup(&env).breaker_enabled, "{value}");
    }
    for value in ["false", "0", "no", "False"] {
        let env = env_with("AI_IMPORT_BREAKER_ENABLED", value);
        assert!(
            !AiImportBounds::from_lookup(&env).breaker_enabled,
            "{value}"
        );
    }
    // An unrecognized value keeps the default instead of guessing.
    let env = env_with("AI_IMPORT_BREAKER_ENABLED", "maybe");
    assert!(AiImportBounds::from_lookup(&env).breaker_enabled);
}

#[test]
fn provider_hold_window_env_override_is_bounded() {
    let env = env_with("AI_IMPORT_MAX_PROVIDER_HOLD_SECS", "120");
    assert_eq!(
        AiImportBounds::from_lookup(&env).max_provider_hold_secs,
        120
    );
    // Below the 60s floor falls back to the 6h default.
    let env = env_with("AI_IMPORT_MAX_PROVIDER_HOLD_SECS", "5");
    assert_eq!(
        AiImportBounds::from_lookup(&env).max_provider_hold_secs,
        6 * 60 * 60
    );
}

// ===========================================================================
// Issue #871, workstream C — the permit bound across BOTH retry layers
// ===========================================================================

#[test]
fn the_default_attempt_window_is_22_minutes_hosted() {
    // (1 + 2) × (1 + 2) × 120 s + 2 × max(30 s, 120 s) = 1320 s
    let b = AiImportBounds::default();
    assert_eq!(b.attempt_worst_case_secs(HOSTED_INNER_RETRIES), 22 * 60);
}

#[test]
fn the_default_attempt_window_is_28_minutes_for_ollama() {
    // (1 + 2) × (1 + 3) × 120 s + 2 × max(30 s, 120 s) = 1680 s
    let b = AiImportBounds::default();
    assert_eq!(b.attempt_worst_case_secs(OLLAMA_INNER_RETRIES), 28 * 60);
}

#[test]
fn the_default_vision_attempt_window_counts_one_fallback_per_outer_attempt() {
    // CodeRabbit PR #967 + follow-up: the hosted vision path can send ONE
    // request beyond the truncation-retry count per OUTER attempt (the
    // `response_format` fallback does not consume a truncation retry, and the
    // flag resets per client invocation — a retryable error after a fallback
    // leads to another fallback on the next outer call). So the vision window
    // is (1 + max_attempt_retries) × (inner_retries + 2) × timeout + backoff:
    // hosted = 3 × 4 × 120 s + 2 × 120 s = 1680 s = 28 min.
    let b = AiImportBounds::default();
    assert_eq!(
        b.vision_attempt_worst_case_secs(HOSTED_INNER_RETRIES),
        28 * 60
    );
    // The fallback term scales with the OUTER layer, never a single flat
    // request: one outer attempt costs (inner + 2) request timeouts.
    let b1 = AiImportBounds {
        max_attempt_retries: 1,
        ..AiImportBounds::default()
    };
    let per_outer = b1.request_timeout_secs * (u64::from(HOSTED_INNER_RETRIES) + 2);
    assert_eq!(
        b1.vision_attempt_worst_case_secs(HOSTED_INNER_RETRIES),
        2 * per_outer + MAX_IN_ATTEMPT_HINT_SECS
    );
    // The Ollama vision path has no format fallback: its permit-hold window
    // stays at the shared bound (28 min), not the vision bound.
    assert_eq!(b.attempt_worst_case_secs(OLLAMA_INNER_RETRIES), 28 * 60);
}

#[test]
fn the_hint_clamp_is_the_larger_backoff_term() {
    // Issue #926: the backoff term is a ceiling over BOTH the computed cap and
    // the server-hint clamp, because `retry_bounded` sleeps the larger of the
    // two. Pinned so the arithmetic above cannot silently keep the pre-#926
    // 19/25 min while the loop already honours a longer hint.
    assert_eq!(MAX_IN_ATTEMPT_HINT_SECS, 120);
    // `bounds.rs` carries the compile-time ordering assertions
    // (`ATTEMPT_BACKOFF_CEILING_SECS >= both`), so a retune cannot leave the
    // documented window describing a different number.
    let b = AiImportBounds::default();
    let timeout_term = (u64::from(b.max_attempt_retries) + 1)
        * (u64::from(HOSTED_INNER_RETRIES) + 1)
        * b.request_timeout_secs;
    assert_eq!(
        b.attempt_worst_case_secs(HOSTED_INNER_RETRIES),
        timeout_term + u64::from(b.max_attempt_retries) * MAX_IN_ATTEMPT_HINT_SECS
    );
}

#[test]
fn the_bound_multiplies_the_layers_rather_than_adding_them() {
    // The defect D-C2 documents: one knob allowed 5 × 5 = 25 paid calls for ONE
    // chunk. The split knob plus this formula is what makes the window checkable.
    let b = AiImportBounds::default();
    let hosted = b.attempt_worst_case_secs(HOSTED_INNER_RETRIES);
    let outer_only = (u64::from(b.max_attempt_retries) + 1) * b.request_timeout_secs
        + u64::from(b.max_attempt_retries) * MAX_IN_ATTEMPT_HINT_SECS;
    assert!(
        hosted > outer_only,
        "the client-internal retries must be part of the window: {hosted}s vs {outer_only}s"
    );
    // And the pre-#871 configuration, for the record: the OUTER layer alone was
    // 6 × 120 s + 5 × 30 s = 14.5 min because both layers shared `max_retries`.
    let legacy_outer = 6 * b.request_timeout_secs + 5 * MAX_ATTEMPT_BACKOFF_SECS;
    assert_eq!(legacy_outer, 870);
}

#[test]
fn a_single_attempt_has_a_floor_of_one_request() {
    // Zero retries at both layers is still one request (plus no backoff), so the
    // formula can never claim a zero window.
    let b = AiImportBounds {
        max_attempt_retries: 0,
        ..AiImportBounds::default()
    };
    assert_eq!(b.attempt_worst_case_secs(0), b.request_timeout_secs);
}

#[test]
fn the_inner_retry_counts_are_the_ones_the_clients_use() {
    // Pinned deliberately: these two numbers are multiplied into the permit
    // bound, and `infra`'s clients read them from here rather than declaring
    // their own — a silent change would invalidate the arithmetic above.
    assert_eq!(HOSTED_INNER_RETRIES, 2);
    assert_eq!(OLLAMA_INNER_RETRIES, 3);
    assert_eq!(MAX_ATTEMPT_BACKOFF_SECS, 30);
}
