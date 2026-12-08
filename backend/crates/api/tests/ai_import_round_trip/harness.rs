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
//! read routes. The two things it does NOT take from production are deliberate:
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
const REPORT: &str = "[round-trip]";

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
}

/// The named figure each scene's `UndressedCastMember` answer drops the look of —
/// the LAST speaker line of that scene, which is exactly what `scene_of_chunk`
/// withholds. The gap report and the read-back are both compared against this, so
/// a verdict that names the wrong figure fails here instead of being filtered
/// away (CodeRabbit review, PR #1067).
pub const UNDRESSED: &[(u32, &str)] = &[(1, "BEN"), (2, "ANNA"), (3, "BEN")];

/// What one mode's apply is expected to WRITE — the settle condition of
/// [`RoundTrip::read_back`].
#[derive(Debug, Clone, Copy)]
struct Expectation {
    /// The shooting days the episode is expected to carry.
    days: usize,
    /// The characters the season is expected to carry.
    characters: usize,
    /// Whether every scene is expected to be SCHEDULED on one day.
    scheduled: bool,
    /// The cast size each scene is expected to carry, in list order.
    ///
    /// Per scene, not "≥ 0": a scene whose relations have not projected yet
    /// carries an empty cast and an empty beat list, so a predicate that only
    /// checks `beats >= cast` (or skips the check for an incomplete mode) settles
    /// on two reads of the same unmaterialised state (CodeRabbit review,
    /// PR #1067).
    cast: &'static [usize],
    /// The outfit beats each scene is expected to carry, in list order.
    beats: &'static [usize],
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
                days: 1,
                characters: 2,
                scheduled: true,
                cast: &[2, 1, 1],
                beats: &[2, 1, 1],
            },
            // The LAST speaker of each scene loses its look (scene 1 keeps ANNA,
            // scenes 2 and 3 keep nobody); the day group is untouched.
            Self::UndressedCastMember => Expectation {
                days: 1,
                characters: 2,
                scheduled: true,
                cast: &[2, 1, 1],
                beats: &[1, 0, 0],
            },
            // No row carries a day: nothing is scheduled and no day exists.
            Self::MissingDay => Expectation {
                days: 0,
                characters: 2,
                scheduled: false,
                cast: &[2, 1, 1],
                beats: &[2, 1, 1],
            },
        }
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
        "uncertainties": [],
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
        "episode": Value::Null,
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
/// The live/nightly mode reads the manifest instead — same assertions, real
/// documents.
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
    fn publish_environment(&self, provider_base_url: &str) {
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
        set_env("AI_IMPORT_TEST_PROVIDER_BASE_URL", provider_base_url);
    }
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
        "{method} {uri} answered {status}: {value}"
    );
    value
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
    pub episode_id: String,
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
                panic!(
                    "{REPORT} the apply summary carries created_days: {}",
                    self.summary
                )
            });
        field.as_u64().unwrap_or_else(|| {
            panic!(
                "{REPORT} created_days is a number, got {field}: {}",
                self.summary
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
        const APPENDS: [&str; 6] = [
            "created_days",
            "created_outfits",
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
            "{REPORT} [{label}] job {} episode {}: {} scene(s), {} day(s)",
            self.job_id,
            self.episode_id,
            self.scenes.len(),
            self.shooting_days.len()
        );
        for scene in &self.scenes {
            println!(
                "{REPORT}   scene {:?} summary={:?} cast={} beats={} days={}",
                scene.get("scene_number"),
                scene.get("summary"),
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
    mock: MockProvider,
    _stack: Stack,
    _booted: api::composition::BootedApp,
}

/// The process-wide composition. `tokio::sync::OnceCell` because booting is
/// async and must happen exactly once even when scenarios race for it.
static SHARED: tokio::sync::OnceCell<Arc<Harness>> = tokio::sync::OnceCell::const_new();

impl Harness {
    /// Boot the stack + the composition, or hand back the one already booted.
    pub async fn shared() -> Arc<Self> {
        let shared = SHARED
            .get_or_init(|| async {
                let mock = MockProvider::start(Mode::Complete).await;
                println!("{REPORT} double at {}", mock.base_url);
                let stack = Stack::start().await;
                stack.publish_environment(&mock.base_url);
                let booted = api::composition::build_app()
                    .await
                    .expect("the real composition boots against the container stack");
                let app = booted.router();
                Arc::new(Self {
                    app,
                    mock,
                    _stack: stack,
                    _booted: booted,
                })
            })
            .await;
        Arc::clone(shared)
    }

    /// Start one document's import with `mode` as the model's answer.
    ///
    /// Everything from the hierarchy down to the derived accept payload happens
    /// here; `apply`/`read_back` are the steps after the reviewer's click.
    pub async fn begin(self: &Arc<Self>, mode: Mode, label: &str) -> RoundTrip {
        println!("{REPORT} [{label}] model double mode {mode:?}");
        self.mock.set_mode(mode);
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
                "number": 7,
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
                "provider": "round-trip-double",
                "secret": "test-double-secret",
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
        let config = call_ok(
            app,
            "POST",
            "/v1/ai-import/config",
            Some(&block_id),
            Some(json!({
                "provider": "openai",
                "assistant_model": "round-trip-double",
                "image_model": Value::Null,
                "prompts": prompts,
                "vault_key_id": vault_key_id,
                "cost_display_preference": "token",
            })),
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
        let pdf = script_pdf(label);
        let upload = post_pdf(app, "/v1/ai-import/scripts", &block_id, &pdf).await;
        let job_id = upload.as_str().map_or_else(
            || panic!("{REPORT} the upload returns a job id: {upload}"),
            str::to_owned,
        );
        println!(
            "{REPORT} [{label}] uploaded {} bytes as job {job_id}",
            pdf.len()
        );

        let job = poll_job(app, &job_id).await;
        assert_eq!(
            job.get("status").and_then(Value::as_str),
            Some("succeeded"),
            "{REPORT} [{label}] the import must succeed: {job}"
        );

        let preview = call_ok(
            app,
            "GET",
            &format!("/v1/ai-import/jobs/{job_id}/preview"),
            Some(&block_id),
            None,
        )
        .await;
        let payload = preview
            .get("preview")
            .unwrap_or_else(|| panic!("{REPORT} the preview response is an envelope: {preview}"));
        // `AiPreviewPayload` is internally tagged:
        // `{ "kind": "script", "data": ScriptContext }`.
        let context = payload.get("data").unwrap_or(payload);
        let rows = context
            .get("scenes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            rows.len(),
            3,
            "{REPORT} [{label}] the document states three scenes: {}",
            serde_json::to_string(context).unwrap_or_default()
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
        let day_groups = distinct_group_keys(&rows, "shooting_day", "day:");
        let shooting_days: Vec<Value> = day_groups
            .iter()
            .map(|group| json!({ "day_ref": group, "accepted": true }))
            .collect();
        let acknowledgements = distinct_acknowledgements(context);
        let apply_body = json!({
            "episode_id": episode_id,
            "project_id": project_id,
            "mappings": mappings,
            "accept_as_is": true,
            "edit_distance": 0,
            "episode_groups": [],
            "shooting_days": shooting_days,
            "uncertainty_acknowledgements": acknowledgements,
            "continuity_selections": [],
        });

        RoundTrip {
            harness: Arc::clone(self),
            block_id,
            season_id,
            episode_id,
            job_id,
            rows,
            apply_body,
            expectation: mode.expectation(),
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
    /// What this document's apply is expected to write — see [`Mode::expectation`].
    expectation: Expectation,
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
        let app = &self.harness.app;
        let accepted = call_ok(
            app,
            "POST",
            &format!("/v1/ai-import/jobs/{}/apply", self.job_id),
            Some(&self.block_id),
            Some(self.apply_body.clone()),
        )
        .await;
        println!(
            "{REPORT} apply dispatched: {}",
            serde_json::to_string(&accepted).unwrap_or_default()
        );
        let result = poll_apply(app, &self.job_id).await;
        // `ApplyRunOutcome` is an enum. A `failed` run carries no summary, and
        // taking it as one would let the read-back compare the FIRST apply's
        // unchanged rows and call the replay idempotent (CodeRabbit review,
        // PR #1067) — so the failure code is what fails the case.
        let Some(summary) = result.get("succeeded").cloned() else {
            panic!(
                "{REPORT} the apply run failed instead of applying: {}",
                serde_json::to_string(&result).unwrap_or_default()
            );
        };
        println!(
            "{REPORT} apply result: {}",
            serde_json::to_string(&summary).unwrap_or_default()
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
    pub async fn read_back(&self) -> (Vec<Value>, Vec<Value>, Vec<Value>, bool) {
        let app = &self.harness.app;
        let deadline = deadline_in(120);
        let list_uri = format!("/v1/scenes?episode_id={}&limit=50", self.episode_id);
        let listed = loop {
            let (_, listed_response) =
                call_until(app, "GET", &list_uri, Some(&self.block_id), None, deadline).await;
            let listed: Vec<Value> = listed_response
                .as_array()
                .cloned()
                .or_else(|| {
                    listed_response
                        .get("items")
                        .and_then(Value::as_array)
                        .cloned()
                })
                .unwrap_or_default();
            if listed.len() >= self.rows.len() || std::time::Instant::now() >= deadline {
                break listed;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        };
        assert_eq!(
            listed.len(),
            self.rows.len(),
            "{REPORT} {} of {} applied scenes became readable",
            listed.len(),
            self.rows.len()
        );
        // The public list is ordered by the document's own scene number. Every
        // per-scene assertion below is a lookup by label, so a list that returned
        // the rows in another order would pass all of them (CodeRabbit review,
        // PR #1067).
        let labels: Vec<Option<i64>> = listed
            .iter()
            .map(|scene| scene.get("scene_number").and_then(Value::as_i64))
            .collect();
        let expected: Vec<Option<i64>> = (1..=self.rows.len() as i64).map(Some).collect();
        assert_eq!(
            labels,
            expected,
            "{REPORT} GET {list_uri} must list scenes 1..={} in order",
            self.rows.len()
        );

        let listed_ids: Vec<String> = listed.iter().map(|scene| id_of(scene, "scene")).collect();
        let days_uri = format!("/v1/episodes/{}/shooting-days", self.episode_id);
        let characters_uri = format!("/v1/characters?season_id={}&limit=50", self.season_id);
        let mut previous: Option<Vec<String>> = None;
        loop {
            let mut scenes = Vec::with_capacity(listed_ids.len());
            for id in &listed_ids {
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
            let (_, days) =
                call_until(app, "GET", &days_uri, Some(&self.block_id), None, deadline).await;
            let shooting_days = days.as_array().cloned().unwrap_or_default();
            let (_, characters) = call_until(
                app,
                "GET",
                &characters_uri,
                Some(&self.block_id),
                None,
                deadline,
            )
            .await;
            let characters = characters.as_array().cloned().unwrap_or_default();

            let expected = self.expectation;
            let expected_now = shooting_days.len() == expected.days
                && characters.len() == expected.characters
                && scenes.len() == expected.cast.len()
                && scenes.iter().enumerate().all(|(index, scene)| {
                    array_len(scene, "assigned_characters") == expected.cast[index]
                        && array_len(scene, "outfit_beats") == expected.beats[index]
                        && (!expected.scheduled || array_len(scene, "shooting_day_ids") == 1)
                });
            let snapshot = snapshot_of(&scenes, &shooting_days, &characters);
            if expected_now && previous.as_deref() == Some(snapshot.as_slice()) {
                return (scenes, shooting_days, characters, true);
            }
            previous = Some(snapshot);
            if std::time::Instant::now() >= deadline {
                return (scenes, shooting_days, characters, false);
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    /// The whole path: apply once and read back.
    pub async fn run(&self) -> Outcome {
        let summary = self.apply().await;
        let (scenes, shooting_days, characters, settled) = self.read_back().await;
        Outcome {
            job_id: self.job_id.clone(),
            episode_id: self.episode_id.clone(),
            summary,
            scenes,
            shooting_days,
            characters,
            settled,
        }
    }
}

/// The distinct group keys a preview carries for `field` (`day:` / `ep:`).
fn distinct_group_keys(rows: &[Value], field: &str, prefix: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for row in rows {
        let Some(group) = row.get(field).filter(|value| !value.is_null()) else {
            continue;
        };
        let key = group
            .get("number")
            .and_then(Value::as_i64)
            .map(|number| format!("{prefix}{number}"))
            .or_else(|| {
                group
                    .get("label")
                    .and_then(Value::as_str)
                    .map(|label| format!("day-l:{label}"))
            });
        if let Some(key) = key
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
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
        if !uncertainty
            .get("blocking")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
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
            "{REPORT} job {job_id} never recorded an apply result; apply_state {state}: {}",
            serde_json::to_string(&job).unwrap_or_default()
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
            "{REPORT} {uri} never showed a {role}; last answer {status}: {value}"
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
            "{REPORT} GET {uri} never became readable; last answer {status}: {value}"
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
        || panic!("{REPORT} the {what} response carries an id: {value}"),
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
    assert!(status.is_success(), "upload answered {status}: {value}");
    value
}

/// Poll the job read until the import worker finished, bounded in TIME (never a
/// bare sleep loop): a stuck worker must fail the case, not hang CI.
async fn poll_job(app: &Router, job_id: &str) -> Value {
    let deadline = deadline_in(240);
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
            println!("{REPORT} job {job_id} status {status}: {error}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{REPORT} job {job_id} did not finish within the deadline; last status {status}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}
