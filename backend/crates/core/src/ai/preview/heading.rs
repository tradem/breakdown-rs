// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::scene_index::heading_window;

/// A title-page episode entry: `(` + 1-4 digits + `)` + a quoted title —
/// the ARD/telenovela title-page convention (`(294) "Freundschaft"`, also
/// German low-9 quotes). The 1-4 digit cap mirrors [`episode_marker`]'s
/// number bound; the quote pair is required so a prose parenthesis ("(vgl.
/// 294)") never becomes an episode title.
pub(super) fn title_page_entry(line: &str) -> Option<(i32, String)> {
    let open = line.find('(')?;
    let after_open = &line[open + 1..];
    let digits: String = after_open
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    let rest = &after_open[digits.len()..];
    let rest = rest.strip_prefix(")")?;
    let rest = rest.trim_start();
    for (open_q, close_q) in [
        ('"', '"'),
        ('\u{201E}', '\u{201C}'), // „ … “
        ('\u{201C}', '\u{201D}'), // “ … ”
        ('\'', '\''),
    ] {
        if let Some(title) = rest
            .strip_prefix(open_q)
            .and_then(|t| t.find(close_q).map(|end| (t, end)))
        {
            let (title, end) = title;
            let title = title[..end].trim();
            if !title.is_empty() {
                return Some((digits.parse().ok()?, title.to_owned()));
            }
        }
    }
    None
}

/// Word→PDF text extraction substitutes invisible look-alikes for the plain
/// ASCII separators the heading grammar expects: non-breaking spaces
/// (U+00A0, U+202F, …) for spaces, en/em/figure dashes (U+2013, U+2014,
/// U+2212) and the non-breaking hyphen (U+2011) for `-`. A production script
/// exported from Word arrives with exactly these bytes, and the ASCII-strict
/// detector then rejected every heading — the whole import died with
/// "script did not contain an INT./EXT. scene heading" (issue #581 user
/// report: `1 I/T - KLINIKUM / OP / Waschraum` with NBSP + en dash).
///
/// Detection-only: case is preserved (the German space-form check needs the
/// original casing to tell `INNEN WOHNUNG` from prose), and the result is
/// never stored — only fed to [`is_scene_heading`] and
/// [`leading_scene_number`].
pub(super) fn normalize_for_heading_detection(line: &str) -> String {
    line.chars()
        .map(|c| match c {
            '\t' | '\u{00A0}' | '\u{2007}' | '\u{2009}' | '\u{202F}' => ' ',
            '\u{2011}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            other => other,
        })
        .collect()
}

/// Scene-heading prefixes in the English / Hollywood convention.
pub(super) const ENGLISH_HEADING_PREFIXES: [&str; 5] =
    ["INT.", "EXT.", "INT/EXT.", "INT./EXT.", "I/E."];

/// Scene-heading prefixes in the German (DFF / TV production) convention.
///
/// German production scripts do not use `INT.` / `EXT.`; they use the
/// short form `I`/`A` (innen/außen) plus a time token, or the spelled-out
/// `INNENAUFNAHME` / `AUSSENAUFNAHME`. Without these a perfectly valid German
/// screenplay extracts to zero scenes and the whole import dies with
/// "script did not contain an INT./EXT. scene heading" — a format gap, not a
/// document defect.
pub(super) const GERMAN_HEADING_PREFIXES: [&str; 4] =
    ["INNENAUFNAHME", "AUSSENAUFNAHME", "INNEN.", "AUSSEN."];

/// The spelled-out form with the place name separated by a SPACE rather than a
/// period (`INNEN WOHNUNG - TAG`). These need one more piece of evidence, see
/// [`space_form_is_heading`]: `is_scene_heading` folds case before comparing, so
/// on the folded text alone the prose line "Innen brennt noch Licht." is
/// indistinguishable from a slug line — and a false split costs a scene
/// boundary in the wrong place, one extra paid LLM call, and shifts every later
/// `stable_draft_ref` ordinal.
pub(super) const GERMAN_SPACE_HEADING_PREFIXES: [&str; 2] = ["INNEN ", "AUSSEN "];

/// Strip a leading scene label from a heading line — the digits/`.`/`-`/
/// space run the old detector consumed, PLUS an optional SHORT alphanumeric
/// suffix glued to the digits (`12A`, `12b`). Scripts use letter suffixes
/// for inserted scenes; without suffix handling `12A I/T - FLUR` was never
/// detected as a heading at all and its body glued onto scene `12`'s chunk
/// (CodeRabbit review). The suffix run is capped at 2 characters and must
/// be followed by a separator, so a prose first word ("3 Akte später …")
/// is never consumed and the line stays a non-heading.
pub(super) fn strip_leading_scene_label(s: &str) -> &str {
    let after_suffix = scene_label_end(s).unwrap_or(0);
    let bytes = s.as_bytes();
    // The remaining mixed digit/`.`/`-`/space run (the old detector's
    // `trim_start_matches`, e.g. `1. INT.` or `12 - I/T`).
    let mut k = after_suffix;
    while k < bytes.len()
        && (bytes[k].is_ascii_digit() || bytes[k] == b'.' || bytes[k] == b'-' || bytes[k] == b' ')
    {
        k += 1;
    }
    &s[k..]
}

/// End byte of the leading scene label — the SINGLE source of truth for the
/// label boundary, shared by [`strip_leading_scene_label`] (heading
/// detection) and [`leading_scene_label`] (the merge key) so the two can
/// never disagree on where the number ends and the heading token begins
/// (CodeRabbit review).
///
/// The label is the leading digit run plus an OPTIONAL glued suffix of at
/// most 2 ASCII alphanumerics (`12A`, `12b`). The suffix counts only when a
/// separator follows — ` `/`.`/`-` or end of line. `/` is deliberately NOT
/// a suffix separator: the German short-form heading glues its interior /
/// exterior token to the number (`12I/T - KÜCHE`), and accepting `/` would
/// read the `I` as a scene suffix and mangle the line into "/T - KÜCHE",
/// which no longer matches the German heading rule (a regression against
/// the digits-only detector). A prose first word ("3 Akte später …") is
/// never consumed — without a separator after the ≤2-char run the suffix
/// is rejected and the label ends at the digits.
/// `None` when the line has no leading digit.
pub(super) fn scene_label_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let digits_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits_end == 0 {
        return None;
    }
    let suffix_end = digits_end
        + bytes[digits_end..]
            .iter()
            .take(2)
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
    let separated = suffix_end == bytes.len() || matches!(bytes[suffix_end], b' ' | b'.' | b'-');
    Some(if suffix_end > digits_end && separated {
        suffix_end
    } else {
        digits_end
    })
}

/// The canonical scene-heading detector (exported since issue #1013).
///
/// A caller that decides zones OUTSIDE the slicer (the VLM structural pass, the
/// worker's trigger) must classify with the SAME detector the slicer uses —
/// otherwise the zone verdict and the chunk cuts disagree about what a heading
/// is, and a `ScriptBody` page could yield zero chunks.
pub fn is_scene_heading(line: &str) -> bool {
    // Word→PDF export artifacts are normalized INSIDE the detector so every
    // caller (chunk splitting and direct tests alike) gets the robust
    // behavior; the stored heading stays verbatim (see `extract_scenes`).
    let trimmed = strip_leading_scene_label(&normalize_for_heading_detection(line)).to_owned();
    let normalized = trimmed.to_ascii_uppercase();
    heading_verdict(&normalized, &trimmed)
}

/// The heading grammar over an already normalized, label-stripped candidate.
///
/// `trimmed` keeps the ORIGINAL case: the German space form is only a heading when
/// its place name is printed in caps.
pub(super) fn heading_verdict(normalized: &str, trimmed: &str) -> bool {
    ENGLISH_HEADING_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
        || is_german_scene_heading(normalized, trimmed)
}

/// The spelled-out German prefix a candidate starts with, if any.
pub(super) fn german_space_form_prefix(normalized: &str) -> Option<&'static str> {
    GERMAN_SPACE_HEADING_PREFIXES
        .iter()
        .copied()
        .find(|prefix| normalized.starts_with(*prefix))
}

/// `end`, moved DOWN to the nearest character boundary of `line` (issue #1023 review:
/// a window end computed by adding a byte budget can land inside a multi-byte
/// character, and slicing there yields no window at all — the candidate would be judged
/// on an empty slice instead of the line in front of it).
pub(super) fn boundary_floor(line: &str, end: usize) -> usize {
    let mut end = end.min(line.len());
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// The byte offset of the line's LAST lowercase letter, or `None` when it has none.
///
/// One scan per line answers "does anything at or after offset `k` have lowercase
/// case?" for every `k` (`last >= k`), which is exactly what the German space-form
/// rule needs — without reading each candidate's remaining suffix again.
pub(super) fn last_lowercase_offset(line: &str) -> Option<usize> {
    line.char_indices()
        .filter(|(_, ch)| ch.is_lowercase())
        .map(|(offset, _)| offset)
        .next_back()
}

/// The byte offset just past the first `chars` characters of `s` (bounded by
/// `s.len()` when it is shorter).
pub(super) fn offset_after_chars(s: &str, chars: usize) -> usize {
    s.char_indices()
        .map(|(offset, _)| offset)
        .nth(chars)
        .unwrap_or(s.len())
}

/// The heading verdict for the candidate at `offset` inside `line` (issue #1023
/// review).
///
/// [`is_scene_heading`] normalizes and COPIES its argument, so testing every word
/// boundary of one extracted line against its full remaining suffix is quadratic
/// in the line length. The grammar itself only reads the first characters of a
/// candidate — with ONE exception: the German space-form rule requires the place
/// name to be printed in caps and therefore looks at the whole remainder. That one
/// rule is answered from `last_lowercase` (one scan per line), so the verdict is
/// identical to the full-suffix call and every candidate costs a bounded copy.
pub(super) fn is_scene_heading_candidate(
    line: &str,
    offset: usize,
    run_end: usize,
    last_lowercase: Option<usize>,
) -> bool {
    let window = heading_window(line, offset, run_end);
    let normalized_window = normalize_for_heading_detection(window);
    let trimmed = strip_leading_scene_label(&normalized_window);
    let normalized = trimmed.to_ascii_uppercase();
    if ENGLISH_HEADING_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
        || GERMAN_HEADING_PREFIXES
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
    {
        return true;
    }
    let Some(prefix) = german_space_form_prefix(&normalized) else {
        // The short form reads the token (≤ 2 chars) and its terminator, both
        // inside the window.
        return short_form_is_heading(&normalized);
    };
    // Normalization is 1:1 per char, so the label width measured on the window is
    // the label width of `rest`; a label plus an ASCII prefix is a handful of
    // characters, so finding their end is bounded work.
    let label_chars = normalized_window
        .chars()
        .count()
        .saturating_sub(trimmed.chars().count());
    let after_prefix = offset.saturating_add(offset_after_chars(
        window,
        label_chars.saturating_add(prefix.len()),
    ));
    last_lowercase.is_none_or(|last| last < after_prefix)
}

/// The discriminator for the space-separated German forms: a production script
/// writes the place name in caps (`INNEN WOHNUNG - TAG`), prose does not
/// (`Innen brennt noch Licht.`). Checked against the ORIGINAL line because
/// `normalized` has already lost exactly that information.
///
/// Byte-slicing is safe here: `to_ascii_uppercase` neither changes byte length
/// nor touches non-ASCII bytes, so an ASCII prefix matched in `normalized` sits
/// at the same byte offsets in `original`.
pub(super) fn space_form_is_heading(normalized: &str, original: &str) -> bool {
    german_space_form_prefix(normalized)
        .is_some_and(|prefix| original[prefix.len()..].chars().all(|c| !c.is_lowercase()))
}

/// German short form: `I`/`A`, a `/`, a time token (`T`, `N`, `AB`, `D`, …),
/// then a separator or end of line — plus the combined interior+exterior forms
/// (`A+I/T`, `I+A/T`, `A/I/T`, `I/A/N`, issue #959).
///
/// The separator requirement is what keeps this from matching prose: a
/// time-token length cap of two rejects words that merely start with the
/// letters (`I/TAXI`), and the required trailing delimiter rejects a word
/// glued to the token.
pub(super) fn short_form_is_heading(normalized: &str) -> bool {
    let Some((_, _, token_end)) = short_form_prefix(normalized) else {
        return false;
    };
    // The terminator must be read from the byte AFTER the token: a `for` over a
    // char iterator would already have consumed the non-alphabetic character
    // when the token scan stopped ("I/T-WOHNUNG" would test 'W' and reject).
    match normalized[token_end..].chars().next() {
        None => true,
        Some(c) if c == ' ' || c == '-' || c == '.' || c == '/' => true,
        Some(_) => false,
    }
}

/// The German conventions as one predicate — the long prefixes, the spelled-out
/// space form and the short form (`is_scene_heading`'s second half).
pub(super) fn is_german_scene_heading(normalized: &str, original: &str) -> bool {
    if GERMAN_HEADING_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        return true;
    }
    if space_form_is_heading(normalized, original) {
        return true;
    }
    short_form_is_heading(normalized)
}

/// Interior/exterior component of a German short-form heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShortFormLocation {
    /// `I` — innen.
    Interior,
    /// `A` — außen.
    Exterior,
    /// A combined interior+exterior scene (`A+I`, `I+A`, `A/I`, `I/A`).
    Both,
}

impl ShortFormLocation {
    /// The canonical set-shorthand prefix: combined forms normalize to `I/A`
    /// regardless of their order and separator (issue #959).
    pub(super) fn canonical_prefix(self) -> &'static str {
        match self {
            Self::Interior => "I",
            Self::Exterior => "A",
            Self::Both => "I/A",
        }
    }
}

/// Parse the German short form's location prefix and its time token out of an
/// already uppercased, scene-label-stripped line (issue #959).
///
/// ```text
/// short := LOC ( ('/' | '+') LOC '/' TOKEN )? '/' TOKEN
/// LOC   := 'I' | 'A'
/// TOKEN := 1..=2 ASCII alphabetic characters
/// ```
///
/// One grammar serves **both** heading detection and mood parsing, so the two can
/// never disagree about `"3 A+I/T - STRASSE"`: before this, the detector required
/// a `/` directly after `I`/`A` and silently rejected every `A+I/T` and `I+A/T`
/// heading, merging that scene into its predecessor.
///
/// Returns the location, the raw (un-normalized) time token and the byte offset
/// where the token ends, so a caller can insist on a following separator.
pub(super) fn short_form_prefix(normalized: &str) -> Option<(ShortFormLocation, &str, usize)> {
    let bytes = normalized.as_bytes();
    let location_at = |index: usize| match bytes.get(index) {
        Some(b'I') => Some(ShortFormLocation::Interior),
        Some(b'A') => Some(ShortFormLocation::Exterior),
        _ => None,
    };
    let mut location = location_at(0)?;
    let mut index = 1_usize;
    // Set when `LOC '/' X` was ambiguous: `X` could have been the second location
    // of a combined form or the first letter of the time token (`I/AB`). The
    // token then has to be a REAL one — see the check below.
    let mut ambiguous = false;
    match bytes.get(index) {
        Some(b'/') => {
            if location_at(index + 1).is_some() {
                if bytes.get(index + 2) == Some(&b'/') {
                    // `I/A/T`: a second LOC, followed by the time separator.
                    location = ShortFormLocation::Both;
                    index += 3;
                } else {
                    // `I/AB` / `A/AB`: the ordinary form whose time token merely
                    // BEGINS with a location letter (`AB` = Abend). `A/I` alone
                    // states no time of day and stays rejected — that is what the
                    // ambiguity flag enforces below, since the generic token scan
                    // would happily read `I` as a token.
                    ambiguous = true;
                    index += 1;
                }
            } else {
                index += 1;
            }
        }
        Some(b'+') => {
            location_at(index + 1)?;
            if bytes.get(index + 2) != Some(&b'/') {
                return None;
            }
            location = ShortFormLocation::Both;
            index += 3;
        }
        _ => return None,
    }
    let token_start = index;
    let mut token_end = token_start;
    while token_end < bytes.len() && bytes[token_end].is_ascii_alphabetic() {
        token_end += 1;
        if token_end - token_start > 2 {
            return None;
        }
    }
    if token_end == token_start {
        return None;
    }
    // In the ambiguous `LOC '/' LOC-letter …` case the token has to be a real
    // time token: `I/AB` is a heading, `A/I` is not (it names two locations and
    // no time of day, and a bare `I`/`A` never normalizes to a time token).
    if ambiguous && time_shorthand(&normalized[token_start..token_end]).is_none() {
        return None;
    }
    Some((location, &normalized[token_start..token_end], token_end))
}

pub(super) fn leading_scene_number(line: &str) -> Option<u32> {
    let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// One time-of-day token of a scene heading, in canonical set-shorthand form
/// (issue #721): the `T`/`N`/`D`/`M`/`AB` half of `I/T`, `A/N`, …. Matched
/// case-insensitively over German and English spellings; the comparison runs
/// on the Unicode lowercase of the token so `DÄMMERUNG` (its Ä survives the
/// ASCII-only uppercase of heading detection) still normalizes.
pub(super) fn time_shorthand(token: &str) -> Option<&'static str> {
    match token.to_lowercase().as_str() {
        "t" | "tag" | "day" => Some("T"),
        "n" | "nacht" | "night" => Some("N"),
        "d" | "d\u{e4}mmerung" | "dusk" | "dawn" => Some("D"),
        "m" | "morgen" | "morning" => Some("M"),
        "ab" | "abend" | "evening" => Some("AB"),
        _ => None,
    }
}

/// The canonical set-shorthand mood (`I/T`, `A/N`, `I/D`, `I/M`, `I/AB`, the
/// `A/*` counterparts, combined `I/A/T`) carried by a scene heading (issue
/// #721). Screenplay headings already state interior/exterior and
/// time-of-day — German short form (`12 I/T - WERKSTATT`), German long form
/// (`INNEN WOHNUNG - NACHT`), English (`INT. KITCHEN - DAY`,
/// `EXT. STREET - NIGHT`, combined `INT/EXT. WORKSHOP - DAY`) — and the old
/// chunker discarded them, leaving `mood` null on nearly every imported
/// scene. Deterministic: the heading is server-truth, no LLM involved, and a
/// heading whose tokens do not normalize into the canonical set (no time
/// token, an unknown abbreviation) yields `None` — the model's grounded
/// `mood` then stands, an invented one is never papered over.
#[must_use]
pub fn parse_mood_from_heading(line: &str) -> Option<String> {
    let normalized_line = normalize_for_heading_detection(line);
    let stripped = strip_leading_scene_label(&normalized_line);
    let normalized = stripped.to_ascii_uppercase();

    // Long forms: an explicit interior/exterior prefix, the time-of-day
    // somewhere in the remainder (usually the last `-` segment).
    let (location, remainder): (&'static str, &str) = if let Some(rest) = normalized
        .strip_prefix("INT/EXT.")
        .or_else(|| normalized.strip_prefix("INT./EXT."))
        .or_else(|| normalized.strip_prefix("I/E."))
    {
        ("I/A", rest)
    } else if let Some(rest) = normalized.strip_prefix("INT.") {
        ("I", rest)
    } else if let Some(rest) = normalized.strip_prefix("EXT.") {
        ("A", rest)
    } else if let Some(rest) = normalized
        .strip_prefix("INNENAUFNAHME")
        .or_else(|| normalized.strip_prefix("INNEN."))
    {
        ("I", rest)
    } else if let Some(rest) = normalized
        .strip_prefix("AUSSENAUFNAHME")
        .or_else(|| normalized.strip_prefix("AUSSEN."))
    {
        ("A", rest)
    } else if let Some(rest) = normalized.strip_prefix("INNEN ") {
        ("I", rest)
    } else if let Some(rest) = normalized.strip_prefix("AUSSEN ") {
        ("A", rest)
    } else {
        // German short form (`I/T`, `A/N`, combined `A+I/T`, `I/A/T`): the same
        // grammar the heading detector uses, so a line the chunker splits always
        // has a parsable mood and vice versa (issue #959).
        let (location, token, _) = short_form_prefix(&normalized)?;
        let time = time_shorthand(token)?;
        return Some(format!("{}/{time}", location.canonical_prefix()));
    };

    // Long form: the LAST whitespace-separated word that normalizes into a
    // canonical time token wins ("INNEN WOHNUNG - NACHT" → N,
    // "EXT. STREET - NIGHT (FLASHBACK)" → N; a word that merely CONTAINS a
    // token — "ABENDBLATT" — never matches, whole tokens only).
    //
    // Shooting-day markers are NOT time of day: a heading column like
    // "INT. KITCHEN - TAG 1" (script-report day column, issue #706's
    // territory) carries the day NUMBER after the word — exactly "TAG"/"DAY"
    // followed by a digit is disqualified, every other recognized token
    // keeps its normal handling (CodeRabbit review, PR #725).
    let words: Vec<&str> = remainder.split_whitespace().collect();
    let mut time: Option<&'static str> = None;
    for (index, word) in words.iter().enumerate() {
        let token = word.trim_matches(['.', ',', ':']);
        let Some(shorthand) = time_shorthand(token) else {
            continue;
        };
        if matches!(token.to_lowercase().as_str(), "tag" | "day")
            && words
                .get(index + 1)
                .is_some_and(|next| next.starts_with(|c: char| c.is_ascii_digit()))
        {
            continue;
        }
        time = Some(shorthand);
    }
    let time = time?;
    Some(format!("{location}/{time}"))
}

/// The place part of a scene heading (issue #1113).
///
/// `"11 I/T - KLINIKUM / MAGISTRALE / TREPPE"` → `"KLINIKUM / MAGISTRALE /
/// TREPPE"`, `"I/T - NOTAUFNAHME / SCHOCKBOX 1"` → `"NOTAUFNAHME /
/// SCHOCKBOX 1"`, `"INT. KITCHEN - DAY"` → `"KITCHEN"`, `"INNEN WOHNUNG -
/// NACHT"` → `"WOHNUNG"`. Only the place a heading states yields one: the
/// long form's time-of-day tail is never read as a location, and a heading
/// without a recognised prefix or place yields `None`.
///
/// Deterministic server-side truth for the preview row's `location` when the
/// extraction omitted it — the same doctrine as the heading's `scene_number`
/// and `mood` (the script worker backfills only a blank model value).
#[must_use]
pub fn parse_location_from_heading(line: &str) -> Option<String> {
    let normalized = normalize_for_heading_detection(line);
    let stripped = strip_leading_scene_label(&normalized);
    let heading = stripped.trim();
    if heading.is_empty() {
        return None;
    }
    // ASCII uppercase preserves byte offsets, so the prefix offsets found in
    // the folded copy slice the verbatim heading.
    let folded = heading.to_ascii_uppercase();
    // Long forms first: `I/E. HOUSE - DAY` also starts with the short-form
    // shape `I/E`, and must not be split there (CodeRabbit review, PR #1114).
    let place = if let Some(prefix_len) = long_heading_prefix_len(&folded) {
        long_form_location(&heading[prefix_len..])?
    } else if let Some((_, _, token_end)) = short_form_prefix(&folded) {
        heading[token_end..]
            .trim_start()
            .trim_start_matches(['-', '.', '/'])
            .trim_start()
    } else {
        return None;
    };
    let place = place.trim();
    if place.is_empty() || place.chars().count() > 120 {
        return None;
    }
    Some(place.to_owned())
}

/// The place part of a long-form heading's remainder, after stripping a
/// recognised trailing time-of-day segment.
///
/// The separator spacing varies in exported scripts (`KITCHEN - DAY`,
/// `KITCHEN-DAY`, `KITCHEN–DAY` normalized to a hyphen, `KITCHEN -DAY`, …), and
/// a trailing parenthetical (`NIGHT (FLASHBACK)`) follows the time token. The
/// time token is matched as a whole word so a place whose own name contains a
/// hyphen (`WOHNUNG-HINTERHAUS`) or a time word (`TAG DER OFFENEN TÜR`) is
/// preserved; when removing the tail leaves no place (`INT. - DAY`), the heading
/// states none and `None` is returned.
pub(super) fn long_form_location(rest: &str) -> Option<&str> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let mut tokens = Vec::new();
    let mut token_start = None;
    for (index, character) in rest.char_indices() {
        if character.is_alphabetic() {
            if token_start.is_none() {
                token_start = Some(index);
            }
        } else if let Some(start) = token_start.take() {
            tokens.push((start, index));
        }
    }
    if let Some(start) = token_start {
        tokens.push((start, rest.len()));
    }
    for (start, end) in tokens.into_iter().rev() {
        let token = &rest[start..end];
        if time_shorthand(token).is_none() {
            continue;
        }
        let suffix = rest[end..]
            .trim()
            .trim_matches(['.', ',', ';', ':', '!', '?']);
        let day_word = matches!(token.to_lowercase().as_str(), "tag" | "day");
        let tail_only = suffix.is_empty()
            || (suffix.starts_with('(') && suffix.ends_with(')'))
            || (day_word && suffix.chars().all(|c| c.is_ascii_digit() || c == ' '));
        if !tail_only {
            continue;
        }
        let before = rest[..start].trim_end();
        let place = before.strip_suffix('-').unwrap_or(before).trim_end();
        if place.is_empty() {
            return None;
        }
        return Some(place);
    }
    Some(rest)
}

/// Byte length of a long-form interior/exterior heading prefix at the start of
/// an uppercased, label-stripped heading.
pub(super) fn long_heading_prefix_len(folded: &str) -> Option<usize> {
    const PREFIXES: [&str; 11] = [
        "INNENAUFNAHME",
        "AUSSENAUFNAHME",
        "INT./EXT.",
        "INT/EXT.",
        "I/E.",
        "INT.",
        "EXT.",
        "INNEN.",
        "AUSSEN.",
        "INNEN ",
        "AUSSEN ",
    ];
    PREFIXES
        .iter()
        .find(|prefix| folded.starts_with(**prefix))
        .map(|prefix| prefix.len())
}

/// The full leading scene label of a heading: the leading digits PLUS any
/// glued alphanumeric suffix accepted by [`scene_label_end`] — `12`, `12A`,
/// `12b`. A letter suffix marks an inserted scene, a scene of its own: the
/// merge key must not fold `12A` into `12` (CodeRabbit review). Detection
/// runs on the normalized copy (invisible Word→PDF look-alikes folded to
/// ASCII) and shares the exact boundary rule with the heading detector, so
/// the merge key can never disagree with chunk splitting. Returns `None`
/// for headings without a leading digit.
pub(super) fn leading_scene_label(line: &str) -> Option<String> {
    let normalized = normalize_for_heading_detection(line);
    scene_label_end(&normalized).map(|end| normalized[..end].to_owned())
}
