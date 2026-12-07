// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use jiff::Timestamp;

use super::{
    ExtractionGroup, cached_input_cost_nano, cap_energy_by_token, cost_breakdown,
    cost_breakdown_grouped, cost_breakdown_unpriced, decision_cost_breakdown, div_half_up_nonneg,
    energy_cost_raw_nano, token_cost_breakdown, token_cost_nano,
};
use crate::ai::ports::{LlmCallUsage, LlmProvider};
use crate::ai::views::{CostStatus, CostTotalStatus, Currency, ModelPricing, PricingSource};

fn usd_pricing() -> ModelPricing {
    ModelPricing {
        currency: Currency::Usd,
        input_nano_per_million: 1_450_000_000,  // $1.45 / 1M in
        output_nano_per_million: 4_500_000_000, // $4.50 / 1M out
        cached_input_nano_per_million: Some(362_500_000),
        energy_nano_per_kwh: Some(10_000_000_000), // $10.00 / kWh
        energy_capped_by_token: true,
        image_output_nano_per_million: None,
        image_nano_per_unit: None,
        pricing_source: PricingSource::CuratedSeed,
        price_as_of: Timestamp::from_second(1_768_478_400).expect("static valid timestamp"),
    }
}

// --- div_half_up_nonneg -----------------------------------------------------

#[test]
fn div_half_up_rounds_half_up() {
    assert_eq!(div_half_up_nonneg(1_500, 1_000), 2);
    assert_eq!(div_half_up_nonneg(1_499, 1_000), 1);
    assert_eq!(div_half_up_nonneg(500, 1_000), 1);
    assert_eq!(div_half_up_nonneg(499, 1_000), 0);
}

#[test]
fn div_half_up_exact_division_is_exact() {
    assert_eq!(div_half_up_nonneg(2_000, 1_000), 2);
    assert_eq!(div_half_up_nonneg(0, 1_000), 0);
}

// --- token_cost_nano ---------------------------------------------------------

#[test]
fn token_cost_matches_spec_examples() {
    // 10,000 in at $1.45/1M -> $0.0145 = 14_500_000 nano
    assert_eq!(token_cost_nano(10_000, 1_450_000_000), 14_500_000);
    // 2,000 out at $4.50/1M -> $0.009 = 9_000_000 nano
    assert_eq!(token_cost_nano(2_000, 4_500_000_000), 9_000_000);
    // Spec scenario total: 10_000 in + 2_000 out = 23_500_000 nano = $0.0235
    assert_eq!(
        token_cost_nano(10_000, 1_450_000_000) + token_cost_nano(2_000, 4_500_000_000),
        23_500_000
    );
}

#[test]
fn token_cost_zero_tokens_is_zero() {
    assert_eq!(token_cost_nano(0, 1_450_000_000), 0);
}

#[test]
fn token_cost_sub_nano_rounds_half_up_not_to_zero_lying() {
    // 1 token at $1.45/1M = 1450 nano exactly.
    assert_eq!(token_cost_nano(1, 1_450_000_000), 1_450);
    // $0.2925/1M (Neuralwatt flex): 1 token = 292.5 nano -> rounds to 293.
    assert_eq!(token_cost_nano(1, 292_500_000), 293);
    // Cache-read rate $0.003625/1M: 1 token = 3.625 nano -> rounds to 4.
    assert_eq!(token_cost_nano(1, 3_625_000), 4);
}

// --- cached_input_cost_nano --------------------------------------------------

#[test]
fn cached_cost_requires_a_rate() {
    assert_eq!(cached_input_cost_nano(1_000, None), None);
    assert_eq!(
        cached_input_cost_nano(1_000, Some(362_500_000)),
        Some(362_500) // 1_000 × 362_500_000 / 1e6 = 362_500 nano
    );
}

// --- energy_cost_raw_nano ----------------------------------------------------

#[test]
fn energy_cost_matches_spec_scenario() {
    // 18,000 mJ at $10.00/kWh -> $0.00005 = 50_000 nano.
    assert_eq!(energy_cost_raw_nano(18_000, 10_000_000_000), 50_000);
}

#[test]
fn energy_cost_zero_millijoules_is_zero() {
    assert_eq!(energy_cost_raw_nano(0, 10_000_000_000), 0);
}

#[test]
fn energy_cost_one_kwh_exactly_is_the_rate() {
    assert_eq!(
        energy_cost_raw_nano(3_600_000_000, 10_000_000_000),
        10_000_000_000
    );
}

#[test]
fn energy_cost_rounds_half_up() {
    // 1 mJ at $10/kWh = 10_000_000_000 / 3.6e9 = 2.777… nano -> 3.
    assert_eq!(energy_cost_raw_nano(1, 10_000_000_000), 3);
}

// --- cap_energy_by_token -----------------------------------------------------

#[test]
fn cap_only_engages_when_raw_exceeds_token_total() {
    assert_eq!(cap_energy_by_token(50_000, 23_500_000), (50_000, false));
    assert_eq!(
        cap_energy_by_token(23_500_001, 23_500_000),
        (23_500_000, true)
    );
    // Exact equality is not a cap.
    assert_eq!(
        cap_energy_by_token(23_500_000, 23_500_000),
        (23_500_000, false)
    );
}

// --- token_cost_breakdown ----------------------------------------------------

#[test]
fn breakdown_splits_uncached_and_cached_input() {
    let p = usd_pricing();
    let b = token_cost_breakdown(10_000, 2_000, 4_000, &p);
    assert_eq!(b.tokens_in, 10_000);
    assert_eq!(b.cached_tokens_in, 4_000);
    // 6_000 uncached at $1.45/1M = 8_700_000 nano; 4_000 cached at
    // $0.3625/1M = 1_450_000 nano; 2_000 out at $4.50/1M = 9_000_000 nano.
    assert_eq!(b.total_nano, 8_700_000 + 1_450_000 + 9_000_000);
    assert_eq!(b.cached_input_rate_nano_per_million, Some(362_500_000));
}

#[test]
fn breakdown_bills_cached_tokens_at_input_rate_without_cached_rate() {
    let mut p = usd_pricing();
    p.cached_input_nano_per_million = None;
    let b = token_cost_breakdown(10_000, 0, 4_000, &p);
    // All 10_000 at the plain input rate.
    assert_eq!(
        b.total_nano,
        token_cost_nano(10_000, p.input_nano_per_million)
    );
    assert_eq!(b.cached_input_rate_nano_per_million, None);
}

#[test]
fn breakdown_saturates_cached_tokens_to_tokens_in() {
    let p = usd_pricing();
    // Cached saturates to all tokens_in; billed at the cached rate.
    let b = token_cost_breakdown(1_000, 0, 5_000, &p);
    assert_eq!(b.cached_tokens_in, 1_000);
    assert_eq!(
        b.total_nano,
        token_cost_nano(1_000, p.cached_input_nano_per_million.expect("seed rate"))
    );
}

// --- cost_breakdown ----------------------------------------------------------

#[test]
fn cost_breakdown_without_pricing_is_unknown_never_zero() {
    let c = cost_breakdown(&one_call(8_000, 1_500, 0, 0), None, None);
    assert_eq!(c.status, CostStatus::Unknown);
    assert!(c.token_cost.is_none());
    assert!(c.energy_cost.is_none());
    assert!(c.currency.is_none());
    assert!(c.price_as_of.is_none());
}

#[test]
fn cost_breakdown_neuralwatt_dual_tracking() {
    let p = usd_pricing();
    let c = cost_breakdown(&one_call(10_000, 2_000, 0, 18_000), Some(&p), None);
    assert_eq!(c.status, CostStatus::Known);
    assert_eq!(c.currency, Some(Currency::Usd));
    let t = c.token_cost.expect("token cost present");
    assert_eq!(t.total_nano, 23_500_000);
    let e = c.energy_cost.expect("energy cost present");
    assert_eq!(e.raw_energy_nano, 50_000);
    assert_eq!(e.effective_capped_nano, 50_000);
    assert!(!e.capped_by_token_cost);
}

#[test]
fn cost_breakdown_caps_energy_by_token_cost() {
    let mut p = usd_pricing();
    // $1,000,000 / kWh makes 18_000 mJ cost 5_000_000_000 nano — far above
    // the 23_500_000 nano token total.
    // $100,000 / kWh: 18_000 mJ -> 5e8 nano, far above the 23.5M token total.
    p.energy_nano_per_kwh = Some(100_000_000_000_000);
    let c = cost_breakdown(&one_call(10_000, 2_000, 0, 18_000), Some(&p), None);
    let e = c.energy_cost.expect("energy cost present");
    // 18_000 mJ × 1e14 / 3.6e9 = 500_000_000 nano — far above the token total.
    assert_eq!(e.raw_energy_nano, 500_000_000);
    assert_eq!(e.effective_capped_nano, 23_500_000);
    assert!(e.capped_by_token_cost);
}

#[test]
fn energy_cap_is_applied_per_request_not_to_the_job_aggregate() {
    // Issue #794: the provider caps each request on its own. Two extraction
    // chunks with identical energy but wildly different token counts — the cap
    // binds on the second chunk only, so the job figure is 50_000 + 1_450.
    // Capping the sums instead would report 100_000 and claim nothing was
    // capped: min(Σ raw, Σ token) = min(100_000, 14_501_450).
    let p = usd_pricing();
    let calls = [usage(10_000, 0, 0, 18_000), usage(1, 0, 0, 18_000)];
    let c = cost_breakdown(&calls, Some(&p), None);

    let token = c.token_cost.expect("extraction token cost");
    assert_eq!(token.tokens_in, 10_001);
    // The token figure stays the aggregate one, priced once over the sum.
    assert_eq!(
        token.total_nano,
        token_cost_nano(10_001, p.input_nano_per_million)
    );

    let e = c.energy_cost.expect("extraction energy cost");
    // Both requests report 18_000 mJ at $10/kWh = 50_000 nano each.
    assert_eq!(e.raw_energy_nano, 100_000);
    assert_eq!(e.effective_capped_nano, 50_000 + 1_450);
    assert!(e.capped_by_token_cost, "the second request was capped");
    assert!(
        e.effective_capped_nano < e.raw_energy_nano,
        "the cap reduced the figure"
    );
    assert_eq!(e.energy_millijoules, 36_000);
}

#[test]
fn decision_energy_cap_is_applied_per_request_too() {
    // The same rule for the Decision-Model component (issues #768 and #794):
    // chunk scoring and the Pass-2 continuity pass are separate requests.
    let decision = decision_pricing();
    let calls = [usage(3_000, 0, 0, 10_000), usage(1, 0, 0, 10_000)];
    let component = decision_cost_breakdown(
        LlmProvider::OpenCodeGo,
        "clef-flash",
        &calls,
        Some(&decision),
    );
    assert_eq!(component.tokens_in, 3_001);
    assert_eq!(
        component.token_cost_nano,
        Some(token_cost_nano(3_001, decision.input_nano_per_million))
    );
    // 10_000 mJ at $2/kWh = 5_556 nano per request; the 1-token request is
    // capped to its own 293-nano token cost (11_112 nano aggregate would not be).
    assert_eq!(component.energy_cost_nano, Some(5_556 + 293));
    assert_eq!(component.energy_millijoules, 20_000);
    assert_eq!(component.energy_rate_nano_per_kwh, Some(2_000_000_000));
}

#[test]
fn cost_breakdown_omits_energy_without_telemetry() {
    let p = usd_pricing();
    let c = cost_breakdown(&one_call(1_000, 1_000, 0, 0), Some(&p), None);
    assert!(c.energy_cost.is_none());
    assert_eq!(c.status, CostStatus::Known);
}

#[test]
fn cost_breakdown_omits_energy_without_rate() {
    let mut p = usd_pricing();
    p.energy_nano_per_kwh = None;
    let c = cost_breakdown(&one_call(1_000, 1_000, 0, 5_000), Some(&p), None);
    assert!(c.energy_cost.is_none());
}

#[test]
fn cost_breakdown_is_immutable_snapshot_of_rates() {
    let p = usd_pricing();
    let c1 = cost_breakdown(&one_call(1_000, 1_000, 0, 0), Some(&p), None);
    let mut later = p.clone();
    later.input_nano_per_million = 99_000_000_000;
    let c2 = cost_breakdown(&one_call(1_000, 1_000, 0, 0), Some(&later), None);
    assert_ne!(c1, c2, "snapshot must reflect the rates at completion time");
    assert_eq!(c1.price_as_of, Some(p.price_as_of));
}

// --- decision component (issue #768) -----------------------------------------

/// The Decision Model of these tests: a *different* rate card on a different
/// provider, the whole point of #768.
fn decision_pricing() -> ModelPricing {
    ModelPricing {
        currency: Currency::Usd,
        input_nano_per_million: 292_500_000,    // $0.2925 / 1M in
        output_nano_per_million: 1_170_000_000, // $1.17 / 1M out
        cached_input_nano_per_million: None,
        energy_nano_per_kwh: Some(2_000_000_000), // $2.00 / kWh
        energy_capped_by_token: true,
        image_output_nano_per_million: None,
        image_nano_per_unit: None,
        pricing_source: PricingSource::ProviderLive,
        price_as_of: Timestamp::from_second(1_768_564_800).expect("static valid timestamp"),
    }
}

fn usage(tokens_in: u64, tokens_out: u64, cached: u64, energy: u64) -> LlmCallUsage {
    LlmCallUsage {
        tokens_in,
        tokens_out,
        cached_tokens_in: cached,
        energy_millijoules: energy,
    }
}

/// A one-request ledger: pricing takes the **per-call** usages (issue #794), so
/// even a single call goes through the slice the worker really accumulates.
fn one_call(tokens_in: u64, tokens_out: u64, cached: u64, energy: u64) -> Vec<LlmCallUsage> {
    vec![usage(tokens_in, tokens_out, cached, energy)]
}

#[test]
fn decision_component_is_priced_with_its_own_rate_card() {
    let extraction = usd_pricing();
    let decision = decision_pricing();
    let decision_calls = &one_call(3_000, 500, 0, 0);
    let component = decision_cost_breakdown(
        LlmProvider::OpenCodeGo,
        "clef-flash",
        decision_calls,
        Some(&decision),
    );

    assert_eq!(component.status, CostStatus::Known);
    assert_eq!(component.model, "clef-flash");
    assert_eq!(component.provider, LlmProvider::OpenCodeGo);
    assert_eq!(component.tokens_in, 3_000);
    assert_eq!(component.tokens_out, 500);
    assert_eq!(component.input_rate_nano_per_million, Some(292_500_000));
    // 3_000 × 0.2925/1M = 877_500 nano; 500 × 1.17/1M = 585_000 nano.
    assert_eq!(component.token_cost_nano, Some(877_500 + 585_000));
    assert_eq!(component.currency, Some(Currency::Usd));
    assert_eq!(component.pricing_source, Some(PricingSource::ProviderLive));
    assert_eq!(component.price_as_of, Some(decision.price_as_of));
    assert_eq!(component.energy_cost_nano, None, "no energy telemetry");

    // The extraction component holds ONLY the extraction usage, priced at the
    // extraction rates.
    let snapshot = cost_breakdown(
        &one_call(10_000, 2_000, 0, 0),
        Some(&extraction),
        Some(&component),
    );
    let token = snapshot.token_cost.expect("extraction token cost");
    assert_eq!(token.tokens_in, 10_000);
    assert_eq!(token.tokens_out, 2_000);
    assert_eq!(token.input_rate_nano_per_million, 1_450_000_000);
    assert_eq!(token.total_nano, 23_500_000);
    assert_eq!(snapshot.status, CostStatus::Known);

    let total = snapshot.total;
    assert_eq!(total.status, CostTotalStatus::Known);
    assert_eq!(total.currency, Some(Currency::Usd));
    assert_eq!(total.total_nano, Some(23_500_000 + 1_462_500));
}

#[test]
fn decision_tokens_are_not_counted_in_the_extraction_component() {
    // Regression guard (issue #768): the folded accumulator used to put the
    // decision tokens into `token_cost`. A job whose extraction used 1_000 in /
    // 200 out and whose Decision Model used 9_000 in / 800 out therefore
    // reported 10_000 / 1_000 at the extraction rates.
    let extraction = usd_pricing();
    let decision_calls = &one_call(9_000, 800, 0, 0);
    let component = decision_cost_breakdown(
        LlmProvider::Neuralwatt,
        "clef-flash",
        decision_calls,
        Some(&decision_pricing()),
    );
    let snapshot = cost_breakdown(
        &one_call(1_000, 200, 0, 0),
        Some(&extraction),
        Some(&component),
    );
    let token = snapshot.token_cost.expect("extraction token cost");
    assert_eq!(token.tokens_in, 1_000);
    assert_eq!(token.tokens_out, 200);
    assert_eq!(
        token.total_nano,
        token_cost_nano(1_000, extraction.input_nano_per_million)
            + token_cost_nano(200, extraction.output_nano_per_million)
    );
    let decision = snapshot.decision.expect("decision component present");
    assert_eq!(decision.tokens_in, 9_000);
    assert_eq!(decision.tokens_out, 800);
}

#[test]
fn decision_component_without_pricing_is_an_honest_unknown() {
    let component = decision_cost_breakdown(
        LlmProvider::Ollama,
        "unpriced-local",
        &one_call(3_000, 500, 0, 12_000),
        None,
    );
    assert_eq!(component.status, CostStatus::Unknown);
    assert_eq!(component.tokens_in, 3_000);
    assert_eq!(component.tokens_out, 500);
    assert_eq!(component.energy_millijoules, 12_000);
    assert_eq!(component.currency, None);
    assert_eq!(component.price_as_of, None);
    assert_eq!(component.pricing_source, None);
    assert_eq!(component.input_rate_nano_per_million, None);
    assert_eq!(component.output_rate_nano_per_million, None);
    assert_eq!(component.energy_rate_nano_per_kwh, None);
    assert_eq!(component.token_cost_nano, None, "never a fabricated 0");
    assert_eq!(component.energy_cost_nano, None);
}

#[test]
fn unknown_decision_pricing_makes_the_total_incomplete_not_a_wrong_sum() {
    let extraction = usd_pricing();
    let component = decision_cost_breakdown(
        LlmProvider::Ollama,
        "unpriced",
        &one_call(3_000, 500, 0, 0),
        None,
    );
    let snapshot = cost_breakdown(
        &one_call(10_000, 2_000, 0, 0),
        Some(&extraction),
        Some(&component),
    );

    // The extraction component is untouched and still priced.
    assert_eq!(snapshot.status, CostStatus::Known);
    assert_eq!(
        snapshot.token_cost.as_ref().map(|t| t.total_nano),
        Some(23_500_000)
    );
    // The total refuses to present a partial sum as the figure the user pays.
    assert_eq!(snapshot.total.status, CostTotalStatus::Incomplete);
    assert_eq!(snapshot.total.total_nano, None);
    assert_eq!(snapshot.total.currency, Some(Currency::Usd));
}

#[test]
fn components_in_different_currencies_are_never_summed() {
    let extraction = usd_pricing();
    let mut euro = decision_pricing();
    euro.currency = Currency::Eur;
    let component = decision_cost_breakdown(
        LlmProvider::OpenCodeGo,
        "clef-flash",
        &one_call(3_000, 500, 0, 0),
        Some(&euro),
    );
    let snapshot = cost_breakdown(
        &one_call(10_000, 2_000, 0, 0),
        Some(&extraction),
        Some(&component),
    );

    assert_eq!(snapshot.total.status, CostTotalStatus::MixedCurrency);
    assert_eq!(snapshot.total.total_nano, None);
    assert_eq!(snapshot.total.currency, None);
    // Both components keep their own currency and figures.
    assert_eq!(snapshot.currency, Some(Currency::Usd));
    let decision = snapshot.decision.expect("decision component");
    assert_eq!(decision.currency, Some(Currency::Eur));
    assert_eq!(decision.token_cost_nano, Some(1_462_500));
}

#[test]
fn decision_energy_is_capped_by_the_decision_token_cost() {
    let mut decision = decision_pricing();
    // $1,000,000 / kWh: 18_000 mJ -> 5e9 nano, far above the 1_462_500 nano
    // token total of this component.
    decision.energy_nano_per_kwh = Some(1_000_000_000_000_000);
    let component = decision_cost_breakdown(
        LlmProvider::OpenCodeGo,
        "clef-flash",
        &one_call(3_000, 500, 0, 18_000),
        Some(&decision),
    );
    assert_eq!(component.token_cost_nano, Some(1_462_500));
    assert_eq!(component.energy_cost_nano, Some(1_462_500));
    assert_eq!(
        component.energy_rate_nano_per_kwh,
        Some(1_000_000_000_000_000)
    );
}

#[test]
fn total_without_any_component_is_unknown() {
    let snapshot = cost_breakdown(&one_call(8_000, 1_500, 0, 0), None, None);
    assert_eq!(snapshot.status, CostStatus::Unknown);
    assert_eq!(snapshot.decision, None);
    assert_eq!(snapshot.total.status, CostTotalStatus::Unknown);
    assert_eq!(snapshot.total.total_nano, None);
}

#[test]
fn decision_only_component_never_claims_a_known_total() {
    // A job whose extraction row vanished from the read model but whose
    // decision row is intact: the extraction calls demonstrably ran (the
    // Decision Model scored their output) but cannot be priced, so the total is
    // `incomplete` — the priced decision figure alone is NOT "the total"
    // (issue #768 review).
    let component = decision_cost_breakdown(
        LlmProvider::OpenCodeGo,
        "clef-flash",
        &one_call(3_000, 500, 0, 0),
        Some(&decision_pricing()),
    );
    let snapshot = cost_breakdown(&one_call(1_000, 100, 0, 0), None, Some(&component));
    assert_eq!(snapshot.status, CostStatus::Unknown);
    assert_eq!(
        snapshot.decision.as_ref().map(|d| d.status),
        Some(CostStatus::Known)
    );
    // The priced component stays visible with its own figure...
    assert_eq!(
        snapshot
            .decision
            .as_ref()
            .and_then(|decision| decision.token_cost_nano),
        Some(1_462_500)
    );
    // ...but it is not presented as the total.
    assert_eq!(snapshot.total.status, CostTotalStatus::Incomplete);
    assert_eq!(snapshot.total.total_nano, None);
    assert_eq!(snapshot.total.currency, Some(Currency::Usd));
}

#[test]
fn unpriced_extraction_without_a_decision_component_stays_unknown() {
    // The Ollama scenario: nothing priced at all, so the total is `unknown`
    // (never a fabricated `incomplete` with a number, never `0`).
    let snapshot = cost_breakdown_unpriced(None);
    assert_eq!(snapshot.status, CostStatus::Unknown);
    assert_eq!(snapshot.decision, None);
    assert_eq!(snapshot.total.status, CostTotalStatus::Unknown);
    assert_eq!(snapshot.total.total_nano, None);
}

#[test]
fn not_applicable_snapshot_carries_no_components() {
    let snapshot = crate::ai::views::CostBreakdown::not_applicable();
    assert_eq!(snapshot.decision, None);
    assert_eq!(snapshot.total.status, CostTotalStatus::Unknown);
    assert_eq!(snapshot.total.total_nano, None);
}

#[test]
fn llm_call_usage_split_stays_element_wise_saturating() {
    // The split (issue #768) keeps ONE accumulator per component, so the
    // element-wise saturating accumulation is unchanged — asserted here so a
    // future "smart" merge cannot silently lose a component.
    let mut extraction = usage(1_000, 100, 10, 5_000);
    let mut decision = usage(3_000, 500, 0, 1_000);
    extraction.accumulate(usage(1_000, 0, 0, 0));
    decision.accumulate(usage(0, 500, 0, 0));
    assert_eq!(extraction, usage(2_000, 100, 10, 5_000));
    assert_eq!(decision, usage(3_000, 1_000, 0, 1_000));
    // Saturating, not wrapping.
    let mut maxed = LlmCallUsage {
        tokens_in: u64::MAX,
        tokens_out: 0,
        cached_tokens_in: 0,
        energy_millijoules: 0,
    };
    maxed.accumulate(usage(1, 0, 0, 0));
    assert_eq!(maxed.tokens_in, u64::MAX);
}

// ---------------------------------------------------------------------------
// Per-(provider, model) grouping (issue #970, CodeRabbit review PR #967)
// ---------------------------------------------------------------------------

/// One group is EXACTLY [`cost_breakdown`] — every single-pair job keeps its
/// byte-identical snapshot, rates included.
#[test]
fn a_single_pricing_group_is_priced_exactly_like_one_rate_card() {
    let pricing = usd_pricing();
    let calls = one_call(10_000, 2_000, 0, 18_000);
    let grouped = cost_breakdown_grouped(
        &[ExtractionGroup {
            pricing: Some(&pricing),
            calls: &calls,
        }],
        None,
    );
    assert_eq!(grouped, cost_breakdown(&calls, Some(&pricing), None));
}

/// Several groups: each is priced with its OWN rate card, the energy cap stays
/// inside the group, and the summed figure is the component total.
#[test]
fn several_pricing_groups_are_priced_separately_and_summed() {
    let cheap = usd_pricing(); // 1_000_000_000 nano / 1M input, $10/kWh
    let mut expensive = usd_pricing();
    expensive.input_nano_per_million = 10_000_000_000;

    let prior = one_call(100, 0, 0, 0);
    let fresh = one_call(50, 0, 0, 0);
    let grouped = cost_breakdown_grouped(
        &[
            ExtractionGroup {
                pricing: Some(&cheap),
                calls: &prior,
            },
            ExtractionGroup {
                pricing: Some(&expensive),
                calls: &fresh,
            },
        ],
        None,
    );

    // The cheap card bills 1_450 nano/token (100 → 145_000), the expensive one
    // 10_000 nano/token (50 → 500_000). Pricing everything with the CURRENT card
    // — the defect this guards — would report 150 × 10_000 = 1_500_000 nano.
    assert_eq!(grouped.status, CostStatus::Known);
    assert_eq!(grouped.currency, Some(Currency::Usd));
    assert_eq!(grouped.total.status, CostTotalStatus::Known);
    assert_eq!(grouped.total.total_nano, Some(145_000 + 500_000));
    // The rates of two cards have no single value, so the detail blocks are
    // withheld instead of naming one of them.
    assert_eq!(grouped.token_cost, None);
    assert_eq!(grouped.energy_cost, None);
    assert_eq!(grouped.price_as_of, None);
    assert_eq!(grouped.pricing_source, None);
}

/// One unpriced group makes the component's figure unknown — never a partial
/// sum presented as its cost.
#[test]
fn an_unpriced_group_makes_the_grouped_component_unknown() {
    let pricing = usd_pricing();
    let calls = one_call(100, 0, 0, 0);
    let grouped = cost_breakdown_grouped(
        &[
            ExtractionGroup {
                pricing: Some(&pricing),
                calls: &calls,
            },
            ExtractionGroup {
                pricing: None,
                calls: &calls,
            },
        ],
        None,
    );
    assert_eq!(grouped.status, CostStatus::Unknown);
    assert_eq!(grouped.total.total_nano, None);
}

/// Different currencies cannot be summed (design D2), so the component is
/// reported unpriced rather than converting.
#[test]
fn groups_in_different_currencies_have_no_figure() {
    let usd = usd_pricing();
    let mut eur = usd_pricing();
    eur.currency = Currency::Eur;
    let calls = one_call(100, 0, 0, 0);
    let grouped = cost_breakdown_grouped(
        &[
            ExtractionGroup {
                pricing: Some(&usd),
                calls: &calls,
            },
            ExtractionGroup {
                pricing: Some(&eur),
                calls: &calls,
            },
        ],
        None,
    );
    assert_eq!(grouped.status, CostStatus::Unknown);
    assert_eq!(grouped.total.total_nano, None);
}
