// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The Gherkin acceptance runner for the REAL Golden Corpus (issue #1047
//! criterion 10, the live half of the #1045 harness).
//!
//! `tests/features_corpus_live/ai_import_corpus_live.feature` states the contract;
//! [`harness`] implements the round trip it talks about. This file wires the two
//! together and adds the one thing a real document cannot be asked for: its own
//! declared scene count and label sequence, read from
//! `backend/config/ai_eval_corpus.tsv` — the same manifest the extraction sweep
//! (`infra/tests/ai_document_eval_corpus.rs`) reads, so the two contracts cannot
//! drift apart.
//!
//! **Why a separate test target from `ai_import_round_trip`.** `build_app` reads
//! its configuration from the PROCESS environment and spawns ~30 projectors, so
//! one composition per process is the only honest shape — and the two runs bind
//! DIFFERENT models: the fixture suite must never leave the machine (a local
//! double), this one must reach the operator's provider. A single binary that
//! switched at runtime would have to start or skip the double depending on a
//! variable, and a stray `AI_IMPORT_TEST_PROVIDER_BASE_URL` in the operator's
//! shell would then turn a paid sweep into a green test of the double.
//!
//! **Gating.** Without `BREAKDOWN_FULL_STACK_TESTS=1` (Docker) AND
//! `AI_EVAL_CORPUS_DIR` (the confidential PDFs, never committed) AND the three
//! `AI_LLM_*` variables, the runner prints which one is missing and exits 0. It
//! never silently asserts nothing: every missing input is named.
//!
//! **Cost.** One extraction pass per document — the model is called once per
//! chunk. The second apply of the same review is free: it replays the request the
//! durable run slot already holds, so idempotence costs no provider call. For a
//! cheap local run set `AI_EVAL_CORPUS_LIMIT=1`.

// Test code: the workspace denies `clippy::expect_used`/`panic`; a cucumber step
// has no place to return an error to, so panics ARE the assertion mechanism, and
// `stdout` carries the per-document report the issue asks for.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::unwrap_used,
    reason = "test binary: unwrap/expect/panic (and println for the per-document report) are the assertion mechanism, AGENTS.md §3"
)]
// cucumber's `#[given]`/`#[when]`/`#[then]` macros require an `async fn` step
// signature; a pure assertion step has nothing to await.
#![allow(
    clippy::unused_async,
    reason = "cucumber step signatures must be async even when the step only asserts"
)]

// The round trip itself is the SAME code the fixture suite drives — one harness,
// two documents sources — so this runner cannot assert something the other one
// silently stopped doing.
#[path = "../ai_import_round_trip/harness.rs"]
mod harness;

use std::env;
use std::path::PathBuf;

use breakdown_core::character::CharacterCategory;
use cucumber::{World as _, given, then, when};
use serde_json::Value;

use harness::corpus::{self, CorpusDocument};
use harness::{Binding, Harness};

const REPORT: &str = "[corpus-live]";

/// What one document's sweep proved, kept so the `Then` steps can assert over the
/// whole corpus in an error message that names the offending document.
#[derive(Debug)]
struct DocReport {
    file: String,
    /// The scene count the manifest declares for this document.
    declared_scenes: usize,
    /// The scene count the review (the stored preview) carried.
    preview_scenes: usize,
    /// The scene count the read model carries after the apply.
    applied_scenes: usize,
    /// The scene numbers the read model carries, in list order.
    scene_numbers: Vec<Option<i64>>,
    /// The scene numbers the manifest declares, when it declares them.
    declared_labels: Option<Vec<u32>>,
    /// How many completeness gaps the apply's own verdict reported.
    gaps: usize,
    /// Gaps that name a scene the read-back does NOT carry — a verdict that
    /// describes a document that was never written.
    gaps_naming_a_missing_scene: Vec<String>,
    /// Whether the apply's own completeness verdict is clean, and which fields its
    /// gaps name (reported, never asserted — see the feature file).
    verdict_clean: bool,
    gap_fields: Vec<String>,
    /// The shooting days the apply created.
    created_days: u64,
    /// The planned costume shoots the READ MODEL carries for the applied episode,
    /// and the count the apply summary CLAIMED (`planned_scene_shoots`). The pair is
    /// the point: a plan row dropped by a dead-letter would leave the certificate in
    /// the summary and nothing in the table.
    planned_shoots_in_read_model: i64,
    planned_shoots_reported: u64,
    /// Whether replaying the same review changed anything it must not.
    replay_changed: bool,
    /// What each applied scene carries for the end-parameter checks (issue
    /// #1047, criterion "all expected end parameters").
    scenes: Vec<SceneFacts>,
    /// The figures the document declares, `name` + `category`, straight from the
    /// manifest — the explicit list "all expected actors are present" is about.
    declared_cast: Vec<corpus::CastAssertion>,
    /// The season's figures as the READ MODEL carries them: `(name, category)`.
    season_cast: Vec<(String, String)>,
}

/// What ONE applied scene carries, reduced to the five end parameters a document
/// is held to.
///
/// Collected while the read-back is still in scope (the `When` step) so each
/// `Then` step can assert one parameter across every document and name the scenes
/// that violate it — a `Then` that re-read the API would assert a later state than
/// the one the replay comparison saw.
#[derive(Debug)]
struct SceneFacts {
    /// The scene number the read model carries, for the failure messages.
    label: Option<i64>,
    /// Whether the synopsis (`SceneView.summary`) is absent or blank.
    synopsis_blank: bool,
    /// The Decision Model quality score of that synopsis (0.0..=1.0), rendered as
    /// stars by the client (`AiScoreStars`, issue #722/#723).
    synopsis_score: Option<f64>,
    /// The Decision Model quality score of the scene itself, reported alongside.
    scene_score: Option<f64>,
    /// The figures the scene casts, as NAMES (an id the season does not carry
    /// stays visible as `<unknown:…>` instead of quietly shrinking the list).
    cast: Vec<String>,
    /// The figures that actually WEAR something in this scene.
    dressed: Vec<String>,
    /// How many shooting days the scene is scheduled on.
    shooting_days: usize,
}

impl SceneFacts {
    /// The scene as `#<label>` (or `#?`), for a failure message.
    fn id(&self) -> String {
        self.label
            .map_or_else(|| "#?".to_owned(), |label| format!("#{label}"))
    }

    /// Whether every figure the scene casts wears at least one look.
    fn every_figure_is_dressed(&self) -> bool {
        self.cast.iter().all(|name| self.dressed.contains(name))
    }

    /// The cast figures without a look.
    fn undressed(&self) -> Vec<&str> {
        self.cast
            .iter()
            .filter(|name| !self.dressed.contains(*name))
            .map(String::as_str)
            .collect()
    }
}

#[derive(Debug, Default, cucumber::World)]
struct World {
    /// The documents the manifest resolved, in manifest order.
    documents: Vec<CorpusDocument>,
    /// What each document's sweep proved.
    reports: Vec<DocReport>,
    /// The dead-letter rows the sweep found, if any.
    dead_letters: Vec<Value>,
    /// Every violated end parameter, accumulated by the five `Then` steps and
    /// asserted by the LAST one.
    ///
    /// cucumber ABORTS a scenario at the first failing step, so a step that
    /// asserted its own parameter would hide the four that follow — a red gate
    /// would answer one question per paid run. The five steps therefore REPORT
    /// their tallies and record their offenders, and one final step fails with
    /// all of them.
    end_parameter_failures: Vec<String>,
}

/// Is Docker available? The suite composes the real backend against containers.
fn full_stack_enabled() -> bool {
    env::var("BREAKDOWN_FULL_STACK_TESTS").is_ok_and(|value| value.trim() == "1")
}

/// Why the sweep cannot run, or `None` when every input is present.
///
/// Every missing input is named: a live corpus gate that skipped on an unset
/// variable without saying which one is a gate nobody can fix.
fn missing_input() -> Option<String> {
    if !full_stack_enabled() {
        return Some(
            "BREAKDOWN_FULL_STACK_TESTS is not 1 (needs Docker for PostgreSQL, SierraDB, Garage \
             and Vault)"
                .to_owned(),
        );
    }
    let mut missing = Vec::new();
    if env::var_os(corpus::CORPUS_ENV).is_none() {
        missing.push(format!(
            "{} (the confidential corpus PDFs, materialised by \
             `cargo test -p integration-tests --test ai_gdrive_corpus_materialize`)",
            corpus::CORPUS_ENV
        ));
    }
    for name in [
        "AI_LLM_PROVIDER",
        "AI_LLM_MODEL",
        "AI_LLM_API_KEY",
        // The Decision slot: without it no score exists, so the star assertion
        // would fail for a configuration reason instead of a document's.
        "AI_LLM_DECISION_PROVIDER",
        "AI_LLM_DECISION_MODEL",
    ] {
        let present = env::var(name).is_ok_and(|value| !value.trim().is_empty());
        if !present {
            missing.push(format!("{name} (the live provider binding)"));
        }
    }
    if missing.is_empty() {
        None
    } else {
        Some(format!("not configured: {}", missing.join(", ")))
    }
}

#[given("the live provider and the golden corpus")]
async fn the_live_provider_and_the_corpus(world: &mut World) {
    let directory = PathBuf::from(env::var_os(corpus::CORPUS_ENV).unwrap_or_else(|| {
        panic!(
            "{REPORT} {} must name the corpus directory",
            corpus::CORPUS_ENV
        )
    }));
    let limit = corpus::parse_limit(env::var(corpus::LIMIT_ENV).ok().as_deref())
        .unwrap_or_else(|error| panic!("{REPORT} {error}"));
    let documents = corpus::resolve(&directory, &corpus::manifest_path(), limit)
        .unwrap_or_else(|error| panic!("{REPORT} {error}"));
    println!(
        "{REPORT} {} document(s) from {} (manifest {}){}",
        documents.len(),
        directory.display(),
        corpus::manifest_path().display(),
        limit.map_or_else(String::new, |limit| format!(", capped at {limit}"))
    );
    world.documents = documents;
}

#[when("every corpus script is imported, reviewed, gap-resolved and replayed")]
async fn every_script_is_applied_twice(world: &mut World) {
    assert!(
        !world.documents.is_empty(),
        "{REPORT} the Given step resolved no document"
    );
    // One composition for the whole process (`build_app` spawns ~30 projectors and
    // reads the process environment), so the harness is taken once and reused —
    // each document still gets its own season, block and episode.
    let harness = Harness::shared(Binding::Live).await;
    for document in &world.documents {
        println!(
            "{REPORT} === {} — {} (declared {} scene(s)) ===",
            document.file, document.note, document.scenes
        );
        let trip = harness.begin(None, &document.file).await;
        let first = trip.run().await;
        first.report(&document.file);
        assert!(
            first.settled,
            "{REPORT} {}: the read-back never settled — every assertion below would compare \
             whatever the last poll happened to see",
            document.file
        );

        // --- the second review round: the wardrobe offers the first apply named ---
        // A real reviewer reads the gap report and resolves what it offered; the
        // accept-everything payload cannot express that, so a one-round sweep left
        // 28 of 101 undressed figures purely because nobody picked the candidate the
        // server had derived for them (`continuity_selections: []`).
        //
        // `first` is therefore the reviewer's FIRST round (everything accepted, no
        // gap picks) and `second` is the same review plus one pick per resolvable
        // gap. Both are free of provider calls: the apply replays the stored preview.
        let resolving = trip.gap_resolving_body(&first);
        let second = trip.run_with(resolving.clone(), &first.episode_id).await;
        second.report(&document.file);
        assert!(
            second.settled,
            "{REPORT} {}: the gap-resolving apply's read-back never settled",
            document.file
        );
        println!(
            "{REPORT} {}: {} completeness gap(s) before the reviewer's wardrobe picks, {} after \
             ({} offered candidate(s) selected)",
            document.file,
            first.gaps().len(),
            second.gaps().len(),
            resolving
                .get("continuity_selections")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        );

        // The review the harness sends is the client's own: every row `Create`,
        // every outfit accepted, every day group accepted, every blocking
        // uncertainty acknowledged exactly once, every resolvable wardrobe gap
        // resolved. So "what the reviewer approved" is exactly what the preview
        // carried plus the gap picks.
        let preview_scenes = trip.rows.len();
        let applied_scenes = second.scenes.len();
        // `read_back` builds this list from the public list route, so it is in the
        // document's own scene order — and it asserts that order before returning.
        let scene_numbers: Vec<Option<i64>> = second
            .scenes
            .iter()
            .map(|scene| scene.get("scene_number").and_then(Value::as_i64))
            .collect();
        let gaps_naming_a_missing_scene = gaps_naming_a_missing_scene(&document.file, &second);
        let gaps = second.gaps().len();
        let verdict_clean = second.is_complete();
        let gap_fields = second.gap_fields();
        let created_days = first.created_days();
        let planned_shoots_reported = first
            .summary
            .get("planned_scene_shoots")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        // Waits, like every other projection check here: the scene_shoot projector runs
        // in its own partition and needs longer than the scene read-back to catch up.
        let planned_shoots_in_read_model = harness::planned_scene_shoots_settled(
            &first.episode_id,
            planned_shoots_reported,
            std::time::Duration::from_mins(5),
        )
        .await;

        // The third apply is the IDEMPOTENCE check: the same second-round review a
        // second time changes nothing. (The second round itself adopted the episode
        // the first one created — `adoptCreatedEpisode`, #665, is client state the
        // server cannot guess, and re-sending `create { number }` is refused by the
        // #404 pre-check `409 episode.number-already-exists`.)
        let third = trip.run_with(resolving, &first.episode_id).await;
        assert!(
            third.settled,
            "{REPORT} {}: the replay's read-back never settled",
            document.file
        );
        let replay_changed = !third.wrote_nothing()
            || third.read_model_fingerprint() != second.read_model_fingerprint();

        world.reports.push(DocReport {
            file: document.file.clone(),
            declared_scenes: document.scenes,
            preview_scenes,
            applied_scenes,
            scene_numbers,
            declared_labels: document.labels.clone(),
            gaps,
            gaps_naming_a_missing_scene,
            verdict_clean,
            gap_fields,
            created_days,
            planned_shoots_in_read_model,
            planned_shoots_reported,
            replay_changed,
            scenes: scene_facts(&second),
            declared_cast: document.cast.clone(),
            season_cast: season_cast(&second),
        });
    }
    world.dead_letters = harness::dead_letters().await;
}

/// One value-resolution helper: the season's figures as `id -> name`.
///
/// A scene carries ids, the assertions are about NAMES (that is what a manifest
/// states and what a reviewer reads), so the map is built once per document.
fn figure_names(outcome: &harness::Outcome) -> Vec<(String, String)> {
    outcome
        .characters
        .iter()
        .filter_map(|character| {
            Some((
                character.get("id")?.as_str()?.to_owned(),
                character.get("name")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// The season's figures as `(name, category)` — the read model's answer to "which
/// actors are present".
fn season_cast(outcome: &harness::Outcome) -> Vec<(String, String)> {
    outcome
        .characters
        .iter()
        .filter_map(|character| {
            Some((
                character.get("name")?.as_str()?.to_owned(),
                character
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ))
        })
        .collect()
}

/// Reduce the applied scenes to the five end parameters (issue #1047).
fn scene_facts(outcome: &harness::Outcome) -> Vec<SceneFacts> {
    let names = figure_names(outcome);
    let resolve = |id: &str| {
        names
            .iter()
            .find(|(character_id, _)| character_id == id)
            .map_or_else(|| format!("<unknown:{id}>"), |(_, name)| name.clone())
    };
    outcome
        .scenes
        .iter()
        .map(|scene| {
            let cast: Vec<String> = scene
                .get("assigned_characters")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |ids| {
                    ids.iter().filter_map(Value::as_str).map(resolve).collect()
                });
            let mut dressed: Vec<String> = Vec::new();
            for beat in scene
                .get("outfit_beats")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                // A beat IS the look: without an outfit id there is nothing the
                // wardrobe could hand out, so it does not dress the figure.
                let (Some(character_id), Some(_outfit)) = (
                    beat.get("character_id").and_then(Value::as_str),
                    beat.get("outfit_id").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let name = resolve(character_id);
                if !dressed.contains(&name) {
                    dressed.push(name);
                }
            }
            SceneFacts {
                label: scene.get("scene_number").and_then(Value::as_i64),
                synopsis_blank: scene
                    .get("summary")
                    .and_then(Value::as_str)
                    .is_none_or(|text| text.trim().is_empty()),
                synopsis_score: scene.get("synopsis_score").and_then(Value::as_f64),
                scene_score: scene.get("scene_score").and_then(Value::as_f64),
                cast,
                dressed,
                shooting_days: scene
                    .get("shooting_day_ids")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
            }
        })
        .collect()
}

/// Render `n` of `total` plus the offending scene labels, or `ok` when there are
/// none — the shape every end-parameter report line uses.
fn tally(offenders: &[String], total: usize, ok: &str) -> String {
    if offenders.is_empty() {
        if total == 0 {
            "none".to_owned()
        } else {
            format!("{total}/{total} {ok}")
        }
    } else {
        format!(
            "{}/{} {ok} — {}",
            total - offenders.len().min(total),
            total,
            offenders.join(", ")
        )
    }
}

/// (a) Every applied scene carries a non-blank synopsis.
///
/// The read model's `summary` is the TL;DR the reviewer sees as the synopsis
/// (`scene_detail_screen.dart`, `scene-synopsis-text`); a scene without one is a
/// row the apply accepted but a human cannot review.
#[then("every scene carries a non-blank synopsis")]
async fn every_scene_has_a_synopsis(world: &mut World) {
    let mut offenders = Vec::new();
    for report in &world.reports {
        let blank: Vec<String> = report
            .scenes
            .iter()
            .filter(|scene| scene.synopsis_blank)
            .map(SceneFacts::id)
            .collect();
        println!(
            "{REPORT} {}: {}",
            report.file,
            tally(&blank, report.scenes.len(), "synopsis non-blank")
        );
        if !blank.is_empty() {
            offenders.push(format!("{}: scenes {}", report.file, blank.join(", ")));
        }
    }
    world
        .end_parameter_failures
        .extend(offenders.into_iter().map(|line| {
            format!("(a) synopsis: {line} — the reviewer cannot approve what has no TL;DR")
        }));
}

/// (b) Every synopsis carries a Decision Model star rating.
///
/// `SceneView.synopsis_score` is `0.0..=1.0` and the client renders it as 1–5
/// stars (`aiScoreStarsFor`); `None` is the documented "unscored" absence, which
/// is why the harness REQUIRES a decision binding rather than accepting `None`.
/// Two distinct failures are reported apart: an out-of-range score is a contract
/// breach, an absent one is the best-effort pass having missed a chunk.
#[then("every scene's synopsis carries a star rating")]
async fn every_synopsis_carries_a_rating(world: &mut World) {
    let mut absent = Vec::new();
    let mut out_of_range = Vec::new();
    for report in &world.reports {
        let mut unscored = Vec::new();
        let mut off_range = Vec::new();
        let mut lowest: Option<f64> = None;
        for scene in &report.scenes {
            match scene.synopsis_score {
                Some(score) if (0.0..=1.0).contains(&score) => {
                    lowest = Some(lowest.map_or(score, |current: f64| current.min(score)));
                }
                Some(score) => off_range.push(format!("{} ({score})", scene.id())),
                None => unscored.push(scene.id()),
            }
        }
        let scored = report.scenes.len() - unscored.len() - off_range.len();
        // Reported next to the synopsis rating, never asserted: the scene score is
        // the same rubric's opinion of the scene body, so it cannot fail where the
        // synopsis score passed, and a red gate should not have to be read twice to
        // learn which of the two was low.
        let lowest_scene = report
            .scenes
            .iter()
            .filter_map(|scene| scene.scene_score)
            .fold(None, |current: Option<f64>, score| {
                Some(current.map_or(score, |lowest: f64| lowest.min(score)))
            });
        println!(
            "{REPORT} {}: {scored}/{} synopsis scored{}",
            report.file,
            report.scenes.len(),
            match (lowest, lowest_scene) {
                (None, _) => String::new(),
                (Some(synopsis), Some(scene)) =>
                    format!(" (lowest synopsis {synopsis:.2}, lowest scene {scene:.2})"),
                (Some(synopsis), None) => format!(" (lowest synopsis {synopsis:.2})"),
            }
        );
        if !unscored.is_empty() {
            absent.push(format!(
                "{}: {} unscored scene(s) {}",
                report.file,
                unscored.len(),
                unscored.join(", ")
            ));
        }
        if !off_range.is_empty() {
            out_of_range.push(format!("{}: {}", report.file, off_range.join(", ")));
        }
    }
    world.end_parameter_failures.extend(
        out_of_range
            .into_iter()
            .map(|line| format!("(b) stars: {line} — not a 0.0..=1.0 probability")),
    );
    world
        .end_parameter_failures
        .extend(absent.into_iter().map(|line| {
            format!(
                "(b) stars: {line} — `synopsis_score` is produced by the Decision Model pass \
             (issue #722), so absent means the slot is unset or that chunk's best-effort pass \
             failed"
            )
        }));
}

/// The read model's figures as a CAST DIRECTORY, so the document's declared names
/// are resolved by the SAME rule the extraction sweep uses (`#961`).
///
/// A manifest states `Dr. Leyla Sherbaz`; the read model carries the script's own
/// wording, `LEYLA SHERBAZ`. Comparing those two strings case-sensitively reported
/// a figure as absent when she was there — the resolver's documented rule
/// (normalized identity first, then a unique given-name/surname token match) is
/// exactly the difference, so it is reused rather than re-implemented.
fn cast_directory_of(season_cast: &[(String, String)]) -> breakdown_core::ai::CastDirectory {
    breakdown_core::ai::CastDirectory {
        entries: season_cast
            .iter()
            .map(|(name, category)| breakdown_core::ai::CastDirectoryEntry {
                canonical_name: name.clone(),
                normalized_identity: breakdown_core::ai::character_identity(name),
                declared_category: match category.as_str() {
                    "main_cast" => CharacterCategory::MainCast,
                    "guest" => CharacterCategory::Guest,
                    "extra" => CharacterCategory::Extra,
                    // `corpus::declared_cast` validated the word against
                    // `CAST_CATEGORIES` while parsing the manifest, so this arm
                    // is unreachable for a manifest that parsed — an honest
                    // default beats a panic in a report helper.
                    _ => CharacterCategory::MainCast,
                },
                raw_section: String::new(),
                inline_ot: false,
            })
            .collect(),
    }
}

/// (c) Every figure the DOCUMENT declares is present with the category it declares.
///
/// The expectation is the manifest's `cast=` column — the same statement the
/// extraction sweep reads (#961), asked here of the read model: is the figure
/// there, and with the category the document's own cast section gives it.
#[then("every expected cast member is present with its category")]
async fn every_expected_cast_member_is_present(world: &mut World) {
    let mut offenders = Vec::new();
    for report in &world.reports {
        let directory = cast_directory_of(&report.season_cast);
        let mut missing = Vec::new();
        for declared in &report.declared_cast {
            let matches = breakdown_core::ai::cast_directory_matches(&declared.name, &directory);
            match matches.as_slice() {
                [] => missing.push(format!("{} ({}, absent)", declared.name, declared.category)),
                [entry] if entry.declared_category.as_str() != declared.category => {
                    missing.push(format!(
                        "{} (declared {}, read model says {})",
                        declared.name,
                        declared.category,
                        entry.declared_category.as_str()
                    ));
                }
                [_] => {}
                // Two entries the resolver cannot tell apart is a cast-directory
                // ambiguity, not "present": the same rule the extraction sweep
                // applies (`#961`) treats a shared token as ambiguous on purpose.
                ambiguous => missing.push(format!(
                    "{} (declared {}, ambiguous in the read model: {:?})",
                    declared.name,
                    declared.category,
                    ambiguous
                        .iter()
                        .map(|entry| entry.canonical_name.as_str())
                        .collect::<Vec<_>>()
                )),
            }
        }
        println!(
            "{REPORT} {}: {} of {} declared figure(s) present with their category",
            report.file,
            report.declared_cast.len() - missing.len(),
            report.declared_cast.len()
        );
        if !missing.is_empty() {
            offenders.push(format!("{}: {}", report.file, missing.join("; ")));
        }
    }
    world
        .end_parameter_failures
        .extend(offenders.into_iter().map(|line| {
            format!(
                "(c) cast: {line} — the read model disagrees with the manifest \
             `config/ai_eval_corpus.tsv` (`cast=` column)"
            )
        }));
}

/// (d) Every figure a scene casts wears at least one look IN THAT SCENE.
///
/// The scene-side casting relation is `outfit_beats` (issue #546): a figure in
/// `assigned_characters` without a beat is cast but undressed, which the wardrobe
/// department would discover on set.
#[then("every figure in every scene wears at least one look")]
async fn every_figure_wears_a_look(world: &mut World) {
    let mut offenders = Vec::new();
    for report in &world.reports {
        let undressed: Vec<String> = report
            .scenes
            .iter()
            .filter(|scene| !scene.every_figure_is_dressed())
            .map(|scene| format!("{} ({})", scene.id(), scene.undressed().join(", ")))
            .collect();
        println!(
            "{REPORT} {}: {}",
            report.file,
            tally(&undressed, report.scenes.len(), "scene(s) fully dressed")
        );
        if !undressed.is_empty() {
            offenders.push(format!("{}: {}", report.file, undressed.join(" · ")));
        }
    }
    world.end_parameter_failures.extend(
        offenders
            .into_iter()
            .map(|line| format!("(d) looks: {line} — cast but undressed (scene → figures)")),
    );
}

/// (e) Every scene is scheduled on exactly one shooting day.
///
/// One day per scene is the export contract: a scene on no day is invisible to
/// the call sheet, a scene on two days is shot twice.
#[then("every scene is scheduled on exactly one shooting day")]
async fn every_scene_has_one_shooting_day(world: &mut World) {
    let mut offenders = Vec::new();
    for report in &world.reports {
        let wrong: Vec<String> = report
            .scenes
            .iter()
            .filter(|scene| scene.shooting_days != 1)
            .map(|scene| format!("{} ({} day(s))", scene.id(), scene.shooting_days))
            .collect();
        println!(
            "{REPORT} {}: {}",
            report.file,
            tally(&wrong, report.scenes.len(), "scene(s) on exactly one day")
        );
        if !wrong.is_empty() {
            offenders.push(format!("{}: {}", report.file, wrong.join(", ")));
        }
    }
    world
        .end_parameter_failures
        .extend(offenders.into_iter().map(|line| {
            format!(
                "(e) shooting day: {line} — a scene on no day is invisible, on two it is shot twice"
            )
        }));
}

/// Every end parameter holds — the one step that FAILS, with all five verdicts.
///
/// Separate from the five reporting steps on purpose: cucumber stops a scenario at
/// the first failing step, so asserting inside each one would cost one paid sweep
/// per violated parameter.
#[then("every end parameter of every document holds")]
async fn every_end_parameter_holds(world: &mut World) {
    let failures = std::mem::take(&mut world.end_parameter_failures);
    assert!(
        failures.is_empty(),
        "{REPORT} {} end-parameter violation(s) across {} document(s):\n  {}",
        failures.len(),
        world.reports.len(),
        failures.join("\n  ")
    );
    for report in &world.reports {
        println!(
            "{REPORT} {}: all five end parameters hold over {} scene(s)",
            report.file,
            report.scenes.len()
        );
    }
}

/// The verdict gaps whose scene number the read-back does not carry.
///
/// A gap WITHOUT a scene number is fine here: the corpus verdict can legitimately
/// report a document-level finding, and this gate is not the place to decide what
/// such a finding means. A gap that NAMES a scene the read-back does not have is
/// different — the verdict would then be describing a document that was never
/// written, which is exactly the class of defect #1047 is about.
fn gaps_naming_a_missing_scene(file: &str, outcome: &harness::Outcome) -> Vec<String> {
    let carried: Vec<i64> = outcome
        .scenes
        .iter()
        .filter_map(|scene| scene.get("scene_number").and_then(Value::as_i64))
        .collect();
    outcome
        .gaps()
        .iter()
        .filter_map(|gap| {
            let number = gap.get("scene_number").and_then(Value::as_i64)?;
            (!carried.contains(&number)).then(|| {
                format!(
                    "{file}: the verdict names scene {number}, the read-back carries {carried:?}: \
                     {gap}"
                )
            })
        })
        .collect()
}

#[then("every document persists exactly its declared scenes")]
async fn every_document_persists_its_scenes(world: &mut World) {
    assert!(
        !world.reports.is_empty(),
        "{REPORT} the When step swept no document"
    );
    let mut failures = Vec::new();
    for report in &world.reports {
        if report.preview_scenes != report.declared_scenes {
            failures.push(format!(
                "{}: the manifest declares {} scene(s), the preview carries {} — either the \
                 extraction dropped a chunk or the manifest expectation is stale",
                report.file, report.declared_scenes, report.preview_scenes
            ));
        }
        if report.applied_scenes != report.preview_scenes {
            failures.push(format!(
                "{}: the reviewer approved {} row(s), the read model carries {} — the empty-episode \
                 defect of #1047",
                report.file, report.preview_scenes, report.applied_scenes
            ));
        }
        if report.applied_scenes == 0 {
            failures.push(format!(
                "{}: the apply persisted NO scene at all",
                report.file
            ));
        }
        if let Some(declared) = &report.declared_labels {
            let expected: Vec<Option<i64>> = declared
                .iter()
                .map(|label| Some(i64::from(*label)))
                .collect();
            if report.scene_numbers != expected {
                failures.push(format!(
                    "{}: the manifest declares scene numbers {declared:?}, the read model carries \
                     {:?}",
                    report.file, report.scene_numbers
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{REPORT} the corpus did not round-trip:\n  {}",
        failures.join("\n  ")
    );
}

#[then("every completeness gap names a scene the read-back carries")]
async fn every_gap_names_a_written_scene(world: &mut World) {
    let failures: Vec<String> = world
        .reports
        .iter()
        .flat_map(|report| report.gaps_naming_a_missing_scene.clone())
        .collect();
    assert!(
        failures.is_empty(),
        "{REPORT} the verdict describes scenes that were never written:\n  {}",
        failures.join("\n  ")
    );
    // Reported, never asserted: a real script through a real model may legitimately
    // leave a blank synopsis or an undressed figure. What must not happen is a
    // SILENT gap, and that is what the assertion above catches (issue #1047).
    for report in &world.reports {
        println!(
            "{REPORT} {}: verdict {}, {} completeness gap(s) over field(s) {:?}, {} day(s) created \
             — every gap names a scene the read-back carries",
            report.file,
            if report.verdict_clean {
                "clean"
            } else {
                "incomplete"
            },
            report.gaps,
            report.gap_fields,
            report.created_days
        );
    }
}

/// Nothing the projectors could not write, and every reported plan actually stored.
///
/// This is the answer to the ERROR lines the sweep prints: `projection_scene_shoot`
/// and `projection_scene_shooting_day` FK-reference rows that OTHER projectors write,
/// so their handlers retry on 23503 while the parent projector catches up. Retrying
/// is fine; what must never happen is the processor's escape hatch — past its budget
/// the violation is classified permanent and the event is DEAD-LETTERED, i.e. the row
/// is dropped with only an error line as evidence. A corpus sweep therefore asserts
/// the dead-letter table is empty and that the read model holds exactly the plan the
/// apply reported (issue #1047).
#[then("no projection was dead-lettered and every planned shoot landed")]
async fn nothing_was_dead_lettered(world: &mut World) {
    assert!(
        world.dead_letters.is_empty(),
        "{REPORT} the sweep dead-lettered {} projector event(s) — those rows were DROPPED, not \
         projected: {:#?}",
        world.dead_letters.len(),
        world.dead_letters
    );
    let mismatched: Vec<String> = world
        .reports
        .iter()
        .filter(|report| {
            report.planned_shoots_in_read_model
                != i64::try_from(report.planned_shoots_reported).unwrap_or(i64::MIN)
        })
        .map(|report| {
            format!(
                "{}: the apply reported {} planned shoot(s), the read model holds {}",
                report.file, report.planned_shoots_reported, report.planned_shoots_in_read_model
            )
        })
        .collect();
    assert!(
        mismatched.is_empty(),
        "{REPORT} the read model disagrees with the apply about the planned costume shoots:\n  {}",
        mismatched.join("\n  ")
    );
    for report in &world.reports {
        println!(
            "{REPORT} {}: {} of {} planned shoot(s) in the read model, 0 dead letter(s)",
            report.file, report.planned_shoots_in_read_model, report.planned_shoots_reported
        );
    }
}

#[then("replaying the gap-resolved review changes nothing")]
async fn reapply_changes_nothing(world: &mut World) {
    let changed: Vec<&str> = world
        .reports
        .iter()
        .filter(|report| report.replay_changed)
        .map(|report| report.file.as_str())
        .collect();
    assert!(
        changed.is_empty(),
        "{REPORT} replaying the same review changed the read model or appended an event for: \
         {changed:?} — a confirmed scene/outfit/day is adopted, never duplicated"
    );
}

#[tokio::main]
async fn main() {
    if let Some(reason) = missing_input() {
        println!("{REPORT} skipping the live corpus sweep: {reason}");
        return;
    }
    // `build_app` deliberately does NOT initialise tracing (a global subscriber may
    // be set only once per process, and the binary owns that job), so the runner
    // does it here: `RUST_LOG=infra=info` then shows the workers' own report.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();

    // `run_and_exit` is what makes a failed scenario fail the build: cucumber-rs
    // exits with the number of failed scenarios. `fail_on_skipped()` because
    // cucumber 0.23 counts an UNDEFINED step as skipped and would otherwise let a
    // step whose text drifted from its binding silently stop running.
    //
    // `max_concurrent_scenarios(1)`: one composition, one provider budget.
    World::cucumber()
        .max_concurrent_scenarios(1)
        .fail_on_skipped()
        .run_and_exit("tests/features_corpus_live")
        .await;
}
