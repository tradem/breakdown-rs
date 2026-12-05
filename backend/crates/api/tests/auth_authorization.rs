// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: mimo-v2.5 (opencode-go)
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
#![allow(
    unsafe_code,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
// test-only JWT/socket stubs
use std::sync::Arc;

use api::auth::authorization::{
    AuthorizationState, MembershipAuthorizationPolicy, Requirement, SeasonPhotoAccessPolicy,
    authorize_middleware,
};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body as AxumBody;
use axum::http::{Request, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::routing::post;
use breakdown_core::membership::policy::{AuthContext, AuthorizationPolicy, PolicyDecision};
use breakdown_core::shared::BlockId;
use tower::ServiceExt;

use std::sync::atomic::{AtomicBool, Ordering};

use api::auth::{AuthState, CurrentUser, auth_middleware};

struct AllowAll;
#[async_trait]
impl AuthorizationPolicy for AllowAll {
    async fn authorize(&self, _ctx: &AuthContext) -> PolicyDecision {
        PolicyDecision::Allow
    }
}

// Single sequential test: env vars are process-global, so mutating
// them from two parallel tests would race. Cover both accessors here.
#[test]
fn authz_env_variants() {
    // Clear every auth variable up front — including the ones this test does
    // not set — so an inherited value (`DEV_AUTH_EMAIL` from a local dev shell,
    // say) can never change what the assertions below observe.
    unsafe {
        std::env::remove_var("OIDC_ISS");
        std::env::remove_var("OIDC_AUDIENCE");
        std::env::remove_var("OIDC_JWKS_URL");
        std::env::remove_var("DEV_AUTH_SUB");
        std::env::remove_var("DEV_AUTH_EMAIL");
        std::env::remove_var("AUTHZ_ENFORCE");
    }

    // enforce_from_env defaults on; "false"/"0" disable; "true" enables.
    assert!(AuthorizationState::enforce_from_env());
    unsafe {
        std::env::set_var("AUTHZ_ENFORCE", "false");
    }
    assert!(!AuthorizationState::enforce_from_env());
    unsafe {
        std::env::set_var("AUTHZ_ENFORCE", "0");
    }
    assert!(!AuthorizationState::enforce_from_env());
    unsafe {
        std::env::set_var("AUTHZ_ENFORCE", "true");
    }
    assert!(AuthorizationState::enforce_from_env());
    unsafe {
        std::env::remove_var("AUTHZ_ENFORCE");
    }

    // Neither configured -> dev/prod is undecided; builder still returns a
    // usable (dev) state, defaulting enforcement off.
    unsafe {
        std::env::set_var("DEV_AUTH_SUB", "dev-user");
    }
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(!st.enforce());
    // Dev + AUTHZ_ENFORCE=false must stay off (catches &&/|| flip).
    unsafe {
        std::env::set_var("AUTHZ_ENFORCE", "false");
    }
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(!st.enforce());
    unsafe {
        std::env::remove_var("AUTHZ_ENFORCE");
    }
    // Dev + AUTHZ_ENFORCE=true -> on.
    unsafe {
        std::env::set_var("AUTHZ_ENFORCE", "true");
    }
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(st.enforce());
    unsafe {
        std::env::remove_var("AUTHZ_ENFORCE");
        std::env::remove_var("DEV_AUTH_SUB");
    }

    // Production path: default on.
    unsafe {
        std::env::set_var("OIDC_ISS", "https://iss");
        std::env::set_var("OIDC_AUDIENCE", "aud");
        std::env::set_var("OIDC_JWKS_URL", "https://iss/.well-known/jwks");
    }
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(st.enforce());

    // Issue #935: a leftover DEV_AUTH_SUB next to real OIDC must NOT default
    // AUTHZ_ENFORCE to false — only a genuine dev-auth boot (no OIDC_ISS and no
    // other OIDC variable) may be log-only.
    unsafe {
        std::env::set_var("DEV_AUTH_SUB", "leftover-dev-user");
    }
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(
        st.enforce(),
        "OIDC configured + leftover DEV_AUTH_SUB must enforce by default"
    );
    // The startup guard rail recognises the same mix and names both families.
    assert_eq!(
        api::auth::mixed_dev_and_oidc_config(),
        Some((
            vec!["OIDC_ISS", "OIDC_AUDIENCE", "OIDC_JWKS_URL"],
            vec!["DEV_AUTH_SUB"]
        )),
        "mixed OIDC + dev-auth config must be reported at startup"
    );

    // Partial OIDC config (issuer absent): dev authentication stays active, but
    // the half-configured OIDC migration must not also disable enforcement.
    unsafe {
        std::env::remove_var("OIDC_ISS");
    }
    assert!(
        api::auth::dev_auth_active(),
        "only OIDC_ISS ends dev auth, not OIDC_AUDIENCE"
    );
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(
        st.enforce(),
        "partial OIDC config + DEV_AUTH_SUB must enforce by default"
    );
    assert_eq!(
        api::auth::mixed_dev_and_oidc_config(),
        Some((vec!["OIDC_AUDIENCE", "OIDC_JWKS_URL"], vec!["DEV_AUTH_SUB"])),
        "a partial OIDC mix must be reported at startup too"
    );

    // An explicit opt-out still reaches log-only mode.
    unsafe {
        std::env::set_var("AUTHZ_ENFORCE", "false");
    }
    let st = AuthorizationState::from_env_or_dev(Arc::new(AllowAll));
    assert!(
        !st.enforce(),
        "explicit AUTHZ_ENFORCE=false must still disable enforcement"
    );
    unsafe {
        std::env::remove_var("AUTHZ_ENFORCE");
        std::env::remove_var("DEV_AUTH_SUB");
        std::env::remove_var("DEV_AUTH_EMAIL");
        std::env::remove_var("OIDC_ISS");
        std::env::remove_var("OIDC_AUDIENCE");
        std::env::remove_var("OIDC_JWKS_URL");
    }
}

/// Policy that always panics — used to verify the fail-closed guarantee.
struct PanickingPolicy;
#[async_trait]
impl AuthorizationPolicy for PanickingPolicy {
    async fn authorize(&self, _ctx: &AuthContext) -> PolicyDecision {
        panic!("intentional policy panic");
    }
}

/// All known block-scoped paths (i.e. every route not on the allowlist) MUST
/// resolve to `Requirement::BlockMember` — this is the Deny-by-Default
/// guarantee.
///
/// Keep this list in sync with the route definitions in `handlers/mod.rs`.
#[test]
fn block_scoped_paths_default_to_block_member() {
    let block_scoped: &[&str] = &[
        // Blocks (detail + sub-resources except /members/accept)
        "/blocks/00000000-0000-7000-8000-000000000000",
        "/blocks/00000000-0000-7000-8000-000000000000/audit",
        "/blocks/00000000-0000-7000-8000-000000000000/members",
        "/blocks/00000000-0000-7000-8000-000000000000/members/leave",
        "/blocks/00000000-0000-7000-8000-000000000000/members/some-user-id",
        "/blocks/00000000-0000-7000-8000-000000000000/members/some-user-id/role",
        "/blocks/00000000-0000-7000-8000-000000000000/time-span",
        // Episodes
        "/episodes",
        "/episodes/00000000-0000-7000-8000-000000000000",
        "/episodes/00000000-0000-7000-8000-000000000000/name",
        "/episodes/00000000-0000-7000-8000-000000000000/shooting-days",
        // Scenes
        "/scenes",
        "/scenes/00000000-0000-7000-8000-000000000000",
        "/scenes/00000000-0000-7000-8000-000000000000/details",
        "/scenes/00000000-0000-7000-8000-000000000000/characters",
        "/scenes/00000000-0000-7000-8000-000000000000/characters/00000000-0000-7000-8000-000000000000",
        "/scenes/00000000-0000-7000-8000-000000000000/shooting-days",
        "/scenes/00000000-0000-7000-8000-000000000000/shooting-days/00000000-0000-7000-8000-000000000000",
        // Shooting days
        "/shooting-days/00000000-0000-7000-8000-000000000000",
        "/shooting-days/00000000-0000-7000-8000-000000000000/archive",
        "/shooting-days/00000000-0000-7000-8000-000000000000/wrap",
        // SceneShoot execution + notes (block-scoped, issue #333)
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/start",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/actual-order",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/finish",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/skip",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/notes",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/notes/00000000-0000-7000-8000-000000000000",
        // Characters
        "/characters",
        "/characters/00000000-0000-7000-8000-000000000000",
        "/characters/00000000-0000-7000-8000-000000000000/measurements",
        "/characters/00000000-0000-7000-8000-000000000000/contact",
        // Pieces (non-photo)
        "/pieces",
        "/pieces/00000000-0000-7000-8000-000000000000",
        "/pieces/00000000-0000-7000-8000-000000000000/notes",
        "/pieces/00000000-0000-7000-8000-000000000000/assign",
        "/pieces/00000000-0000-7000-8000-000000000000/details",
        "/pieces/00000000-0000-7000-8000-000000000000/unassign",
        // Piece categories (non-season-scoped)
        "/costume-categories/00000000-0000-7000-8000-000000000000",
        "/costume-categories/00000000-0000-7000-8000-000000000000/archive",
    ];

    for path in block_scoped {
        assert!(
            matches!(
                api::auth::authorization::requirement_for(path),
                Requirement::BlockMember
            ),
            "expected BlockMember for block-scoped path: {path}"
        );
    }
}

/// All known allowlist paths MUST resolve to `Requirement::Authenticated`.
///
/// Keep this list in sync with the arms in `requirement_for()`.
#[test]
fn allowlist_paths_map_to_authenticated_only() {
    let allowlist: &[&str] = &[
        // Seasons (everything under /seasons)
        "/seasons",
        "/seasons/00000000-0000-7000-8000-000000000000",
        "/seasons/00000000-0000-7000-8000-000000000000/costume-categories",
        "/seasons/00000000-0000-7000-8000-000000000000/name",
        // Block listing/creation (exact /blocks only)
        "/blocks",
        // Photo paths (contain "/photos")
        "/pieces/00000000-0000-7000-8000-000000000000/photos",
        "/pieces/00000000-0000-7000-8000-000000000000/photos/00000000-0000-7000-8000-000000000000/bytes",
        "/pieces/00000000-0000-7000-8000-000000000000/photos/00000000-0000-7000-8000-000000000000",
        // Accept invitation
        "/blocks/00000000-0000-7000-8000-000000000000/members/accept",
        // Series-scoped audit journal (issue #342): the handler verifies
        // active membership in the queried series itself.
        "/audit",
        "/v1/audit",
        // Continuity photos (season-scoped handler-internal gate, issue #333)
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/continuity-photos",
        "/shooting-days/00000000-0000-7000-8000-000000000000/scenes/00000000-0000-7000-8000-000000000000/scene-shoots/00000000-0000-7000-8000-000000000000/continuity-photos/00000000-0000-7000-8000-000000000000",
        // JSON report routes (issue #333): authenticated-only, same
        // handler-internal season gate as their PDF twins.
        "/shooting-days/00000000-0000-7000-8000-000000000000/report/dispo",
        "/shooting-days/00000000-0000-7000-8000-000000000000/report/shoot-day",
        "/shooting-days/00000000-0000-7000-8000-000000000000/report/soll-ist",
        // Ops surface (issue #409): deployment-scoped, handler-internal ops
        // gate (`authorize_ops`) inside the handler.
        "/ops/projector-health",
        "/v1/ops/projector-health",
        // Per-character appearances (issue #621): season-scoped
        // handler-internal piece-role gate (`// AUTHZ-GATE:`), authenticated
        // only at the middleware.
        "/characters/00000000-0000-7000-8000-000000000000/appearances",
        "/v1/characters/00000000-0000-7000-8000-000000000000/appearances",
    ];

    for path in allowlist {
        assert!(
            matches!(
                api::auth::authorization::requirement_for(path),
                Requirement::Authenticated
            ),
            "expected Authenticated for allowlist path: {path}"
        );
    }
}

/// The JSON report routes are authenticated-only like their PDF twins, but
/// the rule is scoped to shooting-day reports: an unrelated `/report/*` path
/// must stay block-scoped (kills the "drop the `/shooting-days/` prefix or the
/// report-kind check" mutants).
#[test]
fn json_report_routes_are_authenticated_only() {
    const DAY: &str = "/shooting-days/00000000-0000-7000-8000-000000000000";
    for kind in ["dispo", "shoot-day", "soll-ist"] {
        let path = format!("{DAY}/report/{kind}");
        assert!(
            matches!(
                api::auth::authorization::requirement_for(&path),
                Requirement::Authenticated
            ),
            "expected Authenticated for {path}"
        );
    }

    // A report route outside the shooting-day scope stays block-scoped.
    assert!(
        matches!(
            api::auth::authorization::requirement_for(
                "/episodes/00000000-0000-7000-8000-000000000000/report/dispo"
            ),
            Requirement::BlockMember
        ),
        "expected BlockMember for a non-shooting-day /report path"
    );
    // An unknown shooting-day report kind stays block-scoped.
    assert!(
        matches!(
            api::auth::authorization::requirement_for(&format!("{DAY}/report/summary")),
            Requirement::BlockMember
        ),
        "expected BlockMember for an unknown shooting-day report kind"
    );
}

/// The series-scoped audit journal is authenticated-only, while its
/// block-scoped sibling stays `BlockMember` (issue #342).
///
/// The journal is filtered by the `project_id` **query parameter**, so the
/// caller's active block (`X-Active-Block`) is unrelated to the series whose
/// journal is requested — the middleware check would give false assurance and
/// the series check happens in the handler (`// AUTHZ-GATE:`). This test kills
/// the `delete the /audit arm` mutant (which would silently reinstate the
/// mismatch) and the `starts_with("/audit")` mutant (which would also drop
/// the block-membership check from `/blocks/{id}/audit`).
#[test]
fn series_audit_route_is_authenticated_only_block_audit_stays_block_member() {
    assert!(
        matches!(
            api::auth::authorization::requirement_for("/audit"),
            Requirement::Authenticated
        ),
        "expected Authenticated for /audit (series-scoped, handler-gated)"
    );
    assert!(
        matches!(
            api::auth::authorization::requirement_for("/v1/audit"),
            Requirement::Authenticated
        ),
        "expected Authenticated for /v1/audit (version-independent classification)"
    );

    // The block-scoped twin must NOT be dragged onto the allowlist.
    let block_audit = "/blocks/00000000-0000-7000-8000-000000000000/audit";
    assert!(
        matches!(
            api::auth::authorization::requirement_for(block_audit),
            Requirement::BlockMember
        ),
        "expected BlockMember for {block_audit}"
    );

    // A path that merely starts with the segment is still block-scoped:
    // only the exact `/audit` route is series-scoped.
    assert!(
        matches!(
            api::auth::authorization::requirement_for("/audit-entries"),
            Requirement::BlockMember
        ),
        "expected BlockMember for a path that only starts with /audit"
    );
}

/// PDF report paths require BOTH conditions: ends_with(".pdf") AND
/// contains("/report/"). The mutant `replace && with ||` would allow
/// paths that only satisfy one condition — this test kills it.
#[test]
fn pdf_report_requires_both_conditions() {
    // Both conditions true → Authenticated
    assert!(
        matches!(
            api::auth::authorization::requirement_for("/report/summary.pdf"),
            Requirement::Authenticated
        ),
        "expected Authenticated for /report/summary.pdf"
    );

    // ends_with(".pdf") but NOT contains("/report/") → BlockMember
    assert!(
        matches!(
            api::auth::authorization::requirement_for("/other/document.pdf"),
            Requirement::BlockMember
        ),
        "expected BlockMember for /other/document.pdf (no /report/)"
    );

    // contains("/report/") but NOT ends_with(".pdf") → BlockMember
    assert!(
        matches!(
            api::auth::authorization::requirement_for("/report/summary"),
            Requirement::BlockMember
        ),
        "expected BlockMember for /report/summary (no .pdf extension)"
    );
}

#[tokio::test]
async fn panicking_policy_yields_403_never_500() {
    // Build a router with dev auth (injects dummy CurrentUser) and the
    // authorize_middleware backed by a panicking policy with enforcement on.
    let auth = Arc::new(AuthState::dev(CurrentUser::dummy("panic-test")));
    let policy = Arc::new(PanickingPolicy);
    let authz = Arc::new(AuthorizationState::new(policy, /*enforce=*/ true));

    let app = Router::new()
        .route("/scenes", post(|| async { StatusCode::OK }))
        .layer(from_fn_with_state(authz, authorize_middleware))
        .layer(from_fn_with_state(auth, auth_middleware))
        .with_state(());

    let block_id = BlockId::new();
    let req = Request::builder()
        .method("POST")
        .uri("/scenes")
        .header("X-Active-Block", block_id.0.to_string())
        .body(AxumBody::empty())
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "panicking policy must yield 403 (fail-closed), never 500"
    );
}

// ─── SeasonPhotoAccessPolicy::authorize_season ────────────────────

use breakdown_core::error::DomainError;
use breakdown_core::membership::policy::{Action, SeasonAuthContext};
use breakdown_core::membership::{MembershipRepository, MembershipView, Role};
use breakdown_core::shared::{ProjectId, SeasonId, UserId};

/// A MembershipRepository whose `has_active_costume_role_in_season` returns
/// a configurable value — used to test each branch of the authorize_season
/// match expression.
struct MockSeasonMembershipRepo {
    ok: AtomicBool,
    result: AtomicBool,
    err: Option<String>,
}

impl MockSeasonMembershipRepo {
    fn allow() -> Self {
        Self {
            ok: AtomicBool::new(true),
            result: AtomicBool::new(true),
            err: None,
        }
    }
    fn deny() -> Self {
        Self {
            ok: AtomicBool::new(true),
            result: AtomicBool::new(false),
            err: None,
        }
    }
    fn err_msg(msg: &str) -> Self {
        Self {
            ok: AtomicBool::new(false),
            result: AtomicBool::new(false),
            err: Some(msg.into()),
        }
    }
}

#[async_trait]
impl MembershipRepository for MockSeasonMembershipRepo {
    async fn find(
        &self,
        _block_id: BlockId,
        _user_id: UserId,
    ) -> Result<Option<MembershipView>, DomainError> {
        Ok(None)
    }
    async fn list_by_block(
        &self,
        _block_id: BlockId,
        _limit: i64,
        _offset: i64,
    ) -> Result<Vec<MembershipView>, DomainError> {
        Ok(Vec::new())
    }
    async fn is_active_member(
        &self,
        _block_id: BlockId,
        _user_id: UserId,
    ) -> Result<bool, DomainError> {
        Ok(false)
    }
    async fn has_active_membership_in_project(
        &self,
        _project_id: ProjectId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        // Mirror the piece-role mock behaviour: this repo is keyed on the
        // ok/result/err triple, not on the tenant dimension.
        self.has_active_costume_role_in_season(SeasonId::new(), user_id)
            .await
    }

    async fn has_active_costume_role_in_project(
        &self,
        _project_id: ProjectId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        // Mirror the piece-role mock behaviour: this repo is keyed on the
        // ok/result/err triple, not on the tenant dimension.
        self.has_active_costume_role_in_season(SeasonId::new(), user_id)
            .await
    }

    async fn has_active_costume_role_in_season(
        &self,
        _season_id: SeasonId,
        _user_id: UserId,
    ) -> Result<bool, DomainError> {
        if !self.ok.load(Ordering::Relaxed) {
            return Err(DomainError::validation(
                self.err.clone().unwrap_or_else(|| "mock error".into()),
            ));
        }
        Ok(self.result.load(Ordering::Relaxed))
    }

    async fn effective_costume_role_in_season(
        &self,
        season_id: SeasonId,
        user_id: UserId,
    ) -> Result<Option<Role>, DomainError> {
        // Dimension-free mock (ok/result/err only): no project-scoped grant can
        // be seeded here, so the effective resolution is the block-scope answer.
        self.has_active_costume_role_in_season(season_id, user_id)
            .await
            // `Some` only carries the verdict here; the mock has no role
            // dimension, so a representative costume-department role is used.
            .map(|active| active.then_some(Role::CostumeDesigner))
    }

    async fn has_active_report_archive_role_in_season(
        &self,
        season_id: SeasonId,
        user_id: UserId,
    ) -> Result<bool, DomainError> {
        // Mirror piece-role mock behaviour for archive-role checks.
        self.has_active_costume_role_in_season(season_id, user_id)
            .await
    }

    async fn has_active_credential_role(&self, user_id: UserId) -> Result<bool, DomainError> {
        self.has_active_costume_role_in_season(SeasonId::new(), user_id)
            .await
    }

    async fn has_active_ops_role(&self, user_id: UserId) -> Result<bool, DomainError> {
        // Mock reuses the same ok/err switches as the other predicates.
        self.has_active_costume_role_in_season(SeasonId::new(), user_id)
            .await
    }
}

#[tokio::test]
async fn season_photo_policy_allows_when_repo_returns_ok_true() {
    let policy = SeasonPhotoAccessPolicy::new(Arc::new(MockSeasonMembershipRepo::allow()));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    assert_eq!(policy.authorize_season(&ctx).await, PolicyDecision::Allow);
}

#[tokio::test]
async fn season_photo_policy_denies_when_repo_returns_ok_false() {
    let policy = SeasonPhotoAccessPolicy::new(Arc::new(MockSeasonMembershipRepo::deny()));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    assert_eq!(policy.authorize_season(&ctx).await, PolicyDecision::Deny);
}

#[tokio::test]
async fn season_photo_policy_denies_when_repo_returns_err() {
    let policy =
        SeasonPhotoAccessPolicy::new(Arc::new(MockSeasonMembershipRepo::err_msg("db down")));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    assert_eq!(policy.authorize_season(&ctx).await, PolicyDecision::Deny);
}

// ─── Fallible season/credential-role checks (issue #175) ─────────
//
// The AI import gates route through `authorize_season_result` /
// `authorize_credential_role`, which are FALLIBLE: a read-model failure must
// stay visible as a mapped server error instead of silently becoming a 403.

#[tokio::test]
async fn membership_policy_season_result_allows_when_repo_returns_ok_true() {
    let policy = MembershipAuthorizationPolicy::new(Arc::new(MockSeasonMembershipRepo::allow()));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    assert_eq!(
        policy.authorize_season_result(&ctx).await,
        Ok(PolicyDecision::Allow)
    );
}

#[tokio::test]
async fn membership_policy_season_result_denies_when_repo_returns_ok_false() {
    let policy = MembershipAuthorizationPolicy::new(Arc::new(MockSeasonMembershipRepo::deny()));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    assert_eq!(
        policy.authorize_season_result(&ctx).await,
        Ok(PolicyDecision::Deny)
    );
}

#[tokio::test]
async fn membership_policy_season_result_propagates_repo_error() {
    let policy =
        MembershipAuthorizationPolicy::new(Arc::new(MockSeasonMembershipRepo::err_msg("db down")));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    let result = policy.authorize_season_result(&ctx).await;
    assert!(
        matches!(result, Err(DomainError::Validation { ref reason, .. }) if reason == "db down"),
        "repo failure must propagate, not be conflated with a denial: {result:?}"
    );
}

#[tokio::test]
async fn membership_policy_credential_role_allows_when_repo_returns_ok_true() {
    let policy = MembershipAuthorizationPolicy::new(Arc::new(MockSeasonMembershipRepo::allow()));
    assert_eq!(
        policy
            .authorize_credential_role(&UserId::from_sub("test-user".to_string()))
            .await,
        Ok(PolicyDecision::Allow)
    );
}

#[tokio::test]
async fn membership_policy_credential_role_denies_when_repo_returns_ok_false() {
    let policy = MembershipAuthorizationPolicy::new(Arc::new(MockSeasonMembershipRepo::deny()));
    assert_eq!(
        policy
            .authorize_credential_role(&UserId::from_sub("test-user".to_string()))
            .await,
        Ok(PolicyDecision::Deny)
    );
}

#[tokio::test]
async fn membership_policy_credential_role_propagates_repo_error() {
    let policy =
        MembershipAuthorizationPolicy::new(Arc::new(MockSeasonMembershipRepo::err_msg("db down")));
    let result = policy
        .authorize_credential_role(&UserId::from_sub("test-user".to_string()))
        .await;
    assert!(
        matches!(result, Err(DomainError::Validation { ref reason, .. }) if reason == "db down"),
        "repo failure must propagate, not be conflated with a denial: {result:?}"
    );
}

#[tokio::test]
async fn season_photo_policy_season_result_propagates_repo_error() {
    let policy =
        SeasonPhotoAccessPolicy::new(Arc::new(MockSeasonMembershipRepo::err_msg("db down")));
    let ctx = SeasonAuthContext {
        actor: UserId::from_sub("test-user".to_string()),
        season_id: SeasonId::new(),
        action: Action::Write,
    };
    let result = policy.authorize_season_result(&ctx).await;
    assert!(
        matches!(result, Err(DomainError::Validation { ref reason, .. }) if reason == "db down"),
        "fallible season check must propagate repo errors (unlike authorize_season): {result:?}"
    );
}

// ─── authorize_middleware: GET → Read, POST → Write ───────────────

/// Policy that allows GET (Read) but denies POST (Write) — used to verify
/// the `req.method() == Method::GET` branch in `authorize_middleware`.
struct ReadOnlyPolicy;
#[async_trait]
impl AuthorizationPolicy for ReadOnlyPolicy {
    async fn authorize(&self, ctx: &AuthContext) -> PolicyDecision {
        match ctx.action {
            Action::Read => PolicyDecision::Allow,
            Action::Write => PolicyDecision::Deny,
        }
    }
}

#[tokio::test]
async fn authorize_middleware_maps_get_to_read_action() {
    use axum::routing::get;

    let auth = Arc::new(AuthState::dev(CurrentUser::dummy("get-test")));
    let policy = Arc::new(ReadOnlyPolicy);
    let authz = Arc::new(AuthorizationState::new(policy, /*enforce=*/ true));

    let app = Router::new()
        .route("/scenes", get(|| async { StatusCode::OK }))
        .layer(from_fn_with_state(authz, authorize_middleware))
        .layer(from_fn_with_state(auth, auth_middleware))
        .with_state(());

    let block_id = BlockId::new();
    let req = Request::builder()
        .method("GET")
        .uri("/scenes")
        .header("X-Active-Block", block_id.0.to_string())
        .body(AxumBody::empty())
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "GET request should be allowed by ReadOnlyPolicy (Action::Read)"
    );
}

#[tokio::test]
async fn authorize_middleware_maps_post_to_write_action() {
    let auth = Arc::new(AuthState::dev(CurrentUser::dummy("post-test")));
    let policy = Arc::new(ReadOnlyPolicy);
    let authz = Arc::new(AuthorizationState::new(policy, /*enforce=*/ true));

    let app = Router::new()
        .route("/scenes", post(|| async { StatusCode::OK }))
        .layer(from_fn_with_state(authz, authorize_middleware))
        .layer(from_fn_with_state(auth, auth_middleware))
        .with_state(());

    let block_id = BlockId::new();
    let req = Request::builder()
        .method("POST")
        .uri("/scenes")
        .header("X-Active-Block", block_id.0.to_string())
        .body(AxumBody::empty())
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "POST request should be denied by ReadOnlyPolicy (Action::Write)"
    );
}
