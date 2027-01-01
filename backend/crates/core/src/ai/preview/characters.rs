// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::document::{CastDirectory, CastDirectoryEntry};
use crate::ai::preview::chunk_context::SceneChunk;
use crate::ai::preview::outfits::resolve_character_category;
use crate::ai::preview::schedule::Uncertainty;
use crate::ai::preview::types::{DraftCharacter, DraftScene};

/// Fold a quoted fragment for the grounding check: case-insensitively, and with
/// every run of whitespace collapsed to a single space.
///
/// Whitespace must be folded because a screenplay wraps dialogue and action over
/// lines and a model quoting across the wrap emits one space where the document
/// has a newline. Without this a genuinely quoted fragment fails the check purely
/// because of the line break — a false rejection, and the more typeset the
/// script, the more often it fires. Word content is still compared verbatim: no
/// stemming and no Unicode folding of `ss`/`ß` or `ae`/`ä`, because past this
/// point the check stops proving the text actually said it.
pub(super) fn grounded_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Normalise a character name into the identity key that binds an outfit to its
/// figure and deduplicates one figure across the scenes of a single preview.
///
/// Only case and whitespace are folded away. Models write the same figure as
/// `BEN`, `Ben` and ` ben ` inside one run (observed live), and a trailing space
/// must not turn a figure's outfit into an orphan. Nothing else is normalised:
/// `Anna Maria` and `Ann Maria` stay distinct on purpose, because folding more
/// would be the fuzzy matching the apply spec forbids.
pub fn character_identity(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_space = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Name tokens of a scene cue or cast entry, with trailing parentheticals and
/// punctuation removed (`"Dr. Leyla Sherbaz (8, OT)"` → `["dr", "leyla",
/// "sherbaz"]`). Deliberately conservative: every token must be at least two
/// characters, so a bare initial can never identify a figure.
pub(super) fn name_without_parenthetical(name: &str) -> &str {
    name.rfind('(')
        .filter(|_| name.trim_end().ends_with(')'))
        .map_or(name, |open| name[..open].trim_end())
}

pub(super) fn identity_tokens(name: &str) -> Vec<String> {
    let base = name_without_parenthetical(name);
    base.split_whitespace()
        .map(|token| {
            token
                .trim_matches(|character: char| !character.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|token| token.chars().count() >= 2)
        .collect()
}

/// The alphanumeric runs of `name`, with case preserved (issue #1080).
///
/// Deliberately NOT [`identity_tokens`]: that helper folds case away and drops
/// one-letter tokens, because it feeds the FUZZY cast-directory lookup
/// ([`cast_directory_matches`]) and [`is_generic_role`], where a one-letter token
/// would match half the cast. The question [`names_a_figure`] asks is weaker —
/// can this value name anybody at all — so a one-letter role (`M`, `K`) IS an
/// identity, and the case is evidence in its own right
/// ([`is_extraction_vocabulary`]).
pub(super) fn alphanumeric_runs(name: &str) -> Vec<&str> {
    let mut runs = Vec::new();
    let mut start = None;
    for (index, character) in name.char_indices() {
        match (character.is_alphanumeric(), start) {
            (true, None) => start = Some(index),
            (false, Some(begin)) => {
                runs.push(&name[begin..index]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(begin) = start {
        runs.push(&name[begin..]);
    }
    runs
}

/// The answer's own structural delimiters, which a document never prints around
/// a figure's name (issue #1080).
///
/// A screenplay names a figure with letters, digits and at most the punctuation
/// of a printed name (`Dr.`, `Anna-Katharina`, `O'Brien`, `Müller, Hans`,
/// `ANNA:`), so a brace, a bracket or an angle bracket in the value means the
/// model wrote a fragment of its own answer rather than a name — measured live on
/// `292.pdf`: `}]}],`, `:{`, ` }` and `>LEYLA SHERBAZ`. Three characters are
/// deliberately NOT in this set: the comma and the colon, because a cast list
/// prints `Müller, Hans` and a cue prints `ANNA:`, and the quote, because a model
/// echoing a value can wrap a REAL name in one (`"LEYLA"`) — and losing that
/// figure is worse than keeping its quotes, since a quoted fragment still fails
/// on a brace or on its missing identity token.
pub(super) const JSON_DEBRIS: &[char] = &['{', '}', '[', ']', '<', '>'];

/// The extraction's own vocabulary — the field names of the answer schema the
/// extraction prompt asks for, and the placeholder-shaped words it describes
/// them with (issue #1080).
///
/// A lowercase word from this list is never a figure's name: it is the server's
/// own field vocabulary arriving in the `name` slot of an answer (`draft_ref`,
/// `category_name` were measured live on the same document, one run apart). The
/// list is matched CASE-SENSITIVELY on purpose — see
/// [`is_extraction_vocabulary`] for why `kind` is vocabulary while the German
/// child role `KIND` is a figure.
pub(super) const EXTRACTION_VOCABULARY: &[&str] = &[
    "category",
    "character",
    "characters",
    "description",
    "draft",
    "episode",
    "field",
    "json",
    "kind",
    "location",
    "mood",
    "name",
    "note",
    "notes",
    "null",
    "number",
    "origin",
    "outfit",
    "outfits",
    "piece",
    "pieces",
    "provenance",
    "quote",
    "ref",
    "scene",
    "score",
    "script",
    "shooting",
    "summary",
    "title",
    "uncertainties",
    "uncertainty",
    "value",
];

/// Whether `word` is one of the extraction's own field names rather than a word
/// of a printed name (issue #1080).
pub(super) fn is_extraction_vocabulary(word: &str) -> bool {
    // A figure's name carries a capital letter: a cast list prints a role as
    // `LEYLA`, `Ben` or `KIND 1`, while the answer's own field names are
    // lowercase (`kind`, `draft`, `ref`). That capital is the whole difference,
    // and it is what keeps the German child role `KIND` — a real figure — out of
    // the rejection while the schema's `kind` stays in it. Getting this wrong is
    // a silent loss of a cast member, the direction the predicate must never
    // err in (CodeRabbit finding r4888650348).
    word.chars().all(|character| !character.is_uppercase()) && EXTRACTION_VOCABULARY.contains(&word)
}

/// Whether `name` can identify a figure at all (issue #1080).
///
/// [`DraftCharacter::name`] is documented as the script's verbatim wording, but
/// a malformed model answer writes its own debris into the field: punctuation
/// that identifies nobody (`.`), a truncated JSON fragment (`}]}],`), or the
/// extraction's field vocabulary (`draft_ref`). A live run of `292.pdf` put nine
/// such values into the season's cast list, where each took part in the
/// completeness verdict like a real figure.
///
/// The predicate is three-fold and deliberately conservative — a false negative
/// is one junk cast row, a false positive silently loses a real figure:
///
/// 1. no [`JSON_DEBRIS`] character (a printed name never carries one);
/// 2. no underscore (a printed name never carries one, so every snake_case value
///    is a field of the answer schema — `draft_ref`, `category_name` — or a
///    placeholder the prompt used, `name_placeholder`, both measured live);
/// 3. at least one alphanumeric run of ANY length that is not the answer's own
///    lowercase vocabulary. Any length, because `M` and `K` are roles a script
///    prints and the weaker question here — does this name anybody — must not
///    inherit the two-character rule of [`identity_tokens`], which keeps the
///    fuzzy cast-directory lookup conservative and has nothing to say about
///    validity (CodeRabbit finding r4888650356).
///
/// `>LEYLA SHERBAZ` fails (1) on the JSON delimiter it carries; `LEYLA SHERBAZ`
/// answers `true`, so dropping the fragment never takes the real name with it.
/// `:` and `.` carry no run at all and fail (3).
#[must_use]
pub fn names_a_figure(name: &str) -> bool {
    if name.contains('_') {
        return false;
    }
    if name
        .chars()
        .any(|character| JSON_DEBRIS.contains(&character))
    {
        return false;
    }
    alphanumeric_runs(name)
        .into_iter()
        .any(|run| !is_extraction_vocabulary(run))
}

/// Keep only the draft characters of `scene` that can identify a figure and
/// return the dropped values so the caller can report them (issue #1080).
///
/// Server-side on purpose, exactly like [`super::outfits::verify_draft_outfits`]: the prompt asks
/// the model for a verbatim name, but a prompt is an instruction, not a
/// guarantee. The drop is per CHARACTER, never per row — a scene that names
/// `LEYLA SHERBAZ` and `:` keeps the figure, its category and its looks and
/// loses only the fragment. An outfit of a dropped value is dropped by
/// [`super::outfits::verify_draft_outfits`] afterwards, because its figure is no longer listed.
pub fn verify_draft_characters(scene: &mut DraftScene) -> Vec<String> {
    let mut dropped = Vec::new();
    scene.characters.retain(|character| {
        if names_a_figure(&character.name) {
            return true;
        }
        dropped.push(character.name.clone());
        false
    });
    dropped
}

/// The figure name a script line states as a cast entry or a dialogue cue, when
/// the WHOLE line is that name — never a prose line that merely mentions one or
/// a dialogue line such as `Heiko?!`, and never wrapped dialogue after a cue
/// (CodeRabbit review, PR #1109). Returns the name and whether the line is an
/// explicit speaker cue (`ANNA:` / `ANNA: Bleib hier.`).
pub(super) fn cast_line_candidate(line: &str) -> Option<(&str, bool)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A speaker cue may carry dialogue on the same line: `ANNA: Bleib hier.`
    let speaker_cue = trimmed.contains(':');
    let cue = trimmed
        .split_once(':')
        .map_or(trimmed, |(cue, _)| cue)
        .trim();
    // A numbered cast entry (`12 MATTEO MOREAU (NUR STIMME)`) drops its ordinal.
    let cue = cue
        .split_once(char::is_whitespace)
        .map_or(cue, |(first, rest)| {
            let digits = first.trim_end_matches(['.', ')']);
            if !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit()) {
                rest.trim_start()
            } else {
                cue
            }
        });
    let candidate = name_without_parenthetical(cue).trim();
    let is_dialogue = candidate.chars().any(|character| {
        matches!(
            character,
            '?' | '!' | ';' | '"' | '\u{201e}' | '\u{201c}' | '\u{201d}' | '\u{2026}'
        )
    }) || candidate.ends_with('.');
    candidate
        .chars()
        .any(char::is_alphabetic)
        .then_some((candidate, speaker_cue))
        .filter(|(candidate, _)| !is_dialogue && !candidate.is_empty())
}

/// Whether a standalone (non-cue) line states the complete declared name, not a
/// fragment that the unique-token lookup would fuzzy-match (`Heiko`). Honorific
/// prefixes are ignored so `MATTEO MOREAU` still matches `Dr. Matteo Moreau`.
pub(super) fn same_declared_name(candidate: &str, entry: &CastDirectoryEntry) -> bool {
    fn name_tokens(name: &str) -> Vec<String> {
        identity_tokens(name)
            .into_iter()
            .filter(|token| !matches!(token.as_str(), "dr" | "prof" | "med" | "dipl" | "ing"))
            .collect()
    }
    let candidate_tokens = name_tokens(candidate);
    let entry_tokens = name_tokens(&entry.canonical_name);
    !candidate_tokens.is_empty()
        && candidate_tokens.len() == entry_tokens.len()
        && candidate_tokens
            .iter()
            .all(|token| entry_tokens.contains(token))
}

/// Recover a figure the cast sheet declares and the scene block NAMES, when the
/// extraction omitted it from the row's `characters` (issue #1107).
///
/// The cast directory is authoritative for a declared figure (issue #961), but
/// it was only consulted for the figures the model remembered to return: a
/// `KOMPARSEN` name that appeared solely on a scene's cast-list line was lost
/// whenever the model left it out of the JSON, so the season read model never
/// received it (measured on `293.pdf` / `Drehbuch_1.pdf`). The guard restores
/// only names the block actually states on its own line (a cast entry or cue),
/// so it never invents a figure from prose or promotes an unlisted word; the
/// regular category ladder then classifies the recovered entry.
///
/// Idempotent: a figure already in the row (under any spelling the directory
/// matches) is not added twice. Returns the canonical names added.
pub fn recover_declared_cast(
    scene: &mut DraftScene,
    scene_text: &str,
    directory: &CastDirectory,
) -> Vec<String> {
    if directory.is_empty() {
        return Vec::new();
    }
    let mut mentioned: Vec<&CastDirectoryEntry> = Vec::new();
    // After an explicit cue ending in `:`, lines indented deeper belong to its
    // wrapped dialogue block and are never candidates (e.g. `ANNA:` followed by
    // an indented `Heiko`).
    let mut dialogue_cue_indent: Option<usize> = None;
    for line in scene_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            dialogue_cue_indent = None;
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if dialogue_cue_indent.is_some_and(|cue_indent| indent > cue_indent) {
            continue;
        }
        dialogue_cue_indent = None;
        let Some((candidate, speaker_cue)) = cast_line_candidate(line) else {
            continue;
        };
        if speaker_cue && trimmed.ends_with(':') {
            dialogue_cue_indent = Some(indent);
        }
        for entry in cast_directory_matches(candidate, directory) {
            if !speaker_cue && !same_declared_name(candidate, entry) {
                continue;
            }
            if !mentioned
                .iter()
                .any(|known| known.normalized_identity == entry.normalized_identity)
            {
                mentioned.push(entry);
            }
        }
    }
    let mut added = Vec::new();
    for entry in mentioned {
        // Bind an outfit that names a recovered figure under the script's cue
        // spelling (`HEIKO NEUBERT (OT)`) to the canonical recovered identity,
        // before the outfit verifier compares plain character identities. An
        // unmatched outfit keeps its name and is rejected as before.
        for outfit in &mut scene.outfits {
            let matches = cast_directory_matches(&outfit.character_name, directory);
            if !matches.is_empty()
                && matches
                    .iter()
                    .all(|matched| matched.normalized_identity == entry.normalized_identity)
            {
                outfit.character_name.clone_from(&entry.canonical_name);
            }
        }
        let already_present = scene.characters.iter().any(|character| {
            names_a_figure(&character.name)
                && cast_directory_matches(&character.name, directory)
                    .iter()
                    .any(|matched| matched.normalized_identity == entry.normalized_identity)
        });
        if already_present {
            continue;
        }
        scene.characters.push(DraftCharacter {
            name: entry.canonical_name.clone(),
            category: entry.declared_category,
        });
        added.push(entry.canonical_name.clone());
    }
    added
}

/// Honorifics and function words that never identify a figure on their own.
/// Used only by [`recover_unplaced_declared_cast`]'s prose fallback, where the
/// distinctive words of a declared cast name must ALL occur in one scene's
/// text before that scene can claim the figure.
pub(super) const DECLARED_NAME_HONORIFICS: &[&str] =
    &["dr", "prof", "med", "dipl", "ing", "van", "von", "de"];
pub(super) const DECLARED_NAME_FUNCTION_WORDS: &[&str] = &[
    "mit", "und", "der", "die", "das", "dem", "den", "des", "ein", "eine", "einer", "einem",
    "einen", "am", "an", "im", "in", "zu", "zur", "zum", "auf", "für", "bei", "aus", "vor",
];

/// Lower-case alphanumeric words of a name or of a scene's text.
pub(super) fn cast_name_words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The words of a declared cast name that actually distinguish it: honorifics,
/// articles and prepositions are dropped so `Mutter mit Kind` reduces to
/// `["mutter", "kind"]` and `Dr. Kai Hoffmann` to `["kai", "hoffmann"]`.
pub(super) fn distinctive_declared_name_words(name: &str) -> Vec<String> {
    cast_name_words(name_without_parenthetical(name))
        .into_iter()
        .filter(|word| word.chars().count() >= 2)
        .filter(|word| {
            !DECLARED_NAME_HONORIFICS.contains(&word.as_str())
                && !DECLARED_NAME_FUNCTION_WORDS.contains(&word.as_str())
        })
        .collect()
}

/// Recover a declared cast-directory figure that NO preview row carries, when
/// EXACTLY ONE scene's own text names every distinctive word of it (issue #1107
/// follow-up, corpus run 49402933236).
///
/// [`recover_declared_cast`] restores a figure the block prints on a cast/cue
/// line of its own. A `KOMPARSEN` role that the script only describes in an
/// action line — `292.pdf` declares `Mutter mit Kind` on page 2 and its scene 28
/// passes "eine junge Mutter mit einem kleinen, fröhlichen Mädchen" — never has
/// such a line, so when the model omits it the read model loses a figure the
/// document declares. This document-level fallback considers ONLY a directory
/// entry that is absent from EVERY row, requires at least two distinctive words
/// (so one-word generic roles like `Schwester` never match prose noise), and
/// attaches it only when exactly one scene contains ALL of those words; an
/// ambiguous or unmatched figure is left alone rather than guessed.
///
/// Returns each restored figure's row, canonical name and category conflict
/// uncertainty. Idempotent: an entry any row already resolves to is skipped.
pub fn recover_unplaced_declared_cast(
    scenes: &mut [DraftScene],
    scene_texts: &[&str],
    directory: &CastDirectory,
) -> Vec<RecoveredDeclaredCast> {
    if directory.is_empty() || scenes.is_empty() || scene_texts.len() != scenes.len() {
        return Vec::new();
    }
    let mut present: Vec<String> = Vec::new();
    for scene in scenes.iter() {
        for character in &scene.characters {
            if !names_a_figure(&character.name) {
                continue;
            }
            for entry in cast_directory_matches(&character.name, directory) {
                if !present.contains(&entry.normalized_identity) {
                    present.push(entry.normalized_identity.clone());
                }
            }
        }
    }
    let scene_words: Vec<Vec<String>> = scene_texts
        .iter()
        .map(|text| cast_name_words(text))
        .collect();
    let mut added = Vec::new();
    for entry in &directory.entries {
        if !names_a_figure(&entry.canonical_name) || present.contains(&entry.normalized_identity) {
            continue;
        }
        let words = distinctive_declared_name_words(&entry.canonical_name);
        if words.len() < 2 {
            continue;
        }
        let mut matching_scenes: Vec<usize> = Vec::new();
        for (index, words_in_scene) in scene_words.iter().enumerate() {
            if words.iter().all(|word| words_in_scene.contains(word)) {
                matching_scenes.push(index);
            }
        }
        let [index] = matching_scenes.as_slice() else {
            continue;
        };
        let (category, uncertainty) =
            resolve_character_category(&entry.canonical_name, *index, directory, &[], &[]);
        let Some(scene) = scenes.get_mut(*index) else {
            continue;
        };
        scene.characters.push(DraftCharacter {
            name: entry.canonical_name.clone(),
            category,
        });
        present.push(entry.normalized_identity.clone());
        added.push(RecoveredDeclaredCast {
            scene_index: *index,
            name: entry.canonical_name.clone(),
            uncertainty,
        });
    }
    added
}

/// One figure restored by [`recover_unplaced_declared_cast`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredDeclaredCast {
    /// Row index the figure was attached to.
    pub scene_index: usize,
    /// Canonical declared name added to that row.
    pub name: String,
    /// Category-conflict uncertainty from [`resolve_character_category`], if
    /// the directory declares the same figure under conflicting categories.
    pub uncertainty: Option<Uncertainty>,
}

pub(super) fn has_background_marker(name: &str) -> bool {
    let folded = name.to_uppercase().replace(['.', '(', ')'], " ");
    folded.split_whitespace().any(|token| {
        matches!(
            token,
            "OT" | "OFF-TEXT" | "STATIST" | "STATISTIN" | "KOMPARSE" | "KOMPARSEN"
        )
    })
}

/// Deterministic cast-directory lookup (issue #961): exact normalized identity
/// first, then a unique given-name/surname token match. A token shared by two
/// entries is ambiguous and deliberately does NOT match.
pub fn cast_directory_matches<'a>(
    name: &str,
    directory: &'a CastDirectory,
) -> Vec<&'a CastDirectoryEntry> {
    // A cue's trailing `(OT)` / `(8, OT)` is not part of the figure's name —
    // the same fold the season-cast lookup below uses.
    let identity = character_identity(name_without_parenthetical(name));
    let exact: Vec<&CastDirectoryEntry> = directory
        .entries
        .iter()
        .filter(|entry| entry.normalized_identity == identity)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let tokens = identity_tokens(name);
    if tokens.is_empty() {
        return Vec::new();
    }
    directory
        .entries
        .iter()
        .filter(|entry| {
            let entry_tokens = identity_tokens(&entry.canonical_name);
            tokens.iter().all(|token| entry_tokens.contains(token))
                && tokens.iter().any(|token| {
                    directory
                        .entries
                        .iter()
                        .filter(|other| identity_tokens(&other.canonical_name).contains(token))
                        .count()
                        == 1
                })
        })
        .collect()
}

pub(super) const GENERIC_ROLE_WORDS: &[&str] = &[
    "PASSANT",
    "PASSANTIN",
    "PFLEGER",
    "PFLEGERIN",
    "KOMPARSE",
    "KOMPARSEN",
    "STATIST",
    "STATISTIN",
    "EXTRA",
];

pub(super) fn is_generic_role(name: &str) -> bool {
    identity_tokens(name).iter().any(|token| {
        GENERIC_ROLE_WORDS.iter().any(|role| {
            token.eq_ignore_ascii_case(role) || token.to_ascii_uppercase().starts_with(role)
        })
    })
}

/// Generic background roles with NO indented dialogue anywhere in the script
/// (ladder step 4 of issue #961). A cue followed by an indented lowercase line
/// is evidence of dialogue; an outline stub or a cast-only mention is not.
#[must_use]
pub fn zero_dialogue_generic_roles(chunks: &[SceneChunk]) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut speaking: Vec<String> = Vec::new();
    for chunk in chunks {
        let mut pending_cue: Option<String> = None;
        for line in chunk.text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            // `ANNA (30): Hallo.` is a cue with dialogue on the same line:
            // split at the FIRST colon, not at a trailing one. The length cap
            // below belongs to the cue, not to the dialogue that follows.
            let cue = trimmed
                .split_once(':')
                .map_or(trimmed, |(cue, _)| cue)
                .trim();
            let letters = cue
                .chars()
                .filter(|character| character.is_alphabetic())
                .count();
            let looks_like_cue = cue.chars().count() <= 40
                && letters >= 2
                && cue
                    .chars()
                    .filter(|character| character.is_alphabetic())
                    .all(char::is_uppercase);
            if looks_like_cue {
                let identity = character_identity(cue);
                if is_generic_role(cue) && !candidates.contains(&identity) {
                    candidates.push(identity.clone());
                }
                // `PFLEGER 2: Hallo.` speaks on the cue line itself; without
                // this the role falls through to the `Extra` default.
                let inline_dialogue = trimmed
                    .split_once(':')
                    .map_or("", |(_, dialogue)| dialogue)
                    .trim();
                if !inline_dialogue.is_empty() && !speaking.contains(&identity) {
                    speaking.push(identity.clone());
                }
                pending_cue = Some(identity);
                continue;
            }
            if (line.starts_with(' ') || line.starts_with('\t'))
                && trimmed.chars().count() > 2
                && trimmed.chars().any(char::is_lowercase)
                && let Some(identity) = pending_cue.as_ref()
                && !speaking.contains(identity)
            {
                speaking.push(identity.clone());
            }
        }
    }
    candidates
        .into_iter()
        .filter(|identity| !speaking.contains(identity))
        .collect()
}
