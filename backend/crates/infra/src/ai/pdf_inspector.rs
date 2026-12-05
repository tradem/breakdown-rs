// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Pure-Rust PDF adapter: `pdf-inspector` for text **with geometry**, `hayro`
//! for page renders (ADR-041 `D1`, issue #1024).
//!
//! This is the adapter that replaced the two Poppler subprocesses
//! (`pdftotext -bbox-layout`, `pdftocairo`). The gain is not only "no external
//! binary": `pdf-inspector` hands over **one item per text run** with its own
//! box (`x`/`y`/`width`/`height`/`rotation`), so the scene-number column, the
//! heading and the day column of a `SCRIPT REPORT` index arrive as separate
//! items on the same visual line instead of as one unattributable block. The
//! **item → block segmentation** below is what turns that stream back into the
//! blocks the IR (and with it the zoning pass, issue #959) expects.
//!
//! It is two steps, and each exists for a measured reason:
//!
//! 1. **Cluster runs into lines by baseline** (tolerance
//!    [`DEFAULT_BASELINE_TOLERANCE_PT`]). The document family prints a scene
//!    number 1.0–1.3 pt off its heading's baseline while consecutive lines are
//!    ~12 pt apart, so the window joins a number to its line and nothing else.
//! 2. **Split a line into cells at wide gaps, then merge cells vertically into
//!    blocks.** A page is not a stream of lines: the shooting schedule's grid
//!    row (`299.9  I/T  1:20  KLINIKUM / EINGANG / ÄRZTEZIMMER  9, 12, 15, 18`)
//!    is five columns on ONE baseline, and its description cell (`1`) sits
//!    directly under the scene reference inside the same column. Emitting one
//!    block per visual line would put every column of a row into one block and
//!    every continuation into the next row's block, so the column-aware
//!    consumers in `core` (the scene index's number/heading columns, the
//!    schedule's reference/location/cast columns) could not read either.
//!
//! Both steps are geometric and deliberately conservative: the gap threshold is
//! relative to the font size, the vertical merge only joins lines of the SAME
//! band (so running headers never merge into body prose) that share a column,
//! and nothing is inferred about a page's semantics.
//!
//! Three invariants worth stating, because each one is load-bearing:
//!
//! * **The coordinate frame is converted, not reinterpreted.** `TextItem`
//!   coordinates are PDF points with the origin at the box's **lower-left**
//!   corner and `y` growing upward (pdf-inspector's `PositionFrame::Sheet`);
//!   the IR is top-left/downward. A box fed to
//!   [`NormalizedBBox::from_page_points`](breakdown_core::ai::NormalizedBBox)
//!   without the flip puts the running header in the footer band and vice
//!   versa, which silently changes which lines count as page furniture.
//! * **Page boxes come from `hayro-syntax`, never from the item extents.** The
//!   text API does not expose page dimensions, and a page-relative box derived
//!   from where the text happens to sit moves every band threshold. The one
//!   exception is a page whose text is **predominantly rotated**: the text API
//!   turns such a page so its dominant runs read left-to-right and reports the
//!   items in that turned frame, so its box is turned with it (see
//!   [`turned_page_box`]). Rendering is never normalised against this box —
//!   `hayro` draws the page a viewer shows, with its own `/Rotate` applied.
//! * **The engine call is bounded by a timeout, not only by size.** A parse is
//!   CPU-bound work on a blocking thread; a pathological document would hold an
//!   import job, its lease and its concurrency permit for as long as it runs.
//!   The `spawn_blocking` task itself cannot be cancelled — on expiry the caller
//!   is released with an error while the thread finishes its work in the
//!   background, which is the documented cost of dropping the subprocess
//!   `kill()` the old adapter had.
//! * **Text is assembled, never cleaned.** The adapter joins the runs of one
//!   line and drops painter's-order duplicates; it does not case-fold, re-space
//!   or de-hyphenate. `normalize_kerning` and the verbatim `source_quote`
//!   grounding downstream rely on the text being the document's text.

use std::sync::Arc;
use std::time::Duration;

use breakdown_core::ai::{
    BlockKind, DocumentStructureExtractor, ExtractionOptions, NormalizedBBox, PageTextLayer,
    RenderOptions, RenderedPage, StructuredDocument, StructuredPage,
};
use breakdown_core::error::DomainError;

/// Stable identifier of the pure-Rust algorithm (ADR-041 `D7`). It enters the
/// `#871` chunk fingerprint, so selecting this adapter after a Poppler run
/// restarts a partially extracted document at chunk `0` instead of splicing
/// chunks cut by two different engines.
pub const PDF_INSPECTOR_PARSER_FINGERPRINT: &str = "pdf-inspector-v1";

/// Default ceiling on the text items one document may produce.
///
/// The subprocess bounds (`max_output_bytes`, `timeout`) have no meaning for an
/// in-process engine; the item ceiling is the honest analogue: a 100-page
/// broadcast script measures ~4 400 items, so 250 000 is two orders of
/// magnitude of headroom and still bounds an adversarial document.
pub const DEFAULT_MAX_ITEMS: usize = 250_000;

/// Default ceiling on pages. Also the renderer's bound: a page number outside
/// `1..=max_pages` is answered from the document's own page list, never by
/// rasterising whatever the caller asked for.
pub const DEFAULT_MAX_PAGES: u32 = 2_048;

/// Default baseline tolerance, in PDF points, for grouping text runs into one
/// line.
///
/// The observed broadcast layout puts a scene number and its heading **1.0–1.3
/// pt** apart on the same visual line while consecutive lines are ~12 pt apart,
/// so a 2 pt window joins the number to its heading and nothing else. Grouping
/// is deliberately geometric and not "same y exactly": the runs of one line are
/// printed by different text operators and rarely share a baseline to the
/// thousandth of a point.
pub const DEFAULT_BASELINE_TOLERANCE_PT: f32 = 2.0;

/// Horizontal gap, in multiples of the font size, at which a line is split into
/// cells.
///
/// Measured on the corpus: a table cell gap is 1.96 em (the schedule's scene
/// reference to its `I/T` column), a word gap inside a run is well under 1 em,
/// and a scene number printed beside its heading is 2.4 em. 1.5 em therefore
/// separates columns without tearing words apart.
pub const DEFAULT_CELL_GAP_EM: f32 = 1.5;

/// Nominal descender depth, in multiples of the font size, added below a run's
/// baseline to get its visual box.
///
/// `pdf-inspector` reports `y` as the BASELINE and `height` as the em size; the
/// glyphs reach a descent below that baseline. Poppler's boxes covered
/// `[baseline − 0.78 em, baseline + 0.21 em]`, and the IR's band constants
/// ([`HEADER_BAND_MAX_Y1`](breakdown_core::ai::HEADER_BAND_MAX_Y1) /
/// [`FOOTER_BAND_MIN_Y0`](breakdown_core::ai::FOOTER_BAND_MIN_Y0)) were
/// calibrated against exactly that box. A baseline-anchored box without the
/// descent would shave ~0.2 em off the bottom edge of every line, which is
/// enough to flip a line that sits at the top of the page across the 0.09 header
/// threshold — measured on the shooting schedule, whose `1. Drehtag` banner sits
/// 0.001 above it and was then stripped as page furniture, losing day 1 of a
/// 16-day schedule. The constant is therefore part of the geometry contract, not
/// a fudge factor.
pub const DESCENT_EM: f32 = 0.2;

/// Vertical gap, in multiples of the line height, up to which two cells of the
/// same column belong to one block.
///
/// A continuation line sits almost on its predecessor's baseline (the observed
/// schedule description cell starts 4.2 pt below an 8.4 pt line, i.e. 0.5×),
/// while two table rows are a full line height apart (12 pt for a 12 pt line).
pub const DEFAULT_LINE_MERGE_EM: f32 = 0.6;

/// Default timeout, in seconds, for one engine call (parse or render).
///
/// The in-process analogue of the timeout the retired Poppler adapter passed to
/// `run_bounded`, and the same default as
/// [`AiImportBounds::request_timeout_secs`](breakdown_core::ai::AiImportBounds):
/// the corpus' 94-page script parses in ~130 ms in release, so this is three
/// orders of magnitude of headroom while still bounding a pathological
/// document. `ConfiguredDocumentExtractor` overrides it with the configured
/// bound.
pub const DEFAULT_ENGINE_TIMEOUT_SECS: u64 = 120;

/// Left-edge tolerance, in PDF points, for the painter's-order containment test.
///
/// Two runs only count as "the same run painted twice" when their left edges are
/// this close (the corpus' repeats are exact, the nested `Blo` / `Block 098` /
/// `ck 098` header starts share one edge) — a run that merely overlaps a
/// neighbour is kept, because dropping it could lose glyphs the other run does
/// not carry.
const CONTAINMENT_TOLERANCE_PT: f32 = 0.1;

/// Upper bound on one rendered page in pixels (`width * height`).
///
/// Enforced **before** the pixmap is allocated: `hayro` sizes its render target
/// from the page box and the DPI alone, so a pathological page would reserve
/// gigabytes before the PNG byte ceiling could ever be checked. 64 MPix is a
/// 150-dpi A0 sheet (≈ 5 000 × 7 000 px) — far beyond any document a costume
/// department imports.
pub const MAX_RENDER_PIXELS: u64 = 64 * 1024 * 1024;

/// Pure-Rust document engine: text + geometry from `pdf-inspector`, page images
/// from `hayro`. PDF bytes travel by reference through the whole call — nothing
/// is written to disk, and no document is persisted anywhere.
///
/// `Copy` on purpose, like the adapters it replaces: it is a handful of machine
/// words of configuration held **by value**. Never wrap it in an `Arc` — there is
/// no shared state to share.
#[derive(Clone, Copy, Debug)]
pub struct PdfInspectorExtractor {
    /// Ceiling on the text items of one document.
    pub max_items: usize,
    /// Ceiling on the pages of one document (and the render page range).
    pub max_pages: u32,
    /// Baseline tolerance for the item → line assembly, in PDF points.
    pub baseline_tolerance_pt: f32,
    /// Timeout for one engine call: the [`Self::extract`] parse and every
    /// [`Self::render_page`] render. The blocking thread cannot be cancelled, so
    /// an expiry releases the caller (job, lease, permit) while the parse runs to
    /// completion in the background — see the module documentation.
    pub request_timeout: Duration,
}

impl Default for PdfInspectorExtractor {
    fn default() -> Self {
        Self {
            max_items: DEFAULT_MAX_ITEMS,
            max_pages: DEFAULT_MAX_PAGES,
            baseline_tolerance_pt: DEFAULT_BASELINE_TOLERANCE_PT,
            request_timeout: Duration::from_secs(DEFAULT_ENGINE_TIMEOUT_SECS),
        }
    }
}

impl PdfInspectorExtractor {
    #[must_use]
    pub const fn new(max_items: usize, max_pages: u32, baseline_tolerance_pt: f32) -> Self {
        Self {
            max_items,
            max_pages,
            baseline_tolerance_pt,
            request_timeout: Duration::from_secs(DEFAULT_ENGINE_TIMEOUT_SECS),
        }
    }

    /// Use `timeout` for one engine call.
    #[must_use]
    pub const fn with_request_timeout(self, timeout: Duration) -> Self {
        Self {
            request_timeout: timeout,
            ..self
        }
    }
}

impl DocumentStructureExtractor for PdfInspectorExtractor {
    fn parser_fingerprint(&self) -> &'static str {
        PDF_INSPECTOR_PARSER_FINGERPRINT
    }

    async fn extract(
        &self,
        bytes: &[u8],
        _options: ExtractionOptions,
    ) -> Result<StructuredDocument, DomainError> {
        if bytes.is_empty() {
            return Err(DomainError::validation("PDF document must not be empty"));
        }
        let config = *self;
        // One copy per call, shared by both engines inside the blocking task:
        // parsing and rasterising are CPU-bound, and doing them on the async
        // executor would stall every other import job on this runtime.
        let owned: Arc<[u8]> = Arc::from(bytes);
        let pages = run_blocking(owned, self.request_timeout, move |bytes| {
            assemble_document(bytes, config)
        })
        .await?;
        Ok(StructuredDocument::new(
            PDF_INSPECTOR_PARSER_FINGERPRINT,
            pages,
        ))
    }

    async fn render_page(
        &self,
        bytes: &[u8],
        page_number: u32,
        options: RenderOptions,
    ) -> Result<RenderedPage, DomainError> {
        if bytes.is_empty() {
            return Err(DomainError::validation("PDF document must not be empty"));
        }
        if page_number == 0 {
            return Err(DomainError::validation(
                "page numbers are 1-based; page 0 cannot be rendered",
            ));
        }
        if page_number > self.max_pages {
            return Err(DomainError::validation(format!(
                "page {page_number} is outside the configured page ceiling ({})",
                self.max_pages
            )));
        }
        let max_pages = self.max_pages;
        let owned: Arc<[u8]> = Arc::from(bytes);
        let png_bytes = run_blocking(owned, self.request_timeout, move |bytes| {
            render_page_png(bytes, page_number, options, max_pages)
        })
        .await?;
        Ok(RenderedPage::new(page_number, png_bytes))
    }
}

/// Run one CPU-bound engine call off the async executor, bounded by `timeout`.
///
/// `spawn_blocking` rather than `block_in_place`: the import workers run on a
/// multi-thread runtime, but the corpus harness and unit tests drive them from
/// a **current-thread** runtime, where `block_in_place` panics.
///
/// The deadline is the in-process replacement for the timeout the retired
/// Poppler adapter passed to `run_bounded`, and it is deliberately on **this**
/// side of the boundary: without it a pathological document holds the import
/// job, its lease and its concurrency permit for as long as the parse runs, and a
/// saturated permit ceiling stalls every other import.
///
/// **A timeout releases the caller, not the CPU.** A blocking task cannot be
/// cancelled; the spawned thread runs the parse to completion after the caller
/// has been answered, and the result is dropped. That is the one behavioural
/// regression against the subprocess adapter, which could `kill()` the child —
/// and it is why the size ceilings ([`DEFAULT_MAX_ITEMS`],
/// [`DEFAULT_MAX_PAGES`], [`MAX_RENDER_PIXELS`]) stay in place: they bound the
/// work itself, the deadline bounds only our waiting for it.
///
/// The error is a `ValidationError` (permanent) like the old timeout: a parse
/// that cannot finish in the configured window will not finish on a retry
/// either, so failing the job is more honest than re-queueing it.
async fn run_blocking<T, F>(bytes: Arc<[u8]>, timeout: Duration, work: F) -> Result<T, DomainError>
where
    F: FnOnce(&[u8]) -> Result<T, DomainError> + Send + 'static,
    T: Send + 'static,
{
    let task = tokio::task::spawn_blocking(move || work(&bytes));
    let joined = tokio::time::timeout(timeout, task)
        .await
        .map_err(|_elapsed| {
            DomainError::validation(format!(
                "the document engine did not finish within {} seconds",
                timeout.as_secs()
            ))
        })?;
    joined.map_err(|error| {
        DomainError::service_unavailable(format!(
            "the document engine task did not run to completion: {error}"
        ))
    })?
}

/// Assemble the whole document: page boxes, per-page classification and the
/// item → line assembly.
fn assemble_document(
    bytes: &[u8],
    config: PdfInspectorExtractor,
) -> Result<Vec<StructuredPage>, DomainError> {
    let (items, rotations) = pdf_inspector::extract_text_with_positions_and_rotations_mem(bytes)
        .map_err(|error| {
            DomainError::validation(format!(
                "pdf-inspector could not read the document: {error}"
            ))
        })?;
    let page_boxes = page_boxes(bytes, config.max_pages)?;
    let image_only = image_only_pages(bytes)?;
    if items.len() > config.max_items {
        return Err(DomainError::validation(format!(
            "the document produces more than {} text items",
            config.max_items
        )));
    }
    let mut page_items: Vec<Vec<&pdf_inspector::TextItem>> = vec![Vec::new(); page_boxes.len()];
    for item in &items {
        // A page number outside the document is engine noise (a truncated page
        // tree); the page boxes are authoritative for what the document has.
        let Some(slot) = usize::try_from(item.page)
            .ok()
            .and_then(|page| page.checked_sub(1))
            .and_then(|index| page_items.get_mut(index))
        else {
            continue;
        };
        slot.push(item);
    }

    let mut pages = Vec::with_capacity(page_boxes.len());
    for (index, (width_pt, height_pt)) in page_boxes.into_iter().enumerate() {
        let page_number = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
        // The items of a predominantly rotated page live in the TURNED frame, so
        // its box has to be turned with them or every band threshold moves.
        let (width_pt, height_pt) =
            turned_page_box(width_pt, height_pt, rotations.get(&page_number).copied());
        let text_layer = if image_only.contains(&page_number) {
            PageTextLayer::ImageOnly
        } else {
            PageTextLayer::Text
        };
        let mut page =
            StructuredPage::new(page_number, width_pt, height_pt).with_text_layer(text_layer);
        // A page without a text layer is not read at all: feeding an engine's
        // guess at garbled glyphs into the deterministic pass is exactly what
        // the vision fallback exists to avoid.
        if text_layer.has_text() {
            for block in assemble_blocks(
                &page_items[index],
                width_pt,
                height_pt,
                config.baseline_tolerance_pt,
            ) {
                let bbox = block.bbox(width_pt, height_pt);
                let kind = page_furniture_kind(bbox);
                page.push_block(kind, bbox, block.text());
            }
        }
        pages.push(page);
    }

    if pages.is_empty() {
        return Err(DomainError::validation("the document has no page"));
    }
    Ok(pages)
}

/// The band a block sits in, from its geometry alone.
///
/// `pdf-inspector` carries no page semantics (no tags, no table markup), so a
/// block in the top band is a running header, one in the bottom band a footer
/// and everything else a paragraph. `Table`/`ListItem` are never invented from
/// geometry — that would be a guess presented as a fact.
fn page_furniture_kind(bbox: NormalizedBBox) -> BlockKind {
    if bbox.is_header_band() {
        BlockKind::PageHeader
    } else if bbox.is_footer_band() {
        BlockKind::PageFooter
    } else {
        BlockKind::Paragraph
    }
}

/// The (width, height) of every page, in PDF points, from `hayro-syntax`.
///
/// `base_dimensions` is the visible page box (`CropBox ∩ MediaBox`) without the
/// page's `/Rotate` applied. For an upright page that is exactly the box
/// `pdf-inspector` reports its positioned items against (`PositionFrame::Sheet`);
/// for a page whose text is predominantly rotated the text API turns the page so
/// its dominant runs read left-to-right, and [`turned_page_box`] applies the same
/// turn to the box.
fn page_boxes(bytes: &[u8], max_pages: u32) -> Result<Vec<(f32, f32)>, DomainError> {
    let pdf = hayro::hayro_syntax::Pdf::new(Arc::new(bytes.to_vec())).map_err(|error| {
        DomainError::validation(format!("hayro could not read the document: {error:?}"))
    })?;
    let pages = pdf.pages();
    let count = u32::try_from(pages.len()).unwrap_or(u32::MAX);
    if count > max_pages {
        return Err(DomainError::validation(format!(
            "the document has {count} pages, above the configured ceiling of {max_pages}"
        )));
    }
    Ok(pages
        .iter()
        .map(hayro::hayro_syntax::page::Page::base_dimensions)
        .collect())
}

/// The page box the positioned items of `page` are expressed in.
///
/// `pdf-inspector`'s [`PositionFrame::Sheet`](pdf_inspector::PositionFrame) is the
/// visible page box **unrotated for an upright page**, but a page whose text is
/// predominantly rotated is re-based so its dominant runs read left-to-right:
/// the items' extents then swap (`(x, y) → (y, -x)`), so a 595×842 page reports
/// its runs in an 842×595 frame. Normalising those items against the unturned
/// box would put the running header in the footer band and vice versa.
///
/// `rotation` is `None` for a page absent from
/// [`extract_text_with_positions_and_rotations_mem`](pdf_inspector::extract_text_with_positions_and_rotations_mem)'s
/// map, which upstream documents as upright.
///
/// Rendering is untouched by this: `hayro` draws the page a viewer shows (its own
/// `/Rotate` applied), and a render is never normalised against this box.
fn turned_page_box(
    width_pt: f32,
    height_pt: f32,
    rotation: Option<pdf_inspector::PageRotation>,
) -> (f32, f32) {
    match rotation {
        None | Some(pdf_inspector::PageRotation::Upright) => (width_pt, height_pt),
        Some(pdf_inspector::PageRotation::Ccw | pdf_inspector::PageRotation::Cw) => {
            (height_pt, width_pt)
        }
    }
}

/// The 1-based page numbers whose source carries no usable text layer.
///
/// `pdf-inspector`'s detector is asked for a **full** scan (`ScanStrategy::Full`)
/// rather than the default sample of eight pages: the verdict decides per page
/// whether the deterministic pass may read it, and a sampled verdict would
/// report "text" for a page nobody looked at.
fn image_only_pages(bytes: &[u8]) -> Result<Vec<u32>, DomainError> {
    let detection = pdf_inspector::detect_pdf_type_mem_with_config(
        bytes,
        pdf_inspector::DetectionConfig {
            strategy: pdf_inspector::ScanStrategy::Full,
            ..Default::default()
        },
    )
    .map_err(|error| {
        DomainError::validation(format!(
            "pdf-inspector could not classify the document: {error}"
        ))
    })?;
    Ok(detection.pages_needing_ocr)
}

/// One cell of a page: a run of text that belongs to one column, in PDF points
/// with `y` still growing **up**.
#[derive(Debug, Clone, PartialEq)]
struct Cell {
    /// Left edge.
    x0: f32,
    /// Right edge.
    x1: f32,
    /// Baseline (bottom edge of the glyph band).
    y_baseline: f32,
    /// Top edge of the glyph band.
    y_top: f32,
    /// Height of the glyph band, i.e. the line height.
    height: f32,
    /// The cell's text, verbatim.
    text: String,
}

impl Cell {
    /// The lower edge of the cell's VISUAL box: the baseline minus the nominal
    /// descent (see [`DESCENT_EM`]).
    fn y_bottom(&self) -> f32 {
        self.y_baseline - self.height.max(0.0) * DESCENT_EM
    }

    /// The cell's box in the IR's top-left/downward frame, normalised against
    /// the page.
    fn bbox(&self, width_pt: f32, height_pt: f32) -> NormalizedBBox {
        NormalizedBBox::from_page_points(
            self.x0,
            height_pt - self.y_top,
            self.x1,
            height_pt - self.y_bottom(),
            width_pt,
            height_pt,
        )
    }

    /// The band this cell sits in, as the IR defines it.
    fn band(&self, width_pt: f32, height_pt: f32) -> BlockKind {
        page_furniture_kind(self.bbox(width_pt, height_pt))
    }
}

/// One block of a page: the cells that belong together, top to bottom.
#[derive(Debug, Clone, PartialEq)]
struct CellBlock {
    cells: Vec<Cell>,
}

impl CellBlock {
    fn new(cell: Cell) -> Self {
        Self { cells: vec![cell] }
    }

    /// The union box of the block's cells, in normalised IR coordinates.
    fn bbox(&self, width_pt: f32, height_pt: f32) -> NormalizedBBox {
        let (x0, x1, y_bottom, y_top) = self.extent();
        NormalizedBBox::from_page_points(
            x0,
            height_pt - y_top,
            x1,
            height_pt - y_bottom,
            width_pt,
            height_pt,
        )
    }

    /// `(x0, x1, lowest bottom edge, highest top edge)` over the block's cells.
    fn extent(&self) -> (f32, f32, f32, f32) {
        let mut x0 = f32::INFINITY;
        let mut x1 = f32::NEG_INFINITY;
        let mut y_bottom = f32::INFINITY;
        let mut y_top = f32::NEG_INFINITY;
        for cell in &self.cells {
            x0 = x0.min(cell.x0);
            x1 = x1.max(cell.x1);
            y_bottom = y_bottom.min(cell.y_bottom());
            y_top = y_top.max(cell.y_top);
        }
        (x0, x1, y_bottom, y_top)
    }

    /// The last cell of the block (the one lowest on the page).
    fn last(&self) -> Option<&Cell> {
        self.cells.last()
    }

    /// The block's text: its cells `\n`-joined, in reading order.
    fn text(&self) -> String {
        self.cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether `cell` continues this block.
    ///
    /// Three conditions, all necessary:
    ///
    /// * **Same band.** A running header must never merge into body prose, even
    ///   when it sits directly above the first body line in the same column.
    /// * **Same column.** The cell overlaps the block's horizontal extent by at
    ///   least half of the narrower box, so a two-column row cannot fold its
    ///   right column into its left one.
    /// * **Tight.** The vertical gap is below
    ///   [`DEFAULT_LINE_MERGE_EM`] line heights. A continuation line touches its
    ///   predecessor; the next table row starts a full line height below.
    ///
    /// The gap is an analytic comparison of the two boxes — no wall-clock, no
    /// rounding to a grid.
    fn continues(&self, cell: &Cell, width_pt: f32, height_pt: f32) -> bool {
        let Some(last) = self.last() else {
            return false;
        };
        if last.band(width_pt, height_pt) != cell.band(width_pt, height_pt) {
            return false;
        }
        let (block_x0, block_x1, _, _) = self.extent();
        let overlap = block_x1.min(cell.x1) - block_x0.max(cell.x0);
        let narrower = (block_x1 - block_x0).min(cell.x1 - cell.x0);
        if overlap <= 0.0 || overlap < narrower * 0.5 {
            return false;
        }
        let gap = last.y_baseline - cell.y_top;
        let limit = last.height.max(1.0) * DEFAULT_LINE_MERGE_EM;
        // A cell that is not below the last one (same or higher baseline) is not
        // a continuation of it — that shape is two columns on one line, which the
        // cell split already separated.
        cell.y_baseline < last.y_baseline && gap <= limit
    }
}

/// Assemble one page's blocks: cluster runs into lines, split each line into
/// cells at wide gaps, then merge cells vertically.
fn assemble_blocks(
    items: &[&pdf_inspector::TextItem],
    width_pt: f32,
    height_pt: f32,
    tolerance: f32,
) -> Vec<CellBlock> {
    let mut cells: Vec<Cell> = Vec::new();
    for line in group_lines(items, tolerance) {
        cells.extend(split_cells(&line));
    }
    cells.sort_by(|left, right| {
        // Reading order: top of the page first (the sheet frame counts `y` up),
        // then left to right.
        right
            .y_top
            .total_cmp(&left.y_top)
            .then_with(|| left.x0.total_cmp(&right.x0))
    });

    let mut blocks: Vec<CellBlock> = Vec::new();
    for cell in cells {
        // Newest block first: a continuation belongs to the nearest block above
        // it, not to an older block of the same column.
        let target = blocks
            .iter()
            .rposition(|block| block.continues(&cell, width_pt, height_pt));
        match target {
            Some(index) => blocks[index].cells.push(cell),
            None => blocks.push(CellBlock::new(cell)),
        }
    }

    // Reading order for the IR: by the block's top edge, then by its left edge.
    // This is what the line scanning downstream (`zoned_lines`) walks.
    blocks.sort_by(|left, right| {
        let (left_x0, _, _, left_top) = left.extent();
        let (right_x0, _, _, right_top) = right.extent();
        right_top
            .total_cmp(&left_top)
            .then_with(|| left_x0.total_cmp(&right_x0))
    });
    blocks
}

/// One line of a page: the runs that share a baseline, in `x` order, before the
/// line is cut into cells. Kept as its own value so the "which runs are one
/// line" question and the "which columns does the line have" question stay
/// separately testable.
#[derive(Debug, Clone, PartialEq)]
struct RawLine {
    items: Vec<RawRun>,
}

/// One text run of a [`RawLine`], in PDF points with `y` growing **up**.
#[derive(Debug, Clone, PartialEq)]
struct RawRun {
    x: f32,
    width: f32,
    y_baseline: f32,
    y_top: f32,
    font_size: f32,
    /// The run's text started with whitespace the engine carried.
    leading_space: bool,
    /// The run's text ended with whitespace the engine carried. The run's
    /// advance covers that space, so the geometric gap to the next run is zero
    /// and the text is the only witness of the word boundary.
    trailing_space: bool,
    text: String,
}

/// Whether a space belongs between two adjacent runs of one line.
///
/// Two witnesses, because neither is sufficient: the **text** the engine
/// carried (`leading_space`/`trailing_space` — a run's advance includes its
/// trailing space, so the gap after it is zero) and the **geometry** (a gap wider
/// than 0.2 em is a word boundary; narrower is a torn word such as `Le`+`yla` or
/// `geb`+`oren`, which `normalize_kerning` resolves downstream). `cell_end` is
/// the right edge the text already reaches, which is the run's own edge for a
/// line-level join.
fn needs_space(previous: &RawRun, next: &RawRun, cell_end: f32) -> bool {
    previous.trailing_space
        || next.leading_space
        || next.x - cell_end > next.font_size.max(1.0) * 0.2
}

impl RawLine {
    /// The line's runs joined into one string.
    ///
    /// Test-only: production reads the runs through [`split_cells`], which keeps
    /// the columns apart. The line-level join is still what `group_lines`
    /// promises, so its word-boundary rule deserves its own assertions.
    #[cfg(test)]
    fn text(&self) -> String {
        let mut text = String::new();
        let mut previous: Option<&RawRun> = None;
        for run in &self.items {
            if let Some(previous) = previous
                && needs_space(previous, run, previous.x + previous.width)
            {
                text.push(' ');
            }
            text.push_str(&run.text);
            previous = Some(run);
        }
        text
    }
}

/// Group one page's text runs into lines: cluster by baseline, order by `x`,
/// drop painter's-order overlaps.
///
/// The clustering is a single sorted pass — `y` descending (the sheet origin is
/// the bottom-left, so descending `y` is top-of-page first) with a
/// [`tolerance`](PdfInspectorExtractor::baseline_tolerance_pt) window. Sorting
/// by baseline rather than by the box's bottom edge is what makes a run with a
/// larger font size keep its line: the observed documents mix 8 pt page
/// furniture with 12 pt body text on the same visual row.
fn group_lines(items: &[&pdf_inspector::TextItem], tolerance: f32) -> Vec<RawLine> {
    let mut ordered: Vec<&pdf_inspector::TextItem> = items
        .iter()
        .copied()
        .filter(|item| !item.text.trim().is_empty())
        .collect();
    ordered.sort_by(|left, right| {
        right
            .y
            .partial_cmp(&left.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                left.x
                    .partial_cmp(&right.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut lines: Vec<RawLine> = Vec::new();
    let mut current: Vec<&pdf_inspector::TextItem> = Vec::new();
    let mut baseline = f32::NEG_INFINITY;
    for item in ordered {
        let same_line =
            item.y.is_finite() && baseline.is_finite() && (baseline - item.y).abs() <= tolerance;
        if !item.y.is_finite() {
            // A non-finite coordinate cannot be clustered; it becomes a line of
            // its own rather than absorbing its neighbours into one.
            if let Some(line) = join_line(&mut current) {
                lines.push(line);
            }
            current.clear();
            baseline = f32::NEG_INFINITY;
            if let Some(line) = join_line(&mut vec![item]) {
                lines.push(line);
            }
            continue;
        }
        if !same_line && !current.is_empty() {
            if let Some(line) = join_line(&mut current) {
                lines.push(line);
            }
            current.clear();
            baseline = f32::NEG_INFINITY;
        }
        if current.is_empty() {
            baseline = item.y;
        }
        current.push(item);
    }
    if let Some(line) = join_line(&mut current) {
        lines.push(line);
    }
    lines
}

/// Join one cluster of runs into a [`RawLine`], dropping the runs an earlier one
/// already covers.
///
/// Painter's order shows up in two shapes, both observed on the corpus:
/// **exact repeats** (`Ep.: 292/1` is printed twice on page 11) and **nested
/// runs** (the running header paints `Blo`, then `Block 098`, then `ck 098` over
/// the same stretch). Keeping either would duplicate text inside a block, so a
/// run whose horizontal extent is already covered is skipped — it contributes no
/// glyph the line does not already carry.
fn join_line(items: &mut Vec<&pdf_inspector::TextItem>) -> Option<RawLine> {
    if items.is_empty() {
        return None;
    }
    items.sort_by(|left, right| {
        left.x
            .partial_cmp(&right.x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                // Wider first within one `x`: the covering run is the one that
                // survives the containment check below.
                right
                    .width
                    .partial_cmp(&left.width)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    // One pass with a running right edge, not a search over every kept run. The
    // sort above is by `x`, so every kept run starts at or before this one: a run
    // is covered exactly when some kept run reaches at least as far right, which
    // the widest edge seen so far answers. Scanning `kept` per run instead is
    // quadratic — 100 000 runs on one baseline (well below `DEFAULT_MAX_ITEMS`)
    // would cost ~5·10⁹ comparisons inside one import job.
    let mut kept: Vec<&pdf_inspector::TextItem> = Vec::with_capacity(items.len());
    let mut widest_end = f32::NEG_INFINITY;
    for item in items.iter().copied() {
        if !item.x.is_finite() || !item.width.is_finite() || item.width < 0.0 {
            continue;
        }
        let end = item.x + item.width;
        if end <= widest_end + CONTAINMENT_TOLERANCE_PT {
            // Covered by an earlier run of this line.
            continue;
        }
        widest_end = if widest_end.is_finite() {
            widest_end.max(end)
        } else {
            end
        };
        kept.push(item);
    }

    let mut runs: Vec<RawRun> = Vec::with_capacity(kept.len());
    for item in kept {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        // The engine keeps a separating space in the run's TEXT and leaves the
        // box alone so the gap stays measurable (upstream `PendingSpace`). Trim
        // the text for assembly, but remember the boundary: a run's advance
        // includes its trailing space, so the next run starts at a zero gap and
        // `"Leyla "` + `"Sherbaz"` would otherwise be joined as `LeylaSherbaz`.
        runs.push(RawRun {
            x: item.x,
            width: item.width,
            y_baseline: item.y,
            y_top: item.y + item.height.abs(),
            font_size: item.font_size.abs(),
            leading_space: item.text.starts_with(char::is_whitespace),
            trailing_space: item.text.ends_with(char::is_whitespace),
            text: text.to_owned(),
        });
    }
    if runs.is_empty() {
        return None;
    }
    runs.sort_by(|left, right| left.x.total_cmp(&right.x));
    Some(RawLine { items: runs })
}

/// Cut one line into cells at gaps wider than
/// [`DEFAULT_CELL_GAP_EM`] times the run's font size.
fn split_cells(line: &RawLine) -> Vec<Cell> {
    let mut cells: Vec<Cell> = Vec::new();
    let mut previous: Option<&RawRun> = None;
    for run in &line.items {
        let limit = run.font_size.max(1.0) * DEFAULT_CELL_GAP_EM;
        let continues = cells.last().is_some_and(|cell| run.x - cell.x1 <= limit);
        if continues && let Some(cell) = cells.last_mut() {
            // Same cell: one word boundary, never a torn word — the same rule
            // [`RawLine::text`] states, from the same helper.
            if previous.is_some_and(|previous| needs_space(previous, run, cell.x1)) {
                cell.text.push(' ');
            }
            cell.text.push_str(&run.text);
            cell.x1 = cell.x1.max(run.x + run.width);
            cell.y_baseline = cell.y_baseline.min(run.y_baseline);
            cell.y_top = cell.y_top.max(run.y_top);
            cell.height = cell.height.max(run.font_size.abs());
            previous = Some(run);
            continue;
        }
        cells.push(Cell {
            x0: run.x,
            x1: run.x + run.width,
            y_baseline: run.y_baseline,
            y_top: run.y_top,
            height: run.font_size.abs(),
            text: run.text.clone(),
        });
        previous = Some(run);
    }
    cells
}

/// Rasterise exactly one page with `hayro` and encode it as PNG.
///
/// The output is a PNG, not raw RGBA: one 150-dpi A4 page is 8.69 MB of raw
/// pixels — above [`DEFAULT_MAX_RENDER_BYTES`](breakdown_core::ai::DEFAULT_MAX_RENDER_BYTES) —
/// while the same page encodes to a few hundred KiB. The byte ceiling is
/// therefore enforced **after** encoding, which is the size the caller (and the
/// vision provider) actually pays for. The white background is the same one a
/// viewer paints; a transparent page would encode as RGBA and reach the model
/// as an unreadable silhouette.
fn render_page_png(
    bytes: &[u8],
    page_number: u32,
    options: RenderOptions,
    max_pages: u32,
) -> Result<Vec<u8>, DomainError> {
    let pdf = hayro::hayro_syntax::Pdf::new(Arc::new(bytes.to_vec())).map_err(|error| {
        DomainError::validation(format!("hayro could not read the document: {error:?}"))
    })?;
    let pages = pdf.pages();
    let count = u32::try_from(pages.len()).unwrap_or(u32::MAX);
    if count > max_pages {
        return Err(DomainError::validation(format!(
            "the document has {count} pages, above the configured ceiling of {max_pages}"
        )));
    }
    let index = usize::try_from(page_number.saturating_sub(1)).unwrap_or(usize::MAX);
    let Some(page) = pages.get(index) else {
        return Err(DomainError::validation(format!(
            "page {page_number} does not exist; the document has {count} page(s)"
        )));
    };
    let scale = f32::from(options.target_dpi) / 72.0;
    let (width_pt, height_pt) = page.render_dimensions();
    let pixels = f64::from(width_pt) * f64::from(scale) * f64::from(height_pt) * f64::from(scale);
    if !pixels.is_finite() || pixels < 1.0 {
        return Err(DomainError::validation(format!(
            "page {page_number} has no renderable area"
        )));
    }
    if pixels > MAX_RENDER_PIXELS as f64 {
        return Err(DomainError::validation(format!(
            "page {page_number} at {} dpi is {:.1} Mpix, above the {} Mpix render ceiling",
            options.target_dpi,
            pixels / 1_000_000.0,
            MAX_RENDER_PIXELS / 1_000_000
        )));
    }

    let cache = hayro::RenderCache::new();
    let pixmap = hayro::render(
        page,
        &cache,
        &hayro::hayro_interpret::InterpreterSettings::default(),
        &hayro::RenderSettings::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let png_bytes = pixmap.into_png().map_err(|error| {
        DomainError::service_unavailable(format!(
            "could not encode page {page_number} as PNG: {error}"
        ))
    })?;
    if png_bytes.len() > options.max_bytes {
        return Err(DomainError::validation(format!(
            "page {page_number} encodes to {} bytes, above the {} byte render ceiling",
            png_bytes.len(),
            options.max_bytes
        )));
    }
    Ok(png_bytes)
}

#[cfg(test)]
#[path = "pdf_inspector_tests.rs"]
mod pdf_inspector_tests;
