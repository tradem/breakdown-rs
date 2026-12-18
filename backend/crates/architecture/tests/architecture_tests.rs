// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
//
// Architecture tests enforcing hexagonal boundary rules (ADR-017).
// Replaces the defunct arch_test-based guardrail (Issue #27).
//
// Layer 1 (dependency-level): checks that crates/core/Cargo.toml does NOT
// list forbidden infrastructure crate names as dependencies.
//
// Layer 2 (source-level): rust_arkitect ensures that no `.rs` file under
// crates/core/ uses `use` statements importing from infrastructure crates.
//
// Layer 3 (CI): cargo-deny (deny.toml) enforces general hygiene rules.
//
// Run: cargo test -p architecture_tests

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
use rust_arkitect::dsl::architectural_rules::ArchitecturalRules;
use rust_arkitect::dsl::arkitect::Arkitect;
use rust_arkitect::dsl::project::Project;

// ---------------------------------------------------------------------------
// Helper: find the workspace root (backend/ directory containing deny.toml).
// ---------------------------------------------------------------------------

fn workspace_root() -> String {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR must be set (runs via cargo test)");

    std::path::Path::new(&manifest_dir)
        .ancestors()
        .find(|p| p.join("deny.toml").exists())
        .expect("workspace root (with deny.toml) not found from manifest dir")
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// Layer 1 — Cargo.toml dependency-level enforcement
// ---------------------------------------------------------------------------

/// Forbidden crate names that must never appear as dependencies of
/// `breakdown_core` in its `Cargo.toml`.
const FORBIDDEN_CORE_DEPS: &[&str] = &[
    "sqlx",
    "axum",
    "redis",
    "sierradb-client",
    // ADR-044 Wave 2 (issues #1141/#1142): the domain vocabulary is
    // framework-free (`crates/core/src/es.rs`); the event-store / actor
    // framework stays behind the infra adapters.
    "kameo",
    "kameo_es",
    "tokio",
    "schemars",
    "reqwest",
    "csv",
    // Reporting engine / locale crates — must stay in infra only
    "typst",
    "typst-pdf",
    "icu",
    "icu_decimal",
    "icu_datetime",
    "fluent-bundle",
    "fluent-syntax",
    // Report archival storage / provider SDKs — must stay in infra only
    "opendal",
    "sha2",
    "google-drive3",
    "yup-oauth2",
];

/// Path to the `breakdown_core` manifest, relative to the workspace root.
const CORE_CARGO_TOML: &str = "crates/core/Cargo.toml";

#[test]
fn core_cargo_toml_must_not_list_forbidden_dependencies() {
    let ws_root = workspace_root();
    let core_toml_path = std::path::Path::new(&ws_root).join(CORE_CARGO_TOML);
    let content = std::fs::read_to_string(&core_toml_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", core_toml_path.display()));

    let toml_value: toml::Value = toml::from_str(&content)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", core_toml_path.display()));

    // Collect all dependency key names from [dependencies] and [dev-dependencies].
    let mut violations: Vec<&str> = Vec::new();

    for section in &["dependencies", "dev-dependencies"] {
        if let Some(table) = toml_value.get(section).and_then(|v| v.as_table()) {
            for dep_name in table.keys() {
                if FORBIDDEN_CORE_DEPS.contains(&dep_name.as_str()) {
                    violations.push(dep_name.as_str());
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Forbidden dependencies found in {CORE_CARGO_TOML}: {violations:?}\n\
         breakdown_core must not depend on: {FORBIDDEN_CORE_DEPS:?}\n\
         See ADR-017 for the architecture testing strategy.",
    );
}

/// ADR-044 Wave 2 (issue #1142): `crates/core` must stay free of the actor
/// framework (`kameo`, `kameo_es`) and of every event-store / cache client
/// (`sierradb-client`, `redis`). The domain owns its event-sourcing
/// vocabulary in `crates/core/src/es.rs`; only the infra adapters may name the
/// external frameworks.
///
/// Layer 1 (this test) reads `crates/core/Cargo.toml` as text, so a
/// dependency added to any section fails here before CI builds the crate; the
/// `FORBIDDEN_CORE_DEPS` test above covers the broader hexagonal-incarnation
/// rule.
const ADR_044_FORBIDDEN_CORE_DEPS: &[&str] = &["kameo", "kameo_es", "sierradb-client", "redis"];

#[test]
fn core_cargo_toml_must_not_depend_on_actor_framework_or_event_store() {
    let ws_root = workspace_root();
    let core_toml_path = std::path::Path::new(&ws_root).join(CORE_CARGO_TOML);
    let content = std::fs::read_to_string(&core_toml_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", core_toml_path.display()));
    let toml_value: toml::Value = toml::from_str(&content)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", core_toml_path.display()));

    let mut violations: Vec<(&str, &str)> = Vec::new();
    for section in &[
        "dependencies",
        "dev-dependencies",
        "build-dependencies",
        "workspace.dependencies",
    ] {
        if let Some(table) = toml_value.get(section).and_then(|v| v.as_table()) {
            for dep_name in table.keys() {
                if ADR_044_FORBIDDEN_CORE_DEPS.contains(&dep_name.as_str()) {
                    violations.push((section, dep_name.as_str()));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "ADR-044 W2: {CORE_CARGO_TOML} must not depend on {ADR_044_FORBIDDEN_CORE_DEPS:?}, found {violations:?}",
    );
}

// ---------------------------------------------------------------------------
// Layer 2 — Source-level enforcement via rust_arkitect
// ---------------------------------------------------------------------------

#[test]
fn core_must_not_depend_on_infrastructure_crates() {
    // rust_arkitect's `from_current_workspace()` only checks the manifest dir
    // and its immediate parent, but our workspace root is two levels up from
    // the architecture crate. Use `from_path` with the computed workspace root.
    let ws_root = workspace_root();
    let project = Project::from_path(&ws_root);

    // Define rules: breakdown_core must not depend on infrastructure crates
    let rules = ArchitecturalRules::define()
        .rules_for_crate("breakdown_core")
        .it_must_not_depend_on(&[
            "sqlx",
            "axum",
            "redis",
            "sierradb_client",
            "kameo",
            "kameo_es",
            "breakdown_infra",
            "api",
            "schemars",
            "reqwest",
            "csv",
            // Reporting engine / locale crates — must stay in infra only
            "typst",
            "typst_pdf",
            "icu",
            "icu_decimal",
            "icu_datetime",
            "fluent_bundle",
            "fluent_syntax",
            // Report archival providers
            "opendal",
            "google_drive3",
            "yup_oauth2",
        ])
        .build();

    // Assert all rules pass
    let result = Arkitect::ensure_that(project).complies_with(rules);
    assert!(
        result.is_ok(),
        "Architecture violation: breakdown_core must not depend on infrastructure crates (see ADR-017).\n{:?}",
        result.err()
    );
}
