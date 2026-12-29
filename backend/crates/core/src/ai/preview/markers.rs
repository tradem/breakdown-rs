// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::heading::normalize_for_heading_detection;
use crate::ai::preview::types::ScriptContext;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// One episode of the source script, as the deterministic marker scan (and,
/// as a fallback, the LLM) read it out of the document. Production scripts
/// mark episodes as `Ep.: 3 (Titel)` — on the first page and repeated in the
/// page headers (issue #581). Metadata only: it groups preview rows for the
/// reviewer and names the episode an apply may create; it never resolves an
/// aggregate id (that is the reviewer's per-group decision).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftEpisode {
    /// The number after `Ep.:`, when the marker carried one.
    pub number: Option<i32>,
    /// The title in the trailing parentheses, when the marker carried one.
    pub title: Option<String>,
}

impl DraftEpisode {
    /// The preview-wide key that groups rows of the same episode. Number and
    /// title are alternative identities: a script that only titles its
    /// episodes still groups, a script that only numbers them too. Rows whose
    /// marker carried neither cannot be grouped — they apply to the default
    /// target episode.
    #[must_use]
    pub fn group_key(&self) -> Option<String> {
        if let Some(number) = self.number {
            return Some(format!("ep:{number}"));
        }
        match self.title.as_deref() {
            Some(title) if !title.trim().is_empty() => Some(format!("ep-t:{}", title.trim())),
            _ => None,
        }
    }

    /// The compact progress label surfaced in `AiImportProgress::
    /// episodes_seen` (issue #664): `"Ep. {number}"` when the marker carried
    /// a number, else the trimmed title when present, else `None` — an
    /// episode with neither cannot be surfaced. Deliberately *not* the raw
    /// marker text: the label is content-free metadata safe to persist.
    #[must_use]
    pub fn display_label(&self) -> Option<String> {
        if let Some(number) = self.number {
            return Some(format!("Ep. {number}"));
        }
        match self.title.as_deref() {
            Some(title) if !title.trim().is_empty() => Some(title.trim().to_owned()),
            _ => None,
        }
    }
}

/// One shooting day of the source script, as the deterministic marker scan
/// (and, as a fallback, the LLM's grounded `script_day`) read it out of the
/// document (issue #706). Production scripts repeat day columns in the scene
/// index (`Tag 1`, `1. Spieltag` — the 294.pdf SCRIPT-REPORT format). Metadata
/// only: it groups preview rows for the reviewer and names the day an apply
/// may create; it never resolves an aggregate id (that is the reviewer's
/// per-group decision). `PartialEq` only: the `score` field (issue #722) is
/// an `f32` and cannot derive `Eq`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftShootingDay {
    /// The day number the marker carried, e.g. `1` for `Tag 1` — the
    /// normalized identity that groups scenes filmed on the same day
    /// regardless of the marker's spelling.
    pub number: Option<i32>,
    /// The marker's verbatim text (or, for the LLM fallback, the model's
    /// `script_day` as written) — display-only. First occurrence wins.
    pub label: Option<String>,
    /// Hybrid quality score of the day group's day assignment (issue #722),
    /// set by the extraction worker's best-effort decision pass and shared
    /// by every row of the group. `None` without a decision model / failed
    /// pass. Additive on the wire.
    #[serde(default)]
    pub score: Option<f32>,
}

impl DraftShootingDay {
    /// The preview-wide key that groups rows of the same shooting day. The
    /// number is the identity a marker carries; a day the model reported
    /// without a parseable number groups by its verbatim label. A day with
    /// neither cannot be grouped — its rows apply unscheduled.
    #[must_use]
    pub fn group_key(&self) -> Option<String> {
        if let Some(number) = self.number {
            return Some(format!("day:{number}"));
        }
        match self.label.as_deref() {
            Some(label) if !label.trim().is_empty() => Some(format!("day-l:{}", label.trim())),
            _ => None,
        }
    }

    /// The compact reviewer-facing label: the verbatim marker text when one
    /// was captured, else the synthesized `"Tag {number}"` — a day with
    /// neither cannot be surfaced.
    #[must_use]
    pub fn display_label(&self) -> Option<String> {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
        {
            return Some(label.to_owned());
        }
        self.number.map(|number| format!("Tag {number}"))
    }
}

/// Normalize a model-reported `script_day` into a [`DraftShootingDay`]
/// (issue #706 post-extraction guard).
///
/// The deterministic scan is authoritative; this fallback only runs when a
/// chunk carried no marker. A label the marker parser reads a number out of
/// (`"Tag 1"`) normalizes onto the same group key the scan would have
/// produced — the two sources cannot disagree about identity. An unparseable
/// label (`"Drehwoche 2"`) still groups by its verbatim text, exactly like
/// character names group verbatim; `None` (blank) stays unscheduled — never
/// invented.
#[must_use]
pub fn parse_script_day(label: &str) -> Option<DraftShootingDay> {
    if let Some(day) = day_marker(label) {
        return Some(day);
    }
    let label = label.trim();
    if label.is_empty() {
        return None;
    }
    Some(DraftShootingDay {
        number: None,
        label: Some(label.to_owned()),
        score: None,
    })
}

/// Whether `chars[start..]` begins with `kw`, ASCII-case-insensitively.
pub(super) fn keyword_at(chars: &[char], start: usize, kw: &[char]) -> bool {
    start + kw.len() <= chars.len()
        && chars[start..start + kw.len()]
            .iter()
            .zip(kw.iter())
            .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
}

/// Whether `line` consists of the day marker and nothing else — a page
/// header or a bare scene-index day column, not prose that merely mentions
/// a day (CodeRabbit review, issue #706).
///
/// Compares the whitespace-normalized line against the label `day_marker`
/// built for the match, ASCII-case-insensitively: an uppercase page header
/// (`TAG 1`) matches the reconstructed `"Tag 1"`, while dialogue ("Tag 3
/// war schlimm.") carries trailing words and never matches.
pub(super) fn is_standalone_day_marker(line: &str, day: &DraftShootingDay) -> bool {
    let collapsed = normalize_for_heading_detection(line)
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    // The marker's display label is the SPACED form (`Tag 2`), so a glued column
    // (`Tag2`) must compare equal too — while prose that merely starts with a day word
    // (`Tag 2 war schlimm.`) still fails, because then the whole line is not the marker
    // (issue #1023 review).
    let glue = |text: &str| text.replace(' ', "").to_lowercase();
    day.label.as_deref().is_some_and(|label| {
        label.eq_ignore_ascii_case(&collapsed)
            || glue(label).eq_ignore_ascii_case(&glue(&collapsed))
    })
}

/// Read one shooting-day marker out of a line (issue #706).
///
/// Detected forms: `Tag 1` / `Day 1` (a day word followed by 1-3 digits),
/// `Spieltag 1` / `Drehtag 1` (a compound day word followed by digits), and
/// `1. Spieltag` (digits, an optional dot, then the compound word). Detection
/// runs on the same normalized copy as the scene-heading detector (invisible
/// Word→PDF look-alikes folded to ASCII) and is ASCII-case-insensitive so
/// uppercase page headers (`TAG 1`) read the same as scene-index columns
/// (`Tag 1`).
///
/// The day word must be a whole token: the character before it must not be
/// alphanumeric, so a weekday (`Montag 12`, `Freitag`) or any other word
/// ending in `-tag` never parses as shooting day 12. `Spieltag`/`Drehtag`
/// are tried BEFORE the bare `Tag` word for the same reason — their trailing
/// `tag` is token-internal. A bare `TAG` as the German time-of-day in a
/// heading carries no digits and therefore never matches.
pub(super) fn day_marker(line: &str) -> Option<DraftShootingDay> {
    let normalized = normalize_for_heading_detection(line);
    let chars: Vec<char> = normalized.chars().collect();
    // The compound words first: their `tag` suffix must not be re-matched by
    // the bare-day scan below.
    for (compound, display) in [("spieltag", "Spieltag"), ("drehtag", "Drehtag")] {
        let kw_len = compound.chars().count();
        let mut start = 0usize;
        while let Some(found) = find_keyword(&chars, start, compound) {
            start = found + 1;
            // Whole-token check on the left edge.
            if found > 0 && chars[found - 1].is_alphanumeric() {
                continue;
            }
            // `N. Spieltag` — digits, an optional dot and spaces before the word.
            if let Some(day) = digits_before(&chars, found) {
                return Some(DraftShootingDay {
                    number: Some(day),
                    label: Some(format!("{day}. {display}")),
                    score: None,
                });
            }
            // `Spieltag 1` — digits after the word.
            if let Some(day) = digits_after(&chars, found + kw_len) {
                return Some(DraftShootingDay {
                    number: Some(day),
                    label: Some(format!("{display} {day}")),
                    score: None,
                });
            }
        }
    }
    // Bare day word: `Tag 1` / `Day 1`.
    for bare in ["tag", "day"] {
        let kw_len = bare.chars().count();
        let mut start = 0usize;
        while let Some(found) = find_keyword(&chars, start, bare) {
            start = found + 1;
            if found > 0 && chars[found - 1].is_alphanumeric() {
                continue;
            }
            if let Some(day) = digits_after(&chars, found + kw_len) {
                return Some(DraftShootingDay {
                    number: Some(day),
                    score: None,
                    label: Some(if bare == "day" {
                        format!("Day {day}")
                    } else {
                        format!("Tag {day}")
                    }),
                });
            }
        }
    }
    None
}

/// Next char index at which `keyword` occurs in `chars`, searching from `from`.
pub(super) fn find_keyword(chars: &[char], from: usize, keyword: &str) -> Option<usize> {
    // Collected ONCE per call: `find_keyword` runs at every char index of
    // every document line, so a per-position allocation would dominate the
    // extraction of a large document (CodeRabbit review, issue #706).
    let kw: Vec<char> = keyword.chars().collect();
    (from..chars.len()).find(|&i| keyword_at(chars, i, &kw))
}

/// Read 1-3 digits (and the spaces before them) walking BACKWARD from a
/// compound day word, tolerating one trailing dot (`1. Spieltag`). Returns
/// the parsed day number, or `None` when no digit run sits directly before
/// the word.
pub(super) fn digits_before(chars: &[char], word_start: usize) -> Option<i32> {
    let mut i = word_start;
    // Tolerate one dot directly attached to the digits (`1. Spieltag`) —
    // but a dot followed by more letters is prose (`Nr. 2 Spieltag` is
    // still fine; only the dot-digit gap matters).
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    if i > 0 && chars[i - 1] == '.' {
        i -= 1;
    }
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    let digit_end = i;
    while i > 0 && chars[i - 1].is_ascii_digit() {
        i -= 1;
    }
    let digits: String = chars[i..digit_end].iter().collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let number = digits.parse::<i32>().ok()?;
    // The digit run's own left edge must be a token start too: `12.1.
    // Spieltag`'s trailing `1` is part of an ordinal, not a day number.
    if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '.') {
        return None;
    }
    Some(number)
}

/// Read 1-3 digits after `from`, skipping spaces. Returns the parsed day
/// number, or `None`.
pub(super) fn digits_after(chars: &[char], from: usize) -> Option<i32> {
    let mut i = from;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let digit_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let digits: String = chars[digit_start..i].iter().collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    digits.parse::<i32>().ok()
}

/// Read one `Ep.: 3 (Titel)` / `Ep: 3 (Titel)` marker out of a line.
///
/// Detection runs on the same normalized copy as the scene-heading detector
/// (invisible Word→PDF look-alikes folded to ASCII). The marker may sit
/// anywhere in the line — page headers carry it next to the `Block:` field —
/// but the `Ep` token is matched case-sensitively so a lowercase prose mention
/// (`"ep 3 war besser"`) never flips the episode in effect. Every `Ep`
/// occurrence on the line is tried; the FIRST one that yields a number or a
/// title wins. Normalization replaces every character one-for-one, so
/// character indices align with the original line — the returned title keeps
/// the document's verbatim bytes.
pub(super) fn episode_marker(line: &str) -> Option<DraftEpisode> {
    let normalized = normalize_for_heading_detection(line);
    // `Ep` + a run of separator characters (`.` / `:` / spaces — `Ep. : 2`
    // after NBSP folding) + 1-4 digits. The digit cap keeps a page number
    // glued to a stray `Ep` from parsing as a huge episode number.
    //
    // EVERY `Ep` occurrence is tried, not only the first: `Ep` also occurs
    // inside capitalized words (`Epilog – Ep.: 5 (Titel)`), and stopping at
    // the first occurrence would parse the wrong one. A candidate preceded by
    // an alphanumeric character is not a token start (`DEp`), and a candidate
    // whose number/title does not sit CLOSE to the token is prose
    // (`Episode 12`, `Epilog (Fortsetzung)`) — the scan moves on to the next
    // occurrence.
    let chars: Vec<char> = normalized.chars().collect();
    let ep_char = "Ep".chars().count();
    normalized
        .match_indices("Ep")
        .map(|(byte_offset, _)| marker_char_index(&normalized, byte_offset))
        .filter(|&start| start == 0 || !chars[start - 1].is_alphanumeric())
        .find_map(|start| parse_marker_at(line, &chars, start + ep_char))
}

/// Try to read a `DraftEpisode` from `chars[from..]` — the characters after
/// one `Ep` token. `None` means this occurrence is not a marker; the caller
/// continues with the next.
pub(super) fn parse_marker_at(line: &str, chars: &[char], from: usize) -> Option<DraftEpisode> {
    // The title's `(` must sit within this many characters of the token (or
    // of the number) — the observed format is `Ep.: 5 (Titel)`; a far-away
    // parenthesis belongs to different text, not to this marker.
    const TITLE_WINDOW: usize = 3;
    let mut i = from;
    while i < chars.len() && matches!(chars[i], '.' | ':' | ' ') {
        i += 1;
    }
    let digit_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let digits: String = chars[digit_start..i].iter().collect();
    if !digits.is_empty() && digits.len() <= 4 {
        // Numbers parse losslessly into i32 (≤ 4 digits).
        let number = digits.parse::<i32>().ok()?;
        let title = title_in_parentheses_bounded(line, chars, i, TITLE_WINDOW);
        return Some(DraftEpisode {
            number: Some(number),
            title,
        });
    }
    // No usable number: only a closely-following `(Titel)` form is
    // recognizable — otherwise this `Ep` is a word, not a marker.
    let title = title_in_parentheses_bounded(line, chars, i, TITLE_WINDOW)?;
    Some(DraftEpisode {
        number: None,
        title: Some(title),
    })
}

/// Character index of a byte offset found in `text`.
pub(super) fn marker_char_index(text: &str, byte_offset: usize) -> usize {
    text[..byte_offset].chars().count()
}

/// The first `(…)` group of `text` whose `(` opens within `window` characters
/// after character index `from`, when one is present and non-blank. Scans the
/// ORIGINAL line: character indices align with the normalized copy, but the
/// bytes must stay verbatim.
pub(super) fn title_in_parentheses_bounded(
    text: &str,
    chars: &[char],
    from: usize,
    window: usize,
) -> Option<String> {
    let mut open = None;
    for (offset, character) in chars.iter().skip(from).take(window).enumerate() {
        if *character == '(' {
            open = Some(from + offset);
            break;
        }
    }
    let open = open?;
    let mut title = String::new();
    for character in text.chars().skip(open + 1) {
        if character == ')' {
            break;
        }
        title.push(character);
    }
    // No closing parenthesis means the group never closed — not a title.
    if !text
        .chars()
        .skip(open + 1)
        .any(|character| character == ')')
    {
        return None;
    }
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    Some(title.to_owned())
}

/// Read a production block number out of a page-header field (issue #827).
///
/// Observed shapes: `Block: 2`, `Block 2` and the glued page header
/// `Block: 098/Ep.: 294` — the digits directly after the field name ARE the
/// block number, and everything after them (`/Ep.: 294`) is a different
/// field, never part of the number. Detection runs on the same normalized
/// copy as the scene-heading detector (invisible Word→PDF look-alikes folded
/// to ASCII).
///
/// The token is matched ASCII-case-insensitively, like [`day_marker`]'s day
/// words and unlike [`episode_marker`]'s `Ep`, because page headers also
/// arrive in capitals (`BLOCK: 2   EP.: 3`). Case alone therefore guards
/// nothing — `Block` is a German noun and capitalizes in prose too — so the
/// FIELD SHAPE carries the decision. A page-header field ends where the next
/// field or the line ends; prose and scene headings continue differently:
///
/// - 1-3 digits only, so a page or scene number glued to a stray `Block`
///   cannot parse as a huge block (`Block: 1000` is no marker);
/// - the character directly after the digits must not be alphanumeric at all,
///   in either case: `Block 2a` and `Block 2A` are scene or set labels, not a
///   block number followed by something else (CodeRabbit review);
/// - the next word must be a KNOWN header field label (see
///   [`BLOCK_HEADER_FIELD_LABELS`]) or a `/`/`|`/`·` separator must follow, so
///   `Block: 2   Ep.: 3 (Der Unfall)` reads and `Block: 2   Tag 1` does too.
///   A capitalized German word is NOT a field label, so
///   `Wir drehen Block 2 Anfang Mai.` and `Block 2 wurde am Montag gedreht.`
///   stay prose, as does a scene heading (`1. I/T - Block 2 - WOHNUNG`, whose
///   label is followed by a hyphen).
pub(super) fn block_marker(line: &str) -> Option<i32> {
    const KEYWORD: &str = "Block";
    let normalized = normalize_for_heading_detection(line);
    let chars: Vec<char> = normalized.chars().collect();
    let keyword_len = KEYWORD.chars().count();
    let mut start = 0usize;
    while let Some(found) = find_keyword(&chars, start, KEYWORD) {
        start = found + 1;
        // Whole-token check on the left edge: `Datenblock 2` is a different
        // word, not this field.
        if found > 0 && chars[found - 1].is_alphanumeric() {
            continue;
        }
        if let Some(block) = block_number_at(&chars, found + keyword_len) {
            return Some(block);
        }
    }
    None
}

/// Read the 1-3 digits of a block field from `chars[from..]` — the characters
/// after one `Block` token — and require a field boundary behind them.
/// `None` means this occurrence is prose; the caller continues with the next.
pub(super) fn block_number_at(chars: &[char], from: usize) -> Option<i32> {
    let mut i = from;
    while i < chars.len() && matches!(chars[i], '.' | ':' | ' ') {
        i += 1;
    }
    let digit_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let digits: String = chars[digit_start..i].iter().collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    // A letter GLUED to the digits is a label, not a separator: `Block 2a` and
    // `Block 2A` are a scene/set reference (CodeRabbit review — an adjacent
    // uppercase letter used to count as a field boundary).
    if chars.get(i).is_some_and(|next| next.is_alphanumeric()) {
        return None;
    }
    let mut after = i;
    while after < chars.len() && chars[after] == ' ' {
        after += 1;
    }
    let field_ends_here = match chars.get(after) {
        // End of line: the field is the whole line.
        None => true,
        // A separator between two header fields (`Block: 098/Ep.: 294`).
        Some('/' | '|' | '\u{00B7}') => true,
        // The next field must NAME itself: an arbitrary capitalized word is
        // prose, not a header field (`Block 2 Anfang Mai.`).
        Some(_) => starts_with_header_field_label(&chars[after..]),
    };
    if !field_ends_here {
        return None;
    }
    digits.parse::<i32>().ok()
}

/// The header fields that may FOLLOW a block number on the same page-header
/// line. An explicit list, not a "looks like a label" heuristic: page headers
/// are a small, observed vocabulary, while German prose capitalizes every noun
/// and would satisfy any shape rule (`Block 2 Anfang Mai.`).
///
/// Matched as a whole word, ASCII-case-insensitively (`Ep`, `ep`, `EP`).
pub(super) const BLOCK_HEADER_FIELD_LABELS: [&str; 8] = [
    "Ep", "Episode", "Folge", "Tag", "Drehtag", "Spieltag", "Seite", "Page",
];

/// Whether `chars` starts with one of [`BLOCK_HEADER_FIELD_LABELS`] as a whole
/// word.
fn starts_with_header_field_label(chars: &[char]) -> bool {
    BLOCK_HEADER_FIELD_LABELS.iter().any(|label| {
        let mut label_chars = label.chars();
        chars
            .iter()
            .zip(label_chars.by_ref())
            .all(|(actual, expected)| actual.eq_ignore_ascii_case(&expected))
            && label_chars.next().is_none()
            // A whole word: the label must not continue into a longer word
            // (`Episode` must not be read out of `Episodenliste`).
            && chars
                .get(label.chars().count())
                .is_none_or(|next| !next.is_alphanumeric())
    })
}

/// The production block number this document states in its page headers
/// (issue #827), or `None` when it states none.
///
/// Page headers repeat the marker on every page, so the FIRST occurrence wins
/// and later ones are ignored — a document that names two different blocks
/// publishes the one it opens with, never a per-line flip-flop. `None` is
/// honest absence: the caller then publishes nothing and a client renders the
/// import target as the associated block instead of an empty field.
#[must_use]
pub fn extract_block_number(document: &str) -> Option<i32> {
    document.lines().find_map(|line| block_marker(line.trim()))
}

/// The distinct episode group references of a preview, in first-seen order.
///
/// The apply endpoint validates the request's per-group targets against this
/// list: a group the preview does not carry is a client bug, not a domain
/// refusal.
#[must_use]
pub fn episode_group_refs(preview: &ScriptContext) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    for episode in preview
        .scenes
        .iter()
        .filter_map(|scene| scene.episode.as_ref())
    {
        if let Some(key) = episode.group_key()
            && !refs.contains(&key)
        {
            refs.push(key);
        }
    }
    refs
}

/// The distinct shooting-day group references of a preview, in first-seen
/// order (issue #706). Mirrors [`episode_group_refs`]: the apply endpoint
/// validates the request's per-day decisions against this list — a group the
/// preview does not carry is a client bug, not a domain refusal.
#[must_use]
pub fn shooting_day_group_refs(preview: &ScriptContext) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    for day in preview
        .scenes
        .iter()
        .filter_map(|scene| scene.shooting_day.as_ref())
    {
        if let Some(key) = day.group_key()
            && !refs.contains(&key)
        {
            refs.push(key);
        }
    }
    refs
}
