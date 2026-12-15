// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Unit tests for the corpus manifest reader (`ai_import_corpus_live/corpus.rs`).
//!
//! The reader lives in a cucumber runner directory because that is where its
//! consumers are, and a `harness = false` target has no libtest. The parsing is
//! pure, so it is tested here — in the fast `contract` harness, with no container
//! and no provider — while the runner only wires it to the real documents.
//!
//! Why it needs a test at all: the manifest is the contract that decides how many
//! scenes a corpus document must reach the read model with. A parser that silently
//! dropped a row (or turned a declared 40 into a declared 0) would make the
//! round-trip gate assert the wrong thing, which is worse than asserting nothing.

// Test code: the workspace denies `clippy::expect_used`/`panic`; a contract test
// asserts by panicking, and the message is what names the violated rule.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test module: expect/panic ARE the assertion mechanism, AGENTS.md §3"
)]

use std::path::{Path, PathBuf};

#[path = "ai_import_corpus_live/corpus.rs"]
mod corpus;

use corpus::{
    CAST_CATEGORIES, CorpusDocument, declared_cast, declared_labels, parse_limit, read_manifest,
    resolve,
};

/// A manifest shaped like the committed one: a comment block, a script with a
/// label RUN, a script with an explicit label LIST including a suffixed scene,
/// and a schedule the round trip must skip.
const MANIFEST: &str = "\
# SPDX-License-Identifier: AGPL-3.0
# file\tkind\tscenes\tnote\tcast\tsched\tlabels
292.pdf\tscript\t40\tBlock 098 / Ep. 292\tcast=A:main_cast\t-\tlabels=1..40
293.pdf\tscript\t3\tShort script\t-\t-\tlabels=1|2|5A
Drehplan_1.pdf\tschedule\t0\tShooting schedule\t-\tsched=rows>=120\t-
";

/// A scratch directory unique to one CALL.
///
/// Two cases share the label `parse` and libtest runs them in parallel, so a
/// pid-only suffix would have one case delete the directory the other is reading
/// (observed: "No such file or directory" on a manifest written microseconds
/// earlier). The counter makes every call its own directory.
fn scratch(label: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "ai-import-corpus-{label}-{}-{sequence}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("the scratch directory is creatable");
    directory
}

/// Write `contents` into `directory/name` and hand back the path.
fn write(directory: &Path, name: &str, contents: &str) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, contents).expect("the scratch file is writable");
    path
}

fn documents() -> Vec<CorpusDocument> {
    let directory = scratch("parse");
    let manifest = write(&directory, "manifest.tsv", MANIFEST);
    let documents = read_manifest(&manifest).expect("the committed shape parses");
    std::fs::remove_dir_all(&directory).expect("the scratch directory is removable");
    documents
}

/// The cast column is the round trip's ONLY statement of which figures a document
/// declares, so its grammar has to fail loudly rather than yield a short list: a
/// silently dropped entry would turn "every expected cast member is present" into
/// an assertion about the figures that happened to survive parsing.
#[test]
fn the_cast_column_parses_or_says_why_it_cannot() {
    assert_eq!(declared_cast("-"), Ok(Vec::new()), "`-` states no cast");
    assert_eq!(declared_cast("  "), Ok(Vec::new()));
    assert_eq!(declared_cast(""), Ok(Vec::new()));

    let parsed = declared_cast("cast=Dr. Leyla Sherbaz:main_cast,Mutter mit Kind:extra")
        .expect("names with spaces, dots and colons-free text parse");
    assert_eq!(
        parsed
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Dr. Leyla Sherbaz", "Mutter mit Kind"]
    );
    assert_eq!(parsed[0].category, "main_cast");
    assert_eq!(parsed[1].category, "extra");

    // Every category the enum serialises to must parse; anything else must not.
    for category in CAST_CATEGORIES {
        let parsed = declared_cast(&format!("cast=A:{category}")).expect("a known category parses");
        assert_eq!(parsed[0].category, category);
    }
    assert!(declared_cast("cast=A:lead").is_err(), "unknown category");
    assert!(declared_cast("cast=A").is_err(), "no category at all");
    assert!(declared_cast("cast=:guest").is_err(), "no name");
    assert!(
        declared_cast("A:guest").is_err(),
        "missing the `cast=` prefix"
    );
    assert!(declared_cast("cast=,").is_err(), "a list of nothing");
}

/// The cast check has to survive the two spellings a document legitimately uses:
/// the manifest's canonical name and the script's own scene cue. Both directions
/// have already produced a false negative in a paid run.
#[test]
fn a_declared_figure_resolves_against_the_script_wording() {
    let declared = declared_cast("cast=Dr. Leyla Sherbaz:main_cast,Mutter mit Kind:extra")
        .expect("the committed grammar parses");
    // The read model carries the SCRIPT's wording — upper case, no title, the
    // parenthetical an extra's cue carries.
    let read_model = vec![
        ("LEYLA SHERBAZ".to_owned(), "main_cast".to_owned()),
        ("MUTTER MIT KIND (OT)".to_owned(), "extra".to_owned()),
    ];
    let findings = corpus::cast_findings(&declared, &read_model);
    assert_eq!(
        findings
            .iter()
            .map(|(_, finding)| finding.clone())
            .collect::<Vec<_>>(),
        vec![corpus::CastFinding::Present, corpus::CastFinding::Present],
        "both the title and the parenthetical are spelling, not identity"
    );
}

#[test]
fn a_declared_figure_is_absent_or_wrongly_categorised_in_words() {
    let declared = declared_cast("cast=Dr. Leyla Sherbaz:main_cast,Mikko Rantala:guest")
        .expect("the grammar parses");
    let read_model = vec![
        ("LEYLA SHERBAZ".to_owned(), "guest".to_owned()),
        ("JULIA BERGER".to_owned(), "main_cast".to_owned()),
    ];
    let findings = corpus::cast_findings(&declared, &read_model);
    assert_eq!(
        findings[0].1,
        corpus::CastFinding::WrongCategory(vec!["guest".to_owned()]),
        "the figure is there, the category is not the document's"
    );
    assert_eq!(
        findings[1].1,
        corpus::CastFinding::Absent,
        "a figure nobody resolves to is absent, never a silent pass"
    );
    // An empty read model must not report "present" for anything.
    assert!(
        corpus::cast_findings(&declared, &[])
            .iter()
            .all(|(_, finding)| *finding == corpus::CastFinding::Absent)
    );
}

/// The corpus gate's synopsis rule is the API's own (#1081, #1106): a blank
/// synopsis is accepted only when the apply's completeness verdict names the
/// scene under `field = "synopsis"`; a blank the verdict does not name is the
/// silent loss the gate still refuses.
#[test]
fn a_blank_synopsis_is_accepted_only_when_the_apply_verdict_names_the_scene() {
    let reported = [10_i64, 14, 39];
    assert!(
        corpus::blank_synopsis_is_reported(Some(10), &reported),
        "a blank the verdict names is the accepted stub state"
    );
    assert!(!corpus::blank_synopsis_is_reported(Some(2), &reported));
    assert!(!corpus::blank_synopsis_is_reported(Some(2), &[]));
    assert!(
        !corpus::blank_synopsis_is_reported(None, &reported),
        "an unnumbered scene can never be named by the verdict"
    );
}

#[test]
fn the_committed_manifest_is_where_the_runner_looks_for_it_and_it_parses() {
    let path = corpus::committed_manifest_path();
    assert!(
        path.ends_with("config/ai_eval_corpus.tsv"),
        "the runner resolves the manifest from the api crate; got {}",
        path.display()
    );
    let documents = read_manifest(&path).expect("the COMMITTED manifest parses");
    assert!(
        !documents.is_empty(),
        "{} lists no script, so the live gate would sweep nothing",
        path.display()
    );
    for document in &documents {
        assert!(document.scenes > 0, "{} declares no scene", document.file);
        // Every script in the committed manifest must state at least one figure:
        // the round trip's "every expected cast member is present" step is only a
        // gate where the manifest says who is expected.
        assert!(
            !document.cast.is_empty(),
            "{} declares no cast, so the round trip cannot check its figures",
            document.file
        );
    }
}

#[test]
fn only_scripts_become_round_trip_documents() {
    let documents = documents();
    assert_eq!(
        documents
            .iter()
            .map(|document| document.file.as_str())
            .collect::<Vec<_>>(),
        vec!["292.pdf", "293.pdf"],
        "a schedule is read by the schedule worker, not by the script round trip"
    );
    assert_eq!(documents[0].scenes, 40);
    assert_eq!(documents[1].scenes, 3);
    assert_eq!(documents[0].note, "Block 098 / Ep. 292");
}

#[test]
fn a_label_run_and_an_explicit_list_both_parse() {
    let documents = documents();
    let run = documents[0].labels.as_ref().expect("a run yields labels");
    assert_eq!(run.len(), 40, "the declared scene count and its run agree");
    assert_eq!((run[0], run[39]), (1, 40));
    let list = documents[1].labels.as_ref().expect("a list yields labels");
    assert_eq!(
        list,
        &[1, 2, 5],
        "a suffixed scene such as `5A` contributes its NUMBER"
    );
}

#[test]
fn a_dash_or_a_blank_means_no_label_assertion() {
    assert_eq!(declared_labels("-", 40), Ok(None));
    assert_eq!(declared_labels("   ", 40), Ok(None));
    assert_eq!(declared_labels("", 40), Ok(None));
}

#[test]
fn a_malformed_label_column_is_an_error_not_a_silent_skip() {
    assert!(
        declared_labels("1..40", 40).is_err(),
        "the column must be prefixed `labels=`"
    );
    assert!(
        declared_labels("labels=40..1", 40).is_err(),
        "a descending range states nothing"
    );
    assert!(
        declared_labels("labels=", 40).is_err(),
        "an empty list names no scene"
    );
    assert!(
        declared_labels("labels=one|two", 40).is_err(),
        "a non-numeric label is a contract violation"
    );

    assert!(
        declared_labels("labels=1..2|4", 40).is_err(),
        "a mixed range/list syntax is a typo, not a shorter list — the extraction \
         sweep rejects it too, and one manifest must have one reading"
    );
    assert!(
        declared_labels("labels=1..4000000000", 40).is_err(),
        "a range longer than the row's own scene count is a typo, not an allocation request"
    );
    assert_eq!(
        declared_labels("labels=5A", 40),
        Ok(Some(vec![5])),
        "a trailing alphabetic suffix still yields the scene NUMBER"
    );
}

#[test]
fn a_row_with_the_wrong_column_count_is_an_error() {
    let directory = scratch("short");
    let manifest = write(&directory, "manifest.tsv", "292.pdf\tscript\t40\n");
    let error = read_manifest(&manifest).expect_err("three columns are not the contract");
    std::fs::remove_dir_all(&directory).expect("the scratch directory is removable");
    assert!(
        error.contains("expected 7 tab-separated columns"),
        "the error names the shape it wanted: {error}"
    );
}

#[test]
fn a_zero_scene_count_or_an_unknown_kind_is_an_error() {
    let directory = scratch("bad");
    let zero = write(
        &directory,
        "zero.tsv",
        "292.pdf\tscript\t0\tnote\t-\t-\t-\n",
    );
    let zero = read_manifest(&zero).expect_err("a script without scenes is not a document");
    assert!(
        zero.contains("at least one scene"),
        "names the defect: {zero}"
    );

    let unknown = write(
        &directory,
        "unknown.tsv",
        "292.pdf\tstoryboard\t1\tnote\t-\t-\t-\n",
    );
    let unknown = read_manifest(&unknown).expect_err("an unknown kind is a contract violation");
    assert!(
        unknown.contains("unknown kind"),
        "names the defect: {unknown}"
    );
    std::fs::remove_dir_all(&directory).expect("the scratch directory is removable");
}

#[test]
fn resolve_requires_every_listed_document_to_be_present() {
    let directory = scratch("resolve");
    let manifest = write(&directory, "manifest.tsv", MANIFEST);
    // 293.pdf is absent on purpose: a partial corpus is a FAILURE, never a sweep
    // over the files that happen to be there.
    std::fs::write(directory.join("292.pdf"), b"%PDF-1.4\n").expect("the stub is writable");
    let error = resolve(&directory, &manifest, None).expect_err("a partial corpus fails");
    assert!(
        error.contains("293.pdf") && error.contains("the corpus is incomplete"),
        "the error names the missing document: {error}"
    );

    std::fs::write(directory.join("293.pdf"), b"%PDF-1.4\n").expect("the stub is writable");
    let documents = resolve(&directory, &manifest, None).expect("a complete corpus resolves");
    assert_eq!(documents.len(), 2, "both scripts, and no schedule");
    assert_eq!(
        documents[0].path(&directory),
        directory.join("292.pdf"),
        "the document resolves inside the corpus directory"
    );

    let capped = resolve(&directory, &manifest, Some(1)).expect("a capped run resolves");
    assert_eq!(capped.len(), 1, "the cap limits the sweep");
    assert_eq!(
        capped[0].file, "292.pdf",
        "the cap keeps the manifest order"
    );
    std::fs::remove_dir_all(&directory).expect("the scratch directory is removable");
}

#[test]
fn resolve_rejects_a_directory_that_is_not_a_directory() {
    let directory = scratch("missing");
    let manifest = write(&directory, "manifest.tsv", MANIFEST);
    let absent = directory.join("no-such-corpus");
    let error = resolve(&absent, &manifest, None).expect_err("a wrong path is a failure");
    std::fs::remove_dir_all(&directory).expect("the scratch directory is removable");
    assert!(
        error.contains("is not a directory"),
        "a typo'd corpus path must not look like an empty corpus: {error}"
    );
}

#[test]
fn the_limit_is_optional_but_never_silently_wrong() {
    assert_eq!(
        parse_limit(None),
        Ok(None),
        "unset means the whole manifest"
    );
    assert_eq!(parse_limit(Some("")), Ok(None), "blank means unset");
    assert_eq!(parse_limit(Some(" 2 ")), Ok(Some(2)));
    assert!(
        parse_limit(Some("0")).is_err(),
        "a zero cap would sweep nothing and look green"
    );
    assert!(
        parse_limit(Some("two")).is_err(),
        "a typo must not turn the capped run into a full paid sweep"
    );
}
