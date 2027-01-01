// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::markers::{DraftEpisode, DraftShootingDay};
use crate::ai::preview::schedule::Uncertainty;
use crate::character::category::CharacterCategory;
use crate::scene::events::SceneDetails;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Static LLM target for script extraction. Optional fields express the
/// null-on-doubt rule: uncertain values must not be asserted by the model.
///
/// The three `scenes_*` counters are **server-derived reconciliation data**
/// (issue #758), not model output: the extraction worker overwrites them at the
/// storing boundary from what the deterministic scan and the model actually
/// produced. They exist because the pipeline had no way to notice that a
/// 57-heading script had turned into a 4-row preview — every consumer saw only
/// `scenes.len()`. All three are additive with `serde(default)`, so previews
/// stored before this field existed still load (they simply carry `0`, which a
/// client renders as "not recorded").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ScriptContext {
    pub title: Option<String>,
    /// The production block number the document states in its page headers
    /// (issue #827) — the deterministic [`super::markers::extract_block_number`] scan's
    /// answer, or the model's `block_number` when the scan found no marker.
    ///
    /// Deliberately separate from the job's import TARGET
    /// ([`crate::ai::AiImportTarget::block_number`]): the two are different
    /// facts, and keeping them apart is what lets a reviewer compare them.
    /// Additive with `serde(default)`, so previews stored before this field
    /// existed still load (as `None` — honest absence, never a fabricated
    /// number).
    #[serde(default)]
    pub block_number: Option<i32>,
    pub scenes: Vec<DraftScene>,
    pub uncertainties: Vec<Uncertainty>,
    /// Scene headings the deterministic scan detected — the chunk count after
    /// [`super::scene_align::merge_duplicate_scene_numbers`] (issue #758). This is the number the
    /// document states, not the number the model produced.
    #[serde(default)]
    pub scenes_detected: u32,
    /// Preview rows the model itself returned, summed over all chunks (issue
    /// #758). Deliberately **excludes** rows rebuilt from document metadata, so
    /// `scenes_extracted < scenes_detected` is the visible shortfall.
    #[serde(default)]
    pub scenes_extracted: u32,
    /// Preview rows rebuilt from the deterministic heading because their chunk
    /// returned no rows at all (issue #758). `scenes.len()` is
    /// `scenes_extracted + scenes_synthesized`; a nonzero value is the
    /// code-keyed degradation signal, mirrored per row by a `DroppedRow`
    /// uncertainty with `field = "extraction"`.
    #[serde(default)]
    pub scenes_synthesized: u32,
}

/// One constituent garment of a [`DraftOutfit`].
///
/// Screenplays rarely enumerate the garments of a standard look: they state
/// `DR. KOCH (in OP)` or `PATIENT (in KHK)`. The pieces are therefore
/// **context-derived** from the outfit — grounded through the outfit's quote,
/// never individually against the chunk text (design D1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftPiece {
    /// Garment name as the wardrobe department would file it (`OP-Kasack`,
    /// `KHK-Hose`, `Gummistiefel`).
    pub name: String,
    /// Category the piece belongs to, when the model could name one from the
    /// canonical vocabulary (`Oberteil`, `Unterteil`, `Schuhe`, `Jacke`,
    /// `Accessoires`). Resolved against the season's categories at the API
    /// edge; an unknown hint leaves the piece uncategorized (never an error).
    #[serde(default)]
    pub category_hint: Option<String>,
    /// Free-form detail from the script (condition, colour, material).
    #[serde(default)]
    pub description: Option<String>,
}

/// How a [`DraftOutfit`] came into existence.
///
/// The distinction is what the grounding check turns on: an explicitly quoted
/// outfit is verified verbatim against the chunk, a derived one is a look the
/// model composed from a shorthand the block named. Both are grounded at the
/// outfit level; neither carries a per-piece quote.
///
/// Pass 2 (OpenSpec change `ai-import-decision-outfit-continuity`) adds the two
/// cross-scene origins. Two deliberate properties:
///
/// - The quote stays on [`DraftOutfit::source_quote`]; a quote-carrying variant
///   would duplicate it and could drift from the fragment the grounding check
///   verified.
/// - The enum stays **fieldless**, so the wire value is always a plain string. A
///   mixed enum (unit variants plus struct variants) lowers to a `oneOf` whose
///   two single-value string branches become two identical `string` alternatives
///   in the generated client, which then cannot decode `"explicit_quote"` at all
///   (`more than one match found`). The provenance payload therefore travels in
///   the separate [`DraftOutfit::provenance`] field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftOutfitOrigin {
    /// The block names the look (parenthetical, `Kostümbild` note, shorthand
    /// such as `OP` or `KHK`) and the outfit quotes that fragment.
    #[default]
    ExplicitQuote,
    /// The model derived the look from the block's prose; the pieces are
    /// context-derived.
    Derived,
    /// Pass 2 Option A: the character keeps wearing the look of an earlier
    /// scene. The source row travels in [`DraftOutfitProvenance`], so the apply
    /// can bind this scene's beat to the SAME `Outfit` aggregate instead of
    /// creating a second look (design D3).
    ContinuedFromScene,
    /// Pass 2 Option B: the scene's own context (location, day, mood) implies a
    /// different look. The name is derived deterministically from that context —
    /// the script states no garment, so the look carries no pieces.
    InferredFromContext,
}

impl DraftOutfitOrigin {
    /// Whether this look continues an earlier scene's outfit (design D3).
    #[must_use]
    pub fn is_continuation(self) -> bool {
        matches!(self, Self::ContinuedFromScene)
    }

    /// Whether Pass 2 produced this look (both cross-scene origins).
    #[must_use]
    pub fn is_pass_two(self) -> bool {
        matches!(self, Self::ContinuedFromScene | Self::InferredFromContext)
    }

    /// Stable wire slug — the value the client branches on (provenance badge).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitQuote => "explicit_quote",
            Self::Derived => "derived",
            Self::ContinuedFromScene => "continued_from_scene",
            Self::InferredFromContext => "inferred_from_context",
        }
    }
}

/// The Pass-2 provenance of a look (design D2/D3): how sure the Decision Model
/// was, and — for a continuation — which row the look was read from.
///
/// Deliberately a separate field instead of arm data on [`DraftOutfitOrigin`]:
/// the origin must stay a plain wire string so the generated client can decode
/// it (see the enum's docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftOutfitProvenance {
    /// `draft_ref` of the source preview row ([`DraftScene::draft_ref`]);
    /// `Some` only for a continuation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_draft_ref: Option<String>,
    /// The source row's document scene number, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scene_number: Option<u32>,
    /// The Decision Model's calibrated probability, `0.0..=1.0`.
    pub confidence: f32,
}

impl DraftOutfitProvenance {
    /// The `(source_draft_ref, source_scene_number)` of a continued look.
    #[must_use]
    pub fn continuation_source(&self) -> Option<(&str, Option<u32>)> {
        self.source_draft_ref
            .as_deref()
            .map(|source| (source, self.source_scene_number))
    }
}

/// One look the script actually supports for a wardrobe gap (design D4).
///
/// Surfaced on a gap [`Uncertainty`] so the reviewer can pick a candidate — or
/// leave the scene without an outfit. Deliberately limited to what the preview
/// itself can derive: a continuation of the figure's most recent outfit, or a
/// context look naming the scene's own location. Never an invented option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftOutfitCandidate {
    /// Where the candidate comes from (the badge the reviewer sees).
    pub origin: DraftOutfitOrigin,
    /// Display name of the candidate look.
    pub name: String,
    /// The preview row the candidate was derived from.
    pub source_draft_ref: String,
    /// That row's document scene number, when it carries one.
    #[serde(default)]
    pub source_scene_number: Option<u32>,
    /// Confidence of the underlying decision, `0.0..=1.0`. The pure derivation
    /// reports [`crate::ai::continuity::CONTINUITY_MIN_CONFIDENCE`] as the floor; the
    /// Pass-2 runner stamps the probability the model actually reported.
    pub confidence: f32,
    /// The preview-wide identity key of the gap figure this candidate belongs
    /// to (issue #1108). `None` for a preview stored before the field existed;
    /// the client then pairs an inferred-only list the way it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_identity: Option<String>,
}

/// One outfit extracted for a character of a draft scene.
///
/// Flat by design: the LLM has no domain ids, and the write side must not
/// resolve ids from a read-model projection (CQRS boundary). `character_name`
/// is matched against the same draft scene's `characters`; `source_quote` is the
/// fragment the extraction claims to be based on, which the server verifies
/// against the supplied chunk text before the row may reach the reviewer. The
/// outfit's `pieces` ride along with it: a grounded outfit may carry garment
/// names the script never wrote (design D1).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftOutfit {
    /// Character the outfit belongs to, as written in the script.
    pub character_name: String,
    /// 0-based position of that figure in the SAME row's `characters` list
    /// (issue #1089, lever 1).
    ///
    /// The answer references its own cast list instead of repeating a name that a
    /// separately extracted list has to contain, so the two spellings cannot
    /// disagree. Optional and additive: an answer — or a stored preview — without
    /// it keeps the free-text `character_name` contract unchanged. A value that
    /// resolves WINS over `character_name` and is then folded into it, so every
    /// consumer still reads one canonical name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_ref: Option<u32>,
    /// Display name of the look (`OP-Kleidung`, `Mechaniker-Overall`).
    pub name: String,
    /// Free-form notes in the script's own wording — the full description the
    /// wardrobe department needs beyond the name.
    #[serde(default)]
    pub notes: Option<String>,
    /// Quoted fragment of the chunk this outfit was extracted from.
    pub source_quote: String,
    /// Whether the block named the look explicitly (see [`DraftOutfitOrigin`]).
    #[serde(default)]
    pub origin: DraftOutfitOrigin,
    /// Pass-2 provenance — `Some` for `continued_from_scene` and
    /// `inferred_from_context` rows, `None` for a Pass-1 look (no decision stands
    /// behind it). Additive on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<DraftOutfitProvenance>,
    /// The constituent garments, `0..n`. Empty is a valid answer: the outfit is
    /// then applied as a look without pieces.
    #[serde(default)]
    pub pieces: Vec<DraftPiece>,
}

/// One figure a draft row names, with its extracted role type (issue #677).
///
/// The category is **grounded**: `MainCast` only when the document truly does
/// not say otherwise (the prompt classifies from the cast-section headings —
/// "Darsteller" / "Gastrollen" / "Statisten" / "Komparseren" — and inline
/// notes). A classification the model is unsure about surfaces as an
/// `Uncertainty` instead of silently shipping a wrong category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftCharacter {
    /// The name **verbatim** from the script (the same contract as the
    /// pre-#677 plain string entries).
    ///
    /// It must be able to identify a figure (issue #1080): the pipeline drops a
    /// value that names no figure and reports it as a dropped row instead of
    /// creating a `Character` from it, so punctuation debris (`:`), the answer's
    /// own JSON syntax (`}]}],`) and the extraction's field vocabulary
    /// (`draft_ref`) never reach the cast list. A prompt change may not relax
    /// that: the guard (`names_a_figure`) is enforced in the pipeline, where it
    /// is testable.
    pub name: String,
    /// `serde(default)` so a preview (or a model response) without the field
    /// keeps the grounded default — old stored previews load unchanged.
    #[serde(default)]
    pub category: CharacterCategory,
}

impl From<&str> for DraftCharacter {
    /// The wire-compatibility construction: a plain name string becomes a
    /// figure with the grounded default category (exactly what the
    /// untagged deserializer does for pre-#677 stored previews).
    fn from(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            category: CharacterCategory::default(),
        }
    }
}

/// Backward-compatible shape for the draft row's `characters` list: plain
/// name strings (pre-#677 stored previews and model responses) and the typed
/// [`DraftCharacter`] objects both deserialize.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum DraftCharacterRepr {
    Named(String),
    Typed(DraftCharacter),
}

/// `serde(deserialize_with)` for [`DraftScene::characters`] (issue #677).
pub(super) fn deserialize_draft_characters<'de, D>(
    deserializer: D,
) -> Result<Vec<DraftCharacter>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let reprs = Vec::<DraftCharacterRepr>::deserialize(deserializer)?;
    Ok(reprs
        .into_iter()
        .map(|repr| match repr {
            DraftCharacterRepr::Named(name) => DraftCharacter {
                name,
                category: CharacterCategory::default(),
            },
            DraftCharacterRepr::Typed(character) => character,
        })
        .collect())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DraftScene {
    pub draft_ref: String,
    pub scene_number: Option<u32>,
    pub location: Option<String>,
    pub mood: Option<String>,
    pub summary: Option<String>,
    pub script_day: Option<String>,
    /// The figures this row names, each with its extracted role type (issue
    /// #677). Backward compatible on the wire: a preview stored before the
    /// category existed carries plain name strings, which deserialize to the
    /// grounded `MainCast` default via [`deserialize_draft_characters`].
    #[serde(default, deserialize_with = "deserialize_draft_characters")]
    pub characters: Vec<DraftCharacter>,
    /// Outfits worn by this scene's characters (OpenSpec change
    /// `ai-import-outfit-and-pieces`). Additive on the wire with a default so
    /// previews stored before this field existed still load; a preview written
    /// by this version loses the field when read by an older binary (breaking,
    /// see the change proposal). The former `costumes` field is gone: its flat
    /// `description` cannot express the outfit/piece split.
    #[serde(default)]
    pub outfits: Vec<DraftOutfit>,
    /// The episode this row belongs to (issue #581). Additive on the wire with
    /// a default so previews stored before this field existed still load;
    /// `None` applies the row to the explicitly picked target episode.
    #[serde(default)]
    pub episode: Option<DraftEpisode>,
    /// The shooting day this row was extracted for (issue #706). Additive on
    /// the wire with a default so previews stored before this field existed
    /// still load; `None` leaves the row unscheduled. The deterministic day
    /// scan is authoritative; the model's verbatim `script_day` normalizes
    /// into this field only when the scan found no marker for the chunk.
    #[serde(default)]
    pub shooting_day: Option<DraftShootingDay>,
    /// Hybrid quality score of the extracted scene (issue #722),
    /// `0.0..=1.0` — calibrated Decision Model probabilities blended with
    /// deterministic grounding signals. `None` when no decision model is
    /// configured or the best-effort scoring pass failed (honest
    /// degradation, never a fabricated value). Additive on the wire.
    #[serde(default)]
    pub scene_score: Option<f32>,
    /// Hybrid quality score of the TL;DR `summary` (issue #722). `Some(0.0)`
    /// when `sanitize_meta_summary` had to rewrite the summary; `None` when
    /// the row has no summary (outline-only block) or no scoring pass ran.
    #[serde(default)]
    pub synopsis_score: Option<f32>,
    /// Structured rubric sub-scores (issue #722) — the reward-signal
    /// foundation for the `0.5.x` automatic prompt optimization loop.
    #[serde(default)]
    pub scoring: Option<crate::ai::decision::DecisionRubric>,
}

/// A dropped outfit and why it was dropped, surfaced as an `Uncertainty` so
/// the reviewer sees a missing entry instead of silently missing data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedOutfit {
    pub reason: RejectedOutfitReason,
    pub character_name: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectedOutfitReason {
    /// `source_quote` does not occur in the chunk the model was given.
    UngroundedQuote,
    /// The outfit names a character the same scene does not list.
    UnlistedCharacter,
}

impl RejectedOutfitReason {
    /// Stable slug. `Display` is what the apply/preview narratives are built
    /// from, so a reviewer-facing note must not change shape when the variant is
    /// renamed — and a client can branch on it without parsing prose.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UngroundedQuote => "ungrounded_quote",
            Self::UnlistedCharacter => "unlisted_character",
        }
    }
}

impl std::fmt::Display for RejectedOutfitReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl DraftScene {
    pub fn scene_details(&self) -> SceneDetails {
        SceneDetails {
            scene_number: self.scene_number,
            location: self.location.clone(),
            mood: self.mood.clone(),
            is_schedule_set: false,
            summary: self.summary.clone(),
            script_day: self.script_day.clone(),
            // The Decision-Model scores ride the same apply payload (issue
            // #834): the projector persists them on `SceneCreated`, so the
            // scene detail screen can show them without re-reading the
            // preview. `None` when no scoring pass ran or it failed.
            scene_score: self.scene_score,
            synopsis_score: self.synopsis_score,
        }
    }
}
