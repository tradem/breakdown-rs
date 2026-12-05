// SPDX-License-Identifier: AGPL-3.0
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
//! Route-coverage tests: enumerate every API route from the OpenAPI spec and
//! verify it has a deliberate authentication + authorization requirement.
//!
//! # Why this exists
//!
//! The [`api::routes::app_router`] wraps [`api::handlers::routes`] with an
//! outer [`api::auth::auth_middleware`] layer, so **all** API routes are
//! structurally behind authentication.  The inner
//! [`api::auth::authorize_middleware`] then applies the per-route authorization
//! requirement (authenticated-only vs. active-block-member).
//!
//! This test acts as a **living inventory** that forces a deliberate decision
//! for every route.  When you add a new endpoint you **must** also add it to
//! the [`api::ApiDoc`] openapi annotation **and** to
//! [`api::auth::authorization::requirement_for`]; this test then documents the
//! chosen requirement level.

use api::auth::authorization::{Requirement, requirement_for};

/// Collect every path from the OpenAPI spec and return two lists:
///
/// 1. `api_routes` — non-swagger paths (behind the auth middleware).
/// 2. `swagger_routes` — paths under `/swagger-ui` or `/api-docs` (excluded
///    from auth).
fn partition_paths() -> (Vec<String>, Vec<String>) {
    // The served wire contract (ADR-021 D1): /v1 context-path-prefixed doc.
    let doc = api::api_doc();
    let json = serde_json::to_value(&doc).expect("ApiDoc must serialize to JSON");

    let paths = json["paths"]
        .as_object()
        .expect("ApiDoc must contain a \"paths\" object");

    assert!(!paths.is_empty(), "ApiDoc must define at least one path");

    let mut api = Vec::new();
    let mut swagger = Vec::new();

    for path in paths.keys() {
        if path.starts_with("/swagger-ui") || path.starts_with("/api-docs") {
            swagger.push(path.clone());
        } else {
            api.push(path.clone());
        }
    }

    api.sort();
    swagger.sort();
    (api, swagger)
}

#[test]
fn api_routes_are_behind_auth_middleware() {
    let (api, _swagger) = partition_paths();

    // Every route defined in `handlers::routes()` is wrapped by
    // `auth_middleware` in `app_router()`.  The only non-auth routes are
    // swagger-ui/api-docs which are nested separately.  This assertion
    // documents the expected total so that adding/removing a route forces a
    // conscious update.
    //
    // To update this count after adding or removing a route:
    //   1. Add/remove the handler in `api::handlers::mod.rs`.
    //   2. Update `api::ApiDoc` in `api::lib.rs`.
    //   3. Optionally add a rule in `requirement_for()` if the new route
    //      should be `Authenticated` rather than the default `BlockMember`.
    //   4. Run the test, see the new count, and update this assertion.
    //
    // (Each route may register multiple HTTP methods — we count path
    //  patterns, not method-verb pairs.)
    assert_eq!(
        api.len(),
        115,
        "number of API route path patterns has changed — \
         see doc comment above for update instructions"
    );
}

#[test]
fn api_routes_have_deliberate_authorization_requirement() {
    let (api, _swagger) = partition_paths();

    // Map from path pattern → expected requirement.
    //
    // This is the **explicit** inventory.  Every path must be listed here with
    // its intended authorization level.  The test fails if:
    //   • A path is not in this map (new route without a documented decision)
    //   • A path's actual requirement doesn't match the documented expectation
    //
    // Rules of thumb:
    //   `Authenticated` — season-scoped endpoints, block CRUD/listing,
    //                     invitation acceptance, photo endpoints, AI import,
    //                     reports and the series-scoped audit journal `/audit`
    //                     — all of which carry handler-internal auth gates
    //                     (`// AUTHZ-GATE:`) instead of a middleware check.
    //   `BlockMember`   — everything else: block-scoped read/write operations
    //                     that require active membership in the active block.
    let expected: &[(&str, Requirement)] = &[
        // Settings — authenticated edge; ADR-028 adds role-specific checks.
        // Public probe surface (issue #637): no authentication by design.
        ("/health", Requirement::Public),
        // Meta surface (issue #656): compile-time crate versions for the
        // client's About screen. `Authenticated` (not Public) — the signed-in
        // app pays nothing, anonymous probes get no version fingerprint; no
        // tenant data, so no block membership.
        ("/meta/versions", Requirement::Authenticated),
        // Meta surface (issue #655): deduped LLM co-authors + human
        // contributors for the client's credits screen. `Authenticated`
        // (not Public) — same decision as /meta/versions: no tenant data,
        // no block membership, no version fingerprint for anonymous probes.
        ("/meta/credits", Requirement::Authenticated),
        // Self surface (issue #816): `GET /me/capabilities` reports the
        // caller's own deployment-scoped predicates (`has_active_credential_role`,
        // `has_active_ops_role`). `Authenticated` only — a deployment-scoped
        // capability says nothing about `X-Active-Block`, and the route carries
        // no tenant data. The handler resolves both through the injected policy
        // and reports them (200 with booleans, never a 403): the route exists so
        // a client can distinguish "denied" from "unknown" before it acts.
        ("/me/capabilities", Requirement::Authenticated),
        ("/settings/credentials", Requirement::Authenticated),
        ("/settings/gdrive", Requirement::Authenticated),
        ("/settings/{id}/gdrive", Requirement::Authenticated),
        ("/settings/{id}", Requirement::Authenticated),
        // Seasons — season context, not block-scoped
        ("/seasons", Requirement::Authenticated),
        ("/seasons/{id}", Requirement::Authenticated),
        ("/seasons/{id}/membership", Requirement::Authenticated),
        // Series — the series-level membership self-check (issue #535):
        // tenant-level data, no privileged action in the handler.
        ("/series/{id}/membership", Requirement::Authenticated),
        ("/seasons/{id}/name", Requirement::Authenticated),
        ("/seasons/{id}/archive", Requirement::Authenticated),
        (
            "/seasons/{season_id}/costume-categories",
            Requirement::Authenticated,
        ),
        // Audit journal — the series-scoped twin: the route is filtered by
        // the `project_id` **query parameter**, so `X-Active-Block` membership
        // says nothing about the queried series. `Authenticated` here, plus a
        // handler-internal `// AUTHZ-GATE:` that verifies active membership in
        // the queried series (issue #342).
        ("/audit", Requirement::Authenticated),
        // Blocks — creation/listing is Authenticated
        ("/blocks", Requirement::Authenticated),
        ("/blocks/{id}", Requirement::BlockMember),
        ("/blocks/{id}/audit", Requirement::BlockMember),
        ("/blocks/{id}/members", Requirement::BlockMember),
        ("/blocks/{id}/members/accept", Requirement::Authenticated),
        ("/blocks/{id}/members/leave", Requirement::BlockMember),
        ("/blocks/{id}/members/{user_id}", Requirement::BlockMember),
        (
            "/blocks/{id}/members/{user_id}/role",
            Requirement::BlockMember,
        ),
        ("/blocks/{id}/time-span", Requirement::BlockMember),
        // Episodes — scoped under block, need membership
        ("/episodes", Requirement::BlockMember),
        ("/episodes/{id}", Requirement::BlockMember),
        ("/episodes/{id}/name", Requirement::BlockMember),
        (
            "/episodes/{episode_id}/shooting-days",
            Requirement::BlockMember,
        ),
        // Scenes
        ("/scenes", Requirement::BlockMember),
        ("/scenes/{id}", Requirement::BlockMember),
        ("/scenes/{id}/details", Requirement::BlockMember),
        ("/scenes/{id}/characters", Requirement::BlockMember),
        (
            "/scenes/{id}/characters/{character_id}",
            Requirement::BlockMember,
        ),
        // Outfit beats — same scene route group, block membership middleware
        // applies (no handler-internal gate needed).
        ("/scenes/{id}/outfits", Requirement::BlockMember),
        (
            "/scenes/{id}/outfits/{character_id}",
            Requirement::BlockMember,
        ),
        (
            "/scenes/{id}/outfits/{character_id}/{order}",
            Requirement::BlockMember,
        ),
        ("/scenes/{id}/shooting-days", Requirement::BlockMember),
        (
            "/scenes/{id}/shooting-days/{shooting_day_id}",
            Requirement::BlockMember,
        ),
        // Shooting days
        ("/shooting-days/{id}", Requirement::BlockMember),
        ("/shooting-days/{id}/archive", Requirement::BlockMember),
        // Link a script-derived planned day into an actual day (issue #706):
        // the merge re-points scene links and re-plans pairs — a privileged
        // mutation like the other day routes.
        (
            "/shooting-days/{id}/link-into/{target_id}",
            Requirement::BlockMember,
        ),
        ("/shooting-days/{id}/wrap", Requirement::BlockMember),
        // SceneShoot execution (Soll/Ist day board) — block-scoped
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/start",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/actual-order",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/finish",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/skip",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes",
            Requirement::BlockMember,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/notes/{note_id}",
            Requirement::BlockMember,
        ),
        // Characters — scoped under season, but accessed via block context
        ("/characters", Requirement::BlockMember),
        ("/characters/{id}", Requirement::BlockMember),
        ("/characters/{id}/measurements", Requirement::BlockMember),
        ("/characters/{id}/contact", Requirement::BlockMember),
        // Issue #678: the role-type correction follows the sibling
        // character-write routes (block-scoped middleware enforcement).
        ("/characters/{id}/category", Requirement::BlockMember),
        // Issue #621: the per-character appearances read model is a
        // season-scoped role extract. Authenticated at the middleware (narrow
        // exception) with a handler-internal `// AUTHZ-GATE:` over
        // `has_active_costume_role_in_season` — the middleware cannot scope a
        // character to a season.
        ("/characters/{id}/appearances", Requirement::Authenticated),
        // Pieces
        ("/pieces", Requirement::BlockMember),
        ("/pieces/{id}", Requirement::BlockMember),
        ("/pieces/{id}/notes", Requirement::BlockMember),
        ("/pieces/{id}/name", Requirement::BlockMember),
        ("/pieces/{id}/details", Requirement::BlockMember),
        // Issue #544: PATCH + DELETE detail edit. Middleware-gated
        // `BlockMember`, but each handler performs an additional internal
        // piece-role gate (// AUTHZ-GATE:, ANY scope) — the middleware
        // cannot scope a piece to a season.
        ("/pieces/{id}/details/{detail_id}", Requirement::BlockMember),
        // Issue #543: middleware-gated `BlockMember`, but the handler performs
        // an additional internal piece-role gate (// AUTHZ-GATE:, ANY scope).
        ("/pieces/{id}/category", Requirement::BlockMember),
        // Issue #534: repertoire add/remove. Middleware-gated `BlockMember`,
        // but the handler performs an additional internal piece-role gate
        // on the TARGET season (// AUTHZ-GATE:) — the middleware cannot know
        // the season the repertoire mutation acts on.
        ("/pieces/{id}/seasons", Requirement::BlockMember),
        ("/pieces/{id}/seasons/{season_id}", Requirement::BlockMember),
        // Piece categories — id-based PATCH/archive needs membership
        ("/costume-categories/{id}", Requirement::BlockMember),
        ("/costume-categories/{id}/archive", Requirement::BlockMember),
        // Photos — Authenticated at middleware level, handler-internal
        // season-scoped auth gate (see AGENTS.md §7)
        ("/pieces/{piece_id}/photos", Requirement::Authenticated),
        (
            "/pieces/{piece_id}/photos/{photo_id}",
            Requirement::Authenticated,
        ),
        (
            "/pieces/{piece_id}/photos/{photo_id}/bytes",
            Requirement::Authenticated,
        ),
        // Outfits — middleware-gated `BlockMember`, and every handler performs
        // an additional internal gate that resolves the owning character's
        // season (// AUTHZ-GATE:): the middleware cannot scope an outfit to a
        // season.
        ("/outfits", Requirement::BlockMember),
        ("/outfits/{id}", Requirement::BlockMember),
        ("/outfits/{id}/variants", Requirement::BlockMember),
        ("/outfits/{id}/name", Requirement::BlockMember),
        ("/outfits/{id}/notes", Requirement::BlockMember),
        ("/outfits/{id}/pieces", Requirement::BlockMember),
        ("/outfits/{id}/pieces/{piece_id}", Requirement::BlockMember),
        (
            "/characters/{character_id}/outfits",
            Requirement::BlockMember,
        ),
        ("/outfits/{outfit_id}/photos", Requirement::Authenticated),
        (
            "/outfits/{outfit_id}/photos/{photo_id}",
            Requirement::Authenticated,
        ),
        (
            "/outfits/{outfit_id}/photos/{photo_id}/bytes",
            Requirement::Authenticated,
        ),
        // Continuity photos — Authenticated at middleware level,
        // handler-internal season-scoped auth gate (AUTHZ-GATE, AGENTS.md §7)
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos",
            Requirement::Authenticated,
        ),
        (
            "/shooting-days/{day_id}/scenes/{scene_id}/scene-shoots/{shoot_id}/continuity-photos/{photo_id}",
            Requirement::Authenticated,
        ),
        // Report endpoints — handler-internal season-scoped auth gates.
        // The JSON variants are classified like their PDF twins (issue #333).
        (
            "/shooting-days/{id}/report/dispo",
            Requirement::Authenticated,
        ),
        (
            "/shooting-days/{id}/report/shoot-day",
            Requirement::Authenticated,
        ),
        (
            "/shooting-days/{id}/report/soll-ist",
            Requirement::Authenticated,
        ),
        // PDF report endpoints — handler-internal season-scoped auth gates
        (
            "/shooting-days/{id}/report/dispo.pdf",
            Requirement::Authenticated,
        ),
        (
            "/shooting-days/{id}/report/shoot-day.pdf",
            Requirement::Authenticated,
        ),
        (
            "/shooting-days/{id}/report/planned-vs-actual.pdf",
            Requirement::Authenticated,
        ),
        (
            "/shooting-days/{id}/report/archive",
            Requirement::Authenticated,
        ),
        // Aggregated Soll-Ist reports (issue #571) — handler-internal
        // season-scoped auth gates, same policy as the day reports.
        ("/seasons/{id}/report/soll-ist", Requirement::Authenticated),
        ("/episodes/{id}/report/soll-ist", Requirement::Authenticated),
        (
            "/seasons/{id}/report/soll-ist.pdf",
            Requirement::Authenticated,
        ),
        (
            "/episodes/{id}/report/soll-ist.pdf",
            Requirement::Authenticated,
        ),
        ("/ai-import/scripts", Requirement::Authenticated),
        ("/ai-import/schedules", Requirement::Authenticated),
        ("/ai-import/jobs", Requirement::Authenticated),
        ("/ai-import/jobs/{id}", Requirement::Authenticated),
        ("/ai-import/jobs/{id}/events", Requirement::Authenticated),
        // The apply-run stream (issue #762): same Authenticated middleware
        // level as the job stream, with the per-job ownership + season gate
        // evaluated inside the handler (AUTHZ-GATE).
        (
            "/ai-import/jobs/{id}/apply-events",
            Requirement::Authenticated,
        ),
        ("/ai-import/jobs/{id}/preview", Requirement::Authenticated),
        ("/ai-import/jobs/{id}/apply", Requirement::Authenticated),
        // Issue #829: attaching a job's target block — same handler-internal
        // ownership + target-season gate as the apply it enables.
        ("/ai-import/jobs/{id}/target", Requirement::Authenticated),
        ("/ai-import/config", Requirement::Authenticated),
        ("/ai-import/config/{id}", Requirement::Authenticated),
        ("/ai-import/config/{id}/revoke", Requirement::Authenticated),
        ("/ai-import/providers", Requirement::Authenticated),
        (
            "/ai-import/providers/{provider}/models",
            Requirement::Authenticated,
        ),
        (
            "/ai-import/providers/{provider}/decision-models",
            Requirement::Authenticated,
        ),
        // Curated image-generation model catalog (issue #732) — same
        // AuthN level as the sibling catalog reads; the credential-role
        // gate is handler-internal (`// AUTHZ-GATE:`, like decision-models).
        (
            "/ai-import/providers/{provider}/image-models",
            Requirement::Authenticated,
        ),
        // Curated vision (page-image) model catalog (issue #1013) — same AuthN
        // level as the sibling catalog reads; the credential-role gate is
        // handler-internal (`// AUTHZ-GATE:`, like decision-models).
        (
            "/ai-import/providers/{provider}/vision-models",
            Requirement::Authenticated,
        ),
        // Provider health + budget read (issue #942 W4) — same AuthN level as
        // the sibling catalog reads; the credential-role gate is
        // handler-internal (`// AUTHZ-GATE:`), and the caller's own Vault
        // binding is resolved inside the handler.
        (
            "/ai-import/providers/{provider}/health",
            Requirement::Authenticated,
        ),
        // Prompt-default prefill for the AI-config dialog (issue #471) —
        // same AuthN level as the sibling catalog reads; the credential-role
        // gate is handler-internal (`// AUTHZ-GATE:`, like the providers).
        ("/ai-import/defaults", Requirement::Authenticated),
        // Ops surface (issue #409): deployment-scoped, handler-internal ops
        // gate (`authorize_ops`) inside the handler.
        ("/ops/projector-health", Requirement::Authenticated),
    ];

    let mut failures: Vec<String> = Vec::new();
    let mut documented: std::collections::HashSet<&str> = std::collections::HashSet::new();

    for (path, want) in expected {
        documented.insert(*path);
        let got = requirement_for(path);
        if got != *want {
            failures.push(format!("  {:<55} expected {want:?}, got {got:?}", path));
        }
    }

    // Every path from the OpenAPI spec must have a documented expectation.
    for path in &api {
        // ADR-021 D1: ApiDoc uses `context_path = "/v1"`, so every
        // documented path carries the `/v1` prefix. The requirement table
        // below is version-less; strip the prefix before comparing.
        let normalized = path.strip_prefix("/v1").unwrap_or(path.as_str());
        if !documented.contains(normalized) {
            failures.push(format!(
                "  {:<55} MISSING from expected table — \
                 add entry with deliberate requirement",
                path
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "Route-authorization mismatches ({count}):\n{failures}\n\n\
         To fix: add/update the `expected` table in this test with the correct\n\
         requirement for each route.  See the doc comment on \
         `api_routes_are_behind_auth_middleware`.",
        count = failures.len(),
        failures = failures.join("\n"),
    );
}

/// The OpenAPI spec generated by [`ApiDoc`] does **not** include Swagger-UI
/// paths — those are served separately via `utoipa_swagger_ui::SwaggerUi` and
/// explicitly excluded from authentication in [`api::auth::auth_middleware`].
///
/// This test documents that:
/// 1. No Swagger paths leak into the ApiDoc (they come from a separate
///    `Router` merge in `app_router`).
/// 2. No API path accidentally starts with a swagger prefix (which would
///    cause it to bypass auth_middleware by mistake).
#[test]
fn swagger_routes_are_excluded_from_auth_middleware() {
    // auth_middleware (mod.rs:266-272) skips these prefixes.
    let skip_prefixes = ["/swagger-ui", "/api-docs"];

    // Swagger paths are NOT in the ApiDoc — they come from the SwaggerUi layer.
    let (api, swagger) = partition_paths();
    assert!(
        swagger.is_empty(),
        "Swagger paths found in ApiDoc — they belong to the SwaggerUi layer: {swagger:?}",
    );

    // Every API path must NOT start with a swagger prefix.
    for path in &api {
        for prefix in &skip_prefixes {
            assert!(
                !path.starts_with(prefix),
                "API path `{path}` starts with swagger prefix `{prefix}` \
                 — it would accidentally bypass auth_middleware",
            );
        }
    }
}
