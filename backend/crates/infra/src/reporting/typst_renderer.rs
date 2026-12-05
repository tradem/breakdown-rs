// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: hy3 (opencode-go)
// Co-authored-by: glm-5.3 (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! In-process Typst adapter implementing `ReportRenderer`.
//!
//! Uses a restricted virtual filesystem that only serves embedded templates
//! and the in-memory `report.json` data file. Host FS, network, and package
//! access are denied.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use breakdown_core::reporting::{
    ReportBytes, ReportKind, ReportRenderError, ReportRenderRequest, ReportRenderer,
};
use typst::diag::FileError;
use typst::foundations::Bytes;
use typst::syntax::{FileId, Source, VirtualPath};
use typst::text::Font;
use typst::{LibraryExt, World};
use typst_layout::PagedDocument;
use typst_pdf::PdfOptions;

/// Template content embedded at compile time.
#[expect(
    dead_code,
    reason = "wrapper is the named home of the compile-time embedded template; no reader yet"
)]
struct EmbeddedTemplate {
    source: String,
}

/// Bump when the cached shape changes (the file is keyed on the version, so a
/// stale cache is simply ignored instead of mis-read).
const FONT_INDEX_CACHE_VERSION: u32 = 1;

/// Explicit cache-directory override (containers, CI, read-only homes).
const FONT_INDEX_CACHE_DIR_ENV: &str = "FONT_INDEX_CACHE_DIR";

/// The parsed font index, persisted so a boot does not re-read every font file.
#[derive(serde::Serialize, serde::Deserialize)]
struct FontIndexCache {
    version: u32,
    files: Vec<CachedFontFile>,
}

impl FontIndexCache {
    fn empty() -> Self {
        Self {
            version: FONT_INDEX_CACHE_VERSION,
            files: Vec::new(),
        }
    }
}

/// One font file's faces, with the stat stamp that validates the entry.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CachedFontFile {
    /// Absolute path as walked; the cache key.
    path: String,
    /// File size in bytes at index time.
    len: u64,
    /// Modification time, split so the JSON never needs 128-bit integers.
    mtime_s: i64,
    /// Nanosecond part of the modification time.
    mtime_ns: u32,
    /// The file's faces in `FontInfo::iter` order (the same order
    /// `Font::iter` uses, which is what the `ordinal` in [`FontOrigin`] means).
    faces: Vec<typst::text::FontInfo>,
}

/// A non-empty environment variable, or `None`.
fn non_empty_env(key: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(key).filter(|value| !value.is_empty())
}

/// Where the parsed font index may be cached, if anywhere.
///
/// `FONT_INDEX_CACHE_DIR` wins (containers mount a volume there), then
/// `XDG_CACHE_HOME`, then `$HOME/.cache`. `None` means "no cache": the boot
/// still works, it just pays the parse every time.
fn resolve_font_cache_dir(
    explicit: Option<std::ffi::OsString>,
    xdg_cache_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let non_empty = |value: Option<std::ffi::OsString>| value.filter(|v| !v.is_empty());
    if let Some(dir) = non_empty(explicit) {
        return Some(std::path::PathBuf::from(dir));
    }
    if let Some(dir) = non_empty(xdg_cache_home) {
        return Some(std::path::PathBuf::from(dir).join("breakdown"));
    }
    non_empty(home).map(|home| {
        std::path::PathBuf::from(home)
            .join(".cache")
            .join("breakdown")
    })
}

/// The effective cache directory for this process.
fn font_index_cache_dir() -> Option<std::path::PathBuf> {
    resolve_font_cache_dir(
        non_empty_env(FONT_INDEX_CACHE_DIR_ENV),
        non_empty_env("XDG_CACHE_HOME"),
        non_empty_env("HOME"),
    )
}

/// `(len, mtime seconds, mtime nanos)` for a font file, or `None` when it
/// cannot be stat'ed (then it is simply not cached).
fn file_stamp(path: &std::path::Path) -> Option<(u64, i64, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let since_epoch = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((
        meta.len(),
        i64::try_from(since_epoch.as_secs()).ok()?,
        since_epoch.subsec_nanos(),
    ))
}

fn font_index_cache_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(format!("font-index-v{FONT_INDEX_CACHE_VERSION}.json"))
}

/// Read the cache, treating anything unreadable as "no cache".
fn load_font_index_cache(dir: &std::path::Path) -> FontIndexCache {
    let Ok(bytes) = std::fs::read(font_index_cache_path(dir)) else {
        return FontIndexCache::empty();
    };
    match serde_json::from_slice::<FontIndexCache>(&bytes) {
        Ok(cache) if cache.version == FONT_INDEX_CACHE_VERSION => cache,
        _ => FontIndexCache::empty(),
    }
}

/// Publish the cache atomically, best-effort: a read-only or full filesystem
/// leaves the previous cache (or none) in place and must never fail the boot.
fn store_font_index_cache(dir: &std::path::Path, cache: &FontIndexCache) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_vec(cache) else {
        return;
    };
    let final_path = font_index_cache_path(dir);
    let tmp_path = final_path.with_extension("json.tmp");
    if std::fs::write(&tmp_path, &json).is_err() {
        return;
    }
    if std::fs::rename(&tmp_path, &final_path).is_err() {
        // Best-effort cleanup: the previous cache (or none) stays valid, and a
        // failed unlink must never fail the boot.
        let _cleanup = std::fs::remove_file(&tmp_path);
    }
}

/// Font metadata for Typst's font *selection*, with face bytes loaded on demand.
///
/// Typst needs the [`typst::text::FontInfo`] of every installed face before it
/// can resolve a `#set text(font: "…")` family, but it only needs the *bytes*
/// of the faces it actually lays text out with (`World::font`). Loading all of
/// them up front is what made the API hold every installed font for the process
/// lifetime: on the 15 GB dev machine `/usr/share/fonts` holds 9.0 GB in 3428
/// files (7.6 GB of it Nerd Fonts) while the report templates use a single
/// family — a 7.3 GB RSS at boot, a 24 s boot, and the memory pressure behind
/// the `systemd-oomd` kills on 2026-11-05/11-11.
///
/// So the book is built exactly as before (same faces, same order — family
/// selection and glyph coverage stay identical, and the templates remain the
/// only source of truth for which families matter), while each face's bytes are
/// read the first time Typst asks for it and cached afterwards.
pub struct FontSet {
    /// Face metadata, in the order Typst addresses faces by index.
    book: typst::utils::LazyHash<typst::text::FontBook>,
    /// Where each face's bytes come from, parallel to the book's indices.
    origins: Vec<FontOrigin>,
    /// Faces already read from disk, keyed by book index.
    loaded: std::sync::Mutex<HashMap<usize, Font>>,
}

/// Where a single face's bytes live.
#[derive(Clone)]
enum FontOrigin {
    /// Already in memory (explicitly constructed renderers, tests).
    Resident(Font),
    /// A face inside a font file. `ordinal` is the face's position in
    /// `FontInfo::iter`/`Font::iter` order: both walk the same
    /// `fonts_in_collection` index range and filter alike, so the ordinal
    /// identifies the face without re-deriving the collection index.
    File {
        /// Font file the face belongs to (`.ttf`/`.otf`/`.ttc`).
        path: std::path::PathBuf,
        /// Position of the face inside that file.
        ordinal: usize,
    },
}

impl FontSet {
    /// Wrap fonts that are already in memory.
    fn from_fonts(fonts: Vec<Font>) -> Self {
        let mut book = typst::text::FontBook::new();
        let mut origins = Vec::with_capacity(fonts.len());
        for font in fonts {
            book.push(font.info().clone());
            origins.push(FontOrigin::Resident(font));
        }
        Self {
            book: typst::utils::LazyHash::new(book),
            origins,
            loaded: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Index every installed font without keeping a single face's bytes.
    fn load_system() -> Result<Self, String> {
        let dirs = candidate_font_dirs();
        if dirs.is_empty() {
            return Err(
                "no font directories found — install fonts (fontconfig-style tree under \
                 /usr/share/fonts, or point REPORT_FONT_DIRS at font directories) \
                 so PDF reports can render"
                    .into(),
            );
        }

        let cache_dir = font_index_cache_dir();
        let mut cached_files: HashMap<String, CachedFontFile> = match &cache_dir {
            Some(dir) => load_font_index_cache(dir)
                .files
                .into_iter()
                .map(|entry| (entry.path.clone(), entry))
                .collect(),
            None => HashMap::new(),
        };

        let mut book = typst::text::FontBook::new();
        let mut origins = Vec::new();
        let mut entries: Vec<CachedFontFile> = Vec::new();
        let mut parsed = 0usize;
        for file in collect_font_files(&dirs) {
            let key = file.to_string_lossy().into_owned();
            let stamp = file_stamp(&file);

            // Reuse a cached entry only when the file is byte-identical by
            // (size, mtime). A container image update therefore invalidates
            // exactly the fonts that changed.
            let reused = match (stamp, cached_files.remove(&key)) {
                (Some((len, secs, nanos)), Some(entry))
                    if entry.len == len && entry.mtime_s == secs && entry.mtime_ns == nanos =>
                {
                    Some(entry)
                }
                _ => None,
            };

            let faces = match reused {
                Some(entry) => entry.faces,
                None => {
                    // Read the file to derive its faces' metadata, then DROP the
                    // bytes: only `FontInfo` is kept, and the face itself is
                    // re-read on demand by `font`. Peak heap here is one font
                    // file (~14 MB for the largest Nerd Font on the dev machine)
                    // instead of the whole tree. A read-only mmap would avoid even
                    // that, but `unsafe` is denied in this crate.
                    let Ok(data) = std::fs::read(&file) else {
                        continue;
                    };
                    let faces: Vec<typst::text::FontInfo> =
                        typst::text::FontInfo::iter(&data).collect();
                    if faces.is_empty() {
                        continue;
                    }
                    parsed += 1;
                    faces
                }
            };

            if let Some((len, mtime_s, mtime_ns)) = stamp {
                entries.push(CachedFontFile {
                    path: key,
                    len,
                    mtime_s,
                    mtime_ns,
                    faces: faces.clone(),
                });
            }

            for (ordinal, info) in faces.into_iter().enumerate() {
                book.push(info);
                origins.push(FontOrigin::File {
                    path: file.clone(),
                    ordinal,
                });
            }
        }

        if origins.is_empty() {
            return Err(format!(
                "no usable fonts found in {} candidate director{} — PDF reports \
                 cannot render; install fonts (fontconfig-style tree under \
                 /usr/share/fonts) or set REPORT_FONT_DIRS to font directories",
                dirs.len(),
                if dirs.len() == 1 { "y" } else { "ies" }
            ));
        }

        // Only rewrite when at least one file was actually parsed: an unchanged
        // font tree must not touch the cache on every boot.
        if parsed > 0
            && let Some(dir) = &cache_dir
        {
            store_font_index_cache(
                dir,
                &FontIndexCache {
                    version: FONT_INDEX_CACHE_VERSION,
                    files: entries,
                },
            );
        }
        tracing::debug!(
            parsed,
            indexed = origins.len(),
            cache = cache_dir.is_some(),
            "font index ready"
        );

        Ok(Self {
            book: typst::utils::LazyHash::new(book),
            origins,
            loaded: std::sync::Mutex::new(HashMap::new()),
        })
    }

    /// The face metadata Typst selects from.
    fn book(&self) -> &typst::utils::LazyHash<typst::text::FontBook> {
        &self.book
    }

    /// Number of indexed faces.
    fn len(&self) -> usize {
        self.origins.len()
    }

    /// The face at book index `index`, reading its bytes on first use.
    fn font(&self, index: usize) -> Option<Font> {
        match self.origins.get(index)? {
            FontOrigin::Resident(font) => Some(font.clone()),
            FontOrigin::File { path, ordinal } => {
                if let Ok(cache) = self.loaded.lock()
                    && let Some(hit) = cache.get(&index)
                {
                    return Some(hit.clone());
                }
                let data = std::fs::read(path).ok()?;
                let font = Font::iter(Bytes::new(data)).nth(*ordinal)?;
                if let Ok(mut cache) = self.loaded.lock() {
                    cache.insert(index, font.clone());
                }
                Some(font)
            }
        }
    }
}

/// A restricted virtual filesystem for Typst compilation.
///
/// Only serves:
/// - The main template file (`.typ`)
/// - The `report.json` data file
/// - Embedded fonts
///
/// Denies all host FS, network, and package access.
pub struct RestrictedWorld {
    /// The main template source code.
    template_source: Source,
    /// The report data as JSON bytes.
    report_json: Bytes,
    /// Font metadata for selection plus on-demand face loading.
    fonts: Arc<FontSet>,
    /// The standard library.
    library: typst::utils::LazyHash<typst::Library>,
}

impl RestrictedWorld {
    /// Create a new restricted world with the given template and data.
    pub fn new(template_source: &str, report_json: &[u8], fonts: Vec<Font>) -> Self {
        Self::with_font_set(
            template_source,
            report_json,
            Arc::new(FontSet::from_fonts(fonts)),
        )
    }

    /// Create a world over an indexed [`FontSet`] (faces loaded on demand).
    #[expect(
        clippy::unwrap_used,
        reason = "`VirtualPath::new` from a const literal cannot fail"
    )]
    pub fn with_font_set(template_source: &str, report_json: &[u8], fonts: Arc<FontSet>) -> Self {
        let file_id = FileId::new(typst::syntax::RootedPath::new(
            typst::syntax::VirtualRoot::Project,
            VirtualPath::new("main.typ").unwrap(), // const-time path literal
        ));
        let source = Source::new(file_id, template_source.to_string());

        Self {
            template_source: source,
            report_json: Bytes::new(report_json.to_vec()),
            fonts,
            library: typst::utils::LazyHash::new(typst::Library::default()),
        }
    }
}

impl RestrictedWorld {
    /// Return the FileId for the virtual `report.json`.
    #[expect(
        clippy::unwrap_used,
        reason = "`VirtualPath::new` from a const literal cannot fail"
    )]
    fn report_json_id(&self) -> FileId {
        FileId::new(typst::syntax::RootedPath::new(
            typst::syntax::VirtualRoot::Project,
            VirtualPath::new("report.json").unwrap(),
        ))
    }
}

impl World for RestrictedWorld {
    fn library(&self) -> &typst::utils::LazyHash<typst::Library> {
        &self.library
    }

    fn book(&self) -> &typst::utils::LazyHash<typst::text::FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.template_source.id()
    }

    fn source(&self, id: FileId) -> Result<Source, FileError> {
        // Only allow the main template file
        if id == self.template_source.id() {
            Ok(self.template_source.clone())
        } else {
            Err(FileError::NotFound(std::path::PathBuf::from("denied")))
        }
    }

    fn file(&self, id: FileId) -> Result<Bytes, FileError> {
        // Only allow reading report.json
        if id == self.report_json_id() {
            Ok(self.report_json.clone())
        } else {
            Err(FileError::NotFound(std::path::PathBuf::from("denied")))
        }
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(
        &self,
        _offset: Option<typst::foundations::Duration>,
    ) -> Option<typst::foundations::Datetime> {
        // Pin to a fixed date for deterministic rendering
        #[expect(clippy::unwrap_used, reason = "const-time ymd")]
        Some(typst::foundations::Datetime::from_ymd(2024, 6, 15).unwrap())
    }
}

/// Configuration for bounded rendering.
#[derive(Debug, Clone)]
pub struct RenderConfig {
    /// Maximum number of concurrent renders (semaphore size).
    pub concurrency_limit: usize,
    /// Wall-clock deadline in seconds.
    pub deadline_secs: u64,
    /// Maximum number of rows in the report data.
    pub max_rows: u64,
    /// Maximum serialized JSON size in bytes.
    pub max_json_bytes: u64,
    /// Maximum output PDF size in bytes.
    pub max_output_bytes: u64,
    /// Maximum number of pages.
    pub max_pages: u32,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            concurrency_limit: 4,
            deadline_secs: 30,
            max_rows: 10_000,
            max_json_bytes: 5 * 1024 * 1024,     // 5 MB
            max_output_bytes: 100 * 1024 * 1024, // 100 MB
            max_pages: 50,
        }
    }
}

/// In-process Typst renderer for PDF reports.
pub struct TypstReportRenderer {
    /// Embedded templates keyed by report kind.
    pub templates: HashMap<ReportKind, String>,
    /// Font metadata for selection plus on-demand face loading.
    fonts: Arc<FontSet>,
    /// Semaphore for concurrency control.
    semaphore: Arc<tokio::sync::Semaphore>,
    /// Render configuration.
    pub config: RenderConfig,
}

impl fmt::Debug for TypstReportRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypstReportRenderer")
            .field("templates", &self.templates.len())
            .field("fonts", &self.fonts.len())
            .field("semaphore", &self.semaphore)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl TypstReportRenderer {
    /// Create a new renderer with embedded templates and fonts.
    ///
    /// # Arguments
    /// * `templates` - Map from report kind to template source code
    /// * `fonts` - Pre-loaded fonts for rendering
    pub fn new(templates: HashMap<ReportKind, String>, fonts: Vec<Font>) -> Self {
        Self::with_config(templates, fonts, RenderConfig::default())
    }

    /// Create a new renderer with custom configuration.
    pub fn with_config(
        templates: HashMap<ReportKind, String>,
        fonts: Vec<Font>,
        config: RenderConfig,
    ) -> Self {
        Self::from_font_set(templates, FontSet::from_fonts(fonts), config)
    }

    /// Single constructor for an already-indexed font set.
    fn from_font_set(
        templates: HashMap<ReportKind, String>,
        fonts: FontSet,
        config: RenderConfig,
    ) -> Self {
        Self {
            templates,
            fonts: Arc::new(fonts),
            semaphore: Arc::new(tokio::sync::Semaphore::new(config.concurrency_limit)),
            config,
        }
    }

    /// Create a renderer with default embedded templates and system fonts.
    ///
    /// This is a convenience constructor for development and testing.
    /// In production, use `new()` with explicitly embedded templates and fonts.
    pub fn with_defaults() -> Result<Self, ReportRenderError> {
        let templates = embedded_templates();
        // Index the installed fonts — a failure here is a deployment
        // misconfiguration (the composition root fails fast on it, issue #642).
        // Only metadata is read; face bytes are pulled in by `FontSet::font`
        // when Typst actually lays text out in a family.
        let fonts = FontSet::load_system().map_err(ReportRenderError::Internal)?;

        Ok(Self::from_font_set(
            templates,
            fonts,
            RenderConfig::default(),
        ))
    }
}

/// Shared Typst helper definitions prepended to every embedded template.
///
/// Kept in a separate source file (issue #764) so the table-cell convention
/// has exactly one definition and can be unit-tested on its own. The renderer's
/// restricted virtual filesystem serves only `main.typ` and `report.json`, so
/// the helpers are **prepended** instead of `#import`ed — Typst line numbers in
/// diagnostics are therefore offset by the length of this snippet.
const REPORT_TEMPLATE_HELPERS: &str = include_str!("../../templates/reports/_helpers.typ");

/// The shared Typst helper definitions (see [`REPORT_TEMPLATE_HELPERS`]).
///
/// Public so the render tests can pin the `cell` scaling contract (issue
/// #764) without duplicating the snippet.
pub fn embedded_template_helpers() -> &'static str {
    REPORT_TEMPLATE_HELPERS
}

/// Prepend the shared helpers to a template body.
fn with_helpers(template: &str) -> String {
    let mut source = String::with_capacity(REPORT_TEMPLATE_HELPERS.len() + template.len());
    source.push_str(REPORT_TEMPLATE_HELPERS);
    source.push_str(template);
    source
}

/// The compile-time embedded report templates, keyed by report kind.
///
/// Public so tests can render the exact template bytes the production renderer
/// embeds (issue #764) and so an alternative composition root can wire its own
/// font set.
pub fn embedded_templates() -> HashMap<ReportKind, String> {
    let mut templates = HashMap::new();

    templates.insert(
        ReportKind::Dispo,
        with_helpers(include_str!("../../templates/reports/dispo.typ")),
    );
    templates.insert(
        ReportKind::ShootDay,
        with_helpers(include_str!("../../templates/reports/shoot-day.typ")),
    );
    templates.insert(
        ReportKind::PlannedVsActual,
        with_helpers(include_str!(
            "../../templates/reports/planned-vs-actual.typ"
        )),
    );
    templates.insert(
        ReportKind::SeasonSollIst,
        with_helpers(include_str!("../../templates/reports/season-soll-ist.typ")),
    );
    templates.insert(
        ReportKind::EpisodeSollIst,
        with_helpers(include_str!("../../templates/reports/episode-soll-ist.typ")),
    );

    templates
}

#[async_trait::async_trait]
impl ReportRenderer for TypstReportRenderer {
    async fn render(&self, req: ReportRenderRequest) -> Result<ReportBytes, ReportRenderError> {
        // Acquire semaphore permit
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| ReportRenderError::Internal("Semaphore closed".into()))?;

        // Look up template
        let template_source =
            self.templates
                .get(&req.kind)
                .ok_or_else(|| ReportRenderError::TemplateNotFound {
                    kind: req.kind.to_string(),
                })?;

        // Serialize report data
        let report_json_vec = serde_json::to_vec(&req.data)
            .map_err(|e| ReportRenderError::Internal(format!("JSON serialization failed: {e}")))?;

        // Check input bounds: JSON size
        if report_json_vec.len() > self.config.max_json_bytes as usize {
            return Err(ReportRenderError::InputBoundsExceeded {
                limit: self.config.max_json_bytes,
                field: "report_json_bytes".into(),
            });
        }

        // Create restricted world
        //
        // Issue #764: the Typst diagnostics are the only place the real cause
        // of a compile failure is visible (e.g. `expected content, found
        // integer`); carry the report kind with them so the single logged
        // error is actionable without correlating the request.
        let kind = req.kind;
        let world = RestrictedWorld::with_font_set(
            template_source,
            &report_json_vec,
            Arc::clone(&self.fonts),
        );

        // Compile with deadline
        let deadline = std::time::Duration::from_secs(self.config.deadline_secs);
        let compile_result = tokio::time::timeout(deadline, async {
            tokio::task::spawn_blocking(move || {
                let warned = typst::compile::<PagedDocument>(&world);
                warned.output.map_err(|diagnostics| {
                    let details: Vec<String> =
                        diagnostics.iter().map(|d| d.message.to_string()).collect();
                    ReportRenderError::CompilerFailure {
                        detail: format!("{kind}: {}", details.join("; ")),
                    }
                })
            })
            .await
            .map_err(|_| ReportRenderError::Internal("Task join failed".into()))?
        })
        .await
        .map_err(|_| ReportRenderError::RenderTimeout)?;

        let document = compile_result?;

        // Check page limit
        let page_count = document.pages().len() as u32;
        if page_count > self.config.max_pages {
            return Err(ReportRenderError::PageLimitExceeded {
                max: self.config.max_pages,
                actual: page_count,
            });
        }

        // Export to PDF
        let pdf_bytes =
            typst_pdf::pdf(&document, &PdfOptions::default()).map_err(|diagnostics| {
                let details: Vec<String> =
                    diagnostics.iter().map(|d| d.message.to_string()).collect();
                ReportRenderError::CompilerFailure {
                    detail: format!("{kind}: PDF export failed: {}", details.join("; ")),
                }
            })?;

        // Check output size bound
        if pdf_bytes.len() > self.config.max_output_bytes as usize {
            return Err(ReportRenderError::InputBoundsExceeded {
                limit: self.config.max_output_bytes,
                field: "output_pdf_bytes".into(),
            });
        }

        // Build safe filename
        let filename = format!(
            "report-{}-{}.pdf",
            req.kind,
            req.context.locale.as_str().replace('-', "_")
        );

        Ok(ReportBytes {
            kind: req.kind,
            locale: req.context.locale.clone(),
            pdf_bytes,
            page_count,
            content_type: "application/pdf",
            filename,
        })
    }
}

/// Font file extensions accepted by the discovery walk (lowercase).
///
/// TrueType (`ttf`), OpenType (`otf`), TrueType/OpenType collections
/// (`ttc`/`otc`). Typst's `Font::iter` parses any of these containers and
/// yields one font per face in the file.
const FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Maximum recursion depth of the font-directory walk.
///
/// Font trees on real distros are 2–3 levels deep (`/usr/share/fonts/<family>/
/// <file>.ttf`); 8 leaves ample headroom while bounding pathological layouts
/// and deep symlink chains.
const FONT_WALK_MAX_DEPTH: usize = 8;

/// Environment variable for an explicit font-directory override (issue #642
/// review: NixOS et al. keep fonts in fontconfig-configured package paths
/// outside the XDG/fixed system trees). Value is an OS path list
/// (`:`-separated on Unix, `;` on Windows), `~`-expansion applied; entries
/// take precedence over every automatic discovery source.
const REPORT_FONT_DIRS_ENV: &str = "REPORT_FONT_DIRS";

/// The fontconfig configuration files parsed for `<dir>` entries
/// (best-effort — see [`fontconfig_config_dirs`]).
const FONTCONFIG_CONFIG_FILES: [&str; 2] = ["/etc/fonts/fonts.conf", "/etc/fonts/local.conf"];

/// Extract `<dir ...>path</dir>` entries from a fontconfig XML snippet
/// (pure text scan — no XML dependency; `fonts.conf` is a controlled,
/// machine-managed file).
///
/// Returns `(prefix, raw_path)` pairs; `prefix` is the optional `prefix`
/// attribute ("default", "xdg", "config", "fontconfig"). `<cachedir>` and
/// any other element is ignored.
fn fontconfig_dir_entries(config: &str) -> Vec<(Option<String>, String)> {
    let mut entries = Vec::new();
    let mut rest = config;
    while let Some(start) = rest.find("<dir") {
        let after_tag = &rest[start + 4..];
        // Must be the actual `dir` element (not `<dirfoo`).
        let opens = after_tag
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c == ' ' || c == '/' || c == '\t' || c == '\n');
        if !opens {
            rest = after_tag;
            continue;
        }
        let Some(tag_end_rel) = after_tag.find('>') else {
            break;
        };
        let attrs = &after_tag[..tag_end_rel];
        let after_attrs = &after_tag[tag_end_rel + 1..];
        let Some(close_rel) = after_attrs.find("</dir>") else {
            break;
        };
        let raw = after_attrs[..close_rel].trim();
        let prefix = attrs.split("prefix=").nth(1).and_then(|rest| {
            let rest = rest.trim_start();
            let quote = rest.chars().next()?;
            if quote != '"' && quote != '\'' {
                return None;
            }
            rest[1..].split(quote).next().map(str::to_string)
        });
        if !raw.is_empty() {
            entries.push((prefix, raw.to_string()));
        }
        rest = &after_attrs[close_rel + 6..];
    }
    entries
}

/// Resolve one fontconfig `<dir>` entry to a filesystem path (pure; the
/// env-reading wrapper is [`resolve_fontconfig_entry`]).
///
/// Handles the `prefix` attribute ("default", "xdg", "config",
/// "fontconfig"), `~`-expansion, and the `${XDG_DATA_HOME}` /
/// `${XDG_CONFIG_HOME}` / `${HOME}` variable substitutions fontconfig's
/// shipped configs use. Entries whose variables are unset resolve to `None`
/// (fontconfig would ignore them too). Unknown variable references skip the
/// entry rather than guessing.
fn resolve_fontconfig_entry_with(
    prefix: Option<&str>,
    raw: &str,
    config_dir: &std::path::Path,
    home: Option<&std::path::Path>,
    xdg_data_home: Option<&std::path::Path>,
    xdg_config_home: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    // Substitute the shipped-config variables.
    let mut resolved = raw.to_string();
    for (var, value) in [
        ("XDG_DATA_HOME", xdg_data_home),
        ("XDG_CONFIG_HOME", xdg_config_home),
        ("HOME", home),
    ] {
        let needle = format!("${{{var}}}");
        if resolved.contains(&needle) {
            let value = value?;
            resolved = resolved.replace(&needle, &value.to_string_lossy());
        }
    }
    if resolved.contains("${") {
        // Unknown variable reference — best-effort discovery skips it.
        return None;
    }

    let mut path = match prefix {
        Some("xdg") => {
            let base = xdg_data_home
                .map(std::borrow::ToOwned::to_owned)
                .or_else(|| home.map(|h| h.join(".local/share")))?;
            base.join(resolved)
        }
        Some("config") => config_dir.join(resolved),
        Some("fontconfig") => {
            let base = xdg_config_home
                .map(std::borrow::ToOwned::to_owned)
                .or_else(|| home.map(|h| h.join(".config")))?;
            base.join("fontconfig").join(resolved)
        }
        // "default" or unknown prefix: path as-is (fontconfig default).
        _ => std::path::PathBuf::from(resolved),
    };

    // `~`-expansion (fontconfig allows `~/.fonts` style entries).
    if let Ok(relative) = path.strip_prefix("~") {
        let home = home?;
        path = home.join(relative);
    }

    Some(path)
}

/// Env-reading wrapper around [`resolve_fontconfig_entry_with`].
fn resolve_fontconfig_entry(
    prefix: Option<&str>,
    raw: &str,
    config_dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let env_path = |key: &str| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    resolve_fontconfig_entry_with(
        prefix,
        raw,
        config_dir,
        env_path("HOME").as_deref(),
        env_path("XDG_DATA_HOME").as_deref(),
        env_path("XDG_CONFIG_HOME").as_deref(),
    )
}

/// Best-effort parse of the fontconfig configuration for `<dir>` entries
/// (issue #642 review: NixOS and friends point fontconfig at font packages
/// outside the XDG/fixed system trees).
///
/// This is deliberately *not* a full fontconfig implementation: only the two
/// well-known config files are scanned for literal `<dir>` elements —
/// `<include>` chains and advanced variable semantics are out of scope.
/// Hosts with exotic setups use the [`REPORT_FONT_DIRS_ENV`] override, which
/// always wins.
fn fontconfig_config_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    for file in FONTCONFIG_CONFIG_FILES {
        let Ok(config) = std::fs::read_to_string(file) else {
            continue;
        };
        let config_dir = std::path::Path::new(file)
            .parent()
            .unwrap_or(std::path::Path::new("/"));
        for (prefix, raw) in fontconfig_dir_entries(&config) {
            if let Some(dir) = resolve_fontconfig_entry(prefix.as_deref(), &raw, config_dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// Explicit font-directory override from [`REPORT_FONT_DIRS_ENV`]
/// (OS path list; `~`-expanded; entries take precedence over all
/// automatic discovery sources).
fn override_font_dirs() -> Vec<std::path::PathBuf> {
    let Some(value) = std::env::var_os(REPORT_FONT_DIRS_ENV).filter(|v| !v.is_empty()) else {
        return Vec::new();
    };
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);
    std::env::split_paths(&value)
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| {
            // Expand a leading `~` for service-file convenience.
            match (&home, p.strip_prefix("~")) {
                (Some(home), Ok(relative)) => home.join(relative),
                _ => p,
            }
        })
        .collect()
}

/// Candidate font directories per the freedesktop/fontconfig convention plus
/// the platform defaults, deduplicated, later duplicates ignored.
///
/// Order (first wins for dedupe):
/// 1. `$REPORT_FONT_DIRS` explicit override (issue #642 review)
/// 2. fontconfig-configured `<dir>` entries from `/etc/fonts/fonts.conf`
///    and `/etc/fonts/local.conf` (best-effort)
/// 3. `$XDG_DATA_HOME/fonts` (default `$HOME/.local/share/fonts`) and every
///    `$XDG_DATA_DIRS/<dir>/fonts` (defaults: `/usr/local/share`, `/usr/share`)
/// 4. Legacy `$HOME/.fonts`
/// 5. The unconditional system trees — containers frequently run without
///    `$HOME`, and distros always ship `/usr/share/fonts`
/// 6. macOS / Windows platform font directories
fn candidate_font_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    let mut push = |dir: std::path::PathBuf| {
        if !dirs.contains(&dir) && dir.is_dir() {
            dirs.push(dir);
        }
    };

    // --- explicit override (issue #642 review: NixOS et al.) ---
    for dir in override_font_dirs() {
        push(dir);
    }
    // --- fontconfig-managed directories ---
    for dir in fontconfig_config_dirs() {
        push(dir);
    }

    // --- freedesktop base-directory spec (Linux/BSD) ---
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| std::path::PathBuf::from(home).join(".local/share"))
        })
    {
        push(data_home.join("fonts"));
    }
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/usr/local/share:/usr/share"));
    for dir in std::env::split_paths(&data_dirs) {
        push(dir.join("fonts"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        push(std::path::PathBuf::from(home).join(".fonts"));
    }

    // --- unconditional system trees (containers, service users) ---
    push(std::path::PathBuf::from("/usr/share/fonts"));
    push(std::path::PathBuf::from("/usr/local/share/fonts"));

    // --- platform defaults ---
    #[cfg(target_os = "macos")]
    {
        push(std::path::PathBuf::from("/System/Library/Fonts"));
        push(std::path::PathBuf::from("/Library/Fonts"));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(windir) = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()) {
            push(std::path::PathBuf::from(windir).join("Fonts"));
        }
    }

    dirs
}

/// Recursively collect font files under `dir` (depth-capped).
///
/// Accepts `ttf`/`otf`/`ttc`/`otc` (case-insensitive), follows symlinks to
/// *files*, and deliberately does **not** descend into symlinked directories
/// (cycle safety — a depth cap alone cannot distinguish a font farm from a
/// loop). Unreadable entries are skipped; discovery is best-effort by design.
fn collect_font_files_in_dir(dir: &std::path::Path, depth: usize) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    if depth > FONT_WALK_MAX_DEPTH {
        return found;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue; // broken symlink or raced removal — skip
        };
        if meta.is_dir() {
            // Do not descend into symlinked directories (cycle safety).
            if entry.file_type().is_ok_and(|ft| !ft.is_symlink()) {
                found.extend(collect_font_files_in_dir(&path, depth + 1));
            }
        } else if meta.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && FONT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
        {
            found.push(path);
        }
    }
    found
}

/// Collect the deduplicated set of font files across all candidate dirs.
fn collect_font_files(dirs: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut files = Vec::new();
    for dir in dirs {
        for path in collect_font_files_in_dir(dir, 0) {
            // Canonicalize so XDG overlap (`$XDG_DATA_DIRS` containing
            // `/usr/share` next to the unconditional `/usr/share/fonts`)
            // loads every font exactly once.
            if let Ok(canonical) = path.canonicalize()
                && seen.insert(canonical)
            {
                files.push(path);
            }
        }
    }
    files
}

// --- P4.4 mutation-hardening: `Debug for TypstReportRenderer` guard ---
//
// Kills the `replace <impl fmt::Debug for TypstReportRenderer>::fmt ->
// fmt::Result with Ok(Default::default())` mutant (empty output). Constructing
// with empty templates/fonts needs no system fonts, so this is a fast
// whitebox kill. The remaining P4.4 typst mutants (`font`, `render` bound
// checks, `FontSet::load_system`) are excluded in `.cargo/mutants.toml` (they
// only change behaviour when an actual Typst compile runs, which requires
// system fonts — a system resource, per the `CommandsImpl>::` precedent).
#[cfg(test)]
mod mutation_tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn debug_impl_is_non_empty() {
        let renderer = TypstReportRenderer::new(HashMap::new(), vec![]);
        let s = format!("{renderer:?}");
        assert!(
            !s.is_empty(),
            "Debug for TypstReportRenderer must not be empty"
        );
        assert!(
            s.contains("TypstReportRenderer"),
            "Debug for TypstReportRenderer must identify the type"
        );
    }
}

// --- Issue #642: font discovery + non-empty-renderer invariant ---
#[cfg(test)]
mod font_discovery_tests {
    // Test code: filesystem scaffolding needs expect(); an invariant failure
    // reports via panic!/eprintln! (AGENTS.md §3: test code may allow these
    // with justification).
    #![allow(
        clippy::expect_used,
        clippy::unwrap_used,
        clippy::panic,
        clippy::print_stderr,
        reason = "test module: filesystem scaffolding needs expect(); an invariant failure reports via panic!/eprintln! (AGENTS.md §3)"
    )]

    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Unique temp directory (no `tempfile` dev-dependency in infra).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "bkd-642-{}-{}-{}",
                label,
                std::process::id(),
                n
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Best-effort temp cleanup in a test helper — a leftover temp dir
            // under std::env::temp_dir is harmless; panic-landing in Drop
            // would mask the real test failure.
            // ast-grep-ignore: discard-result
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&p, b"not-a-real-font-but-the-walker-only-paths").expect("write file");
        p
    }

    fn relative_names(root: &Path, files: &[PathBuf]) -> Vec<String> {
        let mut names: Vec<String> = files
            .iter()
            .map(|p| {
                p.strip_prefix(root)
                    .expect("file under root")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn recurses_into_subdirectories() {
        let tmp = TempDir::new("recurse");
        touch(tmp.path(), "a/font.ttf");
        touch(tmp.path(), "a/b/c/deep.otf");
        let found = collect_font_files_in_dir(tmp.path(), 0);
        assert_eq!(
            relative_names(tmp.path(), &found),
            vec!["a/b/c/deep.otf", "a/font.ttf"]
        );
    }

    #[test]
    fn accepts_ttf_otf_ttc_otc_case_insensitive() {
        let tmp = TempDir::new("ext");
        for name in ["x.TTF", "y.Otf", "z.ttc", "w.OTC", "v.TtF"] {
            touch(tmp.path(), name);
        }
        let found = collect_font_files_in_dir(tmp.path(), 0);
        assert_eq!(found.len(), 5, "all five case variants must be collected");
    }

    #[test]
    fn ignores_non_font_files() {
        let tmp = TempDir::new("ignore");
        touch(tmp.path(), "README.txt");
        touch(tmp.path(), "font.pfb");
        touch(tmp.path(), "noext");
        touch(tmp.path(), "archive.zip");
        let found = collect_font_files_in_dir(tmp.path(), 0);
        assert!(
            found.is_empty(),
            "non-font files must be ignored, got {found:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn follows_file_symlinks_but_not_symlinked_directories() {
        let tmp = TempDir::new("symlink");
        let real = touch(tmp.path(), "real/RealFont.ttf");
        std::os::unix::fs::symlink(&real, tmp.path().join("link.ttf"))
            .expect("create file symlink");
        // A symlinked directory that would loop back onto the root if followed.
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("loop"))
            .expect("create dir symlink");

        let found = collect_font_files_in_dir(tmp.path(), 0);
        let names = relative_names(tmp.path(), &found);
        assert!(
            names.contains(&"link.ttf".to_string()),
            "file symlink must be followed, got {names:?}"
        );
        assert!(
            names.contains(&"real/RealFont.ttf".to_string()),
            "real nested font must be found, got {names:?}"
        );
        assert_eq!(
            names.len(),
            2,
            "symlinked directory must not be descended into (loop guard), got {names:?}"
        );
    }

    #[test]
    fn depth_cap_bounds_the_walk() {
        let tmp = TempDir::new("depth");
        // Build a chain of FONT_WALK_MAX_DEPTH + 2 nested directories; the
        // font at the deepest level (depth > cap) must not be reached, the
        // font at the cap boundary must be.
        let mut deep = tmp.path().to_path_buf();
        for i in 0..(FONT_WALK_MAX_DEPTH + 2) {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).expect("create deep chain");
        std::fs::write(deep.join("too-deep.ttf"), b"x").expect("write deep font");

        let mut boundary = tmp.path().to_path_buf();
        for i in 0..FONT_WALK_MAX_DEPTH {
            boundary = boundary.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&boundary).expect("create boundary chain");
        std::fs::write(boundary.join("boundary.ttf"), b"x").expect("write boundary font");

        let found = collect_font_files_in_dir(tmp.path(), 0);
        let mut prefix = (0..FONT_WALK_MAX_DEPTH)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        prefix.push_str("/boundary.ttf");
        assert_eq!(
            relative_names(tmp.path(), &found),
            vec![prefix],
            "depth cap must exclude fonts deeper than {FONT_WALK_MAX_DEPTH} levels"
        );
    }

    #[test]
    fn duplicate_candidate_dirs_are_deduplicated() {
        let tmp = TempDir::new("dedupe");
        touch(tmp.path(), "f.ttf");
        let dirs = vec![tmp.path().to_path_buf(), tmp.path().to_path_buf()];
        let found = collect_font_files(&dirs);
        assert_eq!(
            found.len(),
            1,
            "same file via two candidate dirs must load once"
        );
    }

    #[test]
    fn embedded_templates_cover_all_report_kinds() {
        // Non-empty-renderer invariant (issue #642): the composition root must
        // never be able to wire a renderer without templates. Every template
        // must additionally carry the shared cell helper (issue #764) — a
        // template that lost the prefix would pass the non-empty check and
        // still fail on the first row.
        let templates = embedded_templates();
        let helpers = embedded_template_helpers();
        assert!(
            helpers.contains("#let cell("),
            "the shared helper snippet must define `cell`"
        );
        for kind in [
            ReportKind::Dispo,
            ReportKind::ShootDay,
            ReportKind::PlannedVsActual,
            ReportKind::SeasonSollIst,
            ReportKind::EpisodeSollIst,
        ] {
            let src = templates
                .get(&kind)
                .unwrap_or_else(|| panic!("embedded template for {kind:?} must exist"));
            assert!(
                !src.is_empty(),
                "embedded template for {kind:?} must be non-empty"
            );
            assert!(
                src.starts_with(helpers),
                "embedded template for {kind:?} must be prefixed with the shared helpers"
            );
        }
    }

    #[test]
    fn font_cache_dir_precedence() {
        use std::ffi::OsString;
        fn some(value: &str) -> Option<OsString> {
            Some(OsString::from(value))
        }
        let expected = |p: &str| Some(std::path::PathBuf::from(p));

        // An explicit override wins outright (containers point it at a volume).
        assert_eq!(
            resolve_font_cache_dir(some("/cache/fonts"), some("/xdg"), some("/home")),
            expected("/cache/fonts")
        );
        assert_eq!(
            resolve_font_cache_dir(None, some("/xdg"), some("/home")),
            expected("/xdg/breakdown")
        );
        assert_eq!(
            resolve_font_cache_dir(None, None, some("/home")),
            expected("/home/.cache/breakdown")
        );
        // No writable candidate at all: no cache, and the boot still works.
        assert_eq!(resolve_font_cache_dir(None, None, None), None);
        // An EMPTY override must not shadow the XDG fallback.
        assert_eq!(
            resolve_font_cache_dir(Some(OsString::new()), some("/xdg"), some("/home")),
            expected("/xdg/breakdown")
        );
    }

    #[test]
    fn font_index_cache_roundtrips_and_rejects_a_stale_version() {
        let dir = std::env::temp_dir().join(format!(
            "breakdown-font-cache-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&dir).ok();

        let entry = CachedFontFile {
            path: "/usr/share/fonts/x.ttf".into(),
            len: 42,
            mtime_s: 7,
            mtime_ns: 9,
            faces: Vec::new(),
        };
        store_font_index_cache(
            &dir,
            &FontIndexCache {
                version: FONT_INDEX_CACHE_VERSION,
                files: vec![entry],
            },
        );
        let loaded = load_font_index_cache(&dir);
        assert_eq!(loaded.files.len(), 1, "the entry must survive a roundtrip");
        assert_eq!(loaded.files[0].path, "/usr/share/fonts/x.ttf");
        assert_eq!(loaded.files[0].len, 42);
        assert_eq!(loaded.files[0].mtime_ns, 9);

        // A cache written by another schema version is ignored, never mis-read.
        store_font_index_cache(
            &dir,
            &FontIndexCache {
                version: FONT_INDEX_CACHE_VERSION + 1,
                files: loaded.files,
            },
        );
        assert!(
            load_font_index_cache(&dir).files.is_empty(),
            "a foreign version must be dropped"
        );

        // An absent directory is "no cache", not an error (read-only images).
        assert!(load_font_index_cache(&dir.join("absent")).files.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn with_defaults_yields_nonempty_renderer_on_fonted_hosts() {
        // The full invariant from the issue: on a host whose font layout the
        // discovery understands (subdirectories included — this host is
        // exactly the failing Arch layout from the issue), `with_defaults`
        // must succeed and produce a non-empty template map AND a non-empty
        // font book. Skipped only on genuinely fontless hosts — determined by
        // an *independent* probe (own recursion, deliberately not
        // `collect_font_files`), so a discovery regression fails this test
        // instead of silently skipping it (CodeRabbit review, PR #651).
        let dirs = candidate_font_dirs();
        if !independent_font_probe(&dirs) {
            eprintln!("host has no discoverable fonts; skipping with_defaults invariant");
            return;
        }
        let renderer = TypstReportRenderer::with_defaults()
            .expect("with_defaults must succeed when fonts are discoverable");
        assert!(
            !renderer.templates.is_empty(),
            "template map must be non-empty"
        );
        assert!(renderer.fonts.len() > 0, "font book must be non-empty");
    }

    #[test]
    fn lazy_face_loading_materialises_the_template_family() {
        // The templates set `font: "Noto Sans"`. Before `FontSet` every
        // installed face was resident, so resolving it could never fail; now the
        // bytes are read on demand, and a regression here would silently render
        // every report in a fallback font. Compile a real document in that
        // family and require a warning-free result.
        let Ok(set) = FontSet::load_system() else {
            eprintln!("host has no discoverable fonts; skipping lazy-face test");
            return;
        };
        const FAMILY: &str = "Noto Sans";
        if !set.book().contains_family(FAMILY) {
            eprintln!("{FAMILY} is not installed here; skipping lazy-face test");
            return;
        }
        let index = set
            .book()
            .select(FAMILY, typst::text::FontVariant::default())
            .expect("a family the book contains must be selectable");
        let font = set.font(index).expect("lazy face must load from disk");
        assert_eq!(font.info().family, FAMILY);

        let world = RestrictedWorld::with_font_set(
            &format!("#set text(font: \"{FAMILY}\", size: 10pt)\nHallo Welt\n"),
            b"{}",
            std::sync::Arc::new(set),
        );
        let result = typst::compile::<PagedDocument>(&world);
        let pages = result
            .output
            .expect("a document in an installed family must compile")
            .pages()
            .len();
        assert_eq!(pages, 1, "one page expected");
        assert!(
            result.warnings.is_empty(),
            "no fallback warnings expected, got: {:?}",
            result
                .warnings
                .iter()
                .map(|w| w.message.to_string())
                .collect::<Vec<_>>()
        );
    }

    /// Independent font-presence probe: a deliberately simple second
    /// implementation (recursive read_dir + extension check, no symlinks,
    /// no dedupe, no depth cap) used only to decide whether the host has
    /// font files at all. Must never be used to drive production logic.
    fn independent_font_probe(dirs: &[std::path::PathBuf]) -> bool {
        fn scan(dir: &Path, depth: usize) -> bool {
            if depth > 12 {
                return false;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return false;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.is_dir() && scan(&path, depth + 1) {
                    return true;
                }
                if meta.is_file()
                    && let Some(ext) = path.extension().and_then(|e| e.to_str())
                    && matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "ttf" | "otf" | "ttc" | "otc"
                    )
                {
                    return true;
                }
            }
            false
        }
        dirs.iter().any(|d| scan(d, 0))
    }

    // --- fontconfig `<dir>` parsing / resolution (pure, env-free) ---

    #[test]
    fn fontconfig_parses_dir_entries_and_skips_other_elements() {
        let config = "\
            <?xml version=\"1.0\"?>
            <!DOCTYPE fontconfig SYSTEM \"fonts.dtd\">
            <fontconfig>
              <dir>/usr/share/fonts</dir>
              <dir prefix=\"xdg\">fonts</dir>
              <dir>~/.fonts</dir>
              <cachedir>/var/cache/fontconfig</cachedir>
              <dirignore-me>/opt/trap</dirignore-me>
              <dir prefix='config'>conf.d/fonts</dir>
              <dir>${XDG_DATA_HOME}/fonts</dir>
            </fontconfig>";
        let entries = fontconfig_dir_entries(config);
        let raws: Vec<&str> = entries.iter().map(|(_, raw)| raw.as_str()).collect();
        assert_eq!(
            raws,
            vec![
                "/usr/share/fonts",
                "fonts",
                "~/.fonts",
                "conf.d/fonts",
                "${XDG_DATA_HOME}/fonts"
            ]
        );
        assert_eq!(entries[1].0.as_deref(), Some("xdg"));
        assert_eq!(entries[3].0.as_deref(), Some("config"));
        assert_eq!(entries[0].0, None);
    }

    #[test]
    fn fontconfig_resolution_handles_prefixes_tilde_and_variables() {
        let home = Path::new("/home/u");
        let xdg_data = Path::new("/xdg/data");
        let xdg_config = Path::new("/xdg/config");
        let config_dir = Path::new("/etc/fonts");
        let resolve = |prefix: Option<&str>, raw: &str| {
            resolve_fontconfig_entry_with(
                prefix,
                raw,
                config_dir,
                Some(home),
                Some(xdg_data),
                Some(xdg_config),
            )
        };

        assert_eq!(
            resolve(None, "/usr/share/fonts"),
            Some(PathBuf::from("/usr/share/fonts"))
        );
        assert_eq!(
            resolve(Some("xdg"), "fonts"),
            Some(PathBuf::from("/xdg/data/fonts"))
        );
        assert_eq!(
            resolve(Some("config"), "conf.d/fonts"),
            Some(PathBuf::from("/etc/fonts/conf.d/fonts"))
        );
        assert_eq!(
            resolve(Some("fontconfig"), "d"),
            Some(PathBuf::from("/xdg/config/fontconfig/d"))
        );
        assert_eq!(
            resolve(None, "~/.fonts"),
            Some(PathBuf::from("/home/u/.fonts"))
        );
        assert_eq!(
            resolve(None, "${XDG_DATA_HOME}/fonts"),
            Some(PathBuf::from("/xdg/data/fonts"))
        );
        // Unset HOME: `~`-entry cannot resolve.
        assert_eq!(
            resolve_fontconfig_entry_with(None, "~/.fonts", config_dir, None, None, None),
            None
        );
        // Unknown variable reference: skipped, never guessed.
        assert_eq!(resolve(None, "${NIX_STORE}/fonts"), None);
    }
}
