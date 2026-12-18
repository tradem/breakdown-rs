// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)

//! Renderer-neutral reporting module.
//!
//! This module owns pure domain types for PDF report rendering and the
//! report-archival CRUD / enqueue ports.
//! It has **no** dependency on Typst, ICU4X, Fluent, OpenDAL, sqlx, or Axum.

pub mod archival;
pub mod storage;

pub use archival::{
    ArchivalTrigger, EnqueueArchivalRequest, EnqueueArchivalResult, ReportArchivalError,
    ReportArchivalQueue, ReportJobId, ReportJobStatus, SnapshotIdentity,
};
pub use storage::{
    ContentDigest, ReportArchiveStorage, ReportArtifact, ReportArtifactKey, ReportStorageError,
    TEMPLATE_VERSION,
};

use crate::shared::ShootingDayId;
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;
use utoipa::ToSchema;

// ---------------------------------------------------------------------------
// ReportKind
// ---------------------------------------------------------------------------

/// The report kinds.
///
/// The three shoot-day kinds are the archivable set; the two aggregated
/// kinds (issue #571) are render-only and never archived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReportKind {
    /// Dispo (planned / Soll) report.
    Dispo,
    /// Shoot Day (actual / Ist) report.
    ShootDay,
    /// Planned vs Actual (Soll-Ist-Vergleich) report.
    PlannedVsActual,
    /// Season-scoped aggregated Soll-Ist-Vergleich (issue #571).
    SeasonSollIst,
    /// Episode-scoped aggregated Soll-Ist-Vergleich (issue #571).
    EpisodeSollIst,
}

impl fmt::Display for ReportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReportKind::Dispo => write!(f, "dispo"),
            ReportKind::ShootDay => write!(f, "shoot-day"),
            ReportKind::PlannedVsActual => write!(f, "planned-vs-actual"),
            ReportKind::SeasonSollIst => write!(f, "season-soll-ist"),
            ReportKind::EpisodeSollIst => write!(f, "episode-soll-ist"),
        }
    }
}

// ---------------------------------------------------------------------------
// ReportLocale
// ---------------------------------------------------------------------------

/// A supported BCP-47 locale identifier, validated against an allowlist.
///
/// Currently only `de-DE` is supported. Future locales add to the allowlist
/// without changing the type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
pub struct ReportLocale(String);

impl ReportLocale {
    /// The `de-DE` locale.
    pub fn de_de() -> Self {
        Self("de-DE".to_string())
    }

    /// All supported locales.
    const ALLOWLIST: &[&'static str] = &["de-DE"];

    /// Create a new `ReportLocale`, validating against the allowlist.
    pub fn new(locale: impl Into<String>) -> Result<Self, ReportRenderError> {
        let s = locale.into();
        if Self::ALLOWLIST.contains(&s.as_str()) {
            Ok(Self(s))
        } else {
            Err(ReportRenderError::LocaleUnsupported { locale: s })
        }
    }

    /// Return the locale string as a static slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ReportLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ---------------------------------------------------------------------------
// RenderPresentationContext
// ---------------------------------------------------------------------------

/// Presentation context for a single render: locale, time zone, template version.
///
/// This is renderer-neutral data — no DB pool, no Axum type, no Typst value.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RenderPresentationContext {
    /// The locale for labels and formatting.
    pub locale: ReportLocale,
    /// IANA time zone identifier (e.g. `"Europe/Berlin"`).
    pub timezone: String,
    /// Template version tag for deduplication (used by the backup change).
    pub template_version: String,
}

// ---------------------------------------------------------------------------
// ReportRenderRequest
// ---------------------------------------------------------------------------

/// A renderer-neutral request to render a report.
///
/// Contains pure report data and presentation context — no DB pool, no Typst
/// value, no Axum type, no OpenDAL operator, no filesystem path, no credential.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ReportRenderRequest {
    /// Which report kind to render.
    pub kind: ReportKind,
    /// Presentation context (locale, timezone, template version).
    pub context: RenderPresentationContext,
    /// The report data payload, serialized as JSON.
    /// The adapter will serialize this to an in-memory `report.json` virtual file.
    pub data: serde_json::Value,
}

// ---------------------------------------------------------------------------
// ReportBytes
// ---------------------------------------------------------------------------

/// The result of a successful render: PDF bytes plus safe response metadata.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ReportBytes {
    /// Which report kind was rendered.
    pub kind: ReportKind,
    /// The locale used for rendering.
    pub locale: ReportLocale,
    /// The rendered PDF bytes.
    pub pdf_bytes: Vec<u8>,
    /// Number of pages in the rendered PDF.
    pub page_count: u32,
    /// Content type for the HTTP response.
    pub content_type: &'static str,
    /// Suggested filename for Content-Disposition (server-generated, sanitized).
    pub filename: String,
}

// ---------------------------------------------------------------------------
// ReportRenderError
// ---------------------------------------------------------------------------

/// Typed errors for report rendering.
///
/// Never panics; all error variants are explicit and structured.
#[derive(Error, Debug, Clone, Serialize, Deserialize, ToSchema)]
pub enum ReportRenderError {
    /// The rendered document exceeds the maximum page count.
    #[error("Page limit exceeded: max {max}, actual {actual}")]
    PageLimitExceeded { max: u32, actual: u32 },

    /// Input bounds were exceeded (row count, JSON size, string length, etc.).
    #[error("Input bounds exceeded: {field} exceeds limit of {limit}")]
    InputBoundsExceeded { limit: u64, field: String },

    /// The Typst compiler encountered an error.
    #[error("Compiler failure: {detail}")]
    CompilerFailure { detail: String },

    /// The render operation timed out.
    #[error("Render timeout")]
    RenderTimeout,

    /// The requested locale is not supported.
    #[error("Unsupported locale: {locale}")]
    LocaleUnsupported { locale: String },

    /// The requested template was not found.
    #[error("Template not found for kind {kind}")]
    TemplateNotFound { kind: String },

    /// An asset was rejected (e.g. disallowed filesystem/package/network access).
    #[error("Asset rejected: {detail}")]
    AssetRejected { detail: String },

    /// An IANA time-zone identifier is unknown or invalid.
    #[error("Unknown timezone: {timezone}")]
    UnknownTimezone { timezone: String },

    /// A generic internal error.
    #[error("Internal render error: {0}")]
    Internal(String),
}

// ---------------------------------------------------------------------------
// RenderBounds
// ---------------------------------------------------------------------------

/// Configurable bounds for input validation before/during rendering.
///
/// These are infra/environment config, not `core`-visible knobs,
/// but the struct is defined here so the port contract can reference it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RenderBounds {
    /// Maximum number of rows in the report data.
    pub max_rows: u64,
    /// Maximum serialized JSON size in bytes.
    pub max_json_bytes: u64,
    /// Maximum individual string length.
    pub max_string_len: usize,
    /// Maximum number of injected assets.
    pub max_asset_count: usize,
    /// Maximum total size of injected assets in bytes.
    pub max_asset_bytes: u64,
    /// Maximum output PDF size in bytes.
    pub max_output_bytes: u64,
    /// Maximum number of pages.
    pub max_pages: u32,
}

impl Default for RenderBounds {
    fn default() -> Self {
        Self {
            max_rows: 10_000,
            max_json_bytes: 5 * 1024 * 1024, // 5 MB
            max_string_len: 100_000,
            max_asset_count: 100,
            max_asset_bytes: 50 * 1024 * 1024,   // 50 MB
            max_output_bytes: 100 * 1024 * 1024, // 100 MB
            max_pages: 50,
        }
    }
}

// ---------------------------------------------------------------------------
// ReportRenderer trait
// ---------------------------------------------------------------------------

/// Renderer-neutral trait for PDF report rendering.
///
/// Implementations live in `infra`; `core` never depends on the concrete engine.
#[async_trait::async_trait]
pub trait ReportRenderer: Send + Sync + std::fmt::Debug {
    /// Render a report from the given request.
    ///
    /// Returns `ReportBytes` on success or a typed `ReportRenderError` on failure.
    /// Never panics for invalid data or compiler failure.
    async fn render(&self, req: ReportRenderRequest) -> Result<ReportBytes, ReportRenderError>;
}

/// Data-loading callback used by the report-backup worker (keeps sqlx out of
/// the render path).
///
/// Returns a JSON value suitable for `ReportRenderRequest.data`.
pub trait ReportDataLoader: Send + Sync {
    fn load(
        &self,
        kind: ReportKind,
        shooting_day_id: ShootingDayId,
    ) -> impl std::future::Future<Output = Result<serde_json::Value, String>> + Send;
}

// ---------------------------------------------------------------------------
