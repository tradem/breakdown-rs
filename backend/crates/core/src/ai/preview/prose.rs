// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::characters::grounded_text;
use crate::ai::preview::types::DraftScene;

/// Conservative markers of a META-summary (issue #668): prose that describes
/// a block's *shape or emptiness* instead of its content. Matched
/// case-insensitively against the whitespace-folded summary.
pub(super) const META_SUMMARY_MARKERS: &[&str] = &[
    // The six textual variants observed live (issue #668 test session,
    // mistral-large-3 via eurouter, 45 of 95 scenes) all descend from this
    // shape: "Outline-style block with heading and day marker only. No
    // characters, costumes, or props described."
    "outline-style block",
    "outline style block",
    "outline-style-block",
    "heading and day marker only",
    "no characters, costumes, or props",
    "no characters, costumes or props",
    "nothing happens in this",
    "this block contains no",
    // German variants of the same meta-sentence (the extraction prompt's
    // other language) — conservative, content-describing phrasings only.
    "keine charaktere, kostüme",
    "keine figuren, kostüme",
    "nichts passiert in dieser szene",
    "nichts passiert in diesem block",
    "kein inhalt",
    "keine handlung",
    "nur eine überschrift",
    "nur eine zwischenüberschrift",
];

/// Whether `summary` is a meta-description of the block's shape/emptiness
/// rather than scene content (issue #668).
///
/// Deliberately conservative: only the closed marker list above matches —
/// a leading-phrase heuristic ("This block …") was evaluated and rejected:
/// "This block party turns chaotic…" is a legitimate summary a false
/// positive would destroy. The cost of a missed meta-sentence is one ugly
/// list row; the cost of a false positive is a destroyed scene summary.
#[must_use]
pub fn is_meta_summary(summary: &str) -> bool {
    let folded = grounded_text(summary).to_lowercase();
    !folded.is_empty()
        && META_SUMMARY_MARKERS
            .iter()
            .any(|marker| contains_marker_word(&folded, marker))
}

/// Boundary-aware marker match (CodeRabbit review, issue #668): a marker
/// must end at a non-alphabetic boundary so a SUBSTRING of real content
/// can never trigger it — "keine handlung" must not match inside
/// "keine Handlungsmöglichkeit und flieht", which describes what the
/// scene's figure does, not the block's emptiness.
pub(super) fn contains_marker_word(haystack: &str, marker: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = haystack[from..].find(marker) {
        let end = from + rel + marker.len();
        let boundary = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphabetic());
        if boundary {
            return true;
        }
        from = end;
    }
    false
}

/// Deterministic post-extraction guard (issue #668): the hardened prompt
/// (issue #607) bans meta-summaries, but a prompt is an instruction, not a
/// guarantee — the test session's model ignored the ban in 45 of 95 scenes
/// and the garbage flowed through preview → apply → projection → app.
///
/// This is the #607 intent enforced mechanically, independent of model
/// compliance: a summary that describes the block's shape/emptiness instead
/// of scene content is set to `null` before the preview is stored. Returns
/// whether a rewrite happened so the caller can log/count it (prompt/model
/// regression observability).
pub fn sanitize_meta_summary(scene: &mut DraftScene) -> bool {
    match scene.summary.as_deref() {
        Some(summary) if is_meta_summary(summary) => {
            scene.summary = None;
            true
        }
        _ => false,
    }
}

/// The `Uncertainty.field` a missing TL;DR is reported under (issue #1081).
///
/// The reviewer reads this string verbatim and the acknowledgement is keyed on
/// `(scene_index, field)`, so it must match the name the extraction already uses
/// for the concept elsewhere — [`crate::ai::completeness::CompletenessField::Synopsis`] is the post-apply
/// half of the same fact (`"summary"` is the extraction-side name of it).
pub const UNCERTAINTY_FIELD_SUMMARY: &str = "summary";

/// The action-word count at which a chunk is expected to yield a TL;DR
/// (issue #1081).
///
/// Measured on the Golden Corpus (5 scripts, 209 scene chunks, 2026-12), with the
/// cast and cut-reference lines excluded (see [`block_body_states_prose`]): the
/// documents' cross-cut stubs — a block whose entire body is the day marker, the
/// cast list and a `Wechselschnitt mit Bild <n>` reference — state at most **13**
/// alphabetic words, and the SHORTEST block with real action prose states **40**.
/// Nothing in the corpus falls in between. This threshold sits inside that
/// measured gap, so it never expects a summary from a stub and never excuses one
/// from a prose block. Re-measure before moving it; the number is a corpus
/// measurement, not a judgement.
pub const SUMMARY_PROSE_MIN_WORDS: usize = 24;

/// Whether a chunk body states prose a TL;DR can summarise (issue #1081).
///
/// Counts alphabetic whitespace-split tokens, but **skips the lines a cross-cut
/// stub is made of**: a numbered cast-list entry (`1. JULIA BERGER`, short by
/// construction) and a cut reference (`Im Wechselschnitt mit Szene 34`, a bare
/// `Bild 15`). A long cast list is not action — a block naming thirty figures and
/// stating no prose at all would otherwise pass the threshold, buy a repair it can
/// never satisfy and then report a gap that is not one.
///
/// Everything else counts, day markers and dialogue markers included, because
/// that is the count [`SUMMARY_PROSE_MIN_WORDS`] was calibrated against.
#[must_use]
pub fn block_body_states_prose(body: &str) -> bool {
    let mut words = 0usize;
    for line in body.lines() {
        if is_cast_or_reference_line(line) {
            continue;
        }
        words = words.saturating_add(
            line.split_whitespace()
                .filter(|word| word.chars().any(char::is_alphabetic))
                .count(),
        );
    }
    words >= SUMMARY_PROSE_MIN_WORDS
}

/// The words a bare cut or picture reference is made of.
pub(super) const REFERENCE_WORDS: &[&str] =
    &["im", "wechselschnitt", "mit", "szene", "bild", "foto"];

/// Whether one line of a script chunk is a marker, a cast-list entry or a cut
/// reference — never action.
///
/// The three shapes come from the corpus' stubs, which sit in their own block
/// between two scenes (`Tag 1` / `1. JULIA BERGER` … / `Im Wechselschnitt mit
/// Szene 3` / `***`):
///
/// - a day marker (`Tag 1`);
/// - a cut or picture reference: EVERY alphabetic word belongs to
///   [`REFERENCE_WORDS`] and the line states a number (`Im Wechselschnitt mit
///   Szene 34`, `Bild 15`). Matching the whole form, never the word, is what keeps
///   an action sentence countable when it merely mentions a cut or a photo — a body
///   opening with `Foto und Brief liegen auf dem Tisch, als Julia …` is action
///   (review round 5);
/// - a numbered cast entry — at most five words (`12 MATTEO MOREAU (NUR STIMME)`)
///   and no colon, because a colon marks a speaker cue: `1. JULIA: Bleib bitte
///   hier.` is short numbered DIALOGUE and keeps counting.
pub(super) fn is_cast_or_reference_line(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some(first) = words.first() else {
        // A blank line states nothing either way.
        return false;
    };
    let alphabetic: Vec<String> = words
        .iter()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphabetic())
                .to_lowercase()
        })
        .filter(|word| !word.is_empty())
        .collect();
    let has_digit = line.chars().any(|c| c.is_ascii_digit());
    if alphabetic == ["tag"] && has_digit {
        return true;
    }
    if !alphabetic.is_empty()
        && has_digit
        && alphabetic
            .iter()
            .all(|word| REFERENCE_WORDS.contains(&word.as_str()))
    {
        return true;
    }
    let ordinal = first.trim_end_matches(['.', ')']);
    // The ordinal's own period is part of the number, not a sentence terminator.
    let rest = line.trim_start().strip_prefix(first).unwrap_or_default();
    !ordinal.is_empty()
        && ordinal.chars().all(|c| c.is_ascii_digit())
        && words.len() <= 5
        // A cast entry is a NAME, so it carries neither a speaker cue nor a
        // sentence: `2 Männer betreten den Raum.` is short and numeric-first but
        // states a whole action sentence (review round 7).
        && !rest.contains(':')
        && !rest.chars().any(|c| matches!(c, '.' | '!' | '?'))
}

/// Whether a script block states ACTION at all — the gate for REPORTING a missing
/// TL;DR (issue #1081, review round 5).
///
/// Deliberately weaker than [`block_body_states_prose`], which decides whether a
/// paid re-request is worth it: a short action scene (`Ben prüft die Kostüme.`) sits
/// far below that threshold, yet its blank synopsis is a model gap the reviewer must
/// see. So the two questions have two gates — the money is spent on
/// [`SUMMARY_PROSE_MIN_WORDS`], the note is written for a single action sentence.
///
/// A cast list and a cross-cut stub answer `false` because they state no sentence:
/// no `.`/`!`/`?`, no mixed case, and only names between the markers. Measured on
/// the Golden Corpus (209 script chunks): exactly the 23 cross-cut stubs state no
/// action line, and no chunk with an action sentence falls below the prose
/// threshold — the two gates agree on every measured document.
#[must_use]
pub fn block_body_states_action(body: &str) -> bool {
    // Sentence evidence is read ACROSS lines (review round 7): a PDF column wraps
    // `Ben prüft die` / `Kostüme.`, and the full stop that makes it a sentence
    // arrives one line later. Case is deliberate evidence in neither direction — an
    // uppercase `JULIA RENNT LOS.` is a sentence too — so the only discriminator
    // left is the sentence terminator, which names, markers and references never
    // carry.
    let mut words_since_terminator = 0usize;
    for line in body.lines() {
        if is_cast_or_reference_line(line) {
            continue;
        }
        words_since_terminator = words_since_terminator.saturating_add(
            line.split_whitespace()
                .filter(|word| word.chars().any(char::is_alphabetic))
                .count(),
        );
        if line.chars().any(|c| matches!(c, '.' | '!' | '?')) && words_since_terminator >= 2 {
            return true;
        }
        if line.chars().any(|c| matches!(c, '.' | '!' | '?')) {
            words_since_terminator = 0;
        }
    }
    false
}

/// Whether a free-text field carries content a reviewer can read.
///
/// Whitespace-only is blank: the extraction writes `" "` for a synopsis it could
/// not ground, so a bare `Some` check would treat an empty card as written. This
/// is the ONE definition of "the field carries text" — [`has_summary`] and the
/// apply's `CompletenessField::Synopsis` verdict both read it instead of each
/// re-deriving it (issue #1081).
#[must_use]
pub fn carries_text(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

/// Whether `scene` carries a TL;DR a reviewer can read (issue #1081).
///
/// [`carries_text`] over [`DraftScene::summary`]: the extraction writes `" "` for a
/// synopsis it could not ground, so a `Some` check alone would treat a blank card
/// as summarised.
#[must_use]
pub fn has_summary(scene: &DraftScene) -> bool {
    carries_text(scene.summary.as_deref())
}
