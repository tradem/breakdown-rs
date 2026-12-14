// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: kimi-k3 (neuralwatt)
// Co-authored-by: space-bunny-free (opencode-go)
// Co-authored-by: longcat-2.0 (opencode-go)
// Co-authored-by: deepseek-v4-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! RFC 9457 problem-detail error surface (ADR-031).
//!
//! One shared implementation of the `application/problem+json` envelope for
//! *every* error source: domain errors, auth middleware rejections, extractor
//! rejections, unknown routes, payload limits, and the panic fallback. The
//! envelope shape, content type, and trace capture live here — exactly one
//! implementation (ADR-031 D1).
//!
//! Codes are registered in `breakdown_core::error_registry` (dependency-free
//! data in `core`); this module only renders them. Tranche 3 adds server-side
//! `detail` localization (Fluent) behind the same builder.

use axum::body::Bytes as AxumBytes;
use axum::http::{StatusCode, header, request::Parts};
use axum::response::{IntoResponse, Response};
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::{
    AI_CONFIG_EXTRACTION_MODEL_OUT_OF_BAND, AI_CONFIG_FORBIDDEN, AI_CONFIG_PROVIDER_MISMATCH,
    AI_CONFIG_VAULT_KEY_FORBIDDEN, AI_CONFIG_VERSION_MISMATCH, AI_IMPORT_APPLY_BLOCKED,
    AI_IMPORT_APPLY_IN_FLIGHT, AI_IMPORT_APPLY_MISSING_EPISODE_GROUP,
    AI_IMPORT_APPLY_MISSING_MAPPING, AI_IMPORT_DISABLED, AI_IMPORT_FORBIDDEN,
    AI_IMPORT_JOB_NOT_DELETABLE, AI_IMPORT_NOT_FOUND, AI_IMPORT_SCOPE_MISMATCH,
    AI_IMPORT_TARGET_IMMUTABLE, AI_IMPORT_TARGET_MISSING, AI_IMPORT_UNSUPPORTED_MEDIA_TYPE,
    DOMAIN_CONFLICT, DOMAIN_FORBIDDEN, DOMAIN_NOT_FOUND, DOMAIN_SERVICE_UNAVAILABLE,
    DOMAIN_VALIDATION, EPISODE_NUMBER_ALREADY_EXISTS, HTTP_BAD_JSON_BODY, HTTP_BAD_PATH_PARAM,
    HTTP_BAD_QUERY_PARAM, HTTP_BAD_REQUEST, HTTP_INTERNAL_ERROR, HTTP_PAYLOAD_TOO_LARGE,
    HTTP_REQUEST_TIMEOUT, HTTP_ROUTE_NOT_FOUND, HTTP_UNSUPPORTED_MEDIA_TYPE, ProblemCode,
    REPORT_RENDERER_UNAVAILABLE, SETTINGS_BINDING_FORBIDDEN, SETTINGS_FORBIDDEN,
};

use serde::Serialize;

pub mod locale;

/// Media type of every problem response (RFC 9457 §3).
pub const PROBLEM_CONTENT_TYPE: &str = "application/problem+json";

/// An RFC 9457 problem document (ADR-031 D1).
///
/// Every error response (status ≥ 400) produced by the API is an instance of
/// this document: `type` (derived from `code`), constant English `title`,
/// `status`, stable `code`, localized `detail` (English until Tranche 3), and
/// the `trace_id` extension for otel correlation.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[schema(
    example = json!({
        "type": "https://docs.breakdown.example/problems/scene.already-scheduled",
        "title": "Version conflict",
        "status": 409,
        "code": "concurrency.version-mismatch",
        "detail": "Version conflict",
        "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
        "extensions": { "expected_version": 2, "current_version": 3 }
    })
)]
pub struct ProblemDetails {
    /// Dereferencable documentation anchor, derived from the `code`.
    #[serde(rename = "type")]
    #[schema(example = "https://docs.breakdown.example/problems/scene.already-scheduled")]
    pub type_: String,
    /// Constant English title (never localized; cacheable, spec-stable).
    pub title: String,
    /// Canonical HTTP status of this problem.
    #[schema(example = 409)]
    pub status: u16,
    /// Stable machine identity `{context}.{reason}` (the client contract).
    #[schema(example = "concurrency.version-mismatch")]
    pub code: String,
    /// Human-readable explanation; localized server-side (Tranche 3).
    #[schema(example = "Version conflict")]
    pub detail: String,
    /// W3C trace id of the request's otel span (support correlation).
    #[schema(example = "4bf92f3577b34da6a3ce929d0e0e4736")]
    pub trace_id: String,
    /// Declared S0/S1 extension fields, if any (ADR-031 D4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<serde_json::Map<String, serde_json::Value>>,
}

impl IntoResponse for ProblemDetails {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = match serde_json::to_vec(&self) {
            Ok(body) => body,
            Err(error) => {
                // Unreachable in practice (plain strings + a JSON map); keep
                // the no-panic invariant with a static last resort.
                tracing::error!(%error, "failed to serialize problem document");
                return (status, [(header::CONTENT_TYPE, PROBLEM_CONTENT_TYPE)], "{}")
                    .into_response();
            }
        };
        (status, [(header::CONTENT_TYPE, PROBLEM_CONTENT_TYPE)], body).into_response()
    }
}

/// Builder for problem documents (ADR-031 D1: one builder for all sources).
///
/// Takes a registry entry directly, so an unregistered code cannot be emitted
/// (the registry is the only way to construct one).
#[derive(Debug)]
pub struct ProblemBuilder {
    code: ProblemCode,
    detail: Option<String>,
    extensions: Vec<(String, serde_json::Value)>,
}

impl ProblemBuilder {
    /// Start building a problem for a registered code.
    pub fn new(code: ProblemCode) -> Self {
        Self {
            code,
            detail: None,
            extensions: Vec::new(),
        }
    }

    /// Override the default `detail` (the constant English title).
    ///
    /// Tranche 3 replaces this with Fluent rendering; callers pass static
    /// localized-safe text only.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Add a declared extension field (ADR-031 D4).
    ///
    /// Fields not declared in the code's registry whitelist are dropped with
    /// a loud error log — never emitted silently. Tranche 2 turns the
    /// whitelist into typed extension builders so undeclared fields fail
    /// compilation.
    pub fn extension(mut self, name: impl Into<String>, value: impl Serialize) -> Self {
        let name = name.into();
        if !self.code.extensions.contains(&name.as_str()) {
            tracing::error!(
                code = %self.code.code,
                field = %name,
                "problem extension field not declared for this code; dropped"
            );
            return self;
        }
        match serde_json::to_value(value) {
            Ok(value) => self.extensions.push((name, value)),
            Err(error) => tracing::error!(
                %error,
                field = %name,
                "extension value is not serializable; dropped"
            ),
        }
        self
    }

    /// Assemble the final problem document.
    pub fn build(self) -> ProblemDetails {
        let extensions = if self.extensions.is_empty() {
            None
        } else {
            let mut map = serde_json::Map::new();
            for (name, value) in self.extensions {
                map.insert(name, value);
            }
            Some(map)
        };
        // An explicit caller override wins over the localized bundle message
        // (used for messages with no Fluent equivalent, e.g. report-limit
        // violations). Otherwise `detail` is rendered from the negotiated
        // locale's bundle with the declared S0/S1 extension values as
        // arguments (ADR-031 D5), degrading to the constant English title
        // when the locale has no message for the code.
        let has_override = self.detail.is_some();
        let mut document = ProblemDetails {
            type_: self.code.type_uri(),
            title: self.code.title.to_owned(),
            status: self.code.status,
            code: self.code.code.to_owned(),
            detail: self.detail.unwrap_or_else(|| self.code.title.to_owned()),
            trace_id: current_trace_id(),
            extensions,
        };
        if !has_override {
            let locale = locale::current_locale();
            if let Some(localized) =
                locale::localize(&locale, self.code.code, &locale::fluent_args(&document))
            {
                document.detail = localized;
            }
        }
        document
    }
}

/// Convenience constructor for [`ProblemBuilder`].
pub fn problem(code: ProblemCode) -> ProblemBuilder {
    ProblemBuilder::new(code)
}

/// The W3C trace id of the current otel span, or a fresh random id when no
/// otel layer is installed (local dev / tests).
///
/// The http-error-surface contract requires a non-empty hex `trace_id` on
/// every problem; when tracing is not bridged to otel there is no server
/// trace id to mirror, so we emit a fresh id and keep the contract stable.
pub fn current_trace_id() -> String {
    use opentelemetry::trace::TraceContextExt as _;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    let context = tracing::Span::current().context();
    let span = context.span();
    let span_context = span.span_context();
    if span_context.is_valid() {
        span_context.trace_id().to_string()
    } else {
        uuid::Uuid::now_v7().to_string().replace('-', "")
    }
}

/// Map a `DomainError` to its problem document (ADR-031 D6).
///
/// The orphan rule forbids a direct `IntoResponse for DomainError` impl in
/// this crate (`DomainError` lives in `core`), so the mapping lives behind
/// [`ApiError::Domain`] — the single `IntoResponse` at the HTTP boundary.
///
/// Every variant carries its registry entry (Tranche 2); extension fields
/// are built only from declared S0/S1 data (the builder drops anything not
/// whitelisted, ADR-031 D4). `detail` is the constant English title until
/// Tranche 3 localizes it.
fn domain_error_problem(err: DomainError) -> ProblemDetails {
    // The registry entry is the single source of a `DomainError`'s identity
    // (ADR-031 D2): `DomainError::code()` and this builder can never drift.
    let code = *err.code();
    match err {
        // `Internal` has a fixed code (`http.internal-error`) and a log-only
        // reason — the failure cause must be logged here so the server keeps
        // the diagnostic even though the wire document is static.
        DomainError::Internal { reason } => {
            tracing::error!(error = %reason, "internal server fault");
            problem(code).build()
        }
        DomainError::VersionConflict { expected, current } => problem(code)
            .extension("expected_version", expected)
            .extension("current_version", current)
            .build(),
        DomainError::AlreadyScheduled { shooting_day_id } => problem(code)
            .extension("offending_shooting_day_id", shooting_day_id)
            .build(),
        DomainError::NotScheduled { shooting_day_id } => problem(code)
            .extension("shooting_day_id", shooting_day_id)
            .build(),
        DomainError::AlreadyLinked { photo_id } => {
            problem(code).extension("photo_id", photo_id).build()
        }
        DomainError::ShootingDayWrapped { shooting_day_id } => problem(code)
            .extension("shooting_day_id", shooting_day_id)
            .build(),
        DomainError::ShootingDayTargetWrapped { shooting_day_id } => problem(code)
            .extension("shooting_day_id", shooting_day_id)
            .build(),
        DomainError::CategorySeasonMismatch { category_id } => {
            problem(code).extension("category_id", category_id).build()
        }
        // Every remaining variant renders from the registry entry alone.
        _ => problem(code).build(),
    }
}

// ---------------------------------------------------------------------------
// ApiError — the handler error type.
// ---------------------------------------------------------------------------

/// Error type returned by API handlers (ADR-031).
///
/// Handlers return `Result<_, ApiError>` and propagate domain failures with
/// `?` (via [`From<DomainError>`]); the status/code/detail mapping is
/// centralized here through the registry — no per-handler status mapping.
#[derive(Debug)]
pub enum ApiError {
    /// Domain failure, mapped through the registry.
    Domain(DomainError),
    /// Handler-internal authorization gate denial → 403 `domain.forbidden`
    /// (generic; scoped forbidden codes below for the AI-config/
    /// AI-import/settings-credential gates, issue #470).
    Forbidden(&'static str),
    /// Handler-internal credential-role gate denial on an AI-config
    /// management/discovery handler → 403 `ai-config.forbidden` (ADR-031
    /// Tranche 2 scoped code, issue #470).
    AiConfigForbidden(&'static str),
    /// Handler-internal season-role/ownership gate denial on an AI import
    /// job (upload/status/preview/apply) → 403 `ai-import.forbidden`
    /// (ADR-031 Tranche 2 scoped code, issue #470).
    AiImportForbidden(&'static str),
    /// Handler-internal credential-role gate denial on a settings
    /// credential handler → 403 `settings.forbidden` (ADR-031 Tranche 2
    /// scoped code, issue #470).
    SettingsForbidden(&'static str),
    /// Ownership denial on a settings credential binding the caller does not
    /// own → 403 `settings.binding-forbidden` (ADR-031 Tranche 2 scoped
    /// code, issue #555). Distinct from the credential-role denial above so
    /// the client can render "this credential is not yours".
    SettingsBindingForbidden(&'static str),
    /// Malformed request (path/body mismatch, bad headers) → 400 `http.bad-request`.
    BadRequest(&'static str),
    /// Malformed JSON body → 400 `http.bad-json-body`.
    BadJsonBody(&'static str),
    /// Domain validation failure → 422 `domain.validation` (RFC 9110 §15.5.21).
    Validation(&'static str),
    /// Invalid path parameter → 400 `http.bad-path-param`.
    BadPathParam(&'static str),
    /// Invalid/absent required query parameter → 400 `http.bad-query-param`.
    BadQueryParam(&'static str),
    /// 404 `domain.not-found` (incl. deliberately hidden per the oracle policy).
    NotFound(&'static str),
    /// 404 `ai-import.disabled` — a feature surface is disabled on this
    /// instance by configuration (issue #422). Distinct from `NotFound` so
    /// the client can render a dedicated "not enabled here" state instead
    /// of a futile retry affordance.
    FeatureDisabled(&'static str),
    /// 409 `domain.conflict`.
    Conflict(&'static str),
    /// 503 `domain.service-unavailable`.
    ServiceUnavailable(&'static str),
    /// 415 `http.unsupported-media-type`.
    UnsupportedMediaType(&'static str),
    /// 413 `http.payload-too-large`.
    PayloadTooLarge(&'static str),
    /// 415 `ai-import.unsupported-media-type` — the AI import upload content
    /// type is unsupported (script uploads require `application/pdf`; schedule
    /// uploads `text/csv`, `application/pdf` or `text/plain`). Scoped per
    /// aggregate (ADR-031 Tranche 2, issue #481).
    AiImportUnsupportedMediaType(&'static str),
    /// 404 `ai-import.not-found` — the AI import job does not exist (or is
    /// deliberately hidden per the existence-oracle policy). Scoped per
    /// aggregate (issue #481).
    AiImportNotFound(&'static str),
    /// 409 `ai-import.job-not-deletable` — a delete was requested for an AI
    /// import job that is not in a terminal state (issue #671). Non-terminal
    /// rows are leased, queued or backed off; deleting one would corrupt the
    /// claim/permit machinery.
    AiImportJobNotDeletable(&'static str),
    /// 409 `ai-import.scope-mismatch` — the upload declared an intended season
    /// (`X-Declared-Season`) that does not own the block in `X-Active-Block`
    /// (issue #771). The header stays the authoritative write target; a
    /// contradictory request is refused at the API edge instead of writing
    /// the import into another season's block.
    AiImportScopeMismatch(&'static str),
    /// 409 `ai-import.target-missing` — an apply reached a **block-less** job
    /// whose target block was never attached (issue #829). The S1 `season_id`
    /// extension names the job's target season so the client can route the user
    /// to the target card for the right season.
    AiImportTargetMissing(Option<breakdown_core::shared::SeasonId>),
    /// 409 `ai-import.target-immutable` — the set-once attach found a DIFFERENT
    /// block already attached (issue #829). The S1 `existing_block_id`
    /// extension names the block that won, so a racing client re-renders it
    /// instead of guessing.
    AiImportTargetAlreadySet(breakdown_core::shared::BlockId),
    /// 409 `ai-import.target-immutable` — the set-once attach found that an
    /// apply already recorded rows, so the target is frozen (issue #829). The
    /// S1 `applied: true` extension says why.
    AiImportTargetAlreadyApplied,
    /// 409 `ai-config.version-mismatch` — optimistic-lock version conflict on
    /// an AI-config edit/revoke. Scoped per aggregate (issue #481); carries
    /// the same S0 `expected_version`/`current_version` extensions as the
    /// generic concurrency code.
    AiConfigVersionMismatch(
        breakdown_core::shared::AggregateVersion,
        breakdown_core::shared::AggregateVersion,
    ),
    /// 422 `ai-config.extraction-model-out-of-band` — the requested extraction
    /// (assistant) model is measured OUTSIDE the extraction band (issue #1089,
    /// lever 5). Carries the S1 `model` extension so the client can name the
    /// model it must replace instead of re-deriving it from its own form state.
    AiConfigExtractionModelOutOfBand(String),
    /// 409 `ai-config.provider-mismatch` — the submitted vault key is not
    /// bound to the requested provider (API-edge pre-check on a provider
    /// replacement / credential rotation, issue #528). The same stable code
    /// the aggregate emits when a provider change reuses the current key, so
    /// the client branches on one code for "these two do not belong together".
    AiConfigProviderMismatch(&'static str),
    /// 403 `ai-config.vault-key-forbidden` — the submitted vault key names a
    /// real credential binding that is not owned by the authenticated caller
    /// (API-edge ownership pre-check, issue #552). Unknown and foreign keys
    /// collapse into this code; legacy unknown-owner bindings fail closed
    /// into it as well.
    AiConfigVaultKeyForbidden(&'static str),
    /// 409 `ai-import.apply-blocked` — the script-apply gate refused because
    /// the preview still carries blocking uncertainties the reviewer did not
    /// acknowledge (issue #663). The remaining blockers travel as the S1
    /// `blocking_uncertainties` extension so the apply screen can render
    /// them inline with acknowledge actions.
    AiImportApplyBlocked(Vec<breakdown_core::ai::Uncertainty>),
    /// 409 `ai-import.apply-missing-mapping` — the apply request carries no
    /// mapping decision for a draft row the preview contains (client bug,
    /// issue #663); the S1 `draft_ref` extension names the offending row.
    AiImportApplyMissingMapping(String),
    /// 409 `ai-import.apply-missing-episode-group` — the apply request maps
    /// an episode group the preview does not carry (client bug, issue
    /// #581/#663); the S1 `episode_ref` extension names it.
    AiImportApplyMissingEpisodeGroup(String),
    /// 409 `ai-import.apply-in-flight` — a live apply run already owns the
    /// job's progress slot, with the two facts the client needs to tell a
    /// live run from a dead one (issues #805/#863): the owning run's silence
    /// (`apply_run_age_seconds`, omitted only when the slot reports no
    /// timestamp to age at all) and the server's own staleness window
    /// (`stale_after_seconds` = `ApplyProgress::STALE_AFTER`).
    ///
    /// The age is measured here, server-side, so a client clock that is
    /// minutes off cannot misclassify a live run as abandoned.
    AiImportApplyInFlight {
        /// Seconds since the owning run was last heard from; `None` only when
        /// the slot reports no ageable stamp at all (neither a payload nor a
        /// claim instant — never zero).
        age_seconds: Option<u64>,
        /// The window after which the server's claim lets the next apply
        /// steal the slot (`ApplyProgress::STALE_AFTER`).
        stale_after_seconds: u64,
    },
    /// 409/422 — the apply **request itself** is invalid in a way the reviewer
    /// can fix without the server guessing (issue #1047): a duplicate or
    /// unknown review decision, a decision list longer than the preview, a
    /// contradictory accept-as-is outcome, two groups creating one episode
    /// number, or an acknowledgement with nothing to acknowledge.
    ///
    /// One variant for the whole class, because the twelve branches differ only
    /// in *which registered code* they emit and *which declared extension
    /// fields* carry the context — rendering is one fold over both. The code
    /// must come from the registry (`ai-import.apply-*`, each entry declaring
    /// its S0 extension whitelist in `breakdown_core::error_registry`), so an
    /// unregistered code cannot be emitted and the builder drops an undeclared
    /// extension field loudly instead of putting it on the wire (ADR-031 D4).
    ///
    /// Before #1047 every one of those branches answered the same content-free
    /// `422 domain.validation`, which the apply card could only render as "the
    /// apply failed (domain.validation)" — no scene/group/field context, no
    /// recovery action.
    AiImportApplyInvalidRequest {
        /// The registered refusal this request violates.
        code: ProblemCode,
        /// Declared S0 extension fields (ADR-031 D4): every value was supplied
        /// by the client in this very request body (a draft/episode/day group
        /// ref, a create number, an acknowledgement pair, a count). No
        /// aggregate id, no identity — S2 stays structurally absent.
        extensions: Vec<(&'static str, serde_json::Value)>,
    },
    /// 409 `episode.number-already-exists` — the create-number pre-check
    /// (#404 doctrine) found the number taken. The S1 `existing_episode_id`
    /// extension carries the existing episode's id and `number` the
    /// requested create number, so the client can flip the affected group to
    /// assign-existing in one tap (issue #665) without a second round-trip.
    /// Issue #705 adds `existing_block_id` (the conflicting episode's home
    /// block): when it differs from the job's block, assign-existing would
    /// trip the cross-block IDOR guard — the client offers a scope-switch
    /// recovery to the episode's home instead.
    EpisodeNumberAlreadyExists(
        breakdown_core::shared::EpisodeId,
        i32,
        breakdown_core::shared::BlockId,
    ),
    /// 500 `http.internal-error` — `detail` is always static text; the real
    /// error must be logged by the caller (internal text never leaves the
    /// server, ADR-031 decision 6).
    Internal,
    /// Report renderer failure, mapped via the registry (typed codes in
    /// Tranche 2).
    ReportRender(breakdown_core::reporting::ReportRenderError),
}

impl From<DomainError> for ApiError {
    fn from(err: DomainError) -> Self {
        ApiError::Domain(err)
    }
}

impl ApiError {
    /// Render this error as a problem document — the single envelope path
    /// used by [`IntoResponse`] (ADR-031 D1). Exposed so tests and
    /// middleware can assert on the document without response parsing.
    pub fn into_problem(self) -> ProblemDetails {
        match self {
            ApiError::Domain(err) => domain_error_problem(err),
            // `detail` is rendered by the Fluent bundle (ADR-031 D5); the
            // static English reason carried by these variants is diagnostic
            // context only and never reaches the wire.
            ApiError::Forbidden(msg) => {
                tracing::debug!(reason = msg, "rendering forbidden problem");
                problem(DOMAIN_FORBIDDEN).build()
            }
            ApiError::AiConfigForbidden(msg) => {
                tracing::debug!(reason = msg, "rendering ai-config forbidden problem");
                problem(AI_CONFIG_FORBIDDEN).build()
            }
            ApiError::AiImportForbidden(msg) => {
                tracing::debug!(reason = msg, "rendering ai-import forbidden problem");
                problem(AI_IMPORT_FORBIDDEN).build()
            }
            ApiError::SettingsForbidden(msg) => {
                tracing::debug!(reason = msg, "rendering settings forbidden problem");
                problem(SETTINGS_FORBIDDEN).build()
            }
            ApiError::SettingsBindingForbidden(msg) => {
                tracing::debug!(reason = msg, "rendering settings binding forbidden problem");
                problem(SETTINGS_BINDING_FORBIDDEN).build()
            }
            ApiError::BadRequest(msg) => {
                tracing::debug!(reason = msg, "rendering bad-request problem");
                problem(HTTP_BAD_REQUEST).build()
            }
            ApiError::BadJsonBody(msg) => {
                tracing::debug!(reason = msg, "rendering bad-json-body problem");
                problem(HTTP_BAD_JSON_BODY).build()
            }
            ApiError::Validation(msg) => {
                tracing::debug!(reason = msg, "rendering validation problem");
                problem(DOMAIN_VALIDATION).build()
            }
            ApiError::BadPathParam(msg) => {
                tracing::debug!(reason = msg, "rendering bad-path-param problem");
                problem(HTTP_BAD_PATH_PARAM).build()
            }
            ApiError::BadQueryParam(msg) => {
                tracing::debug!(reason = msg, "rendering bad-query-param problem");
                problem(HTTP_BAD_QUERY_PARAM).build()
            }
            ApiError::NotFound(msg) => {
                tracing::debug!(reason = msg, "rendering not-found problem");
                problem(DOMAIN_NOT_FOUND).build()
            }
            ApiError::FeatureDisabled(msg) => {
                tracing::debug!(reason = msg, "rendering feature-disabled problem");
                problem(AI_IMPORT_DISABLED).build()
            }
            ApiError::Conflict(msg) => {
                tracing::debug!(reason = msg, "rendering conflict problem");
                problem(DOMAIN_CONFLICT).build()
            }
            ApiError::ServiceUnavailable(msg) => {
                tracing::debug!(reason = msg, "rendering service-unavailable problem");
                problem(DOMAIN_SERVICE_UNAVAILABLE).build()
            }
            ApiError::UnsupportedMediaType(msg) => {
                tracing::debug!(reason = msg, "rendering unsupported-media-type problem");
                problem(HTTP_UNSUPPORTED_MEDIA_TYPE).build()
            }
            ApiError::PayloadTooLarge(msg) => {
                tracing::debug!(reason = msg, "rendering payload-too-large problem");
                problem(HTTP_PAYLOAD_TOO_LARGE).build()
            }
            ApiError::AiImportUnsupportedMediaType(msg) => {
                tracing::debug!(
                    reason = msg,
                    "rendering ai-import unsupported-media-type problem"
                );
                problem(AI_IMPORT_UNSUPPORTED_MEDIA_TYPE).build()
            }
            ApiError::AiImportNotFound(msg) => {
                tracing::debug!(reason = msg, "rendering ai-import not-found problem");
                problem(AI_IMPORT_NOT_FOUND).build()
            }
            ApiError::AiImportJobNotDeletable(msg) => {
                tracing::debug!(
                    reason = msg,
                    "rendering ai-import job-not-deletable problem"
                );
                problem(AI_IMPORT_JOB_NOT_DELETABLE).build()
            }
            ApiError::AiImportScopeMismatch(msg) => {
                tracing::debug!(reason = msg, "rendering ai-import scope-mismatch problem");
                problem(AI_IMPORT_SCOPE_MISMATCH).build()
            }
            ApiError::AiImportTargetMissing(season_id) => {
                tracing::debug!(
                    season_id = ?season_id,
                    "rendering ai-import target-missing problem"
                );
                let builder = problem(AI_IMPORT_TARGET_MISSING);
                match season_id {
                    Some(season_id) => builder.extension("season_id", season_id).build(),
                    // A pre-#829 row could in principle be block-less AND carry
                    // no target (no path produces one, but the columns allow
                    // it): the refusal still holds, only the routing hint is
                    // absent.
                    None => builder.build(),
                }
            }
            ApiError::AiImportTargetAlreadySet(existing_block_id) => {
                tracing::debug!(
                    existing_block_id = %existing_block_id.0,
                    "rendering ai-import target-immutable problem (already attached)"
                );
                problem(AI_IMPORT_TARGET_IMMUTABLE)
                    .extension("existing_block_id", existing_block_id)
                    .build()
            }
            ApiError::AiImportTargetAlreadyApplied => {
                tracing::debug!("rendering ai-import target-immutable problem (applied)");
                problem(AI_IMPORT_TARGET_IMMUTABLE)
                    .extension("applied", true)
                    .build()
            }
            ApiError::AiConfigExtractionModelOutOfBand(model) => {
                tracing::debug!(
                    model = %model,
                    "rendering ai-config extraction-model-out-of-band problem"
                );
                problem(AI_CONFIG_EXTRACTION_MODEL_OUT_OF_BAND)
                    .extension("model", model)
                    .build()
            }
            ApiError::AiConfigVersionMismatch(expected, current) => {
                problem(AI_CONFIG_VERSION_MISMATCH)
                    .extension("expected_version", expected)
                    .extension("current_version", current)
                    .build()
            }
            ApiError::AiImportApplyBlocked(blocking) => problem(AI_IMPORT_APPLY_BLOCKED)
                .extension("blocking_uncertainties", blocking)
                .build(),
            ApiError::AiImportApplyMissingMapping(draft_ref) => {
                problem(AI_IMPORT_APPLY_MISSING_MAPPING)
                    .extension("draft_ref", draft_ref)
                    .build()
            }
            ApiError::AiImportApplyMissingEpisodeGroup(episode_ref) => {
                problem(AI_IMPORT_APPLY_MISSING_EPISODE_GROUP)
                    .extension("episode_ref", episode_ref)
                    .build()
            }
            ApiError::AiImportApplyInvalidRequest { code, extensions } => {
                tracing::debug!(
                    code = code.code,
                    fields = extensions.len(),
                    "rendering ai-import apply request refusal"
                );
                let mut builder = problem(code);
                for (field, value) in extensions {
                    builder = builder.extension(field, value);
                }
                builder.build()
            }
            ApiError::AiImportApplyInFlight {
                age_seconds,
                stale_after_seconds,
            } => {
                // Issue #805: the window always travels (it is what turns an
                // age into a live/dead verdict); the age only when the owning
                // run actually published something — `0` would claim "just
                // published" for a run that never did.
                let builder = problem(AI_IMPORT_APPLY_IN_FLIGHT)
                    .extension("stale_after_seconds", stale_after_seconds);
                let builder = match age_seconds {
                    Some(age) => builder.extension("apply_run_age_seconds", age),
                    None => builder,
                };
                builder.build()
            }
            ApiError::EpisodeNumberAlreadyExists(
                existing_episode_id,
                number,
                existing_block_id,
            ) => problem(EPISODE_NUMBER_ALREADY_EXISTS)
                .extension("existing_episode_id", existing_episode_id)
                .extension("number", number)
                .extension("existing_block_id", existing_block_id)
                .build(),
            ApiError::AiConfigProviderMismatch(msg) => {
                tracing::debug!(
                    reason = msg,
                    "rendering ai-config provider mismatch problem"
                );
                problem(AI_CONFIG_PROVIDER_MISMATCH).build()
            }
            ApiError::AiConfigVaultKeyForbidden(msg) => {
                tracing::debug!(
                    reason = msg,
                    "rendering ai-config vault-key ownership denial problem"
                );
                problem(AI_CONFIG_VAULT_KEY_FORBIDDEN).build()
            }
            ApiError::Internal => problem(HTTP_INTERNAL_ERROR).build(),
            ApiError::ReportRender(err) => report_render_problem(&err),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.into_problem().into_response()
    }
}

fn report_render_problem(err: &breakdown_core::reporting::ReportRenderError) -> ProblemDetails {
    use breakdown_core::reporting::ReportRenderError;
    match &err {
        ReportRenderError::PageLimitExceeded { .. }
        | ReportRenderError::InputBoundsExceeded { .. } => problem(DOMAIN_VALIDATION)
            .detail("Report exceeds the configured limits")
            .build(),
        ReportRenderError::RenderTimeout => problem(HTTP_REQUEST_TIMEOUT).build(),
        // A missing template is the client-visible symptom of a misconfigured
        // renderer (no fonts / empty template map, issue #642): 503 with a
        // distinct code instead of the generic 500, so clients can show an
        // honest "report feature temporarily unavailable" message.
        ReportRenderError::TemplateNotFound { .. } => problem(REPORT_RENDERER_UNAVAILABLE).build(),
        other => {
            tracing::error!(error = %other, "report rendering failed");
            problem(HTTP_INTERNAL_ERROR).build()
        }
    }
}

// ---------------------------------------------------------------------------
// Extractor rejection wrappers (ADR-031 D3).
//
// The handlers import these in place of the plain axum extractors so that
// framework rejections (bad JSON, bad path/query params, body limits) become
// problem documents instead of plain text.
// ---------------------------------------------------------------------------

/// Wrapper around `axum::Json` with a problem-document rejection.
///
/// Collects the (limited) body itself so that body-limit failures can be
/// classified as `http.payload-too-large` (the wrapped axum rejection hides
/// `LengthLimitError` inside a `Box<dyn Error>`); otherwise mirrors axum's
/// content-type gate and `serde_json` deserialization.
#[derive(Debug)]
pub struct Json<T>(pub T);

impl<T, S> axum::extract::FromRequest<S> for Json<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(
        req: axum::http::Request<axum::body::Body>,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        use axum::RequestExt as _;
        use http_body_util::BodyExt as _;

        if !is_json_content_type(req.headers()) {
            return Err(ApiError::UnsupportedMediaType("missing JSON content type"));
        }
        let bytes = match req.into_limited_body().collect().await {
            Ok(collected) => collected.to_bytes(),
            Err(error) => {
                if error
                    .into_inner()
                    .downcast_ref::<http_body_util::LengthLimitError>()
                    .is_some()
                {
                    return Err(ApiError::PayloadTooLarge(
                        "request body exceeds the size limit",
                    ));
                }
                return Err(ApiError::BadJsonBody("failed to read request body"));
            }
        };
        match serde_json::from_slice::<T>(&bytes) {
            Ok(value) => Ok(Json(value)),
            // `is_eof()` catches truncated input (`{"name":`), which is not
            // a syntax error in serde_json's classification but is equally
            // malformed JSON — both are 400, not 422.
            Err(error) if error.is_syntax() || error.is_eof() => {
                Err(ApiError::BadJsonBody("malformed JSON request body"))
            }
            Err(_) => Err(ApiError::Validation(
                "request body does not match the expected schema",
            )),
        }
    }
}

impl<T> IntoResponse for Json<T>
where
    T: Serialize,
{
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

/// `application/json` or `application/*+json` (mirrors axum's gate).
fn is_json_content_type(headers: &axum::http::HeaderMap) -> bool {
    let Some(content_type) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let mime = content_type.split(';').next().unwrap_or("").trim();
    mime == "application/json" || mime.ends_with("+json")
}

/// Wrapper around `axum::extract::Path` with a problem-document rejection.
#[derive(Debug)]
pub struct Path<T>(pub T);

impl<T, S> axum::extract::FromRequestParts<S> for Path<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match axum::extract::Path::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Path(value)) => Ok(Path(value)),
            Err(_) => Err(ApiError::BadPathParam("invalid path parameter")),
        }
    }
}

/// Wrapper around `axum::extract::Query` with a problem-document rejection.
#[derive(Debug)]
pub struct Query<T>(pub T);

impl<T, S> axum::extract::FromRequestParts<S> for Query<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match axum::extract::Query::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Query(value)) => Ok(Query(value)),
            Err(_) => Err(ApiError::BadQueryParam("invalid query parameter")),
        }
    }
}

/// Wrapper around `axum::body::Bytes` with a problem-document rejection
/// (body-size limits surface as `http.payload-too-large`, not plain text).
#[repr(transparent)]
#[derive(Debug)]
pub struct Bytes(pub AxumBytes);

impl std::ops::Deref for Bytes {
    type Target = AxumBytes;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<Bytes> for AxumBytes {
    fn from(value: Bytes) -> Self {
        value.0
    }
}

impl<S> axum::extract::FromRequest<S> for Bytes
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(
        req: axum::http::Request<axum::body::Body>,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        use axum::RequestExt as _;
        use http_body_util::BodyExt as _;

        match req.into_limited_body().collect().await {
            Ok(collected) => Ok(Bytes(collected.to_bytes())),
            Err(error) => {
                if error
                    .into_inner()
                    .downcast_ref::<http_body_util::LengthLimitError>()
                    .is_some()
                {
                    Err(ApiError::PayloadTooLarge(
                        "request body exceeds the size limit",
                    ))
                } else {
                    Err(ApiError::BadRequest("failed to read request body"))
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Fallback / panic catch-all (ADR-031 D3).
// ---------------------------------------------------------------------------

/// Fallback handler for unknown routes → 404 `http.route-not-found`.
///
/// Wired as `Router::fallback` in `crates/api/src/routes/mod.rs`.
pub async fn route_not_found() -> ProblemDetails {
    problem(HTTP_ROUTE_NOT_FOUND).build()
}

/// Response for unhandled panics (wired via `tower-http` `CatchPanicLayer`).
///
/// Always a static `http.internal-error` problem: no internal error text, no
/// stack trace, no data values — plus the request's `trace_id` (ADR-031
/// decision 6, http-error-surface spec).
pub fn panic_response(_panic: Box<dyn std::any::Any + Send>) -> Response {
    tracing::error!("unhandled panic caught by CatchPanicLayer");
    problem(HTTP_INTERNAL_ERROR).build().into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};
    use breakdown_core::error_registry::{CONCURRENCY_VERSION_MISMATCH, HTTP_BAD_JSON_BODY};
    use uuid::Uuid;

    #[test]
    fn problem_envelope_matches_rfc_9457_shape() {
        let document = problem(CONCURRENCY_VERSION_MISMATCH)
            .extension("expected_version", 2u64)
            .extension("current_version", 3u64)
            .build();

        assert_eq!(document.status, 409);
        assert_eq!(document.code, "concurrency.version-mismatch");
        assert_eq!(document.title, "Version conflict");
        assert_eq!(
            document.type_,
            "https://docs.breakdown.example/problems/concurrency.version-mismatch"
        );
        // Detail is localized (default locale `de` in tests, ADR-031 D5);
        // title stays the constant English string.
        assert!(
            document.detail.contains("neu laden"),
            "detail should be the German version-conflict message, got: {}",
            document.detail
        );
        assert_eq!(document.title, "Version conflict");

        let value: serde_json::Value = serde_json::to_value(&document).expect("serializable");
        assert_eq!(value["type"], document.type_);
        assert_eq!(value["title"], "Version conflict");
        assert_eq!(value["status"], 409);
        assert_eq!(value["code"], "concurrency.version-mismatch");
        assert_eq!(value["extensions"]["expected_version"], 2);
        assert_eq!(value["extensions"]["current_version"], 3);
        // trace_id must be a non-empty hex string (http-error-surface spec).
        let trace_id = value["trace_id"].as_str().expect("trace_id present");
        assert_eq!(trace_id.len(), 32);
        assert!(trace_id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn code_without_extensions_omits_the_member() {
        let document = problem(HTTP_BAD_JSON_BODY).build();
        let value = serde_json::to_value(&document).expect("serializable");
        assert!(value.get("extensions").is_none());
    }

    #[test]
    fn undeclared_extension_field_is_dropped() {
        let document = problem(HTTP_BAD_JSON_BODY)
            .extension("not_declared", 42u64)
            .build();
        assert!(document.extensions.is_none());
    }

    #[test]
    fn problem_response_sets_content_type_and_status() {
        let response = problem(DOMAIN_NOT_FOUND).build().into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            PROBLEM_CONTENT_TYPE
        );
    }

    #[test]
    fn trace_id_is_non_empty_hex_even_without_otel() {
        let id = current_trace_id();
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn domain_error_mapping_uses_generic_tranche1_codes() {
        let response = ApiError::from(DomainError::not_found("character")).into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = ApiError::from(DomainError::validation("x")).into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let response = ApiError::from(DomainError::forbidden("x")).into_response();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = ApiError::from(DomainError::conflict("x")).into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = ApiError::from(DomainError::service_unavailable("x")).into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn version_conflict_carries_typed_extensions() {
        let response = ApiError::from(DomainError::VersionConflict {
            expected: breakdown_core::shared::AggregateVersion(2),
            current: breakdown_core::shared::AggregateVersion(3),
        })
        .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }

    #[test]
    fn structured_domain_variants_use_per_context_codes_and_extensions() {
        use breakdown_core::scene::error::SceneError;
        use breakdown_core::shared::ShootingDayId;

        // scene.already-scheduled carries the S1 offending day id extension.
        let problem = ApiError::from(DomainError::from(SceneError::AlreadyScheduled {
            shooting_day_id: ShootingDayId::from_uuid(Uuid::now_v7()),
        }))
        .into_problem();
        assert_eq!(problem.code, "scene.already-scheduled");
        assert_eq!(problem.status, 409);
        let extensions = problem.extensions.expect("extensions present");
        assert!(extensions.contains_key("offending_shooting_day_id"));
        // `type` is derived from the code (ADR-031 D2).
        assert_eq!(
            problem.type_,
            "https://docs.breakdown.example/problems/scene.already-scheduled"
        );

        // scene.not-scheduled carries the S0 shooting day id.
        let problem = ApiError::from(DomainError::from(SceneError::NotScheduled {
            shooting_day_id: ShootingDayId::from_uuid(Uuid::now_v7()),
        }))
        .into_problem();
        assert_eq!(problem.code, "scene.not-scheduled");
        assert!(
            problem
                .extensions
                .expect("extensions")
                .contains_key("shooting_day_id")
        );

        // Per-context not-found codes flow through (no more generic domain.*).
        use breakdown_core::piece::error::PieceError;
        let problem = ApiError::from(DomainError::from(PieceError::NotFound {
            id: Uuid::now_v7(),
        }))
        .into_problem();
        assert_eq!(problem.code, "piece.not-found");
        assert_eq!(problem.status, 404);

        // The outfit context has its own not-found code.
        use breakdown_core::outfit::error::OutfitError;
        let problem = ApiError::from(DomainError::from(OutfitError::NotFound {
            id: Uuid::now_v7(),
        }))
        .into_problem();
        assert_eq!(problem.code, "outfit.not-found");
        assert_eq!(problem.status, 404);

        // Costume stale-version writes surface the typed 409 with the
        // expected_version / current_version extensions (issue #478) — the
        // client keys on the stable `concurrency.version-mismatch` code to
        // offer the pull-to-refresh retry, instead of a wire-indistinguishable
        // generic `domain.validation` 422.
        use breakdown_core::shared::AggregateVersion as Av;
        let problem = ApiError::from(DomainError::from(PieceError::VersionMismatch {
            expected: Av(5),
            actual: Av(4),
        }))
        .into_problem();
        assert_eq!(problem.code, "concurrency.version-mismatch");
        assert_eq!(problem.status, 409);
        let value: serde_json::Value = serde_json::to_value(&problem).expect("problem serializes");
        assert_eq!(value["extensions"]["expected_version"], 5);
        assert_eq!(value["extensions"]["current_version"], 4);
    }

    /// The remaining optimistically-concurrency-guarded aggregates
    /// (`character` / `scene` / `block` / `episode` / `season`) also surface
    /// their typed `VersionMismatch` error as 409 `concurrency.version-mismatch`
    /// with the `expected_version` / `current_version` extensions (issue #488)
    /// — mirroring `costume` (#478) — so the Flutter client's "changed
    /// elsewhere — pull to refresh" narrative branches on the same stable code
    /// for every aggregate write instead of a generic `domain.validation` 422.
    #[test]
    fn remaining_aggregate_version_mismatches_render_concurrency_code() {
        use breakdown_core::block::error::BlockError;
        use breakdown_core::character::error::CharacterError;
        use breakdown_core::episode::error::EpisodeError;
        use breakdown_core::scene::error::SceneError;
        use breakdown_core::season::error::SeasonError;
        use breakdown_core::shared::AggregateVersion as Av;

        let stale: Vec<DomainError> = vec![
            DomainError::from(CharacterError::VersionMismatch {
                expected: Av(5),
                actual: Av(4),
            }),
            DomainError::from(SceneError::VersionMismatch {
                expected: Av(5),
                actual: Av(4),
            }),
            DomainError::from(BlockError::VersionMismatch {
                expected: Av(5),
                actual: Av(4),
            }),
            DomainError::from(EpisodeError::VersionMismatch {
                expected: Av(5),
                actual: Av(4),
            }),
            DomainError::from(SeasonError::VersionMismatch {
                expected: Av(5),
                actual: Av(4),
            }),
        ];

        for domain in stale {
            let problem = ApiError::from(domain).into_problem();
            assert_eq!(problem.code, "concurrency.version-mismatch");
            assert_eq!(problem.status, 409);
            let value: serde_json::Value =
                serde_json::to_value(&problem).expect("problem serializes");
            assert_eq!(value["extensions"]["expected_version"], 5);
            assert_eq!(value["extensions"]["current_version"], 4);
        }
    }

    #[test]
    fn api_error_ad_hoc_variants_map_to_expected_statuses() {
        assert_eq!(
            ApiError::Forbidden("x").into_response().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ApiError::BadRequest("x").into_response().status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ApiError::BadPathParam("x").into_response().status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ApiError::BadQueryParam("x").into_response().status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ApiError::NotFound("x").into_response().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiError::Conflict("x").into_response().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            ApiError::ServiceUnavailable("x").into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            ApiError::UnsupportedMediaType("x").into_response().status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            ApiError::PayloadTooLarge("x").into_response().status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            ApiError::Internal.into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// Kills `replace <impl From<Bytes> for AxumBytes>::from -> Self with
    /// Default::default()`: unwrapping the wrapper must preserve the bytes,
    /// not silently yield empty bytes.
    #[test]
    fn bytes_from_preserves_inner_payload() {
        let payload = AxumBytes::from_static(b"payload");
        let wrapper = Bytes(payload.clone());
        let extracted: AxumBytes = wrapper.into();
        assert_eq!(extracted, payload);
    }

    // --- ADR-031 hardening: extraction rejections must be problem
    // documents (issue #467). No avenue may answer outside
    // `application/problem+json` — these regress the wrapper extractors
    // (`Json`/`Query`/`Path`) from regressing to axum's plain-text 422/400
    // rejections.

    /// Mirror of the wire `CreateSeasonRequest` shape: `project_id` is an
    /// opaque `Uuid`, so an empty/`""` value is *parseable JSON but an
    /// invalid UUID* — the exact misconfiguration the issue observed
    /// shipping as a blind 422.
    ///
    /// `#[allow(dead_code)]`: the fields exist only to mirror the wire
    /// schema for serde deserialization (never read by the fake handler).
    #[derive(serde::Deserialize)]
    #[expect(
        dead_code,
        reason = "fields mirror the wire schema for serde deserialization only; never read"
    )]
    struct SeasonCreateLike {
        // Mirrors the real `CreateSeasonRequest` wire shape: both the Rust
        // field and the JSON key are `project_id` (issue #599, ADR-035 S1
        // layer 3).
        project_id: Uuid,
        number: i32,
    }

    async fn json_ok_handler(_: Json<SeasonCreateLike>) -> StatusCode {
        StatusCode::OK
    }

    #[derive(serde::Deserialize)]
    #[expect(
        dead_code,
        reason = "field mirrors the wire schema for serde deserialization only; never read"
    )]
    struct ListLike {
        limit: i32,
    }

    async fn query_ok_handler(_: Query<ListLike>) -> StatusCode {
        StatusCode::OK
    }

    async fn path_ok_handler(_: Path<Uuid>) -> StatusCode {
        StatusCode::OK
    }

    /// Builds a full `Request` for an extractor-rejection test.
    fn request_with(
        method: Method,
        uri: &str,
        content_type: Option<&str>,
        body: &'static [u8],
    ) -> axum::http::Request<axum::body::Body> {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(ct) = content_type {
            builder = builder.header(header::CONTENT_TYPE, ct);
        }
        builder
            .body(axum::body::Body::from(body))
            .expect("static request is valid")
    }

    /// Asserts a response is an RFC 9457 problem document with the given
    /// stable `code`, returning the parsed document for status assertions.
    async fn assert_problem(
        resp: axum::response::Response,
        expected_code: &str,
    ) -> serde_json::Value {
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("problem response carries a content type");
        assert!(
            content_type.contains(PROBLEM_CONTENT_TYPE),
            "expected a problem document, got content type {content_type}"
        );
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("problem body is readable");
        let problem: serde_json::Value =
            serde_json::from_slice(&body).expect("problem body parses as json");
        assert_eq!(
            problem["code"].as_str(),
            Some(expected_code),
            "unexpected problem code in {problem}"
        );
        assert!(
            problem["trace_id"].as_str().is_some(),
            "problem carries a trace_id"
        );
        problem
    }

    #[tokio::test]
    async fn json_extraction_rejections_are_problem_documents() {
        use axum::Router;
        use axum::routing::post;
        use tower::ServiceExt;

        let app = Router::new().route("/", post(json_ok_handler));

        // Malformed JSON body → 400 `http.bad-json-body` (never axum's
        // plain-text 422).
        let resp = app
            .clone()
            .oneshot(request_with(
                Method::POST,
                "/",
                Some("application/json"),
                b"{",
            ))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_problem(resp, "http.bad-json-body").await;

        // Empty body with a JSON content type (EOF) → same problem code.
        let resp = app
            .clone()
            .oneshot(request_with(
                Method::POST,
                "/",
                Some("application/json"),
                b"",
            ))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_problem(resp, "http.bad-json-body").await;

        // Missing content type → 415 `http.unsupported-media-type`.
        let resp = app
            .clone()
            .oneshot(request_with(Method::POST, "/", None, b"{}"))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_problem(resp, "http.unsupported-media-type").await;

        // Wrong content type → 415 as well.
        let resp = app
            .clone()
            .oneshot(request_with(Method::POST, "/", Some("text/plain"), b"{}"))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_problem(resp, "http.unsupported-media-type").await;

        // Parseable JSON whose `project_id` is not a UUID (the issue #467
        // observation: an empty env `DEFAULT_SERIES_ID`) → STILL a problem
        // document (422 `domain.validation`), never plain text. The
        // actionable root cause is fixed client-side (fail-fast guard);
        // here we pin the wire contract that it is never a non-problem
        // response.
        let resp = app
            .clone()
            .oneshot(request_with(
                Method::POST,
                "/",
                Some("application/json"),
                b"{\"project_id\":\"\",\"number\":1}",
            ))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let problem = assert_problem(resp, "domain.validation").await;
        assert_eq!(problem["status"], 422);

        // A valid body still extracts (the wrapper must never over-reject).
        let valid_uuid = Uuid::now_v7();
        let body = format!("{{\"project_id\":\"{valid_uuid}\",\"number\":1}}");
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(axum::body::Body::from(body))
                    .expect("request"),
            )
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn query_extraction_rejection_is_problem_document() {
        use axum::Router;
        use axum::routing::get;
        use tower::ServiceExt;

        let app = Router::new().route("/", get(query_ok_handler));

        // A malformed query parameter → 400 `http.bad-query-param` (axum's
        // plain 400 rejection is closed off).
        let resp = app
            .clone()
            .oneshot(request_with(Method::GET, "/?limit=not-a-number", None, b""))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_problem(resp, "http.bad-query-param").await;

        // Valid query still extracts.
        let resp = app
            .clone()
            .oneshot(request_with(Method::GET, "/?limit=3", None, b""))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn path_extraction_rejection_is_problem_document() {
        use axum::Router;
        use axum::routing::get;
        use tower::ServiceExt;

        let app = Router::new().route("/{id}", get(path_ok_handler));

        // A non-UUID path segment → 400 `http.bad-path-param`.
        let resp = app
            .clone()
            .oneshot(request_with(Method::GET, "/not-a-uuid", None, b""))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_problem(resp, "http.bad-path-param").await;

        // A valid UUID path segment still extracts.
        let resp = app
            .clone()
            .oneshot(request_with(
                Method::GET,
                &format!("/{}", Uuid::now_v7()),
                None,
                b"",
            ))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn json_body_limit_rejection_is_problem_document() {
        use axum::Router;
        use axum::extract::DefaultBodyLimit;
        use axum::routing::post;
        use tower::ServiceExt;

        let app = Router::new()
            .route("/", post(json_ok_handler))
            .layer(DefaultBodyLimit::max(8));

        // An oversized body → 413 `http.payload-too-large`, not plain text.
        let resp = app
            .clone()
            .oneshot(request_with(
                Method::POST,
                "/",
                Some("application/json"),
                b"0123456789abcdef",
            ))
            .await
            .expect("oneshot");
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_problem(resp, "http.payload-too-large").await;
    }
}
