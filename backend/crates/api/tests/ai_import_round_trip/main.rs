// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The Gherkin acceptance runner for issue #1045 (stack step 3b/4b).
//!
//! `tests/features/ai_import_corpus_round_trip.feature` states the acceptance
//! contract in the issue's own words; [`harness`] implements the round trip it
//! talks about. This file only wires the two together, so a scenario can never
//! assert something the harness does not actually do.
//!
//! **Why its own test target (`harness = false`).** cucumber-rs turns a failed
//! scenario into a process exit code through `run_and_exit`, which needs its own
//! `main`. It also must not share a binary with other cases: `build_app` reads its
//! configuration from the PROCESS environment and spawns ~30 projectors, so one
//! composition per process is the only honest shape (AGENTS.md §8 groups case
//! FILES into the shared harnesses — this is a runner, not a case file).
//!
//! **Gating.** Docker and a composed backend mean this is not part of the fast
//! `cargo test -p api` job: without `BREAKDOWN_FULL_STACK_TESTS=1` the runner
//! prints why it is skipping and exits 0.

// Test code: the workspace denies `clippy::expect_used`/`panic`; assertions use
// `.expect()`/`panic!` with explicit messages so a failure names itself, and
// `stdout` carries the per-document report the issue asks for.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::unwrap_used,
    reason = "test binary: unwrap/expect/panic (and println for the failure report) are the assertion mechanism, AGENTS.md §3"
)]
// cucumber's `#[given]`/`#[when]`/`#[then]` macros require an `async fn` step
// signature; a pure assertion step has nothing to await.
#![allow(
    clippy::unused_async,
    reason = "cucumber step signatures must be async even when the step only asserts"
)]

mod harness;

use std::env;

use cucumber::{World as _, given, then, when};
use serde_json::Value;

use harness::{Harness, Mode, Outcome, RoundTrip};

const REPORT: &str = "[round-trip]";

fn full_stack_enabled() -> bool {
    env::var("BREAKDOWN_FULL_STACK_TESTS").is_ok_and(|value| value.trim() == "1")
}

#[derive(Debug, Default, cucumber::World)]
struct World {
    /// The imported document, once `Given` ran.
    trip: Option<RoundTrip>,
    /// The outcome of the FIRST apply.
    outcome: Option<Outcome>,
    /// Read-back fingerprint of the first apply, for the idempotence step.
    first: Vec<String>,
}

impl World {
    fn outcome(&self) -> &Outcome {
        self.outcome.as_ref().unwrap_or_else(|| {
            panic!("{REPORT} the scenario reached an assertion before the apply ran")
        })
    }
}

#[given(regex = r#"^a composed backend with a "([a-z_]+)" model double$"#)]
async fn a_composed_backend(world: &mut World, mode: String) {
    let mode = match mode.as_str() {
        "complete" => Mode::Complete,
        "blank_synopsis" => Mode::BlankSynopsis,
        "undressed_cast_member" => Mode::UndressedCastMember,
        "missing_day" => Mode::MissingDay,
        other => panic!("{REPORT} unknown model double {other}"),
    };
    // The import runs here, not in `When`: the preview is what the review is
    // derived from, and a scenario is one document. The composition itself is
    // process-wide (one `build_app` per process), so this only opens a fresh
    // project → season → block → episode for this scenario's document.
    let harness = Harness::shared().await;
    world.trip = Some(harness.begin(mode, &mode_label(mode)).await);
}

#[when("the document is imported, reviewed and applied")]
async fn the_document_is_applied(world: &mut World) {
    let trip = world
        .trip
        .as_ref()
        .expect("the Given step composed the stack");
    let outcome = trip.run().await;
    outcome.report("scenario");
    world.first = outcome.read_model_fingerprint();
    world.outcome = Some(outcome);
}

#[then("the completeness verdict is clean")]
async fn verdict_is_clean(world: &mut World) {
    let outcome = world.outcome();
    assert!(
        outcome.is_complete(),
        "{REPORT} job {} must be complete; gaps: {:?}",
        outcome.job_id,
        outcome.gaps()
    );
    assert!(
        outcome.gaps().is_empty(),
        "{REPORT} a clean verdict carries no gaps: {:?}",
        outcome.gaps()
    );
}

#[then("the completeness verdict is not clean")]
async fn verdict_is_not_clean(world: &mut World) {
    let outcome = world.outcome();
    assert!(
        !outcome.is_complete(),
        "{REPORT} job {} applied cleanly even though the document is defective — the \
         gate does not bite",
        outcome.job_id
    );
}

#[then("every scene carries a non-blank synopsis")]
async fn every_scene_has_a_synopsis(world: &mut World) {
    for scene in &world.outcome().scenes {
        let summary = scene
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert!(
            !summary.trim().is_empty(),
            "{REPORT} scene {:?} applied with a blank synopsis: {scene}",
            scene.get("scene_number")
        );
        assert!(
            !summary.contains("<document-context>"),
            "{REPORT} the synopsis must be scene prose, not prompt metadata: {summary}"
        );
    }
}

#[then("every scene carries its cast and one look per cast member")]
async fn every_scene_is_dressed(world: &mut World) {
    for scene in &world.outcome().scenes {
        let count = |field: &str| {
            scene
                .get(field)
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        };
        let cast = count("assigned_characters");
        let beats = count("outfit_beats");
        assert!(
            cast > 0,
            "{REPORT} scene {:?} applied cast-free: {scene}",
            scene.get("scene_number")
        );
        assert!(
            beats >= cast,
            "{REPORT} scene {:?} applied {cast} cast member(s) with {beats} look(s): {scene}",
            scene.get("scene_number")
        );
    }
}

#[then("every scene is scheduled on exactly one shooting day")]
async fn every_scene_has_one_day(world: &mut World) {
    let outcome = world.outcome();
    for scene in &outcome.scenes {
        let days = scene
            .get("shooting_day_ids")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        assert_eq!(
            days,
            1,
            "{REPORT} scene {:?} must be scheduled on exactly one day: {scene}",
            scene.get("scene_number")
        );
    }
    assert_eq!(
        outcome.shooting_days.len(),
        1,
        "{REPORT} the document states one shooting day: {:?}",
        outcome.shooting_days
    );
}

#[then("applying the same review again changes nothing")]
async fn reapply_is_idempotent(world: &mut World) {
    let trip = world
        .trip
        .as_ref()
        .expect("the Given step composed the stack");
    let again = trip.run().await;
    again.report("re-apply");
    assert_eq!(
        world.first,
        again.read_model_fingerprint(),
        "{REPORT} a second apply of the same review must not change what was written          (the summary counters legitimately go to 0: there is nothing left to create)"
    );
}

#[then(regex = r#"^the verdict names the field "([a-z_]+)" for a scene$"#)]
async fn verdict_names_field(world: &mut World, field: String) {
    let outcome = world.outcome();
    let fields = outcome.gap_fields();
    assert!(
        fields.contains(&field),
        "{REPORT} job {} must report a `{field}` gap, got {fields:?}",
        outcome.job_id
    );
    // Every gap of that field must name the scene it belongs to — a report a
    // reviewer cannot act on is the failure mode the issue is about.
    for gap in outcome
        .gaps()
        .iter()
        .filter(|gap| gap.get("field").and_then(Value::as_str) == Some(field.as_str()))
    {
        assert!(
            gap.get("scene_number")
                .is_some_and(|number| !number.is_null())
                || gap.get("draft_ref").is_some_and(|row| !row.is_null()),
            "{REPORT} a `{field}` gap must name its scene: {gap}"
        );
    }
}

#[then(regex = r#"^the verdict does not name the field "([a-z_]+)"$"#)]
async fn verdict_does_not_name_field(world: &mut World, field: String) {
    let fields = world.outcome().gap_fields();
    assert!(
        !fields.contains(&field),
        "{REPORT} a `{field}` gap must not appear here, got {fields:?}"
    );
}

#[then("the verdict names the figure the gap belongs to")]
async fn verdict_names_the_figure(world: &mut World) {
    let outcome = world.outcome();
    let named: Vec<Value> = outcome
        .gaps()
        .iter()
        .filter(|gap| gap.get("field").and_then(Value::as_str) == Some("cast_look"))
        .filter_map(|gap| gap.get("character").cloned())
        .collect();
    assert!(
        !named.is_empty(),
        "{REPORT} a `cast_look` gap must name the figure, got {:?}",
        outcome.gaps()
    );
    for character in named {
        assert!(
            character
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.trim().is_empty()),
            "{REPORT} the gap's figure must carry a name: {character}"
        );
    }
}

fn mode_label(mode: Mode) -> String {
    match mode {
        Mode::Complete => "complete",
        Mode::BlankSynopsis => "blank-synopsis",
        Mode::UndressedCastMember => "undressed-cast-member",
        Mode::MissingDay => "missing-day",
    }
    .to_owned()
}

#[tokio::main]
async fn main() {
    if !full_stack_enabled() {
        println!(
            "{REPORT} skipping the Gherkin round trip: BREAKDOWN_FULL_STACK_TESTS is not 1 \
             (needs Docker for PostgreSQL, SierraDB, Garage and Vault)"
        );
        return;
    }
    // `build_app` deliberately does NOT initialise tracing (a global subscriber
    // may be set only once per process, and the binary owns that job), so the
    // runner does it here: `RUST_LOG=infra=info` then shows the workers' own
    // report — the only way to read a counter like `created_days` against what
    // the apply actually did.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();

    // `run_and_exit` is what makes a failed scenario fail the build: cucumber-rs
    // exits with the number of failed scenarios.
    //
    // `max_concurrent_scenarios(1)` is REQUIRED, not a speed decision: every
    // scenario sets what the shared model double answers, so two concurrent
    // scenarios would answer each other's chunks. One composition, one double,
    // one scenario at a time.
    World::cucumber()
        .max_concurrent_scenarios(1)
        .run_and_exit("tests/features")
        .await;
}
