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

use harness::{Binding, FIXTURE_SCENES, Harness, Mode, Outcome, RoundTrip, UNDRESSED};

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

/// The scene number a completeness gap names.
///
/// A gap without one cannot be checked against the read-back at all, so the
/// fields this file cross-checks require it (CodeRabbit review, PR #1067).
fn gap_scene(gap: &Value) -> u32 {
    gap.get("scene_number")
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
        .unwrap_or_else(|| panic!("{REPORT} a completeness gap must name its scene number: {gap}"))
}

/// The read-back row of the scene the document numbered `number`.
fn scene_of(outcome: &Outcome, number: u32) -> &Value {
    outcome
        .scenes
        .iter()
        .find(|scene| scene.get("scene_number").and_then(Value::as_u64) == Some(u64::from(number)))
        .unwrap_or_else(|| {
            panic!(
                "{REPORT} the read-back carries no scene {number}: {:?}",
                outcome.scenes
            )
        })
}

/// The id of the season's character `name`.
///
/// The public scene row carries cast IDS, while the verdict names a figure by its
/// NAME — so a cross-check has to resolve one to the other through the season's
/// public character list (CodeRabbit review, PR #1067).
fn character_id(outcome: &Outcome, name: &str) -> String {
    outcome
        .characters
        .iter()
        .find(|character| character.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|character| character.get("id").and_then(Value::as_str))
        .map_or_else(
            || {
                panic!(
                    "{REPORT} the season has no character {name:?}: {:?}",
                    outcome.characters
                )
            },
            str::to_owned,
        )
}

/// The ids in a JSON array field, sorted, for order-insensitive comparison.
fn sorted_ids(value: &Value, field: &str) -> Vec<String> {
    let mut ids: Vec<String> = value
        .get(field)
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map_or_else(|| item.to_string(), str::to_owned)
                })
                .collect()
        });
    ids.sort_unstable();
    ids
}

/// The character ids the scene's outfit beats cover.
fn beat_characters(scene: &Value) -> Vec<String> {
    scene
        .get("outfit_beats")
        .and_then(Value::as_array)
        .map_or_default(|beats| {
            beats
                .iter()
                .filter_map(|beat| beat.get("character_id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
}

#[given(regex = r#"^a composed backend with a "([a-z_]+)" model double$"#)]
async fn a_composed_backend(world: &mut World, mode: String) {
    let mode = match mode.as_str() {
        "complete" => Mode::Complete,
        "blank_synopsis" => Mode::BlankSynopsis,
        "undressed_cast_member" => Mode::UndressedCastMember,
        "missing_day" => Mode::MissingDay,
        // Two numbered headings (issue #1083): the rows apply into two episodes, so
        // the read-back has to be their union.
        "two_episodes" => Mode::TwoEpisodes,
        other => panic!("{REPORT} unknown model double {other}"),
    };
    // The import runs here, not in `When`: the preview is what the review is
    // derived from, and a scenario is one document. The composition itself is
    // process-wide (one `build_app` per process), so this only opens a fresh
    // project → season → block → episode for this scenario's document.
    let harness = Harness::shared(Binding::Double).await;
    world.trip = Some(harness.begin(Some(mode), &mode_label(mode)).await);
}

#[when("the document is imported, reviewed and applied")]
async fn the_document_is_applied(world: &mut World) {
    let trip = world
        .trip
        .as_ref()
        .expect("the Given step composed the stack");
    let outcome = trip.run().await;
    outcome.report("scenario");
    // A timed-out read-back is NOT a settled one: the assertions below compare
    // rows, and a snapshot that never settled would compare whatever the last
    // attempt happened to see (CodeRabbit review, PR #1067).
    assert!(
        outcome.settled,
        "{REPORT} job {} never reached a stable read-back; the rows the assertions read are \
         whatever the last poll produced: {}",
        outcome.job_id,
        serde_json::to_string(&outcome.scenes).unwrap_or_default()
    );
    world.first = outcome.read_model_fingerprint();
    world.outcome = Some(outcome);
}

/// The composed stack's Vault accepts a token renewal (issue #637, #1047).
///
/// `build_app` spawns the renewal loop and it renews once immediately, so a
/// non-renewable fixture token fails on every boot — logged as an ERROR saying
/// "Vault access will lapse", which a dev root token could never do. Asserting it here
/// is also the first real coverage of the #637 path: the infra tests drive Vault
/// through an HTTP stub, so nothing ever renewed against a real server.
#[then("the vault accepts a token renewal")]
async fn the_vault_renews_its_token(_world: &mut World) {
    let client = infra::vault::VaultClient::from_env()
        .expect("the composed stack publishes VAULT_ADDR and VAULT_APP_TOKEN_FILE");
    client.renew_token().await.expect(
        "the fixture must hand the client a RENEWABLE token; a root token answers 400 on \
         auth/token/renew-self",
    );
}

/// The review acknowledged the fixture's blocking ambiguity exactly once, and did
/// NOT acknowledge the non-blocking `dropped_row` one.
///
/// This is the invariant the first live corpus run exposed: the harness derived its
/// acknowledgement list from a `blocking: bool` the wire type does not have, so any
/// preview carrying a real uncertainty produced an EMPTY list and the apply
/// answered `409 ai-import.apply-blocked`. Blocking is `kind` alone
/// (`field_ambiguity`), which the double now states on every mode (issue #1047).
#[then("the review acknowledged exactly the blocking ambiguity")]
async fn the_review_acknowledged_the_blocking_ambiguity(world: &mut World) {
    let trip = world
        .trip
        .as_ref()
        .expect("the Given step composed the stack");
    let acknowledged: Vec<Value> = trip
        .apply_body
        .get("uncertainty_acknowledgements")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let blocking_field = harness::FIXTURE_BLOCKING_UNCERTAINTY_FIELD;
    let non_blocking_field = harness::FIXTURE_NON_BLOCKING_UNCERTAINTY_FIELD;
    // One pair per scene, in scene order, each exactly once (#821: the pair is the
    // whole payload, so a repeated pair is a no-op and must never be sent).
    let indices: Vec<i64> = acknowledged
        .iter()
        .filter(|entry| entry.get("field").and_then(Value::as_str) == Some(blocking_field))
        .filter_map(|entry| entry.get("scene_index").and_then(Value::as_i64))
        .collect();
    assert_eq!(
        indices,
        vec![0, 1, 2],
        "{REPORT} the review must acknowledge the blocking ({blocking_field}) pair of EVERY \
         scene exactly once; it sent {acknowledged:?}"
    );
    assert_eq!(
        indices.len(),
        acknowledged.len(),
        "{REPORT} a `dropped_row` uncertainty ({non_blocking_field}) does NOT gate the apply and \
         must not be acknowledged; the review sent {acknowledged:?}"
    );
}

/// Nothing was dead-lettered (issues #1047, #1074).
///
/// The child projections (`projection_scene_shoot`, `projection_scene_shooting_day`)
/// reference rows that OTHER projectors write. Before issue #1074 those references were
/// foreign keys, so the handlers legitimately retried on 23503 while the parent caught
/// up — and past the processor's retry budget that violation was classified PERMANENT
/// and the event was dead-lettered, i.e. silently dropped with only an error line as
/// evidence. The constraints are gone (ADR-042), so that path cannot happen any more:
/// a dead letter here now means a genuinely unprocessable event. The fixture suite is
/// small enough that it should never produce one, so it asserts the table is empty; the
/// corpus sweep repeats the check at broadcast scale.
#[then("no projection was dead-lettered")]
async fn no_projection_was_dead_lettered(_world: &mut World) {
    let dead_letters = harness::dead_letters(harness::Binding::Double).await;
    assert!(
        dead_letters.is_empty(),
        "{REPORT} the suite dead-lettered projector event(s) — those rows were DROPPED, not \
         projected: {dead_letters:#?}"
    );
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
    let outcome = world.outcome();
    for (number, marker, _) in FIXTURE_SCENES {
        let scene = scene_of(outcome, *number);
        let summary = scene
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert!(
            !summary.trim().is_empty(),
            "{REPORT} scene {number} applied with a blank synopsis: {scene}"
        );
        // The scene's OWN prose. A row that received a sibling's non-blank
        // synopsis would satisfy a blank check and the apply verdict — only the
        // read side can see the substitution (CodeRabbit review, PR #1067).
        assert!(
            summary.contains(marker),
            "{REPORT} scene {number} must carry its own prose ({marker:?}), got {summary:?}"
        );
        for (other, other_marker, _) in FIXTURE_SCENES {
            if other == number {
                continue;
            }
            assert!(
                !summary.contains(other_marker),
                "{REPORT} scene {number} carries scene {other}'s prose: {summary:?}"
            );
        }
        assert!(
            !summary.contains("<document-context>"),
            "{REPORT} the synopsis must be scene prose, not prompt metadata: {summary}"
        );
    }
}

#[then("every scene carries its cast and one look per cast member")]
async fn every_scene_is_dressed(world: &mut World) {
    let outcome = world.outcome();
    for (number, _, cast) in FIXTURE_SCENES {
        let scene = scene_of(outcome, *number);
        let mut expected: Vec<String> = cast
            .iter()
            .map(|name| character_id(outcome, name))
            .collect();
        expected.sort_unstable();
        assert_eq!(
            sorted_ids(scene, "assigned_characters"),
            expected,
            "{REPORT} scene {number} must carry the document's cast {cast:?}: {scene}"
        );
        // Coverage is per CHARACTER, not a count: two beats for one figure and
        // none for the other satisfies `beats >= cast` (CodeRabbit review,
        // PR #1067).
        let dressed = beat_characters(scene);
        for (name, id) in cast
            .iter()
            .zip(cast.iter().map(|name| character_id(outcome, name)))
        {
            assert!(
                dressed.contains(&id),
                "{REPORT} scene {number}: {name} is cast but carries no look: {scene}"
            );
        }
        for beat in &dressed {
            assert!(
                sorted_ids(scene, "assigned_characters").contains(beat),
                "{REPORT} scene {number} dresses a figure it never cast: {scene}"
            );
        }
        let beats = scene
            .get("outfit_beats")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        assert!(
            beats >= cast.len(),
            "{REPORT} scene {number} applied {} cast member(s) with {beats} look(s): {scene}",
            cast.len()
        );
    }
}

#[then("every scene is scheduled on exactly one shooting day")]
async fn every_scene_has_one_day(world: &mut World) {
    let outcome = world.outcome();
    assert_eq!(
        outcome.shooting_days.len(),
        1,
        "{REPORT} the document states one shooting day: {:?}",
        outcome.shooting_days
    );
    let day_id = outcome.shooting_days[0]
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            panic!(
                "{REPORT} the shooting day carries an id: {:?}",
                outcome.shooting_days
            )
        })
        .to_owned();
    for scene in &outcome.scenes {
        // The IDENTITY of the day, not its count: one link to the wrong day
        // passes a length check, and the episode would list one day either way
        // (CodeRabbit review, PR #1067).
        assert_eq!(
            sorted_ids(scene, "shooting_day_ids"),
            vec![day_id.clone()],
            "{REPORT} scene {:?} must be scheduled on the episode's day {day_id}: {scene}",
            scene.get("scene_number")
        );
    }
}

#[then("the apply reports exactly one created day")]
async fn apply_reports_one_created_day(world: &mut World) {
    let outcome = world.outcome();
    // Issue #1061: `created_days` is a fact about the run, so it must agree with
    // the read model. The counter used to increment for every row that took the
    // create branch, which reported `created_days: 2` (or 3, timing-dependent)
    // next to exactly ONE day in `GET /episodes/{id}/shooting-days`.
    assert_eq!(
        outcome.shooting_days.len(),
        1,
        "{REPORT} the document states one shooting day: {:?}",
        outcome.shooting_days
    );
    assert_eq!(
        outcome.created_days(),
        1,
        "{REPORT} one applied day group is one created day, however many concurrent rows \
         reached the create branch: {}",
        outcome.summary
    );
}

#[then("the read-back is the union of both applied episodes")]
async fn read_back_covers_both_episodes(world: &mut World) {
    let outcome = world.outcome();
    assert!(
        outcome.settled,
        "{REPORT} the union read-back never settled — the rows below are whatever the last poll \
         produced"
    );
    let ids = outcome.episode_ids();
    assert_eq!(
        ids.len(),
        2,
        "{REPORT} the preview numbers two headings, so the apply writes into two episodes; it \
         reports {ids:?} (summary: {})",
        outcome.summary
    );
    assert_ne!(
        ids[0], ids[1],
        "{REPORT} the two groups must produce two DISTINCT episodes, not one twice: {ids:?}"
    );
    assert_eq!(
        outcome
            .episodes
            .iter()
            .filter_map(|episode| episode.number)
            .collect::<Vec<i64>>(),
        vec![
            harness::FIXTURE_SECOND_EPISODE_NUMBER,
            harness::FIXTURE_THIRD_EPISODE_NUMBER
        ],
        "{REPORT} the applied episodes must be the ones the headings numbered, in number order"
    );
    // The union, in document order: `read_back` already asserted the declared label
    // sequence over it, and the count is the document's own.
    assert_eq!(
        outcome.scenes.len(),
        FIXTURE_SCENES.len(),
        "{REPORT} the read-back must carry the rows of BOTH episodes; it carries {} for a \
         {}-scene document: {:?}",
        outcome.scenes.len(),
        FIXTURE_SCENES.len(),
        outcome
            .scenes
            .iter()
            .map(|scene| scene.get("scene_number").cloned().unwrap_or(Value::Null))
            .collect::<Vec<_>>()
    );
    // And each of them really owns part of that union — a read-back that counted the
    // second episode's rows while reading only the first would pass the count above.
    for id in &ids {
        let owned = outcome
            .scenes
            .iter()
            .filter(|scene| scene.get("episode_id").and_then(Value::as_str) == Some(id.as_str()))
            .count();
        assert!(
            owned > 0,
            "{REPORT} episode {id} contributed no scene row to the union — the read-back did not \
             look at it: {:?}",
            outcome
                .scenes
                .iter()
                .map(|scene| scene.get("episode_id").cloned().unwrap_or(Value::Null))
                .collect::<Vec<_>>()
        );
    }
    // Days are episode-scoped (the same `Tag 1` group is one day PER episode), so the
    // union carries one per episode — the second group's day is the row a
    // single-episode read never saw.
    assert_eq!(
        outcome.shooting_days.len(),
        2,
        "{REPORT} each applied episode must contribute its own shooting day: {:?}",
        outcome.shooting_days
    );
    for id in &ids {
        assert!(
            outcome
                .shooting_days
                .iter()
                .any(|day| { day.get("episode_id").and_then(Value::as_str) == Some(id.as_str()) }),
            "{REPORT} the union carries no shooting day of episode {id}: {:?}",
            outcome.shooting_days
        );
    }
}

#[then("applying the same review again changes nothing")]
async fn reapply_is_idempotent(world: &mut World) {
    let trip = world
        .trip
        .as_ref()
        .expect("the Given step composed the stack");
    let again = trip.run().await;
    again.report("re-apply");
    // The replay comparison is only meaningful on a settled read: the first
    // apply's rows already satisfy any shape predicate, so an unsettled snapshot
    // could be that first apply (CodeRabbit review, PR #1067).
    assert!(
        again.settled,
        "{REPORT} the replay's read-back never settled; comparing it would compare whatever the \
         last poll saw"
    );
    // And the premise of "the rows must be unchanged" is a WRITE-side fact: a
    // replay that appended no event cannot change the read model, so the
    // comparison does not depend on any projector having caught up. Without this,
    // a replay whose projections were still in flight would be compared against
    // the first apply's rows and pass.
    assert!(
        again.wrote_nothing(),
        "{REPORT} the replay appended something ({}); its projections may still be in flight, \
         so the fingerprint comparison below cannot prove idempotence",
        serde_json::to_string(&again.summary).unwrap_or_default()
    );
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
    // And the PUBLIC rows must show the same defect: a report that says a scene
    // has no day while the scene carries one is exactly as wrong as a silent gap
    // (CodeRabbit review, PR #1067).
    match field.as_str() {
        "shooting_day" => {
            assert!(
                outcome.shooting_days.is_empty(),
                "{REPORT} the verdict reports a `shooting_day` gap, but the episode carries \
                 days: {:?}",
                outcome.shooting_days
            );
            // Resolve EACH gap to its own scene: a gap naming a scene that does
            // not exist would otherwise pass a list-wide check (CodeRabbit
            // review, PR #1067).
            for gap in outcome
                .gaps()
                .iter()
                .filter(|gap| gap.get("field").and_then(Value::as_str) == Some("shooting_day"))
            {
                let number = gap_scene(gap);
                let scene = scene_of(outcome, number);
                assert!(
                    sorted_ids(scene, "shooting_day_ids").is_empty(),
                    "{REPORT} the verdict reports a `shooting_day` gap for scene {number}, but \
                     that scene is scheduled: {scene}"
                );
            }
            for scene in &outcome.scenes {
                assert!(
                    sorted_ids(scene, "shooting_day_ids").is_empty(),
                    "{REPORT} the verdict reports a `shooting_day` gap, but scene {:?} is \
                     scheduled: {scene}",
                    scene.get("scene_number")
                );
            }
        }
        "synopsis" => {
            for gap in outcome
                .gaps()
                .iter()
                .filter(|gap| gap.get("field").and_then(Value::as_str) == Some("synopsis"))
            {
                let number = gap_scene(gap);
                let scene = scene_of(outcome, number);
                let summary = scene
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                assert!(
                    summary.trim().is_empty(),
                    "{REPORT} the verdict reports a `synopsis` gap for scene {number}, but the \
                     public scene carries: {summary:?}"
                );
            }
        }
        _ => {}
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
    // EVERY look gap, with its figure — a `filter_map` that skips a gap without a
    // named character is what let a report lose the very information a reviewer
    // needs (CodeRabbit review, PR #1067).
    let reported: Vec<(Option<u32>, String)> = outcome
        .gaps()
        .iter()
        .filter(|gap| gap.get("field").and_then(Value::as_str) == Some("cast_look"))
        .map(|gap| {
            let character = gap.get("character").unwrap_or_else(|| {
                panic!("{REPORT} a `cast_look` gap must name its figure: {gap}")
            });
            let name = character
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| {
                    panic!("{REPORT} the gap's figure must carry a name: {character}")
                });
            let number = gap
                .get("scene_number")
                .and_then(Value::as_u64)
                .and_then(|number| u32::try_from(number).ok());
            (number, name.to_owned())
        })
        .collect();
    let expected: Vec<(Option<u32>, String)> = UNDRESSED
        .iter()
        .map(|(number, name)| (Some(*number), (*name).to_owned()))
        .collect();
    assert_eq!(
        reported, expected,
        "{REPORT} the verdict must name exactly the figures the double left undressed"
    );
    // The public rows must corroborate the absence: a gap for a figure whose
    // scene DOES carry a beat is a false report, and the mirror image of the
    // silent gap this issue is about (CodeRabbit review, PR #1067).
    for (number, name) in &reported {
        let scene = scene_of(outcome, number.unwrap_or_default());
        let id = character_id(outcome, name);
        assert!(
            !beat_characters(scene).contains(&id),
            "{REPORT} scene {number:?} reports a `cast_look` gap for {name}, but its beats carry \
             that figure: {scene}"
        );
    }
}

fn mode_label(mode: Mode) -> String {
    match mode {
        Mode::Complete => "complete",
        Mode::BlankSynopsis => "blank-synopsis",
        Mode::UndressedCastMember => "undressed-cast-member",
        Mode::MissingDay => "missing-day",
        Mode::TwoEpisodes => "two-episodes",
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
        // cucumber 0.23 counts an UNDEFINED step as skipped, and `run_and_exit`
        // does not fail on skipped steps by default. Without this a step whose
        // text drifted from its binding would silently stop running — the replay
        // assertion is the one that would disappear (CodeRabbit review, PR #1067).
        .fail_on_skipped()
        .run_and_exit("tests/features")
        .await;
}
