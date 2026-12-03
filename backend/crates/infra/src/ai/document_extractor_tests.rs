// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Unit tests for the parser selection and the `ConfiguredDocumentExtractor`
//! enum (issue #958, engine swap in issue #1024).

use breakdown_core::ai::{
    AiImportBounds, DocumentStructureExtractor, ExtractionOptions, RenderOptions,
};

use super::{AI_DOCLING_ENDPOINT_ENV, ConfiguredDocumentExtractor, DocumentParser};

// ===========================================================================
// Selection
// ===========================================================================

#[test]
fn the_default_parser_is_the_pure_rust_engine() {
    assert_eq!(DocumentParser::default(), DocumentParser::PdfInspector);
    assert_eq!(DocumentParser::default().as_str(), "pdf-inspector");
}

#[test]
fn every_documented_spelling_resolves() {
    for (raw, expected) in [
        ("pdf-inspector", DocumentParser::PdfInspector),
        ("  PDF-INSPECTOR ", DocumentParser::PdfInspector),
        ("pdf_inspector", DocumentParser::PdfInspector),
        // Deprecated spellings of the replaced engine (issue #1024): they keep a
        // deployment booting instead of failing it over a rename. Removed together
        // with the note in `DocumentParser::parse`.
        ("spatial", DocumentParser::PdfInspector),
        ("poppler-spatial", DocumentParser::PdfInspector),
        ("docling", DocumentParser::Docling),
        ("docling-http", DocumentParser::Docling),
        // An empty value keeps the default instead of selecting nothing.
        ("", DocumentParser::PdfInspector),
    ] {
        assert_eq!(DocumentParser::parse(raw), Some(expected), "value {raw:?}");
    }
}

#[test]
fn an_unknown_parser_spelling_is_not_silently_accepted() {
    // A typo must fail startup rather than quietly switch the extraction path.
    assert_eq!(DocumentParser::parse("pdf-inspector-v2"), None);
    assert_eq!(DocumentParser::parse("tesseract"), None);
    // The two removed Poppler adapters are not selectable any more: the
    // subprocesses they drove no longer exist in the image.
    assert_eq!(DocumentParser::parse("legacy-pdftotext"), None);
    assert_eq!(DocumentParser::parse("legacy"), None);
}

#[test]
fn every_parser_round_trips_through_its_env_spelling() {
    for parser in [DocumentParser::PdfInspector, DocumentParser::Docling] {
        assert_eq!(DocumentParser::parse(parser.as_str()), Some(parser));
    }
}

// ===========================================================================
// Extractor construction
// ===========================================================================

#[test]
fn the_pure_rust_extractor_needs_no_environment_at_all() {
    // The engine has no binary to find, no endpoint to reach and no subprocess
    // bound to read: it builds from constants, so a deployment can select it
    // without any further configuration (issue #1024).
    let bounds = AiImportBounds {
        max_document_bytes: 4096,
        request_timeout_secs: 7,
        ..AiImportBounds::default()
    };
    let extractor = ConfiguredDocumentExtractor::from_parser(DocumentParser::PdfInspector, &bounds)
        .expect("the pure-Rust engine always builds");
    assert_eq!(extractor.parser(), DocumentParser::PdfInspector);
    assert_eq!(extractor.parser_fingerprint(), "pdf-inspector-v1");
    // The one bound it DOES inherit: a parse is CPU-bound work on a blocking
    // thread, so the job must not wait for it forever (issue #1024 review). Both
    // adapters therefore get the configured request timeout.
    match extractor {
        ConfiguredDocumentExtractor::PdfInspector(engine) => {
            assert_eq!(engine.request_timeout, std::time::Duration::from_secs(7));
        }
        ConfiguredDocumentExtractor::Docling(_) => panic!("wrong parser selected"),
    }
}

#[test]
fn the_configured_extractor_is_cheap_to_clone() {
    // `WorkerDeps` holds it by value and clones it per job tick; a `Copy`
    // adapter must not be hidden behind an `Arc`.
    let bounds = AiImportBounds::default();
    let extractor = ConfiguredDocumentExtractor::from_parser(DocumentParser::PdfInspector, &bounds)
        .expect("the pure-Rust engine always builds");
    let clone = extractor.clone();
    assert_eq!(clone.parser_fingerprint(), extractor.parser_fingerprint());
}

#[test]
fn docling_without_an_endpoint_is_a_startup_error() {
    // The builder takes the endpoint explicitly, so this needs no process-global
    // environment mutation.
    let error = ConfiguredDocumentExtractor::build(
        DocumentParser::Docling,
        &AiImportBounds::default(),
        None,
    )
    .expect_err("docling needs a sidecar URL");
    assert!(error.to_string().contains(AI_DOCLING_ENDPOINT_ENV));
}

#[test]
fn docling_with_an_invalid_endpoint_is_a_startup_error() {
    let error = ConfiguredDocumentExtractor::build(
        DocumentParser::Docling,
        &AiImportBounds::default(),
        Some("not a url"),
    )
    .expect_err("an unparsable URL must fail startup");
    assert!(error.to_string().contains(AI_DOCLING_ENDPOINT_ENV));
}

#[test]
fn docling_with_a_non_http_endpoint_is_a_startup_error() {
    // `Url::parse` accepts `mailto:`/`file:`, but neither is a usable base URL:
    // the conversion path can never be joined onto it, so every upload would
    // fail at runtime instead of the boot failing once.
    for endpoint in [
        "mailto:operator@example.org",
        "file:///etc/docling",
        "ftp://docling:5001/",
    ] {
        let error = ConfiguredDocumentExtractor::build(
            DocumentParser::Docling,
            &AiImportBounds::default(),
            Some(endpoint),
        )
        .expect_err("a non-http endpoint must fail startup");
        assert!(
            error.to_string().contains(AI_DOCLING_ENDPOINT_ENV),
            "{endpoint} produced {error}"
        );
    }
}

#[test]
fn docling_with_a_slashless_path_prefix_is_a_startup_error() {
    // `join("v1/convert/source")` replaces a slashless prefix instead of
    // appending to it, so the conversion would land on the wrong path.
    let error = ConfiguredDocumentExtractor::build(
        DocumentParser::Docling,
        &AiImportBounds::default(),
        Some("http://docling:5001/api"),
    )
    .expect_err("a slashless path prefix must fail startup");
    assert!(error.to_string().contains(AI_DOCLING_ENDPOINT_ENV));
    assert!(error.to_string().contains("slash"), "error was {error}");
}

#[test]
fn docling_with_an_endpoint_builds_the_http_adapter() {
    let extractor = ConfiguredDocumentExtractor::build(
        DocumentParser::Docling,
        &AiImportBounds::default(),
        Some("http://docling:5001/"),
    )
    .expect("a valid endpoint builds");
    assert_eq!(extractor.parser(), DocumentParser::Docling);
    assert_eq!(extractor.parser_fingerprint(), "docling-http-v1");
}

// ===========================================================================
// Delegation
// ===========================================================================

#[tokio::test]
async fn delegation_reaches_the_selected_adapter() {
    let bounds = AiImportBounds::default();
    let extractor = ConfiguredDocumentExtractor::from_parser(DocumentParser::PdfInspector, &bounds)
        .expect("the pure-Rust engine always builds");
    // The empty-document guard is the adapter's, so a validation error proves
    // the call reached it rather than a stub.
    let error = extractor
        .extract(&[], ExtractionOptions::default())
        .await
        .expect_err("an empty document must be rejected");
    assert!(error.to_string().contains("must not be empty"));

    // `render_page` reaches the same adapter: the empty-document guard there is
    // also the adapter's own.
    let error = extractor
        .render_page(&[], 1, RenderOptions::default())
        .await
        .expect_err("an empty document has no page to render");
    assert!(error.to_string().contains("must not be empty"));
}
