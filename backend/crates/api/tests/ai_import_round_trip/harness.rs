// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The harness behind the Gherkin suite: `upload → review → apply → read back`
//! through the public HTTP API (issue #1045, stack step 3b/4b).
//!
//! The acceptance criterion this file exists for is the one the issue states
//! verbatim: *"No SQL, projection repositories, event-store reads or test-only
//! preview seeding."* Everything below therefore talks to
//! [`api::composition::build_app`]'s router — the same handlers, middleware and
//! composition the binary serves — and reads its answer back through the public
//! read routes. The dead-letter check uses the authorized ops route
//! (`GET /v1/ops/projector-health`), not its table.
//!
//! **The one exception, stated rather than implied** (CodeRabbit review,
//! PR #1072): [`planned_scene_shoots`] counts `projection_scene_shoot` rows for an
//! episode with SQL. No public route lists `scene_shoot` rows per episode today —
//! `SceneView` carries the scene's day LINKS, not its planned shoots — so the
//! alternative is dropping the check, not replacing it. It is used by the corpus
//! runner only (`ai_import_corpus_live`), it is bounded by a deadline, and it
//! compares the read model against the apply's own `planned_scene_shoots`
//! counter. When the API grows that route, the check moves to HTTP and this
//! paragraph goes away.
//!
//! The two things it does NOT take from production are deliberate:
//!
//! | Replaced | Why | Where |
//! |---|---|---|
//! | the model | the gate must be deterministic and free | [`mock_provider`] |
//! | the infrastructure | "fresh isolated infrastructure" (#1045) | containers, via `test_support::containers` |
//!
//! The pipeline in between is real: the deterministic Pass 0 (zones, chunking,
//! scene index, day and block scans) runs in Rust, the chunks go over HTTP to the
//! double through the production transport, the merge/grounding/apply workers run
//! as the composition spawned them, and the projectors write the read model the
//! assertions read.
//!
//! ## Gating
//!
//! Containers and a compressed corpus PDF mean this case is not part of the fast
//! `cargo test -p api` job. It runs when `BREAKDOWN_FULL_STACK_TESTS=1`
//! (Docker required) — the same gate as `tests/composition.rs`, set by the
//! "Testcontainers integration tests" CI job.

// Test code: the workspace denies `clippy::expect_used`/`panic`; assertions use
// `.expect()`/`panic!` with explicit messages so a failure names itself. `stdout`
// is the per-document report the issue asks for.

// The fixture suite and the live corpus sweep are TWO runner binaries sharing this
// ONE module (issue #1047): each compiles the entry points it does not call, and a
// cucumber binary is not a library, so those are dead code to rustc rather than a
// defect. Naming the reason once here beats four per-item suppressions that would
// have to flip with whichever target builds — and beats duplicating a 1500-line
// harness whose two halves would then be free to drift apart.
#![allow(
    dead_code,
    reason = "one module, two runner binaries: each target compiles the entry points it does not call"
)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::post;
use serde_json::{Value, json};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres as PostgresImage;
use tower::ServiceExt;

use test_support::containers::{
    GarageCredentials, SierraDbImage, VaultFixture, spawn_garage, spawn_postgres_url,
    spawn_sierradb_url, spawn_vault,
};

/// Per-document report prefix, so one failing run is actionable from the log
/// alone (issue #1045 acceptance criterion 10).
/// The corpus manifest reader lives with its consumer (the live runner) and is
/// compiled here so both runners and the manifest contract test read ONE parser.
#[path = "../ai_import_corpus_live/corpus.rs"]
pub mod corpus;

const REPORT: &str = "[round-trip]";

/// Which binding a live-shaped corpus run uses: `live` (default) or `stub`.
const CORPUS_BINDING_ENV: &str = "AI_CORPUS_PROVIDER_BINDING";

// "Has the read model caught up with what the apply WROTE?" — a pure predicate
// with its own tests in the fast harness, because a readable scene row says
// nothing about the `AssignCharacter` and `AddOutfitBeat` events that follow it
// (CodeRabbit review, PR #1072).
#[path = "../ai_import_projection_floor.rs"]
mod projection_floor;

// "WHICH episodes does the read-back read, and which one does a replay adopt?" —
// two pure rules with their own tests in the fast harness, because the round trip
// that exercises them end to end needs Docker, a composed backend and ~30
// projectors (issue #1083).
#[path = "../ai_import_applied_episodes.rs"]
mod applied_episodes;

/// One episode an apply wrote rows into, as the job's `applied_episodes` reports it.
///
/// The summary already carries every target with its `id` and `number`
/// (`ApplyImportSummary::applied_episodes`), which is what makes the multi-group
/// read-back possible at all: the number is what tells a replay which episode a
/// *group* became (issue #1083). The type and its two rules (`from_summary`,
/// `adopt`) live in that module so the FAST job tests them without a container.
pub use applied_episodes::AppliedEpisode;

use projection_floor::{ProjectedRows, ProjectionFloor};

/// The page size the list routes are read with. Above the routes' own defaults, and
/// small enough that `offset` paging stays cheap on a loaded runner.
const PAGE_SIZE: usize = 100;

/// The scene count the hand-written fixture PDF states.
const FIXTURE_SCENE_COUNT: usize = 3;

/// The episode number `begin` creates in the project's block. Named because an
/// episode group that names the SAME number must target that episode instead of
/// requesting `create(n)` — the server refuses a duplicate number (issue #404).
const FIXTURE_EPISODE_NUMBER: i64 = 7;

/// The two episode numbers the [`Mode::TwoEpisodes`] double states in its headings
/// (issue #1083): both are distinct from [`FIXTURE_EPISODE_NUMBER`], so both groups
/// are `create` groups and the apply produces two episodes.
pub const FIXTURE_SECOND_EPISODE_NUMBER: i64 = 8;
pub const FIXTURE_THIRD_EPISODE_NUMBER: i64 = 9;

/// The field the double states a BLOCKING ambiguity for: one pair per scene, so the
/// review carries three, and every one of them must be acknowledged exactly once.
///
/// The double answers one row per chunk and the extraction re-bases a chunk-local
/// `scene_index` onto the document scene, so a single `scene_index: 0` in the answer
/// becomes one pair on EACH of the three scenes — which is what makes this a real
/// test of the `(scene_index, field)` dedupe rather than of a constant.
pub const FIXTURE_BLOCKING_UNCERTAINTY_FIELD: &str = "characters";

/// The non-blocking kind the double states alongside it: a `dropped_row` is
/// reported, never applied, and it must NOT be acknowledged (only
/// [`UncertaintyKind::blocks_apply`]` = field_ambiguity` gates an apply).
pub const FIXTURE_NON_BLOCKING_UNCERTAINTY_FIELD: &str = "outfits";

/// The model id the local double answers under. A named constant because it is
/// now only ever a double id: the live corpus run sends the real one.
const DOUBLE_MODEL: &str = "round-trip-double";

/// Set an environment variable for the composition root.
///
/// `build_app` is an *environment* seam (it reads what `main` reads), so the
/// container fixtures hand their addresses over the same way. Edition 2024 makes
/// `set_var` unsafe because it races concurrent readers; this case is the only
/// writer of these keys in the `handlers_ai` binary, and it publishes them before
/// `build_app` starts any thread.
#[expect(
    unsafe_code,
    reason = "test-only env mutation: the composition root is configured through the environment, as in main"
)]
fn set_env(key: &str, value: &str) {
    // SAFETY: see the doc comment — published before the composition spawns its
    // first task, and no other test in this binary reads these variables.
    unsafe { std::env::set_var(key, value) };
}

/// Remove an environment variable the composition root would otherwise read.
///
/// The mirror of [`set_env`]: `build_app` is configured through the process
/// environment, so a variable the harness does not own has to be ABSENT, not
/// merely unused.
#[expect(
    unsafe_code,
    reason = "test-only env mutation: the composition root is configured through the environment, as in main"
)]
fn clear_env(key: &str) {
    // SAFETY: see `set_env` — published before the composition spawns its first
    // task, and no other test in this binary reads these variables.
    unsafe { std::env::remove_var(key) };
}

/// An absolute deadline `seconds` from now, for one bounded wait.
fn deadline_in(seconds: u64) -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(seconds)
}

// ---------------------------------------------------------------------------
// The mock provider
// ---------------------------------------------------------------------------

/// What the double answers for one chunk. The happy mode is the corpus-shaped
/// answer; the others are the mutations the gate must catch (issue #1045
/// acceptance criterion 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Complete rows: synopsis, cast, one grounded look per figure, day marker.
    Complete,
    /// Every row's synopsis is blank — the defect #1045 is about.
    BlankSynopsis,
    /// The named figure gets no look, so the apply writes no outfit beat.
    UndressedCastMember,
    /// No row carries a day, so the scene applies unscheduled.
    MissingDay,
    /// Two numbered headings: the rows apply into TWO episodes, so the read-back
    /// has to see the union of both (issue #1083).
    TwoEpisodes,
}

/// One imported document, as [`Harness::begin`] resolved it.
struct DocumentSpec {
    /// The bytes uploaded to `/v1/ai-import/scripts`.
    pdf: Vec<u8>,
    /// The scene count the review MUST carry: the fixture's own three, or the
    /// corpus manifest's declared count for a real script.
    scenes: usize,
    /// The scene numbers the read-back must carry, when the source states them.
    labels: Option<Vec<u32>>,
    /// The double's answer mode, `None` for the live provider.
    mode: Option<Mode>,
}

/// The named figure each scene's `UndressedCastMember` answer drops the look of —
/// the LAST speaker line of that scene, which is exactly what `scene_of_chunk`
/// withholds. The gap report and the read-back are both compared against this, so
/// a verdict that names the wrong figure fails here instead of being filtered
/// away (CodeRabbit review, PR #1067).
pub const UNDRESSED: &[(u32, &str)] = &[(1, "BEN"), (2, "ANNA"), (3, "BEN")];

/// What one mode's apply is expected to WRITE — the settle condition of
/// [`RoundTrip::read_back`].
#[derive(Debug, Clone)]
struct Expectation {
    /// The shooting days the episode is expected to carry, or `None` when the
    /// document does not state it (a corpus document's day count is derived from
    /// its own preview, so there is nothing static to compare against).
    days: Option<usize>,
    /// The characters the season is expected to carry, `None` when unconstrained.
    characters: Option<usize>,
    /// Whether every scene is expected to be SCHEDULED on one day.
    scheduled: bool,
    /// The cast size each scene is expected to carry, in list order.
    ///
    /// Per scene, not "≥ 0": a scene whose relations have not projected yet
    /// carries an empty cast and an empty beat list, so a predicate that only
    /// checks `beats >= cast` (or skips the check for an incomplete mode) settles
    /// on two reads of the same unmaterialised state (CodeRabbit review,
    /// PR #1067).
    ///
    /// Owned rather than `&'static`: the four double modes know their cast by
    /// construction. `None` means UNCONSTRAINED, which is the only honest answer
    /// for a real document: whether a figure keeps a look is the model's and the
    /// grounding guard's decision, and the apply reports every dropped look as a
    /// `cast_look` completeness gap. Requiring the preview's outfit count on the
    /// read model made the corpus run wait 600 s for looks it was never going to
    /// get (fifth live run, #1047).
    cast: Option<Box<[usize]>>,
    /// The outfit beats each scene is expected to carry, in list order, `None` when
    /// unconstrained.
    beats: Option<Box<[usize]>>,
}

impl Mode {
    /// What this mode's apply is expected to WRITE — the settle condition of
    /// [`RoundTrip::read_back`].
    ///
    /// Waiting for a *complete* scene in a mode that deliberately applies an
    /// incomplete one can never settle: `MissingDay` produces no day at all, so a
    /// predicate that requires one burns the whole deadline in every scenario and
    /// then returns whichever snapshot it happened to read (CodeRabbit review,
    /// PR #1067).
    fn expectation(self) -> Expectation {
        match self {
            // The document's cast per scene is 2 / 1 / 1 and every figure keeps
            // a look.
            Self::Complete | Self::BlankSynopsis => Expectation {
                days: Some(1),
                characters: Some(2),
                scheduled: true,
                cast: Some(vec![2, 1, 1].into_boxed_slice()),
                beats: Some(vec![2, 1, 1].into_boxed_slice()),
            },
            // The LAST speaker of each scene loses its look (scene 1 keeps ANNA,
            // scenes 2 and 3 keep nobody); the day group is untouched.
            Self::UndressedCastMember => Expectation {
                days: Some(1),
                characters: Some(2),
                scheduled: true,
                cast: Some(vec![2, 1, 1].into_boxed_slice()),
                beats: Some(vec![1, 0, 0].into_boxed_slice()),
            },
            // No row carries a day: nothing is scheduled and no day exists.
            Self::MissingDay => Expectation {
                days: Some(0),
                characters: Some(2),
                scheduled: false,
                cast: Some(vec![2, 1, 1].into_boxed_slice()),
                beats: Some(vec![2, 1, 1].into_boxed_slice()),
            },
            // Two episode groups. The union carries the same three scenes, and the
            // SAME accepted day group resolves to one day PER EPISODE (days are
            // episode-scoped in the worker, so the second group's `Tag 1` is a
            // different row) — hence two days over the union, not one.
            Self::TwoEpisodes => Expectation {
                days: Some(2),
                characters: Some(2),
                scheduled: true,
                cast: Some(vec![2, 1, 1].into_boxed_slice()),
                beats: Some(vec![2, 1, 1].into_boxed_slice()),
            },
        }
    }
}

/// What a live corpus document's apply is expected to write, derived from its OWN
/// preview.
///
/// A real script states nothing to this harness beyond its scene count, so the
/// settle condition cannot be the fixture's static cast table. It does not have to
/// be: the preview the reviewer is looking at already declares, per row, how many
/// figures and how many outfits it carries, and the accept payload takes all of
/// them (`accept_as_is`, every row `Create`, every outfit accepted by default). So
/// the exact expectation is readable — which is strictly better than settling on
/// "at least one row", the predicate that would let the empty-episode defect
/// (#1047) pass.
fn corpus_expectation(rows: &[Value], day_groups: &[String]) -> Expectation {
    // Every row carries a day marker ⇒ every scene must be scheduled on exactly
    // one day. A document that schedules only some rows must not wait for a
    // scheduling it never asked for.
    let scheduled = !day_groups.is_empty()
        && rows
            .iter()
            .all(|row| row.get("shooting_day").is_some_and(|day| !day.is_null()));
    Expectation {
        days: Some(day_groups.len()),
        // The season's character list is the model's extraction, not a manifest
        // fact, so it is reported rather than asserted.
        characters: None,
        scheduled,
        // Unconstrained on purpose: a real document's cast/look outcome is the
        // model's decision plus the grounding guard's, and every dropped look is
        // reported as a `cast_look` gap the runner prints. Asserting the preview's
        // counts here turned a legitimate model outcome into a 600 s timeout.
        cast: None,
        beats: None,
    }
}

/// A local OpenAI-compatible `/chat/completions` double.
struct MockProvider {
    base_url: String,
    mode: Arc<std::sync::RwLock<Mode>>,
}

impl MockProvider {
    async fn start(initial: Mode) -> Self {
        let state = Arc::new(std::sync::RwLock::new(initial));
        let app = Router::new()
            .route(
                "/chat/completions",
                post(
                    |axum::extract::State(mode): axum::extract::State<
                        Arc<std::sync::RwLock<Mode>>,
                    >,
                     axum::Json(body): axum::Json<Value>| async move {
                        let current = *mode
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        axum::Json(answer_for_chunk(&body, current))
                    },
                ),
            )
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("the double binds a loopback port");
        let addr = listener.local_addr().expect("the double knows its port");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}"),
            mode: state,
        }
    }

    /// What the double answers from now on. One composition (and therefore one
    /// double) serves every scenario, so a scenario sets this before uploading.
    fn set_mode(&self, mode: Mode) {
        *self
            .mode
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = mode;
    }
}

/// Build the provider answer for one chunk.
///
/// The request body is the OpenAI chat-completions shape the production client
/// sends: a `system` message carrying the configured prompt and a `user` message
/// carrying `<context>`-wrapped chunk text. The double therefore sees exactly the
/// text the model would, and derives its answer from it — which is the difference
/// between "the model was replaced" and "the pipeline was replaced": Pass 0 has
/// already chunked, numbered and day-scanned the document, and this answer only
/// restates what that chunk says.
fn answer_for_chunk(body: &Value, mode: Mode) -> Value {
    let context = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.last())
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let chunk = context
        .trim()
        .trim_start_matches("<context>")
        .trim_end_matches("</context>")
        // The production prompt appends a `<document-context>` block (cast
        // directory, neighbour scenes) to the chunk. It is metadata — the prompt
        // itself says "never quote it" — so a double that folded it into the
        // synopsis would be inventing prose, not reading the chunk.
        .split("<document-context>")
        .next()
        .unwrap_or_default()
        .to_owned();

    let scenes = match scene_of_chunk(&chunk, mode) {
        Some(scene) => vec![scene],
        None => Vec::new(),
    };
    let answer = json!({
        "title": Value::Null,
        "block_number": Value::Null,
        "scenes": scenes,
        // One BLOCKING `field_ambiguity` on scene 2, in every mode.
        //
        // Its absence is what let a harness bug through the PR gate: the
        // acknowledgement list was derived from a `blocking: bool` that the wire
        // type does not have, so ANY preview carrying a real uncertainty produced
        // an empty acknowledgement list and the apply answered
        // `409 ai-import.apply-blocked`. The double answered `"uncertainties": []`,
        // so the gate never exercised the path — the first live corpus run did, on
        // two of the 23 ambiguities a real broadcast script produces (issue #1047).
        //
        // Blocking is derived from `kind` alone (`UncertaintyKind::blocks_apply`),
        // and `dropped_row` deliberately does not block: it is paired here so the
        // fixture proves BOTH halves of the rule instead of only the blocking one.
        "uncertainties": [
            {
                // `scene_index: 0` is the CHUNK's own scene: the double answers one
                // row per chunk, and the extraction re-bases a chunk-local index
                // onto the document's scene. An index of 1 here would name a scene
                // the chunk does not have and land on the wrong row.
                "scene_index": 0,
                "field": "characters",
                "note": "the fixture double is deliberately unsure who is on set",
                "suggested_value": Value::Null,
                "kind": "field_ambiguity",
            },
            {
                "scene_index": 0,
                "field": "outfits",
                "note": "a dropped costume is reported, never applied",
                "suggested_value": Value::Null,
                "kind": "dropped_row",
            },
        ],
        "scenes_detected": 0,
        "scenes_extracted": 0,
        "scenes_synthesized": 0,
    });
    json!({
        "id": "round-trip-double",
        "model": "round-trip-double",
        "choices": [{
            "index": 0,
            "finish_reason": "stop",
            "message": { "role": "assistant", "content": answer.to_string() },
        }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
    })
}

/// Derive one draft row from a chunk's own text.
///
/// The shape is deliberately the screenplay's, not the pipeline's: a heading line
/// (`1. INT. KÜCHE - TAG`), all-caps speaker lines, and the action prose between
/// them. Everything the row claims is grounded in that text, which is what the
/// server re-checks (`verify_draft_outfits`) — a double that invented looks would
/// be testing the grounding guard, not the round trip.
fn scene_of_chunk(chunk: &str, mode: Mode) -> Option<Value> {
    let lines: Vec<&str> = chunk.lines().map(str::trim).collect();
    let heading_index = lines.iter().position(|line| is_heading(line))?;
    let heading = lines[heading_index];
    let (scene_number, location) = split_heading(heading);

    let body_lines: Vec<&str> = lines[heading_index + 1..]
        .iter()
        .copied()
        .filter(|line| !line.is_empty())
        .collect();
    let speakers: Vec<&str> = body_lines
        .iter()
        .copied()
        .filter(|line| is_speaker(line))
        .collect();

    let summary = match mode {
        Mode::BlankSynopsis => String::new(),
        _ => body_lines
            .iter()
            .filter(|line| !is_speaker(line))
            .take(3)
            .copied()
            .collect::<Vec<_>>()
            .join(" "),
    };
    let day = match mode {
        Mode::MissingDay => Value::Null,
        _ => json!({ "number": 1, "label": "TAG 1" }),
    };
    // Two NUMBERED headings (issue #1083): the first scene belongs to one episode,
    // the rest to another. Both numbers differ from `FIXTURE_EPISODE_NUMBER`, which
    // `begin` already created — a `create(n)` group naming it would be refused by
    // the #404 pre-check with `409 episode.number-already-exists`.
    let episode = match mode {
        Mode::TwoEpisodes => json!({
            "number": match scene_number {
                Some(number) if number > 1 => FIXTURE_THIRD_EPISODE_NUMBER,
                _ => FIXTURE_SECOND_EPISODE_NUMBER,
            },
            "title": match scene_number {
                Some(number) if number > 1 => "Dritte Folge",
                _ => "Zweite Folge",
            },
        }),
        _ => Value::Null,
    };

    let characters: Vec<Value> = speakers
        .iter()
        .map(|name| json!({ "name": name, "category": "main_cast" }))
        .collect();
    let outfits: Vec<Value> = speakers
        .iter()
        .filter(|name| {
            // The mutation drops the look of the LAST figure, so the scene keeps
            // a dressed and an undressed cast member — the exact shape that made
            // #1045's apply look clean while 85 of 126 cast links had no look.
            !(mode == Mode::UndressedCastMember && Some(**name) == speakers.last().copied())
        })
        .map(|name| {
            json!({
                "character_name": name,
                "name": "Standard-Look",
                "source_quote": name,
                "origin": "explicit_quote",
                "pieces": [],
            })
        })
        .collect();

    Some(json!({
        "draft_ref": format!("double-{}", scene_number.unwrap_or(0)),
        "scene_number": scene_number,
        "location": location,
        "mood": Value::Null,
        "summary": summary,
        "script_day": Value::Null,
        "characters": characters,
        "outfits": outfits,
        "episode": episode,
        "shooting_day": day,
    }))
}

/// `1. INT. KÜCHE - TAG` → `(Some(1), Some("KÜCHE"))`.
fn split_heading(line: &str) -> (Option<u32>, Option<String>) {
    let (number, rest) = match line.split_once('.') {
        Some((prefix, rest)) => (prefix.trim().parse::<u32>().ok(), rest.trim()),
        None => (None, line),
    };
    let without_kind = rest
        .strip_prefix("INT.")
        .or_else(|| rest.strip_prefix("EXT."))
        .unwrap_or(rest)
        .trim();
    let location = without_kind
        .split_once(" - ")
        .map_or(without_kind, |(location, _)| location)
        .trim();
    (number, (!location.is_empty()).then(|| location.to_owned()))
}

/// A scene heading: an optional number, then `INT.`/`EXT.`.
fn is_heading(line: &str) -> bool {
    let rest = match line.split_once('.') {
        Some((prefix, rest)) if prefix.trim().chars().all(|c| c.is_ascii_digit()) => rest.trim(),
        _ => line,
    };
    rest.starts_with("INT.") || rest.starts_with("EXT.")
}

/// A speaker line: all caps, no punctuation beyond `-`/`.`/space, short.
fn is_speaker(line: &str) -> bool {
    let line = line.trim();
    (2..=40).contains(&line.len())
        && line
            .chars()
            .all(|c| c.is_uppercase() || c == ' ' || c == '-' || c == '.' || c == 'ß')
        && line.chars().any(char::is_uppercase)
}

// ---------------------------------------------------------------------------
// The document under test
// ---------------------------------------------------------------------------

/// The document `script_pdf` writes, in the terms the scenarios assert on: the
/// scene number, a distinctive phrase of that scene's OWN action prose, and the
/// figures it names.
///
/// It lives next to the PDF on purpose. A copy in the step file would drift
/// silently, and the point of these assertions is that scene N's prose and cast
/// reach scene N's row — a harness that only counts rows cannot tell (CodeRabbit
/// review, PR #1067).
pub const FIXTURE_SCENES: &[(u32, &str, &[&str])] = &[
    (1, "Ich komme gleich. Wo warst du?", &["ANNA", "BEN"]),
    (2, "Der Wagen ist weg.", &["ANNA"]),
    (3, "Dann gehen wir zu Fuss.", &["BEN"]),
];

/// A three-scene script with two figures and two shooting days.
///
/// Hand-written PDF rather than a corpus file: the corpus is confidential
/// third-party IP and must never enter Git, and this case must run on every PR.
///
/// The REAL documents are the other runner's job: `tests/ai_import_corpus_live`
/// drives this same harness with `mode = None`, which uploads a document from
/// `AI_EVAL_CORPUS_DIR` and takes its scene count and label sequence from
/// `config/ai_eval_corpus.tsv` (issue #1047 criterion 10). What is asserted there
/// is what a real document can be held to — the declared scenes reaching the read
/// model, the declared labels in order, a verdict that names only written scenes,
/// and an idempotent replay — not the fixture's cast table.
fn script_pdf(label: &str) -> Vec<u8> {
    // `label` makes each scenario's document BYTE-DIFFERENT on purpose: the
    // upload's dedup key is `(user, kind, format, digest)`, so two scenarios
    // importing identical bytes would be answered with the FIRST scenario's job
    // (and its episode) instead of getting one of their own.
    let title = format!("DREHBUCH - EPISODE 7 - {label}");
    let lines = [
        title.as_str(),
        "",
        "1. INT. KUECHE - TAG",
        "",
        "ANNA",
        "Ich komme gleich.",
        "",
        "BEN",
        "Wo warst du?",
        "",
        "2. EXT. HOF - TAG",
        "",
        "ANNA",
        "Der Wagen ist weg.",
        "",
        "3. INT. WOHNUNG - TAG",
        "",
        "BEN",
        "Dann gehen wir zu Fuss.",
    ];
    build_pdf(&lines)
}

/// Build a minimal single-page PDF whose content stream lays `lines` out top
/// down. Same construction as the infra fixtures' `tiny_script_pdf`; every line
/// is its own text run, so the extractor sees distinct lines.
fn build_pdf(lines: &[&str]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut add_object = |object: String| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(object.as_bytes());
    };
    add_object("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned());
    add_object("2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned());
    add_object(
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n"
            .to_owned(),
    );
    add_object(
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_owned(),
    );
    // `write!` into the stream rather than `push_str(&format!(..))`: one
    // allocation per document instead of one per line (`format_push_string`).
    use std::fmt::Write as _;
    let mut stream = String::from("BT /F1 12 Tf 72 740 Td");
    for (index, line) in lines.iter().enumerate() {
        let escaped = line
            .replace('\\', r"\\")
            .replace('(', r"\(")
            .replace(')', r"\)");
        if index == 0 {
            let _ = write!(stream, " ({escaped}) Tj");
        } else {
            let _ = write!(stream, " 0 -14 Td ({escaped}) Tj");
        }
    }
    stream.push_str(" ET");
    add_object(format!(
        "5 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
        stream.len()
    ));
    let xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    pdf
}

// ---------------------------------------------------------------------------
// The stack + the harness
// ---------------------------------------------------------------------------

/// Everything the composition needs, started as containers.
struct Stack {
    database_url: String,
    sierradb_url: String,
    vault: VaultFixture,
    garage: GarageCredentials,
    _postgres: ContainerAsync<PostgresImage>,
    _sierradb: ContainerAsync<SierraDbImage>,
    _garage: ContainerAsync<test_support::containers::GarageImage>,
}

impl Stack {
    async fn start() -> Self {
        let (database_url, postgres) = spawn_postgres_url()
            .await
            .expect("the Postgres container starts");
        let (sierradb_url, sierradb) = spawn_sierradb_url()
            .await
            .expect("the SierraDB container starts and answers ESVER");
        let vault = spawn_vault().await.expect("the Vault container starts");
        let (garage, garage_guard) = spawn_garage().await.expect("the Garage container starts");
        Self {
            database_url,
            sierradb_url,
            vault,
            garage,
            _postgres: postgres,
            _sierradb: sierradb,
            _garage: garage_guard,
        }
    }

    /// Publish this stack to the environment `build_app` reads.
    ///
    /// `double_base_url` is `Some` for the fixture runs and `None` for the live
    /// corpus run: the override is what redirects every hosted provider call to
    /// the local double, so leaving it SET in the live run would quietly answer
    /// the corpus documents from the double — a green sweep that never contacted
    /// a provider.
    fn publish_environment(&self, double_base_url: Option<&str>) {
        set_env("DATABASE_URL", &self.database_url);
        set_env("MIGRATOR_DATABASE_URL", &self.database_url);
        set_env("SIERRADB_URL", &self.sierradb_url);
        set_env("VAULT_ADDR", &self.vault.address);
        set_env(
            "VAULT_APP_TOKEN_FILE",
            &self.vault.token_file_path().to_string_lossy(),
        );
        set_env("DEV_AUTH_SUB", "dev-user");
        set_env("DEV_AUTH_EMAIL", "dev@example.com");
        // `GET /v1/ops/projector-health` is gated by `authorize_ops` (bootstrap
        // allowlist `OPS_ADMIN_SUBS` or an active `ops_admin` membership). This
        // fixture user holds no membership row, so the allowlist is what lets the
        // dead-letter assertion read the deployment's own health route instead of
        // the `projection_dead_letter` table (issues #37/#409, CodeRabbit review
        // PR #1072).
        set_env("OPS_ADMIN_SUBS", "dev-user");
        // ADR-018: `OIDC_ISS` present means "OIDC wins" and `DEV_AUTH_*` is
        // ignored — a developer shell that exports it would boot either a
        // half-configured verifier (no audience/JWKS → startup failure) or a
        // backend whose fixture requests carry no bearer token. The harness owns
        // the auth mode, so it clears the whole trio instead of assuming a clean
        // environment (CodeRabbit review, PR #1067).
        for name in api::auth::OIDC_ENV_VARS {
            clear_env(name);
        }
        // AI import needs durable payload storage; Garage is the S3 the whole
        // repository uses for it (ADR-019).
        set_env("AI_IMPORT_ENABLED", "true");
        set_env("AI_PAYLOAD_S3_ENDPOINT", &self.garage.endpoint);
        set_env("AI_PAYLOAD_S3_ACCESS_KEY", &self.garage.access_key);
        set_env("AI_PAYLOAD_S3_SECRET_KEY", &self.garage.secret_key);
        set_env("AI_PAYLOAD_S3_BUCKET", &self.garage.bucket);
        // Issue #1045 (4a): every hosted provider call goes to the double.
        // Compiled out of release builds; the curated registry is untouched.
        // `None` (the live corpus run) leaves the operator's environment ALONE.
        // Clearing it would make the one affordable way to exercise this path —
        // pointing the live binding at a local OpenAI-compatible stub — impossible,
        // and inheriting it silently would be worse than either: so the live engine
        // ANNOUNCES an inherited override instead (see `Harness::shared`).
        if let Some(url) = double_base_url {
            set_env(infra::ai::transport::TEST_PROVIDER_BASE_URL_ENV, url);
        }
    }
}

/// The projector dead-letter table as JSON rows (issue #37).
///
/// A 23503 FK violation between two INDEPENDENTLY projected tables (a child row
/// whose parent another projector has not written yet) is retried by the processor
/// and, past its budget, classified *permanent* → dead-lettered → the child row is
/// silently dropped. The read routes cannot show that, so the sweep asks the table
/// directly: a green corpus run must not have dropped anything (issue #1047).
///
/// # Panics
/// The compose stack always publishes `DATABASE_URL`; a pool that cannot be opened
/// or a query that fails is a harness failure, never a skip.
pub async fn dead_letters(binding: Binding) -> Vec<Value> {
    // Through the PUBLIC ops route (`GET /v1/ops/projector-health`, issues #37/#409),
    // not a SQL query: that route is the runbook's own surface and it returns the
    // count NEXT TO the entries, so a read model that somehow hid a dead letter from
    // the list cannot pass. The `#1045` criterion this file exists for forbids SQL,
    // repository and event-store reads outright (CodeRabbit review, PR #1072) — the
    // route was there, it just was not used.
    let harness = Harness::shared(binding).await;
    let snapshot = call_ok(
        &harness.app,
        "GET",
        "/v1/ops/projector-health?limit=500",
        None,
        None,
    )
    .await;
    let entries = snapshot
        .get("dead_letters")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let count = snapshot
        .get("dead_letter_count")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    assert_eq!(
        count,
        i64::try_from(entries.len()).unwrap_or(i64::MAX),
        "{REPORT} GET /v1/ops/projector-health is inconsistent: it reports {count} dead \
         letter(s) and lists {} — read the runbook section 'Projector dead-letter health \
         (issue #37)'",
        entries.len()
    );
    entries
}

/// The planned costume shoots the read model carries for the given episodes.
///
/// `projection_scene_shoot` is written by the scene_shoot projector, whose rows
/// FK-reference rows two OTHER projectors write — the exact shape that produced 42
/// retried 23503s in the first green corpus run. The apply summary's
/// `planned_scene_shoots` counter says what the worker PLANNED; this says what
/// actually landed, so a silently dropped plan row fails the sweep instead of
/// hiding behind a green summary.
///
/// EVERY applied episode is counted (issue #1083): a preview whose headings number
/// two episode groups plans shoots into both, and counting the first alone reported
/// the second group's plans as lost.
pub async fn planned_scene_shoots(episode_ids: &[String]) -> i64 {
    let pool = database_pool().await;
    let count = planned_scene_shoots_with(&pool, episode_ids).await;
    pool.close().await;
    count
}

/// The same count on a POOL the caller owns.
///
/// The polling wrapper below reuses ONE pool across its polls: a fresh pool per
/// poll opened up to four connections a second on a two-core CI runner that is
/// already saturated by ~30 projectors (CodeRabbit review, PR #1072).
async fn planned_scene_shoots_with(pool: &sqlx::PgPool, episode_ids: &[String]) -> i64 {
    // Parsed ONCE per query, and a malformed id is a harness failure rather than a
    // zero: "nothing was planned" would pass a sweep that never looked.
    let ids: Vec<uuid::Uuid> = episode_ids
        .iter()
        .map(|id| uuid::Uuid::parse_str(id).expect("an applied episode id is a UUID"))
        .collect();
    sqlx::query_scalar(
        r#"
        SELECT count(*)
        FROM projection_scene_shoot AS shoot
        JOIN projection_scene AS scene ON scene.id = shoot.scene_id
        WHERE scene.episode_id = ANY($1)
        "#,
    )
    .bind(&ids)
    .fetch_one(pool)
    .await
    .expect("projection_scene_shoot is readable")
}

/// Poll the planned-shoot count until it reaches `expected`, or the budget expires.
///
/// The first version of the check above queried ONCE, right after the scene read-back,
/// and reported "the apply reported 40 planned shoot(s), the read model holds 31" — nine
/// rows short, with an EMPTY dead-letter table. That combination is lag, not loss: the
/// scene_shoot projector writes in its own partition and needs longer than the scene
/// read-back to catch up on a 40-scene episode. Every other projection check in this
/// harness waits; this one must too, or it reports a projection window as data loss.
pub async fn planned_scene_shoots_settled(
    episode_ids: &[String],
    expected: u64,
    budget: std::time::Duration,
) -> i64 {
    // EVERY database operation is bounded by the same deadline — the pool
    // connection, each query, and the shutdown — because a budget that only bounds
    // the loop still lets one slow statement hold the caller past it and report a
    // harness timeout instead of the count it did read (CodeRabbit review,
    // PR #1072).
    let deadline = deadline_in(budget.as_secs());
    let remaining = || deadline.saturating_duration_since(std::time::Instant::now());
    let Ok(pool) = tokio::time::timeout(remaining(), database_pool()).await else {
        panic!(
            "{REPORT} the planned-shoot check could not open a database connection within {} s",
            budget.as_secs()
        );
    };
    // The FIRST read has no earlier count to fall back to, so a timeout here is an
    // error rather than a value: returning 0 would read as "the apply planned
    // nothing" and pass a sweep that never looked.
    let first = tokio::time::timeout(remaining(), planned_scene_shoots_with(&pool, episode_ids))
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{REPORT} the planned-shoot check's first query did not answer within {} s",
                budget.as_secs()
            )
        });
    let mut count = first;
    loop {
        if count == i64::try_from(expected).unwrap_or(i64::MAX) {
            close_within(&pool, deadline).await;
            return count;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        // Checked AFTER the sleep as well: the sleep alone can cross the deadline,
        // and the next poll would then start with an expired budget.
        if std::time::Instant::now() >= deadline {
            close_within(&pool, deadline).await;
            return count;
        }
        let Ok(next) =
            tokio::time::timeout(remaining(), planned_scene_shoots_with(&pool, episode_ids)).await
        else {
            close_within(&pool, deadline).await;
            return count;
        };
        count = next;
    }
}

/// Close the pool without overrunning the deadline.
///
/// `close()` waits for in-flight statements; on a loaded database it can outlast
/// the budget on its own, and a harness that hangs in cleanup reports nothing
/// (CodeRabbit review, PR #1072). Dropping the handle is the fallback: the backend
/// closes the sockets and the check has already got its answer.
async fn close_within(pool: &sqlx::PgPool, deadline: std::time::Instant) {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() || tokio::time::timeout(remaining, pool.close()).await.is_err() {
        // Nothing left to do: the process is about to end and the pool is dropped.
    }
}

/// A pool on the composed stack's database.
async fn database_pool() -> sqlx::PgPool {
    let url = std::env::var("DATABASE_URL")
        .expect("the compose stack publishes DATABASE_URL before the composition boots");
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("the composed database accepts a pool")
}

/// A JSON call against the composed router.
async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    block: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(block) = block {
        builder = builder.header("x-active-block", block);
    }
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("the request builds");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("the composed router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("the response body is readable");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

/// `call`, but a non-2xx answer fails the case with the status AND the problem
/// body — a bare `.expect()` on the status hides the reason.
async fn call_ok(
    app: &Router,
    method: &str,
    uri: &str,
    block: Option<&str>,
    body: Option<Value>,
) -> Value {
    let (status, value) = call(app, method, uri, block, body).await;
    assert!(
        status.is_success(),
        "{method} {uri} answered {status}: {}",
        problem_skeleton(&value)
    );
    value
}

/// The reason a job recorded, as a STRUCTURED code — never as its message.
///
/// `last_error` is a free-form string in the older rows and a problem object with
/// a `code` in the newer ones. Printing the value itself is exactly the leak this
/// file must not have: that string quotes extraction rows (a scene heading, an
/// outfit name), and `.or(Some(error))` as a "code" fallback would republish it
/// (CodeRabbit review, PR #1072). An unstructured reason is reported by its
/// LENGTH, which is enough to tell "the server said something" from "nothing was
/// recorded".
fn recorded_reason(job: &Value) -> String {
    let Some(reason) = job.get("last_error").or_else(|| job.get("error")) else {
        return "no recorded reason".to_owned();
    };
    if let Some(code) = reason.get("code").and_then(Value::as_str) {
        return format!("last_error code {code}");
    }
    match reason {
        Value::String(text) => format!(
            "an unstructured last_error of {} char(s), withheld (it quotes extraction rows)",
            text.chars().count()
        ),
        other => format!("a last_error of shape {}", body_shape(other)),
    }
}

/// A response body as SHAPE, never content: an array's length, or an object's
/// keys. Enough to tell "an empty list" from "a problem body" from "the wrong
/// envelope"; nothing that came out of the document.
fn body_shape(value: &Value) -> String {
    if let Some(rows) = value.as_array() {
        return format!("{} row(s)", rows.len());
    }
    if let Some(object) = value.as_object() {
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        return format!("key(s) {keys:?}");
    }
    format!("a {} scalar", value.to_string().chars().count())
}

/// An apply summary as COUNTERS only — never its entries.
///
/// `unapplied_outfits` carries outfit names and reasons, `unresolved_completeness`
/// carries figure names, `skipped_day_groups` carries day labels: all of it comes
/// from the document, and every use of this helper runs in a public workflow log
/// (CodeRabbit review, PR #1072).
fn summary_skeleton(summary: &Value) -> String {
    let inner = summary.get("succeeded").unwrap_or(summary);
    const COUNTERS: [&str; 9] = [
        "applied_count",
        "created_days",
        "created_characters",
        "created_pieces",
        "created_outfits",
        "created_outfit_beats",
        "planned_character_assignments",
        "created_episodes",
        "planned_scene_shoots",
    ];
    let counters: Vec<String> = COUNTERS
        .iter()
        .map(|field| format!("{field}={}", counter(inner, field)))
        .collect();
    format!(
        "{}; {} unapplied look(s), {} completeness gap(s)",
        counters.join(" "),
        list_len(inner, "unapplied_outfits"),
        list_len(inner, "unresolved_completeness"),
    )
}

/// A problem body WITHOUT the values that can quote the document.
///
/// An RFC 9457 refusal carries a stable `code` (what a maintainer branches on),
/// a localized `detail`, and — for the apply-request codes of #1047 — extension
/// fields that ECHO what the request said, `draft_ref` included. A `draft_ref` is
/// a scene heading, i.e. script text, and this assertion runs in a public
/// workflow log, so the values are replaced by their field names while the code
/// and the detail stay diagnosable (CodeRabbit review, PR #1072).
fn problem_skeleton(problem: &Value) -> String {
    let Some(object) = problem.as_object() else {
        return format!("a non-object body ({} byte(s))", problem.to_string().len());
    };
    let text = |field: &str| {
        object
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or("<none>")
            .to_owned()
    };
    let extensions = object
        .get("extensions")
        .and_then(Value::as_object)
        .map_or_else(Vec::new, |fields| fields.keys().cloned().collect());
    format!(
        "code {}, status {}, detail {:?}, extension field(s) {extensions:?} (values withheld)",
        text("code"),
        object
            .get("status")
            .and_then(Value::as_u64)
            .map_or_else(|| "?".to_owned(), |status| status.to_string()),
        text("detail"),
    )
}

/// One integer counter of an apply summary, `?` when the run did not report it.
fn counter(summary: &Value, field: &str) -> String {
    summary
        .get(field)
        .and_then(Value::as_u64)
        .map_or_else(|| "?".to_owned(), |value| value.to_string())
}

/// The length of a summary LIST, without printing its entries.
fn list_len(summary: &Value, field: &str) -> String {
    summary
        .get(field)
        .and_then(Value::as_array)
        .map_or_else(|| "?".to_owned(), |rows| rows.len().to_string())
}

/// Every row a public list route carries, one page at a time.
///
/// The list routes answer a bare array and page by `limit`/`offset`; a single page
/// of 50 was enough for the three-scene fixture and silently short for a real
/// document, which the read-back then reported as projection lag — and for the
/// character list, ordered by NAME, a truncated page made the cast check report a
/// present figure as absent (CodeRabbit review, PR #1072).
///
/// `base_uri` must not carry `limit`/`offset`; they are appended here.
async fn list_all(
    app: &Router,
    base_uri: &str,
    block: Option<&str>,
    deadline: std::time::Instant,
) -> Vec<Value> {
    let separator = if base_uri.contains('?') { '&' } else { '?' };
    let mut all: Vec<Value> = Vec::new();
    loop {
        let offset = all.len();
        let uri = format!("{base_uri}{separator}limit={PAGE_SIZE}&offset={offset}");
        let (_, page) = call_until(app, "GET", &uri, block, None, deadline).await;
        let page = page
            .as_array()
            .cloned()
            .or_else(|| page.get("items").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let short = page.len() < PAGE_SIZE;
        all.extend(page);
        // A short page is the last one. The extra guard keeps a route that ignores
        // `offset` from looping until the deadline: a page that added nothing ends
        // the walk as well.
        if short || all.len() == offset {
            return all;
        }
    }
}

/// [`call`], bounded by an ABSOLUTE deadline.
///
/// A polling loop's deadline has to cover the request itself: a router or a body
/// read that stalls would otherwise outlive the loop's whole time budget, and a
/// nested wait would start its own fresh timeout just before the enclosing
/// deadline expired (CodeRabbit review, PR #1067). The URI is in the message so
/// an expired deadline names what was being read.
async fn call_until(
    app: &Router,
    method: &str,
    uri: &str,
    block: Option<&str>,
    body: Option<Value>,
    deadline: std::time::Instant,
) -> (StatusCode, Value) {
    match tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        call(app, method, uri, block, body),
    )
    .await
    {
        Ok(answer) => answer,
        Err(elapsed) => {
            panic!("{REPORT} {method} {uri} did not answer before its deadline: {elapsed}")
        }
    }
}

/// What one full round trip produced, in the terms the acceptance criteria are
/// written in.
#[derive(Debug)]
pub struct Outcome {
    pub job_id: String,
    /// EVERY episode the apply wrote rows into, in the summary's own order
    /// (ascending episode number), or one fallback entry when the summary names
    /// none.
    ///
    /// A list, not a single id (issue #1083): a preview whose headings number two
    /// episode groups applies into two episodes, and everything read back — the
    /// scene rows, the shooting days, the per-scene facts — is the UNION over
    /// these. Reading only the first reported the second group's rows as missing,
    /// a false RED with an empty dead-letter table.
    pub episodes: Vec<AppliedEpisode>,
    /// `apply_result` of the job — the summary the completeness verdict rides on.
    pub summary: Value,
    /// One `SceneView` per applied scene, read back over `GET /scenes/{id}`.
    pub scenes: Vec<Value>,
    pub shooting_days: Vec<Value>,
    /// The season's characters, so a scenario can resolve a gap's figure NAME to
    /// the id the scene rows carry.
    pub characters: Vec<Value>,
    /// Whether the read-back reached a stable snapshot. A scenario that asserts
    /// on the rows has to require it: a timed-out read must never be read as a
    /// settled one (CodeRabbit review, PR #1067).
    pub settled: bool,
}

impl Outcome {
    /// The applied episodes' ids, for the reads that address them one by one.
    #[must_use]
    pub fn episode_ids(&self) -> Vec<String> {
        self.episodes
            .iter()
            .map(|episode| episode.id.clone())
            .collect()
    }

    /// `created_days` of the apply summary — the counter issue #1061 fixed.
    ///
    /// It is asserted now (it was deliberately ignored before the fix): one
    /// applied day group used to be reported as two or three, timing-dependently,
    /// so an assertion flaked instead of catching a regression. The fix counts
    /// the dispatch that appended the day, which makes the counter equal to the
    /// number of days that exist — a fact a scenario can hold the server to.
    #[must_use]
    pub fn created_days(&self) -> u64 {
        let field = self
            .summary
            .get("created_days")
            .or_else(|| {
                self.summary
                    .get("succeeded")
                    .and_then(|ok| ok.get("created_days"))
            })
            .unwrap_or_else(|| {
                // Counters, never the summary (CodeRabbit review, PR #1072): its
                // `unapplied_outfits` and `unresolved_completeness` entries carry
                // outfit names, figure names and script-derived `draft_ref` values,
                // and this runs in a PUBLIC workflow log.
                panic!(
                    "{REPORT} the apply summary carries created_days; it reports {}",
                    summary_skeleton(&self.summary)
                )
            });
        field.as_u64().unwrap_or_else(|| {
            panic!(
                "{REPORT} created_days is a number, got {field}; the summary reports {}",
                summary_skeleton(&self.summary)
            )
        })
    }

    /// Every completeness gap the apply reported, flattened from
    /// `unresolved_completeness`.
    #[must_use]
    pub fn gaps(&self) -> Vec<Value> {
        self.summary
            .get("unresolved_completeness")
            .or_else(|| {
                self.summary
                    .get("succeeded")
                    .and_then(|ok| ok.get("unresolved_completeness"))
            })
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// [`ApplyImportSummary::is_complete`] — the one predicate a client branches
    /// on: a partially applied look and an incomplete scene are different
    /// failures, and neither is a clean success.
    ///
    /// Mirrors the server predicate FIELD BY FIELD, including
    /// `completeness_recorded` (issue #1045, CodeRabbit review of #1059): a
    /// summary whose verdict was never recorded carries an empty gap list, so a
    /// harness that ignored the flag would report "complete" for a run the server
    /// refuses to call measured.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        let field = |name: &str| {
            self.summary
                .get(name)
                .or_else(|| self.summary.get("succeeded").and_then(|ok| ok.get(name)))
        };
        let unapplied = field("unapplied_outfits")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let recorded = field("completeness_recorded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        recorded && unapplied == 0 && self.gaps().is_empty()
    }

    /// The gap fields in verdict order (`synopsis`, `cast`, `cast_look`,
    /// `shooting_day`).
    #[must_use]
    pub fn gap_fields(&self) -> Vec<String> {
        self.gaps()
            .iter()
            .filter_map(|gap| gap.get("field").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }

    /// A read-back fingerprint: what one apply WROTE, in a form two runs can be
    /// compared with.
    ///
    /// The WHOLE normalised public row, not a selection of fields: an earlier
    /// version kept counts, then identities, and still let a replay that changed
    /// only a scene's `location` or a beat's `note` pass (CodeRabbit review,
    /// PR #1067). Every field a client can read is compared, and the only
    /// exclusions are the ones that legitimately move — see [`normalised`].
    ///
    /// Deliberately the read model only, never the summary's counters: a second
    /// apply of the same review legitimately reports `applied_count: 3` with every
    /// create counter at 0 because there is nothing left to create.
    #[must_use]
    pub fn read_model_fingerprint(&self) -> Vec<String> {
        snapshot_of(&self.scenes, &self.shooting_days, &self.characters)
    }

    /// Whether this apply appended NOTHING: every create counter is zero, no
    /// episode was created, and no scene shoot was planned.
    ///
    /// This is the write-side premise the replay comparison in the idempotence
    /// step needs. "Two stable reads" cannot prove that a delayed projection of
    /// the replay has landed; "this run appended no event" can — a read model
    /// cannot change without an event, so the comparison stops depending on
    /// projector timing at all (CodeRabbit review, PR #1067).
    ///
    /// The honest limit: a server that appends an event and reports zero here
    /// would still be missed. That is a reporting bug in the apply worker, and
    /// the stable-snapshot wait in [`Self::settled`] is the remaining backstop.
    #[must_use]
    pub fn wrote_nothing(&self) -> bool {
        // `created_outfit_beats` is the one that closed a hole: a CONTINUATION row
        // appends a beat to an existing scene and creates neither an outfit nor an
        // episode entry, so the idempotence check called that apply a no-op — and a
        // replay that re-appended every continued beat passed as "changed nothing"
        // unless the projection happened to catch up inside the settle window
        // (CodeRabbit review, PR #1072).
        const APPENDS: [&str; 7] = [
            "created_days",
            "created_outfits",
            "created_outfit_beats",
            "created_characters",
            "created_pieces",
            "created_episodes",
            "planned_scene_shoots",
        ];
        APPENDS
            .iter()
            .all(|field| self.summary.get(*field).and_then(Value::as_u64) == Some(0))
            && self
                .summary
                .get("applied_episodes")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
    }

    /// The per-document report the issue asks for: job id, scene label, figure
    /// and field for every gap — printed BEFORE the assertion, so one failing run
    /// is actionable without SQL access or a projection dump.
    pub fn report(&self, label: &str) {
        println!(
            "{REPORT} [{label}] job {} episode(s) {}: {} scene(s), {} day(s)",
            self.job_id,
            self.episode_ids().join(", "),
            self.scenes.len(),
            self.shooting_days.len()
        );
        for scene in &self.scenes {
            // NOT the summary itself (CodeRabbit review, PR #1072 — Major, security):
            // the repository is public, so a scheduled or labeled run publishes its
            // log to everyone, and a synopsis is CONFIDENTIAL script content. The
            // gate's own assertions only need to know WHETHER a synopsis exists and
            // whether it was scored, so the text stays in the read model (which is
            // access-controlled by the same block membership as the import).
            let synopsis = if scene
                .get("summary")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
            {
                "present"
            } else {
                "blank"
            };
            println!(
                "{REPORT}   scene {:?} synopsis={} synopsis_score={:?} cast={} beats={} days={}",
                scene.get("scene_number"),
                synopsis,
                // Reported, not asserted here: `Some(0.0)` means the meta-summary
                // guard NULLED a summary it found unsafe (the honest zero), while
                // `None` means the Decision Model pass produced no score at all.
                // Two different causes of a blank synopsis, indistinguishable
                // without this field (issue #1047).
                scene.get("synopsis_score"),
                scene
                    .get("assigned_characters")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
                scene
                    .get("outfit_beats")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
                scene
                    .get("shooting_day_ids")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
            );
        }
        for gap in self.gaps() {
            println!(
                "{REPORT}   GAP scene {:?} field {} character {:?} offered_candidates {:?}",
                gap.get("scene_number"),
                gap.get("field").and_then(Value::as_str).unwrap_or("?"),
                gap.get("character").and_then(|c| c.get("name")),
                gap.get("offered_candidates"),
            );
        }
    }
}

/// The composed backend, booted once per test process.
///
/// `build_app` is configured through the PROCESS environment and spawns ~30
/// projectors on fixed checkpoint streams, so one composition per process is the
/// only honest shape (a second `build_app` in the same process would race the
/// first one's environment). Every scenario therefore shares this and only starts
/// a fresh project → season → block → episode for its own document.
pub struct Harness {
    app: Router,
    engine: Engine,
    _stack: Stack,
    _booted: api::composition::BootedApp,
}

/// How the composed backend reaches a model.
///
/// The choice is the CALLER's, never inferred from the environment: a developer
/// shell with `AI_LLM_API_KEY` exported must not turn the deterministic fixture
/// suite into a paid sweep, and the corpus runner must not fall back to the
/// double when the key is missing (that would be a green sweep that never
/// contacted a provider).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// The local OpenAI-compatible double, redirected through
    /// `AI_IMPORT_TEST_PROVIDER_BASE_URL` (the PR gate, issue #1045).
    Double,
    /// The operator's real provider: `AI_LLM_PROVIDER`, `AI_LLM_MODEL` and
    /// `AI_LLM_API_KEY` — the same three variables the nightly LLM smoke uses, so
    /// one operator action configures both (issue #1047).
    ///
    /// This binding REFUSES a redirected endpoint outright: the override would
    /// receive the API key and the script text, so a sweep that inherited one
    /// proves nothing about the operator's model (CodeRabbit review, PR #1072).
    /// A deliberate redirect is [`Self::Stub`].
    Live,
    /// A live-SHAPED run against an operator-supplied OpenAI-compatible endpoint
    /// (`AI_IMPORT_TEST_PROVIDER_BASE_URL`), selected explicitly with
    /// `AI_CORPUS_PROVIDER_BINDING=stub`.
    ///
    /// A path of its own rather than a tolerated override on [`Self::Live`]
    /// (CodeRabbit review, PR #1072): the run is honest about what it proves — it
    /// asserts the harness and the pipeline against a stub, never that the corpus
    /// reaches the operator's model — and the announcement says so.
    Stub,
}

impl Binding {
    /// Which binding the process should use, from `AI_CORPUS_PROVIDER_BINDING`.
    ///
    /// Unset/`live` is [`Self::Live`]; `stub` is [`Self::Stub`]. Anything else
    /// fails loudly: a typo must not silently select the cheaper path, and the
    /// nightly workflow sets nothing at all.
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var(CORPUS_BINDING_ENV).as_deref() {
            Ok("stub") => Self::Stub,
            Ok("live") | Err(_) => Self::Live,
            Ok(other) => panic!(
                "{REPORT} {CORPUS_BINDING_ENV}={other:?} is not a binding \
                 (expected `live` or `stub`)"
            ),
        }
    }
}

/// How the composed backend reaches a model, once booted.
enum Engine {
    /// The local double, with the mode a scenario last selected.
    Double(MockProvider),
    /// The real provider the environment named.
    Live(LiveProvider),
}

/// The live provider binding.
struct LiveProvider {
    /// The curated provider KEY (`infra::ai::resolve_provider` maps it).
    key: String,
    /// The model id sent as `assistant_model`.
    model: String,
    /// The secret stored in the Vault-backed credential and sent as the bearer.
    api_key: String,
    /// The curated provider key of the DECISION slot (issue #722).
    decision_key: String,
    /// The curated decision model id sent as `decision_model`.
    decision_model: String,
}

impl LiveProvider {
    /// Resolve `AI_LLM_*` and `AI_LLM_DECISION_*`, or `None` when any is
    /// missing/blank.
    ///
    /// All of them are REQUIRED and none is defaulted: a silent default model would
    /// spend money on a model the operator did not choose, and a silent default
    /// provider would send a confidential script to a host they did not name.
    ///
    /// The Decision slot is required for the same reason in the other direction: a
    /// run without it produces no `synopsis_score`, so "every synopsis carries a
    /// star rating" would assert a field the configuration forbids — a gate that
    /// passes or fails for a reason unrelated to the corpus.
    fn from_env() -> Option<Self> {
        Some(Self {
            key: env_non_empty("AI_LLM_PROVIDER")?,
            model: env_non_empty("AI_LLM_MODEL")?,
            api_key: env_non_empty("AI_LLM_API_KEY")?,
            decision_key: env_non_empty("AI_LLM_DECISION_PROVIDER")?,
            decision_model: env_non_empty("AI_LLM_DECISION_MODEL")?,
        })
    }
}

/// A non-blank environment value, or `None`.
fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The process-wide composition. `tokio::sync::OnceCell` because booting is
/// async and must happen exactly once even when scenarios race for it.
static SHARED: tokio::sync::OnceCell<Arc<Harness>> = tokio::sync::OnceCell::const_new();

impl Harness {
    /// Boot the stack + the composition, or hand back the one already booted.
    ///
    /// One composition per process is the only honest shape (`build_app` reads
    /// the PROCESS environment and spawns ~30 projectors), which is why the
    /// fixture suite and the live corpus sweep are separate test targets rather
    /// than one binary that switches at runtime.
    pub async fn shared(binding: Binding) -> Arc<Self> {
        let shared = SHARED
            .get_or_init(|| async move {
                let stack = Stack::start().await;
                let engine = match binding {
                    Binding::Double => {
                        let mock = MockProvider::start(Mode::Complete).await;
                        println!("{REPORT} double at {}", mock.base_url);
                        stack.publish_environment(Some(&mock.base_url));
                        Engine::Double(mock)
                    }
                    Binding::Live | Binding::Stub => {
                        let stub = binding == Binding::Stub;
                        let override_url = infra::ai::transport::hosted_base_url_override();
                        if stub {
                            assert!(
                                override_url.is_some(),
                                "{REPORT} {CORPUS_BINDING_ENV}=stub needs {} — without it the \
                                 bindings are identical and this run would silently be a LIVE \
                                 sweep",
                                infra::ai::transport::TEST_PROVIDER_BASE_URL_ENV
                            );
                        } else {
                            // Not "announced and tolerated": a redirected endpoint receives the
                            // API key and the script text, and a sweep that used one proved
                            // nothing about the operator's model. The deliberate case is
                            // `AI_CORPUS_PROVIDER_BINDING=stub` (CodeRabbit review, PR #1072).
                            assert!(
                                override_url.is_none(),
                                "{REPORT} {} is set ({url}), so this LIVE sweep would send the \
                                 API key and the script text there instead of to the configured \
                                 provider. Unset it, or run the stub binding \
                                 ({CORPUS_BINDING_ENV}=stub) if a local endpoint is what you \
                                 intend to exercise",
                                infra::ai::transport::TEST_PROVIDER_BASE_URL_ENV,
                                url = override_url.as_deref().unwrap_or_default()
                            );
                        }
                        let Some(live) = LiveProvider::from_env() else {
                            panic!(
                                "{REPORT} the Live binding needs AI_LLM_PROVIDER, \
                                 AI_LLM_MODEL and AI_LLM_API_KEY (the nightly LLM \
                                 smoke's variables) — none is defaulted"
                            );
                        };
                        println!(
                            "{REPORT} {} provider {} model {}, decision {} model {}",
                            if stub { "stub" } else { "live" },
                            live.key,
                            live.model,
                            live.decision_key,
                            live.decision_model
                        );
                        stack.publish_environment(None);
                        if let Some(url) = override_url.as_deref() {
                            println!(
                                "{REPORT} STUB binding: every provider call goes to {url} ({}), \
                                 NOT to the operator's model — this run exercises the harness \
                                 and the pipeline, and proves nothing about the corpus reaching \
                                 a provider",
                                infra::ai::transport::TEST_PROVIDER_BASE_URL_ENV
                            );
                        }
                        Engine::Live(live)
                    }
                };
                let booted = api::composition::build_app()
                    .await
                    .expect("the real composition boots against the container stack");
                let app = booted.router();
                Arc::new(Self {
                    app,
                    engine,
                    _stack: stack,
                    _booted: booted,
                })
            })
            .await;
        Arc::clone(shared)
    }

    /// The document this round trip drives, resolved from `mode`.
    ///
    /// Kept separate from [`Self::begin`] so the report can state what is about to
    /// be imported BEFORE the hierarchy is written: a corpus document that is
    /// missing, or a binding that cannot read it, must fail before a single
    /// season exists.
    fn document(&self, mode: Option<Mode>, label: &str) -> DocumentSpec {
        match (mode, &self.engine) {
            (Some(mode), Engine::Double(mock)) => {
                mock.set_mode(mode);
                DocumentSpec {
                    pdf: script_pdf(label),
                    scenes: FIXTURE_SCENE_COUNT,
                    labels: Some((1..=u32::try_from(FIXTURE_SCENE_COUNT).unwrap_or(1)).collect()),
                    mode: Some(mode),
                }
            }
            (None, Engine::Live(_)) => {
                let Some(directory) =
                    std::env::var_os(corpus::CORPUS_ENV).map(std::path::PathBuf::from)
                else {
                    panic!(
                        "{REPORT} [{label}] {} must name the corpus directory",
                        corpus::CORPUS_ENV
                    );
                };
                let resolved = corpus::resolve(&directory, &corpus::manifest_path(), None)
                    .unwrap_or_else(|error| panic!("{REPORT} [{label}] {error}"));
                let Some(document) = resolved.into_iter().find(|document| document.file == label)
                else {
                    panic!("{REPORT} [{label}] the manifest lists no such script document");
                };
                let pdf = std::fs::read(document.path(&directory)).unwrap_or_else(|error| {
                    panic!(
                        "{REPORT} [{label}] could not read {}: {error}",
                        document.path(&directory).display()
                    )
                });
                DocumentSpec {
                    pdf,
                    scenes: document.scenes,
                    labels: document.labels,
                    mode: None,
                }
            }
            (Some(_), Engine::Live(_)) => {
                panic!("{REPORT} [{label}] a fixture document cannot run through the Live binding")
            }
            (None, Engine::Double(_)) => panic!(
                "{REPORT} [{label}] a corpus document cannot run through the Double binding \
                 — the double answers the fixture PDF, not a real script"
            ),
        }
    }

    /// Start one document's import.
    ///
    /// `mode = Some(..)` is the fixture suite: the hand-written PDF, answered by
    /// the local double. `mode = None` is the live corpus sweep: `label` is the
    /// document's file name inside `AI_EVAL_CORPUS_DIR`, and its declared scene
    /// count and label sequence come from `config/ai_eval_corpus.tsv` — the same
    /// manifest the extraction sweep reads, so the two cannot drift (issue #1047
    /// criterion 10).
    ///
    /// Everything from the hierarchy down to the derived accept payload happens
    /// here; `apply`/`read_back` are the steps after the reviewer's click.
    pub async fn begin(self: &Arc<Self>, mode: Option<Mode>, label: &str) -> RoundTrip {
        let document = self.document(mode, label);
        println!(
            "{REPORT} [{label}] {} — {} scene(s) declared, labels {}",
            match &self.engine {
                Engine::Double(_) => format!("model double mode {mode:?}"),
                Engine::Live(live) => format!("live provider {} model {}", live.key, live.model),
            },
            document.scenes,
            document
                .labels
                .as_ref()
                .map_or_else(|| "not asserted".to_owned(), |labels| format!("{labels:?}")),
        );
        // A double answer and a real document are mutually exclusive: answering a
        // corpus document from the double would make the sweep assert the double,
        // and uploading the fixture to a real provider would bill for it.
        let (config_provider, assistant_model, credential_provider, credential_secret) =
            match (&self.engine, &document) {
                (Engine::Double(_), DocumentSpec { mode: Some(_), .. }) => (
                    "openai".to_owned(),
                    DOUBLE_MODEL.to_owned(),
                    DOUBLE_MODEL.to_owned(),
                    "test-double-secret".to_owned(),
                ),
                (Engine::Live(live), DocumentSpec { mode: None, .. }) => (
                    live.key.clone(),
                    live.model.clone(),
                    live.key.clone(),
                    live.api_key.clone(),
                ),
                _ => panic!(
                    "{REPORT} [{label}] the document source and the model binding disagree — \
                     a fixture document needs the Double binding, a corpus document the Live one"
                ),
            };
        let app = &self.app;

        // --- hierarchy -----------------------------------------------------
        // The project is an opaque tenant seam with no aggregate yet
        // (`ProjectId`, issue #591): the caller picks it and every level
        // references it. A fresh project per scenario also keeps the season
        // number (per-project unique) free.
        let project_id = uuid::Uuid::now_v7().to_string();
        let season = call_ok(
            app,
            "POST",
            "/v1/seasons",
            None,
            Some(json!({
                "project_id": project_id,
                "number": 1,
                "title": "Round-trip season",
            })),
        )
        .await;
        let season_id = id_of(&season, "season");
        let block = call_ok(
            app,
            "POST",
            "/v1/blocks",
            None,
            Some(json!({
                "season_id": season_id,
                "project_id": project_id,
                "number": 1,
                "start_date": Value::Null,
                "end_date": Value::Null,
            })),
        )
        .await;
        let block_id = id_of(&block, "block");
        let episode = call_ok(
            app,
            "POST",
            "/v1/episodes",
            Some(&block_id),
            Some(json!({
                "block_id": block_id,
                "project_id": project_id,
                "number": FIXTURE_EPISODE_NUMBER,
                "name": "Round-trip episode",
            })),
        )
        .await;
        let episode_id = id_of(&episode, "episode");

        // --- block-scoped costume role -------------------------------------
        // The credential route is gated on `has_active_credential_role`, which
        // reads the BLOCK-scoped projection and accepts only `costume_designer` /
        // `costume_assistant`. Creating a season bootstraps a PROJECT-scoped
        // designer and creating a block makes the creator the block `owner`, so
        // neither is enough — this grant is the step a hand-written harness
        // forgets.
        await_get_ok(
            app,
            &format!("/v1/blocks/{block_id}"),
            Some(&block_id),
            deadline_in(30),
        )
        .await;
        call_ok(
            app,
            "POST",
            &format!("/v1/blocks/{block_id}/members/dev-user/role"),
            Some(&block_id),
            Some(json!({ "role": "costume_designer" })),
        )
        .await;
        await_role(app, &block_id, "costume_designer").await;

        // --- credential + AI config ----------------------------------------
        let credential = call_ok(
            app,
            "POST",
            "/v1/settings/credentials",
            Some(&block_id),
            Some(json!({
                "provider": credential_provider,
                "secret": credential_secret,
            })),
        )
        .await;
        let credential_id = id_of(&credential, "credential");
        // The opaque Vault key id is read back from the public settings view
        // rather than guessed from the create response: the AI config validates
        // the binding against the read model (ownership, issue #555).
        let settings = await_get_ok(
            app,
            &format!("/v1/settings/{credential_id}"),
            None,
            deadline_in(30),
        )
        .await;
        let vault_key_id = settings
            .get("vault_key_id")
            .and_then(Value::as_str)
            .map_or_else(
                || panic!("{REPORT} the settings view names its vault key: {settings}"),
                str::to_owned,
            );

        // The configured prompts are the operator's; a harness must not invent
        // them, so they come from the server's own defaults
        // (`GET /ai-import/defaults` = `AiImportDefaults { script, schedule,
        // schedule_flat }`).
        let defaults = call_ok(app, "GET", "/v1/ai-import/defaults", Some(&block_id), None).await;
        let prompts = json!({
            "script": defaults.get("script").cloned().unwrap_or(Value::Null),
            "schedule": defaults.get("schedule").cloned().unwrap_or(Value::Null),
        });
        // The DECISION slot (issue #722) is what produces `synopsis_score` /
        // `scene_score`: one decision request per chunk, best-effort by contract —
        // without the slot every score is honestly `None`, so the corpus sweep's
        // "every synopsis carries a star rating" would be asserting a field the
        // configuration forbids. Only the LIVE binding has one: the local double
        // answers extraction requests for the fixture PDF and has nothing to say
        // about how good the extraction was.
        let mut config_body = json!({
            "provider": config_provider,
            "assistant_model": assistant_model,
            "image_model": Value::Null,
            "prompts": prompts,
            "vault_key_id": vault_key_id,
            "cost_display_preference": "token",
        });
        if let Engine::Live(live) = &self.engine {
            // Same-key reuse is the documented shape when the decision provider IS
            // the extraction provider (`CreateAiConfigRequest`): one credential, one
            // bill. A split-billing decision provider would need its own credential
            // and therefore its own configuration path — not modelled here, so say
            // so instead of sending a key the server would refuse.
            assert_eq!(
                live.decision_key, live.key,
                "{REPORT} [{label}] this harness reuses the extraction credential for the \
                 decision slot, so AI_LLM_DECISION_PROVIDER must equal AI_LLM_PROVIDER \
                 (split billing needs its own credential)"
            );
            config_body["decision_provider"] = json!(live.decision_key);
            config_body["decision_model"] = json!(live.decision_model);
            config_body["decision_vault_key_id"] = json!(vault_key_id);
        }
        let config = call_ok(
            app,
            "POST",
            "/v1/ai-import/config",
            Some(&block_id),
            Some(config_body),
        )
        .await;
        let config_id = id_of(&config, "AI config");
        // The worker resolves the ACTIVE configuration from the read model, so the
        // projector has to have caught up before the upload — otherwise the first
        // job dead-letters with "no active AI import configuration".
        await_get_ok(
            app,
            &format!("/v1/ai-import/config/{config_id}"),
            None,
            deadline_in(30),
        )
        .await;

        // --- upload + bounded polling --------------------------------------
        let pdf = document.pdf;
        let upload = post_pdf(app, "/v1/ai-import/scripts", &block_id, &pdf).await;
        let job_id = upload.as_str().map_or_else(
            || panic!("{REPORT} the upload returns a job id: {upload}"),
            str::to_owned,
        );
        println!(
            "{REPORT} [{label}] uploaded {} bytes as job {job_id}",
            pdf.len()
        );

        // A broadcast script is ~40 chunks through a real provider; the fixture is
        // one page through a double. Measured on the nightly runner: 168 s for the
        // good case, past 240 s when the provider was slow.
        // The corpus budget is 30 min, not 15: the Decision Model pass adds one
        // request per chunk (`decision_scoring.rs`), so a 40-chunk script now needs
        // roughly twice the wall clock — the first run with the slot configured
        // reached 900 s exactly and the sweep failed as a "stuck job" (issue #1047).
        // The elapsed time is reported either way, so a provider slowdown is visible
        // instead of only ever surfacing as a timeout.
        let job_budget = match document.mode {
            Some(_) => std::time::Duration::from_secs(240),
            None => std::time::Duration::from_mins(30),
        };
        let started = std::time::Instant::now();
        let job = poll_job(app, &job_id, job_budget).await;
        println!(
            "{REPORT} [{label}] extraction job {} after {} s",
            job.get("status").and_then(Value::as_str).unwrap_or("?"),
            started.elapsed().as_secs()
        );
        assert_eq!(
            job.get("status").and_then(Value::as_str),
            Some("succeeded"),
            "{REPORT} [{label}] the import must succeed; the job reports state {} and {} — \
             its reasons are withheld (they quote extraction rows)",
            job.get("status")
                .and_then(Value::as_str)
                .unwrap_or("<none>"),
            job.get("last_error").and_then(Value::as_str).map_or(
                "no recorded reason".to_owned(),
                |error| format!("a {} char(s) long reason", error.chars().count())
            )
        );

        let preview = call_ok(
            app,
            "GET",
            &format!("/v1/ai-import/jobs/{job_id}/preview"),
            Some(&block_id),
            None,
        )
        .await;
        // Keys, never the payload: a preview carries script text, and this panic
        // runs in a PUBLIC workflow log (CodeRabbit review, PR #1072).
        let payload = preview.get("preview").unwrap_or_else(|| {
            panic!(
                "{REPORT} the preview response is an envelope (keys: {:?}); the preview itself \
                 is withheld — it carries the document's own text",
                preview
                    .as_object()
                    .map_or_else(Vec::new, |object| object.keys().cloned().collect())
            )
        });
        // `AiPreviewPayload` is internally tagged:
        // `{ "kind": "script", "data": ScriptContext }`.
        let context = payload.get("data").unwrap_or(payload);
        let rows = context
            .get("scenes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // A preview dump would print the whole document — synopses, dialogue,
        // cast — into a PUBLIC workflow log, which is exactly what this assertion
        // is not allowed to do (CodeRabbit review, PR #1072). The row COUNT and the
        // labels it did carry say everything a maintainer needs, and the preview
        // itself stays readable over the API with a block membership.
        assert_eq!(
            rows.len(),
            document.scenes,
            "{REPORT} [{label}] the document declares {} scene(s), the preview carries {} \
             (labels: {:?})",
            document.scenes,
            rows.len(),
            rows.iter()
                .map(|row| row.get("scene_number").cloned().unwrap_or(Value::Null))
                .collect::<Vec<_>>()
        );

        // --- the client-identical accept payload ---------------------------
        // Nothing is edited: every row is created, every outfit row is accepted
        // (absent ordinals default to accepted, so the client sends no entries),
        // every day group the preview carries is accepted, every blocking
        // uncertainty is acknowledged exactly once, and every CONTINUITY gap is
        // deliberately left UNSELECTED (`continuity_selections: []`).
        //
        // Leaving them unselected is the point, not an omission — but it is
        // scoped to WARDROBE gaps: continuity selections only address a figure
        // whose look the extraction lost, so they matter to the `cast_look`
        // scenario alone. Selecting a candidate there would resolve the gap and
        // remove the assertion's subject; the `synopsis` and `shooting_day`
        // scenarios never had a continuity gap to select (CodeRabbit review,
        // PR #1067).
        let mappings: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "draft_ref": row.get("draft_ref").cloned().unwrap_or(Value::Null),
                    "decision": "Create",
                    "outfit_decisions": [],
                })
            })
            .collect();
        let day_groups = distinct_group_keys(&rows, "shooting_day", "day:", "day-l:");
        let shooting_days: Vec<Value> = day_groups
            .iter()
            .map(|group| json!({ "day_ref": group, "accepted": true }))
            .collect();
        // Episode groups (issue #581): the client sends one decision per preview
        // group, seeded with "create the episode the heading names". A group whose
        // heading states no NUMBER has no accept-everything answer — the client
        // keeps Apply disabled until the reviewer picks a number or an existing
        // episode (`hasCompleteGroupTargets`), and this harness cannot invent a
        // reviewer decision.
        let (episode_groups, unresolved_groups) =
            episode_group_decisions(&rows, (&episode_id, FIXTURE_EPISODE_NUMBER));
        assert!(
            unresolved_groups.is_empty(),
            "{REPORT} [{label}] the preview carries {} episode group(s) whose heading states no \
             number ({unresolved_groups:?}); the client keeps Apply disabled until the reviewer \
             picks a target, so 'accept everything the preview offers' has no answer here",
            unresolved_groups.len()
        );
        let acknowledgements = distinct_acknowledgements(context);
        println!(
            "{REPORT} [{label}] {} block(s): {} episode group(s) {:?}, {} day group(s) {:?}, \
             {} acknowledgement(s)",
            rows.len(),
            episode_groups.len(),
            episode_groups
                .iter()
                .filter_map(|group| group.get("episode_ref").and_then(Value::as_str))
                .collect::<Vec<_>>(),
            shooting_days.len(),
            day_groups,
            acknowledgements.len(),
        );
        let apply_body = json!({
            "episode_id": episode_id,
            "project_id": project_id,
            "mappings": mappings,
            "accept_as_is": true,
            "edit_distance": 0,
            "episode_groups": episode_groups,
            "shooting_days": shooting_days,
            "uncertainty_acknowledgements": acknowledgements,
            "continuity_selections": [],
        });

        let expectation = match document.mode {
            Some(mode) => mode.expectation(),
            None => corpus_expectation(&rows, &day_groups),
        };
        RoundTrip {
            harness: Arc::clone(self),
            block_id,
            season_id,
            episode_id,
            job_id,
            rows,
            apply_body,
            expectation,
            read_back_budget: match document.mode {
                Some(_) => std::time::Duration::from_secs(120),
                None => std::time::Duration::from_mins(10),
            },
            projection_floor: std::cell::Cell::new(ProjectionFloor::default()),
            stable_reads_needed: if matches!(self.engine, Engine::Live(_)) {
                3
            } else {
                2
            },
            expected_labels: document.labels.map(|labels| {
                labels
                    .into_iter()
                    .map(|label| Some(i64::from(label)))
                    .collect()
            }),
        }
    }
}

/// One imported document, reviewed and ready to apply.
///
/// Splitting the import (`Harness::begin`) from [`Self::apply`] and
/// [`Self::read_back`] is what lets the Gherkin suite apply the SAME review twice
/// for the idempotence step instead of re-importing (and re-billing) the document.
pub struct RoundTrip {
    harness: Arc<Harness>,
    block_id: String,
    season_id: String,
    episode_id: String,
    pub job_id: String,
    /// The preview rows the accept payload was derived from.
    pub rows: Vec<Value>,
    /// The client-identical accept payload built from the preview.
    pub apply_body: Value,
    /// What this document's apply is expected to write — see
    /// [`Mode::expectation`] (fixture) and [`corpus_expectation`] (corpus).
    expectation: Expectation,
    /// How long the read-back may take to settle.
    ///
    /// The fixture writes three scenes; a broadcast episode writes 40 scenes plus
    /// ~28 characters, 18 outfits, 26 pieces and 40 day links, and every one of
    /// those rows is written by a DIFFERENT projector. On a 2-core runner with ~30
    /// projectors running, three scenes settle in seconds and forty do not — the
    /// first live run hit exactly this (`GET /v1/scenes` had not caught up after
    /// 120 s, which is a lag fact the harness has to accommodate, not a defect it
    /// should report). The value is generous on purpose: a real stall still fails,
    /// with the number of scenes that DID become readable.
    read_back_budget: std::time::Duration,
    /// The exact scene numbers the read-back must carry, `None` when the source
    /// states none.
    expected_labels: Option<Vec<Option<i64>>>,
    /// What the applies run through this round trip say they wrote.
    ///
    /// The read-back polls until the read model reflects it — cast links and beats
    /// summed, figures peaked. `CreateScene` emits an EMPTY cast and every
    /// `AssignCharacter`/`AddOutfitBeat` is a separate command projected by its own
    /// handler, so "the scene row is readable" is not evidence for either; and two
    /// equal reads 250 ms apart can both be the incomplete state. The PREVIEW's
    /// counts are deliberately not used: the apply and the grounding guard may
    /// refuse a look, and waiting for a row that never arrives would time out a
    /// correct apply (CodeRabbit review, PR #1072).
    projection_floor: std::cell::Cell<ProjectionFloor>,
    /// How many consecutive identical reads the settle condition requires.
    ///
    /// 2 for the double (its projection is deterministic and in-process); 3 for a
    /// live run, where ~30 projectors share two cores and the pool-acquire latency
    /// alone reaches seconds. Raising it narrows the stable-but-incomplete window
    /// that the floors above cannot cover (per-scene cast links have no apply-side
    /// counter).
    stable_reads_needed: u32,
}

/// Manual: the composition handle and the container guards have no `Debug`, and
/// the cucumber `World` derive requires one. Listing the ids is what a failing
/// scenario actually needs.
impl std::fmt::Debug for RoundTrip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoundTrip")
            .field("job_id", &self.job_id)
            .field("block_id", &self.block_id)
            .field("episode_id", &self.episode_id)
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl RoundTrip {
    /// POST the review and wait for the run's outcome.
    ///
    /// The apply is ASYNCHRONOUS (`202` only dispatches; the worker loop
    /// `build_app` spawned executes it), so the outcome is polled off the job
    /// read — never asserted right after the 202.
    pub async fn apply(&self) -> Value {
        self.apply_with(self.apply_body.clone()).await
    }

    /// POST an explicit review body.
    ///
    /// The replay uses it: a second apply cannot re-send `create { number: 292 }`
    /// once the first one created that episode — the #404 pre-check refuses it with
    /// `episode.number-already-exists`, which the sixth live corpus run reported.
    /// That is not a defect: adoption is CLIENT state (`adoptCreatedEpisode`,
    /// #665), so a retry sends `existing`, exactly as [`Self::replay_body`] builds
    /// it.
    pub async fn apply_with(&self, body: Value) -> Value {
        let app = &self.harness.app;
        let accepted = call_ok(
            app,
            "POST",
            &format!("/v1/ai-import/jobs/{}/apply", self.job_id),
            Some(&self.block_id),
            Some(body),
        )
        .await;
        // The dispatch answer is a run HANDLE (`202 ApplyRunAccepted`): ids and a
        // state, no script content. Printed whole because a wrong handle is what a
        // failing case needs to name.
        println!(
            "{REPORT} apply dispatched: run {} state {}",
            accepted
                .get("run_id")
                .or_else(|| accepted.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>"),
            accepted
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("<no state>")
        );
        let result = poll_apply(app, &self.job_id).await;
        // `ApplyRunOutcome` is an enum. A `failed` run carries no summary, and
        // taking it as one would let the read-back compare the FIRST apply's
        // unchanged rows and call the replay idempotent (CodeRabbit review,
        // PR #1067) — so the failure code is what fails the case.
        let Some(summary) = result.get("succeeded").cloned() else {
            // NOT the whole outcome: its detail carries extraction text (an outfit
            // name, a `draft_ref`, a validation message quoting the row), and this
            // log is published by every scheduled run of a public repository
            // (CodeRabbit review, PR #1072). The problem CODE is the actionable part.
            panic!(
                "{REPORT} the apply run failed instead of applying: state {}, code {}, detail \
                 withheld (script-derived)",
                result
                    .get("failed")
                    .and_then(|failed| failed.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or("<none>"),
                result
                    .get("failed")
                    .and_then(|failed| failed.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("<no code>")
            );
        };
        // Counters only. The summary's `unapplied_outfits` carries outfit NAMES,
        // `unresolved_completeness` carries FIGURE names and `skipped_day_groups`
        // carries day labels — all of it script-derived, all of it printed here by
        // the first version of this line (CodeRabbit review, PR #1072).
        println!(
            "{REPORT} apply result: {} scene(s), {} day(s), {} character(s), {} piece(s), \
             {} outfit(s), {} beat(s), {} assignment(s), {} episode(s), {} planned shoot(s), \
             {} unapplied look(s), {} completeness gap(s)",
            counter(&summary, "applied_count"),
            counter(&summary, "created_days"),
            counter(&summary, "created_characters"),
            counter(&summary, "created_pieces"),
            counter(&summary, "created_outfits"),
            counter(&summary, "created_outfit_beats"),
            counter(&summary, "planned_character_assignments"),
            counter(&summary, "created_episodes"),
            counter(&summary, "planned_scene_shoots"),
            list_len(&summary, "unapplied_outfits"),
            list_len(&summary, "unresolved_completeness"),
        );
        summary
    }

    /// Read the applied rows back over the public read routes.
    ///
    /// The scene ROW, its cast/outfit-beat relations and its day links are written
    /// by different projectors, so one read still races the composition. Poll
    /// until the rows this fixture is expected to write are visible AND two
    /// consecutive reads agree:
    ///
    /// - the settle condition comes from [`Mode::expectation`], so an
    ///   intentionally incomplete document settles instead of burning the
    ///   deadline on a predicate it can never satisfy;
    /// - the stability requirement is what stops a replay comparison from
    ///   accepting the first apply's snapshot: after the second apply a snapshot
    ///   that is still the first apply's is only accepted once it has STOPPED
    ///   changing.
    ///
    /// Returns whether the read settled. The caller asserts on the rows, so it has
    /// to require it — the previous shape returned its last read unconditionally,
    /// which made a timeout indistinguishable from a settled snapshot (CodeRabbit
    /// review, PR #1067).
    ///
    /// `applied_episodes` is a LIST (issue #1083): a preview whose headings number
    /// two episode groups applies its rows into two episodes, and reading only the
    /// first reported the second group's rows as missing — the scene count then
    /// disagreed with the document and the gate called the difference lost rows.
    /// Every id is listed, and the rows are their union in the order the summary
    /// named the episodes (ascending episode number, which is still the document's
    /// own order for the ordinary numbered document).
    pub async fn read_back(
        &self,
        applied_episodes: &[String],
    ) -> (Vec<Value>, Vec<Value>, Vec<Value>, bool) {
        let app = &self.harness.app;
        let deadline = deadline_in(self.read_back_budget.as_secs());
        let list_uris: Vec<String> = applied_episodes
            .iter()
            .map(|episode| format!("/v1/scenes?episode_id={episode}"))
            .collect();
        // The deadline is checked BEFORE each call, never after: a call started with
        // an already-expired budget aborts as `deadline has elapsed`, which reads
        // like a hung route instead of the lag it is (the first live corpus run
        // reported exactly that).
        //
        // Paged (CodeRabbit review, PR #1072): one page of 50 silently truncated a
        // document with more rows, and the count assertion then reported the
        // truncation as projection lag. `list_all` follows `offset` until a short
        // page arrives, which is one page for the three-scene fixture.
        let mut listed: Vec<Value> = Vec::new();
        while std::time::Instant::now() < deadline {
            listed = Vec::new();
            for uri in &list_uris {
                listed.extend(list_all(app, uri, Some(&self.block_id), deadline).await);
            }
            if listed.len() >= self.rows.len() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        // The labels are computed BEFORE the count is asserted so a short read
        // reports WHICH row it lost: `1 of 2` alone cannot distinguish "the second
        // row is missing" from "the numbering shifted" (CodeRabbit review, PR
        // #1072; the spec requires the sequence diagnostic independently of the
        // count).
        let listed_labels: Vec<Option<i64>> = listed
            .iter()
            .map(|scene| scene.get("scene_number").and_then(Value::as_i64))
            .collect();
        assert_eq!(
            listed.len(),
            self.rows.len(),
            "{REPORT} {} of {} applied scenes became readable within {} s (readable labels: \
             {listed_labels:?}, expected: {:?})",
            listed.len(),
            self.rows.len(),
            self.read_back_budget.as_secs(),
            self.expected_labels
        );
        // The public list is ordered by the document's own scene number. Every
        // per-scene assertion below is a lookup by label, so a list that returned
        // the rows in another order would pass all of them (CodeRabbit review,
        // PR #1067).
        //
        // A corpus document states its own label sequence in the manifest, so the
        // expectation is that sequence rather than `1..=n` — an off-by-one that
        // shifts the whole document is exactly what #1023 found behind a green
        // count assertion.
        // `None` means the manifest declared NO label assertion (`labels=-`), and a
        // document that numbers its scenes 2 and 5 is then not a violation: the old
        // fallback compared against `1..=n` and failed a valid override (CodeRabbit
        // review, PR #1072).
        if let Some(expected) = &self.expected_labels {
            // Both diagnostics in ONE assertion: comparing the sequence only after
            // the count matched meant a short read reported "1 of 2" and never said
            // WHICH label was wrong, although the spec requires the sequence
            // diagnostic independently of the count (CodeRabbit review, PR #1072).
            assert_eq!(
                (listed.len(), listed_labels.clone()),
                (expected.len(), expected.clone()),
                "{REPORT} GET {list_uris:?} must list the document's {} declared scene number(s) \
                 {:?} in order, in a list of that length; it listed {} row(s) {:?}",
                expected.len(),
                expected,
                listed.len(),
                listed_labels
            );
        }

        let listed_ids: Vec<String> = listed.iter().map(|scene| id_of(scene, "scene")).collect();
        let days_uris: Vec<String> = applied_episodes
            .iter()
            .map(|episode| format!("/v1/episodes/{episode}/shooting-days"))
            .collect();
        let characters_uri = format!("/v1/characters?season_id={}", self.season_id);
        // `stable_reads` counts how many reads in a row produced the same snapshot;
        // the settle condition needs `stable_reads_needed` of them (2 for the
        // deterministic double, 3 for a loaded live runner).
        let mut previous: Vec<String> = Vec::new();
        let mut stable_reads: u32 = 0;
        // The last COMPLETE read, returned when the budget runs out. Every request
        // below is bounded by the same absolute deadline, and a request STARTED
        // with an expired budget aborts as `deadline has elapsed` — which reads like
        // a hung route instead of the lag it is (the fourth live corpus run reported
        // exactly that on a single `GET /v1/scenes/{id}`). So the budget is checked
        // before each request, and expiry RETURNS what was read instead of panicking.
        let (mut last_scenes, mut last_days, mut last_characters) =
            (Vec::new(), Vec::new(), Vec::new());
        loop {
            if std::time::Instant::now() >= deadline {
                return (last_scenes, last_days, last_characters, false);
            }
            let mut scenes = Vec::with_capacity(listed_ids.len());
            for id in &listed_ids {
                if std::time::Instant::now() >= deadline {
                    return (last_scenes, last_days, last_characters, false);
                }
                scenes.push(
                    await_get_ok(
                        app,
                        &format!("/v1/scenes/{id}"),
                        Some(&self.block_id),
                        deadline,
                    )
                    .await,
                );
            }
            // The union over every applied episode (issue #1083): days are
            // episode-scoped (a multi-episode script repeats `Tag 1` per episode,
            // `workers.rs`), so the second group's days are a separate list that a
            // single-episode read never sees.
            let mut shooting_days: Vec<Value> = Vec::new();
            for uri in &days_uris {
                let (_, days) =
                    call_until(app, "GET", uri, Some(&self.block_id), None, deadline).await;
                shooting_days.extend(days.as_array().cloned().unwrap_or_default());
            }
            // Paged: the season list is ordered by NAME, so a season with more
            // figures than one page silently lost the ones sorting last — and the
            // cast check then reported a present figure as absent (CodeRabbit
            // review, PR #1072).
            let characters = list_all(app, &characters_uri, Some(&self.block_id), deadline).await;

            // What the APPLY said it wrote, checked against what the read model
            // carries — the shared predicate, tested in the fast harness.
            let projections_caught_up =
                ProjectedRows::of(&scenes, characters.len()).reached(self.projection_floor.get());
            let expected = &self.expectation;
            let expected_now =
                projections_caught_up
                    && expected.days.is_none_or(|days| shooting_days.len() == days)
                    && expected
                        .characters
                        .is_none_or(|expected_characters| characters.len() == expected_characters)
                    && expected
                        .cast
                        .as_ref()
                        .is_none_or(|cast| scenes.len() == cast.len())
                    && scenes.iter().enumerate().all(|(index, scene)| {
                        expected.cast.as_ref().is_none_or(|cast| {
                            array_len(scene, "assigned_characters") == cast[index]
                        }) && expected
                            .beats
                            .as_ref()
                            .is_none_or(|beats| array_len(scene, "outfit_beats") == beats[index])
                            && (!expected.scheduled || array_len(scene, "shooting_day_ids") == 1)
                    });
            let snapshot = snapshot_of(&scenes, &shooting_days, &characters);
            if snapshot == previous {
                stable_reads += 1;
            } else {
                stable_reads = 1;
                previous = snapshot;
            }
            if expected_now && stable_reads >= self.stable_reads_needed {
                // Post-condition, and the guard the finding asked for: reporting
                // "settled" is only legitimate through the projection floor. If a
                // later edit drops the floor from `expected_now` — "the scenes are
                // there, so we are done" — this trips instead of silently passing a
                // read that never saw the apply's cast links, beats or figures
                // (CodeRabbit review, PR #1072).
                let readable = ProjectedRows::of(&scenes, characters.len());
                assert!(
                    readable.reached(self.projection_floor.get()),
                    "{REPORT} the read-back is about to report a settled read that has NOT \
                     caught up with the apply: {readable:?} < {:?}",
                    self.projection_floor.get()
                );
                return (scenes, shooting_days, characters, true);
            }
            last_scenes = scenes;
            last_days = shooting_days;
            last_characters = characters;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    /// The episodes the apply actually wrote to, in the summary's own order.
    ///
    /// Not necessarily the one `begin` created: a preview that carries episode
    /// metadata is applied per GROUP, and the client's seeded default creates the
    /// episode the group's heading names. The first live corpus run proved the cost
    /// of assuming otherwise — the 40 rows went to a freshly created episode 292
    /// while the read-back asked the empty one `begin` had made, and reported
    /// "0 of 40 applied scenes became readable" (#1047).
    ///
    /// EVERY reported entry, not the first (issue #1083): a preview whose headings
    /// number two episode groups applies into two episodes, and `first()` made the
    /// second group's rows unreachable — the scene count then disagreed with the
    /// document and the gate reported the difference as lost rows.
    ///
    /// `fallback` is the episode to read when the summary names none — `begin`'s own
    /// episode for a first apply, and the ADOPTED one for a replay: a no-op replay
    /// creates nothing, so its `applied_episodes` is empty by design and falling back
    /// to `begin`'s (empty) episode reported "0 of 40 applied scenes" on the eighth
    /// live corpus run. The fallback entry carries no `number`, which is what tells
    /// [`Self::replay_body`] that it is the summary's absence speaking, not a group's
    /// own target.
    fn applied_episodes(summary: &Value, fallback: &str) -> Vec<AppliedEpisode> {
        applied_episodes::from_summary(summary, fallback)
    }

    /// The review body a RETRY sends: every episode group that would CREATE an
    /// episode points at the episode THAT GROUP'S OWN NUMBER produced.
    ///
    /// This is `adoptCreatedEpisode` (#665) as the client performs it — the client
    /// flips each group after an in-preview create, because the server cannot guess
    /// it. Per GROUP, not per apply (issue #1083): a preview whose headings number
    /// two episode groups creates two episodes, and folding both onto the first
    /// would replay the second group's rows into the wrong episode. The summary's
    /// `applied_episodes[].number` is what makes the group-to-episode pairing
    /// possible without a second round trip.
    ///
    /// A group whose number produced no episode is left as it was: re-sending
    /// `create(n)` for a group that genuinely created nothing is the honest replay,
    /// and inventing an episode for it would apply its rows where the first apply
    /// did not.
    ///
    /// A preview without episode metadata produces a body identical to the original,
    /// so the fixture's replay is unchanged.
    pub fn replay_body(&self, applied: &[AppliedEpisode]) -> Value {
        let mut body = self.apply_body.clone();
        if let Some(groups) = body.get_mut("episode_groups").and_then(Value::as_array_mut) {
            for group in groups {
                // The pairing rule lives in [`applied_episodes::adopt`], with its own
                // tests in the fast job (issue #1083).
                let adopted = group
                    .get("target")
                    .and_then(|target| applied_episodes::adopt(target, applied))
                    .map(str::to_owned);
                if let Some(adopted) = adopted {
                    group["target"] = json!({
                        "kind": "existing",
                        "episode_id": adopted,
                    });
                }
            }
        }
        body
    }

    /// The reviewer's CONTINUITY decisions, read off an apply's own gap report.
    ///
    /// A wardrobe gap the preview OFFERED candidates for (`offered_candidates`
    /// non-empty) is resolvable; one without candidates is not ("the server had
    /// nothing script-grounded to offer", `completeness.rs`). A reviewer who
    /// accepts everything the preview offers therefore selects the first offered
    /// candidate of every resolvable gap — the one thing the accept-everything
    /// payload could not express before, which left 28 of 101 undressed figures on
    /// the first measured corpus run (`continuity_selections: []`).
    ///
    /// The `character_identity` and the candidate come from the server's report,
    /// so the harness never re-derives the client-side gap pairing (which resolves
    /// a candidate's `source_draft_ref` back through the preview — see
    /// `frontend-flutter/lib/features/ai_import/import_jobs/continuity_gap.dart`).
    /// Only the row INDEX is looked up here, because the wire selection addresses
    /// a preview row position and the report names a `draft_ref`.
    #[must_use]
    pub fn continuity_selections(&self, gap_report: &Outcome) -> Vec<Value> {
        let mut selections = Vec::new();
        for gap in gap_report.gaps() {
            if gap.get("field").and_then(Value::as_str) != Some("cast_look") {
                continue;
            }
            let candidates = gap
                .get("offered_candidates")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let (Some(candidate), Some(identity)) = (
                candidates.first().and_then(Value::as_str),
                gap.get("character")
                    .and_then(|character| character.get("identity"))
                    .and_then(Value::as_str),
            ) else {
                continue;
            };
            let Some(scene_index) =
                gap.get("draft_ref")
                    .and_then(Value::as_str)
                    .and_then(|draft_ref| {
                        self.rows.iter().position(|row| {
                            row.get("draft_ref").and_then(Value::as_str) == Some(draft_ref)
                        })
                    })
            else {
                continue;
            };
            selections.push(json!({
                "scene_index": scene_index,
                "character_identity": identity,
                "candidate": candidate,
            }));
        }
        selections
    }

    /// [`Self::replay_body`], plus the continuity decisions the FIRST apply's own
    /// gap report offered.
    ///
    /// This is the second review round a real client performs after reading the
    /// verdict: every created episode is adopted (it exists), every other decision
    /// is the reviewer's original one, and every resolvable wardrobe gap is
    /// resolved.
    #[must_use]
    pub fn gap_resolving_body(&self, outcome: &Outcome) -> Value {
        let mut body = self.replay_body(&outcome.episodes);
        let selections = self.continuity_selections(outcome);
        body["continuity_selections"] = Value::Array(selections);
        body
    }

    /// The whole path: apply once and read back.
    pub async fn run(&self) -> Outcome {
        let read_episode = self.episode_id.clone();
        self.run_with(self.apply_body.clone(), std::slice::from_ref(&read_episode))
            .await
    }

    /// Apply an explicit review body, then read it back.
    ///
    /// `read_episodes` is the fallback the read-back uses when the apply names no
    /// episode of its own: `begin`'s own episode for a first apply, and EVERY
    /// episode the previous apply wrote to for a replay — a two-group document
    /// reads BOTH back, so a one-id fallback would report one group's rows as lost
    /// (issue #1083).
    pub async fn run_with(&self, body: Value, read_episodes: &[String]) -> Outcome {
        let summary = self.apply_with(body).await;
        // The apply's own counters become the read-back's floors BEFORE the first
        // read: "the scenes are readable" is not evidence that their cast and beat
        // relations projected, because each is a different command and projector
        // (CodeRabbit review, PR #1072).
        self.projection_floor
            .set(self.projection_floor.get().extended(&summary));
        // `read_episodes` is never empty in practice, and an empty fallback would be
        // an empty URL segment ("0 of 3 applied scenes" for a read that asked the
        // wrong thing) — so an empty call is named here instead of degrading.
        let fallback = read_episodes.first().unwrap_or_else(|| {
            panic!("{REPORT} run_with needs at least one episode to fall back to")
        });
        let applied = Self::applied_episodes(&summary, fallback);
        let ids: Vec<String> = applied.iter().map(|episode| episode.id.clone()).collect();
        let (scenes, shooting_days, characters, settled) = self.read_back(&ids).await;
        Outcome {
            job_id: self.job_id.clone(),
            episodes: applied,
            summary,
            scenes,
            shooting_days,
            characters,
            settled,
        }
    }
}

/// The distinct group keys a preview carries for `field` (`day:` / `ep:`).
fn distinct_group_keys(
    rows: &[Value],
    field: &str,
    number_prefix: &str,
    label_prefix: &str,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for row in rows {
        let Some(group) = row.get(field).filter(|value| !value.is_null()) else {
            continue;
        };
        let key = group
            .get("number")
            .and_then(Value::as_i64)
            .map(|number| format!("{number_prefix}{number}"))
            .or_else(|| {
                // `core::ai::DraftEpisode::group_key` falls back to the TITLE
                // (`ep-t:<title>`); a shooting day falls back to its LABEL
                // (`day-l:<label>`). Both refs travel verbatim in the apply
                // request, so the prefixes are not interchangeable.
                group
                    .get("label")
                    .or_else(|| group.get("title"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| format!("{label_prefix}{}", text.trim()))
            });
        if let Some(key) = key
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
}

/// One decision per preview episode group, seeded the way the client seeds it:
/// create the episode the group's heading names (`Create { number, name }`).
///
/// Returns the wire decisions and the refs that have no accept-everything answer —
/// a group whose heading carries a title but no number. The ref derivation matches
/// `core::ai::episode_group_refs` (`ep:<n>` / `ep-t:<title>`), because the apply
/// endpoint validates the request's decisions against exactly that list.
///
/// The four double modes produce no episode metadata, so this path is exercised
/// only by the live corpus run — which is why the decision is built from the
/// PREVIEW rather than hardcoded to `[]` (issue #1047).
fn episode_group_decisions(rows: &[Value], bootstrap: (&str, i64)) -> (Vec<Value>, Vec<String>) {
    let (bootstrap_id, bootstrap_number) = bootstrap;
    let mut seen: Vec<String> = Vec::new();
    let mut decisions = Vec::new();
    let mut unresolved = Vec::new();
    for row in rows {
        let Some(episode) = row.get("episode").filter(|value| !value.is_null()) else {
            continue;
        };
        let number = episode.get("number").and_then(Value::as_i64);
        let title = episode
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty());
        let reference = number.map_or_else(
            || title.map(|title| format!("ep-t:{}", title.trim())),
            |number| Some(format!("ep:{number}")),
        );
        let Some(reference) = reference else {
            continue;
        };
        if seen.contains(&reference) {
            continue;
        }
        seen.push(reference.clone());
        match number {
            // The number `begin` already created is TAKEN: asking the server to
            // create it again is refused before dispatch with
            // `409 episode.number-already-exists` (#404 pre-check + ADR-036
            // reservation), and the sweep would die on a collision the harness
            // built itself (CodeRabbit review, PR #1072). A group that names it
            // targets the episode that exists — which is what `adoptCreatedEpisode`
            // expresses in the client.
            Some(number) if number == bootstrap_number => decisions.push(json!({
                "episode_ref": reference,
                "target": {
                    "kind": "existing",
                    "episode_id": bootstrap_id,
                },
            })),
            Some(number) => decisions.push(json!({
                "episode_ref": reference,
                "target": {
                    "kind": "create",
                    "number": number,
                    "name": title,
                },
            })),
            // A title without a number: `EpisodeTarget::Create` requires one, and
            // pointing it at an existing episode would be inventing a decision.
            None => unresolved.push(reference),
        }
    }
    (decisions, unresolved)
}

/// Acknowledge every distinct BLOCKING `field_ambiguity` uncertainty exactly once
/// — the client-identical accept, not "acknowledge everything".
fn distinct_acknowledgements(context: &Value) -> Vec<Value> {
    let mut seen: Vec<(i64, String)> = Vec::new();
    let mut out = Vec::new();
    for uncertainty in context
        .get("uncertainties")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        // "Blocking" is NOT a wire field: `core::ai::Uncertainty` carries only
        // `kind`, and `UncertaintyKind::blocks_apply()` decides — `field_ambiguity`
        // blocks, `dropped_row` does not (the surviving data is not uncertain).
        // An absent `kind` is the `#[serde(default)]` field ambiguity, which is why
        // an older stored preview keeps gating exactly as it did.
        //
        // This used to read a `blocking: bool` that does not exist, so a preview
        // carrying ANY real uncertainty produced an EMPTY acknowledgement list and
        // the apply answered `409 ai-import.apply-blocked`. The PR gate never saw
        // it because the double answers `"uncertainties": []` — found by the first
        // live corpus run (issue #1047).
        let blocking = uncertainty
            .get("kind")
            .and_then(Value::as_str)
            .is_none_or(|kind| kind == "field_ambiguity");
        if !blocking {
            continue;
        }
        let Some(scene_index) = uncertainty.get("scene_index").and_then(Value::as_i64) else {
            continue;
        };
        let Some(field) = uncertainty.get("field").and_then(Value::as_str) else {
            continue;
        };
        if seen
            .iter()
            .any(|(index, name)| *index == scene_index && name == field)
        {
            continue;
        }
        seen.push((scene_index, field.to_owned()));
        out.push(json!({ "scene_index": scene_index, "field": field }));
    }
    out
}

/// Poll the job read until the apply run has recorded its result.
///
/// Returns the RAW `ApplyRunOutcome` — `succeeded` or `failed` — because the
/// caller has to reject a failed run instead of reading it as a summary.
async fn poll_apply(app: &Router, job_id: &str) -> Value {
    let deadline = deadline_in(180);
    loop {
        let (_, job) = call_until(
            app,
            "GET",
            &format!("/v1/ai-import/jobs/{job_id}"),
            None,
            None,
            deadline,
        )
        .await;
        let job = job.get("job").cloned().unwrap_or(job);
        if let Some(result) = job.get("apply_result").filter(|value| !value.is_null()) {
            return result.clone();
        }
        let state = job
            .get("apply_state")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned();
        assert!(
            std::time::Instant::now() < deadline,
            "{REPORT} job {job_id} never recorded an apply result; apply_state {state}, {}",
            recorded_reason(&job)
        );
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

// ---------------------------------------------------------------------------
// Waiting on the read model (never on a projection, never on a bare sleep)
// ---------------------------------------------------------------------------

/// Wait until the block's member list shows `role`.
///
/// Public read (`GET /blocks/{id}/members`), bounded in time — the role grant is
/// an event and the credential gate reads the projection.
async fn await_role(app: &Router, block_id: &str, role: &str) {
    let uri = format!("/v1/blocks/{block_id}/members");
    let deadline = deadline_in(30);
    loop {
        let (status, value) = call_until(app, "GET", &uri, Some(block_id), None, deadline).await;
        let granted = status.is_success()
            && value.as_array().is_some_and(|members| {
                members
                    .iter()
                    .any(|member| member.get("role").and_then(Value::as_str) == Some(role))
            });
        if granted {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{REPORT} {uri} never showed a {role}; last answer {status} with {} — the body is \
             withheld (a read route carries the document's own text)",
            body_shape(&value)
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Wait until a public read route answers 2xx for `uri`, within `deadline`.
///
/// Commands append to the event store; the read model catches up asynchronously
/// through the projectors `build_app` spawned. A harness that asserted
/// immediately would race its own composition — and the honest way to wait is a
/// bounded poll of the SAME public read a user would perform, never a projection
/// query (issue #1045 forbids those) and never a fixed sleep.
///
/// `deadline` is the ENCLOSING wait's deadline, not a fresh budget per attempt:
/// a nested wait that started its own 30 s timer could outlive the poll that owns
/// it (CodeRabbit review, PR #1067).
async fn await_get_ok(
    app: &Router,
    uri: &str,
    block: Option<&str>,
    deadline: std::time::Instant,
) -> Value {
    loop {
        let (status, value) = call_until(app, "GET", uri, block, None, deadline).await;
        if status.is_success() {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{REPORT} GET {uri} never became readable; last answer {status} with {} — the body \
             is withheld (a read route carries the document's own text)",
            body_shape(&value)
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// One field of a row.
///
/// The identity arrays are compared as SETS: they come from a projection join
/// whose row order the harness cannot see, so treating them as ordered would make
/// the snapshot flap without a single row having changed. The beat array keeps its
/// order — `order` is part of its meaning.
fn normalised_field(key: &str, value: &Value) -> String {
    match (key, value) {
        ("assigned_characters" | "shooting_day_ids", Value::Array(items)) => {
            let mut rendered: Vec<String> = items.iter().map(normalised).collect();
            rendered.sort_unstable();
            format!("[{}]", rendered.join(","))
        }
        _ => normalised(value),
    }
}

/// The length of a JSON array field (`0` when absent).
fn array_len(value: &Value, field: &str) -> usize {
    value
        .get(field)
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// One comparable snapshot of the public rows, for the stability requirement of
/// [`RoundTrip::read_back`].
fn snapshot_of(scenes: &[Value], days: &[Value], characters: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    for (what, rows) in [("character", characters), ("day", days), ("scene", scenes)] {
        for row in rows {
            lines.push(format!("{what}:{}", normalised(row)));
        }
    }
    lines
}

/// A row with its legitimately moving fields removed: `version` and `updated_at`
/// advance on every write, and the quality scores are filled in by a later,
/// best-effort scoring pass. Everything else is the row itself.
fn normalised(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut parts: Vec<String> = map
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "version" | "updated_at" | "scene_score" | "synopsis_score"
                    )
                })
                .map(|(key, value)| format!("{key}={}", normalised_field(key, value)))
                .collect();
            parts.sort_unstable();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(normalised).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

fn id_of(value: &Value, what: &str) -> String {
    value.get("id").and_then(Value::as_str).map_or_else(
        || {
            panic!(
                "{REPORT} the {what} response carries no id; it has {}",
                body_shape(value)
            )
        },
        str::to_owned,
    )
}

/// POST a raw PDF as the AI import body.
async fn post_pdf(app: &Router, uri: &str, block_id: &str, pdf: &[u8]) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("x-active-block", block_id)
        .header(header::CONTENT_TYPE, "application/pdf")
        .header("x-document-filename", "round-trip.pdf")
        .body(Body::from(pdf.to_vec()))
        .expect("the upload request builds");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("the composed router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("the upload body is readable");
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert!(
        status.is_success(),
        "upload answered {status}: {}",
        problem_skeleton(&value)
    );
    value
}

/// Poll the job read until the import worker finished, bounded in TIME (never a
/// bare sleep loop): a stuck worker must fail the case, not hang CI.
async fn poll_job(app: &Router, job_id: &str, budget: std::time::Duration) -> Value {
    let deadline = deadline_in(budget.as_secs());
    loop {
        // Checked BEFORE the call: a request started with an expired budget aborts
        // as `deadline has elapsed`, which reads like a hung route instead of the
        // slow extraction it is (the seventh live corpus run hit exactly that).
        assert!(
            std::time::Instant::now() < deadline,
            "{REPORT} job {job_id} did not finish within {} s",
            budget.as_secs()
        );
        let (_, job) = call_until(
            app,
            "GET",
            &format!("/v1/ai-import/jobs/{job_id}"),
            None,
            None,
            deadline,
        )
        .await;
        let job = job.get("job").cloned().unwrap_or(job);
        let status = job
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // Terminal states only: `pending` is the row the enqueue wrote before a
        // worker claimed it, so treating it as done asserts against a job that
        // has not started (and a preview that does not exist yet).
        if matches!(
            status.as_str(),
            "succeeded" | "failed" | "dead_letter" | "payload_unavailable"
        ) {
            return job;
        }
        if let Some(error) = job.get("last_error").and_then(Value::as_str) {
            // The MESSAGE is withheld: it quotes extraction rows (a scene heading,
            // an outfit name), and this line repeats on every poll of a PUBLIC
            // workflow log. What a maintainer needs is the state and the fact that
            // the server recorded a reason — the code comes from the terminal
            // outcome, where it is structured (CodeRabbit review, PR #1072).
            println!(
                "{REPORT} job {job_id} status {status}: a reason is recorded ({} char(s), \
                 withheld — it quotes extraction rows)",
                error.chars().count()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}
