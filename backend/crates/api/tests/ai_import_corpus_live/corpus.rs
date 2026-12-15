// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! The out-of-tree Golden Corpus as a round-trip document source.
//!
//! `config/ai_eval_corpus.tsv` is the ONE place that states what "the corpus"
//! means (ADR-041 `D8`, issue #959), and `crates/infra/tests/ai_document_eval_corpus.rs`
//! already reads it for the extraction sweep. The HTTP round trip needs the same
//! statement for a different question — not "does the parser segment this
//! document" but "does the document's own scene count reach the read model" — so
//! it reads the same manifest instead of inventing a second list that could drift
//! from it (issue #1047 criterion 10).
//!
//! The PDFs are confidential third-party IP and never enter Git: the directory
//! comes from `AI_EVAL_CORPUS_DIR` (materialised by
//! `integration-tests/tests/ai_gdrive_corpus_materialize.rs`), while the manifest
//! stays in the repository.
//!
//! **What this module deliberately does NOT do.** It does not assert the
//! extraction — how the parser chunks, numbers and classifies a document is the
//! infra sweep's contract, and duplicating it here would turn one contract into
//! two. It publishes only the facts the round trip needs: which manifest rows are
//! scripts, how many scenes each declares, which scene numbers its own index
//! lists, and which figures (with which category) the document declares.
//!
//! The cast column is shared with the infra sweep, not duplicated: the same
//! `cast=<name>:<category>,…` grammar, the same three categories. The two suites
//! ask different questions of it — the infra sweep asks "does the parsed
//! `CastDirectory` resolve this figure", the round trip asks "did this figure
//! reach the READ MODEL with the category the document declares" — but they read
//! one statement of the cast, so a hand-edit cannot make them disagree.
//!
//! The module is pure (no env reads, no IO beyond reading the two files it is
//! handed), so its parsing is unit-tested in
//! `crates/api/tests/ai_import_corpus_manifest.rs` — a `harness = false` cucumber
//! runner has no libtest and could not run them.

// Compiled into three targets (the manifest contract test, and both runners through
// the shared harness); the cap is read by the live runner alone. One documented
// module-level allow, because `#[expect]` would be unfulfilled in the target that
// DOES use it and `#[allow]` on an item is rejected by `clippy::allow_attributes`.
#![allow(
    dead_code,
    reason = "one module, three targets: the corpus cap is read by the live runner only"
)]

use std::path::{Path, PathBuf};

/// The corpus directory: a local folder of the confidential PDFs.
pub const CORPUS_ENV: &str = "AI_EVAL_CORPUS_DIR";

/// Optional cap on the number of documents, for a cheap local run against a paid
/// provider. Unset means "the whole manifest".
///
/// Used by the live runner alone; the fixture runner compiles this module through
/// the shared harness and never caps anything.
pub const LIMIT_ENV: &str = "AI_EVAL_CORPUS_LIMIT";

/// One manifest row this round trip can drive: a script with a declared scene
/// count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusDocument {
    /// The file name inside [`CORPUS_ENV`]'s directory.
    pub file: String,
    /// The scene count the corpus owner states for this document.
    pub scenes: usize,
    /// The EXACT ordered scene numbers the document's own index lists, when the
    /// manifest states them.
    pub labels: Option<Vec<u32>>,
    /// The figures the document declares, with the category its own cast section
    /// gives them (empty when the manifest states `-`).
    pub cast: Vec<CastAssertion>,
    /// The human note from the manifest, for the per-document report line.
    pub note: String,
}

/// One `name:category` entry of the manifest's cast column.
///
/// `category` stays a `&'static str`-shaped `String` on purpose: the read model
/// serialises `CharacterCategory` as exactly these three words, so comparing the
/// document's own wording against the wire value needs no copy of the enum here —
/// and an unknown word fails while the manifest is parsed, not after a paid run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastAssertion {
    /// The figure's name as the document writes it.
    pub name: String,
    /// `main_cast`, `guest` or `extra`.
    pub category: String,
}

/// Whether a blank synopsis on `scene_number` is the state the API accepts by
/// design (issues #1081, #1106).
///
/// The apply's completeness verdict (`unresolved_completeness`) is the API's
/// statement that a scene applies without a synopsis: a cross-cut stub carries no
/// prose to summarise, so its blank is correct and never silent — the verdict
/// names the scene under `field = "synopsis"`. The corpus gate uses exactly this
/// rule instead of failing a state the API accepts by design, and still refuses a
/// blank the verdict does NOT name (the silent loss #1081 removed). A row without
/// a number can never be named, so its blank stays a blocking failure.
#[must_use]
pub fn blank_synopsis_is_reported(scene_number: Option<i64>, synopsis_gap_scenes: &[i64]) -> bool {
    scene_number.is_some_and(|number| synopsis_gap_scenes.contains(&number))
}

/// What one declared figure looks like in the read model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CastFinding {
    /// Present with the category the document declares.
    Present,
    /// No read-model figure resolves to this declared name.
    Absent,
    /// Resolved, but no resolving figure carries the declared category. The
    /// categories found are kept so the report can name them.
    WrongCategory(Vec<String>),
}

/// Resolve every declared figure against the read model's `(name, category)` list
/// with the SAME rule the extraction sweep uses (`core::ai::cast_directory_matches`,
/// issue #961).
///
/// The direction matters and is the reason this lives in one place with tests: the
/// manifest states canonical names (`Dr. Leyla Sherbaz`) and the read model the
/// script's own scene cue (`LEYLA SHERBAZ`). The resolver takes a cue and a
/// directory of canonical names, so the read-model names are the cues — running it
/// the other way round reports an absent figure whenever the declared name carries
/// a title the cue does not (`Dr.`), which is exactly the false negative the first
/// corpus run produced.
#[must_use]
pub fn cast_findings(
    declared_cast: &[CastAssertion],
    read_model: &[(String, String)],
) -> Vec<(CastAssertion, CastFinding)> {
    let directory = breakdown_core::ai::CastDirectory {
        entries: declared_cast
            .iter()
            .map(|assertion| breakdown_core::ai::CastDirectoryEntry {
                canonical_name: assertion.name.clone(),
                normalized_identity: breakdown_core::ai::character_identity(&assertion.name),
                declared_category: match assertion.category.as_str() {
                    "guest" => breakdown_core::character::CharacterCategory::Guest,
                    "extra" => breakdown_core::character::CharacterCategory::Extra,
                    // `main_cast` is the parser's only other accepted word, and it is
                    // also the resolver's documented default category.
                    _ => breakdown_core::character::CharacterCategory::MainCast,
                },
                raw_section: String::new(),
                inline_ot: false,
            })
            .collect(),
    };
    // One resolution pass over the read model, then a lookup per declared figure:
    // the reverse (one pass per declared figure) re-walks the whole directory.
    let mut resolved: Vec<(&str, &str)> = Vec::new();
    for (name, category) in read_model {
        for entry in breakdown_core::ai::cast_directory_matches(name, &directory) {
            resolved.push((entry.canonical_name.as_str(), category.as_str()));
        }
    }
    declared_cast
        .iter()
        .map(|assertion| {
            let hits: Vec<&str> = resolved
                .iter()
                .filter(|(declared, _)| *declared == assertion.name)
                .map(|(_, category)| *category)
                .collect();
            let finding = match hits.as_slice() {
                [] => CastFinding::Absent,
                categories if categories.iter().any(|c| *c == assertion.category) => {
                    CastFinding::Present
                }
                categories => {
                    CastFinding::WrongCategory(categories.iter().map(|c| (*c).to_owned()).collect())
                }
            };
            (assertion.clone(), finding)
        })
        .collect()
}

impl CorpusDocument {
    /// The document path inside `directory`.
    #[must_use]
    pub fn path(&self, directory: &Path) -> PathBuf {
        directory.join(&self.file)
    }
}

/// The manifest that defines the corpus.
///
/// Same file and same override as the extraction sweep
/// (`crates/infra/tests/ai_document_eval_corpus.rs`): the PDFs stay confidential and
/// out of Git, the expectations do not, and one override must not mean two
/// different corpora depending on which test asked.
#[must_use]
pub fn manifest_path() -> PathBuf {
    match std::env::var_os("AI_EVAL_CORPUS_MANIFEST").map(PathBuf::from) {
        Some(path) => path,
        None => committed_manifest_path(),
    }
}

/// The manifest COMMITTED to this repository, ignoring `AI_EVAL_CORPUS_MANIFEST`.
///
/// The live resolver above honours the override (a developer's own corpus), but a
/// test that asserts the committed manifest parses must not read whatever the
/// environment happens to point at — an override pointing at `/tmp/custom.tsv`
/// would otherwise fail that test for a reason that has nothing to do with the
/// committed file, and an override that happens to end in the same suffix would
/// pass it while checking nothing (CodeRabbit review, PR #1072).
#[must_use]
pub fn committed_manifest_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/ai_eval_corpus.tsv")
}

/// The manifest's column count: `file  kind  scenes  note  cast  sched  labels`.
const COLUMNS: usize = 7;

/// Parse the manifest into the documents a round trip can drive.
///
/// Only `kind = script` rows are returned: a shooting schedule is read by the
/// schedule worker, not by the script path, so applying one would fail for a
/// reason that has nothing to do with the corpus contract.
///
/// # Errors
/// A malformed row, an unknown `kind`, a non-numeric or zero scene count, or an
/// unparseable `labels=` column — the manifest is a contract, so a line the
/// parser does not understand is a failure rather than a row it quietly drops.
pub fn read_manifest(path: &Path) -> Result<Vec<CorpusDocument>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let mut documents = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let columns: Vec<&str> = line.split('\t').map(str::trim).collect();
        if columns.len() != COLUMNS {
            return Err(format!(
                "{}:{number}: expected {COLUMNS} tab-separated columns, found {}",
                path.display(),
                columns.len()
            ));
        }
        let (file, kind, scenes, note, labels) =
            (columns[0], columns[1], columns[2], columns[3], columns[6]);
        match kind {
            "script" => {}
            "schedule" => continue,
            other => {
                return Err(format!(
                    "{}:{number}: unknown kind {other:?} (expected `script` or `schedule`)",
                    path.display()
                ));
            }
        }
        if file.is_empty() {
            return Err(format!("{}:{number}: empty file column", path.display()));
        }
        let scenes: usize = scenes.parse().map_err(|error| {
            format!(
                "{}:{number}: scene count {scenes:?} is not a number: {error}",
                path.display()
            )
        })?;
        if scenes == 0 {
            return Err(format!(
                "{}:{number}: a script must declare at least one scene",
                path.display()
            ));
        }
        documents.push(CorpusDocument {
            file: file.to_owned(),
            scenes,
            labels: declared_labels(labels, scenes)
                .map_err(|error| format!("{}:{number}: {error}", path.display()))?,
            cast: declared_cast(columns[4])
                .map_err(|error| format!("{}:{number}: {error}", path.display()))?,
            note: note.to_owned(),
        });
    }
    Ok(documents)
}

/// The categories the manifest may name — the exact wire values of
/// `CharacterCategory` (`main_cast`, `guest`, `extra`).
pub const CAST_CATEGORIES: [&str; 3] = ["main_cast", "guest", "extra"];

/// Parse the manifest's `cast=` column: `cast=<name>:<category>,…` or `-`.
///
/// The grammar is the infra sweep's (`ai_document_eval_corpus.rs`), deliberately:
/// one manifest, one reading of it. A name may contain a colon only in the sense
/// of the category separator, so `name:category` splits on the LAST colon.
///
/// # Errors
/// A column that is neither `-` nor prefixed `cast=`, an entry without a category,
/// an unknown category, or an empty name.
pub fn declared_cast(raw: &str) -> Result<Vec<CastAssertion>, String> {
    let value = raw.trim();
    if value.is_empty() || value == "-" {
        return Ok(Vec::new());
    }
    let Some(list) = value.strip_prefix("cast=") else {
        return Err(format!(
            "expected `cast=<name>:<category>,…` or `-`, found {value:?}"
        ));
    };
    let mut cast = Vec::new();
    for entry in list
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let Some((name, category)) = entry.rsplit_once(':') else {
            return Err(format!("cast assertion {entry:?} needs `name:category`"));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(format!("cast assertion {entry:?} names no figure"));
        }
        let category = category.trim();
        if !CAST_CATEGORIES.contains(&category) {
            return Err(format!(
                "unknown cast category {category:?} (expected one of {CAST_CATEGORIES:?})"
            ));
        }
        cast.push(CastAssertion {
            name: name.to_owned(),
            category: category.to_owned(),
        });
    }
    if cast.is_empty() {
        return Err("`cast=` names no figure".to_owned());
    }
    Ok(cast)
}

/// Parse the manifest's `labels=` column: `labels=1..40` (an ascending inclusive
/// run), `labels=1|2|5A` (an explicit list; a trailing ALPHABETIC suffix is
/// dropped because the scene NUMBER is what the read model carries) or `-` for no
/// assertion.
///
/// The grammar is the extraction sweep's (`crates/infra/tests/ai_document_eval_corpus.rs`),
/// deliberately: one manifest, one reading of it. A number is the entry with its
/// trailing alphabetic suffix removed and **nothing else** — the earlier
/// `take_while(ascii_digit)` silently read `2|4` as `2`, so a mixed syntax the
/// other sweep rejects passed here and a typo became a shorter scene list
/// (CodeRabbit review, PR #1072).
///
/// `declared_scenes` bounds a range: the manifest's own `scenes=` column says how
/// many rows the document has, so a range longer than that is a typo, not a
/// corpus. Without the bound `1..4000000000` was a 30 GB allocation attempt in
/// the manifest reader — before any document cap applied.
///
/// # Errors
/// A column that is neither `-` nor prefixed `labels=`, a descending range, a
/// range longer than the declared scene count, an empty list, or an entry that is
/// not a number once its alphabetic suffix is removed.
pub fn declared_labels(raw: &str, declared_scenes: usize) -> Result<Option<Vec<u32>>, String> {
    let value = raw.trim();
    if value.is_empty() || value == "-" {
        return Ok(None);
    }
    let Some(list) = value.strip_prefix("labels=") else {
        return Err(format!("expected `labels=…` or `-`, found {value:?}"));
    };
    let number = |entry: &str| -> Result<u32, String> {
        let trimmed = entry.trim();
        let digits = trimmed.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("scene label {trimmed:?} is not a number"));
        }
        digits
            .parse()
            .map_err(|error| format!("scene label {trimmed:?} is not a number: {error}"))
    };
    if let Some((start, end)) = list.split_once("..") {
        let (start, end) = (number(start)?, number(end)?);
        if start > end {
            return Err(format!("label range {list:?} is descending"));
        }
        let length = u64::from(end) - u64::from(start) + 1;
        if length > declared_scenes as u64 {
            return Err(format!(
                "label range {list:?} names {length} scene(s), the row declares {declared_scenes}"
            ));
        }
        return Ok(Some((start..=end).collect()));
    }
    let mut labels = Vec::new();
    for entry in list
        .split('|')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        labels.push(number(entry)?);
    }
    if labels.is_empty() {
        return Err("`labels=` names no scene".to_owned());
    }
    Ok(Some(labels))
}

/// Parse the `AI_EVAL_CORPUS_LIMIT` value, when set.
///
/// A typo must not turn a capped run into a full paid sweep, so a value that is
/// not a positive integer is an error rather than "unset".
///
/// # Errors
/// A non-numeric or zero value.
pub fn parse_limit(raw: Option<&str>) -> Result<Option<usize>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let limit: usize = raw
        .parse()
        .map_err(|error| format!("{LIMIT_ENV}={raw:?} is not a positive integer: {error}"))?;
    if limit == 0 {
        return Err(format!("{LIMIT_ENV}=0 would sweep nothing"));
    }
    Ok(Some(limit))
}

/// Resolve the documents to drive: the manifest's scripts, capped by `limit`, all
/// of which must be present in `directory`.
///
/// # Errors
/// An unreadable manifest or directory, or a listed document that is absent. A
/// partial corpus is a failure for the same reason the extraction sweep treats it
/// as one: checking only the files that happen to be there would let a partial
/// checkout pass as a green sweep.
pub fn resolve(
    directory: &Path,
    manifest: &Path,
    limit: Option<usize>,
) -> Result<Vec<CorpusDocument>, String> {
    if !directory.is_dir() {
        return Err(format!(
            "{CORPUS_ENV}={} is not a directory",
            directory.display()
        ));
    }
    let manifest_documents = read_manifest(manifest)?;
    if manifest_documents.is_empty() {
        return Err(format!("{} lists no script", manifest.display()));
    }
    let mut documents = Vec::with_capacity(manifest_documents.len());
    let mut absent = Vec::new();
    for document in manifest_documents {
        if document.path(directory).is_file() {
            documents.push(document);
        } else {
            absent.push(document.file);
        }
    }
    if !absent.is_empty() {
        return Err(format!(
            "the corpus is incomplete — {} listed document(s) missing from {}: {}",
            absent.len(),
            directory.display(),
            absent.join(", ")
        ));
    }
    if let Some(limit) = limit {
        documents.truncate(limit);
    }
    Ok(documents)
}
