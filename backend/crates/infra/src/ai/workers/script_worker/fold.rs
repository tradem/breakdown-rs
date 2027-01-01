// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use breakdown_core::ai::{
    DraftOutfit, DraftScene, UNCERTAINTY_FIELD_CHARACTERS, UNCERTAINTY_FIELD_SUMMARY,
    resolve_outfit_character_refs, sanitize_meta_summary, scene_heading_key,
    verify_draft_outfits_with_normalized,
};

/// Source bytes of one chunk exactly as the model receives them (issue #762).
///
/// `process_segmented` assembles the request body as `format!("{heading}\n{text}")`,
/// so the byte budget must count those same three parts: a budget measured on
/// the raw document would make the published fraction drift away from the work
/// that is actually left.
/// Whether a model row beyond the first merely restates the heading of the chunk
/// it came from (issue #1023).
///
/// The deterministic chunker cuts one block per scene the document declares, so a
/// row that says nothing but the chunk heading again is the block's own layout
/// residue being read as a new scene. The comparison runs on the same normalized
/// key the index alignment uses (`scene_heading_key`: label, day column and
/// whitespace folded away), and accepts a trailing `(2)` / `(3)` numbering suffix —
/// the exact shape the measured over-production took
/// (`65. I/T - KLINIKUM / PATIENTENZIMMER EDDI (2) … (11)`).
pub(in crate::ai) fn restates_chunk_heading(scene: &DraftScene, chunk_heading: &str) -> bool {
    let chunk_key = scene_heading_key(chunk_heading);
    if chunk_key.is_empty() {
        return false;
    }
    let row_key = scene_heading_key(&scene.draft_ref);
    if row_key == chunk_key {
        return true;
    }
    row_key.strip_prefix(&chunk_key).is_some_and(|rest| {
        // The remainder must be a COMPLETE numbering suffix — `(`, one or more
        // ASCII digits, `)` and then nothing (issue #1023 review). Accepting any
        // remainder that merely STARTS with `(` and a digit folded a genuinely
        // different set into the chunk's scene: `I/T - KLINIKUM / PATIENTENZIMMER
        // EDDI (2) / FLUR` matched a chunk ending in `EDDI` and lost its content
        // and its row.
        let Some(inner) = rest.trim_start().strip_prefix('(') else {
            return false;
        };
        let Some(digits) = inner.strip_suffix(')') else {
            return false;
        };
        !digits.is_empty() && digits.chars().all(|digit| digit.is_ascii_digit())
    })
}

/// One chunk's model rows after the issue-#1023 fold.
///
/// The deterministic chunker cuts one block per scene the document declares, so a
/// block cannot own two scene identities. Everything a folded row extracted is
/// merged into the row that survives, and every doubt keeps pointing at a row that
/// exists.
pub(in crate::ai) struct FoldedChunkRows {
    /// The rows that survive, in order; the first one is the chunk's own scene.
    pub(in crate::ai) rows: Vec<DraftScene>,
    /// Retained position of every ORIGINAL model row — a folded row maps to the
    /// row its content was merged into. This is what an uncertainty's
    /// `scene_index` must be remapped through.
    pub(in crate::ai) retained: Vec<usize>,
    /// How many rows were folded away (`scenes_folded`).
    pub(in crate::ai) folded: usize,
    /// Verbatim `draft_ref`s of folded rows that did NOT restate the chunk
    /// heading: distinct content, so the reviewer is told instead of being handed
    /// one row that silently absorbed another scene.
    pub(in crate::ai) unreconciled: Vec<String>,
    /// Folded rows whose value CONFLICTED with the retained row's (the retained
    /// one wins; the other is named here so the loss is visible).
    pub(in crate::ai) conflicts: Vec<String>,
    /// The chunk declares ONE scene, answered with SEVERAL rows, and none of them
    /// restates its heading: response order decided which row carries the document's
    /// scene number (issue #1023 review).
    pub(in crate::ai) heading_unmatched: bool,
    /// A meta-summary was dropped by the fold's own sanitize. The later
    /// `sanitize_meta_summary` then sees `None` and reports nothing, which would silently
    /// lose the #722 rewrite signal (telemetry counter and scoring guard flag) — so the
    /// fold carries it (issue #1023 review).
    pub(in crate::ai) summary_rewritten: bool,
}

/// The scene number a preview row carries when the DOCUMENT states one for the
/// chunk it came from (issue #1023 review).
///
/// Server-side truth is not a fallback here: once the ordered alignment bound the
/// chunk to an index entry, the document's number IS the row's identity, and a
/// model that answered a different number (`8` for the index's `7`) must not
/// repoint the row — `scene_details()` and the apply mapping follow
/// `scene_number`. The model's number survives only where the document states
/// none (a script without a scene index).
pub(in crate::ai) fn retained_scene_number(
    document_number: Option<u32>,
    model_number: Option<u32>,
) -> Option<u32> {
    document_number.or(model_number)
}

/// Fold the model rows a chunk's single document scene does not own (issue #1023,
/// review round 1).
///
/// Two shapes fold into the chunk's first row:
///
/// - a row that merely RESTATES the chunk heading — the block's own layout residue
///   read as a second scene (the measured `292.pdf` mode: 71 rows for 40 scenes, one
///   scene split into eleven rows carrying an identical summary);
/// - when `one_scene_per_block` (the chunk carries the document's scene number),
///   ANY further row — the document declares one scene for this block, so a second
///   row cannot be a scene identity of its own. Its content is merged and the fold
///   is reported, never silently accepted as an extra scene.
///
/// `one_scene_per_block` is the document-level statement "the scene list the
/// document prints and the blocks the chunker cut agree", decided by the caller
/// from `declared_scene_count == chunk_count`. It is `false` for a document that
/// prints no index — there the chunker's cut is not a scene contract, and
/// multi-row chunks are the pre-#1023 behaviour.
pub(in crate::ai) fn fold_chunk_rows(
    rows: Vec<DraftScene>,
    chunk_heading: &str,
    chunk_text: (&str, &str),
    one_scene_per_block: bool,
) -> FoldedChunkRows {
    let original_len = rows.len();
    let mut rows = rows;
    // Issue #1089 (lever 1, CodeRabbit review): consume every outfit's
    // self-reference on the ORIGINAL row, BEFORE any two rows are merged.
    //
    // `character_ref` is a position in the SAME row's `characters` list (see
    // [`DraftOutfit::character_ref`]), and the merge below appends a folded row's
    // cast AFTER the retained row's — so a ref resolved afterwards is read against
    // another answer's list. The shape that breaks: the retained row lists
    // `[ANNA]`, the folded one lists `[BEN]` and gives BEN's look
    // `character_ref = 0`; the merged cast is `[ANNA, BEN]`, the ref binds ANNA,
    // and the grounding check accepts the outfit because its quote is present and
    // ANNA is listed — the stored preview puts BEN's look on ANNA with no
    // uncertainty anywhere.
    //
    // Resolved HERE rather than at the worker's call site so every path that folds
    // rows is covered by construction: the fresh answer, a resumed chunk's stored
    // payload, and the bounded re-request's own answer all reach the merge through
    // this function. A ref that does NOT bind (an out-of-range index) is consumed
    // as well, so nothing survives to be rebound against the merged list later.
    for row in &mut rows {
        resolve_outfit_character_refs(row);
    }
    // The chunk's OWN row is the one that RESTATES its heading — never merely the first
    // one the model happened to answer (`[LABOR, OP]` for a chunk headed `OP` must keep
    // `OP`, because the document's scene number is stamped onto the retained row; issue
    // #1023 review). With no restating row the first one stays the anchor.
    let matched = rows
        .iter()
        .position(|row| restates_chunk_heading(row, chunk_heading));
    // Only a MULTI-row answer has an identity to decide: with one row the document's
    // scene number lands on it whatever the model called it (a paraphrase is a prompt
    // miss, not an ambiguity), while several non-matching rows leave the choice to
    // answer ORDER.
    let heading_unmatched = one_scene_per_block && rows.len() > 1 && matched.is_none();
    let primary = matched.unwrap_or(0);
    let mut surviving: Vec<DraftScene> = Vec::with_capacity(original_len);
    if rows.is_empty() {
        return FoldedChunkRows {
            rows: surviving,
            retained: Vec::new(),
            folded: 0,
            unreconciled: Vec::new(),
            conflicts: Vec::new(),
            heading_unmatched: false,
            summary_rewritten: false,
        };
    }
    let primary_row = rows.remove(primary);
    let mut retained: Vec<usize> = vec![0; original_len];
    surviving.push(primary_row);
    let mut unreconciled: Vec<String> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    let mut summary_rewritten = false;
    let mut folded = 0usize;
    for (position, scene) in rows.into_iter().enumerate() {
        // `position` counts the rows WITHOUT the primary one: map it back to the
        // original model-row order the uncertainties use.
        let original = if position < primary {
            position
        } else {
            position + 1
        };
        let restates = restates_chunk_heading(&scene, chunk_heading);
        if !restates && !one_scene_per_block {
            retained[original] = surviving.len();
            surviving.push(scene);
            continue;
        }
        if !restates {
            unreconciled.push(scene.draft_ref.clone());
        }
        if let Some(base) = surviving.first_mut() {
            merge_folded_row(
                base,
                scene,
                chunk_text,
                &mut conflicts,
                &mut summary_rewritten,
            );
        }
        folded = folded.saturating_add(1);
        retained[original] = 0;
    }
    FoldedChunkRows {
        rows: surviving,
        retained,
        folded,
        unreconciled,
        conflicts,
        heading_unmatched,
        summary_rewritten,
    }
}

/// Merge one folded row into the row that survives. Identical values are
/// deduplicated by name; a value that CONFLICTS with the retained row's is kept
/// from the retained row and recorded in `conflicts` (the reviewer must see the
/// other candidate instead of a silent overwrite).
pub(in crate::ai::workers) fn merge_folded_row(
    base: &mut DraftScene,
    extra: DraftScene,
    chunk_text: (&str, &str),
    conflicts: &mut Vec<String>,
    summary_rewritten: &mut bool,
) {
    let draft_ref = base.draft_ref.clone();
    for character in extra.characters {
        if !base
            .characters
            .iter()
            .any(|existing| existing.name == character.name)
        {
            base.characters.push(character);
        }
    }
    for outfit in extra.outfits {
        match base.outfits.iter_mut().find(|existing| {
            existing.character_name == outfit.character_name && existing.name == outfit.name
        }) {
            Some(existing) => {
                merge_folded_outfit(existing, outfit, chunk_text, &draft_ref, conflicts);
            }
            None => base.outfits.push(outfit),
        }
    }
    // The summary is compared AFTER the meta-summary guard (issue #1023 review): the
    // later sanitizer nulls a meta-summary, so comparing the raw values kept the
    // garbage and discarded the folded row's real summary.
    let (summary, rewritten) = sanitized_summary(base.summary.take());
    base.summary = summary;
    *summary_rewritten = *summary_rewritten || rewritten;
    let (extra_summary, extra_rewritten) = sanitized_summary(extra.summary);
    *summary_rewritten = *summary_rewritten || extra_rewritten;
    merge_scalar(
        &mut base.summary,
        extra_summary,
        "summary",
        &draft_ref,
        conflicts,
    );
    merge_scalar(
        &mut base.location,
        extra.location,
        "location",
        &draft_ref,
        conflicts,
    );
    merge_scalar(
        &mut base.script_day,
        extra.script_day,
        "script_day",
        &draft_ref,
        conflicts,
    );
    // Mood is compared like `location` and `script_day` (issue #1023 review): the
    // document backfill only fills a `None`, so a silent first-wins left two
    // extractions disagreeing about the set shorthand with nothing on the row.
    merge_scalar(&mut base.mood, extra.mood, "mood", &draft_ref, conflicts);
    if base.episode.is_none() {
        base.episode = extra.episode;
    }
    if base.shooting_day.is_none() {
        base.shooting_day = extra.shooting_day;
    }
    if base.scene_number.is_none() {
        base.scene_number = extra.scene_number;
    }
}

/// Merge two extractions of the SAME look (same `character_name` + `name`) that a
/// fold brought together (issue #1023 review).
///
/// A same-name outfit is the same look, so its garments are UNIONED (deduplicated by
/// piece name) instead of one extraction being discarded. What cannot be unioned —
/// the free-form notes and the quoted source — is kept from the retained row and the
/// other value is NAMED, because a silent overwrite would lose script text.
pub(in crate::ai::workers) fn merge_folded_outfit(
    retained: &mut DraftOutfit,
    extra: DraftOutfit,
    chunk_text: (&str, &str),
    draft_ref: &str,
    conflicts: &mut Vec<String>,
) {
    // Grounding decides whose CONTENT the look keeps (issue #1023 review): the quote is
    // what keeps the outfit alive (`verify_draft_outfits_with_normalized` drops an
    // outfit whose quote the chunk never states), and a garment list belongs to the
    // quote that supports it — an unsupported extraction must not smuggle its pieces in
    // under the other one's quote. The check stays at the OUTFIT level (a piece carries
    // no quote of its own); what is left out is always named.
    let quotes_differ = retained.source_quote != extra.source_quote;
    let (retained_grounded, extra_grounded) = if quotes_differ {
        (
            outfit_quote_is_grounded(retained, chunk_text),
            outfit_quote_is_grounded(&extra, chunk_text),
        )
    } else {
        (true, true)
    };
    // Both supported (or neither — the later verification reports the drop): the two
    // extractions describe one look, so their pieces are additive. Exactly one
    // supported: only ITS pieces are, and the other side's are named.
    let (keep_retained_pieces, keep_extra_pieces) = match (retained_grounded, extra_grounded) {
        (true, false) => (true, false),
        (false, true) => (false, true),
        _ => (true, true),
    };
    // The kept side's pieces are the look; the other side's are set aside first so a
    // garment the kept extraction ALSO grounds is not reported as lost.
    let unsupported_retained = if keep_retained_pieces {
        Vec::new()
    } else {
        std::mem::take(&mut retained.pieces)
    };
    let unsupported_extra = if keep_extra_pieces {
        for piece in extra.pieces {
            if !retained.pieces.iter().any(|known| known.name == piece.name) {
                retained.pieces.push(piece);
            }
        }
        Vec::new()
    } else {
        extra.pieces
    };
    for piece in unsupported_retained.into_iter().chain(unsupported_extra) {
        if retained.pieces.iter().any(|known| known.name == piece.name) {
            continue;
        }
        conflicts.push(format!(
            "a folded row of {draft_ref:?} agreed on the outfit {:?} of {:?}, but its quote is \
             not in the chunk text; the garment {:?} of that extraction was not merged",
            retained.name, retained.character_name, piece.name
        ));
    }
    // The DESCRIPTION follows the same rule as the pieces (issue #1023 review): a
    // description belongs to the quote that grounds it, so an unsupported extraction's
    // notes never survive — in EITHER direction — and what is dropped is named.
    match (keep_retained_pieces, keep_extra_pieces) {
        // Both supported (or neither): the usual fill-or-report.
        (true, true) => merge_scalar(
            &mut retained.notes,
            extra.notes,
            &format!("description of the outfit {:?}", retained.name),
            draft_ref,
            conflicts,
        ),
        // The folded extraction is the supported one: its description becomes the look's.
        (false, true) => {
            if let Some(notes) = retained.notes.take()
                && Some(&notes) != extra.notes.as_ref()
            {
                conflicts.push(format!(
                    "a folded row of {draft_ref:?} agreed on the outfit {:?} of {:?}, but its \
                     quote is not in the chunk text; its description {notes:?} was not merged",
                    retained.name, retained.character_name
                ));
            }
            retained.notes = extra.notes;
        }
        // The retained extraction is the supported one: the folded description is dropped
        // and named — it must not be able to fill a `None` here.
        _ => {
            if let Some(notes) = extra.notes
                && retained.notes.as_ref() != Some(&notes)
            {
                conflicts.push(format!(
                    "a folded row of {draft_ref:?} agreed on the outfit {:?} of {:?}, but its \
                     quote is not in the chunk text; its description {notes:?} was not merged",
                    retained.name, retained.character_name
                ));
            }
        }
    }
    if quotes_differ {
        if !retained_grounded && extra_grounded {
            retained.source_quote = extra.source_quote;
        } else if retained_grounded {
            conflicts.push(format!(
                "a folded row of {draft_ref:?} quoted the outfit {:?} of {:?} as {:?}; the row \
                 kept {:?}",
                retained.name, retained.character_name, extra.source_quote, retained.source_quote
            ));
        }
    }
}

/// The character value as a reviewer-facing note shows it: at most
/// `DROPPED_NAME_NOTE_CHARS` characters (issue #1080).
///
/// A name that cannot identify a figure is by construction SHORT (`.`,
/// `}]}],`, `draft_ref`), but it is a field of a model answer, so nothing bounds
/// its length. The cap keeps a malformed answer from pasting an arbitrary
/// fragment of itself into the reviewer's card — the same intent
/// `MAX_COMPLETION_DETAIL_CHARS` has for provider diagnoses.
pub(in crate::ai::workers) fn bounded_dropped_name(name: &str) -> String {
    const DROPPED_NAME_NOTE_CHARS: usize = 40;
    let mut bounded: String = name.chars().take(DROPPED_NAME_NOTE_CHARS).collect();
    if name.chars().nth(DROPPED_NAME_NOTE_CHARS).is_some() {
        bounded.push('…');
    }
    bounded
}

/// Whether the chunk text supports this outfit's quote (issue #1023 review).
///
/// The production predicate is [`verify_draft_outfits_with_normalized`] — it drops an
/// outfit whose `source_quote` the chunk never states — so the fold asks THAT
/// predicate instead of re-deriving its normalization. The probe lists the outfit's
/// own character (the character rule is not what is under test here) and carries only
/// this look.
pub(in crate::ai::workers) fn outfit_quote_is_grounded(
    outfit: &DraftOutfit,
    chunk_text: (&str, &str),
) -> bool {
    let mut probe = DraftScene {
        characters: vec![outfit.character_name.as_str().into()],
        outfits: vec![outfit.clone()],
        ..DraftScene::default()
    };
    verify_draft_outfits_with_normalized(&mut probe, chunk_text.0, chunk_text.1).is_empty()
}

/// The two signals a row's summary sanitize produces (issue #722, issue #1023 review):
/// the TELEMETRY rewrite counter and the SCORING guard flag.
///
/// `just_rewritten` — the guard nulled a meta-summary in this row now.
/// `folded_rewrite` — the fold already dropped one of the row's candidates.
/// `summary_survives` — the row ends up with a usable summary (a valid one may have
/// REPLACED the meta-summary).
///
/// Returns `(count_as_rewrite, penalize_score)`: counting follows any rewrite (the model
/// violated the prompt ban), penalising only follows a row that LOST its summary.
pub(in crate::ai) fn summary_signals(
    just_rewritten: bool,
    folded_rewrite: bool,
    summary_survives: bool,
) -> (bool, bool) {
    let rewritten = just_rewritten || folded_rewrite;
    (rewritten, rewritten && !summary_survives)
}

/// The summary a row may keep: [`sanitize_meta_summary`] nulls a meta-summary, and the
/// fold must compare the SURVIVING values (issue #1023 review).
pub(in crate::ai::workers) fn sanitized_summary(summary: Option<String>) -> (Option<String>, bool) {
    let mut probe = DraftScene {
        summary,
        ..DraftScene::default()
    };
    let rewritten = sanitize_meta_summary(&mut probe);
    (probe.summary, rewritten)
}

/// One field the bounded repair pass may fill from the single re-request
/// (issue #1089 lever 3: #1081's summary-only pass, made field-driven).
///
/// The pass is a SEAM, not a summary special case: it asks at most once per
/// chunk, and fills every field this list names that came back empty. Adding a
/// field here widens what the SAME paid call repairs and reports; it never adds
/// a call. Which field BUYS the call is [`needs_summary`]'s business.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ai::workers) enum RepairableField {
    /// The TL;DR synopsis (issue #1081).
    Summary,
    /// The scene's cast list. A block that states action names figures, so an
    /// empty list there is an omission — and this is the field the cross-model
    /// matrix measures as `scenes_without_characters`.
    Characters,
}

impl RepairableField {
    /// Whether `row` came back without this field.
    pub(in crate::ai::workers) fn is_missing(self, row: &DraftScene) -> bool {
        match self {
            Self::Summary => needs_summary(row),
            Self::Characters => row.characters.is_empty(),
        }
    }

    /// The uncertainty vocabulary this field reports under.
    pub(in crate::ai::workers) const fn uncertainty_field(self) -> &'static str {
        match self {
            Self::Summary => UNCERTAINTY_FIELD_SUMMARY,
            Self::Characters => UNCERTAINTY_FIELD_CHARACTERS,
        }
    }
}

/// Every field the one bounded re-request fills, in report order.
pub(in crate::ai::workers) const REPAIRABLE_FIELDS: &[RepairableField] =
    &[RepairableField::Summary, RepairableField::Characters];

/// The repairable fields `row` is missing, empty when it is complete.
pub(in crate::ai::workers) fn missing_repairable_fields(row: &DraftScene) -> Vec<RepairableField> {
    REPAIRABLE_FIELDS
        .iter()
        .copied()
        .filter(|field| field.is_missing(row))
        .collect()
}

/// What one [`fill_repairable_fields`] call actually wrote.
#[derive(Debug, Default)]
pub(in crate::ai::workers) struct RepairFill {
    pub(in crate::ai::workers) summary: bool,
    pub(in crate::ai::workers) characters: bool,
    /// The candidate summary the #668 meta-summary guard discarded — counted
    /// even when nothing was written, because it is a prompt regression signal.
    pub(in crate::ai::workers) summary_rewritten: bool,
}

/// Fill every missing repairable field of `row` from the re-request's answer.
///
/// `gaps` is passed in rather than recomputed so the caller's decision (which
/// fields it is about to fill) and the fill itself cannot disagree.
pub(in crate::ai::workers) fn fill_repairable_fields(
    row: &mut DraftScene,
    retried: &DraftScene,
    gaps: &[RepairableField],
) -> RepairFill {
    let mut filled = RepairFill::default();
    for field in gaps {
        match field {
            RepairableField::Summary => {
                // The #668 guard runs on the candidate too — a re-request that
                // answers with a meta-summary must not slip one into the preview.
                let (candidate, rewritten) = sanitized_summary(retried.summary.clone());
                filled.summary_rewritten = rewritten;
                let Some(summary) = candidate else {
                    continue;
                };
                if summary.trim().is_empty() {
                    continue;
                }
                row.summary = Some(summary);
                filled.summary = true;
            }
            RepairableField::Characters => {
                // An empty answer is not a repair: it would only relabel the gap
                // as filled. The cast is copied verbatim and still passes through
                // `verify_draft_characters` + the category ladder below, exactly
                // like a first-answer cast, so junk cannot ride in through here.
                if retried.characters.is_empty() {
                    continue;
                }
                row.characters.clone_from(&retried.characters);
                filled.characters = true;
            }
        }
    }
    filled
}

/// Whether this row still needs a TL;DR (issue #1081).
///
/// Deliberately asked AFTER the #668 meta-summary guard: a summary the guard
/// nulls is not a summary, and re-requesting one for it would pay for a value the
/// guard throws away again — the guard's own signal (rewrite counter, warn,
/// `synopsis_score = Some(0.0)`) is the report for that case.
///
/// This is the field predicate that BUYS the bounded re-request (issue #1089);
/// the other repairable fields ride along on it, see the paid gate in
/// [`ScriptExtractionWorker`]'s chunk loop.
pub(in crate::ai::workers) fn needs_summary(row: &DraftScene) -> bool {
    sanitized_summary(row.summary.clone())
        .0
        .is_none_or(|text| text.trim().is_empty())
}

/// The row of the bounded RE-REQUEST that may supply `row`'s missing repairable
/// fields (#1081 for the TL;DR, generalised to every [`REPAIRABLE_FIELDS`] entry
/// by issue #1089).
///
/// It answers "which row of the re-request is THIS row?", never "which field does
/// this row need?" — the caller pairs the result with its own gap list.
///
/// Matched on the identity the DOCUMENT states, never on the position: the
/// re-request is an independent model answer over the same block, so a multi-row
/// chunk can order the rows differently (`[A, B, C]` then `[A, C, B]`) and a
/// positional copy would attach C's summary to B. A wrong TL;DR on the wrong scene
/// is worse than a blank one — a blank one is reported, a wrong one silently isn't.
///
/// Unambiguous or nothing:
///
/// - the row carries a `scene_number` and the re-request states exactly that
///   number once — that is the match;
/// - the row carries none, and the CHUNK is known to be a single document scene
///   while BOTH answers are one row — position is then the identity, because there
///   is nothing to mix up. Two conditions, both learned from review rounds 2 and 3:
///   a one-row reply to a two-row chunk identifies neither row, and with
///   `one_scene_per_block == false` the chunker's cut is not a scene contract, so
///   two single-row answers may legitimately be two DIFFERENT scenes;
/// - everything else (a number stated twice, two unnumbered rows) leaves the
///   summary missing, and the caller's gap report names it.
pub(in crate::ai) fn retry_row_for<'a>(
    row: &DraftScene,
    retained: &[DraftScene],
    repaired: &'a [DraftScene],
    chunk_scene_number: Option<u32>,
    positional_match_is_safe: bool,
    stamps_document_number: bool,
) -> Option<&'a DraftScene> {
    match row.scene_number {
        Some(number) => {
            // A row that will be STAMPED with the document's number must not carry a
            // different one (review round 7): the pipeline overrides the model here,
            // so a reply numbered 13 matched against a row the document calls scene
            // 12 would move scene 13's TL;DR onto scene 12.
            if stamps_document_number
                && chunk_scene_number.is_some_and(|document| document != number)
            {
                return None;
            }
            // The identity has to be unique on THIS side too (review round 5): two
            // retained rows can both claim the same number, and a reply naming it
            // once would then fill both blanks with one summary.
            if retained
                .iter()
                .filter(|candidate| candidate.scene_number == Some(number))
                .count()
                > 1
            {
                return None;
            }
            let mut matches = repaired
                .iter()
                .filter(|candidate| candidate.scene_number == Some(number));
            let only = matches.next()?;
            matches.next().is_none().then_some(only)
        }
        None => match repaired {
            [only] if positional_match_is_safe => {
                // Even then the reply must not CONTRADICT the document: a sole row
                // numbered 13 says nothing about the document's scene 12 (review
                // round 5).
                match (only.scene_number, chunk_scene_number) {
                    (Some(stated), Some(document)) if stated != document => None,
                    _ => Some(only),
                }
            }
            _ => None,
        },
    }
}

/// Fill `retained` from `extra`, or record the disagreement when both sides state
/// a DIFFERENT value.
pub(in crate::ai::workers) fn merge_scalar(
    retained: &mut Option<String>,
    extra: Option<String>,
    field: &str,
    draft_ref: &str,
    conflicts: &mut Vec<String>,
) {
    let Some(extra) = extra else {
        return;
    };
    match retained.as_deref() {
        None => *retained = Some(extra),
        Some(kept) if kept == extra => {}
        Some(kept) => conflicts.push(format!(
            "a folded row of {draft_ref:?} stated a different {field} ({extra:?}); the row kept {kept:?}"
        )),
    }
}

pub(in crate::ai::workers) fn source_text_len(chunk: &breakdown_core::ai::SceneChunk) -> usize {
    chunk
        .heading
        .len()
        .saturating_add(1)
        .saturating_add(chunk.text.len())
}
