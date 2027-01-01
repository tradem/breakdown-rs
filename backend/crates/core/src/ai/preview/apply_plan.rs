// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: hy4-flash-free (opencode-go)
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)
// Co-authored-by: gemini-4-argon (opencode-go)

use crate::ai::preview::continuity::OutfitContinuityCandidate;
use crate::ai::preview::schedule::{
    ShootingSchedule, ShootingScheduleRow, UncertaintyAcknowledgement,
};
use crate::ai::preview::types::ScriptContext;
use crate::ai::views::{DocumentKind, JobStatus};
use crate::character::category::CharacterCategory;
use crate::scene::commands::{CreateScene, UpdateSceneDetails};
use crate::scene::views::SceneView;
use crate::shared::{AggregateVersion, CostumeCategoryId, EpisodeId};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct MergedScene {
    pub scene: SceneView,
    pub schedule_rows: Vec<ShootingScheduleRow>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, ToSchema)]
pub struct MergedPreview {
    pub scenes: Vec<MergedScene>,
    pub unmatched_schedule_rows: Vec<ShootingScheduleRow>,
    pub unmatched_script_scenes: Vec<SceneView>,
}

/// Typed preview payload served by `GET /v1/ai-import/jobs/{id}/preview`
/// (issue #337).
///
/// Workers persist one of three shapes depending on the job's document kind
/// and stage: `Script` (`ScriptContext`, script jobs), `Schedule`
/// (`ShootingSchedule`, schedule jobs before the merge worker runs), or
/// `Merged` (`MergedPreview`, schedule jobs after the merge). The
/// externally-tagged representation lets generated clients consume preview
/// rows structurally instead of through a runtime-validated row adapter.
/// `MergeInput` is deliberately excluded: it is worker-internal scaffolding,
/// never a renderable preview.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AiPreviewPayload {
    Script(ScriptContext),
    Schedule(ShootingSchedule),
    Merged(MergedPreview),
}

/// Typed envelope for the preview endpoint: job identity plus the parsed
/// payload. Parsing happens server-side so a corrupt blob surfaces as
/// `422 domain.validation` instead of an untyped blob the client must
/// validate at runtime.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct AiImportPreviewResponse {
    pub job_id: Uuid,
    pub document_kind: DocumentKind,
    pub status: JobStatus,
    pub preview: AiPreviewPayload,
}

/// Immutable scene context for deterministic schedule merging.
///
/// Prepared at the API/query boundary (authorized read) and passed into the
/// merge worker so the write-side never queries a read-model projection
/// (CQRS boundary, AGENTS.md §1). The worker only performs a deterministic
/// join of schedule rows onto these pre-loaded scenes.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct MergeInput {
    /// The shooting schedule to merge.
    pub schedule: ShootingSchedule,
    /// Applied scenes for the target block, pre-loaded at the API boundary.
    pub scenes: Vec<SceneView>,
    /// Episode numbers of the applied scenes, keyed by episode id (issue
    /// #721): lets a schedule row carrying `<Episode>.<Scene>` match the
    /// RIGHT episode's scene when a block spans several episodes that each
    /// number their scenes from 1. Prepared at the API boundary (authorized
    /// read) like the scenes themselves — the merge stays a pure join.
    /// Serde default so blobs stored before this field existed still load
    /// (episode context then counts as unavailable, see
    /// [`super::merge::merge_schedule_to_scenes`]).
    #[serde(default)]
    pub episode_numbers: std::collections::HashMap<EpisodeId, i32>,
}

/// User decision for one draft row. A create decision leaves the aggregate id
/// absent; an update decision carries the existing id and optimistic version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApplyMapping {
    pub draft_ref: String,
    pub decision: ApplyMappingDecision,
    /// Per-outfit-row decisions of this draft row. Absent ordinals default to
    /// accepted, so a request written before this field existed (or one where
    /// the reviewer touched nothing) still applies everything that was extracted.
    ///
    /// `costume_decisions` is accepted as an alias (OpenSpec change
    /// `ai-import-outfit-and-pieces`): the pre-rename client sends the same
    /// `{ordinal, accepted}` items under the old name, and silently dropping
    /// them would turn a reviewer's rejection into an applied outfit — a
    /// fail-open on the one decision surface that must never be ignored.
    #[serde(default, alias = "costume_decisions")]
    pub outfit_decisions: Vec<OutfitDecision>,
}

/// Reviewer decision for one outfit row of a draft row. An outfit is accepted
/// or rejected *independently of its scene* (spec `ai-import`: the preview
/// exposes each outfit row for its own decision). Rejecting an outfit rejects
/// its pieces with it — they belong to that look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OutfitDecision {
    /// Index into the draft row's `outfits` list.
    pub ordinal: usize,
    /// `false` rejects the outfit: no `Piece` and no `Outfit` is created and the
    /// scene row is unaffected.
    pub accepted: bool,
}

impl ApplyMapping {
    /// Whether the reviewer accepted outfit row `ordinal` of this draft row.
    #[must_use]
    pub fn outfit_accepted(&self, ordinal: usize) -> bool {
        self.outfit_decisions
            .iter()
            .find(|decision| decision.ordinal == ordinal)
            .is_none_or(|decision| decision.accepted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum ApplyMappingDecision {
    Create,
    Update {
        aggregate_id: Uuid,
        version: AggregateVersion,
    },
}

/// Existing command payloads planned by the deterministic apply planner. The
/// API/worker dispatches these through the normal command ports; this module
/// never talks to read projections or event stores.
#[derive(Debug, Clone)]
pub enum SceneApplyCommand {
    Create(CreateScene),
    Update(UpdateSceneDetails),
}

/// The reviewer's decision for ONE episode group of a preview (issue #581):
/// apply the group's rows to an existing episode, or create a new one. The
/// number comes from the document's `Ep.:` marker; the API edge pre-checks it
/// against the project's existing episodes (409 `episode.number-already-exists`,
/// #404 doctrine).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EpisodeTarget {
    Existing { episode_id: EpisodeId },
    Create { number: i32, name: Option<String> },
}

/// One episode group's target, keyed by the group reference
/// ([`super::markers::DraftEpisode::group_key`]) the preview carries per row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EpisodeGroupPlan {
    pub episode_ref: String,
    pub target: EpisodeTarget,
}

/// The reviewer's decision for ONE shooting-day group of a preview
/// (issue #706): create the day and schedule the group's rows onto it
/// (`accepted`), or leave every row of the group unscheduled. The day is
/// created episode-scoped on each row's resolved episode; its id is derived
/// deterministically from the group ref, so a re-apply converges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ShootingDayPlan {
    /// The group ref the preview carries on each row (`day:<n>` /
    /// `day-l:<label>`, [`super::markers::DraftShootingDay::group_key`]).
    pub day_ref: String,
    pub accepted: bool,
}

/// The shooting-day assignment one planned row carries, resolved by the
/// planner. `Group` is dispatched by the apply worker against the accepted
/// day group's mapping row; `None` covers rows without day metadata, groups
/// the reviewer rejected, and ungroupable labels — those rows apply
/// unscheduled (never invented). `label` is the group's display label
/// ([`super::markers::DraftShootingDay::display_label`]) — the verbatim first occurrence —
/// carried so the worker never re-derives it from the preview.
// `PartialEq` only: `Group.score` is an `f32` (issue #722).
#[derive(Debug, Clone, PartialEq)]
pub enum PlannedShootingDay {
    None,
    Group {
        day_ref: String,
        label: Option<String>,
        /// The accepted group's hybrid day score (issue #722); threaded into
        /// `ShootingDaySource::AiExtracted.confidence` on apply. `None` stays
        /// honest `None` on the aggregate.
        score: Option<f32>,
    },
}

/// The episode one planned row applies to, resolved by the planner.
///
/// `Existing` covers both the explicit default target and a group mapped to
/// an existing episode — dispatch is identical. `New` carries the group's
/// create payload; the apply worker creates the episode (idempotently, via
/// the `episode` mapping row) before the row's scene dispatches. The wrapped
/// `CreateScene` of a `New` row still carries the request's default episode
/// id as a placeholder — dispatch resolves the real id from the created
/// aggregate and never reads the placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedEpisode {
    Existing(EpisodeId),
    New {
        episode_ref: String,
        number: i32,
        name: Option<String>,
    },
}

/// One figure a draft row names, planned for creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterApplyPlan {
    /// Position of the name inside the draft row's own `characters` list; used
    /// for reporting only — the idempotency row is keyed by [`Self::identity`].
    pub ordinal: usize,
    /// Name **verbatim** from the draft. The aggregate stores the script's own
    /// wording untouched: a figure extracted as `BEN` stays `BEN`, one extracted
    /// as `Ben` stays `Ben`. Normalisation happens in
    /// [`super::characters::character_identity`],
    /// which is a *matching* key and never what gets written.
    pub name: String,
    /// [`super::characters::character_identity`] of `name` — the preview-wide key of this figure.
    pub identity: String,
    /// The extracted role type (issue #677): the classification the extraction
    /// read from the document's cast sections. `MainCast` when the document
    /// does not say otherwise — the grounded default, never an invented guess.
    pub category: CharacterCategory,
}

/// One constituent garment of an [`OutfitApplyPlan`], planned as `CreatePiece`
/// plus optional `SetPieceCategory` / `UpdatePieceNotes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceApplyPlan {
    /// Row-flat position across the row's outfit piece lists. With the row's
    /// `draft_ref` this is the idempotency key
    /// `(preview_id, draft_ref, 'piece', ordinal)`: row-flat on purpose, because
    /// two figures may legitimately wear the same garment (`OP-Schuhe`) and a
    /// per-outfit ordinal would collapse them onto one aggregate.
    pub ordinal: usize,
    /// Position inside the owning outfit's `pieces` list (reporting only).
    pub outfit_ordinal: usize,
    /// Garment name, as the model derived it.
    pub name: String,
    /// The category the hint resolved to, when the season has a matching active
    /// category. Resolved at the API edge (CQRS boundary) and carried in here.
    pub category_id: Option<CostumeCategoryId>,
    /// The hint as extracted — kept for reporting and for the "unknown hint"
    /// case, where the piece is created uncategorized instead of failing.
    pub category_hint: Option<String>,
    /// Extracted detail, written as the piece's notes.
    pub notes: Option<String>,
}

/// One outfit of a draft row: its constituent pieces plus the look itself.
///
/// Dispatch order is pieces → outfit → beat: the outfit references the piece
/// ids, so the pieces must exist first, and the beat references the outfit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutfitApplyPlan {
    /// Position inside the row's `outfits` list. With the row's `draft_ref`
    /// this is the idempotency key `(preview_id, draft_ref, 'outfit', ordinal)`
    /// so two outfits of one figure in one scene stay distinct (design D4).
    pub ordinal: usize,
    /// The figure this outfit belongs to, by preview-wide identity.
    pub character_identity: String,
    /// The figure's name as the draft wrote it (reporting only).
    pub character_name: String,
    /// Display name of the look.
    pub name: String,
    /// Notes in the script's own wording.
    pub notes: Option<String>,
    /// Quoted fragment the extraction was based on. Empty for a look Pass 2
    /// derived from the scene context — there is no chunk to quote.
    pub source_quote: String,
    /// The constituent garments, in plan order. Always empty for a continued
    /// look: its garments belong to the source outfit (design D3).
    pub pieces: Vec<PieceApplyPlan>,
    /// Set when this row continues an earlier scene's look: the apply worker
    /// then resolves the SOURCE outfit's id from the mapping and dispatches
    /// only the beat, instead of creating a second `Outfit` (design D3).
    pub continuation: Option<ContinuationPlan>,
    /// The figure's beat position across the WHOLE preview, computed from the
    /// immutable draft rows (see [`super::planner::plan_scene_apply`]). This is the per-figure
    /// position the `scene_outfit_beat` mapping row is addressed by, and it must
    /// never be derived from the plan: the plan omits rejected and unattributable
    /// outfits, so a plan-derived position shifts as soon as the reviewer changes
    /// a decision — and the shifted row then finds another row's confirmed
    /// mapping row and silently gets no beat.
    pub beat_ordinal: usize,
    /// Whether this row was synthesised from a reviewer's continuity selection
    /// rather than read from a draft row. Its mapping address is keyed by the row
    /// plus the figure's position in the draft's character list, because a
    /// request-carried selection has no immutable preview index to key on.
    pub from_continuity_selection: bool,
}

/// Where a continued outfit's aggregate comes from (design D3).
///
/// Resolved at plan time from the immutable preview, so the worker never has to
/// re-derive it: the source row's `draft_ref` plus the outfit's position in that
/// row is exactly the key its `outfit` mapping row was written under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuationPlan {
    /// `draft_ref` of the source preview row.
    pub source_draft_ref: String,
    /// Position of the source outfit inside that row's `outfits` list.
    pub source_outfit_ordinal: usize,
    /// The figure's preview-wide identity (the source outfit belongs to it, and
    /// a continuation may never cross figures).
    pub character_identity: String,
}

/// Everything one accepted draft row applies: its scene, the figures it names,
/// and the outfits of those figures.
///
/// Deliberately without `PartialEq`: the wrapped scene commands carry freshly
/// generated aggregate ids, so a structural comparison of two plans could never
/// hold. Tests compare [`Self::characters`] and [`Self::outfits`] and `matches!`
/// on the scene command.
#[derive(Debug, Clone)]
pub struct SceneApplyPlan {
    pub draft_ref: String,
    /// The episode this row applies to, resolved from the request's group
    /// targets (issue #581). Rows without draft episode metadata — and groups
    /// the reviewer mapped to an existing episode — resolve to `Existing`.
    pub episode: PlannedEpisode,
    /// The shooting-day assignment resolved from the request's day decisions
    /// (issue #706). `None` rows apply unscheduled.
    pub shooting_day: PlannedShootingDay,
    /// The row's hybrid scene score (issue #722), threaded into
    /// `SceneSource::AiExtracted.confidence` on a `Create` dispatch.
    pub confidence: Option<f32>,
    pub scene: SceneApplyCommand,
    pub characters: Vec<CharacterApplyPlan>,
    pub outfits: Vec<OutfitApplyPlan>,
}

/// The full apply plan of one reviewed preview.
#[derive(Debug, Clone, Default)]
pub struct ScriptApplyPlan {
    /// One row per preview row, in preview order — the invariant the
    /// completeness report relies on when it matches a row to its offered gaps by
    /// position (`SceneApplyPlan` carries no index of its own). No row is skipped
    /// or expanded: a row whose figures or outfits are all unplannable still
    /// yields its scene command and its gaps.
    pub scenes: Vec<SceneApplyPlan>,
    /// Outfit rows the plan dropped because no figure of the same row carries
    /// them. Reported, never silent (design D5).
    pub unapplied_outfits: Vec<UnappliedOutfit>,
    /// The preview's continuity gaps, each with the candidate kinds it offered
    /// and whether the request resolved it (issue #1045).
    ///
    /// Recorded on the plan because `plan_scene_apply` is the only place that
    /// holds both the immutable preview and the request's selections: the
    /// completeness report in [`crate::ai::completeness`] needs the pair to tell
    /// "the reviewer left an offer unselected" (actionable) from "the server had
    /// nothing script-grounded to offer" (an extraction defect). Deriving it
    /// again later would duplicate the offer logic and could advertise a
    /// candidate the apply refuses.
    pub offered_gaps: Vec<OfferedContinuityGap>,
}

/// One continuity gap the preview offered for review, as the plan recorded it
/// (issue #1045).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedContinuityGap {
    /// The preview row's position (0-based). This — not the `draft_ref` — is the
    /// row's unique identity: `draft_row_ref` returns the model's own heading, and
    /// a document may repeat one (`2. INT. WOHNUNG` twice, a pick-up scene).
    /// Two rows of the same figure then share both the reference AND the figure
    /// identity, so a report matching on those finds the FIRST row's gap for both
    /// and can hide a candidate the other row was offered (CodeRabbit review).
    /// [`ScriptApplyPlan::scenes`] holds one row per preview row in preview order,
    /// so its index is this value.
    pub scene_index: usize,
    /// The row's stable mapping reference ([`super::continuity::draft_row_ref`]).
    pub draft_ref: String,
    /// The document's own scene number, when the row carries one.
    pub scene_number: Option<u32>,
    /// The figure's preview-wide identity key ([`super::characters::character_identity`]).
    pub character_identity: String,
    /// The figure's name as the document wrote it (display only).
    pub character_name: String,
    /// The candidate kinds the preview offered, in offer order. Empty means the
    /// script supported no candidate for this figure — the reviewer could not
    /// have resolved the gap, so the report must not blame them for it.
    pub candidates: Vec<OutfitContinuityCandidate>,
    /// Whether the reviewer's request selected one of the candidates.
    pub resolved: bool,
}

/// Why an outfit row did not become an `Outfit`. Shown to the reviewer as
/// *missing with a reason* instead of as a successful apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UnappliedOutfit {
    pub draft_ref: String,
    pub ordinal: usize,
    pub character_name: String,
    pub name: String,
    pub reason: UnappliedOutfitReason,
    /// Short diagnostic (e.g. the rejection the aggregate returned). The UI
    /// branches on [`Self::reason`], never on this text.
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnappliedOutfitReason {
    /// No figure of the same draft row carries this outfit, so it has nothing
    /// to belong to. Creating it would produce an ownerless look.
    CharacterNotPlanned,
    /// `CreateCharacter` was rejected, so the figure the outfit belongs to does
    /// not exist.
    CharacterUnavailable,
    /// One of the outfit's pieces could not be created, so the look cannot be
    /// assembled from what the script described.
    PieceRejected,
    /// The outfit itself was rejected by the aggregate, so the look does not
    /// exist at all.
    CreateRejected,
    /// The outfit exists but its extracted notes could not be written to it.
    NotesRejected,
    /// The outfit exists but its figure could not be assigned to the scene
    /// (archived target season, unresolvable season): it stays uncast.
    BindingRejected,
    /// The outfit exists and belongs to its figure, but `AddOutfitBeat` was
    /// refused by the scene (issue #546 §5.8) — e.g. a concurrent manual edit
    /// removed the figure from the scene between the assign and the beat. The
    /// scene relation is missing while the outfit itself is fine: this must
    /// never look like the plan-time drop ([`Self::CharacterNotPlanned`]),
    /// where the outfit never came into existence at all.
    BeatRejected,
    /// A continued or reviewer-selected look could not be resolved: the source
    /// row/outfit is gone from the plan, the source outfit was rejected, or the
    /// context label the selection referred to is no longer derivable. Reported
    /// separately so a continuation never looks like a failed create — no
    /// `Outfit` was attempted at all.
    ContinuityUnresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApplyGateError {
    #[error("script preview has {0} unresolved uncertainties")]
    OpenUncertainties(usize),
    #[error("schedule preview has {0} unmatched schedule rows")]
    UnmatchedScheduleRows(usize),
    #[error("schedule preview has {0} unmatched applied scenes")]
    UnmatchedScriptScenes(usize),
    #[error("no mapping decision for draft row {0}")]
    MissingMapping(String),
    /// The request mapped a group the preview does not carry (issue #581).
    /// A client bug surfaced as its own refusal so the grouped apply screen
    /// can point at the stale group instead of failing the whole apply.
    #[error("no episode group {0} in the preview")]
    MissingEpisodeGroup(String),
    /// The request carried no day decision for a day group the preview
    /// references (issue #706). Same client-bug class as
    /// [`ApplyGateError::MissingEpisodeGroup`]: the reviewer never sees a
    /// default invented behind their back.
    #[error("no shooting day group {0} in the preview")]
    MissingShootingDayGroup(String),
    /// The request selected a continuity candidate the preview does not offer
    /// (OpenSpec `ai-import-decision-outfit-continuity`). Same client-bug class
    /// as [`ApplyGateError::MissingMapping`]: the selection names a gap scene
    /// the preview never derived, a candidate kind the script cannot support,
    /// or the same gap twice.
    #[error("draft row {0} has a continuity selection the preview does not offer")]
    UnknownContinuityCandidate(String),
}

pub fn ensure_script_applyable(
    preview: &ScriptContext,
    acknowledged: &[UncertaintyAcknowledgement],
) -> Result<(), ApplyGateError> {
    let blocking = preview
        .uncertainties
        .iter()
        .filter(|uncertainty| uncertainty.kind.blocks_apply())
        // An acknowledged uncertainty is resolved: the reviewer confirmed the
        // ambiguous (or absent) value is acceptable (issue #663).
        .filter(|uncertainty| {
            !acknowledged.iter().any(|ack| {
                ack.scene_index == uncertainty.scene_index && ack.field == uncertainty.field
            })
        })
        .count();
    if blocking == 0 {
        Ok(())
    } else {
        Err(ApplyGateError::OpenUncertainties(blocking))
    }
}

pub fn ensure_merge_applyable(preview: &MergedPreview) -> Result<(), ApplyGateError> {
    if !preview.unmatched_schedule_rows.is_empty() {
        return Err(ApplyGateError::UnmatchedScheduleRows(
            preview.unmatched_schedule_rows.len(),
        ));
    }
    if !preview.unmatched_script_scenes.is_empty() {
        return Err(ApplyGateError::UnmatchedScriptScenes(
            preview.unmatched_script_scenes.len(),
        ));
    }
    Ok(())
}
