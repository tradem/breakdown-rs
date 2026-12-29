// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::workers::apply_heartbeat::ApplyRunGuard;
use breakdown_core::ai::{
    AiImportJobId, AiImportMappingRepository, AiImportQueue, AppliedEpisode,
    AppliedEpisodeIdentity, ApplyMapping, ApplyProgress, ApplyRunId, CategoryVocabularyEntry,
    CompletenessGap, EpisodeGroupPlan, OutfitApplyPlan, PieceApplyPlan, SceneApplyCommand,
    SceneApplyPlan, ScriptContext, ShootingDayPlan, Telemetry, UnappliedOutfit,
    UnappliedOutfitReason, UncertaintyAcknowledgement, character_mapping_ref, mapping_kind,
};
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::AI_IMPORT_APPLY_IN_FLIGHT;
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::scene::events::SceneDetails;
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::shared::{
    AggregateVersion, BlockId, EpisodeId, LexicalSortKey, ProjectId, SeasonId, ShootingDayId,
    UserId,
};
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod chains;
mod reserve;
mod rows;
mod run;

/// How many draft rows one script apply works on at the same time.
///
/// Measured against a real single-node SierraDB (see the PR body): an `EAPPEND`
/// returns once its partition watermark is confirmed, and the confirmation loop
/// batches. 8 concurrent appends were confirmed inside one ~0.3 s tick, while 8
/// *serial* appends paid up to ~2 s each — so this constant is the throughput
/// knob, not a cosmetic one. It is deliberately conservative: the rows already
/// fan out into several commands each, and the Postgres pool is 20.
pub(crate) const APPLY_ROW_CONCURRENCY: usize = 8;

/// Immutable per-run inputs every row of one script apply needs.
pub(in crate::ai::workers) struct RowApplyContext<'a> {
    pub(in crate::ai::workers) actor: &'a UserId,
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    pub(in crate::ai::workers) season_id: SeasonId,
    pub(in crate::ai::workers) block_id: BlockId,
    /// The archived verdict of the target season (CR-002/D2), resolved lazily by
    /// the first outfit create (see `run_script_apply`); `None` when the read
    /// failed permanently, so every outfit step refuses.
    ///
    /// A `OnceCell`, not an `Option`: rows are applied concurrently, so "one read
    /// per run" has to be a shared, initialize-at-most-once value. Rows that
    /// create no outfit never initialize it.
    pub(in crate::ai::workers) season_archived: &'a tokio::sync::OnceCell<Option<bool>>,
}

/// The run-level progress state one finished row advances (issues #762, #800).
///
/// Bundled so [`ApplyWorker::note_row_completed`] stays under the
/// `too_many_arguments` lint (AGENTS.md §3, cf. [`RowDayLink`]), and `Copy` so the
/// concurrent row futures each take a cheap handle set instead of borrowing the
/// locals through a closure.
#[derive(Clone, Copy)]
pub(in crate::ai::workers) struct RowProgress<'a> {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) run_id: ApplyRunId,
    pub(in crate::ai::workers) applied_counter: &'a std::sync::atomic::AtomicU32,
    /// The highest `applied` value a frame has been published for.
    published: &'a tokio::sync::Mutex<u32>,
    pub(in crate::ai::workers) progress_tx: &'a tokio::sync::watch::Sender<ApplyProgress>,
    pub(in crate::ai::workers) template: &'a ApplyProgress,
    pub(in crate::ai::workers) stride: u32,
}

/// The requested number/name an applied-episode summary entry may be labelled
/// with: `None` unless THIS apply created the episode (issue #763 — on a
/// reapply the mapping wins and the persisted episode keeps the first values).
pub(in crate::ai::workers) type AppliedEpisodeLabel = Option<(Option<i32>, Option<String>)>;

/// What one applied row contributes to the run's result.
///
/// The row no longer writes into the shared `ScriptApplyResult`, so the caller
/// can aggregate in PLAN order after concurrent rows have finished. Every field
/// is a counter the run sums, except `applied_summary`, which the caller feeds
/// through `record_applied_episode` in the same plan order.
#[derive(Default)]
pub(in crate::ai::workers) struct RowApplyOutcome {
    /// The row's scene, `None` only if a bug ever returns before dispatching it.
    pub(in crate::ai::workers) scene: Option<UuidVersion>,
    /// `(episode, label)` for the per-episode summary; only set when THIS call
    /// dispatched the row (issue #763).
    pub(in crate::ai::workers) applied_summary: Option<(EpisodeId, AppliedEpisodeLabel)>,
    /// The row's wall-clock time, kept as a `Duration`: rows of a cached
    /// re-apply are often sub-millisecond, and summing truncated milliseconds
    /// made the run's average report 0 ms.
    pub(in crate::ai::workers) row_elapsed: Duration,
    pub(in crate::ai::workers) created_episodes: u32,
    pub(in crate::ai::workers) created_characters: u32,
    pub(in crate::ai::workers) created_pieces: u32,
    pub(in crate::ai::workers) created_outfits: u32,
    pub(in crate::ai::workers) created_outfit_beats: u32,
    /// Scene→figure links this row made — see
    /// [`ScriptApplyResult::planned_character_assignments`].
    pub(in crate::ai::workers) planned_character_assignments: u32,
    pub(in crate::ai::workers) created_days: u32,
    pub(in crate::ai::workers) planned_scene_shoots: u32,
    pub(in crate::ai::workers) unapplied_outfits: Vec<UnappliedOutfit>,
}

/// Apply worker for reviewed script rows.
///
/// One accepted draft row applies as up to three kinds of aggregate: its
/// **scene**, the **figures** it names, and the **costumes** of those figures.
/// Every kind is checked against the persisted mapping before it dispatches, so
/// a crash or a concurrent duplicate cannot create a second Scene, Character or
/// Costume.
pub struct ApplyWorker<C, CH, CO, E, SD, SS, M, Q, SR> {
    pub scene_commands: Arc<C>,
    pub character_commands: Arc<CH>,
    pub wardrobe_commands: Arc<CO>,
    /// Episode creation for draft episode groups the reviewer mapped to a NEW
    /// episode (issue #581). Never used to look an episode up: targets that
    /// already exist reach the worker as a resolved id inside the plan.
    pub episode_commands: Arc<E>,
    /// Shooting-day creation for accepted draft day groups and the scene-link
    /// dispatch of the group's rows (issue #706). Never used to look a day up:
    /// accepted groups always create the day under the row's resolved episode
    /// via the shared reservation protocol.
    pub shooting_day_commands: Arc<SD>,
    /// Scene-shoot planning for the scene→day links of accepted day groups
    /// (issue #706) — the same pair idempotency the schedule apply runs.
    pub scene_shoot_commands: Arc<SS>,
    pub mappings: Arc<M>,
    pub queue: Arc<Q>,
    /// Season read model, used for exactly one thing: refusing the **outfit**
    /// step when the target season is archived (CR-002/D2, issue #533). See
    /// `apply_costume` step 3 for why this is a dispatch precondition and not
    /// an audit-context lookup.
    pub season_repo: Arc<SR>,
}

/// Parameters for one reserved scene create in the script apply path.
/// Bundled so `create_scene_reserved` stays under the `too_many_arguments`
/// lint (an `#[allow]` would violate AGENTS.md §3).
pub(in crate::ai::workers) struct ReservedSceneDraft {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) draft_ref: String,
    pub(in crate::ai::workers) candidate_id: Uuid,
    pub(in crate::ai::workers) episode_id: EpisodeId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    pub(in crate::ai::workers) details: SceneDetails,
}

/// Parameters for one reserved episode create in the script apply path
/// (issue #581). Bundled so `create_episode_reserved` stays under the
/// `too_many_arguments` lint (an `#[allow]` would violate AGENTS.md §3, cf.
/// `ReservedSceneDraft`).
pub(in crate::ai::workers) struct ReservedEpisodeDraft {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    /// The draft episode group's stable ref (`ep:<n>` / `ep-t:<title>`).
    pub(in crate::ai::workers) episode_ref: String,
    pub(in crate::ai::workers) block_id: BlockId,
    pub(in crate::ai::workers) project_id: ProjectId,
    pub(in crate::ai::workers) number: i32,
    pub(in crate::ai::workers) name: Option<String>,
}

/// What one script apply produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptApplyResult {
    /// Scene aggregates, one per applied draft row — the historical
    /// `applied_count` of the endpoint.
    pub applied: Vec<UuidVersion>,
    /// Figures this apply appended. A figure an earlier row of the same preview
    /// already created is not counted again: that dedup is the whole point of
    /// keying a figure's mapping row by its name identity.
    pub created_characters: u32,
    /// Fundus `Piece`s this apply created. A piece an earlier attempt already
    /// created is not counted again — its `piece` mapping row short-circuits.
    pub created_pieces: u32,
    /// `Outfit`s this apply created. A look an earlier attempt already created
    /// is not counted again (deterministic id + mapping row).
    pub created_outfits: u32,
    /// Outfit beats this apply appended to the row scenes' streams (issue
    /// #546 §5.8). A settled beat (already present from an earlier apply) is
    /// not counted again. Infra-internal reporting: the wire response carries
    /// the per-outfit refusals (`unapplied_outfits`), from which the applied
    /// beats are exactly the accepted outfits absent from that list.
    pub created_outfit_beats: u32,
    /// Episodes this apply created for draft episode groups mapped to a NEW
    /// episode (issue #581). A group an earlier attempt (or a concurrent
    /// duplicate) already created is not counted again — the mapping row
    /// short-circuits, mirroring the figure dedup.
    pub created_episodes: u32,
    /// Shooting days this apply created for accepted draft day groups
    /// (issue #706). A group an earlier attempt already created is not
    /// counted again — the mapping row short-circuits.
    pub created_days: u32,
    /// Scene→shooting-day links this apply planned (`scene_shoot` pairs,
    /// issue #706). A link an earlier attempt already confirmed is not
    /// counted again.
    pub planned_scene_shoots: u32,
    /// Scene→figure links this apply made (`AssignCharacter` per figure of the
    /// row, BEFORE any beat). A link an earlier attempt already made is not
    /// counted again.
    ///
    /// The counter exists because `CreateScene` emits its event with an EMPTY
    /// cast and the assignments are separate commands: a readable scene row does
    /// NOT prove that its cast links projected, and the read model's
    /// `assigned_characters` is written by the scene projector in further events
    /// (CodeRabbit review, PR #1072).
    pub planned_character_assignments: u32,
    /// Outfits that did not become an `Outfit`, each with its reason. Reported,
    /// never dropped: a silently missing look is the failure mode this change
    /// exists to remove (design D5).
    ///
    /// This list is NOT a completeness signal (issue #1045): it only records
    /// looks the extraction produced and the apply could not bind, so a figure
    /// the extraction never dressed leaves no entry here at all. Read
    /// [`Self::unresolved_completeness`] for the verdict.
    pub unapplied_outfits: Vec<UnappliedOutfit>,
    /// The plan's completeness verdict (issue #1045): every accepted row that
    /// applies without a synopsis, without cast, with a cast member that has no
    /// look, or without a shooting-day assignment. Empty is the only value that
    /// means "complete".
    pub unresolved_completeness: Vec<CompletenessGap>,
    /// The episodes this apply dispatched rows into, in first-applied order,
    /// each with its own row count (issue #763). The apply is the only place
    /// that knows both halves — the resolved target episode of every row and how
    /// many rows went there — so THIS REQUEST's response is built from it; no
    /// projection is consulted on the write path.
    ///
    /// It is not the persisted summary (issue #864): the job's read edge derives
    /// that from the confirmed mappings plus the scenes they point at, so a
    /// cancelled handler future cannot lose it and a row reconciled onto an
    /// existing scene is attributed to that scene's own episode. The two can
    /// therefore disagree in exactly those two situations, by design — the
    /// response answers "what did this request just do", the job answers "where
    /// are this job's rows".
    pub applied_episodes: Vec<AppliedEpisode>,
}

/// A figure as far as this apply is concerned.
#[derive(Debug, Clone)]
pub(in crate::ai::workers) enum Figure {
    Resolved(UuidVersion),
    /// `CreateCharacter` was refused; the detail is what the reviewer sees
    /// alongside the costumes that could therefore not be bound.
    Unavailable(String),
}

/// Outcome of one chain step: done, or refused for this row.
///
/// The two failure classes must not be collapsed. A `Refused` step is a per-row
/// outcome the reviewer can act on (reported in `unapplied_outfits`); an `Err`
/// from the surrounding `Result` is an infrastructure outage that fails the
/// whole apply, so the retry re-drives the unfinished rows from their
/// reservations instead of leaving them silently unwritten.
pub(in crate::ai::workers) enum ChainStep<T> {
    Done(T),
    Refused(UnappliedOutfitReason, String),
}

/// What the piece chain of one outfit produced.
pub(in crate::ai::workers) struct PieceChainOutcome {
    /// Pieces this call appended `PieceCreated` for (retries skip the rest).
    pub(in crate::ai::workers) created: u32,
    /// The pieces in plan order — the outfit's `piece_ids`.
    pub(in crate::ai::workers) piece_ids: Vec<Uuid>,
}

/// What the outfit step produced.
pub(in crate::ai::workers) struct OutfitChainOutcome {
    /// This call appended `OutfitCreated`.
    pub(in crate::ai::workers) created: bool,
    /// The outfit's aggregate id — the beat step casts it into the row's
    /// scene stream (issue #546 §5.8).
    pub(in crate::ai::workers) outfit_id: Uuid,
}

/// What one beat dispatch produced (issue #546 §5.8).
pub(in crate::ai::workers) enum BeatAttempt {
    /// This call appended the `CostumeBeatAdded`.
    Appended,
    /// The beat already exists (confirmed mapping row, a folded replay or
    /// the identical-last guard): settled without appending.
    Settled,
    /// The scene refused the beat for a costume that is fully applied —
    /// reported to the reviewer as `BeatRejected`, distinct from the
    /// plan-time drop where the costume never came into existence.
    Refused(DomainError),
}

/// Split "the domain refused this row" from "a dependency is down".
///
/// A refusal is a per-row outcome the reviewer can act on; an outage is not, and
/// must fail the whole apply so the retry re-drives the unfinished rows from
/// their reservations instead of leaving them silently unwritten.
pub(in crate::ai::workers) fn is_infra_outage(error: &DomainError) -> bool {
    matches!(
        error,
        DomainError::ServiceUnavailable { .. } | DomainError::Internal { .. }
    )
}

/// The version chain one AI `Piece` leaves behind.
///
/// `projection_ai_import_mapping` stores the aggregate version after every step,
/// which makes the **version the phase record** of a crashed apply: a retry
/// re-drives only the steps above the stored version and can never append the
/// same event twice. The phase flags come from the plan, which is deterministic
/// for a given preview, so the thresholds a retry computes are the thresholds
/// the crashed attempt computed. The arithmetic is pinned by
/// `test_ai_apply_chain_advances_exactly_one_version_per_step`.
#[derive(Debug, Clone, Copy)]
pub(in crate::ai::workers) struct PiecePhases {
    /// A resolved category hint makes the piece dispatch `SetPieceCategory`
    /// after the create; an unresolved hint must not dispatch a clearing
    /// command. It also shifts the notes event one version later.
    pub(in crate::ai::workers) has_category: bool,
}

impl PiecePhases {
    /// `CreatePiece` appends exactly one event, landing on `INITIAL`.
    pub(in crate::ai::workers) const CREATED: AggregateVersion = AggregateVersion::INITIAL;
    /// Version reached after `SetPieceCategory` appended.
    pub(in crate::ai::workers) const CATEGORIZED: AggregateVersion = AggregateVersion(2);

    /// Version reached after `UpdatePieceNotes` appended: the notes event is the
    /// third event when a category was set first, the second otherwise.
    pub(in crate::ai::workers) fn notes_version(self) -> AggregateVersion {
        if self.has_category {
            AggregateVersion(3)
        } else {
            AggregateVersion(2)
        }
    }
}

/// Version reached on an outfit stream after `CreateOutfit` appended: the
/// outfit's chain is create (→ `INITIAL`) plus an optional
/// `UpdateOutfitNotes` (→ [`OUTFIT_NOTED`]). No guards are needed beyond these
/// two thresholds, so they stay plain constants (the piece chain needs the
/// category-dependent `notes_version` instead).
pub(in crate::ai::workers) const OUTFIT_CREATED: AggregateVersion = AggregateVersion::INITIAL;
/// Version reached on an outfit stream after `UpdateOutfitNotes` appended.
pub(in crate::ai::workers) const OUTFIT_NOTED: AggregateVersion = AggregateVersion(2);

/// The scene details as the planner resolved them — the same payload whichever
/// command the row was decided as.
pub(in crate::ai::workers) fn planned_details(command: &SceneApplyCommand) -> SceneDetails {
    match command {
        SceneApplyCommand::Create(command) => command.details.clone(),
        SceneApplyCommand::Update(command) => command.details.clone(),
    }
}

/// A draft-row position as a mapping ordinal. i32 bounds are far above any
/// preview's row count, but a `as` cast would silently wrap; fail loudly.
pub(in crate::ai::workers) fn ordinal_of(index: usize) -> Result<i32, DomainError> {
    i32::try_from(index).map_err(|_| {
        DomainError::validation("AI apply row index exceeds the mapping ordinal range")
    })
}

/// The aggregate name a planned outfit is created with.
///
/// The extraction names the look; the aggregate requires a non-blank name, so a
/// blank extraction falls back to the neutral `Outfit` (the notes carry the
/// script's own wording either way).
pub(in crate::ai::workers) fn outfit_name(outfit: &OutfitApplyPlan) -> String {
    let name = outfit.name.trim();
    if name.is_empty() {
        "Outfit".to_string()
    } else {
        name.chars().take(120).collect()
    }
}

/// The aggregate name a planned piece is created with.
///
/// A piece name is derived by the model from the outfit (`OP-Kasack`), so it is
/// usually a label already; a blank one falls back to a neutral generic name
/// because `CreatePiece` rejects a blank name.
pub(in crate::ai::workers) fn piece_name(piece: &PieceApplyPlan) -> String {
    let name = piece.name.trim();
    if name.is_empty() {
        "Kleidungsstück".to_string()
    } else {
        name.chars().take(120).collect()
    }
}

/// Reviewed script apply request. `episode_id`, `season_id`, `project_id` and
/// `block_id` are resolved by the API edge from the target episode / job block
/// and are never looked up by this write-side worker (CQRS boundary, AGENTS.md
/// §1). Figures and costumes are season-scoped aggregates, so the season
/// cannot be derived here. `episode_groups` carries the reviewer's per-group
/// episode targets (issue #581); a NEW episode is created under `block_id`.
pub struct ApplyScriptRequest<'a> {
    pub actor: UserId,
    pub preview_id: AiImportJobId,
    pub preview: &'a ScriptContext,
    pub decisions: &'a [ApplyMapping],
    pub episode_id: EpisodeId,
    pub season_id: SeasonId,
    pub project_id: Option<ProjectId>,
    /// Parent of episodes a group creates (issue #581) — the job's block,
    /// resolved at the API edge.
    pub block_id: BlockId,
    /// Per-group episode targets keyed by the preview's group refs. Absent
    /// groups (rows without episode metadata) apply to `episode_id`.
    pub episode_groups: Vec<EpisodeGroupPlan>,
    /// Display identities of the episodes rows can land in, resolved at the API
    /// edge (issue #763): the target episode plus every episode an *existing*
    /// group target names. The worker only reads them to label the
    /// [`ScriptApplyResult::applied_episodes`] summary it already counts; a
    /// missing entry degrades that entry's number/name to `None` and never
    /// fails the apply — a display label must not be able to block a write.
    pub known_episodes: Vec<AppliedEpisodeIdentity>,
    /// Per-day decisions keyed by the preview's day-group refs (issue #706).
    /// An accepted group's rows are scheduled onto a NEW episode-scoped day;
    /// a rejected group's rows apply unscheduled.
    pub shooting_days: Vec<ShootingDayPlan>,
    /// Reviewer acknowledgements of blocking uncertainties (issue #663).
    /// Request-carried: the stored preview is immutable, so the resolution
    /// travels with the other reviewer decisions and the apply gate counts
    /// only unacknowledged blockers.
    pub acknowledged_uncertainties: Vec<UncertaintyAcknowledgement>,
    /// The target season's category vocabulary, loaded at the API edge (CQRS
    /// boundary). The planner turns a piece's `category_hint` into one of these
    /// ids; the write side never reads that projection. An empty list is
    /// legitimate: every piece is then created uncategorized.
    pub categories: Vec<CategoryVocabularyEntry>,
    /// Per-gap continuity resolutions (OpenSpec
    /// `ai-import-decision-outfit-continuity`). Each entry names a gap scene and
    /// the candidate the reviewer picked; the planner validates every one
    /// against the preview's own candidate list.
    pub continuity_selections: Vec<breakdown_core::ai::OutfitContinuitySelection>,
    pub telemetry: Option<Telemetry>,
}

/// Whether one planned row was applied by **this** call, or settled by a
/// mapping an earlier attempt already confirmed (issue #763 review).
///
/// The distinction matters for the applied-episode summary: an already-applied
/// row sits where the earlier attempt put it, so the episode this request names
/// is not necessarily the scene's home. Counting it is still correct (the row
/// did land), labelling it from the request is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai::workers) enum AppliedRowState {
    /// This call dispatched the row's command and confirmed its mapping.
    AppliedNow,
    /// The row's mapping was already confirmed; nothing was dispatched.
    AlreadyApplied,
}

/// Count one applied row into the per-episode summary (issue #763).
///
/// The label is taken from the first authoritative source, in order:
///
/// 1. `requested_label` — the plan's own number/title, passed ONLY when this
///    apply created the episode (and the row was applied by this call). A
///    reapply of an episode group keeps the mapped episode, so the request's
///    `Create` target can disagree with what is persisted; labelling from it
///    would make the summary and the episode contradict each other.
/// 2. `known_episodes` — the identities the API edge resolved before dispatch
///    (the primary target episode and every *existing* group target).
/// 3. nothing — the entry keeps its `applied_count` with `number`/`name` unset,
///    which every client renders as "no known target" instead of a guess.
pub(in crate::ai::workers) fn record_applied_episode(
    applied: &mut Vec<AppliedEpisode>,
    episode_id: EpisodeId,
    requested_label: Option<(Option<i32>, Option<String>)>,
    known_episodes: &[AppliedEpisodeIdentity],
) {
    if let Some(entry) = applied.iter_mut().find(|entry| entry.id == episode_id.0) {
        entry.applied_count += 1;
        // A label found later outranks an unlabelled first sighting of the same
        // episode (a group's first row may precede the authoritative one).
        if entry.number.is_none() && entry.name.is_none() {
            if let Some((number, name)) = requested_label {
                entry.number = number;
                entry.name = name;
            } else if let Some(known) = known_episodes.iter().find(|known| known.id == episode_id) {
                entry.number = Some(known.number);
                entry.name.clone_from(&known.name);
            }
        }
        return;
    }
    let identity = requested_label.or_else(|| {
        known_episodes
            .iter()
            .find(|known| known.id == episode_id)
            .map(|known| (Some(known.number), known.name.clone()))
    });
    let (number, name) = identity.unwrap_or((None, None));
    if number.is_none() && name.is_none() {
        // Expected on a reapply (the persisted episode owns the values) and on
        // a row an earlier attempt already applied. The count remains true.
        tracing::debug!(
            episode_id = %episode_id.0,
            "recording an unlabelled applied-episode entry: no authoritative identity for this apply"
        );
    }
    applied.push(AppliedEpisode {
        id: episode_id.0,
        number,
        name,
        applied_count: 1,
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UuidVersion {
    pub aggregate_id: uuid::Uuid,
    pub version: breakdown_core::shared::AggregateVersion,
}

/// The mapping address one beat is recorded under: kind, mapping `draft_ref`,
/// ordinal.
///
/// `draft_ref` is the FINAL key — consumers hand it to `find`/`reserve` verbatim
/// and never re-derive it. An extracted row's key is the figure's preview-wide
/// mapping reference ([`character_mapping_ref`], not the raw identity):
/// re-deriving it at one call site but not another is what made the
/// scene-version recovery loop look up a key no row is stored under (PR #746
/// review).
#[derive(Debug)]
pub(in crate::ai::workers) struct BeatAddress<'a> {
    pub(in crate::ai::workers) kind: &'static str,
    pub(in crate::ai::workers) draft_ref: std::borrow::Cow<'a, str>,
    pub(in crate::ai::workers) ordinal: usize,
}

/// Resolve the mapping address of one planned outfit's beat.
///
/// The ordinal comes from the planner, which derives it from the IMMUTABLE
/// preview (or, for a reviewer-selected gap row, from the draft's own character
/// list) — never from the plan. A plan-derived position shifts when the reviewer
/// changes a decision, and the shifted row would then find another row's
/// confirmed mapping row and silently get no beat (review finding).
///
/// Extracted rows are keyed per FIGURE: one figure can wear a look in several
/// scenes, and the ordinal is its position across the whole preview. Selected
/// gap rows are request-carried and have no preview index, so they get their own
/// kind and are keyed by the row plus the figure's draft position; the two
/// namespaces can therefore never collide.
pub(in crate::ai::workers) fn beat_address<'a>(
    row: &'a SceneApplyPlan,
    outfit: &'a OutfitApplyPlan,
) -> BeatAddress<'a> {
    if outfit.from_continuity_selection {
        BeatAddress {
            kind: mapping_kind::SCENE_OUTFIT_BEAT_CONTINUITY,
            draft_ref: std::borrow::Cow::Borrowed(row.draft_ref.as_str()),
            ordinal: outfit.beat_ordinal,
        }
    } else {
        BeatAddress {
            kind: mapping_kind::SCENE_OUTFIT_BEAT,
            // The figure's preview-wide mapping reference — the same key the
            // `character` rows use and the one beat rows are stored under.
            draft_ref: std::borrow::Cow::Owned(character_mapping_ref(&outfit.character_identity)),
            ordinal: outfit.beat_ordinal,
        }
    }
}

/// Where one outfit beat's command points. Bundled so `apply_outfit_beat`
/// stays under the `too_many_arguments` lint (an `#[allow]` would violate
/// AGENTS.md §3, cf. `OutfitDispatch`).
pub(in crate::ai::workers) struct BeatDispatch<'a> {
    pub(in crate::ai::workers) actor: UserId,
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    /// The scene aggregate the beat mutates — the stream whose version the
    /// row's mapping rows jointly track.
    pub(in crate::ai::workers) scene_id: Uuid,
    pub(in crate::ai::workers) character_id: Uuid,
    /// The mapping address this beat is recorded under (see [`beat_address`]).
    pub(in crate::ai::workers) beat: BeatAddress<'a>,
    pub(in crate::ai::workers) outfit_id: Uuid,
    /// The running scene-stream version of the row, advanced in place.
    pub(in crate::ai::workers) scene_version: &'a mut AggregateVersion,
}

/// Where one costume row's commands point. Bundled so `apply_costume` stays
/// under the `too_many_arguments` lint (an `#[allow]` would violate AGENTS.md §3,
/// cf. `ReservedSceneDraft`).
pub(in crate::ai::workers) struct OutfitPieceDispatch<'a> {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    /// Resolved by the API edge; the write side never looks a season up (CQRS
    /// boundary). A `Piece`'s repertoire is seeded from it.
    pub(in crate::ai::workers) season_id: SeasonId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    pub(in crate::ai::workers) row: &'a SceneApplyPlan,
    pub(in crate::ai::workers) outfit: &'a OutfitApplyPlan,
}

/// Where ONE piece's commands point. Bundled so `apply_piece` stays under the
/// `too_many_arguments` lint (an `#[allow]` would violate AGENTS.md §3).
pub(in crate::ai::workers) struct PieceDispatch<'a> {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) season_id: SeasonId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    pub(in crate::ai::workers) row: &'a SceneApplyPlan,
    pub(in crate::ai::workers) piece: &'a PieceApplyPlan,
}

/// Where ONE outfit's commands point. Bundled for the same reason.
pub(in crate::ai::workers) struct OutfitDispatch<'a> {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) season_id: SeasonId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    pub(in crate::ai::workers) row: &'a SceneApplyPlan,
    pub(in crate::ai::workers) outfit: &'a OutfitApplyPlan,
    /// The figure this row's outfit belongs to, created or resolved above.
    pub(in crate::ai::workers) character_id: Uuid,
    /// The ids of the outfit's pieces, created in the step before.
    pub(in crate::ai::workers) piece_ids: Vec<Uuid>,
    /// The archived verdict of the target season, resolved lazily ONCE on the
    /// first outfit create (`None` outer = not queried yet; `Some(None)` =
    /// permanent lookup failure, so every outfit step refuses).
    ///
    /// CR-002/D2 requires the outfit step to refuse an archived season; it used
    /// to re-read the same season row per outfit (one SQL round trip per look,
    /// hundreds per script). The read is now taken on the first outfit the run
    /// actually creates and then reused: the verdict can only go stale *within*
    /// one apply, and every other phase of the same run already works against
    /// the season it resolved then. A plan that creates no outfit never pays the
    /// read at all.
    pub(in crate::ai::workers) season_archived: &'a tokio::sync::OnceCell<Option<bool>>,
}

/// The per-row day-link context of the script apply (issue #706). Bundled so
/// `ApplyWorker::schedule_row_on_day` stays under the `too_many_arguments`
/// lint (an `#[allow]` would violate AGENTS.md §3, cf. `ReservedSceneDraft`).
pub(in crate::ai::workers) struct RowDayLink<'a> {
    pub(in crate::ai::workers) preview_id: AiImportJobId,
    pub(in crate::ai::workers) project_id: Option<ProjectId>,
    pub(in crate::ai::workers) scene_id: Uuid,
    pub(in crate::ai::workers) day: ShootingDayId,
    /// The row's running scene-stream version, advanced in place.
    pub(in crate::ai::workers) scene_version: &'a mut AggregateVersion,
    /// The row's fallback planned order, allocated in PLAN order before any row
    /// was dispatched (issue #706). Never allocated here: with concurrent rows
    /// the arrival order is not the plan order, and a retry must reproduce the
    /// first attempt's allocation.
    pub(in crate::ai::workers) planned_order: LexicalSortKey,
}

/// `true` when this row wears a look that CONTINUES another row's outfit.
///
/// Such a row may not run concurrently with the row that introduced the look: it
/// resolves that row's confirmed `outfit` mapping, and reading before the confirm
/// reports `ContinuityUnresolved` with no retry (design D3). The row loop in
/// [`ApplyWorker::run_script_apply`] uses this to give those rows their own phase.
pub(in crate::ai::workers) fn row_needs_a_source_outfit(row: &SceneApplyPlan) -> bool {
    row.outfits
        .iter()
        .any(|outfit| outfit.continuation.is_some())
}

/// A costume row that did not become a `Costume`, shaped for the reviewer.
pub(in crate::ai::workers) fn unapplied(
    row: &SceneApplyPlan,
    outfit: &OutfitApplyPlan,
    reason: UnappliedOutfitReason,
    detail: Option<String>,
) -> UnappliedOutfit {
    UnappliedOutfit {
        draft_ref: row.draft_ref.clone(),
        ordinal: outfit.ordinal,
        character_name: outfit.character_name.clone(),
        name: outfit.name.clone(),
        reason,
        detail,
    }
}

pub fn validate_chunk_count(chunk_count: usize, max_chunks: u32) -> Result<(), DomainError> {
    if chunk_count > max_chunks as usize {
        return Err(DomainError::validation(format!(
            "script contains {chunk_count} chunks, exceeding max_chunks_per_script {max_chunks}"
        )));
    }
    Ok(())
}

impl<C, CH, CO, E, SD, SS, M, Q, SR> ApplyWorker<C, CH, CO, E, SD, SS, M, Q, SR>
where
    C: SceneCommands + 'static,
    CH: CharacterCommands + 'static,
    CO: PieceCommands + OutfitCommands + 'static,
    E: EpisodeCommands + 'static,
    SD: ShootingDayCommands + 'static,
    SS: SceneShootCommands + 'static,
    M: AiImportMappingRepository + 'static,
    Q: AiImportQueue + 'static,
    SR: SeasonRepository + 'static,
{
    /// Resolve the `Outfit` a continued look references (design D3).
    ///
    /// The SOURCE row's `outfit` mapping row is the durable record of the aggregate
    /// that row created; a continuation creates none. A missing row (the reviewer
    /// rejected the source outfit) and a row that never reached its create (the
    /// apply crashed earlier, or the source row was dropped from the plan) both mean
    /// there is no look to reference — reported as
    /// [`UnappliedOutfitReason::ContinuityUnresolved`], never fabricated.
    pub(in crate::ai::workers) async fn resolve_continued_outfit(
        &self,
        preview_id: AiImportJobId,
        continuation: &breakdown_core::ai::ContinuationPlan,
    ) -> Result<Option<Uuid>, DomainError> {
        let ordinal = ordinal_of(continuation.source_outfit_ordinal)?;
        let stored = self
            .mappings
            .find(
                // Non-audit idempotency read: the confirmed mapping for the
                // continuation's draft ref supplies the outfit id to reference.
                // ast-grep-ignore: cqrs-boundary
                preview_id,
                &continuation.source_draft_ref,
                mapping_kind::OUTFIT,
                ordinal,
            )
            .await?;
        match stored {
            Some(mapping) if mapping.aggregate_version >= OUTFIT_CREATED => {
                Ok(Some(mapping.aggregate_id))
            }
            _ => Ok(None),
        }
    }

    /// Apply one reviewed script preview, publishing the run's progress
    /// (issues #762, #800).
    ///
    /// The wrapper owns the run's **lifecycle**, which is why it sits here and
    /// not in the handler: it claims the single-flight slot, installs the
    /// run-scoped drop guard, and clears the run's payload on every exit path
    /// (success, failure, and — via the guard — a dropped future).
    ///
    /// The claim is what makes a run unique. Without it two accepted applies of
    /// one `succeeded` job interleave their counters, and the first to finish
    /// clears the slot out from under the other one; the loser now answers
    /// `409 ai-import.apply-in-flight` instead.
    pub async fn apply_script(
        &self,
        request: ApplyScriptRequest<'_>,
    ) -> Result<ScriptApplyResult, DomainError> {
        let preview_id = request.preview_id;
        let run_id = ApplyRunId::new();
        if !self.queue.claim_apply_run(preview_id, run_id).await? {
            return Err(DomainError::Conflict {
                code: &AI_IMPORT_APPLY_IN_FLIGHT,
                reason: "another apply run already owns this job's progress slot".to_string(),
            });
        }
        // Armed for exactly as long as this future lives: a client that
        // disconnects mid-apply drops it, and the guard clears this run's
        // payload instead of leaving "applying 12/57" behind for the whole
        // staleness window (issue #800 #4).
        let mut guard = ApplyRunGuard::new(Arc::clone(&self.queue), preview_id, run_id);
        let result = self.run_script_apply(request, run_id).await;
        // The run ended, either way. Advisory: clearing the run progress must
        // never turn a successful apply into a failure, nor replace the real
        // error on the way out.
        match self
            .queue
            .mark_apply_progress(preview_id, run_id, None)
            .await
        {
            Ok(()) => guard.disarm(),
            // A failed clear leaves this run holding the slot, which would
            // answer `409 ai-import.apply-in-flight` to the next apply until the
            // staleness window passed (issue #800 review). Keeping the guard
            // armed is the free retry: `Drop` runs as this function returns and
            // issues the clear once more. A store that keeps failing falls back
            // to the stale-claim steal — the documented backstop.
            Err(error) => {
                tracing::warn!(
                    job_id = %preview_id.as_uuid(),
                    run_id = %run_id.as_uuid(),
                    %error,
                    "failed to clear the AI import apply progress; retrying once \
                     as the run's guard drops, otherwise the stream closes on its \
                     staleness window"
                );
            }
        }
        result
    }

    /// Execute a script apply under a slot the CALLER already owns (issue #899).
    ///
    /// The durable run path claims the slot with `begin_apply_run` before this
    /// is called, so the worker must not claim again — the single-flight
    /// predicate would refuse its own owner. What stays here is the work
    /// itself and the run-scoped `run_id` every fenced progress write carries.
    ///
    /// The progress payload is **not** cleared here: the terminal transition
    /// (`complete_apply_run` / `fail_apply_run`) does that, so a run whose task
    /// dies leaves a stale payload for the takeover path to reclaim instead of
    /// erasing the evidence that work was asked for (design D3).
    pub async fn apply_script_run(
        &self,
        request: ApplyScriptRequest<'_>,
        run_id: ApplyRunId,
    ) -> Result<ScriptApplyResult, DomainError> {
        self.run_script_apply(request, run_id).await
    }
}
