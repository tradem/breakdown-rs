// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::document::{BlockKind, StructuredDocument, StructuredPage};
use crate::ai::preview::schedule_spatial::{
    extract_spatial_legend_entries, extract_spatial_schedule_rows,
};
use crate::ai::preview::types::DraftOutfitCandidate;
use crate::shared::BlockId;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Why the reviewer is shown an uncertainty.
///
/// The distinction is what the apply gate turns on. It did not exist before the
/// costume work: the gate blocked a whole preview on *any* uncertainty, which is
/// right for a field the model could not read, but would have made a single
/// rejected costume row unappliable for an entire 85-chunk import — with a paid
/// re-import as the only remedy, since a stored preview is immutable and a
/// reviewer has no way to dismiss an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UncertaintyKind {
    /// The extraction could not decide a field with certainty. Blocking: the
    /// value the row would take is genuinely unknown.
    #[default]
    FieldAmbiguity,
    /// A row the server removed — a costume whose quote is not in the supplied
    /// text, or that named a figure the scene does not list. Recorded so the
    /// reviewer sees a *missing entry* instead of concluding the script had no
    /// costuming (design D5), but the data that survived is not uncertain, so it
    /// does not gate the apply.
    DroppedRow,
}

impl UncertaintyKind {
    /// Whether an entry of this kind blocks an apply.
    #[must_use]
    pub fn blocks_apply(self) -> bool {
        matches!(self, Self::FieldAmbiguity)
    }
}

/// Not `Eq`: a gap's [`DraftOutfitCandidate`] list carries `f32` confidences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Uncertainty {
    pub scene_index: usize,
    pub field: String,
    pub note: String,
    pub suggested_value: Option<String>,
    /// `serde(default)` so a preview stored before this field existed keeps
    /// blocking exactly as it did: an absent kind is a `FieldAmbiguity`.
    #[serde(default)]
    pub kind: UncertaintyKind,
    /// Looks the script supports for this gap, in derivation order (OpenSpec
    /// change `ai-import-decision-outfit-continuity`, design D4). Empty for
    /// every uncertainty that is not a wardrobe gap, and for a gap the script
    /// offers no candidate for — an invented option is never presented.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<DraftOutfitCandidate>,
}

/// The reviewer's acknowledgement of ONE blocking uncertainty (issue #663).
///
/// Request-carried by design: a stored preview is an immutable payload blob
/// (content-addressed handle, no update path), so the resolution lives in the
/// apply request next to the other reviewer decisions (`mappings`,
/// `episode_groups`) instead of mutating the preview. Acknowledge semantics:
/// the reviewer confirms the ambiguous (or absent) value is acceptable and the
/// row applies as extracted — `Uncertainty.suggested_value` is display-only;
/// correcting a *wrong* value happens post-apply via normal scene editing.
/// Identifying pair is `(scene_index, field)` — exactly the fields the
/// extraction prompt reports an uncertainty with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UncertaintyAcknowledgement {
    /// The scene the uncertainty is attached to (`Uncertainty.scene_index`).
    pub scene_index: usize,
    /// The field the uncertainty names (`Uncertainty.field`).
    pub field: String,
}

/// Role modifier declared on a shooting-schedule `"ROLLEN"` legend entry
/// (ADR-041 `D5`/`D6`, issue #960).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleRoleModifier {
    #[default]
    None,
    Dummy,
    VoiceOnly,
    ExtraOt,
}

impl ScheduleRoleModifier {
    /// Parse a raw modifier tag from model or legend output.
    #[must_use]
    pub fn parse_tag(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dummy" => Self::Dummy,
            "voice_only" | "voiceonly" | "voice only" | "nur stimme" | "stimme" | "off" => {
                Self::VoiceOnly
            }
            "extra_ot" | "extraot" | "ot" | "o.t." | "o. t." | "off-text" | "komparse"
            | "statist" => Self::ExtraOt,
            _ => Self::None,
        }
    }
}

/// One entry from a shooting schedule's `"ROLLEN"` number legend (e.g.
/// `2 = Ben Ahlbeck`, `150 = Zoe (Dummy)` — ADR-041 `D5`/`D6`, issue #960).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScheduleLegendEntry {
    pub code: String,
    pub character_name: String,
    #[serde(default)]
    pub modifier: ScheduleRoleModifier,
}

/// One resolved cast member on a [`ShootingScheduleRow`], validated against
/// [`ShootingSchedule::cast_legend`] (ADR-041 `D6`, issue #960).
///
/// Strictly additive read-only preview metadata: schedule apply never creates,
/// renames, or reclassifies `Character` aggregates from these entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScheduleCastMember {
    pub code: String,
    pub character_name: String,
    #[serde(default)]
    pub modifier: ScheduleRoleModifier,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ShootingSchedule {
    pub block_id: Option<BlockId>,
    pub rows: Vec<ShootingScheduleRow>,
    /// Optional numeric cast legend (`"ROLLEN"`) keyed by cast code
    /// (`"2"`, `"150"`, `"1040"`). Additive on the wire (`#[serde(default)]`)
    /// so pre-`[P4]` S3 schedule previews deserialize cleanly (issue #960).
    #[serde(default)]
    pub cast_legend: std::collections::BTreeMap<String, ScheduleLegendEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ShootingScheduleRow {
    pub row_ref: String,
    pub scene_number: Option<u32>,
    /// The episode half of a dot-separated `<Episode>.<Scene>` schedule
    /// reference (`"294.10"` → `Some(294)`, plain `"10"` → `None`) — issue
    /// #721. Additive on the wire: previews stored before this field existed
    /// still deserialize.
    #[serde(default)]
    pub episode_number: Option<i32>,
    /// Trailing alphabetic shot suffix on a pick-up/insert reference
    /// (`"300.37N"` → `Some("N")`, `"294.10"` → `None` — issue #960).
    #[serde(default)]
    pub shot_suffix: Option<String>,
    pub shooting_day_label: Option<String>,
    pub date: Option<Date>,
    pub location: Option<String>,
    pub order: Option<u32>,
    /// Hybrid quality score of this row's day assignment (issue #722),
    /// aggregated per `DraftShootingDay` group on the script path. `None`
    /// without a decision model / failed pass. Additive on the wire.
    #[serde(default)]
    pub shooting_day_score: Option<f32>,
    /// Cast references on this row that matched an entry in
    /// [`ShootingSchedule::cast_legend`] (ADR-041 `D6`, issue #960). Unknown
    /// codes are dropped rather than guessed.
    #[serde(default)]
    pub cast_refs: Vec<ScheduleCastMember>,
}

/// The lossless `(episode_number, scene_number, shot_suffix)` split of one
/// schedule scene reference (issues #721, #960).
///
/// Production shooting schedules write scene references as `<Episode>.<Scene>`
/// (`"294.01"`, `"294.10"`, `"03.05"`) or `<Episode>.<Scene><Suffix>` for
/// pick-up/insert shots (`"300.37N"` → `(Some(300), Some(37), Some("N"))`).
/// The split runs on the DOT as integer components — never a float coercion,
/// which read `294.10` as decimal `294.1` and silently turned scene 10 into
/// scene 1. A plain number (`"10"`, `"12A"`) carries no episode. Non-episode
/// production unit codes (`"SB7.2"`, `"T3"`) and unparseable references yield
/// `(None, None, None)` so the row stays honestly in
/// `unmatched_schedule_rows`.
#[must_use]
pub fn parse_schedule_scene_ref(raw: &str) -> (Option<i32>, Option<u32>, Option<String>) {
    let raw = raw.trim();
    if raw.is_empty() {
        return (None, None, None);
    }
    if let Some((episode, scene_part)) = raw.split_once('.') {
        if episode.is_empty()
            || scene_part.is_empty()
            || !episode.bytes().all(|b| b.is_ascii_digit())
        {
            return (None, None, None);
        }
        let digit_len = scene_part.bytes().take_while(u8::is_ascii_digit).count();
        if digit_len == 0 {
            return (None, None, None);
        }
        let (scene_digits, suffix) = scene_part.split_at(digit_len);
        if !suffix.is_empty() && !suffix.bytes().all(|b| b.is_ascii_alphabetic()) {
            return (None, None, None);
        }
        return match (
            episode.parse::<i32>().ok(),
            scene_digits.parse::<u32>().ok(),
        ) {
            (Some(episode), Some(scene)) => {
                let shot_suffix = (!suffix.is_empty()).then(|| suffix.to_owned());
                (Some(episode), Some(scene), shot_suffix)
            }
            // An overflowing component would half-match a wrong scene —
            // the whole reference degrades to unmatched instead.
            _ => (None, None, None),
        };
    }
    let digit_len = raw.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len == 0 {
        return (None, None, None);
    }
    let (scene_digits, suffix) = raw.split_at(digit_len);
    if !suffix.is_empty() && !suffix.bytes().all(|b| b.is_ascii_alphabetic()) {
        return (None, None, None);
    }
    let Some(scene) = scene_digits.parse::<u32>().ok() else {
        return (None, None, None);
    };
    let shot_suffix = (!suffix.is_empty()).then(|| suffix.to_owned());
    (None, Some(scene), shot_suffix)
}

/// Carry-over state maintained across sequential schedule pages
/// (ADR-041 `D5`, issue #960).
///
/// Owned on the worker stack and passed by shared borrow `&ScheduleCarryOver`
/// when formatting per-page context; `cast_legend` moves directly into
/// [`ShootingSchedule::cast_legend`] at the end of the page loop with zero
/// `Arc` or map cloning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleCarryOver {
    pub active_shooting_day_label: Option<String>,
    pub active_date: Option<Date>,
    #[serde(default)]
    pub cast_legend: std::collections::BTreeMap<String, ScheduleLegendEntry>,
    /// Per-row raw cast codes recorded by [`ScheduleCarryOver::apply_page`]
    /// (row index into the cumulative `out_rows` vec → raw codes), resolved
    /// against the COMPLETE document legend by
    /// [`ScheduleCarryOver::finalize_cast_refs`] (CodeRabbit review, PR #967):
    /// a legend defined on a LATER page must still resolve rows from earlier
    /// pages, so codes are never dropped at page time. Transient extraction
    /// state — never serialized.
    #[serde(skip, default)]
    pub(super) pending_cast_codes: Vec<(usize, Vec<String>)>,
}

/// One row extracted from a single schedule page before carry-over and
/// cast-legend resolution (ADR-041 `D5`, issue #960).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulePageRow {
    pub row_ref: String,
    #[serde(default)]
    pub scene_ref: Option<String>,
    #[serde(default)]
    pub shooting_day_label: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub order: Option<u32>,
    #[serde(default)]
    pub cast_codes: Vec<String>,
}

/// Structured output of one multimodal schedule-page call
/// ([`LlmClient::chat_vision_constrained`](crate::ai::ports::LlmClient::chat_vision_constrained)).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulePageExtraction {
    #[serde(default)]
    pub legend_entries: Vec<ScheduleLegendEntry>,
    #[serde(default)]
    pub rows: Vec<SchedulePageRow>,
    /// Optional trailing shooting-day banner at the bottom of the page (after
    /// the last row on this page) so the next page's leading rows inherit it.
    #[serde(default)]
    pub end_of_page_shooting_day_label: Option<String>,
    #[serde(default)]
    pub end_of_page_date: Option<String>,
}

/// Whether `text` is a `"Drehfrei"` rest-day banner (ADR-041 `D5`, issue #960).
///
/// Rest days must never emit schedule rows or create shooting days, and must
/// never overwrite [`ScheduleCarryOver::active_shooting_day_label`].
#[must_use]
pub fn is_drehfrei_banner(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.to_ascii_lowercase().contains("drehfrei")
}

/// Whether `text` is a shooting-day header banner (e.g.
/// `"1. Drehtag: Mo. 18.10.2021 - Vorstopp: 9:15"`).
///
/// A bare numbered German day banner (`"2. Drehtag"`, no colon) counts too
/// (CodeRabbit's PR #967 follow-up): a page that reports it as a standalone
/// row reference would otherwise emit an unmatched banner row and keep the
/// previous day — with its date — active for the following scenes. Ordinary
/// scene references (`"300.33"`, `"2"`, `"T3"`) never match: a banner needs
/// the word `Drehtag` (or `shooting day`) after the day number.
#[must_use]
pub fn is_shooting_day_banner(text: &str) -> bool {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("drehtag:") || lower.contains("shooting day") {
        return true;
    }
    // Bare numbered German banner: `<digits>. Drehtag` (colon optional, but
    // the PERIOD after the day number is REQUIRED — CodeRabbit's PR #967
    // round-4 follow-up: `"2 Drehtag"` must not match as a BANNER. The day
    // identity in `shooting_day_identity` accepts BOTH written shapes
    // (`2. Drehtag` / `2 Drehtag:`) as one numbered day, so the period-less
    // colon form cannot flip-flop the identity or clear a same-day date).
    let head = lower.split(':').next().unwrap_or("").trim();
    let digits: String = head.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return false;
    }
    let Some(rest) = head[digits.len()..].trim_start().strip_prefix('.') else {
        return false;
    };
    rest.trim_start().starts_with("drehtag")
}

/// Identity of a shooting day, as the banners of one document encode it
/// (CodeRabbit review, PR #967): numbered days (`"1. Drehtag"`,
/// `"7. Drehtag: Mo. 25.10.2021"`) are identified by their DAY NUMBER — the
/// same day may appear once with its date and later as a bare `"2. Drehtag"`
/// continuation row — while unnumbered days fall back to the trimmed label.
/// Comparing identities instead of raw label text keeps a continuation banner
/// from clearing the date it did not restate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ShootingDayIdentity {
    Numbered(u32),
    Labelled(String),
}

#[must_use]
pub(super) fn shooting_day_identity(normalized_label: &str) -> ShootingDayIdentity {
    // Lowercased head: the day-number detection compares against the keyword
    // case-insensitively ("Drehtag" / "drehtag").
    let head = normalized_label
        .trim()
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let digits: String = head
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if let Ok(number) = digits.parse::<u32>() {
        // A leading number only counts when it is a DAY number — the word
        // `Drehtag` follows, with the period OPTIONAL (CodeRabbit's PR #967
        // round-5 follow-up): documents write both `2. Drehtag` and
        // `2 Drehtag:`, and the two shapes must resolve to the SAME identity
        // so a period-less continuation cannot flip-flop the day and clear
        // its date. A label like "3 Sat Studio" is not a numbered day.
        let rest = head.trim()[digits.len()..]
            .trim_start()
            .strip_prefix('.')
            .unwrap_or_else(|| head.trim()[digits.len()..].trim_start())
            .trim_start();
        if rest.starts_with("drehtag") {
            return ShootingDayIdentity::Numbered(number);
        }
    }
    ShootingDayIdentity::Labelled(normalized_label.trim().to_owned())
}

/// Normalize a raw shooting-day banner by stripping trailing operational notes
/// (`" - Vorstopp: ..."` / `"Komparsen: ..."`).
#[must_use]
pub fn normalize_day_banner_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_drehfrei_banner(trimmed) {
        return None;
    }
    let without_vorstopp = trimmed
        .split(" - Vorstopp")
        .next()
        .unwrap_or(trimmed)
        .split("Komparsen:")
        .next()
        .unwrap_or(trimmed)
        .trim();
    (!without_vorstopp.is_empty()).then(|| without_vorstopp.to_owned())
}

/// Parse an ISO (`YYYY-MM-DD`) or German (`D.M.YYYY` / `DD.MM.YYYY`) schedule
/// date string into a [`jiff::civil::Date`].
#[must_use]
pub fn parse_schedule_date(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(date) = trimmed.parse::<Date>() {
        return Some(date);
    }
    parse_german_dot_date(trimmed)
}

pub(super) fn parse_german_dot_date(token: &str) -> Option<Date> {
    let cleaned = token.trim_matches(|c: char| !c.is_ascii_digit());
    let mut parts = cleaned.split('.');
    let day: i8 = parts.next()?.parse().ok()?;
    let month: i8 = parts.next()?.parse().ok()?;
    let year: i16 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1900..=2200).contains(&year) {
        return None;
    }
    Date::new(year, month, day).ok()
}

/// Extract a calendar date from a shooting-day banner such as
/// `"1. Drehtag: Mo. 18.10.2021 - Vorstopp: 9:15"`.
#[must_use]
pub fn parse_date_from_day_banner(banner: &str) -> Option<Date> {
    banner.split_whitespace().find_map(parse_schedule_date)
}

/// Normalize a raw `"ROLLEN"` legend entry, extracting trailing role modifiers
/// (`(Dummy)`, `(Nur Stimme)`, `(Ot)` — including right-column-truncated
/// parentheticals such as `"(Dummy"`, `"(Nur Stimme"`, `"(Ot"`) and stripping
/// actor-name suffixes (`"Ben Ahlbeck - Philipp Danne"` → `"Ben Ahlbeck"`).
#[must_use]
pub fn normalize_schedule_legend_entry(entry: &ScheduleLegendEntry) -> Option<ScheduleLegendEntry> {
    let code = entry.code.trim().to_owned();
    if code.is_empty() {
        return None;
    }
    let (character_name, parsed_modifier) =
        parse_legend_name_and_modifier(&entry.character_name, entry.modifier);
    if character_name.is_empty() {
        return None;
    }
    Some(ScheduleLegendEntry {
        code,
        character_name,
        modifier: parsed_modifier,
    })
}

pub(super) fn parse_legend_name_and_modifier(
    raw_name: &str,
    declared: ScheduleRoleModifier,
) -> (String, ScheduleRoleModifier) {
    let mut working = raw_name.trim();
    let mut modifier = declared;
    if let Some((before, inside)) = working.rsplit_once('(') {
        let tag = inside.trim_end_matches(')').trim();
        let detected = ScheduleRoleModifier::parse_tag(tag);
        if detected != ScheduleRoleModifier::None {
            if modifier == ScheduleRoleModifier::None {
                modifier = detected;
            }
            working = before.trim();
        }
    }
    if let Some((character_only, _actor)) = working.split_once(" - ") {
        let candidate = character_only.trim();
        if !candidate.is_empty() {
            working = candidate;
        }
    }
    (working.trim().to_owned(), modifier)
}

/// Resolve per-row cast code strings against `cast_legend` (ADR-041 `D6`).
///
/// Only codes present in `cast_legend` are emitted; unknown codes are dropped
/// silently so OCR/table noise never invents characters or blocks merging.
#[must_use]
pub fn resolve_schedule_cast_refs(
    raw_codes: &[String],
    cast_legend: &std::collections::BTreeMap<String, ScheduleLegendEntry>,
) -> Vec<ScheduleCastMember> {
    let mut resolved = Vec::new();
    for raw in raw_codes {
        for token in raw.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
            let code = token.trim();
            if code.is_empty() {
                continue;
            }
            let Some(entry) = cast_legend.get(code) else {
                continue;
            };
            if resolved
                .iter()
                .any(|existing: &ScheduleCastMember| existing.code == entry.code)
            {
                continue;
            }
            resolved.push(ScheduleCastMember {
                code: entry.code.clone(),
                character_name: entry.character_name.clone(),
                modifier: entry.modifier,
            });
        }
    }
    resolved
}

impl ScheduleCarryOver {
    /// Merge one page's [`SchedulePageExtraction`] into `self` and append the
    /// resolved [`ShootingScheduleRow`]s to `out_rows`.
    ///
    /// - `"ROLLEN"` legend entries normalize and insert into `self.cast_legend`.
    /// - `"Drehfrei"` rest-day banners are skipped without emitting rows or
    ///   mutating `active_shooting_day_label` / `active_date`.
    /// - Leading rows on a page without a new day banner inherit
    ///   `self.active_shooting_day_label` and `self.active_date`.
    /// - Trailing day banners at the bottom of a page update `self` after the
    ///   page's rows are processed so the next page's first rows inherit them.
    pub fn apply_page(
        &mut self,
        page: SchedulePageExtraction,
        out_rows: &mut Vec<ShootingScheduleRow>,
    ) {
        for entry in page.legend_entries {
            if let Some(normalized) = normalize_schedule_legend_entry(&entry) {
                self.cast_legend.insert(normalized.code.clone(), normalized);
            }
        }

        for raw_row in page.rows {
            let raw_ref_trimmed = raw_row.row_ref.trim();
            let raw_scene_trimmed = raw_row.scene_ref.as_deref().map_or("", str::trim);
            if is_drehfrei_banner(raw_ref_trimmed)
                || is_drehfrei_banner(raw_scene_trimmed)
                || (raw_scene_trimmed.is_empty()
                    && raw_row
                        .shooting_day_label
                        .as_deref()
                        .is_some_and(is_drehfrei_banner))
                || (raw_scene_trimmed.is_empty()
                    && raw_ref_trimmed.is_empty()
                    && raw_row.location.as_deref().is_some_and(is_drehfrei_banner))
            {
                continue;
            }

            // If the model emitted a standalone shooting-day banner row with no
            // scene reference and no location, advance the active day state
            // without emitting a phantom scene row.
            if raw_scene_trimmed.is_empty()
                && raw_row.location.as_deref().map_or("", str::trim).is_empty()
                && (is_shooting_day_banner(raw_ref_trimmed)
                    || raw_row
                        .shooting_day_label
                        .as_deref()
                        .is_some_and(is_shooting_day_banner))
            {
                let banner_source = raw_row
                    .shooting_day_label
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(raw_ref_trimmed);
                if let Some(normalized_label) = normalize_day_banner_label(banner_source) {
                    let parsed_date = raw_row
                        .date
                        .as_deref()
                        .and_then(parse_schedule_date)
                        .or_else(|| parse_date_from_day_banner(&normalized_label));
                    self.advance_shooting_day(normalized_label, parsed_date);
                }
                continue;
            }

            if let Some(label) = raw_row
                .shooting_day_label
                .as_deref()
                .and_then(normalize_day_banner_label)
            {
                let parsed_date = raw_row
                    .date
                    .as_deref()
                    .and_then(parse_schedule_date)
                    .or_else(|| parse_date_from_day_banner(&label));
                self.advance_shooting_day(label, parsed_date);
            } else if let Some(parsed_date) = raw_row.date.as_deref().and_then(parse_schedule_date)
            {
                self.active_date = Some(parsed_date);
            }

            let effective_scene_token = if raw_scene_trimmed.is_empty() {
                raw_ref_trimmed
            } else {
                raw_scene_trimmed
            };
            let (episode_number, scene_number, shot_suffix) =
                parse_schedule_scene_ref(effective_scene_token);
            let row_ref = if !raw_ref_trimmed.is_empty() {
                raw_ref_trimmed.to_owned()
            } else if !raw_scene_trimmed.is_empty() {
                raw_scene_trimmed.to_owned()
            } else {
                format!("row-{}", out_rows.len())
            };
            let date = raw_row
                .date
                .as_deref()
                .and_then(parse_schedule_date)
                .or(self.active_date);
            let location = raw_row
                .location
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            // Record the raw codes for `finalize_cast_refs`: the legend may only
            // be complete after later pages, so resolution also happens at the
            // end of the document (the page-time resolution below stays as the
            // best-effort value a caller sees before finalizing).
            self.pending_cast_codes
                .push((out_rows.len(), raw_row.cast_codes.clone()));
            let cast_refs = resolve_schedule_cast_refs(&raw_row.cast_codes, &self.cast_legend);

            out_rows.push(ShootingScheduleRow {
                row_ref,
                scene_number,
                episode_number,
                shot_suffix,
                shooting_day_label: self.active_shooting_day_label.clone(),
                date,
                location,
                order: raw_row.order,
                shooting_day_score: None,
                cast_refs,
            });
        }

        if let Some(end_label) = page
            .end_of_page_shooting_day_label
            .as_deref()
            .and_then(normalize_day_banner_label)
        {
            let parsed_date = page
                .end_of_page_date
                .as_deref()
                .and_then(parse_schedule_date)
                .or_else(|| parse_date_from_day_banner(&end_label));
            self.advance_shooting_day(end_label, parsed_date);
        }
    }

    /// The ONE shooting-day transition rule shared by all three banner paths
    /// (standalone banner row, day-labelled row, end-of-page banner — CodeRabbit
    /// review, PR #967):
    ///
    /// - a parsed date always updates `active_date`;
    /// - the SAME day continuing without a date keeps the carried date (a bare
    ///   `"1. Drehtag"` continuation row must not erase its day's date);
    /// - a DIFFERENT day starting without a date clears `active_date` — the
    ///   previous day's date must never leak into the next day's rows.
    pub(super) fn advance_shooting_day(
        &mut self,
        normalized_label: String,
        parsed_date: Option<Date>,
    ) {
        let same_day = self
            .active_shooting_day_label
            .as_deref()
            .is_some_and(|active| {
                shooting_day_identity(active) == shooting_day_identity(&normalized_label)
            });
        match parsed_date {
            Some(date) => self.active_date = Some(date),
            None if !same_day => self.active_date = None,
            // Same day, no restated date: retain the known date.
            None => {}
        }
        self.active_shooting_day_label = Some(normalized_label);
    }

    /// Resolve every row's raw cast codes against the COMPLETE document legend
    /// (CodeRabbit review, PR #967). Must run ONCE after the last page has been
    /// applied, on the same `out_rows` vec every [`ScheduleCarryOver::apply_page`]
    /// appended to: a legend defined on a later page then also resolves the rows
    /// of earlier pages. Codes that remain unknown at that point are dropped
    /// (same rule as page-time resolution).
    pub fn finalize_cast_refs(&self, out_rows: &mut [ShootingScheduleRow]) {
        for (row_index, raw_codes) in &self.pending_cast_codes {
            let Some(row) = out_rows.get_mut(*row_index) else {
                continue;
            };
            row.cast_refs = resolve_schedule_cast_refs(raw_codes, &self.cast_legend);
        }
    }
}

/// Format compact carry-over context for one multimodal schedule-page request.
#[must_use]
pub fn render_schedule_carry_over_context(
    carry_over: &ScheduleCarryOver,
    page_number: u32,
    page_count: u32,
) -> String {
    let active_day = carry_over
        .active_shooting_day_label
        .as_deref()
        .unwrap_or("none");
    let active_date = carry_over
        .active_date
        .map_or_else(|| "none".to_owned(), |d| d.to_string());
    format!(
        "<carry-over page=\"{page_number}\" total_pages=\"{page_count}\">\n\
         active_shooting_day_label: {active_day}\n\
         active_date: {active_date}\n\
         known_cast_codes: {}\n\
         </carry-over>",
        carry_over.cast_legend.len()
    )
}

/// Deterministically extract a [`SchedulePageExtraction`] from a single
/// [`StructuredPage`]'s spatial blocks (ADR-041 `D5`/`D6`, issue #960).
///
/// Used both to populate the structured `spatial_text_hint` for multimodal VLM
/// calls and to evaluate out-of-tree Golden Corpus schedule PDFs (`Drehplan_1.pdf`)
/// deterministically.
#[must_use]
pub fn extract_schedule_page_from_structured(page: &StructuredPage) -> SchedulePageExtraction {
    // Schedule grids put REAL rows into the bottom band (an iText export's
    // page number lives in the TOP band, unlike a screenplay's running footer),
    // so only the header band is stripped here — a footer-band filter would
    // silently drop the last rows of every page (found on the `Drehplan_1.pdf`
    // corpus fixture: day-6/11 banners and scene `300.16` sit below `y=0.91`).
    let content_blocks: Vec<&crate::ai::document::DocumentBlock> = page
        .blocks
        .iter()
        .filter(|block| {
            !block.is_blank() && block.kind != BlockKind::PageHeader && !block.bbox.is_header_band()
        })
        .collect();

    let legend_entries = extract_spatial_legend_entries(&content_blocks);
    let (rows, end_of_page_shooting_day_label, end_of_page_date) =
        extract_spatial_schedule_rows(&content_blocks);

    SchedulePageExtraction {
        legend_entries,
        rows,
        end_of_page_shooting_day_label,
        end_of_page_date,
    }
}

/// Deterministically extract a complete [`ShootingSchedule`] from a
/// [`StructuredDocument`] by streaming its pages through [`ScheduleCarryOver`].
#[must_use]
pub fn extract_schedule_from_structured(document: &StructuredDocument) -> ShootingSchedule {
    let mut carry_over = ScheduleCarryOver::default();
    let mut rows = Vec::new();
    for page in &document.pages {
        let extraction = extract_schedule_page_from_structured(page);
        carry_over.apply_page(extraction, &mut rows);
    }
    // The legend is complete after the last page: resolve every row's raw cast
    // codes against the final legend (CodeRabbit review, PR #967).
    carry_over.finalize_cast_refs(&mut rows);
    ShootingSchedule {
        block_id: None,
        rows,
        cast_legend: carry_over.cast_legend,
    }
}

/// Render a reading-order spatial text hint for one [`StructuredPage`] to send
/// alongside the page PNG in [`LlmVisionPageInput::spatial_text_hint`](crate::ai::ports::LlmVisionPageInput::spatial_text_hint).
#[must_use]
pub fn render_schedule_page_spatial_hint(page: &StructuredPage) -> Option<String> {
    let mut ordered: Vec<&crate::ai::document::DocumentBlock> = page
        .blocks
        .iter()
        .filter(|block| {
            !block.is_blank() && block.kind != BlockKind::PageHeader && !block.bbox.is_header_band()
        })
        .collect();
    if ordered.is_empty() {
        return None;
    }
    ordered.sort_by_key(|block| {
        (
            (block.bbox.y0 * 1000.0).round() as i32,
            (block.bbox.x0 * 1000.0).round() as i32,
        )
    });
    let mut lines = Vec::with_capacity(ordered.len());
    for block in ordered {
        let collapsed = block
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        if !collapsed.is_empty() {
            lines.push(format!(
                "[x={:.2} y={:.2}] {collapsed}",
                block.bbox.x0, block.bbox.y0
            ));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}
