// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: hy4-preview (opencode-go)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)

//! Authorization policy for the API layer (Section 5, Decision D2/D5).
//!
//! The [`AuthorizationPolicy`] port and [`PolicyDecision`]/[`Action`] types
//! live in `core`; this module provides the concrete, membership-backed
//! implementation and the Axum middleware that enforces it. Authorization is
//! **action-scoped** (the caller's active block, Decision D2) and runs *after*
//! the [`crate::auth::auth_middleware`].

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use breakdown_core::error::DomainError;
use breakdown_core::membership::MembershipRepository;
use breakdown_core::membership::policy::{
    Action, AuthContext, AuthorizationPolicy, PolicyDecision, SeasonAuthContext,
};
use breakdown_core::shared::UserId;

use crate::auth::{ActiveBlock, AuthError, CurrentUser};

/// Membership-backed authorization policy (v1: membership-only).
///
/// Generic over the read-model repository so it can be constructed with the
/// production `MembershipRepositoryImpl` (and remain unit-testable). Exposes
/// the dyn-safe [`AuthorizationPolicy`] port.
pub struct MembershipAuthorizationPolicy<Repo: MembershipRepository> {
    repo: Arc<Repo>,
    /// Deployment-scoped ops bootstrap allowlist (`OPS_ADMIN_SUBS`, issue
    /// #409): trusted OIDC subs that hold ops access even before any
    /// `ops_admin` membership row exists (cold start). Consulted by
    /// [`Self::authorize_ops`]; the membership predicate stays the durable,
    /// delegable grant path.
    ops_admins: Vec<String>,
}

impl<Repo: MembershipRepository> MembershipAuthorizationPolicy<Repo> {
    /// Build a policy that consults `repo` for active-membership (no ops
    /// bootstrap allowlist — use [`Self::with_ops_admins`] to add one).
    pub fn new(repo: Arc<Repo>) -> Self {
        Self {
            repo,
            ops_admins: Vec::new(),
        }
    }

    /// Attach the `OPS_ADMIN_SUBS` bootstrap allowlist (issue #409).
    pub fn with_ops_admins(mut self, subs: Vec<String>) -> Self {
        self.ops_admins = subs;
        self
    }
}

#[async_trait::async_trait]
impl<Repo: MembershipRepository + 'static> AuthorizationPolicy
    for MembershipAuthorizationPolicy<Repo>
{
    async fn authorize(&self, ctx: &AuthContext) -> PolicyDecision {
        match self
            .repo
            .is_active_member(ctx.block_id, ctx.actor.clone())
            .await
        {
            Ok(true) => PolicyDecision::Allow,
            // Any error (or non-member) fails closed to Deny.
            _ => PolicyDecision::Deny,
        }
    }

    /// Season-scoped costume authorization, resolved through
    /// [`MembershipRepository::effective_costume_role_in_season`] (openspec
    /// change `project-scoped-membership`, design D2).
    ///
    /// **Precedence:** an active block membership with a costume-dept role in
    /// any block of the season, else an active project-scoped costume role on
    /// the season's `project_id`, else `Deny`. The `project_id` is resolved
    /// *from the season*, never from the request, and the resolution lives in
    /// the repository — this policy must not re-implement it.
    ///
    /// The new second scope is what makes a **block-less** season authorizable
    /// at all: the block scope joins `projection_block`, so a season with no
    /// block had no roles and the block-less AI-import upload (`829` D1) was
    /// refused with `403 ai-import.forbidden` even for the project's costume
    /// designer.
    ///
    /// Fail-closed: a read-model failure is propagated as `Err` (the caller
    /// answers a mapped server error, never `Allow`), a projection miss or an
    /// unresolvable season is `Deny`.
    async fn authorize_season_result(
        &self,
        ctx: &SeasonAuthContext,
    ) -> Result<PolicyDecision, DomainError> {
        self.repo
            .effective_costume_role_in_season(ctx.season_id, ctx.actor.clone())
            .await
            .map(|role| {
                if role.is_some() {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny
                }
            })
    }

    async fn authorize_credential_role(
        &self,
        actor: &UserId,
    ) -> Result<PolicyDecision, DomainError> {
        self.repo
            .has_active_credential_role(actor.clone())
            .await
            .map(|active| {
                if active {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny
                }
            })
    }

    async fn authorize_ops(&self, actor: &UserId) -> Result<PolicyDecision, DomainError> {
        // Bootstrap allowlist first (infallible config): deployment operators
        // hold ops access even with no `ops_admin` membership row yet
        // (issue #409 cold start).
        if self.ops_admins.iter().any(|sub| sub == actor.as_str()) {
            return Ok(PolicyDecision::Allow);
        }
        self.repo
            .has_active_ops_role(actor.clone())
            .await
            .map(|active| {
                if active {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny
                }
            })
    }
}

/// Season-scoped costume-photo authorization policy (v1: derived).
///
/// Grants access if the caller holds an **effective** costume-dept role
/// (`costume_designer`, `wardrobe_supervisor`, `costume_assistant`) in the
/// target season: an `active` block membership in any block of that season,
/// else an `active` project-scoped costume role on the season's project
/// (`openspec/changes/project-scoped-membership`, design D2).
///
/// ## Between-blocks gap (v1 limitation)
///
/// A costumer between contracts (left Block 3, not yet in Block 5 of the
/// same season) loses photo access. This is accepted as correct from a
/// security standpoint — when a user is not on the production, they do not
/// get confidential photos. The project scope softens this where it matters
/// most: a holder of a project-scoped costume role keeps photo access across
/// the gap (openspec change `project-scoped-membership`).
///
/// ## v2 evolution (SeasonCrew)
///
/// When users hit the between-blocks gap, an additive `SeasonCrew` aggregate
/// will be introduced. The upgrade path is non-breaking:
/// `authorized = derived-from-active-block OR season-crew-grant`.
/// The `SeasonPhotoAccessPolicy` trait method signature is unchanged — only
/// the impl changes. See ADR-019, D4 for the full evolution plan.
pub struct SeasonPhotoAccessPolicy<Repo: MembershipRepository> {
    repo: Arc<Repo>,
}

impl<Repo: MembershipRepository> SeasonPhotoAccessPolicy<Repo> {
    /// Build a policy that consults `repo` for season-scoped active
    /// costume-dept membership.
    pub fn new(repo: Arc<Repo>) -> Self {
        Self { repo }
    }
}

#[async_trait::async_trait]
impl<Repo: MembershipRepository + 'static> AuthorizationPolicy for SeasonPhotoAccessPolicy<Repo> {
    async fn authorize(&self, _ctx: &AuthContext) -> PolicyDecision {
        // Block-scoped authorization is not applicable to photo access.
        PolicyDecision::Deny
    }

    async fn authorize_season(&self, ctx: &SeasonAuthContext) -> PolicyDecision {
        // Effective resolution (block scope first, then the season's project
        // scope) — the same precedence as `authorize_season_result`. An
        // infallible surface has to fold an error into the denial itself.
        match self
            .repo
            .effective_costume_role_in_season(ctx.season_id, ctx.actor.clone())
            .await
        {
            Ok(Some(_)) => PolicyDecision::Allow,
            // Any error (or non-costume-role) fails closed to Deny.
            _ => PolicyDecision::Deny,
        }
    }

    async fn authorize_season_result(
        &self,
        ctx: &SeasonAuthContext,
    ) -> Result<PolicyDecision, DomainError> {
        self.repo
            .effective_costume_role_in_season(ctx.season_id, ctx.actor.clone())
            .await
            .map(|role| {
                if role.is_some() {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny
                }
            })
    }
}

/// Shared authorization state for the [`authorize_middleware`].
#[derive(Clone)]
pub struct AuthorizationState {
    policy: Arc<dyn AuthorizationPolicy>,
    /// When `true`, denials return `403`. When `false` (log-only / staged
    /// rollout), every request is allowed but denials are logged.
    enforce: bool,
}

impl AuthorizationState {
    /// Read-only access to the enforcement flag (for diagnostics/logging).
    pub fn enforce(&self) -> bool {
        self.enforce
    }

    /// Production/test state.
    pub fn new(policy: Arc<dyn AuthorizationPolicy>, enforce: bool) -> Self {
        Self { policy, enforce }
    }

    /// Read the enforcement flag from `AUTHZ_ENFORCE` (default: enforce).
    pub fn enforce_from_env() -> bool {
        Self::enforce_flag_from_env(true)
    }

    /// Parse `AUTHZ_ENFORCE` (`"false"` / `"0"` disable), falling back to
    /// `default` when it is unset.
    fn enforce_flag_from_env(default: bool) -> bool {
        std::env::var("AUTHZ_ENFORCE")
            .map(|v| v != "false" && v != "0")
            .unwrap_or(default)
    }

    /// Build the authorization state from the environment.
    ///
    /// Enforcement falls back to [`crate::auth::authorization_enforce_default`]
    /// (issue #935): log-only is the default only for a *clean* dev-auth boot
    /// (`DEV_AUTH_SUB` set, `OIDC_ISS` absent, no other OIDC variable set), so
    /// local development works without seeded membership; `AUTHZ_ENFORCE=true`
    /// forces enforcement there, and `AUTHZ_ENFORCE=false` / `0` is the explicit
    /// log-only opt-out in every mode.
    ///
    /// Every other configuration enforces by default. With OIDC configured, a
    /// leftover `DEV_AUTH_SUB` is ignored here exactly as the auth layer ignores
    /// it, so tokens are verified *and* policy denials return `403`. A *partial*
    /// OIDC configuration (e.g. `OIDC_AUDIENCE` without `OIDC_ISS`) keeps dev
    /// authentication active but still enforces — a half-configured OIDC
    /// migration must never silently narrow authorization.
    pub fn from_env_or_dev(policy: Arc<dyn AuthorizationPolicy>) -> Self {
        let enforce = Self::enforce_flag_from_env(crate::auth::authorization_enforce_default());
        AuthorizationState::new(policy, enforce)
    }
}

/// How strongly a given route is gated.
#[derive(Debug, PartialEq)]
pub enum Requirement {
    /// Authentication only (no active-block membership required).
    Authenticated,
    /// Requires the caller to be an active member of the active block.
    BlockMember,
    /// No authentication at all — a probe/health surface (issue #637).
    /// Deliberately narrow: only the health endpoint is public, so a container
    /// probe needs no OIDC token.
    Public,
}

/// Resolve the authorization requirement for a request path (Section 5.3/5.4).
///
/// Season endpoints and block *creation*/*listing* need only authentication;
/// every other (block-scoped) read or write requires active membership in the
/// active block conveyed by `X-Active-Block` (Decision D2). The active block is
/// not derived from the data being mutated (action-scoped, not data-scoped).
pub fn requirement_for(path: &str) -> Requirement {
    // ADR-021 D1: routes are mounted under `/v1`. Strip the path version so
    // the requirement classification is version-independent (a future `/v2`
    // inherits the same policy until a route is deliberately reclassified).
    let path = path.strip_prefix("/v1").unwrap_or(path);
    // Public health surface (issue #637): the probe must work without a token.
    // Classified here (not only in the middleware) so the route-coverage test
    // records it as a deliberate `Public` requirement rather than an accident.
    if path == "/health" {
        return Requirement::Public;
    }

    // Meta surface (issue #656): compile-time crate versions for the client's
    // About screen. `Authenticated`, not `Public` (decided in the change
    // proposal): the signed-in app pays nothing for the token check, while
    // anonymous probes get no backend version fingerprint. No tenant data,
    // no privileged action — so no block membership and no handler-internal
    // auth gate.
    if path.starts_with("/meta") {
        return Requirement::Authenticated;
    }
    // Self surface (issue #816): `GET /me/capabilities` reports the caller's own
    // deployment-scoped predicates (`has_active_credential_role`,
    // `has_active_ops_role`). `Authenticated` only — a deployment-scoped
    // capability says nothing about the caller's `X-Active-Block`, and the
    // route carries no tenant data. The handler resolves both predicates
    // internally through the injected policy (`// AUTHZ-GATE:`) and REPORTS
    // them: it deliberately answers 200 with booleans instead of 403, because
    // the whole point is to let a client distinguish "denied" from "unknown"
    // before it touches a gated surface. The arm is an EQUALITY match, not a
    // `/me` prefix — a future `/me/*` route must be classified explicitly
    // rather than inherit this exception (same discipline as `/audit` and
    // `/series/{id}/membership`).
    if path == "/me/capabilities" {
        return Requirement::Authenticated;
    }
    // Test-support fixture surface (issue #748): the stored AI-import preview
    // fixture is deliberately NOT block-scoped — the job it seeds names no
    // block, so no `X-Active-Block` scope can be derived from it, and a Gherkin
    // arrange step on the host has no active block to convey. Classified here
    // so the default `BlockMember` policy does not demand one. Compile-time
    // inert in production builds: the route itself does not exist there.
    #[cfg(feature = "test-support")]
    if path.starts_with("/__fixtures") {
        return Requirement::Authenticated;
    }
    // `/series/{id}/membership` is the series-level counterpart of
    // `/seasons/{id}/membership` (issue #535): the membership self-check is
    // tenant-level data the middleware's `X-Active-Block` scope says nothing
    // about, so it needs only an authenticated caller (the handler carries
    // no privileged action). The exception is deliberately NARROW (exactly
    // `{id}/membership`, non-empty id, no deeper segments) so any future
    // `/series/*` route falls back to the default `BlockMember` policy and
    // must be classified explicitly — defense-in-depth against a silently
    // widened allowlist.
    let is_series_membership = path
        .strip_prefix("/series/")
        .and_then(|rest| rest.strip_suffix("/membership"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
    // The per-character appearances read model (issue #621) is a season-scoped
    // read of the character's role extract: like the report/photo families it
    // is authenticated-only at the middleware and the handler carries an
    // `// AUTHZ-GATE:` over `has_active_costume_role_in_season`. The exception
    // is deliberately NARROW (exactly `{id}/appearances`, non-empty id, no
    // deeper segments) so every other `/characters/*` route keeps the default
    // `BlockMember` policy.
    let is_character_appearances = path
        .strip_prefix("/characters/")
        .and_then(|rest| rest.strip_suffix("/appearances"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
    if path.starts_with("/seasons")
        || is_series_membership
        || is_character_appearances
        || path.starts_with("/settings")
    {
        return Requirement::Authenticated;
    }
    // `/blocks` covers both `POST` (create + owner bootstrap) and `GET`
    // (list by season) — neither needs an existing active-block membership.
    if path == "/blocks" {
        return Requirement::Authenticated;
    }
    // Photo endpoints — piece photos (`/pieces/{id}/photos…`), outfit photos
    // (`/outfits/{id}/photos…`) and the continuity photos of a scene shoot
    // (`…/scene-shoots/{id}/continuity-photos…`).
    // All three families use season-/series-scoped authorization
    // (`authorize_piece_in_project` / `authorize_outfit_scoped` for the piece and
    // outfit photos, the shooting_day → episode → block → season chain for
    // continuity) checked *inside* the handler (see AGENTS.md §3,
    // `// AUTHZ-GATE:`), not by this middleware.
    // `/continuity-photos` is matched explicitly: a bare `contains("/photos")`
    // misses the hyphenated segment.
    if path.contains("/photos") || path.contains("/continuity-photos") {
        return Requirement::Authenticated;
    }

    // AI import endpoints are gated by `Authenticated`; each handler performs
    // handler-internal authorization (costume-dept membership / credential
    // role) and carries an `// AUTHZ-GATE:` comment (mirrors photo handlers).
    if path.starts_with("/ai-import") {
        return Requirement::Authenticated;
    }
    // PDF report endpoints use handler-internal season-scoped auth gates
    // (// AUTHZ-GATE:), just like photo endpoints.
    if path.ends_with(".pdf") && path.contains("/report/") {
        return Requirement::Authenticated;
    }
    // JSON report endpoints (the non-PDF twins of the PDF reports: dispo,
    // shoot-day, soll-ist) carry the same handler-internal season-scoped auth
    // gate, so they are authenticated-only as well (issue #333). They are
    // matched explicitly — not by widening the `.pdf` conjunction above into a
    // `contains("/report/")` disjunction — so the `&&`-vs-`||` mutation test
    // in `crates/api/tests/auth_authorization.rs` stays meaningful and no
    // unrelated `/report/*` route silently drops its block-membership check.
    if path.starts_with("/shooting-days/")
        && path.contains("/report/")
        && (path.ends_with("/dispo") || path.ends_with("/shoot-day") || path.ends_with("/soll-ist"))
    {
        return Requirement::Authenticated;
    }

    // Aggregated report routes (issue #571): gated internally by the
    // handler-internal AUTHZ-GATE over the season membership policy — the
    // same pattern as the day-scoped JSON reports. The season JSON route is
    // covered by the `/seasons` prefix above.
    if path.contains("/report/soll-ist")
        && (path.starts_with("/episodes/") || path.starts_with("/seasons/"))
    {
        return Requirement::Authenticated;
    }

    // Manual "archive now" uses handler-internal AUTHZ-GATE (designer/supervisor).
    if path.ends_with("/report/archive") {
        return Requirement::Authenticated;
    }
    // The series-scoped audit journal (`GET /audit`) is **not** block-scoped:
    // it is filtered by the `project_id` **query parameter**, so the caller's
    // active block (`X-Active-Block`) says nothing about the series whose
    // journal is requested. The handler therefore performs the membership
    // check itself (`MembershipRepository::has_active_membership_in_project`,
    // `// AUTHZ-GATE:`) and returns `403` on denial (issue #342). Classified
    // `Authenticated` like the other handler-gated route families above.
    if path == "/audit" {
        return Requirement::Authenticated;
    }

    // Issue #443 (test-support builds only): the fault-injection control
    // route is authentication-gated, not block-scoped — arming a fault is a
    // test orchestration action, the route only exists in test-support
    // builds, and classification here costs production nothing (no such
    // route is mounted in release binaries).
    if path.starts_with("/__faults") {
        return Requirement::Authenticated;
    }

    // Ops endpoints (issue #409) expose deployment-wide infrastructure state,
    // not block-scoped production data. The handler performs the ops gate
    // itself (`AuthorizationPolicy::authorize_ops` — active `ops_admin`
    // membership in any block or the `OPS_ADMIN_SUBS` bootstrap allowlist,
    // `// AUTHZ-GATE:`) and returns `403` on denial. Classified
    // `Authenticated` like the other handler-gated route families above.
    if path.starts_with("/ops") {
        return Requirement::Authenticated;
    }

    // Everything else (scenes, characters, pieces, outfits, episodes, and
    // block detail / time-span updates) is block-scoped.
    // Self-service invitation acceptance: the invitee is *not yet* an active
    // member (they are pending until they accept), so this endpoint cannot
    // require active-block membership. The domain command enforces that the
    // caller actually holds a pending invitation for this block.
    if path.ends_with("/members/accept") {
        return Requirement::Authenticated;
    }

    Requirement::BlockMember
}

/// Axum middleware implementing the `AuthorizationLayer` (Section 5).
///
/// Runs *after* [`crate::auth::auth_middleware`]. For block-scoped requests it
/// parses `X-Active-Block` (rejecting a missing/malformed header with `400`),
/// resolves the caller from extensions, and asks the policy. A panicking
/// policy MUST yield `403`, never `500`: the async policy call is isolated via
/// [`tokio::task::spawn`]; a panic surfaces as a [`tokio::task::JoinError`]
/// on `.await`, which `.unwrap_or(PolicyDecision::Deny)` maps to `Deny` → `403`.
pub async fn authorize_middleware(
    state: axum::extract::State<Arc<AuthorizationState>>,
    req: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    // Documentation endpoints are public.
    if path.starts_with("/swagger-ui")
        || path.starts_with("/api-docs")
        || path == "/v1/health"
        || path == "/health"
    {
        return next.run(req).await;
    }

    if matches!(
        requirement_for(&path),
        Requirement::Authenticated | Requirement::Public
    ) {
        return next.run(req).await;
    }

    // Block-scoped: need a valid active block and an authenticated caller.
    // Parse `X-Active-Block` from the request parts (missing/malformed -> 400).
    let (mut parts, body) = req.into_parts();
    let active_block = match ActiveBlock::from_request_parts(&mut parts, &()).await {
        Ok(ab) => ab,
        Err(rej) => return rej.into_response(),
    };
    let current_user = parts.extensions.get::<CurrentUser>().cloned();
    let req = axum::http::Request::from_parts(parts, body);
    let current_user = match current_user {
        // Defensive: the auth layer should have populated this already.
        Some(u) => u,
        None => return AuthError::Unauthorized.into_response(),
    };

    let ctx = AuthContext {
        actor: current_user.sub,
        block_id: active_block.0,
        action: if req.method() == Method::GET {
            Action::Read
        } else {
            Action::Write
        },
    };

    // Panic-resistant evaluation (AC5): a panicking policy yields Deny → 403.
    let decision = tokio::task::spawn({
        let policy = Arc::clone(&state.policy);
        let ctx = ctx.clone();
        async move { policy.authorize(&ctx).await }
    })
    .await
    .unwrap_or(PolicyDecision::Deny);

    let allowed = if state.enforce {
        matches!(decision, PolicyDecision::Allow)
    } else {
        if matches!(decision, PolicyDecision::Deny) {
            tracing::warn!(
                "AUTHZ(log-only): denied {} {} for {}",
                req.method(),
                path,
                ctx.actor
            );
        }
        true
    };

    if !allowed {
        // ADR-031: the authorization layer produces a problem document like
        // every other error source (single builder at the HTTP boundary).
        // `detail` is localized by the Fluent bundle (ADR-031 D5); no English
        // override here — the client branches on the `domain.forbidden` code.
        return crate::problems::problem(breakdown_core::error_registry::DOMAIN_FORBIDDEN)
            .build()
            .into_response();
    }

    next.run(req).await
}

#[cfg(test)]
mod authorization_test;
